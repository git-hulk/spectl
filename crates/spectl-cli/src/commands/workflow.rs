use crate::cli::{
    TextOrJsonFormat, WorkflowArgs, WorkflowCommands, WorkflowRunCliArgs, WorkflowRuntimeArgs,
    WorkflowRuntimeCommands, WorkflowStatusCliArgs,
};
use crate::commands::{build_protected_paths, spawn_ctrlc_listener};
use crate::reporter::writer::write_file_atomically;
use anyhow::Context;
use serde::Serialize;
use spectl_core::compiler::load_and_compile_project;
use spectl_core::error::ExitCode;
use spectl_core::evidence::mask_secrets_and_controls;
use spectl_core::loader::resolve_contained_path;
use spectl_workflow::init::{scaffold_with_agent, scaffold_workflows};
use spectl_workflow::{
    StageKind, WorkflowDiagnostic, WorkflowRunOptions, WorkflowStatus, github, inspect_runtimes,
    load_workflow_status, load_workflows, prepare_data_dir, run_workflow,
};
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as IoWrite;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub async fn execute_workflow(config_path: &Path, args: WorkflowArgs) -> i32 {
    let uses_data = matches!(
        args.command,
        WorkflowCommands::Web { .. } | WorkflowCommands::Run(_) | WorkflowCommands::Status(_)
    );
    if uses_data && let Err(error) = prepare_data_dir() {
        eprintln!("[WORKTREE_ERROR] {error:#}");
        return ExitCode::RuntimeError.as_i32();
    }
    match args.command {
        WorkflowCommands::Web { port } => {
            match crate::web::serve(
                resolve_repo_root(&args.workflows),
                args.workflows,
                config_path.to_owned(),
                port,
            )
            .await
            {
                Ok(()) => ExitCode::Success.as_i32(),
                Err(error) => {
                    eprintln!("[WORKFLOW_WEB] {error:#}");
                    ExitCode::RuntimeError.as_i32()
                }
            }
        }
        WorkflowCommands::Init { force } => {
            execute_workflow_init(&args.workflows, config_path, force).await
        }
        WorkflowCommands::List { format } => {
            execute_workflow_list(&args.workflows, config_path, format)
        }
        WorkflowCommands::Run(run_args) => {
            execute_workflow_run(&args.workflows, config_path, run_args).await
        }
        WorkflowCommands::Status(status_args) => {
            execute_workflow_status(&args.workflows, status_args)
        }
        WorkflowCommands::Runtime(rt_args) => execute_workflow_runtime(rt_args).await,
    }
}

async fn execute_workflow_runtime(args: WorkflowRuntimeArgs) -> i32 {
    match args.command {
        WorkflowRuntimeCommands::List { format } => {
            let runtimes = inspect_runtimes().await;
            match format {
                TextOrJsonFormat::Json => {
                    println!("{}", serde_json::to_string_pretty(&runtimes).unwrap());
                }
                TextOrJsonFormat::Console => {
                    for item in &runtimes {
                        let auth = item.auth_mode.as_deref().unwrap_or("-");
                        let ver = item.version.as_deref().unwrap_or("-");
                        let bin = item.binary.as_deref().unwrap_or("-");
                        println!(
                            "{:<8} {:<16} auth={:<28} version={:<24} bin={}",
                            item.runtime.as_str(),
                            item.status.as_str(),
                            auth,
                            ver,
                            bin
                        );
                        println!("         {}", item.detail);
                    }
                }
            }
            ExitCode::Success.as_i32()
        }
    }
}

async fn execute_workflow_init(workflows_path: &Path, config_path: &Path, force: bool) -> i32 {
    let cancel = spawn_ctrlc_listener();
    if let Err(error) = initialize_workflows(workflows_path, config_path, force, &cancel).await {
        if cancel.load(Ordering::SeqCst) {
            return ExitCode::Interrupted.as_i32();
        }
        eprintln!("[PARSE_ERROR] {error:#}");
        return ExitCode::Invalid.as_i32();
    }

    println!(
        "Initialized workflows configuration at '{}' and role skills in '{}'",
        workflows_path.display(),
        resolve_repo_root(workflows_path)
            .join(".agents/skills")
            .display()
    );
    ExitCode::Success.as_i32()
}

