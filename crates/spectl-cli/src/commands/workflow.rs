use crate::cli::{TextOrJsonFormat, WorkflowArgs, WorkflowCommands};
use crate::reporter::writer::write_file_atomically;
use serde::Serialize;
use spectl_core::error::ExitCode;
use spectl_core::evidence::mask_secrets_and_controls;
use spectl_workflow::{StageKind, WorkflowDiagnostic, compile_workflows, scaffold_workflows_yaml};
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;

pub fn execute_workflow(config_path: &Path, args: WorkflowArgs) -> i32 {
    match args.command {
        WorkflowCommands::Init { force } => {
            execute_workflow_init(&args.workflows, config_path, force)
        }
        WorkflowCommands::List { format } => execute_workflow_list(&args.workflows, format),
    }
}

fn execute_workflow_init(workflows_path: &Path, config_path: &Path, force: bool) -> i32 {
    let base_dir = workflows_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    if let Err(e) = fs::create_dir_all(base_dir) {
        eprintln!(
            "[PARSE_ERROR] failed to create directory '{}': {e}",
            base_dir.display()
        );
        return ExitCode::Invalid.as_i32();
    }

    if let Ok(meta) = fs::symlink_metadata(workflows_path) {
        if meta.file_type().is_symlink() {
            eprintln!(
                "[PARSE_ERROR] workflow init refuses to write through symlink '{}'",
                workflows_path.display()
            );
            return ExitCode::Invalid.as_i32();
        }
        if meta.is_dir() {
            eprintln!(
                "[PARSE_ERROR] target workflows path '{}' is a directory",
                workflows_path.display()
            );
            return ExitCode::Invalid.as_i32();
        }
        if !force {
            eprintln!(
                "[PARSE_ERROR] workflow init refuses to overwrite existing file '{}' (pass --force to overwrite)",
                workflows_path.display()
            );
            return ExitCode::Invalid.as_i32();
        }
    }

    let yaml = scaffold_workflows_yaml(base_dir, Some(config_path));

    if force && workflows_path.exists() {
        if let Err(msg) = write_file_atomically(workflows_path, yaml.as_bytes()) {
            eprintln!("[PARSE_ERROR] {msg}");
            return ExitCode::Invalid.as_i32();
        }
    } else {
        let res = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(workflows_path)
            .and_then(|mut f| f.write_all(yaml.as_bytes()));
        if let Err(e) = res {
            eprintln!(
                "[PARSE_ERROR] failed to create '{}': {e}",
                workflows_path.display()
            );
            return ExitCode::Invalid.as_i32();
        }
    }

    println!(
        "Initialized workflows configuration at '{}'",
        workflows_path.display()
    );
    ExitCode::Success.as_i32()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkflowListItem<'a> {
    name: &'a str,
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
}

fn execute_workflow_list(workflows_path: &Path, format: TextOrJsonFormat) -> i32 {
    let compiled = match compile_workflows(workflows_path) {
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

    let items: Vec<WorkflowListItem<'_>> = compiled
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
                is_default,
                stages,
            }
        })
        .collect();

    match format {
        TextOrJsonFormat::Json => {
            println!("{}", serde_json::to_string_pretty(&items).unwrap());
        }
        TextOrJsonFormat::Console => {
            for item in &items {
                let badge = if item.is_default { " [default]" } else { "" };
                println!("{}{badge}", item.name);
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
