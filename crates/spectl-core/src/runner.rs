use crate::adapter::AdapterDecodeOutcome;
use crate::adapter::graphql::{decode_graphql_response, prepare_graphql_request};
use crate::adapter::http::{decode_http_response_with_sse, prepare_http_request};
use crate::assertion::{
    Observation, evaluate_assertion, expected_evidence, extract_capture_value, resolve_selector,
};
use crate::effect::{
    ActiveEffects, EffectEvalEnv, EffectEvalMutable, StepEffectsOutcome, evaluate_step_effects,
    start_effect_sinks, stop_effect_sinks,
};
use crate::error::{Diagnostic, DiagnosticCode, ExitCode};
use crate::evidence::{
    AssertionEvidence, GateScenarioStatus, RawScenarioStatus, Report, ScenarioReport, StepEvidence,
    StepExecutionStatus, SuiteSummary, TypedValueEvidence, mask_secrets_and_controls,
};
use crate::jsonpath::Resolved;
use crate::known_failures::apply_known_failure_gate;
use crate::model::{
    CompiledRequest, CompiledScenario, CompiledStep, KnownFailuresLedger, ProjectDefaults,
    ResponseMode, RetryPolicy, StepOperation, StepPhase,
};
use crate::profile::{ResolvedEffectObserver, ResolvedProfile, ResolvedResetHook};
use crate::script::{
    ScriptExecContext, execute_script_step, run_profile_setup, run_profile_teardown,
    start_managed_services, stop_managed_services,
};
use crate::transport::{HttpTransport, RawHttpRequest};
use crate::value::SpecValue;
use chrono::Utc;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

static RUN_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub show_values: bool,
    pub force_redact_values: bool,
    pub require_all_pass: bool,
    pub capture_projections: bool,
    pub jobs: usize,
    pub cancel_flag: Arc<AtomicBool>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            show_values: false,
            force_redact_values: false,
            require_all_pass: false,
            capture_projections: false,
            jobs: 1,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// Validate `--jobs` concurrency against profile isolation invariants before execution.
pub fn validate_parallel_options(
    profile: &ResolvedProfile,
    jobs: usize,
) -> Result<(), Vec<Diagnostic>> {
    let mut diags = Vec::new();
    if jobs == 0 {
        diags.push(Diagnostic::new(
            DiagnosticCode::SchemaError,
            "--jobs must be at least 1",
        ));
        return Err(diags);
    }

    if jobs > 1 {
        let has_http_sink = profile
            .effects
            .values()
            .any(|obs| matches!(obs, ResolvedEffectObserver::HttpSink { .. }));
        if has_http_sink {
            diags.push(Diagnostic::new(
                DiagnosticCode::InvalidProfile,
                format!(
                    "--jobs {jobs} cannot be combined with shared HTTP_SINK effect observers in profile '{}'; use --jobs 1",
                    profile.name
                ),
            ));
        }

        if profile.reset.is_some() && !profile.trace_headers {
            diags.push(Diagnostic::new(
                DiagnosticCode::InvalidProfile,
                format!(
                    "--jobs {jobs} cannot be combined with profile '{}' reset hook unless traceHeaders: true is enabled for per-scenario isolation; use --jobs 1",
                    profile.name
                ),
            ));
        }
    }

    if diags.is_empty() { Ok(()) } else { Err(diags) }
}

/// Raw execution output for a single scenario before known-failure gating.
#[derive(Debug, Clone)]
pub struct RawScenarioExecution {
    pub raw_status: RawScenarioStatus,
    pub primary_status: RawScenarioStatus,
    pub teardown_status: RawScenarioStatus,
    pub duration: u64,
    pub steps: Vec<StepEvidence>,
    /// `(step_id, pointer_str) -> Option<SpecValue>` (`None` = Missing) captured before cleanup for `compare` mode (§9.2).
    pub projections: BTreeMap<(String, String), Option<SpecValue>>,
}

pub fn next_run_id() -> String {
    let seq = RUN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let ts = Utc::now().timestamp_millis();
    format!("run-{ts}-{seq}")
}

/// Determine whether `actual` values should be redacted given profile config and CLI flags (§4.2, §11.1, §12.2).
pub fn effective_redact_actual(profile: &ResolvedProfile, options: &RunOptions) -> bool {
    if options.force_redact_values || options.require_all_pass {
        return true;
    }
    if options.show_values {
        return false;
    }
    profile.redact_values
}

