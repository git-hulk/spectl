use crate::compiler::digest::scenario_to_normalized_spec_value;
use crate::compiler::{
    compile_retry_policy, is_forbidden_transport_header, is_json_content_type, is_valid_ident,
    sha256_prefixed, validate_static_path_segment,
};
use crate::error::{Diagnostic, DiagnosticCode};
use crate::jsonpath::{JsonPath, is_sensitive_header_name};
use crate::model::{
    AssertionOp, CaptureSource, CompiledAssertion, CompiledEffectAssertion, CompiledEffectCheck,
    CompiledRequest, CompiledScenario, CompiledStep, ConsistentlyPolicy, EventuallyPolicy,
    GraphqlErrorsPolicy, GraphqlRequestPlan, HeaderSelection, HttpMethod, HttpRequestPlan,
    ObservationSelector, QueryParamPlan, ResponseMode, ScenarioMetadata, ScriptPlan, ScriptShell,
    SseOptions, StepOperation, StepPhase, StringOrRef, ValueTemplate,
};
use crate::schema::{SchemaKind, validate_against_schema};
use crate::value::{SpecNumber, SpecValue};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

pub fn compile_scenario(
    val: &SpecValue,
    display_file: &str,
) -> Result<CompiledScenario, Vec<Diagnostic>> {
    let mut pre_diags = Vec::new();
    check_raw_scenario_specific_codes(val, display_file, &mut pre_diags);
    if !pre_diags.is_empty() {
        return Err(pre_diags);
    }

    validate_against_schema(SchemaKind::Scenario, val, Some(display_file))?;
    let obj = val.as_object().expect("validated scenario");
    let meta_obj = obj["metadata"].as_object().expect("validated metadata");

    let spec_id = meta_obj["id"].as_str().expect("validated id").to_string();
    let title = meta_obj["title"]
        .as_str()
        .expect("validated title")
        .to_string();
    let owner = meta_obj["owner"]
        .as_str()
        .expect("validated owner")
        .to_string();
    let source = meta_obj
        .get("source")
        .and_then(SpecValue::as_str)
        .map(str::to_string);
    let tags = meta_obj
        .get("tags")
        .and_then(SpecValue::as_array)
        .map(|arr| {
            arr.iter()
                .map(|v| v.as_str().expect("validated tag").to_string())
                .collect()
        })
        .unwrap_or_default();
    let complexity = meta_obj
        .get("complexity")
        .and_then(SpecValue::as_number)
        .and_then(SpecNumber::to_u16_exact)
        .unwrap_or(100);
    let rule = obj["rule"].as_str().expect("validated rule").to_string();

    let raw_setup = obj
        .get("setup")
        .and_then(SpecValue::as_array)
        .unwrap_or(&[]);
    let raw_steps = obj["steps"].as_array().expect("validated steps");
    let raw_teardown = obj
        .get("teardown")
        .and_then(SpecValue::as_array)
        .unwrap_or(&[]);

    let mut diags = Vec::new();
    let total_steps = raw_setup.len() + raw_steps.len() + raw_teardown.len();
    if total_steps > 100 {
        diags.push(
            Diagnostic::new(
                DiagnosticCode::SchemaError,
                format!("scenario has {total_steps} total steps, exceeding limit of 100"),
            )
            .with_file(display_file)
            .with_spec(&spec_id),
        );
    }

    let mut seen_step_ids = BTreeSet::new();
    let mut declared_captures = BTreeSet::new();

    let mut setup = Vec::with_capacity(raw_setup.len());
    for s_val in raw_setup {
        if let Some(step) = compile_step(
            s_val,
            StepPhase::Setup,
            display_file,
            &spec_id,
            &mut seen_step_ids,
            &mut declared_captures,
            &mut diags,
        ) {
            setup.push(step);
        }
    }

    let mut steps = Vec::with_capacity(raw_steps.len());
    for s_val in raw_steps {
        if let Some(step) = compile_step(
            s_val,
            StepPhase::Steps,
            display_file,
            &spec_id,
            &mut seen_step_ids,
            &mut declared_captures,
            &mut diags,
        ) {
            steps.push(step);
        }
    }

    let mut teardown = Vec::with_capacity(raw_teardown.len());
    for s_val in raw_teardown {
        if let Some(step) = compile_step(
            s_val,
            StepPhase::Teardown,
            display_file,
            &spec_id,
            &mut seen_step_ids,
            &mut declared_captures,
            &mut diags,
        ) {
            teardown.push(step);
        }
    }

    if !diags.is_empty() {
        return Err(diags);
    }

    let metadata = ScenarioMetadata {
        id: spec_id,
        title,
        owner,
        source,
        tags,
        complexity,
    };

    let mut scen = CompiledScenario {
        file: display_file.to_string(),
        metadata,
        rule,
        digest: String::new(),
        setup,
        steps,
        teardown,
    };
    let canonical = scenario_to_normalized_spec_value(&scen).to_canonical_json();
    scen.digest = sha256_prefixed(canonical.as_bytes());
    Ok(scen)
}

fn check_raw_scenario_specific_codes(
    val: &SpecValue,
    display_file: &str,
    diags: &mut Vec<Diagnostic>,
) {
    let Some(obj) = val.as_object() else { return };
    let spec_id = obj
        .get("metadata")
        .and_then(SpecValue::as_object)
        .and_then(|m| m.get("id"))
        .and_then(SpecValue::as_str);

    for phase in ["setup", "steps", "teardown"] {
        let Some(arr) = obj.get(phase).and_then(SpecValue::as_array) else {
            continue;
        };
        for step_v in arr {
            let Some(step_obj) = step_v.as_object() else {
                continue;
            };
            let step_id = step_obj.get("id").and_then(SpecValue::as_str);
            if let Some(req_obj) = step_obj.get("request").and_then(SpecValue::as_object) {
                if let Some(path_arr) = req_obj.get("path").and_then(SpecValue::as_array) {
                    for seg in path_arr {
                        check_malformed_ref_in_value(seg, display_file, spec_id, step_id, diags);
                    }
                }
                if let Some(q_arr) = req_obj.get("query").and_then(SpecValue::as_array) {
                    for q in q_arr {
                        if let Some(qo) = q.as_object()
                            && let Some(qv) = qo.get("value")
                        {
                            check_malformed_ref_in_value(qv, display_file, spec_id, step_id, diags);
                        }
                    }
                }
                if let Some(jv) = req_obj.get("json") {
                    check_malformed_ref_in_value(jv, display_file, spec_id, step_id, diags);
                }
                if let Some(vv) = req_obj.get("variables") {
                    check_malformed_ref_in_value(vv, display_file, spec_id, step_id, diags);
                }
            }
            if let Some(scr_obj) = step_obj.get("script").and_then(SpecValue::as_object)
                && let Some(env_obj) = scr_obj.get("env").and_then(SpecValue::as_object)
            {
                for ev in env_obj.values() {
                    check_malformed_ref_in_value(ev, display_file, spec_id, step_id, diags);
                }
            }
            let mut assertions = Vec::new();
            if let Some(expect) = step_obj.get("expect").and_then(SpecValue::as_object) {
                for region in ["status", "headers", "body"] {
                    match expect.get(region) {
                        Some(SpecValue::Array(items)) => assertions.extend(items),
                        Some(single) => assertions.push(single),
                        None => {}
                    }
                }
            }
            if let Some(eff_arr) = step_obj.get("effects").and_then(SpecValue::as_array) {
                for eff_obj in eff_arr.iter().filter_map(SpecValue::as_object) {
                    if let Some(params_v) = eff_obj.get("params") {
                        check_malformed_ref_in_value(
                            params_v,
                            display_file,
                            spec_id,
                            step_id,
                            diags,
                        );
                    }
                    if let Some(items) = eff_obj.get("expect").and_then(SpecValue::as_array) {
                        assertions.extend(items);
                    }
                }
            }
            for value in assertions
                .into_iter()
                .filter_map(|a| a.as_object()?.get("value"))
            {
                check_malformed_ref_in_value(value, display_file, spec_id, step_id, diags);
            }
        }
    }
}

