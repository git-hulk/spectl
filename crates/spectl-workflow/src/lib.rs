//! Deterministic multi-agent workflow compiler, sandbox guardrails, and runtime harness.

pub mod compiler;
mod data;
pub mod delivery;
pub mod error;
pub mod github;
mod glob;
pub mod guardrail;
pub mod init;
pub mod model;
pub mod orchestrator;
pub mod plan;
pub mod pull_request;
pub mod push;
pub mod runtime;
pub mod sandbox;
mod schema;
pub mod status;
pub mod tasks;
pub mod verify;

pub use compiler::{compile_workflows, load_workflows};
pub use data::{data_dir, prepare_data_dir};
pub use error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
pub use guardrail::{
    BaselineManifest, compute_worktree_state_hash, verify_readonly_unchanged, verify_write_scope,
};
pub use init::scaffold_workflows_yaml;
pub use model::{
    CompiledStage, CompiledWorkflow, CompiledWorkflows, ExecutionMode, RoleSpec, RuntimeKind,
    StageKind, StageRoleBinding, WorkflowDefaults, WorkflowKind,
};
pub use orchestrator::{WorkflowRunOptions, run_workflow};
pub use plan::{CompiledFlowPlan, FlowDesign, PlanValidationContext, ShardPlan, compile_flow_plan};
pub use runtime::{
    CoderOutput, RegressionTest, ResearchOutput, ReviewFinding, ReviewSeverity, ReviewVerdict,
    RuntimeAvailability, RuntimeInspection, inspect_runtimes,
};
pub use sandbox::{PortLease, WorktreeSandbox, expand_shard_env, lease_ports, workflow_cache_root};
pub use status::{
    ItemState, RoleProgress, RoundRecord, ShardProgress, StageProgress, VerifySummary,
    WorkflowRunState, WorkflowStatus, load_workflow_status, short_id,
};
pub use verify::{VerifyOutcome, VerifyRequest, VerifyTarget, run_verify_stage};
