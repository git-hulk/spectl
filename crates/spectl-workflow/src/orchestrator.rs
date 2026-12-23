use crate::compiler::load_workflows;
use crate::delivery;
use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use crate::github::{self, Source};
use crate::guardrail::{BaselineManifest, compute_worktree_state_hash, verify_readonly_unchanged};
use crate::model::{
    CompiledStage, CompiledWorkflow, ExecutionMode, StageKind, StageRoleBinding, WorkflowDefaults,
    WorkflowKind,
};
use crate::plan::{
    CompiledFlowPlan, FlowDesign, PlanValidationContext, ShardPlan, compile_flow_plan,
};
use crate::pull_request::{self, PullRequest};
use crate::runtime::{
    AgentCallError, AgentTurnRequest, REPRODUCE_STAGE, RegressionTest, ResearchOutput,
    ReviewVerdict, load_role_skills, run_design_turn, run_implement_turn,
};
use crate::sandbox::{WorktreeSandbox, expand_shard_env, lease_ports};
use crate::status::{
    ItemState, RoundRecord, StatusStore, VerifySummary, WorkflowRunState, WorkflowStatus,
    next_workflow_run_id,
};
use crate::tasks::{Reservation, RunOwner, TaskDb, diagnostic};
use crate::verify::{VerifyOutcome, VerifyRequest, VerifyTarget};
use anyhow::{Result as AnyResult, ensure};
use chrono::Utc;
use spectl_core::compiler::load_and_compile_project;
use spectl_core::error::ExitCode;
use spectl_core::evidence::mask_secrets_and_controls;
use spectl_core::model::StringOrEnv;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Semaphore;

pub struct WorkflowRunOptions {
    pub workflows_path: PathBuf,
    pub config_path: PathBuf,
    pub repo_root: PathBuf,
    pub workflow_type: Option<String>,
    pub goal: String,
    pub commit: bool,
    pub allow_protected_plan: bool,
    pub cancel_flag: Arc<AtomicBool>,
}

struct SharedRunEnv {
    goal: String,
    github: Option<Arc<github::Reference>>,
    follow_up: Option<serde_json::Value>,
    repo_root: PathBuf,
    defaults: WorkflowDefaults,
    manifest: BaselineManifest,
    forbidden_env_vars: BTreeSet<String>,
    secret_values: Vec<String>,
    known_spec_ids: Option<BTreeSet<String>>,
    allow_protected_plan: bool,
    status: Arc<StatusStore>,
    cancel_flag: Arc<AtomicBool>,
}

impl SharedRunEnv {
    fn context(&self, mut value: serde_json::Value) -> serde_json::Value {
        value["goal"] = self.goal.as_str().into();
        if let Some(item) = &self.github {
            value["github"] =
                serde_json::json!({"source":item.source, "body":item.details["body"]});
        }
        if let Some(feedback) = &self.follow_up {
            value["followUp"] = feedback.clone();
        }
        value
    }
}

#[derive(Clone, serde::Serialize)]
struct ResearchNote {
    #[serde(skip)]
    stage: String,
    role: String,
    output: ResearchOutput,
}

struct DesignStageInput<'a> {
    stage: &'a CompiledStage,
    workflow: &'a CompiledWorkflow,
    worktree_dir: &'a Path,
    research_notes: &'a [ResearchNote],
}

enum ReviewDiff<'a> {
    WorkingTree(&'a str),
    Branch,
    PullRequest(&'a PullRequest),
}

struct ReviewBatchInput<'a> {
    review_stage: &'a CompiledStage,
    shard: &'a ShardPlan,
    design: &'a FlowDesign,
    shard_dir: &'a Path,
    diff: ReviewDiff<'a>,
    round: usize,
    enforce_per_role_hash: bool,
}

struct SingleReviewerInput<'a> {
    stage_name: &'a str,
    role: &'a StageRoleBinding,
    shard: &'a ShardPlan,
    design: &'a FlowDesign,
    diff_text: &'a str,
    shard_dir: &'a Path,
    round: usize,
}

struct RoleProgressUpdate<'a> {
    stage_name: &'a str,
    role_name: &'a str,
    state: ItemState,
    round: usize,
    note: Option<String>,
}

struct ShardRoundStart<'a> {
    stage_name: &'a str,
    role_name: &'a str,
    shard_id: &'a str,
    round: usize,
    max_rounds: usize,
}

struct PreflightFailure<'a> {
    run_id: &'a str,
    wf_type: &'a str,
    goal: &'a str,
    started_at: &'a str,
}
enum ShardLoopResult {
    Passed,
    FastFail(Vec<WorkflowDiagnostic>),
    GuardrailViolation(Vec<WorkflowDiagnostic>),
    RuntimeError(Vec<WorkflowDiagnostic>),
    Cancelled,
}

impl ShardLoopResult {
    fn finish_if_failed(self, status: &StatusStore, stage: &str) -> Option<WorkflowStatus> {
        let (state, code, diags) = match self {
            Self::Passed => return None,
            Self::Cancelled => (
                WorkflowRunState::Cancelled,
                ExitCode::Interrupted,
                vec![WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::Cancelled,
                    "workflow interrupted by signal",
                )],
            ),
            Self::GuardrailViolation(diags) => (WorkflowRunState::Error, ExitCode::Invalid, diags),
            Self::RuntimeError(diags) => (WorkflowRunState::Error, ExitCode::RuntimeError, diags),
            Self::FastFail(diags) => (WorkflowRunState::FastFail, ExitCode::FailureGate, diags),
        };
        if state == WorkflowRunState::FastFail {
            mark_stage_state(status, stage, ItemState::FastFail);
        } else if state == WorkflowRunState::Error {
            mark_stage_state(status, stage, ItemState::Rejected);
        }
        Some(status.finish(state, code.as_i32(), diags))
    }
}

fn reserve(
    opts: &WorkflowRunOptions,
    request: Option<(&str, &str, &Launch)>,
    github: Option<Arc<github::Reference>>,
    follow_up: Option<delivery::FollowUp>,
) -> AnyResult<Reservation> {
    let id = next_workflow_run_id();
    let started = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut initial = preflight_failed_status(
        PreflightFailure {
            run_id: &id,
            wf_type: opts.workflow_type.as_deref().unwrap_or("default"),
            goal: &opts.goal,
            started_at: &started,
        },
        Vec::new(),
        0,
    );
    initial.state = WorkflowRunState::Running;
    let secrets = project_secrets(&opts.config_path);
    let branch = match request {
        Some((_, _, launch)) if follow_up.is_some() => launch.branch.clone(),
        _ => delivery::branch(&opts.repo_root).unwrap_or_default(),
    };
    RunOwner::reserve(
        &opts.repo_root,
        &initial,
        branch,
        request.map(|(k, h, _)| (k, h)),
        github,
        follow_up,
        secrets,
    )
}

