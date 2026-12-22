//! Built-in `HTTP_SINK` loopback mock/spy servers, parameterized `SCRIPT` and `HTTP` side-effect
//! probes, `testify`-style `eventually` convergence polling and `consistently` windows.

use crate::adapter::http::resolve_value_template;
use crate::assertion::{evaluate_effect_assertion, expected_evidence};
use crate::compiler::is_json_content_type;
use crate::error::{Diagnostic, DiagnosticCode};
use crate::evidence::{AssertionEvidence, TypedValueEvidence, mask_secrets_and_controls};
use crate::jsonpath::{JsonPath, Resolved, is_sensitive_header_name};
use crate::model::{
    CompiledEffectCheck, CompiledStep, HttpMethod, HttpSinkRouteConfig, HttpSinkStubBody,
    ProjectDefaults, StepPhase, ValueTemplate,
};
use crate::parser::{MAX_NESTING_DEPTH, parse_json_strict};
use crate::profile::{ResolvedEffectObserver, ResolvedProfile};
use crate::script::execute_effect_script_probe;
use crate::transport::{DecompressError, HttpTransport, RawHttpRequest, decompress_response_body};
use crate::value::{SpecNumber, SpecValue};
use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const MAX_SINK_BUFFERED_REQUESTS: usize = 100;

struct HttpSinkBuffer {
    count: u64,
    requests: Vec<SpecValue>,
}

struct HttpSinkState {
    routes: Vec<HttpSinkRouteConfig>,
    max_request_bytes: usize,
    buffer: Mutex<HttpSinkBuffer>,
}

#[derive(Clone, Default)]
pub(crate) struct ActiveEffects {
    sinks: Arc<BTreeMap<String, Arc<HttpSinkState>>>,
}

impl ActiveEffects {
    pub(crate) fn clear_all(&self) {
        for sink in self.sinks.values() {
            if let Ok(mut buf) = sink.buffer.lock() {
                buf.count = 0;
                buf.requests.clear();
            }
        }
    }

    fn snapshot(&self, effect_name: &str) -> Option<SpecValue> {
        let sink = self.sinks.get(effect_name)?;
        let buf = sink.buffer.lock().ok()?;
        Some(sink_snapshot(buf.count, buf.requests.clone()))
    }
}

fn sink_snapshot(count: u64, requests: Vec<SpecValue>) -> SpecValue {
    SpecValue::Object(BTreeMap::from([
        (
            "count".to_string(),
            SpecValue::Number(SpecNumber::from_u64(count)),
        ),
        ("requests".to_string(), SpecValue::Array(requests)),
    ]))
}

/// Whether an `HTTP_SINK` check passes with no captured requests, so `eventually` never waits.
pub(crate) fn passes_on_empty_sink(check: &CompiledEffectCheck) -> bool {
    let empty = sink_snapshot(0, Vec::new());
    check.expect.iter().all(|assertion| {
        evaluate_effect_assertion(&check.effect, &empty, assertion, &BTreeMap::new())
            .is_ok_and(|outcome| outcome.passed)
    })
}

pub(crate) struct EffectSinkGuard {
    shutdown_txs: Vec<oneshot::Sender<()>>,
    tasks: Vec<JoinHandle<()>>,
}

