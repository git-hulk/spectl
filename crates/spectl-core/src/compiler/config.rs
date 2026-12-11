use crate::compiler::{
    is_forbidden_transport_header, is_sensitive_env_name, sha256_prefixed, validate_base_url,
    validate_static_path_segment,
};
use crate::error::{Diagnostic, DiagnosticCode};
use crate::jsonpath::is_sensitive_header_name;
use crate::model::{
    AuthPresetConfig, ConfigScriptConfig, HttpMethod, ProfileConfig, ProfileHookConfig,
    ProjectConfig, ProjectDefaults, ResetHookConfig, ScriptShell, ServiceConfig,
    ServiceReadyConfig, ServiceType, StringOrEnv,
};
use crate::schema::{SchemaKind, validate_against_schema};
use crate::value::{SpecNumber, SpecValue};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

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

        // 1c. Compile optional profile-level `setup` and `teardown` suite hooks
        let mut seen_hook_ids = BTreeSet::new();
        let mut setup = Vec::new();
        if let Some(setup_arr) = prof_obj.get("setup").and_then(SpecValue::as_array) {
            for (idx, item) in setup_arr.iter().enumerate() {
                let path_prefix = format!("/profiles/{prof_name}/setup/{idx}");
                setup.push(compile_profile_hook(
                    item,
                    &HookCompileCtx {
                        display_file,
                        path_prefix: &path_prefix,
                    },
                    &mut seen_hook_ids,
                    &mut diags,
                ));
            }
        }

        let mut teardown = Vec::new();
        if let Some(td_arr) = prof_obj.get("teardown").and_then(SpecValue::as_array) {
            for (idx, item) in td_arr.iter().enumerate() {
                let path_prefix = format!("/profiles/{prof_name}/teardown/{idx}");
                teardown.push(compile_profile_hook(
                    item,
                    &HookCompileCtx {
                        display_file,
                        path_prefix: &path_prefix,
                    },
                    &mut seen_hook_ids,
                    &mut diags,
                ));
            }
        }

        // 2. Compile profile `services`
        let mut services = BTreeMap::new();
        let mut managed_literal_origins: BTreeMap<(String, String, Option<u16>), String> =
            BTreeMap::new();
        let services_obj = prof_obj["services"]
            .as_object()
            .expect("validated services");
        for (svc_name, svc_val) in services_obj {
            let svc_obj = svc_val.as_object().expect("validated service");
            let svc_path = format!("/profiles/{prof_name}/services/{svc_name}");
            let service_type = match svc_obj["type"].as_str().expect("validated type") {
                "HTTP" => ServiceType::Http,
                "GRAPHQL" => ServiceType::Graphql,
                _ => unreachable!(),
            };
            let base_url = parse_string_or_env(&svc_obj["baseUrl"]);
            let mut literal_origin_key = None;
            if let StringOrEnv::Literal(ref lit_url) = base_url {
                match validate_base_url(lit_url) {
                    Ok(parsed) => {
                        literal_origin_key = Some((
                            parsed.scheme().to_ascii_lowercase(),
                            parsed.host_str().unwrap_or("").to_ascii_lowercase(),
                            parsed.port_or_known_default(),
                        ));
                    }
                    Err(msg) => {
                        diags.push(
                            Diagnostic::new(DiagnosticCode::InvalidProfile, msg)
                                .with_file(display_file)
                                .with_path(format!("{svc_path}/baseUrl")),
                        );
                    }
                }
            }

            let script = svc_obj.get("script").map(|scr_v| {
                let scr_path = format!("{svc_path}/script");
                compile_config_script(
                    scr_v,
                    &HookCompileCtx {
                        display_file,
                        path_prefix: &scr_path,
                    },
                    &mut diags,
                )
            });

            if script.is_none() {
                if svc_obj.contains_key("ready") {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::SchemaError,
                            format!(
                                "service '{svc_name}' in profile '{prof_name}' declares 'ready' without 'script'"
                            ),
                        )
                        .with_file(display_file)
                        .with_path(format!("{svc_path}/ready")),
                    );
                }
                if svc_obj.contains_key("reuseExisting") {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::SchemaError,
                            format!(
                                "service '{svc_name}' in profile '{prof_name}' declares 'reuseExisting' without 'script'"
                            ),
                        )
                        .with_file(display_file)
                        .with_path(format!("{svc_path}/reuseExisting")),
                    );
                }
            } else if let Some(origin_key) = literal_origin_key
                && let Some(prev_svc) = managed_literal_origins.insert(origin_key, svc_name.clone())
            {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::InvalidProfile,
                        format!(
                            "services '{prev_svc}' and '{svc_name}' in profile '{prof_name}' both declare 'script' on the same host:port"
                        ),
                    )
                    .with_file(display_file)
                    .with_path(format!("{svc_path}/script")),
                );
            }

            let reuse_existing = svc_obj
                .get("reuseExisting")
                .and_then(SpecValue::as_bool)
                .unwrap_or(false);

            let mut ready = ServiceReadyConfig::default();
            if let Some(r_obj) = svc_obj.get("ready").and_then(SpecValue::as_object) {
                let ready_path_ctx = format!("{svc_path}/ready");
                if let Some(p_arr) = r_obj.get("path").and_then(SpecValue::as_array) {
                    let mut segs = Vec::with_capacity(p_arr.len());
                    for seg_v in p_arr {
                        let s = seg_v.as_str().expect("validated segment");
                        if let Err(msg) = validate_static_path_segment(s) {
                            diags.push(
                                Diagnostic::new(DiagnosticCode::SchemaError, msg)
                                    .with_file(display_file)
                                    .with_path(format!("{ready_path_ctx}/path")),
                            );
                        } else {
                            segs.push(s.to_string());
                        }
                    }
                    ready.path = Some(segs);
                }

                if let Some(exp_v) = r_obj.get("expectedStatus") {
                    if ready.path.is_none() {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                "'ready.expectedStatus' requires 'ready.path' to be specified",
                            )
                            .with_file(display_file)
                            .with_path(format!("{ready_path_ctx}/expectedStatus")),
                        );
                    } else {
                        ready.expected_status = match exp_v {
                            SpecValue::Number(n) => {
                                vec![n.to_u16_exact().expect("validated status integer")]
                            }
                            SpecValue::Array(arr) => arr
                                .iter()
                                .map(|v| {
                                    v.as_number()
                                        .and_then(SpecNumber::to_u16_exact)
                                        .expect("validated status integer")
                                })
                                .collect(),
                            _ => unreachable!(),
                        };
                    }
                }

                if let Some(t) = r_obj
                    .get("timeoutMs")
                    .and_then(SpecValue::as_number)
                    .and_then(SpecNumber::to_u64_exact)
                {
                    ready.timeout_ms = t;
                }
                if let Some(iv) = r_obj
                    .get("intervalMs")
                    .and_then(SpecValue::as_number)
                    .and_then(SpecNumber::to_u64_exact)
                {
                    ready.interval_ms = iv;
                }
            }

            services.insert(
                svc_name.clone(),
                ServiceConfig {
                    service_type,
                    base_url,
                    script,
                    ready,
                    reuse_existing,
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
                setup,
                teardown,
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

struct HookCompileCtx<'a> {
    display_file: &'a str,
    path_prefix: &'a str,
}

fn compile_profile_hook(
    hook_val: &SpecValue,
    ctx: &HookCompileCtx<'_>,
    seen_ids: &mut BTreeSet<String>,
    diags: &mut Vec<Diagnostic>,
) -> ProfileHookConfig {
    let h_obj = hook_val.as_object().expect("validated profile hook");
    let id = h_obj["id"].as_str().expect("validated hook id").to_string();
    if !seen_ids.insert(id.clone()) {
        diags.push(
            Diagnostic::new(
                DiagnosticCode::DuplicateId,
                format!("duplicate profile hook ID '{id}'"),
            )
            .with_file(ctx.display_file)
            .with_path(format!("{}/id", ctx.path_prefix)),
        );
    }

    let timeout_ms = h_obj
        .get("timeoutMs")
        .and_then(SpecValue::as_number)
        .and_then(SpecNumber::to_u64_exact);

    let scr_prefix = format!("{}/script", ctx.path_prefix);
    let script = compile_config_script(
        &h_obj["script"],
        &HookCompileCtx {
            display_file: ctx.display_file,
            path_prefix: &scr_prefix,
        },
        diags,
    );

    ProfileHookConfig {
        id,
        script,
        timeout_ms,
    }
}

fn compile_config_script(
    scr_val: &SpecValue,
    ctx: &HookCompileCtx<'_>,
    diags: &mut Vec<Diagnostic>,
) -> ConfigScriptConfig {
    let scr_obj = scr_val.as_object().expect("validated config script");
    let shell = match scr_obj.get("shell").and_then(SpecValue::as_str) {
        None | Some("bash") => ScriptShell::Bash,
        Some("sh") => ScriptShell::Sh,
        Some("python3") => ScriptShell::Python3,
        _ => unreachable!(),
    };

    let mut working_dir = None;
    if let Some(wd) = scr_obj.get("workingDir").and_then(SpecValue::as_str) {
        let p = Path::new(wd);
        if p.is_absolute()
            || p.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::SchemaError,
                    format!(
                        "script workingDir '{wd}' must be a contained relative path without '..'"
                    ),
                )
                .with_file(ctx.display_file)
                .with_path(format!("{}/workingDir", ctx.path_prefix)),
            );
        } else {
            working_dir = Some(wd.to_string());
        }
    }

    let mut env = BTreeMap::new();
    if let Some(env_map) = scr_obj.get("env").and_then(SpecValue::as_object) {
        for (env_key, env_val) in env_map {
            let env_path = format!("{}/env/{env_key}", ctx.path_prefix);
            if env_key == "SPECTL_OUTPUT" {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        "script.env cannot override reserved variable 'SPECTL_OUTPUT'",
                    )
                    .with_file(ctx.display_file)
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
                    .with_file(ctx.display_file)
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
                    .with_file(ctx.display_file)
                    .with_path(env_path),
                );
                continue;
            }

            env.insert(env_key.clone(), parsed_val);
        }
    }

    let run = scr_obj["run"]
        .as_str()
        .expect("validated script run")
        .to_string();

    ConfigScriptConfig {
        shell,
        working_dir,
        env,
        run,
    }
}