/// Run a suite of selected scenarios in `run` mode and build a complete `Report` (§8, §11.3).
pub async fn run_suite(
    scenarios: &[&CompiledScenario],
    profile: &ResolvedProfile,
    defaults: &ProjectDefaults,
    ledger: &KnownFailuresLedger,
    config_digest: Option<String>,
    options: &RunOptions,
) -> Report {
    let run_id = next_run_id();
    let started_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let suite_start = Instant::now();
    let mut scenario_reports = Vec::with_capacity(scenarios.len());
    let mut diagnostics = Vec::new();
    let mut interrupted = false;

    let mut setup_entered = false;
    let mut active_effects = ActiveEffects::default();
    let mut sink_guard = None;
    let mut service_guards = Vec::new();
    let mut startup_failed = false;

    if !scenarios.is_empty() {
        if options.cancel_flag.load(Ordering::SeqCst) {
            interrupted = true;
            startup_failed = true;
        } else {
            setup_entered = !profile.setup.is_empty() || !profile.teardown.is_empty();
            if let Err(diag) = run_profile_setup(profile, defaults, &options.cancel_flag).await {
                interrupted = options.cancel_flag.load(Ordering::SeqCst)
                    || diag.code == DiagnosticCode::Cancelled;
                diagnostics.push(diag);
                startup_failed = true;
            }
        }

        if !startup_failed {
            match start_effect_sinks(profile, defaults).await {
                Ok((ae, sg)) => {
                    active_effects = ae;
                    sink_guard = Some(sg);
                }
                Err(diag) => {
                    diagnostics.push(diag);
                    startup_failed = true;
                }
            }
        }

        if !startup_failed {
            match start_managed_services(profile, defaults, &options.cancel_flag).await {
                Ok(guards) => service_guards = guards,
                Err((partial, diag)) => {
                    service_guards = partial;
                    interrupted = options.cancel_flag.load(Ordering::SeqCst)
                        || diag.code == DiagnosticCode::Cancelled;
                    diagnostics.push(diag);
                    startup_failed = true;
                }
            }
        }
    }

    if startup_failed {
        for scen in scenarios {
            scenario_reports.push(not_run_scenario_report(scen));
        }
    } else if options.jobs <= 1 || scenarios.len() <= 1 {
        for (idx, scen) in scenarios.iter().enumerate() {
            if options.cancel_flag.load(Ordering::SeqCst) {
                interrupted = true;
                for rem in &scenarios[idx..] {
                    scenario_reports.push(not_run_scenario_report(rem));
                }
                break;
            }

            let raw_exec = execute_scenario_with_effects(
                scen,
                (profile, defaults, &active_effects),
                &run_id,
                options,
            )
            .await;
            if options.cancel_flag.load(Ordering::SeqCst) {
                interrupted = true;
            }

            scenario_reports.push(build_run_scenario_report(
                scen,
                &profile.name,
                raw_exec,
                ledger,
            ));

            if interrupted {
                for rem in &scenarios[idx + 1..] {
                    scenario_reports.push(not_run_scenario_report(rem));
                }
                break;
            }
        }
    } else {
        let effective_jobs = options.jobs.min(scenarios.len());
        let sem = Arc::new(tokio::sync::Semaphore::new(effective_jobs));
        let prof_arc = Arc::new(profile.clone());
        let defs_arc = Arc::new(defaults.clone());
        let ledger_arc = Arc::new(ledger.clone());
        let run_id_arc = Arc::new(run_id.clone());
        let opts_arc = Arc::new(options.clone());

        let mut join_set = tokio::task::JoinSet::new();
        let mut results: Vec<Option<ScenarioReport>> = vec![None; scenarios.len()];

        for (idx, scen) in scenarios.iter().enumerate() {
            if options.cancel_flag.load(Ordering::SeqCst) {
                interrupted = true;
                break;
            }

            let permit = tokio::select! {
                p = Arc::clone(&sem).acquire_owned() => match p {
                    Ok(p) => p,
                    Err(_) => break,
                },
                _ = wait_for_cancel(&options.cancel_flag) => {
                    interrupted = true;
                    break;
                }
            };

            if options.cancel_flag.load(Ordering::SeqCst) {
                drop(permit);
                interrupted = true;
                break;
            }

            let scen_owned = (*scen).clone();
            let prof_task = Arc::clone(&prof_arc);
            let defs_task = Arc::clone(&defs_arc);
            let ledger_task = Arc::clone(&ledger_arc);
            let eff_task = active_effects.clone();
            let run_id_task = Arc::clone(&run_id_arc);
            let opts_task = Arc::clone(&opts_arc);

            join_set.spawn(async move {
                let _permit = permit;
                let raw_exec = execute_scenario_with_effects(
                    &scen_owned,
                    (&prof_task, &defs_task, &eff_task),
                    &run_id_task,
                    &opts_task,
                )
                .await;
                let report =
                    build_run_scenario_report(&scen_owned, &prof_task.name, raw_exec, &ledger_task);
                (idx, report)
            });
        }

        while let Some(joined) = join_set.join_next().await {
            if let Ok((idx, rep)) = joined {
                results[idx] = Some(rep);
            }
        }

        if options.cancel_flag.load(Ordering::SeqCst) {
            interrupted = true;
        }

        for (idx, scen) in scenarios.iter().enumerate() {
            scenario_reports.push(
                results[idx]
                    .take()
                    .unwrap_or_else(|| not_run_scenario_report(scen)),
            );
        }
    }

    stop_managed_services(service_guards).await;
    if let Some(sg) = sink_guard {
        stop_effect_sinks(sg).await;
    }
    if setup_entered {
        diagnostics.extend(run_profile_teardown(profile, defaults).await);
    }

    let summary = compute_summary(scenarios.len(), &scenario_reports);
    let mut exit_code = compute_run_exit_code(&summary, interrupted, options.require_all_pass);
    if !interrupted
        && !diagnostics.is_empty()
        && matches!(exit_code, ExitCode::Success | ExitCode::FailureGate)
    {
        exit_code = ExitCode::RuntimeError;
    }

    Report {
        api_version: "spectl/v1alpha1".to_string(),
        kind: "Report".to_string(),
        mode: "run".to_string(),
        run_id,
        engine_version: env!("CARGO_PKG_VERSION").to_string(),
        profile: Some(profile.name.clone()),
        reference_profile: None,
        candidate_profile: None,
        config_digest,
        known_failures_digest: ledger.digest.clone(),
        started_at,
        duration: suite_start.elapsed().as_millis() as u64,
        interrupted,
        require_all_pass: options.require_all_pass,
        summary,
        scenarios: scenario_reports,
        diagnostics,
        exit_code: exit_code.as_i32(),
    }
}

