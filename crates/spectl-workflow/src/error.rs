use serde::{Deserialize, Serialize};
use std::fmt;

/// Stable machine-readable diagnostic codes for `spectl workflow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WorkflowDiagnosticCode {
    ParseError,
    SchemaError,
    UnknownWorkflow,
    UnknownRole,
    StageCycle,
    PlanOverlap,
    GuardrailViolation,
    ScopeViolation,
    WorktreeError,
    ProfileHookFailed,
    ServiceStartFailed,
    AgentExecutionFailed,
    AgentOutputInvalid,
    NotReproduced,
    ReviewRejected,
    Cancelled,
}

impl WorkflowDiagnosticCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ParseError => "PARSE_ERROR",
            Self::SchemaError => "SCHEMA_ERROR",
            Self::UnknownWorkflow => "UNKNOWN_WORKFLOW",
            Self::UnknownRole => "UNKNOWN_ROLE",
            Self::StageCycle => "STAGE_CYCLE",
            Self::PlanOverlap => "PLAN_OVERLAP",
            Self::GuardrailViolation => "GUARDRAIL_VIOLATION",
            Self::ScopeViolation => "SCOPE_VIOLATION",
            Self::WorktreeError => "WORKTREE_ERROR",
            Self::ProfileHookFailed => "PROFILE_HOOK_FAILED",
            Self::ServiceStartFailed => "SERVICE_START_FAILED",
            Self::AgentExecutionFailed => "AGENT_EXECUTION_FAILED",
            Self::AgentOutputInvalid => "AGENT_OUTPUT_INVALID",
            Self::NotReproduced => "NOT_REPRODUCED",
            Self::ReviewRejected => "REVIEW_REJECTED",
            Self::Cancelled => "CANCELLED",
        }
    }
}

impl fmt::Display for WorkflowDiagnosticCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured workflow diagnostic suitable for console and JSON output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowDiagnostic {
    pub code: WorkflowDiagnosticCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl WorkflowDiagnostic {
    pub fn new(code: WorkflowDiagnosticCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            file: None,
            line: None,
            column: None,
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

    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }
}
