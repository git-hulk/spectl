//! Logical profile binding validation and runtime `{env: VAR}` credential/baseUrl resolution.
//!
//! Separated physically from `crate::compiler` so the static compiler never reads runtime
//! environment credentials (§2.1).

use crate::compiler::{
    is_json_content_type, is_sensitive_env_name, urls_share_host_port, validate_base_url,
    validate_http_sink_listen_url,
};
use crate::effect::passes_on_empty_sink;
use crate::error::{Diagnostic, DiagnosticCode};
use crate::model::{
    CompiledRequest, CompiledScenario, ConfigScriptConfig, EffectObserverConfig, HttpMethod,
    HttpSinkRouteConfig, ProfileRetryConfig, ProjectConfig, ScriptShell, ServiceConfig,
    ServiceReadyConfig, ServiceType, StepOperation, StringOrEnv,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct ResolvedScript {
    pub shell: ScriptShell,
    pub working_dir: Option<String>,
    pub env: BTreeMap<String, String>,
    pub run: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedProfileHook {
    pub id: String,
    pub script: ResolvedScript,
    pub timeout: Option<u64>,
}

/// Runtime-resolved service ready for HTTP / GraphQL execution (and optional daemon lifecycle).
#[derive(Debug, Clone)]
pub struct ResolvedService {
    pub service_type: ServiceType,
    pub base_url: url::Url,
    pub script: Option<ResolvedScript>,
    pub ready: ServiceReadyConfig,
    pub reuse_existing: bool,
}

#[derive(Debug, Clone)]
pub enum ResolvedEffectObserver {
    HttpSink {
        listen: url::Url,
        routes: Vec<HttpSinkRouteConfig>,
    },
    Script {
        script: ResolvedScript,
        timeout: Option<u64>,
    },
    Http {
        service: String,
        auth: Option<String>,
        method: HttpMethod,
        path: Vec<String>,
        expected_status: Vec<u16>,
    },
}

#[derive(Debug, Clone)]
pub struct ResolvedResetHook {
    pub service: String,
    pub auth: Option<String>,
    pub method: HttpMethod,
    pub path: Vec<String>,
    pub expected_status: Vec<u16>,
}

/// Runtime-resolved profile scoped to the selected scenarios (§4.2).
#[derive(Debug, Clone)]
pub struct ResolvedProfile {
    pub name: String,
    pub root_dir: Option<PathBuf>,
    pub services: BTreeMap<String, ResolvedService>,
    pub effects: BTreeMap<String, ResolvedEffectObserver>,
    /// auth_name -> lowercase header_name -> resolved header value
    pub auth: BTreeMap<String, BTreeMap<String, String>>,
    /// profile.env key -> resolved environment value for script steps
    pub env: BTreeMap<String, String>,
    pub setup: Vec<ResolvedProfileHook>,
    pub teardown: Vec<ResolvedProfileHook>,
    pub reset: Option<ResolvedResetHook>,
    pub retry: Option<ProfileRetryConfig>,
    pub redact_values: bool,
    pub trace_headers: bool,
    /// Non-empty secret strings read from `{env: VAR}` for masking in `--show-values` mode (§12.2).
    pub secret_values: Vec<String>,
}

impl ResolvedProfile {
    /// Look up the resolved service for a validated `CompiledRequest` (explicit or single-service default).
    pub fn service_for_request(&self, req: &CompiledRequest) -> &ResolvedService {
        if let Some(explicit) = req.service() {
            &self.services[explicit]
        } else {
            let expected = req.expected_service_type();
            self.services
                .values()
                .find(|s| s.service_type == expected)
                .expect("validated default service for type")
        }
    }
}

/// Resolve which configured service name a `CompiledRequest` binds to in `services`.
pub fn resolve_request_service_name<'a>(
    req: &'a CompiledRequest,
    services: &'a BTreeMap<String, ServiceConfig>,
    profile_name: &str,
    step_id: &str,
) -> Result<&'a str, (DiagnosticCode, String)> {
    let expected_type = req.expected_service_type();
    if let Some(svc_name) = req.service() {
        let Some(svc_cfg) = services.get(svc_name) else {
            return Err((
                DiagnosticCode::UnknownService,
                format!("service '{svc_name}' is not configured in profile '{profile_name}'"),
            ));
        };
        if svc_cfg.service_type != expected_type {
            return Err((
                DiagnosticCode::UnknownService,
                format!(
                    "step '{step_id}' uses '{}' request, but service '{svc_name}' in profile '{profile_name}' has type '{}'",
                    expected_type.as_str(),
                    svc_cfg.service_type.as_str()
                ),
            ));
        }
        Ok(svc_name)
    } else {
        let matching: Vec<&str> = services
            .iter()
            .filter_map(|(k, v)| (v.service_type == expected_type).then_some(k.as_str()))
            .collect();
        match matching.as_slice() {
            [only] => Ok(*only),
            [] => Err((
                DiagnosticCode::UnknownService,
                format!(
                    "step '{step_id}' omits 'request.service', and profile '{profile_name}' has no '{}' service configured",
                    expected_type.as_str()
                ),
            )),
            many => Err((
                DiagnosticCode::SchemaError,
                format!(
                    "step '{step_id}' omits 'request.service', which is ambiguous because profile '{profile_name}' configures multiple '{}' services ({})",
                    expected_type.as_str(),
                    many.join(", ")
                ),
            )),
        }
    }
}

