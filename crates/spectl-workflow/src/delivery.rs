//! Only a retained, reviewed commit can be fast-forwarded from the workbench.
use crate::status::{RebaseVerification, next_workflow_run_id};
use crate::tasks::{Task, TaskDb};
use crate::{
    BaselineManifest, StageKind, VerifyOutcome, VerifyRequest, VerifyTarget, WorkflowRunState,
    WorktreeSandbox, compile_workflows, expand_shard_env, lease_ports, run_verify_stage,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use spectl_core::evidence::mask_secrets_and_controls;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, atomic::AtomicBool};

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .current_dir(root)
        .arg("--no-replace-objects")
        .args(args)
        .output()?;
    ensure!(
        out.status.success(),
        "Git {} failed. Check the checkout and candidate ref.",
        args[0]
    );
    Ok(String::from_utf8(out.stdout)?.trim_end().to_owned())
}

pub fn branch(root: &Path) -> Result<String> {
    git(root, &["symbolic-ref", "--short", "HEAD"]).context("Check out a local branch first.")
}

pub fn head(root: &Path) -> Result<String> {
    git(root, &["rev-parse", "--verify", "HEAD"]).context("The repository needs an initial commit.")
}

pub(crate) fn main_branch(root: &Path) -> Result<&'static str> {
    [
        "refs/remotes/origin/HEAD",
        "refs/heads/main",
        "refs/remotes/origin/main",
        "refs/heads/master",
        "refs/remotes/origin/master",
    ]
    .into_iter()
    .find(|reference| git(root, &["rev-parse", "--verify", reference]).is_ok())
    .context("Cannot find the main branch. Set origin/HEAD or check out main or master.")
}

pub fn clean(root: &Path) -> Result<bool> {
    Ok(git(root, &["status", "--porcelain", "--untracked-files=normal"])?.is_empty())
}

fn candidate_ref(id: &str) -> String {
    format!("refs/spectl/candidates/{id}")
}

fn unchanged(root: &Path, base: &str, sha: &str) -> Result<bool> {
    Ok(sha == base
        || git(root, &["rev-parse", &format!("{base}^{{tree}}")])?
            == git(root, &["rev-parse", &format!("{sha}^{{tree}}")])?)
}