pub fn compute_summary(selected: usize, reports: &[ScenarioReport]) -> SuiteSummary {
    let mut sum = SuiteSummary {
        selected,
        ..SuiteSummary::default()
    };
    for r in reports {
        match r.status {
            GateScenarioStatus::Pass => sum.pass += 1,
            GateScenarioStatus::Fail => sum.fail += 1,
            GateScenarioStatus::Error => sum.error += 1,
            GateScenarioStatus::Xfail => sum.xfail += 1,
            GateScenarioStatus::Xpass => sum.xpass += 1,
            GateScenarioStatus::NotRun => sum.not_run += 1,
        }
    }
    sum
}

pub fn compute_run_exit_code(
    summary: &SuiteSummary,
    interrupted: bool,
    require_all_pass: bool,
) -> ExitCode {
    if interrupted {
        return ExitCode::Interrupted;
    }
    if summary.selected == 0 {
        return ExitCode::NoMatch;
    }
    if summary.error > 0 || summary.not_run > 0 {
        return ExitCode::RuntimeError;
    }
    if summary.fail > 0 || summary.xpass > 0 || (require_all_pass && summary.xfail > 0) {
        return ExitCode::FailureGate;
    }
    ExitCode::Success
}

pub fn preflight_invalid_report(
    mode: &str,
    profile: Option<String>,
    reference_profile: Option<String>,
    candidate_profile: Option<String>,
    require_all_pass: bool,
    diagnostics: Vec<Diagnostic>,
    exit_code: ExitCode,
) -> Report {
    Report {
        api_version: "spectl/v1alpha1".to_string(),
        kind: "Report".to_string(),
        mode: mode.to_string(),
        run_id: next_run_id(),
        engine_version: env!("CARGO_PKG_VERSION").to_string(),
        profile,
        reference_profile,
        candidate_profile,
        config_digest: None,
        known_failures_digest: None,
        started_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        duration: 0,
        interrupted: false,
        require_all_pass,
        summary: SuiteSummary::default(),
        scenarios: Vec::new(),
        diagnostics,
        exit_code: exit_code.as_i32(),
    }
}

pub fn not_run_scenario_report(scen: &CompiledScenario) -> ScenarioReport {
    let mut steps = Vec::new();
    for s in scen
        .setup
        .iter()
        .chain(scen.steps.iter())
        .chain(scen.teardown.iter())
    {
        steps.push(not_run_step_evidence(s));
    }
    ScenarioReport {
        spec_id: scen.metadata.id.clone(),
        spec_digest: scen.digest.clone(),
        complexity: scen.metadata.complexity,
        raw_status: Some(RawScenarioStatus::NotRun),
        status: GateScenarioStatus::NotRun,
        primary_status: Some(RawScenarioStatus::NotRun),
        teardown_status: Some(RawScenarioStatus::NotRun),
        code: None,
        duration: 0,
        waiver: None,
        steps: Some(steps),
        reference: None,
        candidate: None,
        differences: None,
    }
}

fn not_run_step_evidence(step: &CompiledStep) -> StepEvidence {
    StepEvidence {
        id: step.id.clone(),
        phase: step.phase.as_str().to_string(),
        status: StepExecutionStatus::NotRun,
        http_status: None,
        exit_code: None,
        duration: None,
        code: None,
        message: None,
        missing_variables: None,
        skip_reason: None,
        assertions: Vec::new(),
    }
}

/// Execute a single Scenario end-to-end with isolated HTTP client, variable store,
/// optional profile reset hook, deadlines, and cleanup guarantees (§8.1–§8.4).
pub async fn execute_scenario_raw(
    scen: &CompiledScenario,
    profile: &ResolvedProfile,
    defaults: &ProjectDefaults,
    run_id: &str,
    options: &RunOptions,
) -> RawScenarioExecution {
    let empty_effects = ActiveEffects::default();
    execute_scenario_with_effects(scen, (profile, defaults, &empty_effects), run_id, options).await
}