fn check_malformed_ref_in_value(
    val: &SpecValue,
    display_file: &str,
    spec_id: Option<&str>,
    step_id: Option<&str>,
    diags: &mut Vec<Diagnostic>,
) {
    match val {
        SpecValue::Array(items) => {
            for item in items {
                check_malformed_ref_in_value(item, display_file, spec_id, step_id, diags);
            }
        }
        SpecValue::Object(map) => {
            if let Some(ref_val) = map.get("$ref") {
                let valid = map.len() == 1 && ref_val.as_str().is_some_and(is_valid_ident);
                if !valid {
                    let mut d = Diagnostic::new(
                        DiagnosticCode::InvalidReference,
                        "malformed '$ref' object; must contain only '$ref' with a valid variable name",
                    )
                    .with_file(display_file);
                    if let Some(sid) = spec_id {
                        d = d.with_spec(sid);
                    }
                    if let Some(stid) = step_id {
                        d = d.with_step(stid);
                    }
                    diags.push(d);
                }
                return;
            }
            for v in map.values() {
                check_malformed_ref_in_value(v, display_file, spec_id, step_id, diags);
            }
        }
        _ => {}
    }
}

fn allocate_auto_assertion_id(base: String, seen_ids: &mut BTreeSet<String>) -> String {
    if seen_ids.insert(base.clone()) {
        return base;
    }
    let mut suffix = 1usize;
    loop {
        let candidate = format!("{base}_auto_{suffix}");
        if seen_ids.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn compile_step(
    s_val: &SpecValue,
    phase: StepPhase,
    display_file: &str,
    spec_id: &str,
    seen_step_ids: &mut BTreeSet<String>,
    declared_captures: &mut BTreeSet<String>,
    diags: &mut Vec<Diagnostic>,
) -> Option<CompiledStep> {
    let s_obj = s_val.as_object().expect("validated step");
    let step_id = s_obj["id"].as_str().expect("validated step id").to_string();

    if !seen_step_ids.insert(step_id.clone()) {
        diags.push(
            Diagnostic::new(
                DiagnosticCode::DuplicateId,
                format!("duplicate step ID '{step_id}' in scenario '{spec_id}'"),
            )
            .with_file(display_file)
            .with_spec(spec_id)
            .with_step(&step_id),
        );
    }

    let timeout = s_obj
        .get("timeout")
        .and_then(SpecValue::as_number)
        .and_then(SpecNumber::to_u64_exact);

    let requires: Vec<String> = s_obj
        .get("requires")
        .and_then(SpecValue::as_array)
        .map(|arr| {
            arr.iter()
                .map(|v| v.as_str().expect("validated ident").to_string())
                .collect()
        })
        .unwrap_or_default();

    if phase == StepPhase::Teardown {
        for req_var in &requires {
            if !declared_captures.contains(req_var) {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::InvalidReference,
                        format!(
                            "teardown 'requires' references undeclared capture variable '{req_var}'"
                        ),
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(&step_id),
                );
            }
        }
    }

    let mut referenced_vars = Vec::new();
    let operation = if let Some(req_val) = s_obj.get("request") {
        let req = compile_request(
            req_val,
            display_file,
            spec_id,
            &step_id,
            &mut referenced_vars,
            diags,
        )?;
        StepOperation::Request(req)
    } else {
        let scr = compile_script(
            &s_obj["script"],
            display_file,
            spec_id,
            &step_id,
            &mut referenced_vars,
            diags,
        );
        StepOperation::Script(scr)
    };

    let mut expect = Vec::new();
    let mut seen_assert_ids = BTreeSet::new();
    let mut effect_explicit_ids: Vec<Vec<Option<String>>> = Vec::new();
    if let StepOperation::Request(ref request) = operation {
        let expect_obj = s_obj["expect"].as_object().expect("validated expect block");
        let mut has_valid_status_gate = false;

        // Pre-register explicit assertion IDs first to detect duplicates deterministically
        // and ensure auto-generated IDs never collide with user-supplied IDs.
        let mut register_explicit_id = |a_obj: &BTreeMap<String, SpecValue>| -> Option<String> {
            let raw_id = a_obj
                .get("id")?
                .as_str()
                .expect("validated ident")
                .to_string();
            if !seen_assert_ids.insert(raw_id.clone()) {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::DuplicateId,
                        format!("duplicate assertion ID '{raw_id}' in step '{step_id}'"),
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(&step_id),
                );
            }
            Some(raw_id)
        };

        let raw_status_val = &expect_obj["status"];
        let status_explicit_ids: Vec<Option<String>> = match raw_status_val {
            SpecValue::Number(_) => vec![None],
            SpecValue::Object(m) => vec![register_explicit_id(m)],
            SpecValue::Array(arr) => arr
                .iter()
                .map(|v| register_explicit_id(v.as_object().expect("validated status assertion")))
                .collect(),
            _ => unreachable!(),
        };
        let raw_headers_arr = expect_obj
            .get("headers")
            .and_then(SpecValue::as_array)
            .unwrap_or(&[]);
        let header_explicit_ids: Vec<Option<String>> = raw_headers_arr
            .iter()
            .map(|v| register_explicit_id(v.as_object().expect("validated header assertion")))
            .collect();
        let raw_body_arr = expect_obj
            .get("body")
            .and_then(SpecValue::as_array)
            .unwrap_or(&[]);
        let body_explicit_ids: Vec<Option<String>> = raw_body_arr
            .iter()
            .map(|v| register_explicit_id(v.as_object().expect("validated body assertion")))
            .collect();

        if let Some(raw_effects_arr) = s_obj.get("effects").and_then(SpecValue::as_array) {
            for eff_v in raw_effects_arr {
                let eff_obj = eff_v.as_object().expect("validated effect check");
                let raw_eff_exp = eff_obj
                    .get("expect")
                    .and_then(SpecValue::as_array)
                    .unwrap_or(&[]);
                let ids = raw_eff_exp
                    .iter()
                    .map(|v| register_explicit_id(v.as_object().expect("validated body assertion")))
                    .collect();
                effect_explicit_ids.push(ids);
            }
        }

        // 1. Compile `expect.status`
        match raw_status_val {
            SpecValue::Number(num) => {
                let v = SpecValue::Number(num.clone());
                if is_valid_http_status_value(&v) {
                    has_valid_status_gate = true;
                    let a_id =
                        allocate_auto_assertion_id("status".to_string(), &mut seen_assert_ids);
                    expect.push(CompiledAssertion {
                        id: a_id,
                        selector: ObservationSelector::Status,
                        op: AssertionOp::Eq(ValueTemplate::Literal(v)),
                    });
                } else {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::SchemaError,
                            "'expect.status' must be an integer HTTP status in 100..=599",
                        )
                        .with_file(display_file)
                        .with_spec(spec_id)
                        .with_step(&step_id)
                        .with_path("status"),
                    );
                }
            }
            SpecValue::Object(a_obj) => {
                let a_id = status_explicit_ids[0].clone().unwrap_or_else(|| {
                    allocate_auto_assertion_id("status".to_string(), &mut seen_assert_ids)
                });
                compile_status_assertion_item(
                    a_obj,
                    a_id,
                    display_file,
                    spec_id,
                    &step_id,
                    &mut has_valid_status_gate,
                    &mut expect,
                    &mut referenced_vars,
                    diags,
                );
            }
            SpecValue::Array(arr) => {
                for (idx, item) in arr.iter().enumerate() {
                    let a_obj = item.as_object().expect("validated status assertion");
                    let default_base = if idx == 0 {
                        "status".to_string()
                    } else {
                        format!("status_{idx}")
                    };
                    let a_id = status_explicit_ids[idx].clone().unwrap_or_else(|| {
                        allocate_auto_assertion_id(default_base, &mut seen_assert_ids)
                    });
                    compile_status_assertion_item(
                        a_obj,
                        a_id,
                        display_file,
                        spec_id,
                        &step_id,
                        &mut has_valid_status_gate,
                        &mut expect,
                        &mut referenced_vars,
                        diags,
                    );
                }
            }
            _ => unreachable!(),
        }

        if !has_valid_status_gate {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::SchemaError,
                    format!(
                        "step '{step_id}' must declare at least one 'expect.status' eq or one_of assertion in 100..=599 (§5.1)"
                    ),
                )
                .with_file(display_file)
                .with_spec(spec_id)
                .with_step(&step_id)
                .with_path("status"),
            );
        }

        // 2. Compile `expect.headers`
        for (idx, h_val) in raw_headers_arr.iter().enumerate() {
            let h_obj = h_val.as_object().expect("validated header assertion");
            let a_id = header_explicit_ids[idx].clone().unwrap_or_else(|| {
                allocate_auto_assertion_id(format!("header_{idx}"), &mut seen_assert_ids)
            });
            let raw_name = h_obj["name"].as_str().expect("validated header name");
            let lower_name = raw_name.to_ascii_lowercase();
            if http::header::HeaderName::from_bytes(lower_name.as_bytes()).is_err() {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::InvalidPath,
                        format!("invalid HTTP header name '{raw_name}' in 'expect.headers'"),
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(&step_id)
                    .with_path(raw_name),
                );
                continue;
            }
            let selection = match compile_header_selection(h_obj) {
                Ok(sel) => sel,
                Err(msg) => {
                    diags.push(
                        Diagnostic::new(DiagnosticCode::SchemaError, msg)
                            .with_file(display_file)
                            .with_spec(spec_id)
                            .with_step(&step_id)
                            .with_path(&lower_name),
                    );
                    continue;
                }
            };
            let op_str = h_obj["op"].as_str().expect("validated op");
            if is_sensitive_header_name(&lower_name) && !matches!(op_str, "exists" | "not_exists") {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::InvalidPath,
                        format!(
                            "sensitive header '{lower_name}' only permits 'exists' or 'not_exists' assertions (§12.2)"
                        ),
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(&step_id)
                    .with_path(&lower_name),
                );
                continue;
            }
            match compile_assertion_op(op_str, h_obj.get("value"), &mut referenced_vars) {
                Ok(compiled_op) => {
                    expect.push(CompiledAssertion {
                        id: a_id,
                        selector: ObservationSelector::Header {
                            name: lower_name,
                            selection,
                        },
                        op: compiled_op,
                    });
                }
                Err(msg) => {
                    diags.push(
                        Diagnostic::new(DiagnosticCode::SchemaError, msg)
                            .with_file(display_file)
                            .with_spec(spec_id)
                            .with_step(&step_id)
                            .with_path(&lower_name),
                    );
                }
            }
        }

        // 3. Compile `expect.body`
        if !raw_body_arr.is_empty() && request.response_mode() == ResponseMode::Empty {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::SchemaError,
                    format!(
                        "step '{step_id}' cannot declare 'expect.body' assertions when request declares 'response: empty'"
                    ),
                )
                .with_file(display_file)
                .with_spec(spec_id)
                .with_step(&step_id),
            );
        }
        for (idx, b_val) in raw_body_arr.iter().enumerate() {
            let b_obj = b_val.as_object().expect("validated body assertion");
            let a_id = body_explicit_ids[idx].clone().unwrap_or_else(|| {
                allocate_auto_assertion_id(format!("body_{idx}"), &mut seen_assert_ids)
            });
            let raw_path = b_obj.get("path").and_then(SpecValue::as_str).unwrap_or("$");
            let jp = match JsonPath::compile(raw_path) {
                Ok(p) => p,
                Err(e) => {
                    diags.push(
                        Diagnostic::new(DiagnosticCode::InvalidPath, e.to_string())
                            .with_file(display_file)
                            .with_spec(spec_id)
                            .with_step(&step_id)
                            .with_path(raw_path),
                    );
                    continue;
                }
            };
            let op_str = b_obj["op"].as_str().expect("validated op");
            match compile_assertion_op(op_str, b_obj.get("value"), &mut referenced_vars) {
                Ok(compiled_op) => {
                    expect.push(CompiledAssertion {
                        id: a_id,
                        selector: ObservationSelector::Body { path: jp },
                        op: compiled_op,
                    });
                }
                Err(msg) => {
                    diags.push(
                        Diagnostic::new(DiagnosticCode::SchemaError, msg)
                            .with_file(display_file)
                            .with_spec(spec_id)
                            .with_step(&step_id)
                            .with_path(raw_path),
                    );
                }
            }
        }

        // GraphQL envelope error-policy assertion rules (§6.3)
        if let CompiledRequest::Graphql(gql) = request {
            match gql.errors {
                GraphqlErrorsPolicy::None => {}
                GraphqlErrorsPolicy::Required => {
                    let ok = expect.iter().any(|a| {
                        matches!(&a.selector, ObservationSelector::Body { path } if path.starts_with_member("errors"))
                            && !matches!(a.op, AssertionOp::Exists)
                    });
                    if !ok {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                "GraphQL 'errors: required' requires at least one non-'exists' body assertion on '$.errors' or a subpath (§6.3)",
                            )
                            .with_file(display_file)
                            .with_spec(spec_id)
                            .with_step(&step_id),
                        );
                    }
                }
                GraphqlErrorsPolicy::Allowed => {
                    let ok = expect.iter().any(|a| {
                        matches!(
                            &a.selector,
                            ObservationSelector::Body { path }
                                if path.starts_with_member("data") || path.starts_with_member("errors")
                        )
                    });
                    if !ok {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                "GraphQL 'errors: allowed' requires at least one body assertion on '$.data' or '$.errors' (§6.3)",
                            )
                            .with_file(display_file)
                            .with_spec(spec_id)
                            .with_step(&step_id),
                        );
                    }
                }
            }
        }
    }

    for var in &referenced_vars {
        if !declared_captures.contains(var) {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::InvalidReference,
                    format!("step '{step_id}' references variable '{var}' before it is captured"),
                )
                .with_file(display_file)
                .with_spec(spec_id)
                .with_step(&step_id),
            );
        } else if phase == StepPhase::Teardown && !requires.contains(var) {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::InvalidReference,
                    format!(
                        "teardown step '{step_id}' uses variable '{var}' without listing it in 'requires'"
                    ),
                )
                .with_file(display_file)
                .with_spec(spec_id)
                .with_step(&step_id),
            );
        }
    }

    let is_empty_response = matches!(
        operation,
        StepOperation::Request(ref req) if req.response_mode() == ResponseMode::Empty
    );
    let is_script_step = matches!(operation, StepOperation::Script(_));

    // 4. Compile `capture`
    let mut capture = BTreeMap::new();
    if let Some(cap_obj) = s_obj.get("capture").and_then(SpecValue::as_object) {
        for (var_name, cap_val) in cap_obj {
            if !declared_captures.insert(var_name.clone()) {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::DuplicateId,
                        format!(
                            "capture variable '{var_name}' cannot be redefined in scenario '{spec_id}'"
                        ),
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(&step_id),
                );
            }
            match cap_val {
                SpecValue::String(raw_jp) => {
                    if is_empty_response {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                format!(
                                    "capture '{var_name}' cannot extract from 'body' when request declares 'response: empty'"
                                ),
                            )
                            .with_file(display_file)
                            .with_spec(spec_id)
                            .with_step(&step_id),
                        );
                        continue;
                    }
                    match JsonPath::compile(raw_jp) {
                        Ok(jp) => {
                            capture.insert(var_name.clone(), CaptureSource::Body { path: jp });
                        }
                        Err(e) => {
                            diags.push(
                                Diagnostic::new(DiagnosticCode::InvalidPath, e.to_string())
                                    .with_file(display_file)
                                    .with_spec(spec_id)
                                    .with_step(&step_id)
                                    .with_path(raw_jp),
                            );
                        }
                    }
                }
                SpecValue::Object(c_map) => {
                    if let Some(raw_jp) = c_map.get("body").and_then(SpecValue::as_str) {
                        if is_empty_response {
                            diags.push(
                                Diagnostic::new(
                                    DiagnosticCode::SchemaError,
                                    format!(
                                        "capture '{var_name}' cannot extract from 'body' when request declares 'response: empty'"
                                    ),
                                )
                                .with_file(display_file)
                                .with_spec(spec_id)
                                .with_step(&step_id),
                            );
                            continue;
                        }
                        match JsonPath::compile(raw_jp) {
                            Ok(jp) => {
                                capture.insert(var_name.clone(), CaptureSource::Body { path: jp });
                            }
                            Err(e) => {
                                diags.push(
                                    Diagnostic::new(DiagnosticCode::InvalidPath, e.to_string())
                                        .with_file(display_file)
                                        .with_spec(spec_id)
                                        .with_step(&step_id)
                                        .with_path(raw_jp),
                                );
                            }
                        }
                    } else if let Some(raw_hdr) = c_map.get("header").and_then(SpecValue::as_str) {
                        if is_script_step {
                            diags.push(
                                Diagnostic::new(
                                    DiagnosticCode::SchemaError,
                                    format!(
                                        "script step '{step_id}' cannot capture HTTP header '{raw_hdr}'; write JSON to '$SPECTL_OUTPUT' and capture via JSONPath"
                                    ),
                                )
                                .with_file(display_file)
                                .with_spec(spec_id)
                                .with_step(&step_id),
                            );
                            continue;
                        }
                        let lower_h = raw_hdr.to_ascii_lowercase();
                        if http::header::HeaderName::from_bytes(lower_h.as_bytes()).is_err() {
                            diags.push(
                                Diagnostic::new(
                                    DiagnosticCode::InvalidPath,
                                    format!(
                                        "invalid HTTP header name '{raw_hdr}' in capture '{var_name}'"
                                    ),
                                )
                                .with_file(display_file)
                                .with_spec(spec_id)
                                .with_step(&step_id)
                                .with_path(raw_hdr),
                            );
                            continue;
                        }
                        if is_sensitive_header_name(&lower_h) {
                            diags.push(
                                Diagnostic::new(
                                    DiagnosticCode::InvalidPath,
                                    format!(
                                        "sensitive header '{lower_h}' cannot be captured (§12.2)"
                                    ),
                                )
                                .with_file(display_file)
                                .with_spec(spec_id)
                                .with_step(&step_id)
                                .with_path(&lower_h),
                            );
                            continue;
                        }
                        let idx = match c_map.get("index") {
                            Some(v) => match v
                                .as_number()
                                .and_then(SpecNumber::to_u64_exact)
                                .and_then(|u| usize::try_from(u).ok())
                            {
                                Some(i) => i,
                                None => {
                                    diags.push(
                                        Diagnostic::new(
                                            DiagnosticCode::SchemaError,
                                            "capture header 'index' must be a nonnegative integer",
                                        )
                                        .with_file(display_file)
                                        .with_spec(spec_id)
                                        .with_step(&step_id),
                                    );
                                    continue;
                                }
                            },
                            None => 0,
                        };
                        capture.insert(
                            var_name.clone(),
                            CaptureSource::Header {
                                name: lower_h,
                                index: idx,
                            },
                        );
                    }
                }
                _ => unreachable!(),
            }
        }
    }

    // 5. Compile `diff`
    let mut diff = Vec::new();
    if let Some(diff_obj) = s_obj.get("diff").and_then(SpecValue::as_object) {
        if diff_obj
            .get("status")
            .and_then(SpecValue::as_bool)
            .unwrap_or(false)
        {
            diff.push(ObservationSelector::Status);
        }
        if let Some(hdrs_arr) = diff_obj.get("headers").and_then(SpecValue::as_array) {
            for h_item in hdrs_arr {
                let (raw_name, selection) = match h_item {
                    SpecValue::String(s) => (s.as_str(), HeaderSelection::First),
                    SpecValue::Object(m) => {
                        let name = m["name"].as_str().expect("validated header name");
                        match compile_header_selection(m) {
                            Ok(sel) => (name, sel),
                            Err(msg) => {
                                diags.push(
                                    Diagnostic::new(DiagnosticCode::SchemaError, msg)
                                        .with_file(display_file)
                                        .with_spec(spec_id)
                                        .with_step(&step_id)
                                        .with_path(name),
                                );
                                continue;
                            }
                        }
                    }
                    _ => unreachable!(),
                };
                let lower_name = raw_name.to_ascii_lowercase();
                if http::header::HeaderName::from_bytes(lower_name.as_bytes()).is_err() {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::InvalidPath,
                            format!("invalid HTTP header name '{raw_name}' in 'diff.headers'"),
                        )
                        .with_file(display_file)
                        .with_spec(spec_id)
                        .with_step(&step_id)
                        .with_path(raw_name),
                    );
                    continue;
                }
                if is_sensitive_header_name(&lower_name) {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::InvalidPath,
                            format!("sensitive header '{lower_name}' cannot be diffed (§12.2)"),
                        )
                        .with_file(display_file)
                        .with_spec(spec_id)
                        .with_step(&step_id)
                        .with_path(&lower_name),
                    );
                    continue;
                }
                diff.push(ObservationSelector::Header {
                    name: lower_name,
                    selection,
                });
            }
        }
        if let Some(body_arr) = diff_obj.get("body").and_then(SpecValue::as_array) {
            if !body_arr.is_empty() && is_empty_response {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        format!(
                            "step '{step_id}' cannot declare 'diff.body' paths when request declares 'response: empty'"
                        ),
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(&step_id),
                );
            }
            for jp_val in body_arr {
                let raw_jp = jp_val.as_str().expect("validated jsonpath string");
                match JsonPath::compile(raw_jp) {
                    Ok(jp) => {
                        diff.push(ObservationSelector::Body { path: jp });
                    }
                    Err(e) => {
                        diags.push(
                            Diagnostic::new(DiagnosticCode::InvalidPath, e.to_string())
                                .with_file(display_file)
                                .with_spec(spec_id)
                                .with_step(&step_id)
                                .with_path(raw_jp),
                        );
                    }
                }
            }
        }
        if diff.is_empty() {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::SchemaError,
                    format!(
                        "step '{step_id}' 'diff' block must enable at least one of 'status: true', 'headers', or 'body'"
                    ),
                )
                .with_file(display_file)
                .with_spec(spec_id)
                .with_step(&step_id),
            );
        }
    }

    // 6. Compile `effects` (evaluated after primary request, expect, and capture)
    let effects = compile_step_effects(
        s_obj.get("effects"),
        &mut StepEffectsCompileCtx {
            phase,
            display_file,
            spec_id,
            step_id: &step_id,
            seen_assert_ids: &mut seen_assert_ids,
            explicit_ids: &effect_explicit_ids,
            declared_captures,
        },
        diags,
    );

    let mut retry = None;
    if let Some(retry_obj) = s_obj.get("retry").and_then(SpecValue::as_object) {
        match compile_retry_policy(retry_obj) {
            Ok(policy) => retry = Some(policy),
            Err(msg) => {
                diags.push(
                    Diagnostic::new(DiagnosticCode::SchemaError, msg)
                        .with_file(display_file)
                        .with_spec(spec_id)
                        .with_step(&step_id)
                        .with_path("retry"),
                );
            }
        }
    }

    Some(CompiledStep {
        id: step_id,
        phase,
        operation,
        expect,
        capture,
        diff,
        effects,
        requires,
        retry,
        timeout,
    })
}