pub fn project_secrets(config: &Path) -> Vec<String> {
    inspect_project_auth_and_specs(config.is_file().then_some(config)).1
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Launch {
    pub workflow: String,
    pub goal: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow_up: Option<delivery::Feedback>,
    pub branch: String,
    pub base_sha: String,
    pub workflow_digest: String,
}

fn review_only(workflow: &CompiledWorkflow) -> bool {
    workflow.stages.iter().any(|s| s.kind == StageKind::Review)
        && !workflow
            .stages
            .iter()
            .any(|s| s.kind == StageKind::Implement)
}

pub async fn start_web_run(
    db: &TaskDb,
    repo_root: PathBuf,
    workflows_path: PathBuf,
    config_path: PathBuf,
    cancel_flag: Arc<AtomicBool>,
    launch: Launch,
    key: &str,
) -> AnyResult<(String, Option<tokio::task::JoinHandle<WorkflowStatus>>)> {
    if let Some(source) = &launch.source {
        source.validate()?;
    }
    let inline = launch
        .follow_up
        .as_ref()
        .is_some_and(|f| !f.comments.is_empty());
    ensure!(
        (launch.source.is_some() || inline || !launch.goal.trim().is_empty())
            && launch.goal.len() <= 8192,
        "Provide a goal of up to 8192 bytes or add an inline comment."
    );
    let hash = spectl_core::compiler::sha256_prefixed(&serde_json::to_vec(&launch)?);
    let goal = launch.goal.trim();
    // Repeated submissions need neither a GitHub lookup nor a still-pending parent.
    // Reservation rechecks the key atomically.
    if let Some(id) = db.previous_run(key, &hash)? {
        return Ok((id, None));
    }
    let follow_up = launch
        .follow_up
        .as_ref()
        .map(|f| delivery::follow_up(&repo_root, db, &launch, f))
        .transpose()?;
    let linked = launch.source.is_some() || github::is_reference(goal);
    let github = if follow_up.is_none() && linked {
        let compiled = load_workflows(&workflows_path, Some(&config_path))
            .map_err(|_| anyhow::anyhow!("Cannot load workflows. Reopen the task dialog."))?;
        let workflow = compiled
            .workflows
            .get(&launch.workflow)
            .filter(|_| compiled.digest == launch.workflow_digest)
            .ok_or_else(|| anyhow::anyhow!("The workflow changed. Reopen the task dialog."))?;
        let item = github::resolve(
            &repo_root,
            launch.source.as_ref(),
            goal,
            review_only(workflow),
            &cancel_flag,
        )
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
        Some(Arc::new(item))
    } else {
        None
    };
    ensure!(
        follow_up.is_some()
            || (delivery::branch(&repo_root)? == launch.branch
                && delivery::head(&repo_root)? == launch.base_sha),
        "The target branch changed. Reopen the task dialog."
    );
    let opts = WorkflowRunOptions {
        repo_root,
        workflows_path,
        config_path,
        cancel_flag,
        workflow_type: Some(launch.workflow.clone()),
        goal: if inline && goal.is_empty() {
            "Address the inline comments".to_owned()
        } else {
            github.as_ref().map_or(goal, |g| &g.source.title).to_owned()
        },
        commit: false,
        allow_protected_plan: false,
    };
    match reserve(&opts, Some((key, &hash, &launch)), github, follow_up)? {
        Reservation::Existing(id) => Ok((id, None)),
        Reservation::New(owner) => {
            let id = owner.id.clone();
            let handle = tokio::spawn(run_owned(opts, owner, Some(launch)));
            Ok((id, Some(handle)))
        }
    }
}

async fn reserve_cli(opts: &mut WorkflowRunOptions) -> AnyResult<Reservation> {
    let Some((_, kind, _)) = github::parse_url(&opts.goal) else {
        return reserve(opts, None, None, None);
    };
    let Ok(compiled) = load_workflows(&opts.workflows_path, Some(&opts.config_path)) else {
        // Let execute report configuration diagnostics in the normal status format.
        return reserve(opts, None, None, None);
    };
    let flows = &compiled.workflows;
    let pr = kind == github::Kind::Pr;
    let mut review = false;
    if let Some(name) = &opts.workflow_type {
        // Explicit PR reviews already resolve and fetch the diff in the isolated worktree.
        if flows.get(name).is_none_or(|flow| pr && review_only(flow)) {
            return reserve(opts, None, None, None);
        }
    } else if pr {
        opts.workflow_type = flows
            .values()
            .filter(|w| review_only(w))
            .min_by_key(|w| w.kind != Some(WorkflowKind::CodeReview) && w.name != "code-review")
            .map(|w| w.name.clone());
        review = opts.workflow_type.is_some();
    }

    let item = github::resolve(&opts.repo_root, None, &opts.goal, review, &opts.cancel_flag)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    if opts.workflow_type.is_none()
        && let Some(labels) = item.details["labels"].as_array()
    {
        let has = |tag: &str| {
            labels
                .iter()
                .any(|l| l.as_str().is_some_and(|s| s.eq_ignore_ascii_case(tag)))
        };
        let suggested = if has("bug") {
            Some(WorkflowKind::Fixes)
        } else if has("enhancement") {
            Some(WorkflowKind::Feature)
        } else {
            None
        };
        if let Some(kind) = suggested {
            opts.workflow_type = flows
                .values()
                .find(|w| {
                    !review_only(w)
                        && (w.kind == Some(kind) || (w.kind.is_none() && w.name == kind.as_str()))
                })
                .map(|w| w.name.clone());
        }
    }
    opts.goal = item.source.title.clone();
    reserve(opts, None, Some(Arc::new(item)), None)
}

pub async fn run_workflow(mut opts: WorkflowRunOptions) -> WorkflowStatus {
    match reserve_cli(&mut opts).await {
        Ok(Reservation::New(owner)) => run_owned(opts, owner, None).await,
        Ok(Reservation::Existing(_)) => unreachable!(),
        Err(e) => preflight_failed_status(
            PreflightFailure {
                run_id: &next_workflow_run_id(),
                wf_type: opts.workflow_type.as_deref().unwrap_or("default"),
                goal: &opts.goal,
                started_at: &Utc::now().to_rfc3339(),
            },
            vec![diagnostic(e)],
            ExitCode::RuntimeError.as_i32(),
        ),
    }
}

async fn run_owned(
    opts: WorkflowRunOptions,
    owner: Arc<RunOwner>,
    launch: Option<Launch>,
) -> WorkflowStatus {
    let flag = opts.cancel_flag.clone();
    let mut interval = tokio::time::interval(std::time::Duration::from_millis(250));
    let execution = execute(opts, owner.clone(), launch);
    tokio::pin!(execution);
    let mut status = loop {
        tokio::select! {
            outcome=&mut execution=>break outcome,
            _=interval.tick()=>if owner.stopping().unwrap_or(true) {
                flag.store(true,Ordering::SeqCst);
            }
        }
    };
    if status.state != WorkflowRunState::Passed {
        if owner.stopping().unwrap_or(false) {
            status.state = WorkflowRunState::Cancelled;
            status.exit_code = ExitCode::Interrupted.as_i32();
        }
        if let Err(err) = owner.complete(&status, "unavailable", None) {
            status.state = WorkflowRunState::Error;
            status.exit_code = ExitCode::RuntimeError.as_i32();
            status.diagnostics.push(diagnostic(err));
        }
    }
    status
}

async fn execute(
    opts: WorkflowRunOptions,
    owner: Arc<RunOwner>,
    launch: Option<Launch>,
) -> WorkflowStatus {
    let run_id = owner.id.clone();
    let started_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let compiled_wfs = match load_workflows(&opts.workflows_path, Some(&opts.config_path)) {
        Ok(c) => c,
        Err(diags) => {
            return preflight_failed_status(
                PreflightFailure {
                    run_id: &run_id,
                    wf_type: opts.workflow_type.as_deref().unwrap_or("unknown"),
                    goal: &opts.goal,
                    started_at: &started_at,
                },
                diags,
                ExitCode::Invalid.as_i32(),
            );
        }
    };

    let selected_name = match opts
        .workflow_type
        .as_deref()
        .or(compiled_wfs.default_workflow.as_deref())
    {
        Some(name) => name.to_string(),
        None => {
            return preflight_failed_status(
                PreflightFailure {
                    run_id: &run_id,
                    wf_type: "unspecified",
                    goal: &opts.goal,
                    started_at: &started_at,
                },
                vec![WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::UnknownWorkflow,
                    "multiple workflows exist and no defaultWorkflow is set; pass --type <NAME>",
                )],
                ExitCode::Invalid.as_i32(),
            );
        }
    };

    let Some(mut workflow) = compiled_wfs.workflows.get(&selected_name).cloned() else {
        return preflight_failed_status(
            PreflightFailure {
                run_id: &run_id,
                wf_type: &selected_name,
                goal: &opts.goal,
                started_at: &started_at,
            },
            vec![WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::UnknownWorkflow,
                format!("workflow '{selected_name}' is not defined in workflows configuration"),
            )],
            ExitCode::Invalid.as_i32(),
        );
    };

    let inherited_checks = owner
        .follow_up
        .as_ref()
        .is_some_and(|f| f.regression.is_some());
    if inherited_checks {
        // The original run already reproduced this bug on the unfixed base.
        workflow
            .stages
            .retain(|stage| stage.name != REPRODUCE_STAGE);
        for stage in &mut workflow.stages {
            stage.requires.retain(|name| name != REPRODUCE_STAGE);
        }
    }
    let missing_skills: Vec<WorkflowDiagnostic> = workflow
        .stages
        .iter()
        .flat_map(|st| &st.roles)
        .filter_map(|role| load_role_skills(role, &opts.repo_root).err())
        .collect();
    if !missing_skills.is_empty() {
        return preflight_failed_status(
            PreflightFailure {
                run_id: &run_id,
                wf_type: &selected_name,
                goal: &opts.goal,
                started_at: &started_at,
            },
            missing_skills,
            ExitCode::Invalid.as_i32(),
        );
    }
    let uses_profile = workflow
        .stages
        .iter()
        .any(|st| st.kind == StageKind::Verify && st.profile.is_some());
    let cfg_opt = if uses_profile || opts.config_path.is_file() {
        if uses_profile && !opts.config_path.is_file() {
            return preflight_failed_status(
                PreflightFailure {
                    run_id: &run_id,
                    wf_type: &selected_name,
                    goal: &opts.goal,
                    started_at: &started_at,
                },
                vec![WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::SchemaError,
                    format!(
                        "verify stage declares a spectl profile, but '{}' does not exist",
                        opts.config_path.display()
                    ),
                )],
                ExitCode::Invalid.as_i32(),
            );
        }
        Some(opts.config_path.as_path())
    } else {
        None
    };

    let (forbidden_env_vars, secret_values, known_spec_ids) =
        inspect_project_auth_and_specs(cfg_opt);

    let candidate = owner
        .follow_up
        .as_ref()
        .map(|f| f.feedback.candidate_sha.as_str());
    let manifest = match BaselineManifest::capture_at(
        &opts.repo_root,
        &opts.workflows_path,
        cfg_opt,
        &compiled_wfs.defaults.protected_paths,
        candidate,
    ) {
        Ok(m) => m,
        Err(diags) => {
            return preflight_failed_status(
                PreflightFailure {
                    run_id: &run_id,
                    wf_type: &selected_name,
                    goal: &opts.goal,
                    started_at: &started_at,
                },
                diags,
                ExitCode::Invalid.as_i32(),
            );
        }
    };

    let initial_status = WorkflowStatus {
        api_version: "spectl/v1alpha1".to_string(),
        kind: "WorkflowStatus".to_string(),
        run_id: run_id.clone(),
        workflow_type: selected_name.clone(),
        goal: opts.goal.clone(),
        state: WorkflowRunState::Running,
        started_at: started_at.clone(),
        elapsed_ms: 0,
        base_git_sha: manifest.base_git_sha.clone(),
        baseline_manifest_digest: manifest.manifest_digest.clone(),
        current_stage: None,
        stages: Vec::new(),
        shards: Vec::new(),
        integrated_verify: None,
        diagnostics: Vec::new(),
        exit_code: 0,
    };

    let status = match StatusStore::initialize(
        owner.clone(),
        &workflow,
        compiled_wfs.defaults.max_rounds,
        initial_status,
    ) {
        Ok(s) => Arc::new(s),
        Err(d) => {
            return preflight_failed_status(
                PreflightFailure {
                    run_id: &run_id,
                    wf_type: &selected_name,
                    goal: &opts.goal,
                    started_at: &started_at,
                },
                vec![d],
                ExitCode::RuntimeError.as_i32(),
            );
        }
    };

    let sandbox = match candidate {
        Some(sha) => WorktreeSandbox::create_at(&opts.repo_root, &run_id, sha),
        None => WorktreeSandbox::create(&opts.repo_root, &run_id, opts.commit),
    };
    let mut sandbox = match sandbox {
        Ok(sb) => sb,
        Err(d) => {
            let code = if d.code == WorkflowDiagnosticCode::GuardrailViolation {
                ExitCode::Invalid.as_i32()
            } else {
                ExitCode::RuntimeError.as_i32()
            };
            return status.finish(WorkflowRunState::Error, code, vec![d]);
        }
    };

    if sandbox.base_git_sha() != manifest.base_git_sha
        || compiled_wfs.digest != manifest.workflows_sha256
        || launch.as_ref().is_some_and(|input| {
            candidate.unwrap_or(&input.base_sha) != manifest.base_git_sha
                || input.branch != owner.branch
                || input.workflow_digest != compiled_wfs.digest
        })
    {
        return status.finish(
            WorkflowRunState::Error,
            ExitCode::Invalid.as_i32(),
            vec![diagnostic(
                "The branch, commit or workflow configuration changed during launch.",
            )],
        );
    }

    if let Err(mut d) = manifest.verify_workflow_file(sandbox.integration_dir()) {
        d.message.push_str(&format!(
            " No agents ran. Ensure the workflow file is committed and matches the base commit ({:.9}) before retrying.",
            manifest.base_git_sha
        ));
        return status.finish(WorkflowRunState::Error, ExitCode::Invalid.as_i32(), vec![d]);
    }

    // Only user instructions and fixed defaults are trusted as agent goals.
    let goal = match owner.github.as_deref() {
        None => opts.goal,
        Some(item) if !item.instructions.is_empty() => item.instructions.clone(),
        Some(item) => match (item.source.kind, review_only(&workflow)) {
            (github::Kind::Issue, false) => "Address the linked GitHub issue.",
            (github::Kind::Issue, true) => "Review the branch against the linked GitHub issue.",
            (github::Kind::Pr, false) => {
                "Implement the change described by the linked pull request in this repository."
            }
            (github::Kind::Pr, true) => "Review the linked GitHub pull request.",
        }
        .to_owned(),
    };
    let env = Arc::new(SharedRunEnv {
        goal,
        github: owner.github.clone(),
        follow_up: owner.follow_up.as_ref().map(|f| {
            serde_json::json!({
                "originalGoal": f.original_goal, "baseSha": f.base_sha,
                "candidateSha": f.feedback.candidate_sha, "comments": f.feedback.comments,
                "history": f.history,
            })
        }),
        repo_root: opts.repo_root.clone(),
        defaults: compiled_wfs.defaults,
        manifest,
        forbidden_env_vars,
        secret_values,
        known_spec_ids,
        allow_protected_plan: opts.allow_protected_plan,
        status: Arc::clone(&status),
        cancel_flag: Arc::clone(&opts.cancel_flag),
    });

    let mut research_notes = Vec::new();
    let mut flow_plan: Option<CompiledFlowPlan> = None;

    for stage in &workflow.stages {
        if env.cancel_flag.load(Ordering::SeqCst) {
            sandbox.cleanup();
            return status.finish(
                WorkflowRunState::Cancelled,
                ExitCode::Interrupted.as_i32(),
                vec![WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::Cancelled,
                    "workflow interrupted by signal",
                )],
            );
        }

        match stage.kind {
            StageKind::Research => {
                match execute_research_stage(
                    stage,
                    sandbox.integration_dir(),
                    &research_notes,
                    &env,
                )
                .await
                {
                    Ok(notes) => research_notes.extend(notes),
                    Err((state, code, diags)) => {
                        sandbox.cleanup();
                        return status.finish(state, code, diags);
                    }
                }
            }
            StageKind::Design => {
                match execute_design_stage(
                    DesignStageInput {
                        stage,
                        workflow: &workflow,
                        worktree_dir: sandbox.integration_dir(),
                        research_notes: &research_notes,
                    },
                    &env,
                )
                .await
                {
                    Ok(plan) => {
                        status.register_plan(&plan, env.defaults.max_rounds);
                        flow_plan = Some(plan);
                    }
                    Err((state, code, diags)) => {
                        sandbox.cleanup();
                        return status.finish(state, code, diags);
                    }
                }
            }
            StageKind::Implement | StageKind::Verify | StageKind::Review => {}
        }
    }

    let implement_stage = workflow
        .stages
        .iter()
        .find(|s| s.kind == StageKind::Implement)
        .cloned();
    let verify_stage = workflow
        .stages
        .iter()
        .find(|s| s.kind == StageKind::Verify)
        .cloned();
    let review_stages: Vec<CompiledStage> = workflow
        .stages
        .iter()
        .filter(|s| s.kind == StageKind::Review)
        .cloned()
        .collect();

    // Bug Fixer has one implementer. Its full integration check shares the shard's retry budget.
    let verify_in_round = flow_plan.is_none()
        && implement_stage.is_some()
        && verify_stage.is_some()
        && review_stages.is_empty()
        && (inherited_checks
            || research_notes
                .iter()
                .any(|note| note.output.regression_script.is_some()));
    if let Some(ref impl_st) = implement_stage {
        let plan = match flow_plan {
            Some(p) => p,
            None => {
                let synth = synthesize_default_plan(&env.goal, impl_st);
                status.register_plan(&synth, env.defaults.max_rounds);
                synth
            }
        };

        let (reviews_after_verify, reviews_with_verify): (Vec<_>, Vec<_>) =
            review_stages.iter().cloned().partition(|rs| {
                verify_stage
                    .as_ref()
                    .is_none_or(|vs| stage_depends_on(&workflow, &rs.name, &vs.name))
            });

        mark_stage_state(&status, &impl_st.name, ItemState::Running);

        for (wave_idx, wave) in plan.waves.iter().enumerate() {
            let mut shard_dirs: Vec<(ShardPlan, PathBuf)> = Vec::with_capacity(wave.len());
            for shard in wave {
                match sandbox.create_shard_worktree(&shard.id) {
                    Ok(dir) => shard_dirs.push((shard.clone(), dir)),
                    Err(d) => {
                        sandbox.cleanup();
                        return status.finish(
                            WorkflowRunState::Error,
                            ExitCode::RuntimeError.as_i32(),
                            vec![d],
                        );
                    }
                }
            }

            let wave_base_sha = match sandbox.current_integration_sha() {
                Ok(sha) => sha,
                Err(d) => {
                    sandbox.cleanup();
                    return status.finish(
                        WorkflowRunState::Error,
                        ExitCode::RuntimeError.as_i32(),
                        vec![d],
                    );
                }
            };

            let wave_outcomes = execute_wave_shards(
                WaveExecInput {
                    fix_sandbox: verify_in_round.then_some(&sandbox),
                    wave_number: wave_idx + 1,
                    wave_base_sha: &wave_base_sha,
                    shards: &shard_dirs,
                    plan_design: &plan.design,
                    research_notes: &research_notes,
                    impl_stage: impl_st,
                    verify_stage: verify_stage.as_ref(),
                    reviews_with_verify: &reviews_with_verify,
                    reviews_after_verify: &reviews_after_verify,
                },
                &env,
            )
            .await;

            for outcome in wave_outcomes {
                if let Some(failure) = outcome.finish_if_failed(&status, &impl_st.name) {
                    return failure;
                }
            }

            if verify_in_round {
                continue;
            }
            for (shard, shard_dir) in &shard_dirs {
                let subject = shard.commit_subject.as_deref().unwrap_or(&shard.title);
                match sandbox.commit_shard_changes(shard_dir, &shard.id, subject) {
                    Ok(Some(commit_sha)) => match sandbox.integrate_shard(&commit_sha, &shard.id) {
                        Ok(integrated_sha) => {
                            status.mutate(|st| {
                                if let Some(sp) = st.shards.iter_mut().find(|s| s.id == shard.id) {
                                    sp.integrated_commit_sha = Some(integrated_sha);
                                }
                            });
                        }
                        Err(d) => {
                            sandbox.cleanup();
                            return status.finish(
                                WorkflowRunState::Error,
                                ExitCode::RuntimeError.as_i32(),
                                vec![d],
                            );
                        }
                    },
                    Ok(None) => {}
                    Err(d) => {
                        sandbox.cleanup();
                        return status.finish(
                            WorkflowRunState::Error,
                            ExitCode::RuntimeError.as_i32(),
                            vec![d],
                        );
                    }
                }
            }
        }

        mark_stage_state(&status, &impl_st.name, ItemState::Passed);
        for rs in &review_stages {
            mark_stage_state(&status, &rs.name, ItemState::Passed);
        }
    }

    if let Some(ref vs) = verify_stage
        && !verify_in_round
    {
        mark_stage_state(&status, &vs.name, ItemState::Running);
        match verify_integrated(&sandbox, vs, &env, 1).await {
            VerifyOutcome::Passed { .. } => mark_stage_state(&status, &vs.name, ItemState::Passed),
            VerifyOutcome::Failed { failures } => {
                mark_stage_state(&status, &vs.name, ItemState::FastFail);
                sandbox.cleanup();
                return status.finish(
                    WorkflowRunState::FastFail,
                    ExitCode::FailureGate.as_i32(),
                    vec![WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::ProfileHookFailed,
                        format!(
                            "post-integration verification failed: {}",
                            failures.join("; ")
                        ),
                    )],
                );
            }
            VerifyOutcome::GuardrailOrScopeViolation(diags) => {
                mark_stage_state(&status, &vs.name, ItemState::Rejected);
                sandbox.cleanup();
                return status.finish(WorkflowRunState::Error, ExitCode::Invalid.as_i32(), diags);
            }
            VerifyOutcome::RuntimeError(diags) => {
                mark_stage_state(&status, &vs.name, ItemState::Rejected);
                sandbox.cleanup();
                return status.finish(
                    WorkflowRunState::Error,
                    ExitCode::RuntimeError.as_i32(),
                    diags,
                );
            }
            VerifyOutcome::Cancelled => {
                sandbox.cleanup();
                return status.finish(
                    WorkflowRunState::Cancelled,
                    ExitCode::Interrupted.as_i32(),
                    vec![WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::Cancelled,
                        "workflow interrupted during integrated verification",
                    )],
                );
            }
        }
    }

    let branch_review = implement_stage.is_none() && !review_stages.is_empty();
    if branch_review {
        let (stage, outcome) =
            execute_branch_review(&review_stages, sandbox.integration_dir(), &env).await;
        // Review-only runs have nothing to deliver. Clean up before reporting completion.
        sandbox.cleanup();
        if let Some(failure) = outcome.finish_if_failed(&status, &stage.name) {
            return failure;
        }
        mark_stage_state(&status, &stage.name, ItemState::Passed);
    }

    if let Some(d) = status.failure() {
        return status.finish(
            WorkflowRunState::Error,
            ExitCode::RuntimeError.as_i32(),
            vec![d],
        );
    }
    match owner.finalize() {
        Ok(true) if !env.cancel_flag.load(Ordering::SeqCst) => (),
        Ok(_) => {
            return status.finish(
                WorkflowRunState::Cancelled,
                ExitCode::Interrupted.as_i32(),
                Vec::new(),
            );
        }
        Err(e) => {
            return status.finish(
                WorkflowRunState::Error,
                ExitCode::RuntimeError.as_i32(),
                vec![diagnostic(e)],
            );
        }
    }

    let passed = status.finish(
        WorkflowRunState::Passed,
        ExitCode::Success.as_i32(),
        Vec::new(),
    );
    let delivered = (|| -> AnyResult<()> {
        if branch_review {
            return owner.complete(&passed, "no_changes", None);
        }
        let _lock = owner.db.delivery_lock()?;
        let (delivery, candidate) = if owner.web {
            delivery::publish(&opts.repo_root, &sandbox, &run_id)?
        } else {
            let unchanged = sandbox
                .current_integration_sha()
                .map_err(|e| anyhow::anyhow!(e.message))?
                == sandbox.base_git_sha();
            sandbox
                .land_into_main(opts.commit)
                .map_err(|e| anyhow::anyhow!(e.message))?;
            (
                if unchanged {
                    "no_changes"
                } else if opts.commit {
                    "landed"
                } else {
                    "applied"
                },
                None,
            )
        };
        owner.complete(&passed, delivery, candidate.as_deref())
    })();
    sandbox.cleanup();
    match delivered {
        Ok(()) => passed,
        Err(e) => status.finish(
            WorkflowRunState::Error,
            ExitCode::RuntimeError.as_i32(),
            vec![diagnostic(e)],
        ),
    }
}