/// Validate logical service/auth bindings and header conflicts for a set of scenarios against a named profile
/// WITHOUT reading environment variables (§4.2, §5.4, §11.1, A44).
pub fn validate_logical_profile_bindings(
    config: &ProjectConfig,
    profile_name: &str,
    scenarios: &[&CompiledScenario],
) -> Result<(), Vec<Diagnostic>> {
    let Some(prof) = config.profiles.get(profile_name) else {
        return Err(vec![Diagnostic::new(
            DiagnosticCode::InvalidProfile,
            format!("unknown profile '{profile_name}'"),
        )]);
    };

    let mut diags = Vec::new();
    for scen in scenarios {
        for step in scen
            .setup
            .iter()
            .chain(scen.steps.iter())
            .chain(scen.teardown.iter())
        {
            let StepOperation::Request(ref req) = step.operation else {
                continue;
            };

            if let Err((code, msg)) =
                resolve_request_service_name(req, &prof.services, profile_name, &step.id)
            {
                diags.push(
                    Diagnostic::new(code, msg)
                        .with_file(&scen.file)
                        .with_spec(&scen.metadata.id)
                        .with_step(&step.id),
                );
            }

            if let Some(auth_name) = req.auth() {
                match prof.auth.get(auth_name) {
                    None => {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::UnknownAuth,
                                format!(
                                    "auth '{auth_name}' is not configured in profile '{profile_name}'"
                                ),
                            )
                            .with_file(&scen.file)
                            .with_spec(&scen.metadata.id)
                            .with_step(&step.id),
                        );
                    }
                    Some(auth_cfg) => {
                        if req.expected_service_type() == ServiceType::Graphql {
                            for forbidden in ["content-type", "accept"] {
                                if auth_cfg.headers.contains_key(forbidden) {
                                    diags.push(
                                        Diagnostic::new(
                                            DiagnosticCode::SchemaError,
                                            format!(
                                                "GraphQL auth preset '{auth_name}' must not override '{forbidden}' header (§6.3)"
                                            ),
                                        )
                                        .with_file(&scen.file)
                                        .with_spec(&scen.metadata.id)
                                        .with_step(&step.id),
                                    );
                                }
                            }
                        }
                        for step_hdr in req.headers().keys() {
                            if auth_cfg.headers.contains_key(step_hdr) {
                                diags.push(
                                    Diagnostic::new(
                                        DiagnosticCode::SchemaError,
                                        format!(
                                            "header '{step_hdr}' conflicts between auth '{auth_name}' and step '{}' (§6.1)",
                                            step.id
                                        ),
                                    )
                                    .with_file(&scen.file)
                                    .with_spec(&scen.metadata.id)
                                    .with_step(&step.id),
                                );
                            }
                        }
                    }
                }
            }

            for eff_chk in &step.effects {
                match prof.effects.get(&eff_chk.effect) {
                    None => {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::UnknownEffect,
                                format!(
                                    "effect '{}' is not configured in profile '{profile_name}'",
                                    eff_chk.effect
                                ),
                            )
                            .with_file(&scen.file)
                            .with_spec(&scen.metadata.id)
                            .with_step(&step.id),
                        );
                    }
                    Some(EffectObserverConfig::HttpSink { .. }) if eff_chk.params.is_some() => {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                format!(
                                    "effect '{}' in profile '{profile_name}' has type 'HTTP_SINK' and does not accept 'params'",
                                    eff_chk.effect
                                ),
                            )
                            .with_file(&scen.file)
                            .with_spec(&scen.metadata.id)
                            .with_step(&step.id),
                        );
                    }
                    Some(EffectObserverConfig::HttpSink { .. })
                        if eff_chk.eventually.is_some() && passes_on_empty_sink(eff_chk) =>
                    {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                format!(
                                    "effect '{}' uses 'eventually', but its assertions already pass before HTTP_SINK receives a request; use 'consistently' to check the whole window",
                                    eff_chk.effect
                                ),
                            )
                            .with_file(&scen.file)
                            .with_spec(&scen.metadata.id)
                            .with_step(&step.id),
                        );
                    }
                    Some(_) => {}
                }
            }
        }
    }

    if diags.is_empty() { Ok(()) } else { Err(diags) }
}