impl Drop for EffectSinkGuard {
    fn drop(&mut self) {
        for tx in self.shutdown_txs.drain(..) {
            let _ = tx.send(());
        }
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

pub(crate) async fn start_effect_sinks(
    profile: &ResolvedProfile,
    defaults: &ProjectDefaults,
) -> Result<(ActiveEffects, EffectSinkGuard), Diagnostic> {
    let mut sinks = BTreeMap::new();
    let mut guard = EffectSinkGuard {
        shutdown_txs: Vec::new(),
        tasks: Vec::new(),
    };

    for (eff_name, obs) in &profile.effects {
        let ResolvedEffectObserver::HttpSink { listen, routes } = obs else {
            continue;
        };

        let listener = match bind_loopback_listener(listen).await {
            Ok(l) => l,
            Err(err_msg) => {
                stop_effect_sinks(guard).await;
                return Err(Diagnostic::new(
                    DiagnosticCode::EffectFailed,
                    mask_secrets_and_controls(
                        &format!(
                            "failed to bind HTTP_SINK effect '{eff_name}' in profile '{}' on {listen}: {err_msg}",
                            profile.name
                        ),
                        &profile.secret_values,
                    ),
                ));
            }
        };

        let state = Arc::new(HttpSinkState {
            routes: routes.clone(),
            max_request_bytes: defaults.max_request_bytes,
            buffer: Mutex::new(HttpSinkBuffer {
                count: 0,
                requests: Vec::new(),
            }),
        });

        let app = Router::new()
            .fallback(handle_sink_request)
            .with_state(Arc::clone(&state));

        let (tx, rx) = oneshot::channel::<()>();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });

        sinks.insert(eff_name.clone(), state);
        guard.shutdown_txs.push(tx);
        guard.tasks.push(server_task);
    }

    Ok((
        ActiveEffects {
            sinks: Arc::new(sinks),
        },
        guard,
    ))
}

pub(crate) async fn stop_effect_sinks(mut guard: EffectSinkGuard) {
    for tx in guard.shutdown_txs.drain(..) {
        let _ = tx.send(());
    }
    for mut task in guard.tasks.drain(..) {
        if tokio::time::timeout(Duration::from_millis(200), &mut task)
            .await
            .is_err()
        {
            task.abort();
        }
    }
}

async fn bind_loopback_listener(listen: &url::Url) -> Result<TcpListener, String> {
    let port = listen
        .port()
        .ok_or_else(|| "missing explicit port".to_string())?;
    match listen.host() {
        Some(url::Host::Ipv4(ip)) => TcpListener::bind((ip, port))
            .await
            .map_err(|e| e.to_string()),
        Some(url::Host::Ipv6(ip)) => TcpListener::bind((ip, port))
            .await
            .map_err(|e| e.to_string()),
        Some(url::Host::Domain(domain)) => TcpListener::bind((domain, port))
            .await
            .map_err(|e| e.to_string()),
        None => Err("missing listen host".to_string()),
    }
}

async fn handle_sink_request(State(state): State<Arc<HttpSinkState>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let Ok(body_bytes) = axum::body::to_bytes(body, state.max_request_bytes).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };

    let recorded = build_recorded_sink_request(&parts, &body_bytes, state.max_request_bytes);
    if let Ok(mut buf) = state.buffer.lock() {
        buf.count += 1;
        if buf.requests.len() < MAX_SINK_BUFFERED_REQUESTS {
            buf.requests.push(recorded);
        }
    }

    for route in &state.routes {
        if route_matches(route, &parts.method, parts.uri.path()) {
            return build_stub_response(route);
        }
    }

    (
        StatusCode::OK,
        [(http::header::CONTENT_TYPE, "application/json")],
        "{}",
    )
        .into_response()
}