pub(crate) async fn initialize_workflows(
    workflows_path: &Path,
    config_path: &Path,
    force: bool,
    cancel: &Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let base_dir = &resolve_repo_root(workflows_path);
    fs::create_dir_all(base_dir)
        .with_context(|| format!("failed to create directory '{}'", base_dir.display()))?;
    let exists = match fs::symlink_metadata(workflows_path) {
        Ok(meta) => {
            anyhow::ensure!(
                !meta.file_type().is_symlink(),
                "workflow init refuses to write through symlink '{}'",
                workflows_path.display()
            );
            anyhow::ensure!(
                !meta.is_dir(),
                "target workflows path '{}' is a directory",
                workflows_path.display()
            );
            anyhow::ensure!(
                force,
                "workflow init refuses to overwrite existing file '{}' (pass --force to overwrite)",
                workflows_path.display()
            );
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.into()),
    };
    eprintln!("Analyzing project verification commands with a read-only agent…");
    let scaffold = scaffold_with_agent(base_dir, config_path, cancel).await;
    anyhow::ensure!(
        !cancel.load(Ordering::SeqCst),
        "workflow initialization cancelled"
    );
    let scaffold = scaffold.unwrap_or_else(|| {
        eprintln!("No usable agent recommendation. Using the default verification commands.");
        scaffold_workflows(base_dir, Some(config_path))
    });
    write_missing_skills(base_dir, &scaffold.skills).context("failed to initialize role skills")?;
    if exists {
        write_file_atomically(workflows_path, scaffold.yaml.as_bytes()).map_err(anyhow::Error::msg)
    } else {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(workflows_path)
            .and_then(|mut f| f.write_all(scaffold.yaml.as_bytes()))
            .with_context(|| format!("failed to create '{}'", workflows_path.display()))
    }
}

fn write_missing_skills(base_dir: &Path, skills: &[(String, &str)]) -> anyhow::Result<()> {
    let root = fs::canonicalize(base_dir)?;
    for (relative, content) in skills {
        let path = resolve_contained_path(&root, relative, "role skill")
            .map_err(|d| anyhow::anyhow!(d.message))?;
        if path.is_file() {
            continue;
        }
        fs::create_dir_all(path.parent().unwrap())
            .and_then(|()| fs::File::create_new(&path))
            .and_then(|mut file| file.write_all(content.as_bytes()))
            .with_context(|| format!("cannot create '{}'", path.display()))?;
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkflowListItem<'a> {
    name: &'a str,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    is_default: bool,
    stages: Vec<StageListItem<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StageListItem<'a> {
    name: &'a str,
    kind: &'a str,
    mode: &'a str,
    requires: &'a [String],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    roles: Vec<RoleListItem<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    allow_known_failures: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    checks: Vec<&'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RoleListItem<'a> {
    name: &'a str,
    runtime: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
}

pub(crate) fn workflow_items(
    compiled: &spectl_workflow::CompiledWorkflows,
) -> Vec<WorkflowListItem<'_>> {
    compiled
        .workflows
        .values()
        .map(|wf| {
            let is_default = compiled
                .default_workflow
                .as_deref()
                .is_some_and(|dw| dw == wf.name);
            let stages = wf
                .stages
                .iter()
                .map(|st| StageListItem {
                    name: &st.name,
                    kind: st.kind.as_str(),
                    mode: st.mode.as_str(),
                    requires: &st.requires,
                    roles: st
                        .roles
                        .iter()
                        .map(|r| RoleListItem {
                            name: &r.name,
                            runtime: r.spec.runtime.as_str(),
                            model: r.spec.model.as_deref(),
                        })
                        .collect(),
                    profile: st.profile.as_deref(),
                    allow_known_failures: (st.kind == StageKind::Verify)
                        .then_some(st.allow_known_failures),
                    checks: st.checks.iter().map(|c| c.id.as_str()).collect(),
                })
                .collect();
            WorkflowListItem {
                name: &wf.name,
                kind: wf.kind.map(|kind| kind.as_str()),
                is_default,
                stages,
            }
        })
        .collect()
}

