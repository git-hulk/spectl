//! Deterministic multi-agent workflow compiler, sandbox guardrails, and runtime harness.

pub mod compiler;
pub mod error;
pub mod init;
pub mod model;
mod schema;

pub use compiler::compile_workflows;
pub use error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
pub use init::scaffold_workflows_yaml;
pub use model::{
    CompiledStage, CompiledWorkflow, CompiledWorkflows, ExecutionMode, RoleSpec, RuntimeKind,
    StageKind, StageRoleBinding, WorkflowDefaults,
};