fn compile_script(
    scr_val: &SpecValue,
    display_file: &str,
    spec_id: &str,
    step_id: &str,
    referenced_vars: &mut Vec<String>,
    diags: &mut Vec<Diagnostic>,
) -> ScriptPlan {
    let scr_obj = scr_val.as_object().expect("validated script");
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
                .with_file(display_file)
                .with_spec(spec_id)
                .with_step(step_id)
                .with_path("script.workingDir"),
            );
        } else {
            working_dir = Some(wd.to_string());
        }
    }

    let mut env = BTreeMap::new();
    if let Some(env_obj) = scr_obj.get("env").and_then(SpecValue::as_object) {
        for (env_key, env_val) in env_obj {
            if env_key == "SPECTL_OUTPUT" {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        "script.env cannot override reserved variable 'SPECTL_OUTPUT'",
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(step_id)
                    .with_path("script.env.SPECTL_OUTPUT"),
                );
                continue;
            }

            let sr = compile_string_or_ref(env_val, referenced_vars);
            if let StringOrRef::Literal(ref lit) = sr
                && lit.contains('\0')
            {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        format!("script.env '{env_key}' must not contain NUL bytes"),
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(step_id)
                    .with_path(format!("script.env.{env_key}")),
                );
                continue;
            }

            env.insert(env_key.clone(), sr);
        }
    }

    let run = scr_obj["run"]
        .as_str()
        .expect("validated script run")
        .to_string();

    ScriptPlan {
        shell,
        working_dir,
        env,
        run,
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_status_assertion_item(
    a_obj: &BTreeMap<String, SpecValue>,
    a_id: String,
    display_file: &str,
    spec_id: &str,
    step_id: &str,
    has_valid_status_gate: &mut bool,
    expect: &mut Vec<CompiledAssertion>,
    referenced_vars: &mut Vec<String>,
    diags: &mut Vec<Diagnostic>,
) {
    let op_str = a_obj["op"].as_str().expect("validated op");
    let compiled_op = match compile_assertion_op(op_str, a_obj.get("value"), referenced_vars) {
        Ok(op) => op,
        Err(msg) => {
            diags.push(
                Diagnostic::new(DiagnosticCode::SchemaError, msg)
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(step_id)
                    .with_path("status"),
            );
            return;
        }
    };
    match &compiled_op {
        AssertionOp::Eq(v) => {
            if is_valid_http_status_template(v) {
                *has_valid_status_gate = true;
            } else {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        "'expect.status' eq assertion must expect an integer HTTP status in 100..=599",
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(step_id)
                    .with_path("status"),
                );
            }
        }
        AssertionOp::OneOf(items) => {
            if !items.is_empty() && items.iter().all(is_valid_http_status_template) {
                *has_valid_status_gate = true;
            } else {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        "'expect.status' one_of assertion must contain only integer HTTP statuses in 100..=599",
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(step_id)
                    .with_path("status"),
                );
            }
        }
        AssertionOp::Exists
        | AssertionOp::NotExists
        | AssertionOp::Contains(_)
        | AssertionOp::Length(_, _) => {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::SchemaError,
                    format!("operator '{op_str}' is not valid for numeric 'expect.status'"),
                )
                .with_file(display_file)
                .with_spec(spec_id)
                .with_step(step_id)
                .with_path("status"),
            );
            return;
        }
        _ => {}
    }

    expect.push(CompiledAssertion {
        id: a_id,
        selector: ObservationSelector::Status,
        op: compiled_op,
    });
}

