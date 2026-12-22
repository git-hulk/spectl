use serde::{Deserialize, Serialize};
use spectl_core::model::{ConfigScriptConfig, ProfileHookConfig};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeKind {
    Claude,
    Codex,
    Custom,
}

impl RuntimeKind {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Custom => "custom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StageKind {
    Research,
    Design,
    Implement,
    Verify,
    Review,
}

impl StageKind {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "research" => Some(Self::Research),
            "design" => Some(Self::Design),
            "implement" => Some(Self::Implement),
            "verify" => Some(Self::Verify),
            "review" => Some(Self::Review),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Research => "research",
            Self::Design => "design",
            Self::Implement => "implement",
            Self::Verify => "verify",
            Self::Review => "review",
        }
    }

    pub(crate) fn default_mode(self) -> ExecutionMode {
        match self {
            Self::Design => ExecutionMode::Sequential,
            Self::Research | Self::Implement | Self::Verify | Self::Review => {
                ExecutionMode::Parallel
            }
        }
    }

    pub(crate) fn order_rank(self) -> u8 {
        match self {
            Self::Research => 0,
            Self::Design => 1,
            Self::Implement => 2,
            Self::Verify => 3,
            Self::Review => 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExecutionMode {
    Parallel,
    Sequential,
}

impl ExecutionMode {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw {
            "parallel" => Some(Self::Parallel),
            "sequential" => Some(Self::Sequential),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Parallel => "parallel",
            Self::Sequential => "sequential",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowDefaults {
    pub runtime: RuntimeKind,
    pub max_parallel: usize,
    pub max_rounds: usize,
    pub ports_per_shard: usize,
    pub shard_env: BTreeMap<String, String>,
    pub protected_paths: Vec<String>,
}

impl Default for WorkflowDefaults {
    fn default() -> Self {
        Self {
            runtime: RuntimeKind::Claude,
            max_parallel: 4,
            max_rounds: 3,
            ports_per_shard: 3,
            shard_env: BTreeMap::new(),
            protected_paths: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleSpec {
    pub runtime: RuntimeKind,
    pub model: Option<String>,
    pub command: Option<ConfigScriptConfig>,
    pub description: Option<String>,
    pub skills: Vec<String>,
    pub instructions: Option<String>,
    pub writable_paths: Vec<String>,
    pub timeout: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageRoleBinding {
    pub name: String,
    pub spec: RoleSpec,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledStage {
    pub name: String,
    pub kind: StageKind,
    pub mode: ExecutionMode,
    pub requires: Vec<String>,
    pub roles: Vec<StageRoleBinding>,
    pub profile: Option<String>,
    pub allow_known_failures: bool,
    pub checks: Vec<ProfileHookConfig>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowKind {
    Feature,
    Fixes,
    CodeReview,
}

impl WorkflowKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Feature => "feature",
            Self::Fixes => "fixes",
            Self::CodeReview => "code-review",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledWorkflow {
    pub name: String,
    pub kind: Option<WorkflowKind>,
    pub stages: Vec<CompiledStage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledWorkflows {
    pub default_workflow: Option<String>,
    pub defaults: WorkflowDefaults,
    pub roles: BTreeMap<String, RoleSpec>,
    pub workflows: BTreeMap<String, CompiledWorkflow>,
    pub digest: String,
}
