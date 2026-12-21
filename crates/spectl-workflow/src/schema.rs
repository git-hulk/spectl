use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use spectl_core::value::SpecValue;
use std::sync::OnceLock;

const WORKFLOWS_SCHEMA_RAW: &str = include_str!("../schemas/v1alpha1/workflows.schema.json");

fn workflows_validator() -> &'static jsonschema::Validator {
    static VALIDATOR: OnceLock<jsonschema::Validator> = OnceLock::new();
    VALIDATOR.get_or_init(|| {
        let schema_json: serde_json::Value = serde_json::from_str(WORKFLOWS_SCHEMA_RAW)
            .expect("embedded workflows.schema.json must be valid JSON");
        jsonschema::draft202012::new(&schema_json)
            .expect("embedded workflows.schema.json must compile under Draft 2020-12")
    })
}

pub(crate) fn validate_workflows_schema(
    value: &SpecValue,
    display_file: &str,
) -> Result<(), Vec<WorkflowDiagnostic>> {
    let instance = value.to_serde_json();
    let validator = workflows_validator();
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