fn compile_header_selection(obj: &BTreeMap<String, SpecValue>) -> Result<HeaderSelection, String> {
    let has_index = obj.contains_key("index");
    let has_all = obj.contains_key("all");
    if has_index && has_all {
        return Err("header selector cannot specify both 'index' and 'all'".to_string());
    }
    if let Some(idx_val) = obj.get("index") {
        let Some(idx) = idx_val
            .as_number()
            .and_then(SpecNumber::to_u64_exact)
            .and_then(|u| usize::try_from(u).ok())
        else {
            return Err("header 'index' must be a nonnegative integer".to_string());
        };
        return Ok(HeaderSelection::Index(idx));
    }
    if obj.get("all").and_then(SpecValue::as_bool) == Some(true) {
        return Ok(HeaderSelection::All);
    }
    Ok(HeaderSelection::First)
}

fn is_valid_http_status_value(v: &SpecValue) -> bool {
    v.as_number()
        .and_then(SpecNumber::to_u16_exact)
        .is_some_and(|code| (100..=599).contains(&code))
}

fn is_valid_http_status_template(tpl: &ValueTemplate) -> bool {
    matches!(tpl, ValueTemplate::Literal(v) if is_valid_http_status_value(v))
}

fn compile_assertion_op(
    op_str: &str,
    val_opt: Option<&SpecValue>,
    referenced_vars: &mut Vec<String>,
) -> Result<AssertionOp, String> {
    match op_str {
        "exists" => {
            if val_opt.is_some() {
                Err("'exists' assertion must not declare 'value'".to_string())
            } else {
                Ok(AssertionOp::Exists)
            }
        }
        "not_exists" => {
            if val_opt.is_some() {
                Err("'not_exists' assertion must not declare 'value'".to_string())
            } else {
                Ok(AssertionOp::NotExists)
            }
        }
        "eq" | "neq" | "contains" => {
            let v = val_opt.ok_or_else(|| format!("'{op_str}' assertion requires 'value'"))?;
            let tpl = compile_value_template(v, referenced_vars);
            Ok(match op_str {
                "eq" => AssertionOp::Eq(tpl),
                "neq" => AssertionOp::Neq(tpl),
                _ => AssertionOp::Contains(tpl),
            })
        }
        "one_of" => {
            let v = val_opt.ok_or_else(|| "'one_of' assertion requires 'value'".to_string())?;
            let Some(arr) = v.as_array() else {
                return Err("'one_of' assertion expected value must be a JSON array".to_string());
            };
            if arr.is_empty() {
                return Err("'one_of' assertion expected array must not be empty".to_string());
            }
            Ok(AssertionOp::OneOf(
                arr.iter()
                    .map(|v| compile_value_template(v, referenced_vars))
                    .collect(),
            ))
        }
        "length" => {
            let v = val_opt.ok_or_else(|| "'length' assertion requires 'value'".to_string())?;
            let Some(num) = v.as_number() else {
                return Err(
                    "'length' assertion expected value must be a nonnegative integer".to_string(),
                );
            };
            let Some(len) = num.to_u64_exact() else {
                return Err(
                    "'length' assertion expected value must be a nonnegative integer".to_string(),
                );
            };
            Ok(AssertionOp::Length(len, num.clone()))
        }
        "gt" | "gte" | "lt" | "lte" => {
            let v = val_opt.ok_or_else(|| format!("'{op_str}' assertion requires 'value'"))?;
            let Some(num) = v.as_number() else {
                return Err(format!(
                    "'{op_str}' assertion expected value must be a JSON number"
                ));
            };
            Ok(match op_str {
                "gt" => AssertionOp::Gt(num.clone()),
                "gte" => AssertionOp::Gte(num.clone()),
                "lt" => AssertionOp::Lt(num.clone()),
                "lte" => AssertionOp::Lte(num.clone()),
                _ => unreachable!(),
            })
        }
        other => Err(format!("unsupported assertion operator '{other}'")),
    }
}