fn agent_response<T: serde::Serialize>(value: &T) -> Option<serde_json::Value> {
    serde_json::to_value(value).ok()
}

async fn execute_research_stage(
    stage: &CompiledStage,
    worktree_dir: &Path,
    research_notes: &[ResearchNote],
    env: &Arc<SharedRunEnv>,
) -> Result<Vec<ResearchNote>, (WorkflowRunState, i32, Vec<WorkflowDiagnostic>)> {
    mark_stage_state(&env.status, &stage.name, ItemState::Running);
    let before_hash = compute_worktree_state_hash(worktree_dir).map_err(|d| {
        (
            WorkflowRunState::Error,
            ExitCode::RuntimeError.as_i32(),
            vec![d],
        )
    })?;

    let mut ctx_json = env.context(serde_json::json!({}));
    let upstream: Vec<_> = research_notes
        .iter()
        .filter(|note| stage.requires.contains(&note.stage))
        .collect();
    if !upstream.is_empty() {
        ctx_json["research"] = serde_json::json!(upstream);
    }
    let prompt = if stage.name == REPRODUCE_STAGE {
        "Reproduce the bug locally without changing the worktree. Emit JSON { \"reproduced\": boolean, \"summary\": string, \"regressionScript\"?: string, \"citations\"?: string[], \"constraints\"?: string[] }. If you observed the reported failure, return true and include the exact steps as a repeatable, read-only Bash regressionScript run from the repository root with -eo pipefail. Assert the expected behavior. Exit 0 only when correct, 1 only for the reported bug, and 2 or higher for setup errors or inconclusive results. Use no credentials. The same script runs before and after the fix. If you cannot reproduce the bug reliably, return false, omit regressionScript and explain why. Start summary with \"I observed:\" and a Markdown list of 1-3 short bullets covering the trigger and actual outcome. Put supporting evidence in a separate paragraph."
    } else {
        "Research the repository in read-only mode for the given goal and emit JSON { \"summary\": string, \"citations\"?: string[], \"constraints\"?: string[] }. Start summary with \"I found:\" and a Markdown list of 1-3 short bullets about the goal. Keep references in citations and limitations in constraints."
    };
    let mut collected = Vec::with_capacity(stage.roles.len());
    let mut record = |role: String, output: ResearchOutput| {
        update_role_progress(
            &env.status,
            RoleProgressUpdate {
                stage_name: &stage.name,
                role_name: &role,
                state: if output.passed() {
                    ItemState::Passed
                } else {
                    ItemState::FastFail
                },
                round: 1,
                note: Some(output.summary.clone()),
            },
        );
        collected.push(ResearchNote {
            stage: stage.name.clone(),
            role,
            output,
        });
    };

    if stage.mode == ExecutionMode::Sequential || stage.roles.len() == 1 {
        for role in &stage.roles {
            update_role_progress(
                &env.status,
                RoleProgressUpdate {
                    stage_name: &stage.name,
                    role_name: &role.name,
                    state: ItemState::Running,
                    round: 1,
                    note: None,
                },
            );
            let req = AgentTurnRequest {
                stage_name: &stage.name,
                stage_kind: StageKind::Research,
                role,
                worktree_dir,
                repo_root: &env.repo_root,
                shard_id: None,
                round: 1,
                prompt,
                context: &ctx_json,
                forbidden_env_vars: &env.forbidden_env_vars,
                secret_values: &env.secret_values,
                cancel_flag: &env.cancel_flag,
            };

            let out = match env.status.research(&req, &env.defaults).await {
                Ok(o) => o,
                Err(AgentCallError::Cancelled) => {
                    return Err((
                        WorkflowRunState::Cancelled,
                        ExitCode::Interrupted.as_i32(),
                        vec![WorkflowDiagnostic::new(
                            WorkflowDiagnosticCode::Cancelled,
                            "workflow interrupted during research",
                        )],
                    ));
                }
                Err(AgentCallError::Diagnostic(diags)) => {
                    update_role_progress(
                        &env.status,
                        RoleProgressUpdate {
                            stage_name: &stage.name,
                            role_name: &role.name,
                            state: ItemState::Rejected,
                            round: 1,
                            note: None,
                        },
                    );
                    mark_stage_state(&env.status, &stage.name, ItemState::Rejected);
                    return Err((
                        WorkflowRunState::Error,
                        ExitCode::RuntimeError.as_i32(),
                        diags,
                    ));
                }
            };

            if let Err(d) = verify_readonly_unchanged(&before_hash, worktree_dir, &role.name) {
                update_role_progress(
                    &env.status,
                    RoleProgressUpdate {
                        stage_name: &stage.name,
                        role_name: &role.name,
                        state: ItemState::Rejected,
                        round: 1,
                        note: None,
                    },
                );
                mark_stage_state(&env.status, &stage.name, ItemState::Rejected);
                return Err((WorkflowRunState::Error, ExitCode::Invalid.as_i32(), vec![d]));
            }
            let passed = out.passed();
            record(role.name.clone(), out);
            if !passed {
                break;
            }
        }
    } else {
        let sem = Arc::new(Semaphore::new(env.defaults.max_parallel.max(1)));
        let mut handles = Vec::with_capacity(stage.roles.len());
        for role in stage.roles.clone() {
            update_role_progress(
                &env.status,
                RoleProgressUpdate {
                    stage_name: &stage.name,
                    role_name: &role.name,
                    state: ItemState::Running,
                    round: 1,
                    note: None,
                },
            );
            let sem_cl = Arc::clone(&sem);
            let env_cl = Arc::clone(env);
            let wt = worktree_dir.to_path_buf();
            let stage_name = stage.name.clone();
            let ctx_json = ctx_json.clone();
            handles.push(tokio::spawn(async move {
                let _permit = sem_cl.acquire_owned().await.ok();
                let req = AgentTurnRequest {
                    stage_name: &stage_name,
                    stage_kind: StageKind::Research,
                    role: &role,
                    worktree_dir: &wt,
                    repo_root: &env_cl.repo_root,
                    shard_id: None,
                    round: 1,
                    prompt,
                    context: &ctx_json,
                    forbidden_env_vars: &env_cl.forbidden_env_vars,
                    secret_values: &env_cl.secret_values,
                    cancel_flag: &env_cl.cancel_flag,
                };
                let res = env_cl.status.research(&req, &env_cl.defaults).await;
                (role.name, res)
            }));
        }

        for h in handles {
            let (role_name, res) = h.await.map_err(|e| {
                (
                    WorkflowRunState::Error,
                    ExitCode::RuntimeError.as_i32(),
                    vec![WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::AgentExecutionFailed,
                        format!("research task panicked: {e}"),
                    )],
                )
            })?;
            match res {
                Ok(out) => record(role_name, out),
                Err(AgentCallError::Cancelled) => {
                    return Err((
                        WorkflowRunState::Cancelled,
                        ExitCode::Interrupted.as_i32(),
                        vec![WorkflowDiagnostic::new(
                            WorkflowDiagnosticCode::Cancelled,
                            "workflow interrupted during research",
                        )],
                    ));
                }
                Err(AgentCallError::Diagnostic(diags)) => {
                    update_role_progress(
                        &env.status,
                        RoleProgressUpdate {
                            stage_name: &stage.name,
                            role_name: &role_name,
                            state: ItemState::Rejected,
                            round: 1,
                            note: None,
                        },
                    );
                    mark_stage_state(&env.status, &stage.name, ItemState::Rejected);
                    return Err((
                        WorkflowRunState::Error,
                        ExitCode::RuntimeError.as_i32(),
                        diags,
                    ));
                }
            }
        }

        if let Err(d) = verify_readonly_unchanged(&before_hash, worktree_dir, &stage.name) {
            mark_stage_state(&env.status, &stage.name, ItemState::Rejected);
            return Err((WorkflowRunState::Error, ExitCode::Invalid.as_i32(), vec![d]));
        }
    }

    if let Some(note) = collected.iter().find(|note| !note.output.passed()) {
        mark_stage_state(&env.status, &stage.name, ItemState::FastFail);
        return Err((
            WorkflowRunState::FastFail,
            ExitCode::FailureGate.as_i32(),
            vec![WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::NotReproduced,
                format!(
                    "Bug not reproduced by '{}': {}",
                    note.role, note.output.summary
                ),
            )],
        ));
    }
    mark_stage_state(&env.status, &stage.name, ItemState::Passed);
    Ok(collected)
}