pub(crate) fn publish(
    root: &Path,
    sandbox: &WorktreeSandbox,
    id: &str,
) -> Result<(&'static str, Option<String>)> {
    let sha = head(sandbox.integration_dir())?;
    let base = sandbox.base_git_sha();
    if unchanged(root, base, &sha)? {
        return Ok(("no_changes", None));
    }
    git(root, &["merge-base", "--is-ancestor", base, &sha])?;
    git(root, &["update-ref", &candidate_ref(id), &sha, ""])?;
    Ok(("pending_review", Some(sha)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Confirmation {
    pub branch: String,
    pub base_sha: String,
    pub candidate_sha: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RebaseRequest {
    pub branch: String,
    pub base_sha: String,
    pub candidate_sha: String,
    pub head_sha: String,
}

pub fn delivery_base(task: &Task) -> &str {
    task.trace
        .rebase
        .as_ref()
        .map_or(&task.status.base_git_sha, |v| &v.base_sha)
}

fn candidate(task: &Task) -> Result<&str> {
    ensure!(
        task.source == "web"
            && task.status.state == WorkflowRunState::Passed
            && task.host_state == "finished"
            && matches!(
                task.delivery.as_str(),
                "pending_review" | "rebasing" | "landed"
            ),
        "There are no reviewed commits for this task."
    );
    let sha = task
        .candidate_sha
        .as_deref()
        .context("Missing candidate commit.")?;
    for s in [sha, delivery_base(task)] {
        ensure!(
            matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid commit identity."
        );
    }
    Ok(sha)
}

pub fn patch(root: &Path, task: &Task) -> Result<String> {
    let sha = candidate(task)?;
    let mut child = Command::new("git")
        .current_dir(root)
        .args([
            "--no-replace-objects",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            delivery_base(task),
            sha,
            "--",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    const LIMIT: u64 = 1024 * 1024;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(LIMIT + 1)
        .read_to_end(&mut bytes);
    let status = child.wait()?;
    read?;
    ensure!(
        bytes.len() <= LIMIT as usize && bytes.iter().filter(|b| **b == b'\n').count() <= 20000,
        "The diff exceeds 1 MiB or 20,000 lines. Review the commits in Git."
    );
    ensure!(status.success(), "The reviewed commits are unavailable.");
    String::from_utf8(bytes).context("The patch contains non-UTF-8 text. Review it in Git.")
}

fn check_ref(root: &Path, id: &str, base: &str, sha: &str) -> Result<String> {
    let reference = candidate_ref(id);
    ensure!(
        git(root, &["rev-parse", "--verify", &reference])? == sha,
        "The candidate ref changed."
    );
    git(root, &["merge-base", "--is-ancestor", base, sha])?;
    Ok(reference)
}

async fn replay_and_verify(
    sandbox: &WorktreeSandbox,
    workflow: &str,
    workflows: &Path,
    config: &Path,
    expected: &RebaseRequest,
) -> Result<(String, RebaseVerification)> {
    let dir = sandbox.integration_dir();
    let config = config.is_file().then_some(config);
    let diagnostics = |errors: Vec<crate::WorkflowDiagnostic>| {
        anyhow::anyhow!(
            "{}",
            errors
                .into_iter()
                .map(|d| d.message)
                .collect::<Vec<_>>()
                .join(" ")
        )
    };
    let compiled = compile_workflows(workflows).map_err(diagnostics)?;
    let stage = compiled
        .workflows
        .get(workflow)
        .and_then(|wf| wf.stages.iter().find(|s| s.kind == StageKind::Verify))
        .context("This workflow has no verification stage on the latest commit.")?;
    ensure!(
        stage.profile.is_none() || config.is_some(),
        "The configured verification profile needs a project configuration."
    );
    let defaults = &compiled.defaults;
    let manifest = BaselineManifest::capture(dir, workflows, config, &defaults.protected_paths)
        .map_err(diagnostics)?;
    ensure!(
        manifest.base_git_sha == expected.head_sha && manifest.workflows_sha256 == compiled.digest,
        "The verification baseline changed."
    );
    git(
        dir,
        &[
            "-c",
            "user.name=spectl-workflow",
            "-c",
            "user.email=spectl-workflow@local",
            "-c",
            "rerere.enabled=false",
            "cherry-pick",
            &format!("{}..{}", expected.base_sha, expected.candidate_sha),
        ],
    )
    .context(
        "Rebase stopped due to a conflict or an empty commit. The original candidate is unchanged.",
    )?;
    let rebased = head(dir)?;
    ensure!(
        !unchanged(dir, sandbox.base_git_sha(), &rebased)?,
        "The target already contains these changes."
    );
    let ports = lease_ports(defaults.ports_per_shard).map_err(|d| anyhow::anyhow!(d.message))?;
    let env = expand_shard_env(&defaults.shard_env, &ports.release(), "integrated", dir);
    let summary = match run_verify_stage(&VerifyRequest {
        worktree_root: dir,
        base_git_sha: sandbox.base_git_sha(),
        stage,
        manifest: &manifest,
        shard_env: &env,
        max_parallel: defaults.max_parallel,
        target: VerifyTarget::IntegratedAll {
            allow_protected: false,
        },
        cancel_flag: &Arc::new(AtomicBool::new(false)),
    })
    .await
    {
        VerifyOutcome::Passed { summary } => summary,
        VerifyOutcome::Failed { failures } => bail!("Verification failed. {}", failures.join(" ")),
        VerifyOutcome::GuardrailOrScopeViolation(ds) | VerifyOutcome::RuntimeError(ds) => {
            return Err(diagnostics(ds));
        }
        VerifyOutcome::Cancelled => bail!("Verification canceled."),
    };
    ensure!(
        head(dir)? == rebased && clean(dir)?,
        "Verification changed the candidate."
    );
    Ok((
        rebased,
        RebaseVerification {
            base_sha: expected.head_sha.clone(),
            manifest_digest: manifest.manifest_digest,
            summary,
        },
    ))
}

pub async fn rebase(
    root: &Path,
    db: &TaskDb,
    id: &str,
    workflows: &Path,
    config: &Path,
    expected: &RebaseRequest,
) -> Result<()> {
    let _owner = db.rebase_lock(id)?;
    let task = db.get(id)?.context("Unknown task.")?;
    let sha = candidate(&task)?;
    let base = delivery_base(&task);
    let latest = &expected.head_sha;
    let check_target = || -> Result<()> {
        ensure!(
            branch(root)? == task.branch && head(root)? == *latest,
            "The branch or HEAD changed. Refresh Changes and try again."
        );
        Ok(())
    };
    let reference = {
        let _lock = db.delivery_lock()?;
        ensure!(
            task.delivery == "pending_review"
                && expected.branch == task.branch
                && expected.base_sha == base
                && expected.candidate_sha == sha
                && latest != base,
            "The selection changed. Review the commits again."
        );
        check_target()?;
        let reference = check_ref(root, id, base, sha)?;
        git(root, &["merge-base", "--is-ancestor", base, latest])
            .context("The target no longer contains the reviewed base.")?;
        db.delivery(id, "pending_review", "rebasing")?;
        reference
    };

    // Do not hold the checkout lock or a database transaction while checks run.
    let result = async {
        let sandbox = WorktreeSandbox::create(root, &next_workflow_run_id(), false)
            .map_err(|d| anyhow::anyhow!(d.message))?;
        ensure!(
            sandbox.base_git_sha() == latest,
            "The target commit changed."
        );
        let dir = sandbox.integration_dir();
        let workflows = dir.join(
            workflows
                .file_name()
                .context("Missing workflow file name.")?,
        );
        let config = std::path::absolute(config)?;
        let config = config
            .strip_prefix(root)
            .map(|rel| dir.join(rel))
            .unwrap_or(config);
        let secrets = crate::orchestrator::project_secrets(&config);
        let (rebased, verification) = replay_and_verify(
            &sandbox,
            &task.status.workflow_type,
            &workflows,
            &config,
            expected,
        )
        .await
        .map_err(|e| anyhow::Error::msg(mask_secrets_and_controls(&e.to_string(), &secrets)))?;
        let _lock = db.delivery_lock()?;
        check_target()?;
        git(root, &["update-ref", &reference, &rebased, sha])?;
        if let Err(e) = db.save_rebase(id, sha, &rebased, &verification) {
            git(root, &["update-ref", &reference, sha, &rebased])?;
            return Err(e);
        }
        Ok(())
    }
    .await;
    if result.is_err() {
        db.delivery(id, "rebasing", "pending_review")?;
    }
    result
}

pub fn land(root: &Path, db: &TaskDb, id: &str, expected: &Confirmation) -> Result<()> {
    let _lock = db.delivery_lock()?;
    let task = db.get(id)?.context("Unknown task.")?;
    let sha = candidate(&task)?;
    let base = delivery_base(&task);
    ensure!(
        expected.base_sha == base
            && expected.candidate_sha == sha
            && expected.branch == task.branch,
        "The selection changed. Review the commits again."
    );
    if task.delivery == "landed" {
        return Ok(());
    }
    ensure!(
        task.delivery == "pending_review",
        "Wait for verification to finish."
    );
    let reference = check_ref(root, id, base, sha)?;
    ensure!(
        clean(root)?,
        "Commit or stash local changes before merging."
    );
    ensure!(
        branch(root)? == task.branch && head(root)? == base,
        "The branch or base changed. Refresh Changes before merging."
    );
    db.delivery(id, "pending_review", "landing")?;
    if let Err(e) = git(
        root,
        &[
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-overwrite-ignore",
            sha,
        ],
    ) {
        db.delivery(id, "landing", "pending_review")?;
        return Err(e);
    }
    ensure!(
        branch(root)? == task.branch && head(root)? == sha,
        "Verify the branch and HEAD before continuing."
    );
    db.delivery(id, "landing", "landed")?;
    git(root, &["update-ref", "-d", &reference, sha])
        .context("Merged, but the candidate ref could not be removed.")?;
    Ok(())
}