fn compile_request(
    req_val: &SpecValue,
    display_file: &str,
    spec_id: &str,
    step_id: &str,
    referenced_vars: &mut Vec<String>,
    diags: &mut Vec<Diagnostic>,
) -> Option<CompiledRequest> {
    let req_obj = req_val.as_object().expect("validated request");
    let req_type = req_obj
        .get("type")
        .and_then(SpecValue::as_str)
        .unwrap_or_else(|| {
            if req_obj.contains_key("document") {
                "GRAPHQL"
            } else {
                "HTTP"
            }
        });
    let service = req_obj
        .get("service")
        .and_then(SpecValue::as_str)
        .map(str::to_string);
    let auth = req_obj
        .get("auth")
        .and_then(SpecValue::as_str)
        .map(str::to_string);

    let mut headers = BTreeMap::new();
    if let Some(hdrs_obj) = req_obj.get("headers").and_then(SpecValue::as_object) {
        for (raw_h, h_val) in hdrs_obj {
            let lower_h = raw_h.to_ascii_lowercase();
            let val_str = h_val.as_str().expect("validated header string");
            if http::header::HeaderName::from_bytes(lower_h.as_bytes()).is_err()
                || http::header::HeaderValue::from_str(val_str).is_err()
            {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        format!("invalid HTTP header '{raw_h}' in step '{step_id}'"),
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(step_id),
                );
                continue;
            }
            if is_forbidden_transport_header(&lower_h) || is_sensitive_header_name(&lower_h) {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        format!(
                            "forbidden or sensitive header '{raw_h}' cannot be set on a step (§6.1)"
                        ),
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(step_id),
                );
                continue;
            }
            if req_type == "GRAPHQL" && matches!(lower_h.as_str(), "content-type" | "accept") {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        format!("GraphQL step must not override '{raw_h}' header (§6.3)"),
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(step_id),
                );
                continue;
            }
            if headers
                .insert(lower_h.clone(), val_str.to_string())
                .is_some()
            {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::SchemaError,
                        format!(
                            "duplicate case-insensitive header '{lower_h}' in step '{step_id}'"
                        ),
                    )
                    .with_file(display_file)
                    .with_spec(spec_id)
                    .with_step(step_id),
                );
            }
        }
    }

    match req_type {
        "HTTP" => {
            let method =
                HttpMethod::parse(req_obj["method"].as_str().expect("validated method")).unwrap();
            let mut path = Vec::new();
            for seg_v in req_obj["path"].as_array().expect("validated path") {
                match compile_string_or_ref(seg_v, referenced_vars) {
                    StringOrRef::Literal(s) => {
                        if let Err(msg) = validate_static_path_segment(&s) {
                            diags.push(
                                Diagnostic::new(DiagnosticCode::SchemaError, msg)
                                    .with_file(display_file)
                                    .with_spec(spec_id)
                                    .with_step(step_id),
                            );
                        } else {
                            path.push(StringOrRef::Literal(s));
                        }
                    }
                    StringOrRef::Ref(r) => path.push(StringOrRef::Ref(r)),
                }
            }

            let mut query = Vec::new();
            if let Some(q_arr) = req_obj.get("query").and_then(SpecValue::as_array) {
                for q_v in q_arr {
                    let q_obj = q_v.as_object().expect("validated query item");
                    let q_name = q_obj["name"].as_str().expect("validated name");
                    if q_name.chars().any(char::is_control) {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                "query parameter name must not contain control characters",
                            )
                            .with_file(display_file)
                            .with_spec(spec_id)
                            .with_step(step_id),
                        );
                    }
                    let q_val = compile_string_or_ref(&q_obj["value"], referenced_vars);
                    query.push(QueryParamPlan {
                        name: q_name.to_string(),
                        value: q_val,
                    });
                }
            }

            let json = if let Some(j_val) = req_obj.get("json") {
                if matches!(method, HttpMethod::Get | HttpMethod::Head) {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::SchemaError,
                            format!(
                                "HTTP {} must not carry a 'json' body (§6.2)",
                                method.as_str()
                            ),
                        )
                        .with_file(display_file)
                        .with_spec(spec_id)
                        .with_step(step_id),
                    );
                }
                if let Some(ct) = headers.get("content-type")
                    && !is_json_content_type(ct)
                {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::SchemaError,
                            format!(
                                "HTTP JSON request content-type '{ct}' must be application/json or application/*+json (§6.2)"
                            ),
                        )
                        .with_file(display_file)
                        .with_spec(spec_id)
                        .with_step(step_id),
                    );
                }
                Some(compile_value_template(j_val, referenced_vars))
            } else {
                None
            };

            let response = match req_obj.get("response").and_then(SpecValue::as_str) {
                None | Some("json") => ResponseMode::Json,
                Some("text") => ResponseMode::Text,
                Some("empty") => ResponseMode::Empty,
                Some("sse") => ResponseMode::Sse,
                _ => unreachable!(),
            };

            let mut sse = None;
            if let Some(sse_obj) = req_obj.get("sse").and_then(SpecValue::as_object) {
                if response != ResponseMode::Sse {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::SchemaError,
                            format!(
                                "step '{step_id}' declares 'request.sse' without 'response: sse'"
                            ),
                        )
                        .with_file(display_file)
                        .with_spec(spec_id)
                        .with_step(step_id)
                        .with_path("request.sse"),
                    );
                } else {
                    let max_events = sse_obj
                        .get("maxEvents")
                        .and_then(SpecValue::as_number)
                        .and_then(SpecNumber::to_u64_exact)
                        .and_then(|v| usize::try_from(v).ok());
                    let until_event = sse_obj
                        .get("untilEvent")
                        .and_then(SpecValue::as_str)
                        .map(str::to_string);
                    let until_data = sse_obj
                        .get("untilData")
                        .and_then(SpecValue::as_str)
                        .map(str::to_string);
                    let opts = SseOptions {
                        max_events,
                        until_event,
                        until_data,
                    };
                    if !opts.has_stop_condition() {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::SchemaError,
                                format!(
                                    "step '{step_id}' 'request.sse' must set at least one of 'maxEvents', 'untilEvent', or 'untilData'"
                                ),
                            )
                            .with_file(display_file)
                            .with_spec(spec_id)
                            .with_step(step_id)
                            .with_path("request.sse"),
                        );
                    } else {
                        sse = Some(opts);
                    }
                }
            }

            Some(CompiledRequest::Http(HttpRequestPlan {
                service,
                auth,
                method,
                path,
                query,
                headers,
                json,
                response,
                sse,
            }))
        }
        "GRAPHQL" => {
            let document = req_obj["document"]
                .as_str()
                .expect("validated document")
                .to_string();
            let operation_name = req_obj
                .get("operationName")
                .and_then(SpecValue::as_str)
                .map(str::to_string);
            let variables = req_obj
                .get("variables")
                .and_then(SpecValue::as_object)
                .map(|v_obj| {
                    let mut map = BTreeMap::new();
                    for (k, v) in v_obj {
                        map.insert(k.clone(), compile_value_template(v, referenced_vars));
                    }
                    map
                });
            let errors = match req_obj.get("errors").and_then(SpecValue::as_str) {
                None | Some("none") => GraphqlErrorsPolicy::None,
                Some("required") => GraphqlErrorsPolicy::Required,
                Some("allowed") => GraphqlErrorsPolicy::Allowed,
                _ => unreachable!(),
            };

            Some(CompiledRequest::Graphql(GraphqlRequestPlan {
                service,
                auth,
                headers,
                document,
                operation_name,
                variables,
                errors,
            }))
        }
        _ => unreachable!(),
    }
}

