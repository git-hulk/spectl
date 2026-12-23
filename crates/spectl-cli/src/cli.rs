use clap::{Args, Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ReportFormat {
    Console,
    Json,
    Junit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TextOrJsonFormat {
    Console,
    Json,
}

#[derive(Debug, Parser)]
#[command(name = "spectl", version, about = "External API Specification Engine")]
pub struct Cli {
    /// Path to project configuration file
    #[arg(long, global = true, default_value = "./spectl.config.yaml")]
    pub config: PathBuf,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Initialize minimal project configuration, example Spec, empty ledger, and AGENTS.md
    Init,
    /// Validate all Specs, configuration, and ledger without network side effects
    Validate {
        /// Optional profile name to validate logical service and auth bindings
        #[arg(long)]
        profile: Option<String>,
    },
    /// Run read-only quality, cross-profile hygiene, and style checks
    Lint {
        /// Output format
        #[arg(long, value_enum, default_value_t = TextOrJsonFormat::Console)]
        format: TextOrJsonFormat,
    },
    /// List compiled Scenarios ordered by complexity and ID
    List {
        /// Filter by exact tag
        #[arg(long)]
        tag: Option<String>,
        /// Output format
        #[arg(long, value_enum, default_value_t = TextOrJsonFormat::Console)]
        format: TextOrJsonFormat,
    },
    /// Show compiled summary and digest of a Scenario without reading credentials
    Show {
        /// Scenario ID
        id: String,
        /// Output format
        #[arg(long, value_enum, default_value_t = TextOrJsonFormat::Console)]
        format: TextOrJsonFormat,
    },
    /// Execute matching Scenarios against a profile
    Run(RunArgs),
    /// Execute two isolated profiles and diff declared projections
    Diff(DiffArgs),
    /// Extract ordered actionable FAIL/XFAIL backlog from an existing run report
    Next(NextArgs),
    /// Manage and execute deterministic multi-agent workflows
    Workflow(WorkflowArgs),
    /// Print binary version and supported protocol versions
    Version,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Target profile name (required)
    #[arg(long)]
    pub profile: String,

    /// Execute a single Scenario by ID
    #[arg(long, group = "selection")]
    pub id: Option<String>,

    /// Execute Scenarios matching an exact tag
    #[arg(long, group = "selection")]
    pub tag: Option<String>,

    /// Execute all Scenarios in the project
    #[arg(long, group = "selection")]
    pub all: bool,

    /// Treat XFAIL waivers as non-zero failures (release gate)
    #[arg(long)]
    pub require_all_pass: bool,

    /// Output format
    #[arg(long, value_enum, default_value_t = ReportFormat::Console)]
    pub format: ReportFormat,

    /// Optional file path for atomic report output
    #[arg(long)]
    pub output: Option<PathBuf>,

    /// Show unredacted actual values in local debugging output
    #[arg(long)]
    pub show_values: bool,

    /// Force redaction of actual values even if profile sets redactValues: false
    #[arg(long)]
    pub redact_values: bool,

    /// Maximum number of Scenarios to execute concurrently (default: 1)
    #[arg(short = 'j', long, default_value_t = 1)]
    pub jobs: usize,
}

#[derive(Debug, Args)]
pub struct DiffArgs {
    /// Reference (oracle) profile name
    #[arg(long)]
    pub reference: String,

    /// Candidate profile name
    #[arg(long)]
    pub candidate: String,

    /// Diff a single Scenario by ID
    #[arg(long, group = "selection")]
    pub id: Option<String>,

    /// Diff Scenarios matching an exact tag
    #[arg(long, group = "selection")]
    pub tag: Option<String>,

    /// Diff all Scenarios in the project
    #[arg(long, group = "selection")]
    pub all: bool,

    /// Output format
    #[arg(long, value_enum, default_value_t = ReportFormat::Console)]
    pub format: ReportFormat,

    /// Optional file path for atomic report output
    #[arg(long)]
    pub output: Option<PathBuf>,

    /// Show unredacted actual values in local debugging output
    #[arg(long)]
    pub show_values: bool,

    /// Force redaction of actual values even if profile sets redactValues: false
    #[arg(long)]
    pub redact_values: bool,

    /// Maximum number of Scenarios to diff concurrently (default: 1)
    #[arg(short = 'j', long, default_value_t = 1)]
    pub jobs: usize,
}

#[derive(Debug, Args)]
pub struct NextArgs {
    /// Path to an existing JSON Report file
    #[arg(long)]
    pub report: PathBuf,

    /// Maximum number of actionable backlog items to return
    #[arg(long, default_value_t = 1)]
    pub limit: usize,

    /// Output format
    #[arg(long, value_enum, default_value_t = TextOrJsonFormat::Console)]
    pub format: TextOrJsonFormat,
}

#[derive(Debug, Args)]
pub struct WorkflowArgs {
    /// Path to standalone workflow configuration file
    #[arg(long, global = true, default_value = "./workflows.yaml")]
    pub workflows: PathBuf,

    #[command(subcommand)]
    pub command: WorkflowCommands,
}

#[derive(Debug, Subcommand)]
pub enum WorkflowCommands {
    /// Open a local workflow workbench on 127.0.0.1
    Web {
        /// Local port, or 0 to let the OS choose a port
        #[arg(long, default_value_t = 0)]
        port: u16,
    },
    /// Ask a read-only agent for verification commands and scaffold workflows.yaml and role skills
    Init {
        /// Overwrite workflows.yaml while preserving existing role skills
        #[arg(long)]
        force: bool,
    },
    /// Validate offline and list available workflows with stage and role topology
    List {
        /// Output format
        #[arg(long, value_enum, default_value_t = TextOrJsonFormat::Console)]
        format: TextOrJsonFormat,
    },
    /// Execute a multi-agent workflow through verification, review, and landing
    Run(WorkflowRunCliArgs),
    /// Inspect live stage, role, and round status of the active or latest workflow run
    Status(WorkflowStatusCliArgs),
    /// Inspect available local agent runtimes and their authentication status
    Runtime(WorkflowRuntimeArgs),
}

#[derive(Debug, Args)]
pub struct WorkflowRuntimeArgs {
    #[command(subcommand)]
    pub command: WorkflowRuntimeCommands,
}

#[derive(Debug, Subcommand)]
pub enum WorkflowRuntimeCommands {
    /// Detect available agent runtimes, versions, and login status
    List {
        /// Output format
        #[arg(long, value_enum, default_value_t = TextOrJsonFormat::Console)]
        format: TextOrJsonFormat,
    },
}

#[derive(Debug, Args)]
pub struct WorkflowRunCliArgs {
    /// Workflow name (overrides GitHub suggestions and defaultWorkflow)
    #[arg(long = "type")]
    pub workflow_type: Option<String>,

    /// Engineering goal, defect description or full GitHub Issue or PR URL
    #[arg(long)]
    pub goal: String,

    /// Land one atomic commit per passed shard onto HEAD (requires clean working tree)
    #[arg(long)]
    pub commit: bool,

    /// Explicitly authorize FlowPlan shards with allowProtected: true
    #[arg(long)]
    pub allow_protected_plan: bool,

    /// Output format
    #[arg(long, value_enum, default_value_t = TextOrJsonFormat::Console)]
    pub format: TextOrJsonFormat,

    /// Optional file path for atomic report output
    #[arg(long)]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct WorkflowStatusCliArgs {
    /// Optional specific workflow run ID (defaults to active or most recent run)
    #[arg(long)]
    pub id: Option<String>,

    /// Output format
    #[arg(long, value_enum, default_value_t = TextOrJsonFormat::Console)]
    pub format: TextOrJsonFormat,
}
