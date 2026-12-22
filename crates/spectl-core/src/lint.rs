//! Read-only static quality, cross-profile hygiene, and style checks (`spectl lint`).

use crate::compiler::{load_and_compile_project, validate_base_url};
use crate::error::{Diagnostic, DiagnosticCode};
use crate::loader::{load_document_file, resolve_contained_path};
use crate::model::{
    CompiledRequest, CompiledScenario, EffectObserverConfig, StepOperation, StringOrEnv,
    StringOrRef, ValueTemplate,
};
use crate::profile::{resolve_request_service_name, validate_logical_profile_bindings};
use crate::value::SpecValue;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LintReport {
    pub ok: bool,
    pub scenario_count: usize,
    pub profile_count: usize,
    pub findings: Vec<Diagnostic>,
}

/// Compile the project and run all read-only lint checks without network or env reads.
///
/// Returns `Err(diags)` when underlying YAML/JSON syntax, Draft 2020-12 schema, or compiler
/// validation fails (`ExitCode::Invalid`), and `Ok(LintReport)` once compilation succeeds.
pub fn lint_project(config_path: &Path) -> Result<LintReport, Vec<Diagnostic>> {
    let proj = load_and_compile_project(config_path)?;

    let abs_config = fs::canonicalize(config_path).map_err(|e| {
        vec![Diagnostic::new(
            DiagnosticCode::ParseError,
            format!(
                "cannot canonicalize config path '{}': {e}",
                config_path.display()
            ),
        )]
    })?;
    let config_rel = abs_config
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| config_path.to_string_lossy().to_string());

    let all_refs: Vec<&CompiledScenario> = proj.scenarios.iter().collect();
    let mut findings = Vec::new();

    // 1. Cross-profile logical binding validation + 3. Unused service / auth detection
    for (prof_name, prof_cfg) in &proj.config.profiles {
        if let Err(mut binding_diags) =
            validate_logical_profile_bindings(&proj.config, prof_name, &all_refs)
        {
            findings.append(&mut binding_diags);
        }

        let mut used_services: BTreeSet<&str> = BTreeSet::new();
        let mut used_effects: BTreeSet<&str> = BTreeSet::new();
        let mut used_auth: BTreeSet<&str> = BTreeSet::new();

        if let Some(ref rst) = prof_cfg.reset {
            used_services.insert(rst.service.as_str());
            if let Some(ref auth_name) = rst.auth {
                used_auth.insert(auth_name.as_str());
            }
        }

        for scen in &proj.scenarios {
            for step in scen
                .setup
                .iter()
                .chain(scen.steps.iter())
                .chain(scen.teardown.iter())
            {
                if let StepOperation::Request(ref req) = step.operation {
                    if let Ok(svc_name) =
                        resolve_request_service_name(req, &prof_cfg.services, prof_name, &step.id)
                    {
                        used_services.insert(svc_name);
                    }
                    if let Some(auth_name) = req.auth() {
                        used_auth.insert(auth_name);
                    }
                }
                for eff_chk in &step.effects {
                    used_effects.insert(eff_chk.effect.as_str());
                    if let Some(EffectObserverConfig::Http { service, auth, .. }) =
                        prof_cfg.effects.get(&eff_chk.effect)
                    {
                        used_services.insert(service.as_str());
                        if let Some(a) = auth {
                            used_auth.insert(a.as_str());
                        }
                    }
                }
            }
        }

        // A managed service (`script` present) whose literal `(scheme, host, port)` matches
        // a used sibling service (e.g., single-process HTTP + GraphQL binary) is also active.
        let used_literal_origins: BTreeSet<(String, String, Option<u16>)> = used_services
            .iter()
            .filter_map(|name| {
                let scfg = prof_cfg.services.get(*name)?;
                let StringOrEnv::Literal(ref raw) = scfg.base_url else {
                    return None;
                };
                let parsed = validate_base_url(raw).ok()?;
                Some((
                    parsed.scheme().to_ascii_lowercase(),
                    parsed.host_str().unwrap_or("").to_ascii_lowercase(),
                    parsed.port_or_known_default(),
                ))
            })
            .collect();

        for (svc_name, svc_cfg) in &prof_cfg.services {
            if svc_cfg.script.is_some()
                && let StringOrEnv::Literal(ref raw) = svc_cfg.base_url
                && let Ok(parsed) = validate_base_url(raw)
            {
                let key = (
                    parsed.scheme().to_ascii_lowercase(),
                    parsed.host_str().unwrap_or("").to_ascii_lowercase(),
                    parsed.port_or_known_default(),
                );
                if used_literal_origins.contains(&key) {
                    used_services.insert(svc_name.as_str());
                }
            }
        }

        for svc_name in prof_cfg.services.keys() {
            if !used_services.contains(svc_name.as_str()) {
                findings.push(
                    Diagnostic::new(
                        DiagnosticCode::UnusedService,
                        format!(
                            "service '{svc_name}' in profile '{prof_name}' is not used by any scenario"
                        ),
                    )
                    .with_file(&config_rel)
                    .with_path(format!("/profiles/{prof_name}/services/{svc_name}")),
                );
            }
        }

        for auth_name in prof_cfg.auth.keys() {
            if !used_auth.contains(auth_name.as_str()) {
                findings.push(
                    Diagnostic::new(
                        DiagnosticCode::UnusedAuth,
                        format!(
                            "auth preset '{auth_name}' in profile '{prof_name}' is not used by any scenario"
                        ),
                    )
                    .with_file(&config_rel)
                    .with_path(format!("/profiles/{prof_name}/auth/{auth_name}")),
                );
            }
        }

        for eff_name in prof_cfg.effects.keys() {
            if !used_effects.contains(eff_name.as_str()) {
                findings.push(
                    Diagnostic::new(
                        DiagnosticCode::UnusedEffect,
                        format!(
                            "effect observer '{eff_name}' in profile '{prof_name}' is not used by any scenario"
                        ),
                    )
                    .with_file(&config_rel)
                    .with_path(format!("/profiles/{prof_name}/effects/{eff_name}")),
                );
            }
        }
    }

    // 4a. Non-lowercase HTTP header names in Config `auth.<name>.headers`
    let config_val = load_document_file(&abs_config, &config_rel).map_err(|d| vec![d])?;
    if let Some(profiles_obj) = config_val
        .as_object()
        .and_then(|o| o.get("profiles"))
        .and_then(SpecValue::as_object)
    {
        for (prof_name, prof_val) in profiles_obj {
            if let Some(auth_map) = prof_val
                .as_object()
                .and_then(|o| o.get("auth"))
                .and_then(SpecValue::as_object)
            {
                for (auth_name, auth_val) in auth_map {
                    if let Some(hdrs_obj) = auth_val
                        .as_object()
                        .and_then(|o| o.get("headers"))
                        .and_then(SpecValue::as_object)
                    {
                        for raw_h in hdrs_obj.keys() {
                            if raw_h.bytes().any(|b| b.is_ascii_uppercase()) {
                                findings.push(
                                    Diagnostic::new(
                                        DiagnosticCode::NonLowercaseHeader,
                                        format!(
                                            "HTTP header '{raw_h}' should be lowercase ('{}')",
                                            raw_h.to_ascii_lowercase()
                                        ),
                                    )
                                    .with_file(&config_rel)
                                    .with_path(format!(
                                        "/profiles/{prof_name}/auth/{auth_name}/headers/{raw_h}"
                                    )),
                                );
                            }
                        }
                    }
                }
            }
            if let Some(eff_map) = prof_val
                .as_object()
                .and_then(|o| o.get("effects"))
                .and_then(SpecValue::as_object)
            {
                for (eff_name, eff_val) in eff_map {
                    if let Some(routes_arr) = eff_val
                        .as_object()
                        .and_then(|o| o.get("routes"))
                        .and_then(SpecValue::as_array)
                    {
                        for (r_idx, r_val) in routes_arr.iter().enumerate() {
                            if let Some(hdrs_obj) = r_val
                                .as_object()
                                .and_then(|o| o.get("headers"))
                                .and_then(SpecValue::as_object)
                            {
                                for raw_h in hdrs_obj.keys() {
                                    if raw_h.bytes().any(|b| b.is_ascii_uppercase()) {
                                        findings.push(
                                            Diagnostic::new(
                                                DiagnosticCode::NonLowercaseHeader,
                                                format!(
                                                    "HTTP header '{raw_h}' should be lowercase ('{}')",
                                                    raw_h.to_ascii_lowercase()
                                                ),
                                            )
                                            .with_file(&config_rel)
                                            .with_path(format!(
                                                "/profiles/{prof_name}/effects/{eff_name}/routes/{r_idx}/headers/{raw_h}"
                                            )),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Unused capture variables + 4b. Non-lowercase scenario headers + 5. Missing tags
    for scen in &proj.scenarios {
        if scen.metadata.tags.is_empty() {
            findings.push(
                Diagnostic::new(
                    DiagnosticCode::MissingTags,
                    format!(
                        "scenario '{}' has empty or missing 'metadata.tags'",
                        scen.metadata.id
                    ),
                )
                .with_file(&scen.file)
                .with_spec(&scen.metadata.id)
                .with_path("/metadata/tags"),
            );
        }

        let mut referenced_vars: BTreeSet<&str> = BTreeSet::new();
        for step in scen
            .setup
            .iter()
            .chain(scen.steps.iter())
            .chain(scen.teardown.iter())
        {
            for req_var in &step.requires {
                referenced_vars.insert(req_var.as_str());
            }

            match &step.operation {
                StepOperation::Request(CompiledRequest::Http(h)) => {
                    for seg in &h.path {
                        if let StringOrRef::Ref(v) = seg {
                            referenced_vars.insert(v.as_str());
                        }
                    }
                    for q in &h.query {
                        if let StringOrRef::Ref(v) = &q.value {
                            referenced_vars.insert(v.as_str());
                        }
                    }
                    if let Some(ref tpl) = h.json {
                        collect_template_refs(tpl, &mut referenced_vars);
                    }
                }
                StepOperation::Request(CompiledRequest::Graphql(g)) => {
                    if let Some(ref vars) = g.variables {
                        for tpl in vars.values() {
                            collect_template_refs(tpl, &mut referenced_vars);
                        }
                    }
                }
                StepOperation::Script(scr) => {
                    for sr in scr.env.values() {
                        if let StringOrRef::Ref(v) = sr {
                            referenced_vars.insert(v.as_str());
                        }
                    }
                }
            }

            for eff_chk in &step.effects {
                if let Some(ref params) = eff_chk.params {
                    for tpl in params.values() {
                        collect_template_refs(tpl, &mut referenced_vars);
                    }
                }
            }

            let effect_ops = step.effects.iter().flat_map(|e| &e.expect).map(|a| &a.op);
            for op in step.expect.iter().map(|a| &a.op).chain(effect_ops) {
                for tpl in op.templates() {
                    collect_template_refs(tpl, &mut referenced_vars);
                }
            }
        }

        for step in scen.setup.iter().chain(scen.steps.iter()) {
            for var_name in step.capture.keys() {
                if !referenced_vars.contains(var_name.as_str()) {
                    findings.push(
                        Diagnostic::new(
                            DiagnosticCode::UnusedCapture,
                            format!(
                                "captured variable '{var_name}' in step '{}' is never referenced",
                                step.id
                            ),
                        )
                        .with_file(&scen.file)
                        .with_spec(&scen.metadata.id)
                        .with_step(&step.id)
                        .with_path(format!("capture.{var_name}")),
                    );
                }
            }
            for (e_idx, eff_chk) in step.effects.iter().enumerate() {
                for var_name in eff_chk.capture.keys() {
                    if !referenced_vars.contains(var_name.as_str()) {
                        findings.push(
                            Diagnostic::new(
                                DiagnosticCode::UnusedCapture,
                                format!(
                                    "captured variable '{var_name}' in step '{}' effect '{}' is never referenced",
                                    step.id, eff_chk.effect
                                ),
                            )
                            .with_file(&scen.file)
                            .with_spec(&scen.metadata.id)
                            .with_step(&step.id)
                            .with_path(format!("effects[{e_idx}].capture.{var_name}")),
                        );
                    }
                }
            }
        }

        let scen_path = resolve_contained_path(&proj.root_dir, &scen.file, "specFile")
            .map_err(|d| vec![d.with_file(&scen.file)])?;
        let raw_doc = load_document_file(&scen_path, &scen.file).map_err(|d| vec![d])?;
        lint_raw_scenario_headers(&raw_doc, &scen.file, &scen.metadata.id, &mut findings);
    }

    Ok(LintReport {
        ok: findings.is_empty(),
        scenario_count: proj.scenarios.len(),
        profile_count: proj.config.profiles.len(),
        findings,
    })
}

fn collect_template_refs<'a>(tpl: &'a ValueTemplate, out: &mut BTreeSet<&'a str>) {
    match tpl {
        ValueTemplate::Literal(_) => {}
        ValueTemplate::Ref(var) => {
            out.insert(var.as_str());
        }
        ValueTemplate::Array(items) => {
            for item in items {
                collect_template_refs(item, out);
            }
        }
        ValueTemplate::Object(map) => {
            for val in map.values() {
                collect_template_refs(val, out);
            }
        }
    }
}

fn lint_raw_scenario_headers(
    raw_doc: &SpecValue,
    display_file: &str,
    spec_id: &str,
    findings: &mut Vec<Diagnostic>,
) {
    let Some(doc_obj) = raw_doc.as_object() else {
        return;
    };

    for phase in ["setup", "steps", "teardown"] {
        let Some(steps_arr) = doc_obj.get(phase).and_then(SpecValue::as_array) else {
            continue;
        };

        for step_val in steps_arr {
            let Some(step_obj) = step_val.as_object() else {
                continue;
            };
            let Some(step_id) = step_obj.get("id").and_then(SpecValue::as_str) else {
                continue;
            };

            let mut push_if_uppercase = |raw_h: &str, path: String| {
                if raw_h.bytes().any(|b| b.is_ascii_uppercase()) {
                    findings.push(
                        Diagnostic::new(
                            DiagnosticCode::NonLowercaseHeader,
                            format!(
                                "HTTP header '{raw_h}' should be lowercase ('{}')",
                                raw_h.to_ascii_lowercase()
                            ),
                        )
                        .with_file(display_file)
                        .with_spec(spec_id)
                        .with_step(step_id)
                        .with_path(path),
                    );
                }
            };

            if let Some(req_hdrs) = step_obj
                .get("request")
                .and_then(SpecValue::as_object)
                .and_then(|r| r.get("headers"))
                .and_then(SpecValue::as_object)
            {
                for raw_h in req_hdrs.keys() {
                    push_if_uppercase(raw_h, format!("request.headers.{raw_h}"));
                }
            }

            if let Some(exp_hdrs) = step_obj
                .get("expect")
                .and_then(SpecValue::as_object)
                .and_then(|e| e.get("headers"))
                .and_then(SpecValue::as_array)
            {
                for (idx, item) in exp_hdrs.iter().enumerate() {
                    if let Some(raw_h) = item
                        .as_object()
                        .and_then(|m| m.get("name"))
                        .and_then(SpecValue::as_str)
                    {
                        push_if_uppercase(raw_h, format!("expect.headers[{idx}].name"));
                    }
                }
            }

            if let Some(cap_map) = step_obj.get("capture").and_then(SpecValue::as_object) {
                for (var_name, cap_val) in cap_map {
                    if let Some(raw_h) = cap_val
                        .as_object()
                        .and_then(|m| m.get("header"))
                        .and_then(SpecValue::as_str)
                    {
                        push_if_uppercase(raw_h, format!("capture.{var_name}.header"));
                    }
                }
            }

            if let Some(diff_hdrs) = step_obj
                .get("diff")
                .and_then(SpecValue::as_object)
                .and_then(|d| d.get("headers"))
                .and_then(SpecValue::as_array)
            {
                for (idx, item) in diff_hdrs.iter().enumerate() {
                    let raw_opt = item.as_str().or_else(|| {
                        item.as_object()
                            .and_then(|m| m.get("name"))
                            .and_then(SpecValue::as_str)
                    });
                    if let Some(raw_h) = raw_opt {
                        push_if_uppercase(raw_h, format!("diff.headers[{idx}]"));
                    }
                }
            }
        }
    }
}