async fn execute_design_stage(
    input: DesignStageInput<'_>,
    env: &Arc<SharedRunEnv>,
) -> Result<CompiledFlowPlan, (WorkflowRunState, i32, Vec<WorkflowDiagnostic>)> {
    mark_stage_state(&env.status, &input.stage.name, ItemState::Running);
    let before_hash = compute_worktree_state_hash(input.worktree_dir).map_err(|d| {
        (
            WorkflowRunState::Error,
            ExitCode::RuntimeError.as_i32(),
            vec![d],
        )
    })?;

    let mut latest_plan: Option<CompiledFlowPlan> = None;
    let mut implement_roles = Vec::new();
    let mut writable_paths = BTreeMap::new();
    for role in input
        .workflow
        .stages
        .iter()
        .filter(|s| s.kind == StageKind::Implement)
        .flat_map(|s| &s.roles)
    {
        implement_roles.push(&role.name);
        writable_paths.insert(&role.name, &role.spec.writable_paths);
    }
    let review_roles: Vec<&str> = input
        .workflow
        .stages
        .iter()
        .filter(|s| s.kind == StageKind::Review)
        .flat_map(|s| s.roles.iter().map(|r| r.name.as_str()))
        .collect();

    for role in &input.stage.roles {
        update_role_progress(
            &env.status,
            RoleProgressUpdate {
                stage_name: &input.stage.name,
                role_name: &role.name,
                state: ItemState::Running,
                round: 1,
                note: None,
            },
        );
        let ctx_json = env.context(serde_json::json!({
            "implementRoles": implement_roles,
            "writablePathsByRole": writable_paths,
            "protectedPaths": env.manifest.protected_globs,
            "reviewRoles": review_roles,
            "knownSpecIds": env.known_spec_ids,
            "research": input.research_notes,
        }));
        let prompt = r#"Synthesize research in read-only mode. Emit a JSON object with apiVersion "spectl/v1alpha1", kind "FlowPlan", the original goal, design and a nonempty shards array.
Include design.summary (string), design.contracts (string array) and optional design.assumptions (string array). Start design.summary with "I propose:" and a Markdown list of 1-3 short bullets describing the main decisions. Keep implementation details in the shards.
Give each shard a unique id, title, role from implementRoles, nonempty ownedPaths within writablePathsByRole[role], designNotes (one string) and acceptanceCriteria (nonempty string array).
Use requires for prerequisite shard IDs. Keep ownedPaths disjoint per parallel wave and exclude protectedPaths. The ** glob matches all repository paths. Use only knownSpecIds for specIds. Omit reviewRoles unless selecting a subset of the supplied reviewers."#;
        let req = AgentTurnRequest {
            stage_name: &input.stage.name,
            stage_kind: StageKind::Design,
            role,
            worktree_dir: input.worktree_dir,
            repo_root: &env.repo_root,
            shard_id: None,
            round: 1,
            prompt,
            context: &ctx_json,
            forbidden_env_vars: &env.forbidden_env_vars,
            secret_values: &env.secret_values,
            cancel_flag: &env.cancel_flag,
        };

        let raw_val = match env
            .status
            .turn(&req, run_design_turn, |plan| {
                let design = plan.as_object()?.get("design")?.to_serde_json();
                let design = serde_json::from_value::<FlowDesign>(design).ok()?;
                agent_response(&design)
            })
            .await
        {
            Ok(v) => v,
            Err(AgentCallError::Cancelled) => {
                return Err((
                    WorkflowRunState::Cancelled,
                    ExitCode::Interrupted.as_i32(),
                    vec![WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::Cancelled,
                        "workflow interrupted during design",
                    )],
                ));
            }
            Err(AgentCallError::Diagnostic(diags)) => {
                update_role_progress(
                    &env.status,
                    RoleProgressUpdate {
                        stage_name: &input.stage.name,
                        role_name: &role.name,
                        state: ItemState::Rejected,
                        round: 1,
                        note: None,
                    },
                );
                mark_stage_state(&env.status, &input.stage.name, ItemState::Rejected);
                return Err((
                    WorkflowRunState::Error,
                    ExitCode::RuntimeError.as_i32(),
                    diags,
                ));
            }
        };

        if let Err(d) = verify_readonly_unchanged(&before_hash, input.worktree_dir, &role.name) {
            update_role_progress(
                &env.status,
                RoleProgressUpdate {
                    stage_name: &input.stage.name,
                    role_name: &role.name,
                    state: ItemState::Rejected,
                    round: 1,
                    note: None,
                },
            );
            mark_stage_state(&env.status, &input.stage.name, ItemState::Rejected);
            return Err((WorkflowRunState::Error, ExitCode::Invalid.as_i32(), vec![d]));
        }

        let plan_ctx = PlanValidationContext {
            workflow: input.workflow,
            known_spec_ids: env.known_spec_ids.as_ref(),
            allow_protected_plan: env.allow_protected_plan,
            display_source: &role.name,
        };
        let compiled_plan = compile_flow_plan(&raw_val, &plan_ctx).map_err(|diags| {
            update_role_progress(
                &env.status,
                RoleProgressUpdate {
                    stage_name: &input.stage.name,
                    role_name: &role.name,
                    state: ItemState::Rejected,
                    round: 1,
                    note: None,
                },
            );
            mark_stage_state(&env.status, &input.stage.name, ItemState::Rejected);
            (WorkflowRunState::Error, ExitCode::Invalid.as_i32(), diags)
        })?;

        update_role_progress(
            &env.status,
            RoleProgressUpdate {
                stage_name: &input.stage.name,
                role_name: &role.name,
                state: ItemState::Passed,
                round: 1,
                note: Some(compiled_plan.design.summary.clone()),
            },
        );
        latest_plan = Some(compiled_plan);
    }

    mark_stage_state(&env.status, &input.stage.name, ItemState::Passed);
    Ok(latest_plan.expect("design stage has at least one role"))
}

