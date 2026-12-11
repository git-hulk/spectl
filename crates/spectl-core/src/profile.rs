//! Logical profile binding validation and runtime `{env: VAR}` credential/baseUrl resolution.
//!
//! Separated physically from `crate::compiler` so the static compiler never reads runtime
//! environment credentials (§2.1).

use crate::compiler::{is_json_content_type, is_sensitive_env_name, validate_base_url};
use crate::error::{Diagnostic, DiagnosticCode};
use crate::model::{
    CompiledRequest, CompiledScenario, HttpMethod, ProjectConfig, ServiceConfig, ServiceType,
    StepOperation, StringOrEnv,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// Runtime-resolved service ready for HTTP / GraphQL execution.
#[derive(Debug, Clone)]
pub struct ResolvedService {
    pub service_type: ServiceType,
    pub base_url: url::Url,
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
    /// auth_name -> lowercase header_name -> resolved header value
    pub auth: BTreeMap<String, BTreeMap<String, String>>,
    /// profile.env key -> resolved environment value for script steps
    pub env: BTreeMap<String, String>,
    pub reset: Option<ResolvedResetHook>,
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
    let mut resolved_auth = BTreeMap::new();
    let mut resolved_env = BTreeMap::new();
    let mut secret_values = BTreeSet::new();

    if uses_script {
        for (env_key, env_src) in &prof.env {
            match env_src {
                StringOrEnv::Literal(s) => {
                    resolved_env.insert(env_key.clone(), s.clone());
                }
                StringOrEnv::Env(var) => match env_lookup(var) {
                    Some(v) if !v.is_empty() => {
                        if v.contains('\0') {
                            diags.push(Diagnostic::new(
                                DiagnosticCode::InvalidProfile,
                                format!(
                                    "environment variable '{var}' for profile env '{env_key}' contains NUL bytes"
                                ),
                            ));
                        } else {
                            if is_sensitive_env_name(env_key) || is_sensitive_env_name(var) {
                                secret_values.insert(v.clone());
                            }
                            resolved_env.insert(env_key.clone(), v);
                        }
                    }
                    _ => {
                        diags.push(Diagnostic::new(
                            DiagnosticCode::MissingEnv,
                            format!(
                                "missing or empty environment variable '{var}' for profile env '{env_key}' in profile '{profile_name}'"
                            ),
                        ));
                    }
                },
            }
        }
    }

    for svc_name in needed_services {
        let svc_cfg = &prof.services[&svc_name];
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
                    resolved_services.insert(
                        svc_name,
                        ResolvedService {
                            service_type: svc_cfg.service_type,
                            base_url,
                        },
                    );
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
        auth: resolved_auth,
        env: resolved_env,
        reset,
        redact_values: prof.redact_values,
        trace_headers: prof.trace_headers,
        secret_values: secret_values.into_iter().collect(),
    })
}