fn compile_string_or_ref(v: &SpecValue, referenced_vars: &mut Vec<String>) -> StringOrRef {
    match v {
        SpecValue::String(s) => StringOrRef::Literal(s.clone()),
        SpecValue::Object(m) => {
            let var = m["$ref"].as_str().expect("validated $ref").to_string();
            referenced_vars.push(var.clone());
            StringOrRef::Ref(var)
        }
        _ => unreachable!(),
    }
}

fn compile_value_template(v: &SpecValue, referenced_vars: &mut Vec<String>) -> ValueTemplate {
    match v {
        SpecValue::Array(items) => ValueTemplate::Array(
            items
                .iter()
                .map(|item| compile_value_template(item, referenced_vars))
                .collect(),
        ),
        SpecValue::Object(map) => {
            if map.len() == 1
                && let Some(SpecValue::String(var)) = map.get("$ref")
            {
                referenced_vars.push(var.clone());
                return ValueTemplate::Ref(var.clone());
            }
            let mut out = BTreeMap::new();
            for (k, val) in map {
                out.insert(k.clone(), compile_value_template(val, referenced_vars));
            }
            ValueTemplate::Object(out)
        }
        scalar => ValueTemplate::Literal(scalar.clone()),
    }
}

struct StepEffectsCompileCtx<'a> {
    phase: StepPhase,
    display_file: &'a str,
    spec_id: &'a str,
    step_id: &'a str,
    seen_assert_ids: &'a mut BTreeSet<String>,
    explicit_ids: &'a [Vec<Option<String>>],
    declared_captures: &'a mut BTreeSet<String>,
}