async fn verify_integrated(
    sandbox: &WorktreeSandbox,
    stage: &CompiledStage,
    env: &SharedRunEnv,
    round: usize,
) -> VerifyOutcome {
    let lease = match lease_ports(env.defaults.ports_per_shard) {
        Ok(lease) => lease,
        Err(d) => return VerifyOutcome::RuntimeError(vec![d]),
    };
    let shard_env = expand_shard_env(
        &env.defaults.shard_env,
        &lease.release(),
        "integrated",
        sandbox.integration_dir(),
    );
    let req = VerifyRequest {
        worktree_root: sandbox.integration_dir(),
        base_git_sha: sandbox.base_git_sha(),
        stage,
        manifest: &env.manifest,
        shard_env: &shard_env,
        max_parallel: env.defaults.max_parallel,
        target: VerifyTarget::IntegratedAll {
            allow_protected: env.allow_protected_plan,
        },
        cancel_flag: &env.cancel_flag,
    };
    let result = env.status.verify(&req, round).await;
    let (passed, summary) = match &result {
        VerifyOutcome::Passed { summary } => (true, summary.clone()),
        VerifyOutcome::Failed { failures } => (false, failures.join("; ")),
        _ => return result,
    };
    env.status.mutate(|st| {
        st.integrated_verify = Some(VerifySummary { passed, summary });
    });
    result
}

async fn verify_fix(
    sandbox: &WorktreeSandbox,
    req: &VerifyRequest<'_>,
    shard: &ShardPlan,
    env: &SharedRunEnv,
    round: usize,
    max_rounds: usize,
) -> VerifyOutcome {
    let local = env.status.verify(req, round).await;
    if !matches!(local, VerifyOutcome::Passed { .. }) {
        return local;
    }

    let subject = shard.commit_subject.as_deref().unwrap_or(&shard.title);
    let sha = match sandbox.integrate_fix(req.worktree_root, &shard.id, subject) {
        Ok(sha) => sha,
        Err(d) => return VerifyOutcome::RuntimeError(vec![d]),
    };
    match verify_integrated(sandbox, req.stage, env, round).await {
        VerifyOutcome::Passed { .. } => {
            env.status
                .mutate(|st| st.shards[0].integrated_commit_sha = Some(sha));
            local
        }
        VerifyOutcome::Failed { mut failures } => {
            if round < max_rounds
                && let Err(d) = sandbox.discard_fix()
            {
                return VerifyOutcome::RuntimeError(vec![d]);
            }
            for reason in &mut failures {
                reason.insert_str(0, "Integration verification failed. ");
            }
            VerifyOutcome::Failed { failures }
        }
        other => other,
    }
}

struct WaveExecInput<'a> {
    fix_sandbox: Option<&'a WorktreeSandbox>,
    wave_number: usize,
    wave_base_sha: &'a str,
    shards: &'a [(ShardPlan, PathBuf)],
    plan_design: &'a FlowDesign,
    research_notes: &'a [ResearchNote],
    impl_stage: &'a CompiledStage,
    verify_stage: Option<&'a CompiledStage>,
    reviews_with_verify: &'a [CompiledStage],
    reviews_after_verify: &'a [CompiledStage],
}

#[derive(Clone)]
struct ShardTaskCtx {
    wave_number: usize,
    wave_base_sha: String,
    shard: ShardPlan,
    shard_dir: PathBuf,
    plan_design: FlowDesign,
    research_notes: Vec<ResearchNote>,
    impl_stage: CompiledStage,
    verify_stage: Option<CompiledStage>,
    reviews_with_verify: Vec<CompiledStage>,
    reviews_after_verify: Vec<CompiledStage>,
}