fn build_recorded_sink_request(
    parts: &http::request::Parts,
    body_bytes: &[u8],
    max_bytes: usize,
) -> SpecValue {
    let mut rec = BTreeMap::new();
    rec.insert(
        "method".to_string(),
        SpecValue::String(parts.method.as_str().to_ascii_uppercase()),
    );
    rec.insert(
        "path".to_string(),
        SpecValue::String(parts.uri.path().to_string()),
    );

    let mut query_grouped: BTreeMap<String, Vec<SpecValue>> = BTreeMap::new();
    if let Some(raw_q) = parts.uri.query() {
        for (k, v) in url::form_urlencoded::parse(raw_q.as_bytes()) {
            query_grouped
                .entry(k.into_owned())
                .or_default()
                .push(SpecValue::String(v.into_owned()));
        }
    }
    let mut query_obj = BTreeMap::new();
    for (k, vals) in query_grouped {
        query_obj.insert(k, SpecValue::Array(vals));
    }
    rec.insert("query".to_string(), SpecValue::Object(query_obj));

    let mut hdrs_grouped: BTreeMap<String, Vec<SpecValue>> = BTreeMap::new();
    for (h_name, h_val) in &parts.headers {
        let lower = h_name.as_str().to_ascii_lowercase();
        let val_spec = if is_sensitive_header_name(&lower) {
            SpecValue::String("[redacted-sensitive-header]".to_string())
        } else {
            match h_val.to_str() {
                Ok(s) => SpecValue::String(s.to_string()),
                Err(_) => SpecValue::Null,
            }
        };
        hdrs_grouped.entry(lower).or_default().push(val_spec);
    }
    let mut hdrs_obj = BTreeMap::new();
    for (k, vals) in hdrs_grouped {
        hdrs_obj.insert(k, SpecValue::Array(vals));
    }
    rec.insert("headers".to_string(), SpecValue::Object(hdrs_obj));

    let (body_kind, body_val) = if body_bytes.is_empty() {
        ("empty", SpecValue::Null)
    } else {
        let is_json_ct = parts
            .headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(is_json_content_type);
        if is_json_ct
            && let Ok(parsed) = parse_json_strict(body_bytes, max_bytes, MAX_NESTING_DEPTH)
        {
            ("json", parsed)
        } else if let Ok(txt) = std::str::from_utf8(body_bytes) {
            ("text", SpecValue::String(txt.to_string()))
        } else {
            ("text", SpecValue::String("<binary>".to_string()))
        }
    };

    rec.insert(
        "bodyKind".to_string(),
        SpecValue::String(body_kind.to_string()),
    );
    rec.insert("body".to_string(), body_val);
    SpecValue::Object(rec)
}

fn route_matches(route: &HttpSinkRouteConfig, method: &http::Method, uri_path: &str) -> bool {
    if let Some(expected_method) = route.method
        && expected_method.to_http_method() != *method
    {
        return false;
    }
    if let Some(ref expected_segs) = route.path {
        let trimmed = uri_path.trim_matches('/');
        let actual_segs: Vec<&str> = if trimmed.is_empty() {
            Vec::new()
        } else {
            trimmed.split('/').collect()
        };
        if actual_segs.len() != expected_segs.len() {
            return false;
        }
        for (act, exp) in actual_segs.iter().zip(expected_segs.iter()) {
            if *act != exp.as_str() {
                return false;
            }
        }
    }
    true
}

fn build_stub_response(route: &HttpSinkRouteConfig) -> Response {
    let status = StatusCode::from_u16(route.status).unwrap_or(StatusCode::OK);
    let mut builder = http::Response::builder().status(status);
    for (k, v) in &route.headers {
        builder = builder.header(k.as_str(), v.as_str());
    }

    let body_bytes = match &route.body {
        HttpSinkStubBody::Empty => Vec::new(),
        HttpSinkStubBody::Json(val) => {
            if !route.headers.contains_key("content-type") {
                builder = builder.header(http::header::CONTENT_TYPE, "application/json");
            }
            val.to_canonical_json().into_bytes()
        }
        HttpSinkStubBody::Text(txt) => {
            if !route.headers.contains_key("content-type") {
                builder = builder.header(http::header::CONTENT_TYPE, "text/plain; charset=utf-8");
            }
            txt.as_bytes().to_vec()
        }
    };

    builder
        .body(axum::body::Body::from(body_bytes))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

pub(crate) fn effect_projection_key(eff_idx: usize, effect_name: &str, path: &JsonPath) -> String {
    format!("effects:{eff_idx}:{effect_name}:{}", path.canonical_str())
}

pub(crate) struct EffectEvalEnv<'a> {
    pub profile: &'a ResolvedProfile,
    pub defaults: &'a ProjectDefaults,
    pub transport: &'a HttpTransport,
    pub active_effects: &'a ActiveEffects,
    pub extra_headers: &'a BTreeMap<String, String>,
    pub phase_deadline: Instant,
    pub redact_actual: bool,
    pub capture_projections: bool,
    pub cancel_flag: &'a AtomicBool,
}