/// Resolve runtime environment variables and base URLs for ONLY the services/auth presets referenced
/// by the selected scenarios (plus profile reset hook, if configured) using `env_lookup` (§4.2, A05, A44).
pub fn resolve_profile_for_scenarios<F>(
    config: &ProjectConfig,
    profile_name: &str,
    scenarios: &[&CompiledScenario],
    mut env_lookup: F,
) -> Result<ResolvedProfile, Vec<Diagnostic>>
where
    F: FnMut(&str) -> Option<String>,
{
    validate_logical_profile_bindings(config, profile_name, scenarios)?;
    let prof = &config.profiles[profile_name];

    let mut needed_services: BTreeSet<String> = BTreeSet::new();
    let mut needed_effects: BTreeSet<String> = BTreeSet::new();
    let mut needed_auth: BTreeSet<String> = BTreeSet::new();
    let mut uses_script = false;
    for scen in scenarios {
        for step in scen
            .setup
            .iter()
            .chain(scen.steps.iter())
            .chain(scen.teardown.iter())
        {
            match &step.operation {
                StepOperation::Request(req) => {
                    let svc_name =
                        resolve_request_service_name(req, &prof.services, profile_name, &step.id)
                            .expect("validated service binding");
                    needed_services.insert(svc_name.to_string());
                    if let Some(auth_name) = req.auth() {
                        needed_auth.insert(auth_name.to_string());
                    }
                }
                StepOperation::Script(_) => {
                    uses_script = true;
                }
            }
            for eff_chk in &step.effects {
                needed_effects.insert(eff_chk.effect.clone());
            }
        }
    }
    for eff_name in &needed_effects {
        if let Some(eff_cfg) = prof.effects.get(eff_name) {
            match eff_cfg {
                EffectObserverConfig::Http {
                    service,
                    auth: eff_auth,
                    ..
                } => {
                    needed_services.insert(service.clone());
                    if let Some(a) = eff_auth {
                        needed_auth.insert(a.clone());
                    }
                }
                EffectObserverConfig::Script { .. } => {
                    uses_script = true;
                }
                EffectObserverConfig::HttpSink { .. } => {}
            }
        }
    }
    if let Some(ref rst) = prof.reset {
        needed_services.insert(rst.service.clone());
        if let Some(ref auth_name) = rst.auth {
            needed_auth.insert(auth_name.clone());
        }
    }

    let mut diags = Vec::new();
    let mut resolved_services = BTreeMap::new();
    let mut resolved_effects = BTreeMap::new();
    let mut resolved_auth = BTreeMap::new();
    let mut resolved_env = BTreeMap::new();
    let mut resolved_setup = Vec::with_capacity(prof.setup.len());
    let mut resolved_teardown = Vec::with_capacity(prof.teardown.len());
    let mut secret_values = BTreeSet::new();

    // First pass: resolve directly needed services' baseUrls
    let mut needed_urls: BTreeMap<String, url::Url> = BTreeMap::new();
    let mut needed_origins: BTreeSet<(String, String, Option<u16>)> = BTreeSet::new();
    for svc_name in &needed_services {
        let svc_cfg = &prof.services[svc_name];
        let url_str = match &svc_cfg.base_url {
            StringOrEnv::Literal(s) => Some(s.clone()),
            StringOrEnv::Env(var) => match env_lookup(var) {
                Some(v) if !v.is_empty() => Some(v),
                _ => {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::MissingEnv,
                        format!(
                            "missing or empty environment variable '{var}' for service '{svc_name}' baseUrl in profile '{profile_name}'"
                        ),
                    ));
                    None
                }
            },
        };

        if let Some(raw) = url_str {
            match validate_base_url(&raw) {
                Ok(base_url) => {
                    needed_origins.insert(url_origin_key(&base_url));
                    needed_urls.insert(svc_name.clone(), base_url);
                }
                Err(msg) => {
                    diags.push(Diagnostic::new(
                        DiagnosticCode::InvalidProfile,
                        format!(
                            "invalid resolved baseUrl for service '{svc_name}' in profile '{profile_name}': {msg}"
                        ),
                    ));
                }
            }
        }
    }

    // Auto-include any managed sibling service in the same profile sharing `(scheme, host, port)`
    // with a needed service (e.g., single-process HTTP + GraphQL server).
    for (cand_name, cand_cfg) in &prof.services {
        if needed_services.contains(cand_name) || cand_cfg.script.is_none() {
            continue;
        }
        let cand_raw = match &cand_cfg.base_url {
            StringOrEnv::Literal(s) => Some(s.clone()),
            StringOrEnv::Env(var) => env_lookup(var).filter(|v| !v.is_empty()),
        };
        if let Some(raw) = cand_raw
            && let Ok(parsed) = validate_base_url(&raw)
            && needed_origins.contains(&url_origin_key(&parsed))
        {
            needed_services.insert(cand_name.clone());
            needed_urls.insert(cand_name.clone(), parsed);
        }
    }

    let mut managed_origins: BTreeMap<(String, String, Option<u16>), String> = BTreeMap::new();
    for svc_name in &needed_services {
        let svc_cfg = &prof.services[svc_name];
        let Some(base_url) = needed_urls.get(svc_name).cloned() else {
            continue;
        };

        let resolved_script = if let Some(ref scr_cfg) = svc_cfg.script {
            let origin_key = url_origin_key(&base_url);
            if let Some(prev_svc) = managed_origins.insert(origin_key, svc_name.clone()) {
                diags.push(Diagnostic::new(
                    DiagnosticCode::InvalidProfile,
                    format!(
                        "services '{prev_svc}' and '{svc_name}' in profile '{profile_name}' both declare 'script' on the same resolved host:port"
                    ),
                ));
            }
            let mut sink = EnvResolveSink {
                secret_values: &mut secret_values,
                diags: &mut diags,
            };
            Some(resolve_config_script(
                scr_cfg,
                &format!("service '{svc_name}' script in profile '{profile_name}'"),
                &mut env_lookup,
                &mut sink,
            ))
        } else {
            None
        };

        resolved_services.insert(
            svc_name.clone(),
            ResolvedService {
                service_type: svc_cfg.service_type,
                base_url,
                script: resolved_script,
                ready: svc_cfg.ready.clone(),
                reuse_existing: svc_cfg.reuse_existing,
            },
        );
    }

    let mut resolved_sink_urls: Vec<(String, url::Url)> = Vec::new();
    for eff_name in &needed_effects {
        let eff_cfg = &prof.effects[eff_name];
        match eff_cfg {
            EffectObserverConfig::HttpSink { listen, routes } => {
                let raw_opt = match listen {
                    StringOrEnv::Literal(s) => Some(s.clone()),
                    StringOrEnv::Env(var) => match env_lookup(var) {
                        Some(v) if !v.is_empty() => Some(v),
                        _ => {
                            diags.push(Diagnostic::new(
                                DiagnosticCode::MissingEnv,
                                format!(
                                    "missing or empty environment variable '{var}' for HTTP_SINK effect '{eff_name}' listen URL in profile '{profile_name}'"
                                ),
                            ));
                            None
                        }
                    },
                };
                if let Some(raw) = raw_opt {
                    match validate_http_sink_listen_url(&raw) {
                        Ok(parsed) => {
                            for (svc_name, svc_res) in &resolved_services {
                                if urls_share_host_port(&parsed, &svc_res.base_url) {
                                    diags.push(Diagnostic::new(
                                        DiagnosticCode::InvalidProfile,
                                        format!(
                                            "HTTP_SINK effect '{eff_name}' listen URL collides with service '{svc_name}' baseUrl in profile '{profile_name}'"
                                        ),
                                    ));
                                }
                            }
                            for (prev_eff, prev_url) in &resolved_sink_urls {
                                if urls_share_host_port(&parsed, prev_url) {
                                    diags.push(Diagnostic::new(
                                        DiagnosticCode::InvalidProfile,
                                        format!(
                                            "HTTP_SINK effects '{prev_eff}' and '{eff_name}' listen on the same host:port in profile '{profile_name}'"
                                        ),
                                    ));
                                }
                            }
                            resolved_sink_urls.push((eff_name.clone(), parsed.clone()));
                            resolved_effects.insert(
                                eff_name.clone(),
                                ResolvedEffectObserver::HttpSink {
                                    listen: parsed,
                                    routes: routes.clone(),
                                },
                            );
                        }
                        Err(msg) => {
                            diags.push(Diagnostic::new(
                                DiagnosticCode::InvalidProfile,
                                format!(
                                    "invalid resolved listen URL for HTTP_SINK effect '{eff_name}' in profile '{profile_name}': {msg}"
                                ),
                            ));
                        }
                    }
                }
            }
            EffectObserverConfig::Script { script, timeout } => {
                let mut sink = EnvResolveSink {
                    secret_values: &mut secret_values,
                    diags: &mut diags,
                };
                let resolved_scr = resolve_config_script(
                    script,
                    &format!("effect '{eff_name}' script in profile '{profile_name}'"),
                    &mut env_lookup,
                    &mut sink,
                );
                resolved_effects.insert(
                    eff_name.clone(),
                    ResolvedEffectObserver::Script {
                        script: resolved_scr,
                        timeout: *timeout,
                    },
                );
            }
            EffectObserverConfig::Http {
                service,
                auth: eff_auth,
                method,
                path,
                expected_status,
            } => {
                resolved_effects.insert(
                    eff_name.clone(),
                    ResolvedEffectObserver::Http {
                        service: service.clone(),
                        auth: eff_auth.clone(),
                        method: *method,
                        path: path.clone(),
                        expected_status: expected_status.clone(),
                    },
                );
            }
        }
    }

    for hook in &prof.setup {
        let mut sink = EnvResolveSink {
            secret_values: &mut secret_values,
            diags: &mut diags,
        };
        let scr = resolve_config_script(
            &hook.script,
            &format!("profile setup '{}' in profile '{profile_name}'", hook.id),
            &mut env_lookup,
            &mut sink,
        );
        resolved_setup.push(ResolvedProfileHook {
            id: hook.id.clone(),
            script: scr,
            timeout: hook.timeout,
        });
    }

    for hook in &prof.teardown {
        let mut sink = EnvResolveSink {
            secret_values: &mut secret_values,
            diags: &mut diags,
        };
        let scr = resolve_config_script(
            &hook.script,
            &format!("profile teardown '{}' in profile '{profile_name}'", hook.id),
            &mut env_lookup,
            &mut sink,
        );
        resolved_teardown.push(ResolvedProfileHook {
            id: hook.id.clone(),
            script: scr,
            timeout: hook.timeout,
        });
    }

    let any_managed_service = resolved_services.values().any(|s| s.script.is_some());
    let needs_profile_env = uses_script
        || any_managed_service
        || !resolved_setup.is_empty()
        || !resolved_teardown.is_empty();

    if needs_profile_env {
        let mut sink = EnvResolveSink {
            secret_values: &mut secret_values,
            diags: &mut diags,
        };
        resolved_env = resolve_env_map(
            &prof.env,
            &format!("profile env in profile '{profile_name}'"),
            &mut env_lookup,
            &mut sink,
        );
    }

    for auth_name in needed_auth {
        let auth_cfg = &prof.auth[&auth_name];
        let mut hdrs = BTreeMap::new();
        for (h_name, h_src) in &auth_cfg.headers {
            match h_src {
                StringOrEnv::Literal(s) => {
                    hdrs.insert(h_name.clone(), s.clone());
                }
                StringOrEnv::Env(var) => match env_lookup(var) {
                    Some(v) if !v.is_empty() => {
                        if http::header::HeaderValue::from_str(&v).is_err() {
                            diags.push(Diagnostic::new(
                                DiagnosticCode::InvalidProfile,
                                format!(
                                    "environment variable '{var}' produced an invalid HTTP header value for '{h_name}'"
                                ),
                            ));
                        } else {
                            secret_values.insert(v.clone());
                            hdrs.insert(h_name.clone(), v);
                        }
                    }
                    _ => {
                        diags.push(Diagnostic::new(
                            DiagnosticCode::MissingEnv,
                            format!(
                                "missing or empty environment variable '{var}' for auth '{auth_name}' in profile '{profile_name}'"
                            ),
                        ));
                    }
                },
            }
        }
        resolved_auth.insert(auth_name, hdrs);
    }

    if diags.is_empty() {
        for scen in scenarios {
            for step in scen
                .setup
                .iter()
                .chain(scen.steps.iter())
                .chain(scen.teardown.iter())
            {
                if let StepOperation::Request(CompiledRequest::Http(ref h)) = step.operation
                    && h.json.is_some()
                    && let Some(ref auth_name) = h.auth
                    && let Some(ahdrs) = resolved_auth.get(auth_name)
                    && let Some(ct) = ahdrs.get("content-type")
                    && !is_json_content_type(ct)
                {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::InvalidProfile,
                            format!(
                                "auth '{auth_name}' sets non-JSON content-type for HTTP JSON step '{}'",
                                step.id
                            ),
                        )
                        .with_file(&scen.file)
                        .with_spec(&scen.metadata.id)
                        .with_step(&step.id),
                    );
                }
            }
        }
    }

    if !diags.is_empty() {
        return Err(diags);
    }

    let reset = prof.reset.as_ref().map(|r| ResolvedResetHook {
        service: r.service.clone(),
        auth: r.auth.clone(),
        method: r.method,
        path: r.path.clone(),
        expected_status: r.expected_status.clone(),
    });

    Ok(ResolvedProfile {
        name: profile_name.to_string(),
        root_dir: config.root_dir.clone(),
        services: resolved_services,
        effects: resolved_effects,
        auth: resolved_auth,
        env: resolved_env,
        setup: resolved_setup,
        teardown: resolved_teardown,
        reset,
        retry: prof.retry.clone(),
        redact_values: prof.redact_values,
        trace_headers: prof.trace_headers,
        secret_values: secret_values.into_iter().collect(),
    })
}