async fn execute_wave_shards(
    input: WaveExecInput<'_>,
    env: &Arc<SharedRunEnv>,
) -> Vec<ShardLoopResult> {
    if input.impl_stage.mode == ExecutionMode::Sequential || input.shards.len() == 1 {
        let mut results = Vec::with_capacity(input.shards.len());
        for (shard, shard_dir) in input.shards {
            let ctx = ShardTaskCtx {
                wave_number: input.wave_number,
                wave_base_sha: input.wave_base_sha.to_string(),
                shard: shard.clone(),
                shard_dir: shard_dir.clone(),
                plan_design: input.plan_design.clone(),
                research_notes: input.research_notes.to_vec(),
                impl_stage: input.impl_stage.clone(),
                verify_stage: input.verify_stage.cloned(),
                reviews_with_verify: input.reviews_with_verify.to_vec(),
                reviews_after_verify: input.reviews_after_verify.to_vec(),
            };
            let res = run_single_shard(ctx, env, input.fix_sandbox).await;
            let should_stop = !matches!(res, ShardLoopResult::Passed);
            results.push(res);
            if should_stop {
                break;
            }
        }
        return results;
    }

    let sem = Arc::new(Semaphore::new(env.defaults.max_parallel.max(1)));
    let mut handles = Vec::with_capacity(input.shards.len());
    for (shard, shard_dir) in input.shards {
        let sem_cl = Arc::clone(&sem);
        let env_cl = Arc::clone(env);
        let ctx = ShardTaskCtx {
            wave_number: input.wave_number,
            wave_base_sha: input.wave_base_sha.to_string(),
            shard: shard.clone(),
            shard_dir: shard_dir.clone(),
            plan_design: input.plan_design.clone(),
            research_notes: input.research_notes.to_vec(),
            impl_stage: input.impl_stage.clone(),
            verify_stage: input.verify_stage.cloned(),
            reviews_with_verify: input.reviews_with_verify.to_vec(),
            reviews_after_verify: input.reviews_after_verify.to_vec(),
        };
        handles.push(tokio::spawn(async move {
            let _permit = sem_cl.acquire_owned().await.ok();
            run_single_shard(ctx, &env_cl, None).await
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    for h in handles {
        match h.await {
            Ok(r) => results.push(r),
            Err(e) => results.push(ShardLoopResult::RuntimeError(vec![
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::AgentExecutionFailed,
                    format!("shard execution task panicked: {e}"),
                ),
            ])),
        }
    }
    results
}

async fn run_single_shard(
    ctx: ShardTaskCtx,
    env: &Arc<SharedRunEnv>,
    fix_sandbox: Option<&WorktreeSandbox>,
) -> ShardLoopResult {
    let result = run_single_shard_loop(&ctx, env, fix_sandbox).await;
    if matches!(
        result,
        ShardLoopResult::GuardrailViolation(_) | ShardLoopResult::RuntimeError(_)
    ) {
        mark_shard_aborted(
            &env.status,
            &ctx.impl_stage.name,
            &ctx.shard.role,
            &ctx.shard.id,
        );
    }
    result
}

fn added_regression_test(
    ctx: &ShardTaskCtx,
    changed: &[String],
    test: &RegressionTest,
) -> Result<bool, WorkflowDiagnostic> {
    let path = ctx.shard_dir.join(&test.file);
    if !changed.contains(&test.file) || !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Ok(false);
    }

    let go_subtest = test.name.split_once('/').filter(|(parent, child)| {
        test.file.ends_with("_test.go") && parent.starts_with("Test") && !child.is_empty()
    });
    let diff = Command::new("git")
        .args([
            "--literal-pathspecs",
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            if go_subtest.is_some() {
                "--function-context"
            } else {
                "--unified=0"
            },
            &ctx.wave_base_sha,
            "--",
            &test.file,
        ])
        .current_dir(&ctx.shard_dir)
        .output()
        .map_err(diagnostic)?;
    if !diff.status.success() {
        return Err(diagnostic(String::from_utf8_lossy(&diff.stderr)));
    }

    let patch = String::from_utf8_lossy(&diff.stdout);
    if patch.lines().any(|line| {
        line.starts_with('+') && !line.starts_with("+++") && line[1..].contains(&test.name)
    }) {
        return Ok(true);
    }

    if let Some((parent, child)) = go_subtest {
        // Go builds the full name at runtime. A new label can be in t.Run or a table row.
        let signature = format!("func {parent}(");
        let label = child.rsplit('/').next().unwrap();
        let mut in_parent = false;
        for line in patch.lines() {
            if line.starts_with("@@ ") {
                in_parent = false;
            } else if line.starts_with("+func ") || line.starts_with(" func ") {
                in_parent = line[1..].starts_with(&signature);
            }
            if !in_parent || !line.starts_with('+') {
                continue;
            }
            let mut labels = line.split(['"', '`']).skip(1).step_by(2);
            if labels.any(|s| s.replace(' ', "_") == label) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

async fn run_single_shard_loop(
    ctx: &ShardTaskCtx,
    env: &Arc<SharedRunEnv>,
    fix_sandbox: Option<&WorktreeSandbox>,
) -> ShardLoopResult {
    let Some(impl_role) = ctx
        .impl_stage
        .roles
        .iter()
        .find(|r| r.name == ctx.shard.role)
        .cloned()
    else {
        return ShardLoopResult::GuardrailViolation(vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::UnknownRole,
            format!("implement role '{}' not found", ctx.shard.role),
        )]);
    };

    let max_rounds = ctx.shard.max_rounds.unwrap_or(env.defaults.max_rounds);
    let mut rework_feedback: Vec<String> = Vec::new();
    let needs_regression = ctx
        .research_notes
        .iter()
        .any(|note| note.output.regression_script.is_some());
    let mut impl_prompt = "Implement the assigned shard inside the current isolated worktree. Use goal, the user's original request, to interpret the shard. Other shards may cover the rest of it. Edit only paths matching both shard.ownedPaths and role.writablePaths. The ** glob matches all repository paths. Never edit files matching protectedPaths. Address any reworkFeedback. Emit JSON { \"summary\": string, \"assumptions\": string[], \"selfVerified\": boolean }. Start summary with \"I changed:\" and a Markdown list of 1-3 short bullets describing the changes and checks run. Put supporting evidence in a separate paragraph. Set selfVerified to true only after verifying the required behavior.".to_owned();
    if env.follow_up.is_some() {
        impl_prompt.push_str(" Continue the existing implementation in this worktree. Read it with git diff from baseSha to candidateSha. followUp.history lists what was asked for and done in each earlier version, oldest first. Address the user's goal and followUp.comments within this shard. LEFT refers to baseSha and RIGHT to candidateSha. Preserve previous work and regression tests.");
    }
    if needs_regression {
        impl_prompt.push_str(
            r#" Turn research[].output.regressionScript into a permanent regression test in the project's normal suite. In this isolated worktree, git add ONLY the test changes before editing production code, even for inline tests. For Go, include any go.mod and go.sum changes required by the tests and report subtests by their full name from go test -v (TestName/subtest). Keep that test-only snapshot staged on retries and leave the fix unstaged. On each retry, address the previous verification failures in context.reworkFeedback in the same worktree. Do not commit. Run each new test before and after the fix. Include "regressionTests": [{"file":"repository-relative test path","name":"exact new case name","command":"focused Bash command to run this case","failure":"literal output identifying the expected test failure","success":"literal output identifying the test pass"}]. The same command must print the case name and the corresponding distinct marker, exit nonzero for the reported failure and zero for success. Use normal test runner output, no credentials or worktree edits."#,
        );
    }

    for round in 1..=max_rounds {
        if env.cancel_flag.load(Ordering::SeqCst) {
            return ShardLoopResult::Cancelled;
        }

        update_shard_round_start(
            &env.status,
            ShardRoundStart {
                stage_name: &ctx.impl_stage.name,
                role_name: &impl_role.name,
                shard_id: &ctx.shard.id,
                round,
                max_rounds,
            },
        );

        let impl_context = env.context(serde_json::json!({
            "wave": ctx.wave_number,
            "round": round,
            "maxRounds": max_rounds,
            "design": ctx.plan_design,
            "shard": ctx.shard,
            "role": { "name": impl_role.name, "writablePaths": impl_role.spec.writable_paths },
            "protectedPaths": if ctx.shard.allow_protected {
                env.manifest.workflows_rel_path.as_slice()
            } else {
                &env.manifest.protected_globs
            },
            "research": ctx.research_notes,
            "reworkFeedback": rework_feedback,
        }));
        let impl_req = AgentTurnRequest {
            stage_name: &ctx.impl_stage.name,
            stage_kind: StageKind::Implement,
            role: &impl_role,
            worktree_dir: &ctx.shard_dir,
            repo_root: &env.repo_root,
            shard_id: Some(&ctx.shard.id),
            round,
            prompt: &impl_prompt,
            context: &impl_context,
            forbidden_env_vars: &env.forbidden_env_vars,
            secret_values: &env.secret_values,
            cancel_flag: &env.cancel_flag,
        };

        let coder_out = match env
            .status
            .turn(&impl_req, run_implement_turn, agent_response)
            .await
        {
            Ok(o) => o,
            Err(AgentCallError::Cancelled) => return ShardLoopResult::Cancelled,
            Err(AgentCallError::Diagnostic(diags)) => return ShardLoopResult::RuntimeError(diags),
        };

        if let Err(diags) = env
            .manifest
            .verify_worktree(&ctx.shard_dir, ctx.shard.allow_protected)
        {
            return ShardLoopResult::GuardrailViolation(diags);
        }
        let changed = match crate::guardrail::verify_write_scope(
            &ctx.shard_dir,
            &ctx.wave_base_sha,
            &ctx.shard.owned_paths,
            &impl_role.spec.writable_paths,
        ) {
            Ok(files) => files,
            Err(diags) => return ShardLoopResult::GuardrailViolation(diags),
        };

        let mut verify_summary: Option<String> = None;
        let mut blocking_findings: Vec<String> = Vec::new();
        let mut advisory_findings: Vec<String> = Vec::new();

        if needs_regression {
            if coder_out.regression_tests.is_empty() {
                blocking_findings.push("Stage a permanent test based on regressionScript and report it in regressionTests.".into());
            }
            for test in &coder_out.regression_tests {
                match added_regression_test(ctx, &changed, test) {
                    Ok(true) => {}
                    Ok(false) => blocking_findings.push(format!(
                        "regressionTests lists '{}' in '{}', but the staged test patch does not add that case. Stage only the test changes and report the exact name and path.",
                        test.name, test.file
                    )),
                    Err(d) => return ShardLoopResult::RuntimeError(vec![d]),
                }
            }
        }

        match &ctx.verify_stage {
            _ if !blocking_findings.is_empty() => {}
            Some(vs) if !ctx.reviews_with_verify.is_empty() => {
                let pre_gate_hash = match compute_worktree_state_hash(&ctx.shard_dir) {
                    Ok(h) => h,
                    Err(d) => return ShardLoopResult::RuntimeError(vec![d]),
                };
                let lease = match lease_ports(env.defaults.ports_per_shard) {
                    Ok(l) => l,
                    Err(d) => return ShardLoopResult::RuntimeError(vec![d]),
                };
                let ports = lease.release();
                let shard_env = expand_shard_env(
                    &env.defaults.shard_env,
                    &ports,
                    &ctx.shard.id,
                    &ctx.shard_dir,
                );
                let v_req = VerifyRequest {
                    worktree_root: &ctx.shard_dir,
                    base_git_sha: &ctx.wave_base_sha,
                    stage: vs,
                    manifest: &env.manifest,
                    shard_env: &shard_env,
                    max_parallel: env.defaults.max_parallel,
                    target: VerifyTarget::Shard {
                        shard_id: &ctx.shard.id,
                        owned_paths: &ctx.shard.owned_paths,
                        writable_paths: &impl_role.spec.writable_paths,
                        spec_ids: &ctx.shard.spec_ids,
                        spec_tags: &ctx.shard.spec_tags,
                        allow_protected: ctx.shard.allow_protected,
                    },
                    cancel_flag: &env.cancel_flag,
                };
                let (v_out, r_out) = tokio::join!(
                    env.status.verify(&v_req, round),
                    execute_shard_reviews(&ctx.reviews_with_verify, ctx, round, false, env)
                );

                match v_out {
                    VerifyOutcome::Passed { summary } => verify_summary = Some(summary),
                    VerifyOutcome::Failed { failures } => {
                        verify_summary = Some(format!("FAILED ({} issue(s))", failures.len()));
                        blocking_findings.extend(failures);
                    }
                    VerifyOutcome::GuardrailOrScopeViolation(diags) => {
                        return ShardLoopResult::GuardrailViolation(diags);
                    }
                    VerifyOutcome::RuntimeError(diags) => {
                        return ShardLoopResult::RuntimeError(diags);
                    }
                    VerifyOutcome::Cancelled => return ShardLoopResult::Cancelled,
                }
                match r_out {
                    Ok((blocking, advisory)) => {
                        blocking_findings.extend(blocking);
                        advisory_findings.extend(advisory);
                    }
                    Err(other) => return other,
                }
                let names: Vec<&str> = ctx
                    .reviews_with_verify
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect();
                if let Err(d) =
                    verify_readonly_unchanged(&pre_gate_hash, &ctx.shard_dir, &names.join(", "))
                {
                    return ShardLoopResult::GuardrailViolation(vec![d]);
                }
            }
            _ => {
                if let Some(ref vs) = ctx.verify_stage {
                    let lease = match lease_ports(env.defaults.ports_per_shard) {
                        Ok(l) => l,
                        Err(d) => return ShardLoopResult::RuntimeError(vec![d]),
                    };
                    let ports = lease.release();
                    let shard_env = expand_shard_env(
                        &env.defaults.shard_env,
                        &ports,
                        &ctx.shard.id,
                        &ctx.shard_dir,
                    );
                    let v_req = VerifyRequest {
                        worktree_root: &ctx.shard_dir,
                        base_git_sha: &ctx.wave_base_sha,
                        stage: vs,
                        manifest: &env.manifest,
                        shard_env: &shard_env,
                        max_parallel: env.defaults.max_parallel,
                        target: VerifyTarget::Shard {
                            shard_id: &ctx.shard.id,
                            owned_paths: &ctx.shard.owned_paths,
                            writable_paths: &impl_role.spec.writable_paths,
                            spec_ids: &ctx.shard.spec_ids,
                            spec_tags: &ctx.shard.spec_tags,
                            allow_protected: ctx.shard.allow_protected,
                        },
                        cancel_flag: &env.cancel_flag,
                    };

                    let outcome = if let Some(sandbox) = fix_sandbox {
                        env.status.mutate(|st| {
                            st.current_stage = Some(vs.name.clone());
                            st.integrated_verify = None;
                            if let Some(stage) = st.stages.iter_mut().find(|s| s.name == vs.name) {
                                stage.state = ItemState::Running;
                                for role in &mut stage.roles {
                                    role.round = round;
                                    role.state = ItemState::Running;
                                }
                            }
                        });
                        let result =
                            verify_fix(sandbox, &v_req, &ctx.shard, env, round, max_rounds).await;
                        let state = match result {
                            VerifyOutcome::Passed { .. } => ItemState::Passed,
                            VerifyOutcome::Failed { .. } if round == max_rounds => {
                                ItemState::FastFail
                            }
                            _ => ItemState::Rejected,
                        };
                        mark_stage_state(&env.status, &vs.name, state);
                        result
                    } else {
                        env.status.verify(&v_req, round).await
                    };
                    match outcome {
                        VerifyOutcome::Passed { summary } => verify_summary = Some(summary),
                        VerifyOutcome::Failed { failures } => {
                            verify_summary = Some(format!("FAILED ({} issue(s))", failures.len()));
                            blocking_findings.extend(failures);
                        }
                        VerifyOutcome::GuardrailOrScopeViolation(diags) => {
                            return ShardLoopResult::GuardrailViolation(diags);
                        }
                        VerifyOutcome::RuntimeError(diags) => {
                            return ShardLoopResult::RuntimeError(diags);
                        }
                        VerifyOutcome::Cancelled => return ShardLoopResult::Cancelled,
                    }
                }
            }
        }

        if blocking_findings.is_empty() {
            match execute_shard_reviews(&ctx.reviews_after_verify, ctx, round, true, env).await {
                Ok((blocking, advisory)) => {
                    blocking_findings.extend(blocking);
                    advisory_findings.extend(advisory);
                }
                Err(other) => return other,
            }
        }

        if blocking_findings.is_empty() {
            record_shard_round(
                &env.status,
                &ctx.shard.id,
                RoundRecord {
                    round,
                    state: ItemState::Passed,
                    implement_summary: Some(coder_out.summary),
                    verify_summary,
                    blocking_findings: Vec::new(),
                    advisory_findings,
                },
                ItemState::Passed,
            );
            update_role_progress(
                &env.status,
                RoleProgressUpdate {
                    stage_name: &ctx.impl_stage.name,
                    role_name: &impl_role.name,
                    state: ItemState::Passed,
                    round,
                    note: None,
                },
            );
            return ShardLoopResult::Passed;
        }

        let is_last_round = round == max_rounds;
        let round_state = if is_last_round {
            ItemState::FastFail
        } else {
            ItemState::Rejected
        };

        record_shard_round(
            &env.status,
            &ctx.shard.id,
            RoundRecord {
                round,
                state: round_state,
                implement_summary: Some(coder_out.summary),
                verify_summary,
                blocking_findings: blocking_findings.clone(),
                advisory_findings,
            },
            round_state,
        );

        if is_last_round {
            update_role_progress(
                &env.status,
                RoleProgressUpdate {
                    stage_name: &ctx.impl_stage.name,
                    role_name: &impl_role.name,
                    state: ItemState::FastFail,
                    round,
                    note: None,
                },
            );
            let code = if fix_sandbox.is_some() {
                WorkflowDiagnosticCode::ProfileHookFailed
            } else {
                WorkflowDiagnosticCode::ReviewRejected
            };
            return ShardLoopResult::FastFail(vec![WorkflowDiagnostic::new(
                code,
                format!(
                    "shard '{}' exhausted maxRounds ({max_rounds}): {}",
                    ctx.shard.id,
                    blocking_findings.join("; ")
                ),
            )]);
        }

        rework_feedback = blocking_findings
            .iter()
            .map(|reason| mask_secrets_and_controls(reason, &env.secret_values))
            .collect();
    }

    ShardLoopResult::FastFail(vec![WorkflowDiagnostic::new(
        WorkflowDiagnosticCode::ReviewRejected,
        format!("shard '{}' failed to converge", ctx.shard.id),
    )])
}

/// Runs review stages in dependency order and stops at the first stage that blocks the shard.
async fn execute_shard_reviews(
    stages: &[CompiledStage],
    ctx: &ShardTaskCtx,
    round: usize,
    enforce_per_role_hash: bool,
    env: &Arc<SharedRunEnv>,
) -> Result<(Vec<String>, Vec<String>), ShardLoopResult> {
    let mut advisory_findings = Vec::new();
    for review_stage in stages {
        let input = ReviewBatchInput {
            review_stage,
            shard: &ctx.shard,
            design: &ctx.plan_design,
            shard_dir: &ctx.shard_dir,
            diff: ReviewDiff::WorkingTree(&ctx.wave_base_sha),
            round,
            enforce_per_role_hash,
        };
        let (blocking, advisory) = execute_fresh_reviews(input, env).await?;
        advisory_findings.extend(advisory);
        if !blocking.is_empty() {
            return Ok((blocking, advisory_findings));
        }
    }
    Ok((Vec::new(), advisory_findings))
}

/// Returns the last stage that ran together with the outcome of the whole review.
async fn execute_branch_review<'a>(
    stages: &'a [CompiledStage],
    worktree: &Path,
    env: &Arc<SharedRunEnv>,
) -> (&'a CompiledStage, ShardLoopResult) {
    let mut stage = &stages[0];
    mark_stage_state(&env.status, &stage.name, ItemState::Running);

    // The whole branch is one review round, with no implementation or rework.
    let mut plan = synthesize_default_plan(&env.goal, stage);
    let pr = match pull_request::checkout(
        worktree,
        &env.goal,
        env.github.as_ref().map(|g| &g.source),
        &env.cancel_flag,
    )
    .await
    {
        Ok(pr) => pr,
        Err(d) if d.code == WorkflowDiagnosticCode::Cancelled => {
            return (stage, ShardLoopResult::Cancelled);
        }
        Err(d) => return (stage, ShardLoopResult::RuntimeError(vec![d])),
    };
    if let Some(pr) = &pr {
        if let Err(d) = env.manifest.verify_workflow_file(worktree) {
            return (stage, ShardLoopResult::GuardrailViolation(vec![d]));
        }
        plan.waves[0][0].title = format!("PR {:.9}...{:.9}", pr.base_ref_oid, pr.head_ref_oid);
        env.status.record_pull_request(pr);
    }
    let shard = &plan.waves[0][0];
    env.status.register_plan(&plan, 1);
    update_shard_round_start(
        &env.status,
        ShardRoundStart {
            stage_name: &stage.name,
            role_name: &shard.role,
            shard_id: &shard.id,
            round: 1,
            max_rounds: 1,
        },
    );

    let mut blocking_findings = Vec::new();
    let mut advisory_findings = Vec::new();
    for (index, next) in stages.iter().enumerate() {
        if index > 0 {
            mark_stage_state(&env.status, &stage.name, ItemState::Passed);
            mark_stage_state(&env.status, &next.name, ItemState::Running);
        }
        stage = next;
        let input = ReviewBatchInput {
            review_stage: stage,
            shard,
            design: &plan.design,
            shard_dir: worktree,
            diff: pr
                .as_ref()
                .map_or(ReviewDiff::Branch, ReviewDiff::PullRequest),
            round: 1,
            enforce_per_role_hash: true,
        };
        match execute_fresh_reviews(input, env).await {
            Ok((blocking, advisory)) => {
                advisory_findings.extend(advisory);
                blocking_findings = blocking;
            }
            Err(err) => {
                mark_shard_aborted(&env.status, &stage.name, &shard.role, &shard.id);
                return (stage, err);
            }
        }
        if !blocking_findings.is_empty() {
            break;
        }
    }
    let (state, outcome) = if blocking_findings.is_empty() {
        (ItemState::Passed, ShardLoopResult::Passed)
    } else {
        (
            ItemState::FastFail,
            ShardLoopResult::FastFail(vec![WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::ReviewRejected,
                blocking_findings.join("; "),
            )]),
        )
    };
    record_shard_round(
        &env.status,
        &shard.id,
        RoundRecord {
            round: 1,
            state,
            implement_summary: None,
            verify_summary: None,
            blocking_findings,
            advisory_findings,
        },
        state,
    );
    (stage, outcome)
}

async fn execute_fresh_reviews(
    input: ReviewBatchInput<'_>,
    env: &Arc<SharedRunEnv>,
) -> Result<(Vec<String>, Vec<String>), ShardLoopResult> {
    let mut selected_roles: Vec<StageRoleBinding> = input
        .review_stage
        .roles
        .iter()
        .filter(|r| input.shard.review_roles.contains(&r.name))
        .cloned()
        .collect();
    // A plan can narrow the reviewers of a stage, but cannot skip the stage.
    if selected_roles.is_empty() {
        selected_roles = input.review_stage.roles.clone();
    }

    let diff_text = capture_review_diff(input.shard_dir, input.diff)
        .map_err(|d| ShardLoopResult::RuntimeError(vec![d]))?;
    env.status
        .record_review_diff(&input.shard.id, input.round, &diff_text);
    let before_hash = if input.enforce_per_role_hash {
        Some(
            compute_worktree_state_hash(input.shard_dir)
                .map_err(|d| ShardLoopResult::RuntimeError(vec![d]))?,
        )
    } else {
        None
    };

    let mut blocking = Vec::new();
    let mut advisory = Vec::new();

    if input.review_stage.mode == ExecutionMode::Sequential || selected_roles.len() == 1 {
        for role in &selected_roles {
            update_role_progress(
                &env.status,
                RoleProgressUpdate {
                    stage_name: &input.review_stage.name,
                    role_name: &role.name,
                    state: ItemState::Running,
                    round: input.round,
                    note: None,
                },
            );
            let verdict = invoke_single_reviewer(
                SingleReviewerInput {
                    stage_name: &input.review_stage.name,
                    role,
                    shard: input.shard,
                    design: input.design,
                    diff_text: &diff_text,
                    shard_dir: input.shard_dir,
                    round: input.round,
                },
                env,
            )
            .await?;

            if let Some(ref bh) = before_hash
                && let Err(d) = verify_readonly_unchanged(bh, input.shard_dir, &role.name)
            {
                return Err(ShardLoopResult::GuardrailViolation(vec![d]));
            }

            collect_verdict_findings(&role.name, &verdict, &mut blocking, &mut advisory);
            let approved = verdict.is_approved();
            let role_state = if approved {
                ItemState::Passed
            } else {
                ItemState::Rejected
            };
            update_role_progress(
                &env.status,
                RoleProgressUpdate {
                    stage_name: &input.review_stage.name,
                    role_name: &role.name,
                    state: role_state,
                    round: input.round,
                    note: Some(verdict.verification_note),
                },
            );

            if !approved {
                break;
            }
        }
    } else {
        let sem = Arc::new(Semaphore::new(env.defaults.max_parallel.max(1)));
        let mut handles = Vec::with_capacity(selected_roles.len());
        for role in selected_roles {
            update_role_progress(
                &env.status,
                RoleProgressUpdate {
                    stage_name: &input.review_stage.name,
                    role_name: &role.name,
                    state: ItemState::Running,
                    round: input.round,
                    note: None,
                },
            );
            let sem_cl = Arc::clone(&sem);
            let env_cl = Arc::clone(env);
            let st_name = input.review_stage.name.clone();
            let shard_cl = input.shard.clone();
            let design_cl = input.design.clone();
            let diff_cl = diff_text.clone();
            let wt_cl = input.shard_dir.to_path_buf();
            let round = input.round;
            handles.push(tokio::spawn(async move {
                let _permit = sem_cl.acquire_owned().await.ok();
                let res = invoke_single_reviewer(
                    SingleReviewerInput {
                        stage_name: &st_name,
                        role: &role,
                        shard: &shard_cl,
                        design: &design_cl,
                        diff_text: &diff_cl,
                        shard_dir: &wt_cl,
                        round,
                    },
                    &env_cl,
                )
                .await;
                (role.name, res)
            }));
        }

        // Finish every reviewer before checking or removing their shared worktree.
        let mut failure = None;
        for h in handles {
            let (role_name, res) = h.await.map_err(|e| {
                ShardLoopResult::RuntimeError(vec![WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::AgentExecutionFailed,
                    format!("reviewer task panicked: {e}"),
                )])
            })?;
            let verdict = match res {
                Ok(verdict) => verdict,
                Err(err) => {
                    failure.get_or_insert(err);
                    continue;
                }
            };
            collect_verdict_findings(&role_name, &verdict, &mut blocking, &mut advisory);
            let role_state = if verdict.is_approved() {
                ItemState::Passed
            } else {
                ItemState::Rejected
            };
            update_role_progress(
                &env.status,
                RoleProgressUpdate {
                    stage_name: &input.review_stage.name,
                    role_name: &role_name,
                    state: role_state,
                    round: input.round,
                    note: Some(verdict.verification_note),
                },
            );
        }

        if let Some(ref bh) = before_hash
            && let Err(d) = verify_readonly_unchanged(bh, input.shard_dir, &input.review_stage.name)
        {
            return Err(ShardLoopResult::GuardrailViolation(vec![d]));
        }
        if let Some(err) = failure {
            return Err(err);
        }
    }

    Ok((blocking, advisory))
}