pub(crate) async fn execute_scenario_with_effects(
    scen: &CompiledScenario,
    env: (&ResolvedProfile, &ProjectDefaults, &ActiveEffects),
    run_id: &str,
    options: &RunOptions,
) -> RawScenarioExecution {
    let (profile, defaults, active_effects) = env;
    let scen_start = Instant::now();
    let redact_actual = effective_redact_actual(profile, options);
    let mut extra_headers = BTreeMap::new();
    if profile.trace_headers {
        extra_headers.insert("x-spectl-run-id".to_string(), run_id.to_string());
        extra_headers.insert("x-spectl-scenario-id".to_string(), scen.metadata.id.clone());
    }

    let transport = match HttpTransport::new_isolated() {
        Ok(t) => t,
        Err(te) => {
            let mut steps = Vec::new();
            for s in scen
                .setup
                .iter()
                .chain(scen.steps.iter())
                .chain(scen.teardown.iter())
            {
                let mut ev = not_run_step_evidence(s);
                if steps.is_empty() {
                    ev.status = StepExecutionStatus::Error;
                    ev.code = Some(te.code);
                    ev.message = Some(mask_secrets_and_controls(
                        &te.message,
                        &profile.secret_values,
                    ));
                }
                steps.push(ev);
            }
            return RawScenarioExecution {
                raw_status: RawScenarioStatus::Error,
                primary_status: RawScenarioStatus::Error,
                teardown_status: RawScenarioStatus::NotRun,
                duration: scen_start.elapsed().as_millis() as u64,
                steps,
                projections: BTreeMap::new(),
            };
        }
    };

    // Optional per-scenario environment reset hook (v1.1 §4.2)
    if let Some(ref reset_hook) = profile.reset
        && let Err(msg) =
            execute_reset_hook(reset_hook, profile, defaults, &transport, &extra_headers).await
    {
        let mut steps = Vec::new();
        for (i, s) in scen
            .setup
            .iter()
            .chain(scen.steps.iter())
            .chain(scen.teardown.iter())
            .enumerate()
        {
            let mut ev = not_run_step_evidence(s);
            if i == 0 {
                ev.status = StepExecutionStatus::Error;
                ev.code = Some(DiagnosticCode::ResetFailed);
                ev.message = Some(mask_secrets_and_controls(&msg, &profile.secret_values));
            }
            steps.push(ev);
        }
        return RawScenarioExecution {
            raw_status: RawScenarioStatus::Error,
            primary_status: RawScenarioStatus::Error,
            teardown_status: RawScenarioStatus::NotRun,
            duration: scen_start.elapsed().as_millis() as u64,
            steps,
            projections: BTreeMap::new(),
        };
    }

    let mut variables: BTreeMap<String, SpecValue> = BTreeMap::new();
    let mut projections: BTreeMap<(String, String), Option<SpecValue>> = BTreeMap::new();
    let mut step_evidences: Vec<StepEvidence> =
        Vec::with_capacity(scen.setup.len() + scen.steps.len() + scen.teardown.len());

    let main_deadline = scen_start + Duration::from_millis(defaults.scenario_timeout);
    let mut primary_status = RawScenarioStatus::Pass;

    // 1. Setup phase (fail-fast)
    for (idx, step) in scen.setup.iter().enumerate() {
        let ev = execute_single_step(
            step,
            profile,
            defaults,
            &transport,
            active_effects,
            &mut variables,
            &mut projections,
            &extra_headers,
            main_deadline,
            redact_actual,
            options,
        )
        .await;
        let st_status = ev.status;
        step_evidences.push(ev);
        if st_status != StepExecutionStatus::Pass {
            primary_status = match st_status {
                StepExecutionStatus::Fail => RawScenarioStatus::Fail,
                _ => RawScenarioStatus::Error,
            };
            for rem in &scen.setup[idx + 1..] {
                step_evidences.push(not_run_step_evidence(rem));
            }
            for rem in &scen.steps {
                step_evidences.push(not_run_step_evidence(rem));
            }
            break;
        }
    }

    // 2. Business steps phase (fail-fast, only if setup succeeded)
    if primary_status == RawScenarioStatus::Pass {
        for (idx, step) in scen.steps.iter().enumerate() {
            let ev = execute_single_step(
                step,
                profile,
                defaults,
                &transport,
                active_effects,
                &mut variables,
                &mut projections,
                &extra_headers,
                main_deadline,
                redact_actual,
                options,
            )
            .await;
            let st_status = ev.status;
            step_evidences.push(ev);
            if st_status != StepExecutionStatus::Pass {
                primary_status = match st_status {
                    StepExecutionStatus::Fail => RawScenarioStatus::Fail,
                    _ => RawScenarioStatus::Error,
                };
                for rem in &scen.steps[idx + 1..] {
                    step_evidences.push(not_run_step_evidence(rem));
                }
                break;
            }
        }
    }

    // 3. Teardown phase (always runs with independent teardown deadline, attempting every eligible step §8.2)
    let teardown_deadline = Instant::now() + Duration::from_millis(defaults.teardown_timeout);
    let mut teardown_status = RawScenarioStatus::Pass;
    let mut skipped_required_teardown = false;

    for step in &scen.teardown {
        let missing: Vec<String> = step
            .requires
            .iter()
            .filter(|var| !variables.contains_key(*var))
            .cloned()
            .collect();
        if !missing.is_empty() {
            skipped_required_teardown = true;
            step_evidences.push(StepEvidence {
                id: step.id.clone(),
                phase: StepPhase::Teardown.as_str().to_string(),
                status: StepExecutionStatus::Skipped,
                http_status: None,
                exit_code: None,
                duration: Some(0),
                code: None,
                message: None,
                missing_variables: Some(missing.clone()),
                skip_reason: Some(format!(
                    "missing required captured variable(s): {}",
                    missing.join(", ")
                )),
                assertions: Vec::new(),
            });
            continue;
        }

        // Teardown still runs best-effort even after Ctrl-C cancellation using its independent teardown budget (§8.3)
        let teardown_opts = RunOptions {
            cancel_flag: Arc::new(AtomicBool::new(false)),
            ..options.clone()
        };
        let ev = execute_single_step(
            step,
            profile,
            defaults,
            &transport,
            active_effects,
            &mut variables,
            &mut projections,
            &extra_headers,
            teardown_deadline,
            redact_actual,
            &teardown_opts,
        )
        .await;
        if ev.status != StepExecutionStatus::Pass {
            teardown_status = RawScenarioStatus::Error;
        }
        step_evidences.push(ev);
    }

    // Aggregate primary + teardown outcomes (§8.2):
    // - If primary PASS is followed by a required teardown that could not execute (SKIPPED), classify ERROR!
    // - If teardown failed/errored/timed out, aggregate status becomes ERROR while retaining primary_status.
    let raw_status = if teardown_status != RawScenarioStatus::Pass {
        RawScenarioStatus::Error
    } else if primary_status == RawScenarioStatus::Pass && skipped_required_teardown {
        teardown_status = RawScenarioStatus::Error;
        RawScenarioStatus::Error
    } else {
        primary_status
    };

    RawScenarioExecution {
        raw_status,
        primary_status,
        teardown_status,
        duration: scen_start.elapsed().as_millis() as u64,
        steps: step_evidences,
        projections,
    }
}

