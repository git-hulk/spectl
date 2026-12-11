use crate::compiler::{
    is_forbidden_transport_header, is_sensitive_env_name, sha256_prefixed, validate_base_url,
    validate_static_path_segment,
};
use crate::error::{Diagnostic, DiagnosticCode};
use crate::jsonpath::is_sensitive_header_name;
use crate::model::{
    AuthPresetConfig, HttpMethod, ProfileConfig, ProjectConfig, ProjectDefaults, ResetHookConfig,
    ServiceConfig, ServiceType, StringOrEnv,
};
use crate::schema::{SchemaKind, validate_against_schema};
use crate::value::{SpecNumber, SpecValue};
use std::collections::BTreeMap;
use std::path::Path;

pub fn compile_project_config(
    val: &SpecValue,
    display_file: &str,
) -> Result<ProjectConfig, Vec<Diagnostic>> {
    validate_against_schema(SchemaKind::Config, val, Some(display_file))?;
    let obj = val.as_object().expect("validated object");

    let name = obj["name"].as_str().expect("validated string").to_string();
    let spec_dir = obj
        .get("specDir")
        .and_then(SpecValue::as_str)
        .unwrap_or("specs")
        .to_string();
    let known_failures_file = obj
        .get("knownFailuresFile")
        .and_then(SpecValue::as_str)
        .map(str::to_string);

    let mut diags = Vec::new();
    for (field, rel) in [
        ("specDir", Some(spec_dir.as_str())),
        ("knownFailuresFile", known_failures_file.as_deref()),
    ] {
        if let Some(p) = rel
            && (Path::new(p).is_absolute()
                || Path::new(p)
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir)))
        {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::SchemaError,
                    format!("{field} '{p}' must be a contained relative path without '..'"),
                )
                .with_file(display_file)
                .with_path(format!("/{field}")),
            );
        }
    }

    let mut defaults = ProjectDefaults::default();
    if let Some(def_obj) = obj.get("defaults").and_then(SpecValue::as_object) {
        if let Some(v) = def_obj
            .get("stepTimeoutMs")
            .and_then(SpecValue::as_number)
            .and_then(SpecNumber::to_u64_exact)
        {
            defaults.step_timeout_ms = v;
        }
        if let Some(v) = def_obj
            .get("scenarioTimeoutMs")
            .and_then(SpecValue::as_number)
            .and_then(SpecNumber::to_u64_exact)
        {
            defaults.scenario_timeout_ms = v;
        }
        if let Some(v) = def_obj
            .get("teardownTimeoutMs")
            .and_then(SpecValue::as_number)
            .and_then(SpecNumber::to_u64_exact)
        {
            defaults.teardown_timeout_ms = v;
        }
        if let Some(v) = def_obj
            .get("maxRequestBytes")
            .and_then(SpecValue::as_number)
            .and_then(SpecNumber::to_u64_exact)
        {
            defaults.max_request_bytes = v as usize;
        }
        if let Some(v) = def_obj
            .get("maxResponseBytes")
            .and_then(SpecValue::as_number)
            .and_then(SpecNumber::to_u64_exact)
        {
            defaults.max_response_bytes = v as usize;
        }
    }

    let mut profiles = BTreeMap::new();
    let profiles_obj = obj["profiles"].as_object().expect("validated profiles");
    for (prof_name, prof_val) in profiles_obj {
        let prof_obj = prof_val.as_object().expect("validated profile");

        // 1. Compile profile-level `auth` presets
        let mut auth = BTreeMap::new();
        if let Some(auth_map) = prof_obj.get("auth").and_then(SpecValue::as_object) {
            for (auth_name, auth_val) in auth_map {
                let auth_obj = auth_val.as_object().expect("validated auth preset");
                let hdrs_obj = auth_obj["headers"].as_object().expect("validated headers");
                let mut norm_headers = BTreeMap::new();
                for (raw_h, h_val) in hdrs_obj {
                    let lower_h = raw_h.to_ascii_lowercase();
                    let hdr_path =
                        format!("/profiles/{prof_name}/auth/{auth_name}/headers/{raw_h}");
                    if http::header::HeaderName::from_bytes(lower_h.as_bytes()).is_err() {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                format!("invalid HTTP header name '{raw_h}'"),
                            )
                            .with_file(display_file)
                            .with_path(hdr_path),
                        );
                        continue;
                    }
                    if is_forbidden_transport_header(&lower_h) {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                format!("transport header '{raw_h}' cannot be set on auth preset"),
                            )
                            .with_file(display_file)
                            .with_path(hdr_path),
                        );
                        continue;
                    }
                    let parsed_val = parse_string_or_env(h_val);
                    if is_sensitive_header_name(&lower_h)
                        && matches!(parsed_val, StringOrEnv::Literal(_))
                    {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                format!(
                                    "sensitive header '{raw_h}' must use '{{env: VAR}}' instead of a literal string (§4.2)"
                                ),
                            )
                            .with_file(display_file)
                            .with_path(hdr_path),
                        );
                        continue;
                    }
                    if let StringOrEnv::Literal(ref lit) = parsed_val
                        && http::header::HeaderValue::from_str(lit).is_err()
                    {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                format!("invalid HTTP header value for '{raw_h}'"),
                            )
                            .with_file(display_file)
                            .with_path(hdr_path),
                        );
                        continue;
                    }
                    if norm_headers.insert(lower_h.clone(), parsed_val).is_some() {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                format!("duplicate case-insensitive auth header '{lower_h}'"),
                            )
                            .with_file(display_file)
                            .with_path(hdr_path),
                        );
                    }
                }
                auth.insert(
                    auth_name.clone(),
                    AuthPresetConfig {
                        headers: norm_headers,
                    },
                );
            }
        }

        // 1b. Compile optional profile-level `env` whitelist for script steps
        let mut env = BTreeMap::new();
        if let Some(env_map) = prof_obj.get("env").and_then(SpecValue::as_object) {
            for (env_key, env_val) in env_map {
                let env_path = format!("/profiles/{prof_name}/env/{env_key}");
                if env_key == "SPECTL_OUTPUT" {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::SchemaError,
                            "profile env cannot override reserved variable 'SPECTL_OUTPUT'",
                        )
                        .with_file(display_file)
                        .with_path(env_path),
                    );
                    continue;
                }

                let parsed_val = parse_string_or_env(env_val);
                if is_sensitive_env_name(env_key) && matches!(parsed_val, StringOrEnv::Literal(_)) {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::SchemaError,
                            format!(
                                "sensitive env variable '{env_key}' must use '{{env: VAR}}' instead of a literal string"
                            ),
                        )
                        .with_file(display_file)
                        .with_path(env_path),
                    );
                    continue;
                }

                if let StringOrEnv::Literal(ref lit) = parsed_val
                    && lit.contains('\0')
                {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::SchemaError,
                            format!("env variable '{env_key}' must not contain NUL bytes"),
                        )
                        .with_file(display_file)
                        .with_path(env_path),
                    );
                    continue;
                }

                env.insert(env_key.clone(), parsed_val);
            }
        }

        // 2. Compile profile `services`
        let mut services = BTreeMap::new();
        let services_obj = prof_obj["services"]
            .as_object()
            .expect("validated services");
        for (svc_name, svc_val) in services_obj {
            let svc_obj = svc_val.as_object().expect("validated service");
            let service_type = match svc_obj["type"].as_str().expect("validated type") {
                "HTTP" => ServiceType::Http,
                "GRAPHQL" => ServiceType::Graphql,
                _ => unreachable!(),
            };
            let base_url = parse_string_or_env(&svc_obj["baseUrl"]);
            if let StringOrEnv::Literal(ref lit_url) = base_url
                && let Err(msg) = validate_base_url(lit_url)
            {
                diags.push(
                    Diagnostic::new(DiagnosticCode::InvalidProfile, msg)
                        .with_file(display_file)
                        .with_path(format!("/profiles/{prof_name}/services/{svc_name}/baseUrl")),
                );
            }

            services.insert(
                svc_name.clone(),
                ServiceConfig {
                    service_type,
                    base_url,
                },
            );
        }

        // 3. Compile optional `reset` hook
        let mut reset = None;
        if let Some(reset_obj) = prof_obj.get("reset").and_then(SpecValue::as_object) {
            let resolved_reset_svc = match reset_obj.get("service").and_then(SpecValue::as_str) {
                Some(explicit) => match services.get(explicit) {
                    Some(scfg) if scfg.service_type == ServiceType::Http => {
                        Some(explicit.to_string())
                    }
                    Some(_) => {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                format!(
                                    "reset hook service '{explicit}' in profile '{prof_name}' must have type 'HTTP'"
                                ),
                            )
                            .with_file(display_file)
                            .with_path(format!("/profiles/{prof_name}/reset/service")),
                        );
                        None
                    }
                    None => {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::UnknownService,
                                format!(
                                    "reset hook references unknown service '{explicit}' in profile '{prof_name}'"
                                ),
                            )
                            .with_file(display_file)
                            .with_path(format!("/profiles/{prof_name}/reset/service")),
                        );
                        None
                    }
                },
                None => {
                    let http_svcs: Vec<&String> = services
                        .iter()
                        .filter_map(|(k, v)| (v.service_type == ServiceType::Http).then_some(k))
                        .collect();
                    match http_svcs.as_slice() {
                        [only] => Some((*only).clone()),
                        [] => {
                            diags.push(
                                Diagnostic::new(
                                    DiagnosticCode::UnknownService,
                                    format!(
                                        "reset hook in profile '{prof_name}' requires an 'HTTP' service"
                                    ),
                                )
                                .with_file(display_file)
                                .with_path(format!("/profiles/{prof_name}/reset")),
                            );
                            None
                        }
                        _ => {
                            diags.push(
                                Diagnostic::new(
                                    DiagnosticCode::SchemaError,
                                    format!(
                                        "profile '{prof_name}' has multiple 'HTTP' services; reset hook must specify 'service' explicitly"
                                    ),
                                )
                                .with_file(display_file)
                                .with_path(format!("/profiles/{prof_name}/reset")),
                            );
                            None
                        }
                    }
                }
            };

            let reset_auth = reset_obj
                .get("auth")
                .and_then(SpecValue::as_str)
                .map(str::to_string);
            if let Some(ref auth_name) = reset_auth
                && !auth.contains_key(auth_name)
            {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::UnknownAuth,
                        format!(
                            "reset hook references unknown auth '{auth_name}' in profile '{prof_name}'"
                        ),
                    )
                    .with_file(display_file)
                    .with_path(format!("/profiles/{prof_name}/reset/auth")),
                );
            }

            let method_str = reset_obj
                .get("method")
                .and_then(SpecValue::as_str)
                .unwrap_or("POST");
            let method = HttpMethod::parse(method_str).unwrap_or(HttpMethod::Post);
            let mut path = Vec::new();
            for seg_v in reset_obj["path"].as_array().expect("validated") {
                let s = seg_v.as_str().expect("validated");
                if let Err(msg) = validate_static_path_segment(s) {
                    diags.push(
                        Diagnostic::new(DiagnosticCode::SchemaError, msg)
                            .with_file(display_file)
                            .with_path(format!("/profiles/{prof_name}/reset/path")),
                    );
                } else {
                    path.push(s.to_string());
                }
            }
            let expected_status = match reset_obj.get("expectedStatus") {
                None => vec![200, 204],
                Some(SpecValue::Number(n)) => {
                    vec![n.to_u16_exact().expect("validated status integer")]
                }
                Some(SpecValue::Array(arr)) => arr
                    .iter()
                    .map(|v| {
                        v.as_number()
                            .and_then(SpecNumber::to_u16_exact)
                            .expect("validated status integer")
                    })
                    .collect(),
                _ => unreachable!(),
            };

            if let Some(svc) = resolved_reset_svc {
                reset = Some(ResetHookConfig {
                    service: svc,
                    auth: reset_auth,
                    method,
                    path,
                    expected_status,
                });
            }
        }

        let redact_values = prof_obj
            .get("redactValues")
            .and_then(SpecValue::as_bool)
            .unwrap_or(true);
        let trace_headers = prof_obj
            .get("traceHeaders")
            .and_then(SpecValue::as_bool)
            .unwrap_or(false);

        profiles.insert(
            prof_name.clone(),
            ProfileConfig {
                services,
                auth,
                env,
                reset,
                redact_values,
                trace_headers,
            },
        );
    }

    if !diags.is_empty() {
        return Err(diags);
    }

    let config_digest = sha256_prefixed(val.to_canonical_json().as_bytes());
    Ok(ProjectConfig {
        name,
        root_dir: None,
        spec_dir,
        known_failures_file,
        defaults,
        profiles,
        config_digest,
    })
}

fn parse_string_or_env(v: &SpecValue) -> StringOrEnv {
    match v {
        SpecValue::String(s) => StringOrEnv::Literal(s.clone()),
        SpecValue::Object(m) => {
            StringOrEnv::Env(m["env"].as_str().expect("validated env").to_string())
        }
        _ => unreachable!(),
    }
}
