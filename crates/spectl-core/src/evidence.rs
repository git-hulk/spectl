use crate::error::{Diagnostic, DiagnosticCode};
use crate::loader::read_bounded_file;
use crate::parser::{MAX_NESTING_DEPTH, parse_json_strict};
use crate::schema::{SchemaKind, validate_against_schema};
use crate::value::SpecValue;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Per-value display byte limit before truncation (§11.3).
pub const MAX_EVIDENCE_VALUE_BYTES: usize = 4096;
/// Maximum serialized report size (§11.3: 64 MiB).
pub const MAX_REPORT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RawScenarioStatus {
    Pass,
    Fail,
    Error,
    NotRun,
}

impl RawScenarioStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Error => "ERROR",
            Self::NotRun => "NOT_RUN",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GateScenarioStatus {
    Pass,
    Fail,
    Error,
    Xfail,
    Xpass,
    NotRun,
}

impl GateScenarioStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Error => "ERROR",
            Self::Xfail => "XFAIL",
            Self::Xpass => "XPASS",
            Self::NotRun => "NOT_RUN",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StepExecutionStatus {
    Pass,
    Fail,
    Error,
    Skipped,
    NotRun,
}

impl StepExecutionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Error => "ERROR",
            Self::Skipped => "SKIPPED",
            Self::NotRun => "NOT_RUN",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TypedValueEvidence {
    #[serde(rename = "type")]
    pub value_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redacted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<serde_json::Value>,
}

impl TypedValueEvidence {
    pub fn from_optional_value(
        val_opt: Option<&SpecValue>,
        redact: bool,
        secret_values: &[String],
    ) -> Self {
        let Some(val) = val_opt else {
            return Self {
                value_type: "missing".to_string(),
                redacted: None,
                truncated: None,
                value: None,
            };
        };
        if matches!(val, SpecValue::Null) {
            return Self {
                value_type: "null".to_string(),
                redacted: None,
                truncated: None,
                value: None,
            };
        };
        let value_type = val.kind_name().to_string();
        if redact {
            return Self {
                value_type,
                redacted: Some(true),
                truncated: None,
                value: None,
            };
        }

        // Mask configured secrets & bound output to 4 KiB (§11.3, §12.2)
        let (masked_json, truncated) = sanitize_and_bound_value(val, secret_values);
        Self {
            value_type,
            redacted: Some(false),
            truncated: if truncated { Some(true) } else { None },
            value: Some(masked_json),
        }
    }
}

fn sanitize_and_bound_value(
    val: &SpecValue,
    secret_values: &[String],
) -> (serde_json::Value, bool) {
    match val {
        SpecValue::String(s) => {
            let masked = mask_secrets_and_controls(s, secret_values);
            if masked.len() > MAX_EVIDENCE_VALUE_BYTES {
                let mut cut = MAX_EVIDENCE_VALUE_BYTES;
                while !masked.is_char_boundary(cut) {
                    cut -= 1;
                }
                (serde_json::Value::String(masked[..cut].to_string()), true)
            } else {
                (serde_json::Value::String(masked), false)
            }
        }
        other => {
            let mut canonical = other.to_canonical_json();
            for sec in secret_values {
                if !sec.is_empty() && canonical.contains(sec) {
                    canonical = canonical.replace(sec, "[masked-secret]");
                }
            }
            if canonical.len() > MAX_EVIDENCE_VALUE_BYTES {
                let mut cut = MAX_EVIDENCE_VALUE_BYTES;
                while !canonical.is_char_boundary(cut) {
                    cut -= 1;
                }
                (
                    serde_json::Value::String(canonical[..cut].to_string()),
                    true,
                )
            } else {
                let j = sanitize_json_tree(other.to_serde_json(), secret_values);
                (j, false)
            }
        }
    }
}

fn sanitize_json_tree(val: serde_json::Value, secret_values: &[String]) -> serde_json::Value {
    match val {
        serde_json::Value::String(s) => {
            serde_json::Value::String(mask_secrets_and_controls(&s, secret_values))
        }
        serde_json::Value::Array(arr) => serde_json::Value::Array(
            arr.into_iter()
                .map(|v| sanitize_json_tree(v, secret_values))
                .collect(),
        ),
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(
                    mask_secrets_and_controls(&k, secret_values),
                    sanitize_json_tree(v, secret_values),
                );
            }
            serde_json::Value::Object(out)
        }
        other => other,
    }
}

/// Mask configured secrets and escape terminal control characters (preventing ANSI escape injection §11.2).
pub fn mask_secrets_and_controls(input: &str, secret_values: &[String]) -> String {
    let mut s = input.to_string();
    for sec in secret_values {
        if !sec.is_empty() && s.contains(sec) {
            s = s.replace(sec, "[masked-secret]");
        }
    }
    let mut escaped = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_control() && !matches!(ch, '\n' | '\t') {
            use std::fmt::Write;
            let _ = write!(escaped, "\\u{{{:04x}}}", ch as u32);
        } else {
            escaped.push(ch);
        }
    }
    escaped
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssertionEvidence {
    pub id: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<DiagnosticCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<TypedValueEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<TypedValueEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepEvidence {
    pub id: String,
    pub phase: String,
    pub status: StepExecutionStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<DiagnosticCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_variables: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    pub assertions: Vec<AssertionEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaiverEvidence {
    pub profile: String,
    pub issue: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SideReport {
    pub status: RawScenarioStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_status: Option<RawScenarioStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teardown_status: Option<RawScenarioStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<StepEvidence>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DifferenceEvidence {
    pub step_id: String,
    pub region: String,
    pub path: String,
    pub code: DiagnosticCode,
    pub reference: TypedValueEvidence,
    pub candidate: TypedValueEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScenarioReport {
    pub spec_id: String,
    pub spec_digest: String,
    pub complexity: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_status: Option<RawScenarioStatus>,
    pub status: GateScenarioStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_status: Option<RawScenarioStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teardown_status: Option<RawScenarioStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<DiagnosticCode>,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiver: Option<WaiverEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<StepEvidence>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<SideReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate: Option<SideReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub differences: Option<Vec<DifferenceEvidence>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuiteSummary {
    pub selected: usize,
    pub pass: usize,
    pub fail: usize,
    pub error: usize,
    pub invalid: usize,
    pub xfail: usize,
    pub xpass: usize,
    pub not_run: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub api_version: String,
    pub kind: String,
    pub mode: String,
    pub run_id: String,
    pub engine_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidate_profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub known_failures_digest: Option<String>,
    pub started_at: String,
    pub duration_ms: u64,
    pub interrupted: bool,
    pub require_all_pass: bool,
    pub summary: SuiteSummary,
    pub scenarios: Vec<ScenarioReport>,
    pub diagnostics: Vec<Diagnostic>,
    pub exit_code: i32,
}

/// Load and validate a `Report` JSON file against `report.schema.json` (§11.1, used by `spectl next`).
pub fn load_and_validate_report_json(path: &Path) -> Result<SpecValue, Diagnostic> {
    let display = path.to_string_lossy().to_string();
    let bytes = read_bounded_file(path, &display, MAX_REPORT_BYTES)?;
    let val = parse_json_strict(&bytes, MAX_REPORT_BYTES, MAX_NESTING_DEPTH).map_err(|pe| {
        Diagnostic::new(DiagnosticCode::ParseError, pe.message)
            .with_file(&display)
            .with_location(pe.line, pe.column)
    })?;
    if let Err(mut diags) = validate_against_schema(SchemaKind::Report, &val, Some(&display)) {
        return Err(diags.remove(0));
    }
    Ok(val)
}
