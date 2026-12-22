use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use spectl_core::value::SpecValue;
use std::sync::OnceLock;

const WORKFLOWS_SCHEMA_RAW: &str = include_str!("../schemas/v1alpha1/workflows.schema.json");
pub(crate) const FLOW_PLAN_SCHEMA_RAW: &str =
    include_str!("../schemas/v1alpha1/flow-plan.schema.json");
const FLOW_AGENT_IO_SCHEMA_RAW: &str =
    include_str!("../schemas/v1alpha1/flow-agent-io.schema.json");
const WORKFLOW_STATUS_SCHEMA_RAW: &str =
    include_str!("../schemas/v1alpha1/workflow-status.schema.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkflowSchemaKind {
    Workflows,
    FlowPlan,
    ReproductionOutput,
    ResearchOutput,
    CoderOutput,
    ReviewVerdict,
    WorkflowStatus,
}

pub(crate) fn claude_review_schema() -> String {
    let mut schema: serde_json::Value = serde_json::from_str(FLOW_AGENT_IO_SCHEMA_RAW)
        .expect("embedded agent schema must be valid JSON");
    // Claude needs a standalone object, without the other agent types or the dialect URI.
    let mut verdict = schema["$defs"]["reviewVerdict"].take();
    verdict["properties"]["findings"]["items"] = schema["$defs"]["reviewFinding"].take();
    verdict.to_string()
}

fn build_sub_validator(raw: &str, target_ref: Option<&str>) -> jsonschema::Validator {
    let mut schema_json: serde_json::Value =
        serde_json::from_str(raw).expect("embedded workflow JSON Schema must be valid JSON");
    if let Some(r) = target_ref
        && let Some(obj) = schema_json.as_object_mut()
    {
        obj.remove("oneOf");
        obj.insert("$ref".to_string(), serde_json::Value::String(r.to_string()));
    }
    jsonschema::draft202012::new(&schema_json)
        .expect("embedded workflow JSON Schema must compile under Draft 2020-12")
}

fn validator_for(kind: WorkflowSchemaKind) -> &'static jsonschema::Validator {
    static WORKFLOWS_V: OnceLock<jsonschema::Validator> = OnceLock::new();
    static FLOW_PLAN_V: OnceLock<jsonschema::Validator> = OnceLock::new();
    static REPRODUCTION_OUT_V: OnceLock<jsonschema::Validator> = OnceLock::new();
    static RESEARCH_OUT_V: OnceLock<jsonschema::Validator> = OnceLock::new();
    static CODER_OUT_V: OnceLock<jsonschema::Validator> = OnceLock::new();
    static REVIEW_OUT_V: OnceLock<jsonschema::Validator> = OnceLock::new();
    static STATUS_V: OnceLock<jsonschema::Validator> = OnceLock::new();

    match kind {
        WorkflowSchemaKind::Workflows => {
            WORKFLOWS_V.get_or_init(|| build_sub_validator(WORKFLOWS_SCHEMA_RAW, None))
        }
        WorkflowSchemaKind::FlowPlan => {
            FLOW_PLAN_V.get_or_init(|| build_sub_validator(FLOW_PLAN_SCHEMA_RAW, None))
        }
        WorkflowSchemaKind::ReproductionOutput => REPRODUCTION_OUT_V.get_or_init(|| {
            build_sub_validator(FLOW_AGENT_IO_SCHEMA_RAW, Some("#/$defs/reproductionOutput"))
        }),
        WorkflowSchemaKind::ResearchOutput => RESEARCH_OUT_V.get_or_init(|| {
            build_sub_validator(FLOW_AGENT_IO_SCHEMA_RAW, Some("#/$defs/researchOutput"))
        }),
        WorkflowSchemaKind::CoderOutput => CODER_OUT_V.get_or_init(|| {
            build_sub_validator(FLOW_AGENT_IO_SCHEMA_RAW, Some("#/$defs/coderOutput"))
        }),
        WorkflowSchemaKind::ReviewVerdict => REVIEW_OUT_V.get_or_init(|| {
            build_sub_validator(FLOW_AGENT_IO_SCHEMA_RAW, Some("#/$defs/reviewVerdict"))
        }),
        WorkflowSchemaKind::WorkflowStatus => {
            STATUS_V.get_or_init(|| build_sub_validator(WORKFLOW_STATUS_SCHEMA_RAW, None))
        }
    }
}

pub(crate) fn validate_workflow_schema(
    kind: WorkflowSchemaKind,
    value: &SpecValue,
    display_file: &str,
) -> Result<(), Vec<WorkflowDiagnostic>> {
    validate_serde_workflow_schema(
        kind,
        &value.to_serde_json(),
        display_file,
        WorkflowDiagnosticCode::SchemaError,
    )
}

pub(crate) fn validate_serde_workflow_schema(
    kind: WorkflowSchemaKind,
    instance: &serde_json::Value,
    display_file: &str,
    code: WorkflowDiagnosticCode,
) -> Result<(), Vec<WorkflowDiagnostic>> {
    let validator = validator_for(kind);
    let mut diags = Vec::new();

    for err in validator.iter_errors(instance) {
        let path_str = err.instance_path.to_string();
        let mut diag = WorkflowDiagnostic::new(code, err.to_string()).with_file(display_file);
        if !path_str.is_empty() {
            diag = diag.with_path(path_str);
        }
        diags.push(diag);
    }

    if diags.is_empty() { Ok(()) } else { Err(diags) }
}
