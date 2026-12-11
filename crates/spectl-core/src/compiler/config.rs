use crate::compiler::{
    compile_retry_policy, is_forbidden_transport_header, is_reserved_script_env_name,
    is_sensitive_env_name, sha256_prefixed, urls_share_host_port, validate_base_url,
    validate_http_sink_listen_url, validate_static_path_segment,
};
use crate::error::{Diagnostic, DiagnosticCode};
use crate::jsonpath::is_sensitive_header_name;
use crate::model::{
    AuthPresetConfig, ConfigScriptConfig, EffectObserverConfig, HttpMethod, HttpSinkRouteConfig,
    HttpSinkStubBody, ProfileConfig, ProfileHookConfig, ProfileRetryConfig, ProjectConfig,
    ProjectDefaults, ResetHookConfig, ScriptShell, ServiceConfig, ServiceReadyConfig, ServiceType,
    StringOrEnv,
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
            .get("stepTimeout")
            .and_then(SpecValue::as_number)
            .and_then(SpecNumber::to_u64_exact)
        {
            defaults.step_timeout = v;
        }
        if let Some(v) = def_obj
            .get("scenarioTimeout")
            .and_then(SpecValue::as_number)
            .and_then(SpecNumber::to_u64_exact)
        {
            defaults.scenario_timeout = v;
        }
        if let Some(v) = def_obj
            .get("teardownTimeout")
            .and_then(SpecValue::as_number)
            .and_then(SpecNumber::to_u64_exact)
        {
            defaults.teardown_timeout = v;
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
                if is_reserved_script_env_name(env_key) {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::SchemaError,
                            format!("profile env cannot override reserved variable '{env_key}'"),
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
        let mut literal_service_urls: Vec<(String, url::Url)> = Vec::new();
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
                        literal_service_urls.push((svc_name.clone(), parsed));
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
                    .get("timeout")
                    .and_then(SpecValue::as_number)
                    .and_then(SpecNumber::to_u64_exact)
                {
                    ready.timeout = t;
                }
                if let Some(iv) = r_obj
                    .get("interval")
                    .and_then(SpecValue::as_number)
                    .and_then(SpecNumber::to_u64_exact)
                {
                    ready.interval = iv;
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

        // 2b. Compile optional profile `effects`
        let effects = compile_profile_effects(
            prof_obj.get("effects"),
            &EffectCompileCtx {
                display_file,
                prof_name,
                services: &services,
                auth: &auth,
                literal_service_urls: &literal_service_urls,
            },
            &mut diags,
        );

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

        let mut retry = None;
        if let Some(retry_obj) = prof_obj.get("retry").and_then(SpecValue::as_object) {
            match compile_retry_policy(retry_obj) {
                Ok(policy) => {
                    let methods = match retry_obj.get("methods").and_then(SpecValue::as_array) {
                        Some(arr) => arr
                            .iter()
                            .map(|v| {
                                HttpMethod::parse(v.as_str().expect("validated method")).unwrap()
                            })
                            .collect(),
                        None => vec![
                            HttpMethod::Get,
                            HttpMethod::Head,
                            HttpMethod::Put,
                            HttpMethod::Delete,
                            HttpMethod::Options,
                        ],
                    };
                    retry = Some(ProfileRetryConfig { policy, methods });
                }
                Err(msg) => {
                    diags.push(
                        Diagnostic::new(DiagnosticCode::SchemaError, msg)
                            .with_file(display_file)
                            .with_path(format!("/profiles/{prof_name}/retry")),
                    );
                }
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
                effects,
                auth,
                env,
                setup,
                teardown,
                reset,
                retry,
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

    let timeout = h_obj
        .get("timeout")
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
        timeout,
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
            if is_reserved_script_env_name(env_key) {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        format!("script.env cannot override reserved variable '{env_key}'"),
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

struct EffectCompileCtx<'a> {
    display_file: &'a str,
    prof_name: &'a str,
    services: &'a BTreeMap<String, ServiceConfig>,
    auth: &'a BTreeMap<String, AuthPresetConfig>,
    literal_service_urls: &'a [(String, url::Url)],
}

fn compile_profile_effects(
    effects_opt: Option<&SpecValue>,
    ctx: &EffectCompileCtx<'_>,
    diags: &mut Vec<Diagnostic>,
) -> BTreeMap<String, EffectObserverConfig> {
    let mut effects = BTreeMap::new();
    let Some(effects_map) = effects_opt.and_then(SpecValue::as_object) else {
        return effects;
    };

    let mut literal_sink_urls: Vec<(String, url::Url)> = Vec::new();

    for (eff_name, eff_val) in effects_map {
        let eff_obj = eff_val.as_object().expect("validated effect observer");
        let eff_path = format!("/profiles/{}/effects/{eff_name}", ctx.prof_name);
        let eff_type = eff_obj["type"].as_str().expect("validated effect type");

        match eff_type {
            "HTTP_SINK" => {
                let listen = parse_string_or_env(&eff_obj["listen"]);
                if let StringOrEnv::Literal(ref raw_listen) = listen {
                    match validate_http_sink_listen_url(raw_listen) {
                        Ok(parsed) => {
                            for (svc_name, svc_url) in ctx.literal_service_urls {
                                if urls_share_host_port(&parsed, svc_url) {
                                    diags.push(
                                        Diagnostic::new(
                                            DiagnosticCode::InvalidProfile,
                                            format!(
                                                "HTTP_SINK effect '{eff_name}' listen URL collides with service '{svc_name}' baseUrl in profile '{}'",
                                                ctx.prof_name
                                            ),
                                        )
                                        .with_file(ctx.display_file)
                                        .with_path(format!("{eff_path}/listen")),
                                    );
                                }
                            }
                            for (prev_eff, prev_url) in &literal_sink_urls {
                                if urls_share_host_port(&parsed, prev_url) {
                                    diags.push(
                                        Diagnostic::new(
                                            DiagnosticCode::InvalidProfile,
                                            format!(
                                                "HTTP_SINK effects '{prev_eff}' and '{eff_name}' listen on the same host:port in profile '{}'",
                                                ctx.prof_name
                                            ),
                                        )
                                        .with_file(ctx.display_file)
                                        .with_path(format!("{eff_path}/listen")),
                                    );
                                }
                            }
                            literal_sink_urls.push((eff_name.clone(), parsed));
                        }
                        Err(msg) => {
                            diags.push(
                                Diagnostic::new(DiagnosticCode::InvalidProfile, msg)
                                    .with_file(ctx.display_file)
                                    .with_path(format!("{eff_path}/listen")),
                            );
                        }
                    }
                }

                let mut routes = Vec::new();
                if let Some(routes_arr) = eff_obj.get("routes").and_then(SpecValue::as_array) {
                    for (r_idx, r_val) in routes_arr.iter().enumerate() {
                        let r_path = format!("{eff_path}/routes/{r_idx}");
                        if let Some(route) = compile_sink_route(
                            r_val,
                            &HookCompileCtx {
                                display_file: ctx.display_file,
                                path_prefix: &r_path,
                            },
                            diags,
                        ) {
                            routes.push(route);
                        }
                    }
                }

                effects.insert(
                    eff_name.clone(),
                    EffectObserverConfig::HttpSink { listen, routes },
                );
            }
            "SCRIPT" => {
                let scr_path = format!("{eff_path}/script");
                let script = compile_config_script(
                    &eff_obj["script"],
                    &HookCompileCtx {
                        display_file: ctx.display_file,
                        path_prefix: &scr_path,
                    },
                    diags,
                );
                let timeout = eff_obj
                    .get("timeout")
                    .and_then(SpecValue::as_number)
                    .and_then(SpecNumber::to_u64_exact);
                effects.insert(
                    eff_name.clone(),
                    EffectObserverConfig::Script { script, timeout },
                );
            }
            "HTTP" => {
                let svc_name = eff_obj["service"]
                    .as_str()
                    .expect("validated service")
                    .to_string();
                match ctx.services.get(&svc_name) {
                    Some(scfg) if scfg.service_type == ServiceType::Http => {}
                    Some(_) => {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                format!(
                                    "HTTP effect '{eff_name}' service '{svc_name}' in profile '{}' must have type 'HTTP'",
                                    ctx.prof_name
                                ),
                            )
                            .with_file(ctx.display_file)
                            .with_path(format!("{eff_path}/service")),
                        );
                    }
                    None => {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::UnknownService,
                                format!(
                                    "HTTP effect '{eff_name}' references unknown service '{svc_name}' in profile '{}'",
                                    ctx.prof_name
                                ),
                            )
                            .with_file(ctx.display_file)
                            .with_path(format!("{eff_path}/service")),
                        );
                    }
                }

                let auth = eff_obj
                    .get("auth")
                    .and_then(SpecValue::as_str)
                    .map(str::to_string);
                if let Some(ref auth_name) = auth
                    && !ctx.auth.contains_key(auth_name)
                {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::UnknownAuth,
                            format!(
                                "HTTP effect '{eff_name}' references unknown auth '{auth_name}' in profile '{}'",
                                ctx.prof_name
                            ),
                        )
                        .with_file(ctx.display_file)
                        .with_path(format!("{eff_path}/auth")),
                    );
                }

                let method_str = eff_obj
                    .get("method")
                    .and_then(SpecValue::as_str)
                    .unwrap_or("GET");
                let method = HttpMethod::parse(method_str).unwrap_or(HttpMethod::Get);

                let mut path = Vec::new();
                for seg_v in eff_obj["path"].as_array().expect("validated path") {
                    let s = seg_v.as_str().expect("validated segment");
                    if let Err(msg) = validate_static_path_segment(s) {
                        diags.push(
                            Diagnostic::new(DiagnosticCode::SchemaError, msg)
                                .with_file(ctx.display_file)
                                .with_path(format!("{eff_path}/path")),
                        );
                    } else {
                        path.push(s.to_string());
                    }
                }

                let expected_status = match eff_obj.get("expectedStatus") {
                    None => vec![200],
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

                effects.insert(
                    eff_name.clone(),
                    EffectObserverConfig::Http {
                        service: svc_name,
                        auth,
                        method,
                        path,
                        expected_status,
                    },
                );
            }
            _ => unreachable!(),
        }
    }

    effects
}

fn compile_sink_route(
    r_val: &SpecValue,
    ctx: &HookCompileCtx<'_>,
    diags: &mut Vec<Diagnostic>,
) -> Option<HttpSinkRouteConfig> {
    let r_obj = r_val.as_object().expect("validated sink route");
    let method = r_obj
        .get("method")
        .and_then(SpecValue::as_str)
        .and_then(HttpMethod::parse);

    let mut path = None;
    if let Some(p_arr) = r_obj.get("path").and_then(SpecValue::as_array) {
        let mut segs = Vec::with_capacity(p_arr.len());
        for seg_v in p_arr {
            let s = seg_v.as_str().expect("validated segment");
            if let Err(msg) = validate_static_path_segment(s) {
                diags.push(
                    Diagnostic::new(DiagnosticCode::SchemaError, msg)
                        .with_file(ctx.display_file)
                        .with_path(format!("{}/path", ctx.path_prefix)),
                );
            } else {
                segs.push(s.to_string());
            }
        }
        path = Some(segs);
    }

    let status = r_obj
        .get("status")
        .and_then(SpecValue::as_number)
        .and_then(SpecNumber::to_u16_exact)
        .unwrap_or(200);

    let mut headers = BTreeMap::new();
    if let Some(hdrs_obj) = r_obj.get("headers").and_then(SpecValue::as_object) {
        for (raw_h, val_v) in hdrs_obj {
            let hdr_path = format!("{}/headers/{raw_h}", ctx.path_prefix);
            let lower_h = raw_h.to_ascii_lowercase();
            if http::header::HeaderName::from_bytes(lower_h.as_bytes()).is_err()
                || is_forbidden_transport_header(&lower_h)
            {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        format!("invalid or forbidden HTTP header '{raw_h}' in HTTP_SINK route"),
                    )
                    .with_file(ctx.display_file)
                    .with_path(hdr_path),
                );
                continue;
            }
            let val_s = val_v.as_str().expect("validated header string");
            if http::header::HeaderValue::from_str(val_s).is_err() {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        format!("invalid HTTP header value for '{raw_h}' in HTTP_SINK route"),
                    )
                    .with_file(ctx.display_file)
                    .with_path(hdr_path),
                );
                continue;
            }
            if headers.insert(lower_h.clone(), val_s.to_string()).is_some() {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        format!("duplicate case-insensitive header '{lower_h}' in HTTP_SINK route"),
                    )
                    .with_file(ctx.display_file)
                    .with_path(hdr_path),
                );
            }
        }
    }

    let has_json = r_obj.contains_key("json");
    let has_text = r_obj.contains_key("text");
    if has_json && has_text {
        diags.push(
            Diagnostic::new(
                DiagnosticCode::SchemaError,
                "HTTP_SINK route cannot specify both 'json' and 'text'",
            )
            .with_file(ctx.display_file)
            .with_path(ctx.path_prefix.to_string()),
        );
        return None;
    }

    let body = if let Some(jv) = r_obj.get("json") {
        HttpSinkStubBody::Json(jv.clone())
    } else if let Some(tv) = r_obj.get("text") {
        HttpSinkStubBody::Text(tv.as_str().expect("validated text").to_string())
    } else {
        HttpSinkStubBody::Empty
    };

    Some(HttpSinkRouteConfig {
        method,
        path,
        status,
        headers,
        body,
    })
}