async fn invoke_single_reviewer(
    input: SingleReviewerInput<'_>,
    env: &Arc<SharedRunEnv>,
) -> Result<ReviewVerdict, ShardLoopResult> {
    let ctx_json = env.context(serde_json::json!({
        "round": input.round,
        "design": input.design,
        "shard": input.shard,
        "gitDiff": input.diff_text,
    }));
    let prompt = r#"Conduct a fresh, read-only adversarial code review of gitDiff against shard acceptanceCriteria and design contracts. Also check it against goal, the user's original request. Report changes that contradict goal even when they match the design. Other shards may cover the rest of goal, so do not report work outside this shard as missing. Do NOT modify any files. Emit JSON { "approved": boolean, "findings": [{ "severity": "P0"|"P1"|"P2"|"P3", "title": string, "file": string, "line"?: integer, "side"?: "LEFT"|"RIGHT", "detail": string, "suggestedFix"?: string }], "verificationNote": string }. Use a short title without priority labels or icons. Explain the problem, evidence and impact in detail. Put the smallest concrete correction in suggestedFix, separate from detail. Omit suggestedFix only when no reliable correction is known. Use Markdown without HTML or section labels. Anchor findings to a changed line in gitDiff. Use the repository-relative path without the diff prefix and the 1-based new line number (RIGHT). For a deletion use the old path, old line number and LEFT. Omit line and side only for file-level comments. P0 (critical), P1 (high) and P2 (medium) block approval. P3 suggestions are advisory. Start verificationNote with "I have checked:" followed by a blank line and 1-3 short Markdown bullets naming checks you actually performed. Put supporting evidence and any coverage gaps in a separate paragraph after the list. Keep individual issues in findings."#;
    let req = AgentTurnRequest {
        stage_name: input.stage_name,
        stage_kind: StageKind::Review,
        role: input.role,
        worktree_dir: input.shard_dir,
        repo_root: &env.repo_root,
        shard_id: Some(&input.shard.id),
        round: input.round,
        prompt,
        context: &ctx_json,
        forbidden_env_vars: &env.forbidden_env_vars,
        secret_values: &env.secret_values,
        cancel_flag: &env.cancel_flag,
    };

    match env.status.review(&req).await {
        Ok(v) => Ok(v),
        Err(AgentCallError::Cancelled) => Err(ShardLoopResult::Cancelled),
        Err(AgentCallError::Diagnostic(diags)) => Err(ShardLoopResult::RuntimeError(diags)),
    }
}

