use serde::{Deserialize, Serialize};
use std::fmt;

/// Stable machine-readable diagnostic codes (§11.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DiagnosticCode {
    // Invalid (preflight -> exit 2)
    ParseError,
    SchemaError,
    DuplicateId,
    InvalidPath,
    InvalidReference,
    UnknownService,
    UnknownAuth,
    UnknownEffect,
    InvalidProfile,
    MissingEnv,
    InvalidLedger,
    StaleLedger,

    // Contract failure (exit 1 unless waived)
    AssertionMismatch,
    ResponseModeMismatch,
    InvalidGraphqlEnvelope,
    GraphqlErrorsPolicy,

    // Execution error (exit 3)
    ConnectError,
    TlsError,
    Timeout,
    BodyReadError,
    ResponseTooLarge,
    CaptureMissing,
    InvalidResolvedInput,
    ResetFailed,
    TeardownFailed,
    ScriptFailed,
    ScriptOutputInvalid,
    ProfileHookFailed,
    ServiceStartFailed,
    EffectFailed,
    Cancelled,
    ReportError,

    // Compare
    ReferenceContractFailed,
    ReferenceExecutionError,
    CandidateContractFailed,
    CandidateExecutionError,
    BehaviorDifference,
    ProjectionMissingBoth,

    // Selection (exit 4)
    NoMatch,

    // Lint findings (exit 1 in `spectl lint`)
    UnusedCapture,
    UnusedService,
    UnusedAuth,
    UnusedEffect,
    NonLowercaseHeader,
    MissingTags,
}

impl DiagnosticCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ParseError => "PARSE_ERROR",
            Self::SchemaError => "SCHEMA_ERROR",
            Self::DuplicateId => "DUPLICATE_ID",
            Self::InvalidPath => "INVALID_PATH",
            Self::InvalidReference => "INVALID_REFERENCE",
            Self::UnknownService => "UNKNOWN_SERVICE",
            Self::UnknownAuth => "UNKNOWN_AUTH",
            Self::UnknownEffect => "UNKNOWN_EFFECT",
            Self::InvalidProfile => "INVALID_PROFILE",
            Self::MissingEnv => "MISSING_ENV",
            Self::InvalidLedger => "INVALID_LEDGER",
            Self::StaleLedger => "STALE_LEDGER",
            Self::AssertionMismatch => "ASSERTION_MISMATCH",
            Self::ResponseModeMismatch => "RESPONSE_MODE_MISMATCH",
            Self::InvalidGraphqlEnvelope => "INVALID_GRAPHQL_ENVELOPE",
            Self::GraphqlErrorsPolicy => "GRAPHQL_ERRORS_POLICY",
            Self::ConnectError => "CONNECT_ERROR",
            Self::TlsError => "TLS_ERROR",
            Self::Timeout => "TIMEOUT",
            Self::BodyReadError => "BODY_READ_ERROR",
            Self::ResponseTooLarge => "RESPONSE_TOO_LARGE",
            Self::CaptureMissing => "CAPTURE_MISSING",
            Self::InvalidResolvedInput => "INVALID_RESOLVED_INPUT",
            Self::ResetFailed => "RESET_FAILED",
            Self::TeardownFailed => "TEARDOWN_FAILED",
            Self::ScriptFailed => "SCRIPT_FAILED",
            Self::ScriptOutputInvalid => "SCRIPT_OUTPUT_INVALID",
            Self::ProfileHookFailed => "PROFILE_HOOK_FAILED",
            Self::ServiceStartFailed => "SERVICE_START_FAILED",
            Self::EffectFailed => "EFFECT_FAILED",
            Self::Cancelled => "CANCELLED",
            Self::ReportError => "REPORT_ERROR",
            Self::ReferenceContractFailed => "REFERENCE_CONTRACT_FAILED",
            Self::ReferenceExecutionError => "REFERENCE_EXECUTION_ERROR",
            Self::CandidateContractFailed => "CANDIDATE_CONTRACT_FAILED",
            Self::CandidateExecutionError => "CANDIDATE_EXECUTION_ERROR",
            Self::BehaviorDifference => "BEHAVIOR_DIFFERENCE",
            Self::ProjectionMissingBoth => "PROJECTION_MISSING_BOTH",
            Self::NoMatch => "NO_MATCH",
            Self::UnusedCapture => "UNUSED_CAPTURE",
            Self::UnusedService => "UNUSED_SERVICE",
            Self::UnusedAuth => "UNUSED_AUTH",
            Self::UnusedEffect => "UNUSED_EFFECT",
            Self::NonLowercaseHeader => "NON_LOWERCASE_HEADER",
            Self::MissingTags => "MISSING_TAGS",
        }
    }
}

impl fmt::Display for DiagnosticCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured diagnostic message suitable for reports and human display.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub code: DiagnosticCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl Diagnostic {
    pub fn new(code: DiagnosticCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            file: None,
            line: None,
            column: None,
            spec_id: None,
            step_id: None,
            path: None,
        }
    }

    pub fn with_file(mut self, file: impl Into<String>) -> Self {
        self.file = Some(file.into());
        self
    }

    pub fn with_location(mut self, line: usize, column: usize) -> Self {
        if line > 0 {
            self.line = Some(line);
        }
        if column > 0 {
            self.column = Some(column);
        }
        self
    }

    pub fn with_spec(mut self, spec_id: impl Into<String>) -> Self {
        self.spec_id = Some(spec_id.into());
        self
    }

    pub fn with_step(mut self, step_id: impl Into<String>) -> Self {
        self.step_id = Some(step_id.into());
        self
    }

    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }
}

/// Process exit codes and priority rules (§11.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum ExitCode {
    Success = 0,
    FailureGate = 1,
    Invalid = 2,
    RuntimeError = 3,
    NoMatch = 4,
    Interrupted = 130,
}

impl ExitCode {
    pub fn as_i32(self) -> i32 {
        self as i32
    }
}