pub(crate) struct EffectEvalMutable<'a> {
    pub variables: &'a mut BTreeMap<String, SpecValue>,
    pub projections: &'a mut BTreeMap<(String, String), Option<SpecValue>>,
    pub assertion_evidences: &'a mut Vec<AssertionEvidence>,
}

pub(crate) enum StepEffectsOutcome {
    Pass,
    AssertionFailed,
    Error(DiagnosticCode, String),
}

pub(crate) async fn evaluate_step_effects(
    step: &CompiledStep,
    env: &EffectEvalEnv<'_>,
    state: &mut EffectEvalMutable<'_>,
) -> StepEffectsOutcome {
    let mut any_assertion_failed = false;

    'effects: for (e_idx, eff_chk) in step.effects.iter().enumerate() {
        if env.cancel_flag.load(Ordering::SeqCst) {
            return StepEffectsOutcome::Error(
                DiagnosticCode::Cancelled,
                "execution cancelled by signal".to_string(),
            );
        }

        let resolved_params = match resolve_effect_params(eff_chk.params.as_ref(), state.variables)
        {
            Ok(p) => p,
            Err((code, msg)) => {
                if any_assertion_failed {
                    // An earlier effect block on this step failed assertions and skipped its
                    // capture; report the assertion mismatch rather than a cascading missing ref.
                    continue;
                }
                return StepEffectsOutcome::Error(code, msg);
            }
        };

        let Some(obs_cfg) = env.profile.effects.get(&eff_chk.effect) else {
            return StepEffectsOutcome::Error(
                DiagnosticCode::UnknownEffect,
                format!(
                    "effect '{}' is not resolved in profile '{}'",
                    eff_chk.effect, env.profile.name
                ),
            );
        };

        let ev_deadline_opt = eff_chk
            .eventually
            .map(|ev| (Instant::now() + Duration::from_millis(ev.timeout)).min(env.phase_deadline));
        let hold_until = eff_chk
            .consistently
            .map(|policy| Instant::now() + Duration::from_millis(policy.duration));
        let interval = Duration::from_millis(
            eff_chk
                .eventually
                .map(|policy| policy.interval)
                .or(eff_chk.consistently.map(|policy| policy.interval))
                .unwrap_or_default(),
        );

        enum LastAttempt {
            AssertionMismatch(Vec<AssertionEvidence>),
            ProbeError(DiagnosticCode, String),
        }

        let mut converged: Option<(SpecValue, Vec<AssertionEvidence>)> = None;
        let mut last_attempt: Option<LastAttempt> = None;

        loop {
            if env.cancel_flag.load(Ordering::SeqCst) {
                return StepEffectsOutcome::Error(
                    DiagnosticCode::Cancelled,
                    "execution interrupted by user".to_string(),
                );
            }

            let sampled_at = Instant::now();
            let remaining_phase = env.phase_deadline.saturating_duration_since(sampled_at);
            if remaining_phase.is_zero() {
                if last_attempt.is_none() {
                    return StepEffectsOutcome::Error(
                        DiagnosticCode::Timeout,
                        format!(
                            "phase deadline expired before effect '{}' was fully evaluated",
                            eff_chk.effect
                        ),
                    );
                }
                break;
            }

            let probe_budget = match ev_deadline_opt {
                Some(ev_dl) => ev_dl
                    .saturating_duration_since(Instant::now())
                    .min(remaining_phase)
                    .max(Duration::from_millis(1)),
                None => remaining_phase,
            };

            let probe_res = sample_effect_probe(
                &eff_chk.effect,
                obs_cfg,
                (&resolved_params, probe_budget),
                env,
            )
            .await;

            match probe_res {
                Ok(snapshot) => {
                    let mut tick_evidences = Vec::with_capacity(eff_chk.expect.len());
                    let mut tick_passed = true;
                    for assertion in &eff_chk.expect {
                        let outcome = match evaluate_effect_assertion(
                            &eff_chk.effect,
                            &snapshot,
                            assertion,
                            state.variables,
                        ) {
                            Ok(outcome) => outcome,
                            Err(_) if any_assertion_failed => continue 'effects,
                            Err(te) => return StepEffectsOutcome::Error(te.code, te.message),
                        };
                        if outcome.passed {
                            tick_evidences.push(AssertionEvidence {
                                id: outcome.id,
                                status: "PASS".to_string(),
                                code: None,
                                region: None,
                                path: None,
                                operator: None,
                                expected: None,
                                actual: None,
                            });
                        } else {
                            tick_passed = false;
                            let expected_ev = expected_evidence(
                                &assertion.op,
                                outcome.expected.as_ref(),
                                env.redact_actual,
                                &env.profile.secret_values,
                            );
                            let actual_ev = TypedValueEvidence::from_optional_value(
                                outcome.actual.as_ref(),
                                env.redact_actual,
                                &env.profile.secret_values,
                            );
                            tick_evidences.push(AssertionEvidence {
                                id: outcome.id,
                                status: "FAIL".to_string(),
                                code: outcome.code,
                                region: Some(outcome.region),
                                path: Some(outcome.path),
                                operator: Some(outcome.operator),
                                expected: expected_ev,
                                actual: Some(actual_ev),
                            });
                        }
                    }

                    if !tick_passed {
                        last_attempt = Some(LastAttempt::AssertionMismatch(tick_evidences));
                    } else if hold_until.is_none_or(|end| sampled_at >= end) {
                        converged = Some((snapshot, tick_evidences));
                        break;
                    }
                }
                Err((code, msg)) => {
                    if matches!(
                        code,
                        DiagnosticCode::Cancelled | DiagnosticCode::InvalidResolvedInput
                    ) {
                        return StepEffectsOutcome::Error(code, msg);
                    }
                    last_attempt = Some(LastAttempt::ProbeError(code, msg));
                }
            }

            let failed = last_attempt.is_some();
            let Some(deadline) = ev_deadline_opt.or(hold_until.filter(|_| !failed)) else {
                break;
            };
            let rem = deadline.saturating_duration_since(Instant::now());
            // A `consistently` window always ends with a sample taken after it elapsed.
            if rem.is_zero() && hold_until.is_none() {
                break;
            }
            let sleep_dur = interval.min(rem);
            tokio::select! {
                _ = tokio::time::sleep(sleep_dur) => {}
                _ = wait_for_cancel(env.cancel_flag) => {
                    return StepEffectsOutcome::Error(
                        DiagnosticCode::Cancelled,
                        "execution interrupted by user".to_string(),
                    );
                }
            }
        }

        if let Some((snapshot, pass_evidences)) = converged {
            state.assertion_evidences.extend(pass_evidences);

            for (var_name, jp) in &eff_chk.capture {
                match jp.resolve_single(&snapshot) {
                    Ok(Some(val)) => {
                        state.variables.insert(var_name.clone(), val.clone());
                    }
                    Ok(None) => {
                        return StepEffectsOutcome::Error(
                            DiagnosticCode::CaptureMissing,
                            format!(
                                "capture variable '{var_name}' ({jp}) resolved to missing value in effect '{}'",
                                eff_chk.effect
                            ),
                        );
                    }
                    Err(msg) => {
                        return StepEffectsOutcome::Error(DiagnosticCode::CaptureMissing, msg);
                    }
                }
            }

            if env.capture_projections && step.phase == StepPhase::Steps {
                for jp in &eff_chk.diff {
                    let key = (
                        step.id.clone(),
                        effect_projection_key(e_idx, &eff_chk.effect, jp),
                    );
                    match jp.resolve(&snapshot) {
                        Resolved::Present(v) => {
                            state.projections.insert(key, Some(v.into_owned()));
                        }
                        Resolved::Missing => {
                            state.projections.insert(key, None);
                        }
                    }
                }
            }
        } else {
            match last_attempt {
                Some(LastAttempt::AssertionMismatch(fail_evidences)) => {
                    state.assertion_evidences.extend(fail_evidences);
                    any_assertion_failed = true;
                }
                Some(LastAttempt::ProbeError(code, msg)) => {
                    return StepEffectsOutcome::Error(code, msg);
                }
                None => {
                    return StepEffectsOutcome::Error(
                        DiagnosticCode::Timeout,
                        format!("effect '{}' deadline expired", eff_chk.effect),
                    );
                }
            }
        }
    }

    if any_assertion_failed {
        StepEffectsOutcome::AssertionFailed
    } else {
        StepEffectsOutcome::Pass
    }
}

