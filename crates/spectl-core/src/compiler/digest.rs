use crate::model::{
    CaptureSource, CompiledAssertion, CompiledRequest, CompiledScenario, CompiledStep,
    HeaderSelection, ObservationSelector, ScriptPlan, StepOperation, StepPhase, StringOrRef,
};
use crate::value::{SpecNumber, SpecValue};
use std::collections::BTreeMap;

/// Build the normalized `SpecValue` of a compiled scenario for deterministic SHA-256 `specDigest` (§5.4).
pub fn scenario_to_normalized_spec_value(scen: &CompiledScenario) -> SpecValue {
    let mut root = BTreeMap::new();
    root.insert(
        "apiVersion".to_string(),
        SpecValue::String("spectl/v1alpha1".to_string()),
    );
    root.insert(
        "kind".to_string(),
        SpecValue::String("Scenario".to_string()),
    );

    let mut meta = BTreeMap::new();
    meta.insert(
        "id".to_string(),
        SpecValue::String(scen.metadata.id.clone()),
    );
    meta.insert(
        "title".to_string(),
        SpecValue::String(scen.metadata.title.clone()),
    );
    meta.insert(
        "owner".to_string(),
        SpecValue::String(scen.metadata.owner.clone()),
    );
    if let Some(ref src) = scen.metadata.source {
        meta.insert("source".to_string(), SpecValue::String(src.clone()));
    }
    meta.insert(
        "tags".to_string(),
        SpecValue::Array(
            scen.metadata
                .tags
                .iter()
                .map(|t| SpecValue::String(t.clone()))
                .collect(),
        ),
    );
    meta.insert(
        "complexity".to_string(),
        SpecValue::Number(SpecNumber::from_u64(scen.metadata.complexity as u64)),
    );
    root.insert("metadata".to_string(), SpecValue::Object(meta));
    root.insert("rule".to_string(), SpecValue::String(scen.rule.clone()));

    root.insert(
        "setup".to_string(),
        SpecValue::Array(
            scen.setup
                .iter()
                .map(step_to_normalized_spec_value)
                .collect(),
        ),
    );
    root.insert(
        "steps".to_string(),
        SpecValue::Array(
            scen.steps
                .iter()
                .map(step_to_normalized_spec_value)
                .collect(),
        ),
    );
    root.insert(
        "teardown".to_string(),
        SpecValue::Array(
            scen.teardown
                .iter()
                .map(step_to_normalized_spec_value)
                .collect(),
        ),
    );
    SpecValue::Object(root)
}

fn step_to_normalized_spec_value(step: &CompiledStep) -> SpecValue {
    let mut m = BTreeMap::new();
    m.insert("id".to_string(), SpecValue::String(step.id.clone()));
    match &step.operation {
        StepOperation::Request(req) => {
            m.insert("request".to_string(), request_to_normalized_spec_value(req));
            m.insert(
                "expect".to_string(),
                SpecValue::Array(
                    step.expect
                        .iter()
                        .map(assertion_to_normalized_spec_value)
                        .collect(),
                ),
            );
        }
        StepOperation::Script(scr) => {
            m.insert("script".to_string(), script_to_normalized_spec_value(scr));
        }
    }
    if step.phase != StepPhase::Teardown {
        let mut cap = BTreeMap::new();
        for (k, src) in &step.capture {
            cap.insert(k.clone(), capture_source_to_normalized_spec_value(src));
        }
        m.insert("capture".to_string(), SpecValue::Object(cap));
    }
    if step.phase == StepPhase::Steps && !step.diff.is_empty() {
        m.insert(
            "diff".to_string(),
            SpecValue::Array(
                step.diff
                    .iter()
                    .map(selector_to_normalized_spec_value)
                    .collect(),
            ),
        );
    }
    if step.phase == StepPhase::Teardown {
        m.insert(
            "requires".to_string(),
            SpecValue::Array(
                step.requires
                    .iter()
                    .map(|r| SpecValue::String(r.clone()))
                    .collect(),
            ),
        );
    }
    if let Some(t) = step.timeout_ms {
        m.insert(
            "timeoutMs".to_string(),
            SpecValue::Number(SpecNumber::from_u64(t)),
        );
    }
    SpecValue::Object(m)
}