/// Returns `(window, interval)` in milliseconds for `eventually` or `consistently`.
fn compile_effect_window(
    eff_obj: &BTreeMap<String, SpecValue>,
    key: &str,
    window_key: &str,
    ctx: &StepEffectsCompileCtx<'_>,
    diags: &mut Vec<Diagnostic>,
) -> Option<(u64, u64)> {
    let obj = eff_obj.get(key)?.as_object()?;
    let effect = eff_obj["effect"].as_str().expect("validated effect name");
    let millis = |name: &str| {
        obj.get(name)
            .and_then(SpecValue::as_number)
            .and_then(SpecNumber::to_u64_exact)
    };
    let window = millis(window_key).expect("validated effect window");
    let interval = millis("interval").unwrap_or(50);

    let mut reject = |message: String| {
        diags.push(
            Diagnostic::new(DiagnosticCode::SchemaError, message)
                .with_file(ctx.display_file)
                .with_spec(ctx.spec_id)
                .with_step(ctx.step_id),
        );
    };
    if !eff_obj.contains_key("expect") {
        reject(format!(
            "effect check '{effect}' in step '{}' declares '{key}' without 'expect' assertions",
            ctx.step_id
        ));
    }
    if interval > window {
        reject(format!(
            "effect '{effect}' in step '{}' has {key}.interval ({interval}) greater than {key}.{window_key} ({window})",
            ctx.step_id
        ));
    }
    Some((window, interval))
}

