use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use spectl_core::value::SpecValue;
use std::sync::OnceLock;

const WORKFLOWS_SCHEMA_RAW: &str = include_str!("../schemas/v1alpha1/workflows.schema.json");
const FLOW_PLAN_SCHEMA_RAW: &str = include_str!("../schemas/v1alpha1/flow-plan.schema.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkflowSchemaKind {
    Workflows,
    FlowPlan,
}

fn validator_for(kind: WorkflowSchemaKind) -> &'static jsonschema::Validator {
    static WORKFLOWS_V: OnceLock<jsonschema::Validator> = OnceLock::new();
    static FLOW_PLAN_V: OnceLock<jsonschema::Validator> = OnceLock::new();

    let build = |raw: &str| {
        let schema_json: serde_json::Value =
            serde_json::from_str(raw).expect("embedded workflow JSON Schema must be valid JSON");
        jsonschema::draft202012::new(&schema_json)
            .expect("embedded workflow JSON Schema must compile under Draft 2020-12")
    };

    match kind {
        WorkflowSchemaKind::Workflows => WORKFLOWS_V.get_or_init(|| build(WORKFLOWS_SCHEMA_RAW)),
        WorkflowSchemaKind::FlowPlan => FLOW_PLAN_V.get_or_init(|| build(FLOW_PLAN_SCHEMA_RAW)),
    }
}

pub(crate) fn validate_workflow_schema(
    kind: WorkflowSchemaKind,
    value: &SpecValue,
    display_file: &str,
) -> Result<(), Vec<WorkflowDiagnostic>> {
    let instance = value.to_serde_json();
    let validator = validator_for(kind);
    let mut diags = Vec::new();

    for err in validator.iter_errors(&instance) {
        let path_str = err.instance_path.to_string();
        let mut diag =
            WorkflowDiagnostic::new(WorkflowDiagnosticCode::SchemaError, err.to_string())
                .with_file(display_file);
        if !path_str.is_empty() {
            diag = diag.with_path(path_str);
        }
        diags.push(diag);
    }

    if diags.is_empty() { Ok(()) } else { Err(diags) }
}