fn url_origin_key(u: &url::Url) -> (String, String, Option<u16>) {
    (
        u.scheme().to_ascii_lowercase(),
        u.host_str().unwrap_or("").to_ascii_lowercase(),
        u.port_or_known_default(),
    )
}

struct EnvResolveSink<'a> {
    secret_values: &'a mut BTreeSet<String>,
    diags: &'a mut Vec<Diagnostic>,
}

fn resolve_config_script<F>(
    scr: &ConfigScriptConfig,
    context: &str,
    env_lookup: &mut F,
    sink: &mut EnvResolveSink<'_>,
) -> ResolvedScript
where
    F: FnMut(&str) -> Option<String>,
{
    let env = resolve_env_map(&scr.env, context, env_lookup, sink);
    ResolvedScript {
        shell: scr.shell,
        working_dir: scr.working_dir.clone(),
        env,
        run: scr.run.clone(),
    }
}

fn resolve_env_map<F>(
    src_map: &BTreeMap<String, StringOrEnv>,
    context: &str,
    env_lookup: &mut F,
    sink: &mut EnvResolveSink<'_>,
) -> BTreeMap<String, String>
where
    F: FnMut(&str) -> Option<String>,
{
    let mut out_map = BTreeMap::new();
    for (env_key, env_src) in src_map {
        match env_src {
            StringOrEnv::Literal(s) => {
                out_map.insert(env_key.clone(), s.clone());
            }
            StringOrEnv::Env(var) => match env_lookup(var) {
                Some(v) if !v.is_empty() => {
                    if v.contains('\0') {
                        sink.diags.push(Diagnostic::new(
                            DiagnosticCode::InvalidProfile,
                            format!(
                                "environment variable '{var}' for '{env_key}' in {context} contains NUL bytes"
                            ),
                        ));
                    } else {
                        if is_sensitive_env_name(env_key) || is_sensitive_env_name(var) {
                            sink.secret_values.insert(v.clone());
                        }
                        out_map.insert(env_key.clone(), v);
                    }
                }
                _ => {
                    sink.diags.push(Diagnostic::new(
                        DiagnosticCode::MissingEnv,
                        format!(
                            "missing or empty environment variable '{var}' for '{env_key}' in {context}"
                        ),
                    ));
                }
            },
        }
    }
    out_map
}
