//! Offline JSON Schema Draft 2020-12 structural validators embedded inside `spectl-core`.

use crate::error::{Diagnostic, DiagnosticCode};
use crate::value::SpecValue;
use std::sync::OnceLock;

pub const CONFIG_SCHEMA_RAW: &str = include_str!("../schemas/v1alpha1/config.schema.json");
pub const SCENARIO_SCHEMA_RAW: &str = include_str!("../schemas/v1alpha1/scenario.schema.json");
pub const BASELINE_SCHEMA_RAW: &str = include_str!("../schemas/v1alpha1/baseline.schema.json");
pub const REPORT_SCHEMA_RAW: &str = include_str!("../schemas/v1alpha1/report.schema.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaKind {
    Config,
    Scenario,
    Baseline,
    Report,
}

fn validator_for_kind(kind: SchemaKind) -> &'static jsonschema::Validator {
    static CONFIG_V: OnceLock<jsonschema::Validator> = OnceLock::new();
    static SCENARIO_V: OnceLock<jsonschema::Validator> = OnceLock::new();
    static BASELINE_V: OnceLock<jsonschema::Validator> = OnceLock::new();
    static REPORT_V: OnceLock<jsonschema::Validator> = OnceLock::new();

    let build = |raw: &str| {
        let schema_json: serde_json::Value =
            serde_json::from_str(raw).expect("embedded JSON Schema must be valid JSON");
        jsonschema::draft202012::new(&schema_json)
            .expect("embedded JSON Schema must compile under Draft 2020-12")
    };

    match kind {
        SchemaKind::Config => CONFIG_V.get_or_init(|| build(CONFIG_SCHEMA_RAW)),
        SchemaKind::Scenario => SCENARIO_V.get_or_init(|| build(SCENARIO_SCHEMA_RAW)),
        SchemaKind::Baseline => BASELINE_V.get_or_init(|| build(BASELINE_SCHEMA_RAW)),
        SchemaKind::Report => REPORT_V.get_or_init(|| build(REPORT_SCHEMA_RAW)),
    }
}

/// Validate a `serde_json::Value` against one of the embedded Draft 2020-12 schemas.
pub fn validate_serde_against_schema(
    kind: SchemaKind,
    instance: &serde_json::Value,
    display_file: Option<&str>,
) -> Result<(), Vec<Diagnostic>> {
    let validator = validator_for_kind(kind);
    let mut diags = Vec::new();
    for err in validator.iter_errors(instance) {
        let path_str = err.instance_path.to_string();
        let mut d = Diagnostic::new(DiagnosticCode::SchemaError, err.to_string());
        if let Some(f) = display_file {
            d = d.with_file(f);
        }
        if !path_str.is_empty() {
            d = d.with_path(path_str);
        }
        diags.push(d);
    }
    if diags.is_empty() { Ok(()) } else { Err(diags) }
}

/// Validate a `SpecValue` against an embedded Draft 2020-12 schema.
pub fn validate_against_schema(
    kind: SchemaKind,
    value: &SpecValue,
    display_file: Option<&str>,
) -> Result<(), Vec<Diagnostic>> {
    let json_val = value.to_serde_json();
    validate_serde_against_schema(kind, &json_val, display_file)
}