fn request_to_normalized_spec_value(request: &CompiledRequest) -> SpecValue {
    let mut m = BTreeMap::new();
    match request {
        CompiledRequest::Http(h) => {
            m.insert("type".to_string(), SpecValue::String("HTTP".to_string()));
            if let Some(ref svc) = h.service {
                m.insert("service".to_string(), SpecValue::String(svc.clone()));
            }
            if let Some(ref auth) = h.auth {
                m.insert("auth".to_string(), SpecValue::String(auth.clone()));
            }
            m.insert(
                "method".to_string(),
                SpecValue::String(h.method.as_str().to_string()),
            );
            m.insert(
                "path".to_string(),
                SpecValue::Array(h.path.iter().map(string_or_ref_to_spec_value).collect()),
            );
            m.insert(
                "query".to_string(),
                SpecValue::Array(
                    h.query
                        .iter()
                        .map(|q| {
                            let mut qm = BTreeMap::new();
                            qm.insert("name".to_string(), SpecValue::String(q.name.clone()));
                            qm.insert("value".to_string(), string_or_ref_to_spec_value(&q.value));
                            SpecValue::Object(qm)
                        })
                        .collect(),
                ),
            );
            let mut hdrs = BTreeMap::new();
            for (k, v) in &h.headers {
                hdrs.insert(k.clone(), SpecValue::String(v.clone()));
            }
            m.insert("headers".to_string(), SpecValue::Object(hdrs));
            if let Some(ref j) = h.json {
                m.insert("json".to_string(), j.to_canonical_spec_value());
            }
            m.insert(
                "response".to_string(),
                SpecValue::String(h.response.as_str().to_string()),
            );
        }
        CompiledRequest::Graphql(g) => {
            m.insert("type".to_string(), SpecValue::String("GRAPHQL".to_string()));
            if let Some(ref svc) = g.service {
                m.insert("service".to_string(), SpecValue::String(svc.clone()));
            }
            if let Some(ref auth) = g.auth {
                m.insert("auth".to_string(), SpecValue::String(auth.clone()));
            }
            let mut hdrs = BTreeMap::new();
            for (k, v) in &g.headers {
                hdrs.insert(k.clone(), SpecValue::String(v.clone()));
            }
            m.insert("headers".to_string(), SpecValue::Object(hdrs));
            m.insert(
                "document".to_string(),
                SpecValue::String(g.document.clone()),
            );
            if let Some(ref op) = g.operation_name {
                m.insert("operationName".to_string(), SpecValue::String(op.clone()));
            }
            if let Some(ref vars) = g.variables {
                let mut vm = BTreeMap::new();
                for (k, v) in vars {
                    vm.insert(k.clone(), v.to_canonical_spec_value());
                }
                m.insert("variables".to_string(), SpecValue::Object(vm));
            }
            m.insert(
                "errors".to_string(),
                SpecValue::String(g.errors.as_str().to_string()),
            );
        }
    }
    SpecValue::Object(m)
}

fn script_to_normalized_spec_value(scr: &ScriptPlan) -> SpecValue {
    let mut m = BTreeMap::new();
    m.insert(
        "shell".to_string(),
        SpecValue::String(scr.shell.as_str().to_string()),
    );
    if let Some(ref wd) = scr.working_dir {
        m.insert("workingDir".to_string(), SpecValue::String(wd.clone()));
    }
    let mut env = BTreeMap::new();
    for (k, v) in &scr.env {
        env.insert(k.clone(), string_or_ref_to_spec_value(v));
    }
    m.insert("env".to_string(), SpecValue::Object(env));
    m.insert("run".to_string(), SpecValue::String(scr.run.clone()));
    SpecValue::Object(m)
}

fn string_or_ref_to_spec_value(sr: &StringOrRef) -> SpecValue {
    match sr {
        StringOrRef::Literal(s) => SpecValue::String(s.clone()),
        StringOrRef::Ref(var) => {
            let mut m = BTreeMap::new();
            m.insert("$ref".to_string(), SpecValue::String(var.clone()));
            SpecValue::Object(m)
        }
    }
}

fn selector_to_normalized_spec_value(sel: &ObservationSelector) -> SpecValue {
    let mut m = BTreeMap::new();
    match sel {
        ObservationSelector::Status => {
            m.insert(
                "region".to_string(),
                SpecValue::String("status".to_string()),
            );
        }
        ObservationSelector::Header { name, selection } => {
            m.insert(
                "region".to_string(),
                SpecValue::String("headers".to_string()),
            );
            m.insert("name".to_string(), SpecValue::String(name.clone()));
            match selection {
                HeaderSelection::First => {
                    m.insert(
                        "selection".to_string(),
                        SpecValue::String("first".to_string()),
                    );
                }
                HeaderSelection::Index(i) => {
                    m.insert(
                        "index".to_string(),
                        SpecValue::Number(SpecNumber::from_u64(*i as u64)),
                    );
                }
                HeaderSelection::All => {
                    m.insert(
                        "selection".to_string(),
                        SpecValue::String("all".to_string()),
                    );
                }
            }
        }
        ObservationSelector::Body { path } => {
            m.insert("region".to_string(), SpecValue::String("body".to_string()));
            m.insert(
                "path".to_string(),
                SpecValue::String(path.canonical_str().to_string()),
            );
        }
    }
    SpecValue::Object(m)
}

fn capture_source_to_normalized_spec_value(src: &CaptureSource) -> SpecValue {
    let mut m = BTreeMap::new();
    match src {
        CaptureSource::Header { name, index } => {
            m.insert(
                "region".to_string(),
                SpecValue::String("headers".to_string()),
            );
            m.insert("name".to_string(), SpecValue::String(name.clone()));
            m.insert(
                "index".to_string(),
                SpecValue::Number(SpecNumber::from_u64(*index as u64)),
            );
        }
        CaptureSource::Body { path } => {
            m.insert("region".to_string(), SpecValue::String("body".to_string()));
            m.insert(
                "path".to_string(),
                SpecValue::String(path.canonical_str().to_string()),
            );
        }
    }
    SpecValue::Object(m)
}

fn assertion_to_normalized_spec_value(a: &CompiledAssertion) -> SpecValue {
    let mut m = BTreeMap::new();
    m.insert("id".to_string(), SpecValue::String(a.id.clone()));
    m.insert(
        "target".to_string(),
        selector_to_normalized_spec_value(&a.selector),
    );
    m.insert("op".to_string(), SpecValue::String(a.op.name().to_string()));
    if let Some(v) = a.op.expected_value() {
        m.insert("value".to_string(), v);
    }
    SpecValue::Object(m)
}