fn resolve_effect_params(
    params_opt: Option<&BTreeMap<String, ValueTemplate>>,
    variables: &BTreeMap<String, SpecValue>,
) -> Result<Option<BTreeMap<String, SpecValue>>, (DiagnosticCode, String)> {
    let Some(map) = params_opt else {
        return Ok(None);
    };
    let mut resolved = BTreeMap::new();
    for (k, tpl) in map {
        let val = resolve_value_template(tpl, variables).map_err(|te| (te.code, te.message))?;
        resolved.insert(k.clone(), val);
    }
    Ok(Some(resolved))
}

async fn sample_effect_probe(
    effect_name: &str,
    obs_cfg: &ResolvedEffectObserver,
    input: (&Option<BTreeMap<String, SpecValue>>, Duration),
    env: &EffectEvalEnv<'_>,
) -> Result<SpecValue, (DiagnosticCode, String)> {
    let (params_opt, remaining_budget) = input;
    match obs_cfg {
        ResolvedEffectObserver::HttpSink { .. } => {
            env.active_effects.snapshot(effect_name).ok_or_else(|| {
                (
                    DiagnosticCode::EffectFailed,
                    format!("HTTP_SINK effect '{effect_name}' is not active"),
                )
            })
        }
        ResolvedEffectObserver::Script { script, timeout } => {
            let configured = timeout.unwrap_or(env.defaults.step_timeout);
            let effective = Duration::from_millis(configured).min(remaining_budget);
            let params_json = match params_opt {
                Some(m) => SpecValue::Object(m.clone()).to_canonical_json(),
                None => "{}".to_string(),
            };
            execute_effect_script_probe(
                effect_name,
                script,
                &params_json,
                (env.profile, env.defaults, effective, env.cancel_flag),
            )
            .await
        }
        ResolvedEffectObserver::Http {
            service,
            auth,
            method,
            path,
            expected_status,
        } => {
            let effective = Duration::from_millis(env.defaults.step_timeout).min(remaining_budget);
            execute_http_effect_probe(
                effect_name,
                (service, auth.as_deref(), *method, path, expected_status),
                (params_opt, effective),
                env,
            )
            .await
        }
    }
}