fn collect_verdict_findings(
    role_name: &str,
    verdict: &ReviewVerdict,
    blocking: &mut Vec<String>,
    advisory: &mut Vec<String>,
) {
    let mut had_blocking = false;
    for f in &verdict.findings {
        let formatted = f.format_summary(role_name);
        if f.severity.is_blocking() {
            had_blocking = true;
            blocking.push(formatted);
        } else {
            advisory.push(formatted);
        }
    }
    if !verdict.approved && !had_blocking {
        blocking.push(format!(
            "[REVIEW_REJECTED][{role_name}] reviewer rejected shard: {}",
            verdict.verification_note
        ));
    }
}

fn capture_review_diff(
    worktree: &Path,
    diff: ReviewDiff<'_>,
) -> Result<String, WorkflowDiagnostic> {
    let mut git = Command::new("git");
    git.current_dir(worktree);
    let temp;
    let revision = match diff {
        ReviewDiff::WorkingTree(sha) => {
            // Include new files without staging anything in the implementer's index.
            if !crate::guardrail::list_untracked_files(worktree)?.is_empty() {
                temp = tempfile::tempdir().map_err(diagnostic)?;
                let index = temp.path().join("index");
                let original = delivery::git(worktree, &["rev-parse", "--git-path", "index"])
                    .map_err(diagnostic)?;
                std::fs::copy(worktree.join(original), &index).map_err(diagnostic)?;
                let add = Command::new("git")
                    .current_dir(worktree)
                    .env("GIT_INDEX_FILE", &index)
                    .args(["add", "--intent-to-add", "--", "."])
                    .output()
                    .map_err(diagnostic)?;
                if !add.status.success() {
                    return Err(diagnostic(String::from_utf8_lossy(&add.stderr)));
                }
                git.env("GIT_INDEX_FILE", index);
            }
            sha.to_owned()
        }
        ReviewDiff::PullRequest(pr) => format!("{}...{}", pr.base_ref_oid, pr.head_ref_oid),
        ReviewDiff::Branch => format!(
            "{}...HEAD",
            delivery::main_branch(worktree).map_err(diagnostic)?
        ),
    };
    let out = git
        .args([
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &revision,
            "--",
        ])
        .output()
        .map_err(|e| diagnostic(format!("failed to capture git diff: {e}")))?;
    if !out.status.success() {
        let reason = String::from_utf8_lossy(&out.stderr);
        return Err(diagnostic(format!(
            "git diff {revision} failed: {}",
            reason.trim()
        )));
    }
    if !matches!(diff, ReviewDiff::WorkingTree(_)) && out.stdout.is_empty() {
        return Err(diagnostic(format!(
            "No committed changes to review in {revision}."
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn synthesize_default_plan(goal: &str, stage: &CompiledStage) -> CompiledFlowPlan {
    let (id, role, owned_paths) = if stage.kind == StageKind::Review {
        ("branch", stage.name.clone(), Vec::new())
    } else {
        let role = &stage.roles[0];
        ("main", role.name.clone(), role.spec.writable_paths.clone())
    };
    let title: String = goal.chars().take(72).collect();

    CompiledFlowPlan {
        goal: goal.to_string(),
        design: FlowDesign {
            summary: goal.to_string(),
            contracts: Vec::new(),
            assumptions: Vec::new(),
        },
        waves: vec![vec![ShardPlan {
            id: id.to_string(),
            requires: Vec::new(),
            role,
            review_roles: Vec::new(),
            title,
            commit_subject: None,
            owned_paths,
            spec_ids: Vec::new(),
            spec_tags: Vec::new(),
            design_notes: goal.to_string(),
            acceptance_criteria: vec![goal.to_string()],
            allow_protected: false,
            max_rounds: None,
        }]],
    }
}

fn stage_depends_on(workflow: &CompiledWorkflow, stage_name: &str, target_dep: &str) -> bool {
    let by_name: BTreeMap<&str, &CompiledStage> = workflow
        .stages
        .iter()
        .map(|s| (s.name.as_str(), s))
        .collect();
    let mut visited = BTreeSet::new();
    let mut stack = vec![stage_name];

    while let Some(cur) = stack.pop() {
        if !visited.insert(cur) {
            continue;
        }
        if let Some(st) = by_name.get(cur) {
            for req in &st.requires {
                if req == target_dep {
                    return true;
                }
                stack.push(req.as_str());
            }
        }
    }
    false
}

pub(crate) fn inspect_project_auth_and_specs(
    config_path: Option<&Path>,
) -> (BTreeSet<String>, Vec<String>, Option<BTreeSet<String>>) {
    let mut forbidden = BTreeSet::new();
    let mut secrets = Vec::new();
    let Some(cfg_path) = config_path else {
        return (forbidden, secrets, None);
    };
    let Ok(proj) = load_and_compile_project(cfg_path) else {
        return (forbidden, secrets, None);
    };

    for prof in proj.config.profiles.values() {
        for preset in prof.auth.values() {
            for val in preset.headers.values() {
                if let StringOrEnv::Literal(value) = val {
                    if !value.is_empty() {
                        secrets.push(value.clone());
                    }
                } else if let StringOrEnv::Env(var) = val {
                    forbidden.insert(var.clone());
                    if let Ok(secret) = std::env::var(var)
                        && !secret.is_empty()
                    {
                        secrets.push(secret);
                    }
                }
            }
        }
    }

    let spec_ids: BTreeSet<String> = proj
        .scenarios
        .iter()
        .map(|s| s.metadata.id.clone())
        .collect();
    (forbidden, secrets, Some(spec_ids))
}

fn mark_stage_state(status: &StatusStore, stage_name: &str, state: ItemState) {
    status.mutate(|st| {
        if state == ItemState::Running {
            st.current_stage = Some(stage_name.to_string());
        }
        if let Some(sp) = st.stages.iter_mut().find(|s| s.name == stage_name) {
            sp.state = state;
            for rp in &mut sp.roles {
                if sp.kind == "verify"
                    || (sp.kind == "review"
                        && state == ItemState::Rejected
                        && rp.state == ItemState::Running)
                {
                    rp.state = state;
                }
            }
        }
    });
}

fn mark_shard_aborted(status: &StatusStore, stage_name: &str, role_name: &str, shard_id: &str) {
    status.mutate(|st| {
        if let Some(sp) = st.stages.iter_mut().find(|s| s.name == stage_name)
            && let Some(rp) = sp.roles.iter_mut().find(|r| r.name == role_name)
        {
            rp.state = ItemState::Rejected;
        }
        if let Some(sh) = st.shards.iter_mut().find(|s| s.id == shard_id) {
            sh.state = ItemState::Rejected;
        }
    });
}

fn update_role_progress(status: &StatusStore, upd: RoleProgressUpdate<'_>) {
    status.mutate(|st| {
        if let Some(sp) = st.stages.iter_mut().find(|s| s.name == upd.stage_name)
            && let Some(rp) = sp.roles.iter_mut().find(|r| r.name == upd.role_name)
        {
            rp.state = upd.state;
            rp.round = upd.round;
            if upd.note.is_some() {
                rp.note = upd.note;
            }
        }
    });
}

fn update_shard_round_start(status: &StatusStore, start: ShardRoundStart<'_>) {
    status.mutate(|st| {
        st.current_stage = Some(start.stage_name.to_string());
        if let Some(sp) = st.stages.iter_mut().find(|s| s.name == start.stage_name)
            && let Some(rp) = sp.roles.iter_mut().find(|r| r.name == start.role_name)
        {
            rp.state = ItemState::Running;
            rp.round = start.round;
            rp.max_rounds = start.max_rounds;
        }
        if let Some(sh) = st.shards.iter_mut().find(|s| s.id == start.shard_id) {
            sh.state = ItemState::Running;
            sh.round = start.round;
            sh.max_rounds = start.max_rounds;
        }
    });
}

fn record_shard_round(
    status: &StatusStore,
    shard_id: &str,
    record: RoundRecord,
    shard_state: ItemState,
) {
    status.mutate(|st| {
        if let Some(sh) = st.shards.iter_mut().find(|s| s.id == shard_id) {
            sh.state = shard_state;
            sh.rounds.push(record);
        }
    });
}

fn preflight_failed_status(
    info: PreflightFailure<'_>,
    diagnostics: Vec<WorkflowDiagnostic>,
    exit_code: i32,
) -> WorkflowStatus {
    WorkflowStatus {
        api_version: "spectl/v1alpha1".to_string(),
        kind: "WorkflowStatus".to_string(),
        run_id: info.run_id.to_string(),
        workflow_type: info.wf_type.to_string(),
        goal: info.goal.to_string(),
        state: WorkflowRunState::Error,
        started_at: info.started_at.to_string(),
        elapsed_ms: 0,
        base_git_sha: "uninitialized".to_string(),
        baseline_manifest_digest: "uninitialized".to_string(),
        current_stage: None,
        stages: Vec::new(),
        shards: Vec::new(),
        integrated_verify: None,
        diagnostics,
        exit_code,
    }
}
