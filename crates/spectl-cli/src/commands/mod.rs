pub mod diff;
pub mod init;
pub mod inspect;
pub mod next;
pub mod run;
pub mod workflow;

use crate::cli::{Cli, Commands};
use crate::reporter::ProtectedProjectPaths;
use spectl_core::compiler::LoadedProject;
use spectl_core::error::ExitCode;
use spectl_core::loader::resolve_contained_path;
use spectl_core::model::CompiledScenario;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub async fn dispatch(cli: Cli) -> i32 {
    match cli.command {
        Commands::Version => {
            println!(
                "spectl {} (protocol: spectl/v1alpha1)",
                env!("CARGO_PKG_VERSION")
            );
            ExitCode::Success.as_i32()
        }
        Commands::Init => init::execute_init(&cli.config),
        Commands::Validate { profile } => {
            inspect::execute_validate(&cli.config, profile.as_deref())
        }
        Commands::Lint { format } => inspect::execute_lint(&cli.config, format),
        Commands::List { tag, format } => {
            inspect::execute_list(&cli.config, tag.as_deref(), format)
        }
        Commands::Show { id, format } => inspect::execute_show(&cli.config, &id, format),
        Commands::Run(args) => run::execute_run(&cli.config, args).await,
        Commands::Diff(args) => diff::execute_diff(&cli.config, args).await,
        Commands::Next(args) => next::execute_next(args),
        Commands::Workflow(args) => workflow::execute_workflow(&cli.config, args).await,
    }
}

pub fn build_protected_paths(
    config_path: &Path,
    proj: Option<&LoadedProject>,
) -> ProtectedProjectPaths {
    let mut protected = ProtectedProjectPaths {
        config_file: fs::canonicalize(config_path).ok(),
        ..ProtectedProjectPaths::default()
    };
    if let Some(p) = proj {
        protected.spec_dir =
            resolve_contained_path(&p.root_dir, &p.config.spec_dir, "specDir").ok();
        if let Some(ref lf) = p.config.known_failures_file {
            protected.ledger_file =
                resolve_contained_path(&p.root_dir, lf, "knownFailuresFile").ok();
        }
        protected.agents_file = Some(p.root_dir.join("AGENTS.md"));
    }
    protected
}

pub fn filter_selected_scenarios<'a>(
    scenarios: &'a [CompiledScenario],
    id: Option<&str>,
    tag: Option<&str>,
    all: bool,
) -> Vec<&'a CompiledScenario> {
    scenarios
        .iter()
        .filter(|s| {
            if let Some(target_id) = id {
                s.metadata.id == target_id
            } else if let Some(target_tag) = tag {
                s.metadata.tags.iter().any(|t| t == target_tag)
            } else {
                all
            }
        })
        .collect()
}

pub fn spawn_ctrlc_listener() -> Arc<AtomicBool> {
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let signal_flag = Arc::clone(&cancel_flag);
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            signal_flag.store(true, Ordering::SeqCst);
        }
    });
    cancel_flag
}