fn execute_workflow_list(
    workflows_path: &Path,
    config_path: &Path,
    format: TextOrJsonFormat,
) -> i32 {
    let compiled = match load_workflows(workflows_path, Some(config_path)) {
        Ok(c) => c,
        Err(diags) => {
            print_workflow_diagnostics_stderr(&diags);
            return ExitCode::Invalid.as_i32();
        }
    };

    if compiled.workflows.is_empty() {
        eprintln!(
            "[NO_MATCH] no workflows defined in '{}'",
            workflows_path.display()
        );
        return ExitCode::NoMatch.as_i32();
    }

    let items = workflow_items(&compiled);
    match format {
        TextOrJsonFormat::Json => {
            println!("{}", serde_json::to_string_pretty(&items).unwrap());
        }
        TextOrJsonFormat::Console => {
            for item in &items {
                let badge = if item.is_default { " [default]" } else { "" };
                let kind = item.kind.map(|s| format!(" type={s}")).unwrap_or_default();
                println!("{}{badge}{kind}", item.name);
                for st in &item.stages {
                    let req_display = if st.requires.is_empty() {
                        "-".to_string()
                    } else {
                        st.requires.join(",")
                    };
                    let detail = if st.kind == "verify" {
                        let mut parts = Vec::new();
                        if let Some(p) = st.profile {
                            parts.push(format!("profile={p}"));
                        }
                        if !st.checks.is_empty() {
                            parts.push(format!("checks=[{}]", st.checks.join(",")));
                        }
                        parts.join(" ")
                    } else {
                        let role_list: Vec<String> = st
                            .roles
                            .iter()
                            .map(|r| format!("{}({})", r.name, r.runtime))
                            .collect();
                        format!("roles=[{}]", role_list.join(","))
                    };
                    println!(
                        "  {:<14} kind={:<10} mode={:<10} requires={:<14} {}",
                        st.name, st.kind, st.mode, req_display, detail
                    );
                }
            }
        }
    }

    ExitCode::Success.as_i32()
}

async fn prepare_github_checkout(opts: &mut WorkflowRunOptions) -> anyhow::Result<()> {
    let dir = std::env::current_dir()?.canonicalize()?;
    opts.repo_root = github::prepare_checkout(&dir, &opts.goal, None, &opts.cancel_flag).await?;
    opts.workflows_path = opts.repo_root.join("workflows.yaml");
    if opts.config_path == Path::new("./spectl.config.yaml") {
        opts.config_path = opts.repo_root.join("spectl.config.yaml");
    }
    if !opts.workflows_path.try_exists()? {
        initialize_workflows(
            &opts.workflows_path,
            &opts.config_path,
            false,
            &opts.cancel_flag,
        )
        .await?;
    }
    Ok(())
}

async fn execute_workflow_run(
    workflows_path: &Path,
    config_path: &Path,
    args: WorkflowRunCliArgs,
) -> i32 {
    let mut opts = WorkflowRunOptions {
        workflows_path: workflows_path.to_owned(),
        config_path: config_path.to_owned(),
        repo_root: resolve_repo_root(workflows_path),
        workflow_type: args.workflow_type,
        goal: args.goal,
        commit: args.commit,
        allow_protected_plan: args.allow_protected_plan,
        cancel_flag: spawn_ctrlc_listener(),
    };
    if workflows_path == Path::new("./workflows.yaml")
        && github::is_reference(&opts.goal)
        && let Err(error) = prepare_github_checkout(&mut opts).await
    {
        eprintln!("[WORKTREE_ERROR] {error:#}");
        return if opts.cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
            ExitCode::Interrupted
        } else {
            ExitCode::RuntimeError
        }
        .as_i32();
    }

    if let Some(ref out_path) = args.output {
        // Reports still resolve from the launch directory. Protect both projects.
        let mut paths = vec![(workflows_path, config_path)];
        if opts.workflows_path != workflows_path {
            paths.push((&opts.workflows_path, &opts.config_path));
        }
        for (workflows_path, config_path) in paths {
            let repo_root = resolve_repo_root(workflows_path);
            if let Ok(db) = spectl_workflow::tasks::database_path(&repo_root)
                && let Some(parent) = db.parent()
                && let Ok(out) = crate::reporter::writer::resolve_candidate_output_path(out_path)
                && out.starts_with(parent.canonicalize().unwrap_or_else(|_| parent.to_owned()))
            {
                eprintln!("[REPORT_ERROR] refusing to overwrite workflow state");
                return ExitCode::RuntimeError.as_i32();
            }
            let proj = load_and_compile_project(config_path).ok();
            let protected = build_protected_paths(config_path, proj.as_ref());
            if let Err(msg) = protected.check_output_allowed(out_path) {
                eprintln!("[REPORT_ERROR] {msg}");
                return ExitCode::RuntimeError.as_i32();
            }
            if let (Ok(canon_wf), Ok(canon_out)) = (
                fs::canonicalize(workflows_path),
                crate::reporter::writer::resolve_candidate_output_path(out_path),
            ) && canon_wf == canon_out
            {
                eprintln!(
                    "[REPORT_ERROR] refusing to overwrite workflows configuration '{}'",
                    out_path.display()
                );
                return ExitCode::RuntimeError.as_i32();
            }
        }
    }

    let report = run_workflow(opts).await;

    if !report.diagnostics.is_empty() {
        print_workflow_diagnostics_stderr(&report.diagnostics);
    }

    let rendered = match args.format {
        TextOrJsonFormat::Json => {
            let mut s = serde_json::to_string_pretty(&report).unwrap();
            s.push('\n');
            s
        }
        TextOrJsonFormat::Console => render_workflow_status_console(&report),
    };

    if let Some(ref out_path) = args.output {
        if let Err(msg) = write_file_atomically(out_path, rendered.as_bytes()) {
            eprintln!("[REPORT_ERROR] {msg}");
            return ExitCode::RuntimeError.as_i32();
        }
    } else {
        print!("{rendered}");
        let _ = std::io::stdout().flush();
    }

    report.exit_code
}