fn compile_step_effects(
    effects_opt: Option<&SpecValue>,
    ctx: &mut StepEffectsCompileCtx<'_>,
    diags: &mut Vec<Diagnostic>,
) -> Vec<CompiledEffectCheck> {
    let Some(eff_arr) = effects_opt.and_then(SpecValue::as_array) else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(eff_arr.len());
    for (e_idx, eff_val) in eff_arr.iter().enumerate() {
        let eff_obj = eff_val.as_object().expect("validated effect check");
        let effect = eff_obj["effect"]
            .as_str()
            .expect("validated effect name")
            .to_string();

        let has_expect = eff_obj.contains_key("expect");
        let has_capture = eff_obj
            .get("capture")
            .and_then(SpecValue::as_object)
            .is_some_and(|m| !m.is_empty());
        let has_diff = eff_obj.contains_key("diff");

        if !has_expect && !has_capture && !has_diff {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::SchemaError,
                    format!(
                        "effect check '{effect}' in step '{}' must declare at least one of 'expect', 'capture', or 'diff'",
                        ctx.step_id
                    ),
                )
                .with_file(ctx.display_file)
                .with_spec(ctx.spec_id)
                .with_step(ctx.step_id),
            );
        }

        let mut eff_refs = Vec::new();
        let params = eff_obj
            .get("params")
            .and_then(SpecValue::as_object)
            .map(|p_obj| {
                let mut map = BTreeMap::new();
                for (k, v) in p_obj {
                    map.insert(k.clone(), compile_value_template(v, &mut eff_refs));
                }
                map
            });

        let eventually = compile_effect_window(eff_obj, "eventually", "timeout", ctx, diags)
            .map(|(timeout, interval)| EventuallyPolicy { timeout, interval });
        let consistently = compile_effect_window(eff_obj, "consistently", "duration", ctx, diags)
            .map(|(duration, interval)| ConsistentlyPolicy { duration, interval });
        if eventually.is_some() && consistently.is_some() {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::SchemaError,
                    format!(
                        "effect check '{effect}' in step '{}' cannot combine 'eventually' and 'consistently'; declare two effect checks in order",
                        ctx.step_id
                    ),
                )
                .with_file(ctx.display_file)
                .with_spec(ctx.spec_id)
                .with_step(ctx.step_id),
            );
        }

        let sanitized_eff: String = effect
            .chars()
            .map(|c| {
                if c.is_ascii_lowercase() || c.is_ascii_digit() {
                    c
                } else if c.is_ascii_uppercase() {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();

        let mut expect = Vec::new();
        let exp_ids = ctx
            .explicit_ids
            .get(e_idx)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if let Some(raw_exp_arr) = eff_obj.get("expect").and_then(SpecValue::as_array) {
            for (a_idx, b_val) in raw_exp_arr.iter().enumerate() {
                let b_obj = b_val.as_object().expect("validated effect assertion");
                let a_id = exp_ids
                    .get(a_idx)
                    .and_then(Clone::clone)
                    .unwrap_or_else(|| {
                        allocate_auto_assertion_id(
                            format!("effect_{sanitized_eff}_{a_idx}"),
                            ctx.seen_assert_ids,
                        )
                    });
                let raw_path = b_obj.get("path").and_then(SpecValue::as_str).unwrap_or("$");
                let jp = match JsonPath::compile(raw_path) {
                    Ok(p) => p,
                    Err(e) => {
                        diags.push(
                            Diagnostic::new(DiagnosticCode::InvalidPath, e.to_string())
                                .with_file(ctx.display_file)
                                .with_spec(ctx.spec_id)
                                .with_step(ctx.step_id)
                                .with_path(raw_path),
                        );
                        continue;
                    }
                };
                let op_str = b_obj["op"].as_str().expect("validated op");
                match compile_assertion_op(op_str, b_obj.get("value"), &mut eff_refs) {
                    Ok(compiled_op) => {
                        expect.push(CompiledEffectAssertion {
                            id: a_id,
                            path: jp,
                            op: compiled_op,
                        });
                    }
                    Err(msg) => {
                        diags.push(
                            Diagnostic::new(DiagnosticCode::SchemaError, msg)
                                .with_file(ctx.display_file)
                                .with_spec(ctx.spec_id)
                                .with_step(ctx.step_id)
                                .with_path(raw_path),
                        );
                    }
                }
            }
        }

        for var in &eff_refs {
            if !ctx.declared_captures.contains(var) {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::InvalidReference,
                        format!(
                            "effect '{effect}' in step '{}' references variable '{var}' before it is captured",
                            ctx.step_id
                        ),
                    )
                    .with_file(ctx.display_file)
                    .with_spec(ctx.spec_id)
                    .with_step(ctx.step_id),
                );
            }
        }

        let mut capture = BTreeMap::new();
        if let Some(cap_obj) = eff_obj.get("capture").and_then(SpecValue::as_object) {
            for (var_name, cap_val) in cap_obj {
                if !ctx.declared_captures.insert(var_name.clone()) {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::DuplicateId,
                            format!(
                                "capture variable '{var_name}' cannot be redefined in scenario '{}'",
                                ctx.spec_id
                            ),
                        )
                        .with_file(ctx.display_file)
                        .with_spec(ctx.spec_id)
                        .with_step(ctx.step_id),
                    );
                }
                match cap_val {
                    SpecValue::String(raw_jp) => match JsonPath::compile(raw_jp) {
                        Ok(jp) => {
                            capture.insert(var_name.clone(), jp);
                        }
                        Err(e) => {
                            diags.push(
                                Diagnostic::new(DiagnosticCode::InvalidPath, e.to_string())
                                    .with_file(ctx.display_file)
                                    .with_spec(ctx.spec_id)
                                    .with_step(ctx.step_id)
                                    .with_path(raw_jp),
                            );
                        }
                    },
                    SpecValue::Object(c_map) => {
                        if let Some(raw_jp) = c_map.get("body").and_then(SpecValue::as_str) {
                            match JsonPath::compile(raw_jp) {
                                Ok(jp) => {
                                    capture.insert(var_name.clone(), jp);
                                }
                                Err(e) => {
                                    diags.push(
                                        Diagnostic::new(DiagnosticCode::InvalidPath, e.to_string())
                                            .with_file(ctx.display_file)
                                            .with_spec(ctx.spec_id)
                                            .with_step(ctx.step_id)
                                            .with_path(raw_jp),
                                    );
                                }
                            }
                        } else if let Some(raw_hdr) =
                            c_map.get("header").and_then(SpecValue::as_str)
                        {
                            diags.push(
                                Diagnostic::new(
                                    DiagnosticCode::SchemaError,
                                    format!(
                                        "effect '{effect}' capture '{var_name}' cannot extract HTTP header '{raw_hdr}'; query the effect JSON snapshot via JSONPath"
                                    ),
                                )
                                .with_file(ctx.display_file)
                                .with_spec(ctx.spec_id)
                                .with_step(ctx.step_id),
                            );
                        }
                    }
                    _ => unreachable!(),
                }
            }
        }

        let mut diff = Vec::new();
        if ctx.phase == StepPhase::Steps
            && let Some(diff_arr) = eff_obj.get("diff").and_then(SpecValue::as_array)
        {
            for jp_val in diff_arr {
                let raw_jp = jp_val.as_str().expect("validated jsonpath string");
                match JsonPath::compile(raw_jp) {
                    Ok(jp) => diff.push(jp),
                    Err(e) => {
                        diags.push(
                            Diagnostic::new(DiagnosticCode::InvalidPath, e.to_string())
                                .with_file(ctx.display_file)
                                .with_spec(ctx.spec_id)
                                .with_step(ctx.step_id)
                                .with_path(raw_jp),
                        );
                    }
                }
            }
        }

        out.push(CompiledEffectCheck {
            effect,
            params,
            eventually,
            consistently,
            expect,
            capture,
            diff,
        });
    }

    out
}