async fn execute_reset_hook(
    hook: &ResolvedResetHook,
    profile: &ResolvedProfile,
    defaults: &ProjectDefaults,
    transport: &HttpTransport,
    extra_headers: &BTreeMap<String, String>,
) -> Result<(), String> {
    let service = profile
        .services
        .get(&hook.service)
        .ok_or_else(|| format!("reset service '{}' not resolved", hook.service))?;
    let mut url = service.base_url.clone();
    {
        let mut path_mut = url
            .path_segments_mut()
            .map_err(|()| "invalid reset baseUrl".to_string())?;
        path_mut.pop_if_empty();
        for seg in &hook.path {
            path_mut.push(seg);
        }
    }
    let mut headers = extra_headers.clone();
    if let Some(ref auth_name) = hook.auth
        && let Some(ahdrs) = profile.auth.get(auth_name)
    {
        for (k, v) in ahdrs {
            headers.insert(k.clone(), v.clone());
        }
    }
    let req = RawHttpRequest {
        method: hook.method.to_http_method(),
        url,
        headers,
        body: None,
    };
    let resp = transport
        .send_bounded(
            req,
            Duration::from_millis(defaults.step_timeout),
            defaults.max_request_bytes,
            defaults.max_response_bytes,
        )
        .await
        .map_err(|te| format!("reset hook request failed ({}): {}", te.code, te.message))?;
    if !hook.expected_status.contains(&resp.status) {
        return Err(format!(
            "reset hook returned HTTP {}, expected {:?}",
            resp.status, hook.expected_status
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn execute_single_step(
    step: &CompiledStep,
    profile: &ResolvedProfile,
    defaults: &ProjectDefaults,
    transport: &HttpTransport,
    active_effects: &ActiveEffects,
    variables: &mut BTreeMap<String, SpecValue>,
    projections: &mut BTreeMap<(String, String), Option<SpecValue>>,
    extra_headers: &BTreeMap<String, String>,
    phase_deadline: Instant,
    redact_actual: bool,
    options: &RunOptions,
) -> StepEvidence {
    if options.cancel_flag.load(Ordering::SeqCst) {
        return StepEvidence {
            id: step.id.clone(),
            phase: step.phase.as_str().to_string(),
            status: StepExecutionStatus::Error,
            http_status: None,
            exit_code: None,
            duration: Some(0),
            code: Some(DiagnosticCode::Cancelled),
            message: Some("execution cancelled by signal".to_string()),
            missing_variables: None,
            skip_reason: None,
            assertions: Vec::new(),
        };
    }

    let step_wall_start = Instant::now();
    let Some(remaining_phase) = phase_deadline.checked_duration_since(step_wall_start) else {
        return StepEvidence {
            id: step.id.clone(),
            phase: step.phase.as_str().to_string(),
            status: StepExecutionStatus::Error,
            http_status: None,
            exit_code: None,
            duration: Some(0),
            code: Some(DiagnosticCode::Timeout),
            message: Some("phase deadline expired before step execution".to_string()),
            missing_variables: None,
            skip_reason: None,
            assertions: Vec::new(),
        };
    };

    if step.phase != StepPhase::Teardown {
        active_effects.clear_all();
    }

    let configured_step_timeout = step
        .timeout
        .map(|t| t.min(defaults.step_timeout))
        .unwrap_or(defaults.step_timeout);
    let effective_timeout = Duration::from_millis(configured_step_timeout).min(remaining_phase);

    let request_op = match &step.operation {
        StepOperation::Request(req) => req,
        StepOperation::Script(script_plan) => {
            return execute_script_step(
                step,
                script_plan,
                ScriptExecContext {
                    profile,
                    defaults,
                    effective_timeout,
                    cancel_flag: &options.cancel_flag,
                },
                variables,
            )
            .await;
        }
    };

    let service = profile.service_for_request(request_op);

    let raw_req_res = match request_op {
        CompiledRequest::Http(http_plan) => {
            prepare_http_request(http_plan, service, &profile.auth, variables, extra_headers)
        }
        CompiledRequest::Graphql(gql_plan) => {
            prepare_graphql_request(gql_plan, service, &profile.auth, variables, extra_headers)
        }
    };

    let raw_req = match raw_req_res {
        Ok(r) => r,
        Err(te) => {
            return StepEvidence {
                id: step.id.clone(),
                phase: step.phase.as_str().to_string(),
                status: StepExecutionStatus::Error,
                http_status: None,
                exit_code: None,
                duration: Some(0),
                code: Some(te.code),
                message: Some(mask_secrets_and_controls(
                    &te.message,
                    &profile.secret_values,
                )),
                missing_variables: None,
                skip_reason: None,
                assertions: Vec::new(),
            };
        }
    };

    let sse_options = match request_op {
        CompiledRequest::Http(http_plan) if http_plan.response == ResponseMode::Sse => {
            http_plan.sse.as_ref()
        }
        _ => None,
    };

    let retry_policy = resolve_step_retry_policy(step, request_op, profile);
    let max_attempts = retry_policy.map(|p| p.max_attempts).unwrap_or(1).max(1);

    let mut attempt: u8 = 1;
    let raw_resp = loop {
        if attempt > 1 && step.phase != StepPhase::Teardown {
            active_effects.clear_all();
        }

        let Some(rem_phase) = phase_deadline.checked_duration_since(Instant::now()) else {
            return StepEvidence {
                id: step.id.clone(),
                phase: step.phase.as_str().to_string(),
                status: StepExecutionStatus::Error,
                http_status: None,
                exit_code: None,
                duration: None,
                code: Some(DiagnosticCode::Timeout),
                message: Some("phase deadline expired before retry attempt".to_string()),
                missing_variables: None,
                skip_reason: None,
                assertions: Vec::new(),
            };
        };
        let attempt_timeout = Duration::from_millis(configured_step_timeout).min(rem_phase);

        // Race request send against cancellation signal so Ctrl-C aborts promptly (§8.3)
        let send_res = tokio::select! {
            res = transport.send_bounded_with_sse(
                raw_req.clone(),
                attempt_timeout,
                defaults.max_request_bytes,
                defaults.max_response_bytes,
                sse_options,
            ) => res,
            _ = wait_for_cancel(&options.cancel_flag) => {
                Err(crate::transport::TransportError {
                    code: DiagnosticCode::Cancelled,
                    message: "execution interrupted by user".to_string(),
                })
            }
        };

        match send_res {
            Ok(resp) => {
                let should_retry = attempt < max_attempts
                    && !options.cancel_flag.load(Ordering::SeqCst)
                    && retry_policy.is_some_and(|p| p.retry_on_status.contains(&resp.status))
                    && !status_expectations_satisfied(step, resp.status, variables);
                if !should_retry {
                    break resp;
                }

                let policy = retry_policy.expect("checked retry policy");
                let retry_after_ms = parse_retry_after_ms(&resp.headers);
                if !sleep_retry_backoff(
                    policy,
                    attempt,
                    retry_after_ms,
                    phase_deadline,
                    &options.cancel_flag,
                )
                .await
                {
                    if options.cancel_flag.load(Ordering::SeqCst) {
                        return StepEvidence {
                            id: step.id.clone(),
                            phase: step.phase.as_str().to_string(),
                            status: StepExecutionStatus::Error,
                            http_status: None,
                            exit_code: None,
                            duration: None,
                            code: Some(DiagnosticCode::Cancelled),
                            message: Some("execution interrupted by user".to_string()),
                            missing_variables: None,
                            skip_reason: None,
                            assertions: Vec::new(),
                        };
                    }
                    break resp;
                }
                attempt += 1;
            }
            Err(te) => {
                let retryable_code = matches!(
                    te.code,
                    DiagnosticCode::ConnectError
                        | DiagnosticCode::Timeout
                        | DiagnosticCode::BodyReadError
                );
                let should_retry = attempt < max_attempts
                    && retryable_code
                    && !options.cancel_flag.load(Ordering::SeqCst)
                    && retry_policy.is_some_and(|p| p.retry_on_transport_error);

                if should_retry {
                    let policy = retry_policy.expect("checked retry policy");
                    if sleep_retry_backoff(
                        policy,
                        attempt,
                        None,
                        phase_deadline,
                        &options.cancel_flag,
                    )
                    .await
                    {
                        attempt += 1;
                        continue;
                    }
                    if options.cancel_flag.load(Ordering::SeqCst) {
                        return StepEvidence {
                            id: step.id.clone(),
                            phase: step.phase.as_str().to_string(),
                            status: StepExecutionStatus::Error,
                            http_status: None,
                            exit_code: None,
                            duration: None,
                            code: Some(DiagnosticCode::Cancelled),
                            message: Some("execution interrupted by user".to_string()),
                            missing_variables: None,
                            skip_reason: None,
                            assertions: Vec::new(),
                        };
                    }
                }

                return StepEvidence {
                    id: step.id.clone(),
                    phase: step.phase.as_str().to_string(),
                    status: StepExecutionStatus::Error,
                    http_status: None,
                    exit_code: None,
                    duration: None,
                    code: Some(te.code),
                    message: Some(mask_secrets_and_controls(
                        &te.message,
                        &profile.secret_values,
                    )),
                    missing_variables: None,
                    skip_reason: None,
                    assertions: Vec::new(),
                };
            }
        }
    };

    let decode_outcome = match request_op {
        CompiledRequest::Http(http_plan) => decode_http_response_with_sse(
            raw_resp,
            http_plan.response,
            defaults.max_response_bytes,
            http_plan.sse.as_ref(),
        ),
        CompiledRequest::Graphql(gql_plan) => {
            decode_graphql_response(raw_resp, gql_plan.errors, defaults.max_response_bytes)
        }
    };

    let obs = match decode_outcome {
        AdapterDecodeOutcome::Valid(o) => o,
        AdapterDecodeOutcome::ContractFailure {
            http_status,
            duration,
            code,
            message,
        } => {
            let st = if step.phase == StepPhase::Teardown {
                StepExecutionStatus::Error
            } else {
                StepExecutionStatus::Fail
            };
            return StepEvidence {
                id: step.id.clone(),
                phase: step.phase.as_str().to_string(),
                status: st,
                http_status: Some(http_status),
                exit_code: None,
                duration: Some(duration),
                code: Some(code),
                message: Some(mask_secrets_and_controls(&message, &profile.secret_values)),
                missing_variables: None,
                skip_reason: None,
                assertions: Vec::new(),
            };
        }
        AdapterDecodeOutcome::ExecutionError {
            http_status,
            duration,
            code,
            message,
        } => {
            return StepEvidence {
                id: step.id.clone(),
                phase: step.phase.as_str().to_string(),
                status: StepExecutionStatus::Error,
                http_status: Some(http_status),
                exit_code: None,
                duration: Some(duration),
                code: Some(code),
                message: Some(mask_secrets_and_controls(&message, &profile.secret_values)),
                missing_variables: None,
                skip_reason: None,
                assertions: Vec::new(),
            };
        }
    };

    let mut assertion_evidences = Vec::with_capacity(step.expect.len());
    let mut all_passed = true;

    for assertion in &step.expect {
        let outcome = match evaluate_assertion(&obs, assertion, variables) {
            Ok(outcome) => outcome,
            Err(te) => {
                return StepEvidence {
                    id: step.id.clone(),
                    phase: step.phase.as_str().to_string(),
                    status: StepExecutionStatus::Error,
                    http_status: Some(obs.status),
                    exit_code: None,
                    duration: Some(obs.duration),
                    code: Some(te.code),
                    message: Some(te.message),
                    missing_variables: None,
                    skip_reason: None,
                    assertions: assertion_evidences,
                };
            }
        };
        if outcome.passed {
            assertion_evidences.push(AssertionEvidence {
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
            all_passed = false;
            // HTTP `status` actuals are always safe to show; other actuals follow `redact_actual`.
            let safe_unredacted = assertion.selector.is_status();
            let expected_ev = expected_evidence(
                &assertion.op,
                outcome.expected.as_ref(),
                redact_actual,
                &profile.secret_values,
            );
            let actual_ev = TypedValueEvidence::from_optional_value(
                outcome.actual.as_ref(),
                redact_actual && !safe_unredacted,
                &profile.secret_values,
            );
            assertion_evidences.push(AssertionEvidence {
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

    if !all_passed {
        let st = if step.phase == StepPhase::Teardown {
            StepExecutionStatus::Error
        } else {
            StepExecutionStatus::Fail
        };
        let step_code = if step.phase == StepPhase::Teardown {
            Some(DiagnosticCode::TeardownFailed)
        } else {
            Some(DiagnosticCode::AssertionMismatch)
        };
        return StepEvidence {
            id: step.id.clone(),
            phase: step.phase.as_str().to_string(),
            status: st,
            http_status: Some(obs.status),
            exit_code: None,
            duration: Some(obs.duration),
            code: step_code,
            message: None,
            missing_variables: None,
            skip_reason: None,
            assertions: assertion_evidences,
        };
    }

    // Execute captures only after ALL assertions pass (§5.2)
    for (var_name, cap_src) in &step.capture {
        match extract_capture_value(&obs, cap_src) {
            Ok(Some(captured_val)) => {
                variables.insert(var_name.clone(), captured_val);
            }
            Ok(None) => {
                return StepEvidence {
                    id: step.id.clone(),
                    phase: step.phase.as_str().to_string(),
                    status: StepExecutionStatus::Error,
                    http_status: Some(obs.status),
                    exit_code: None,
                    duration: Some(obs.duration),
                    code: Some(DiagnosticCode::CaptureMissing),
                    message: Some(format!(
                        "capture variable '{var_name}' ({}) resolved to missing value",
                        cap_src.display_target()
                    )),
                    missing_variables: None,
                    skip_reason: None,
                    assertions: assertion_evidences,
                };
            }
            Err(msg) => {
                return StepEvidence {
                    id: step.id.clone(),
                    phase: step.phase.as_str().to_string(),
                    status: StepExecutionStatus::Error,
                    http_status: Some(obs.status),
                    exit_code: None,
                    duration: Some(obs.duration),
                    code: Some(DiagnosticCode::CaptureMissing),
                    message: Some(msg),
                    missing_variables: None,
                    skip_reason: None,
                    assertions: assertion_evidences,
                };
            }
        }
    }

    // Record diff projections if requested (§9.2)
    if options.capture_projections && step.phase == StepPhase::Steps {
        for sel in &step.diff {
            match resolve_selector(&obs, sel) {
                Resolved::Present(v) => {
                    projections.insert(
                        (step.id.clone(), sel.projection_key()),
                        Some(v.into_owned()),
                    );
                }
                Resolved::Missing => {
                    projections.insert((step.id.clone(), sel.projection_key()), None);
                }
            }
        }
    }

    if !step.effects.is_empty() {
        let eff_outcome = evaluate_step_effects(
            step,
            &EffectEvalEnv {
                profile,
                defaults,
                transport,
                active_effects,
                extra_headers,
                phase_deadline,
                redact_actual,
                capture_projections: options.capture_projections,
                cancel_flag: &options.cancel_flag,
            },
            &mut EffectEvalMutable {
                variables,
                projections,
                assertion_evidences: &mut assertion_evidences,
            },
        )
        .await;

        let total_duration = step_wall_start.elapsed().as_millis() as u64;
        return match eff_outcome {
            StepEffectsOutcome::Pass => StepEvidence {
                id: step.id.clone(),
                phase: step.phase.as_str().to_string(),
                status: StepExecutionStatus::Pass,
                http_status: Some(obs.status),
                exit_code: None,
                duration: Some(total_duration),
                code: None,
                message: None,
                missing_variables: None,
                skip_reason: None,
                assertions: assertion_evidences,
            },
            StepEffectsOutcome::AssertionFailed => StepEvidence {
                id: step.id.clone(),
                phase: step.phase.as_str().to_string(),
                status: StepExecutionStatus::Fail,
                http_status: Some(obs.status),
                exit_code: None,
                duration: Some(total_duration),
                code: Some(DiagnosticCode::AssertionMismatch),
                message: None,
                missing_variables: None,
                skip_reason: None,
                assertions: assertion_evidences,
            },
            StepEffectsOutcome::Error(code, msg) => StepEvidence {
                id: step.id.clone(),
                phase: step.phase.as_str().to_string(),
                status: StepExecutionStatus::Error,
                http_status: Some(obs.status),
                exit_code: None,
                duration: Some(total_duration),
                code: Some(code),
                message: Some(mask_secrets_and_controls(&msg, &profile.secret_values)),
                missing_variables: None,
                skip_reason: None,
                assertions: assertion_evidences,
            },
        };
    }

    StepEvidence {
        id: step.id.clone(),
        phase: step.phase.as_str().to_string(),
        status: StepExecutionStatus::Pass,
        http_status: Some(obs.status),
        exit_code: None,
        duration: Some(obs.duration),
        code: None,
        message: None,
        missing_variables: None,
        skip_reason: None,
        assertions: assertion_evidences,
    }
}

fn resolve_step_retry_policy<'a>(
    step: &'a CompiledStep,
    request_op: &CompiledRequest,
    profile: &'a ResolvedProfile,
) -> Option<&'a RetryPolicy> {
    if let Some(ref policy) = step.retry {
        return Some(policy);
    }
    if let Some(ref prof_retry) = profile.retry
        && let CompiledRequest::Http(http_plan) = request_op
        && prof_retry.methods.contains(&http_plan.method)
    {
        return Some(&prof_retry.policy);
    }
    None
}

fn status_expectations_satisfied(
    step: &CompiledStep,
    status: u16,
    variables: &BTreeMap<String, SpecValue>,
) -> bool {
    let dummy_obs = Observation {
        status,
        headers: BTreeMap::new(),
        body_kind: ResponseMode::Empty,
        body: SpecValue::Null,
        duration: 0,
    };
    let mut saw_status = false;
    for assertion in &step.expect {
        if assertion.selector.is_status() {
            saw_status = true;
            if !evaluate_assertion(&dummy_obs, assertion, variables).is_ok_and(|o| o.passed) {
                return false;
            }
        }
    }
    saw_status
}

fn parse_retry_after_ms(headers: &BTreeMap<String, Vec<Option<String>>>) -> Option<u64> {
    let raw = headers.get("retry-after")?.first()?.as_deref()?.trim();
    let secs: u64 = raw.parse().ok()?;
    Some(secs.saturating_mul(1000))
}

async fn sleep_retry_backoff(
    policy: &RetryPolicy,
    attempt: u8,
    retry_after_ms: Option<u64>,
    phase_deadline: Instant,
    cancel_flag: &AtomicBool,
) -> bool {
    let shift = u32::from(attempt.saturating_sub(1)).min(16);
    let exp_ms = policy
        .backoff
        .saturating_mul(1u64 << shift)
        .min(policy.max_backoff);
    let delay_ms = match retry_after_ms {
        Some(ra) => ra.min(policy.max_backoff),
        None => exp_ms,
    };

    let Some(remaining) = phase_deadline.checked_duration_since(Instant::now()) else {
        return false;
    };
    if remaining.is_zero() {
        return false;
    }

    let sleep_dur = Duration::from_millis(delay_ms);
    if sleep_dur >= remaining {
        return false;
    }

    tokio::select! {
        _ = tokio::time::sleep(sleep_dur) => !cancel_flag.load(Ordering::SeqCst),
        _ = wait_for_cancel(cancel_flag) => false,
    }
}

fn build_run_scenario_report(
    scen: &CompiledScenario,
    profile_name: &str,
    raw_exec: RawScenarioExecution,
    ledger: &KnownFailuresLedger,
) -> ScenarioReport {
    let (gate_status, waiver) = apply_known_failure_gate(scen, profile_name, &raw_exec, ledger);
    ScenarioReport {
        spec_id: scen.metadata.id.clone(),
        spec_digest: scen.digest.clone(),
        complexity: scen.metadata.complexity,
        raw_status: Some(raw_exec.raw_status),
        status: gate_status,
        primary_status: Some(raw_exec.primary_status),
        teardown_status: Some(raw_exec.teardown_status),
        code: None,
        duration: raw_exec.duration,
        waiver,
        steps: Some(raw_exec.steps),
        reference: None,
        candidate: None,
        differences: None,
    }
}

pub(crate) async fn wait_for_cancel(cancel_flag: &AtomicBool) {
    while !cancel_flag.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