async fn execute_http_effect_probe(
    effect_name: &str,
    target: (&str, Option<&str>, HttpMethod, &[String], &[u16]),
    call: (&Option<BTreeMap<String, SpecValue>>, Duration),
    env: &EffectEvalEnv<'_>,
) -> Result<SpecValue, (DiagnosticCode, String)> {
    let (service_name, auth_opt, method, path, expected_status) = target;
    let (params_opt, effective_timeout) = call;

    let svc = env.profile.services.get(service_name).ok_or_else(|| {
        (
            DiagnosticCode::EffectFailed,
            format!("HTTP effect '{effect_name}' service '{service_name}' not resolved"),
        )
    })?;

    let mut url = svc.base_url.clone();
    {
        let mut path_mut = url.path_segments_mut().map_err(|()| {
            (
                DiagnosticCode::EffectFailed,
                format!("HTTP effect '{effect_name}' service baseUrl cannot accept path segments"),
            )
        })?;
        path_mut.pop_if_empty();
        for seg in path {
            path_mut.push(seg);
        }
    }

    let mut headers = env.extra_headers.clone();
    if let Some(auth_name) = auth_opt
        && let Some(ahdrs) = env.profile.auth.get(auth_name)
    {
        for (k, v) in ahdrs {
            headers.insert(k.clone(), v.clone());
        }
    }
    if !headers.contains_key("accept") {
        headers.insert("accept".to_string(), "application/json".to_string());
    }

    let body = match method {
        HttpMethod::Get => {
            if let Some(pmap) = params_opt
                && !pmap.is_empty()
            {
                let mut pairs = url.query_pairs_mut();
                for (k, v) in pmap {
                    let scalar = match v {
                        SpecValue::String(s) => s.clone(),
                        SpecValue::Number(_) => v.to_canonical_json(),
                        SpecValue::Bool(b) => if *b { "true" } else { "false" }.to_string(),
                        _ => {
                            return Err((
                                DiagnosticCode::InvalidResolvedInput,
                                format!(
                                    "HTTP GET effect '{effect_name}' param '{k}' resolved to {}, expected scalar string, number, or boolean (use 'method: POST' for nested JSON or null)",
                                    v.kind_name()
                                ),
                            ));
                        }
                    };
                    if scalar.chars().any(char::is_control) {
                        return Err((
                            DiagnosticCode::InvalidResolvedInput,
                            format!(
                                "HTTP GET effect '{effect_name}' param '{k}' contains control characters"
                            ),
                        ));
                    }
                    pairs.append_pair(k, &scalar);
                }
            }
            None
        }
        _ => {
            if let Some(pmap) = params_opt {
                if !headers.contains_key("content-type") {
                    headers.insert("content-type".to_string(), "application/json".to_string());
                }
                Some(
                    SpecValue::Object(pmap.clone())
                        .to_canonical_json()
                        .into_bytes(),
                )
            } else {
                None
            }
        }
    };

    let req = RawHttpRequest {
        method: method.to_http_method(),
        url,
        headers,
        body,
    };

    let send_res = tokio::select! {
        res = env.transport.send_bounded(
            req,
            effective_timeout,
            env.defaults.max_request_bytes,
            env.defaults.max_response_bytes,
        ) => res,
        _ = wait_for_cancel(env.cancel_flag) => {
            return Err((
                DiagnosticCode::Cancelled,
                "execution interrupted by user".to_string(),
            ));
        }
    };

    let resp = send_res.map_err(|te| {
        let code = if te.code == DiagnosticCode::InvalidResolvedInput {
            DiagnosticCode::InvalidResolvedInput
        } else {
            DiagnosticCode::EffectFailed
        };
        (
            code,
            format!("HTTP effect '{effect_name}' request failed: {}", te.message),
        )
    })?;

    if !expected_status.contains(&resp.status) {
        return Err((
            DiagnosticCode::EffectFailed,
            format!(
                "HTTP effect '{effect_name}' returned HTTP {}, expected {:?}",
                resp.status, expected_status
            ),
        ));
    }

    let body_bytes =
        decompress_response_body(&resp.headers, resp.body, env.defaults.max_response_bytes)
            .map_err(|err| match err {
                DecompressError::ResponseTooLarge(msg) | DecompressError::InvalidEncoding(msg) => (
                    DiagnosticCode::EffectFailed,
                    format!("HTTP effect '{effect_name}' decompression failed: {msg}"),
                ),
            })?;

    if body_bytes.is_empty() {
        return Err((
            DiagnosticCode::EffectFailed,
            format!("HTTP effect '{effect_name}' returned empty body, expected JSON"),
        ));
    }

    parse_json_strict(
        &body_bytes,
        env.defaults.max_response_bytes,
        MAX_NESTING_DEPTH,
    )
    .map_err(|pe| {
        (
            DiagnosticCode::EffectFailed,
            format!(
                "HTTP effect '{effect_name}' returned invalid JSON: {}",
                pe.message
            ),
        )
    })
}

async fn wait_for_cancel(cancel_flag: &AtomicBool) {
    while !cancel_flag.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