fn execute_workflow_status(workflows_path: &Path, args: WorkflowStatusCliArgs) -> i32 {
    let repo_root = resolve_repo_root(workflows_path);
    let status_opt = match load_workflow_status(&repo_root, args.id.as_deref()) {
        Ok(s) => s,
        Err(diags) => {
            print_workflow_diagnostics_stderr(&diags);
            return ExitCode::Invalid.as_i32();
        }
    };

    let Some(status) = status_opt else {
        match args.id {
            Some(ref id) => eprintln!("[NO_MATCH] workflow run '{id}' not found"),
            None => eprintln!("[NO_MATCH] no workflow run record found for repository"),
        }
        return ExitCode::NoMatch.as_i32();
    };

    match args.format {
        TextOrJsonFormat::Json => {
            println!("{}", serde_json::to_string_pretty(&status).unwrap());
        }
        TextOrJsonFormat::Console => {
            print!("{}", render_workflow_status_console(&status));
        }
    }

    ExitCode::Success.as_i32()
}

fn resolve_repo_root(workflows_path: &Path) -> std::path::PathBuf {
    workflows_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf()))
}

fn render_workflow_status_console(status: &WorkflowStatus) -> String {
    let mut out = String::with_capacity(1024);
    let _ = writeln!(
        out,
        "runId:       {}  state: {}  workflow: {}  elapsed: {}ms",
        status.run_id,
        status.state.as_str(),
        status.workflow_type,
        status.elapsed_ms
    );
    let _ = writeln!(out, "goal:        {}", status.goal);
    let _ = writeln!(
        out,
        "baseGitSha:  {}  manifest: {}",
        status.base_git_sha, status.baseline_manifest_digest
    );
    if let Some(ref cur) = status.current_stage {
        let _ = writeln!(out, "activeStage: {cur}");
    }

    if !status.stages.is_empty() {
        let _ = writeln!(out, "stages:");
        for st in &status.stages {
            let roles_str: Vec<String> = st
                .roles
                .iter()
                .map(|r| {
                    if r.max_rounds > 1 && r.round > 0 {
                        format!(
                            "{}.{}={} (round {}/{})",
                            st.name,
                            r.name,
                            r.state.as_str(),
                            r.round,
                            r.max_rounds
                        )
                    } else {
                        format!("{}={}", r.name, r.state.as_str())
                    }
                })
                .collect();
            let _ = writeln!(
                out,
                "  {:<12} {:<10} [{}]",
                st.name,
                st.state.as_str(),
                roles_str.join(", ")
            );
        }
    }

    if !status.shards.is_empty() {
        let _ = writeln!(out, "shards:");
        for sh in &status.shards {
            let sha_note = sh
                .integrated_commit_sha
                .as_deref()
                .map(|s| format!(" commit={}", &s[..8.min(s.len())]))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "  wave {} {:<16} role={:<12} state={:<10} round {}/{}{}",
                sh.wave,
                sh.id,
                sh.role,
                sh.state.as_str(),
                sh.round,
                sh.max_rounds,
                sha_note
            );
            for round in &sh.rounds {
                if round.implement_summary.is_none() {
                    for finding in round
                        .blocking_findings
                        .iter()
                        .chain(&round.advisory_findings)
                    {
                        let _ = writeln!(out, "    {}", mask_secrets_and_controls(finding, &[]));
                    }
                }
            }
        }
    }

    if let Some(ref iv) = status.integrated_verify {
        let label = if iv.passed { "PASSED" } else { "FAILED" };
        let _ = writeln!(out, "integratedVerify: {label} ({})", iv.summary);
    }

    out
}

pub fn print_workflow_diagnostics_stderr(diags: &[WorkflowDiagnostic]) {
    for d in diags {
        let safe_msg = mask_secrets_and_controls(&d.message, &[]);
        match (&d.file, d.line, d.column) {
            (Some(f), Some(l), Some(c)) => eprintln!("[{}] {f}:{l}:{c}: {safe_msg}", d.code),
            (Some(f), _, _) => eprintln!("[{}] {f}: {safe_msg}", d.code),
            _ => eprintln!("[{}] {safe_msg}", d.code),
        }
    }
}
