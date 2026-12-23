//! Only a retained, reviewed commit can be fast-forwarded from the workbench.
use crate::status::{RebaseVerification, next_workflow_run_id};
use crate::tasks::{Task, TaskDb};
use crate::verify::{RegressionChecks, ReplayResults, run_verify_with_replay};
use crate::{
    BaselineManifest, StageKind, VerifyOutcome, VerifyRequest, VerifyTarget, WorkflowRunState,
    WorktreeSandbox, expand_shard_env, lease_ports, load_workflows,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use spectl_core::evidence::mask_secrets_and_controls;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, atomic::AtomicBool};

pub(crate) fn git(root: &Path, args: &[&str]) -> Result<String> {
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

#[derive(PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalBranch {
    pub name: String,
    pub head_sha: String,
    pub current: bool,
    pub busy: bool,
}

pub fn local_branches(root: &Path) -> Result<Vec<LocalBranch>> {
    let format = "--format=%(refname:strip=2)%09%(objectname)%09%(HEAD)%09%(symref)%09%(if)%(worktreepath)%(then)1%(else)0%(end)";
    let refs = git(root, &["for-each-ref", format, "refs/heads/"])?;
    Ok(refs
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let name = fields.next()?;
            let head_sha = fields.next()?;
            let current = fields.next()? == "*";
            if !fields.next()?.is_empty() || name.starts_with("spectl-wf/") {
                return None;
            }
            Some(LocalBranch {
                name: name.to_owned(),
                head_sha: head_sha.to_owned(),
                current,
                busy: !current && fields.next()? == "1",
            })
        })
        .collect())
}

fn target(root: &Path, original: &str, selected: Option<&str>) -> Result<LocalBranch> {
    let branch = local_branches(root)?
        .into_iter()
        .find(|b| b.name == selected.unwrap_or(original))
        .context("The target branch is unavailable. Refresh Changes.")?;
    ensure!(
        !branch.busy,
        "The target branch is checked out in another worktree."
    );
    // Older clients only confirmed delivery into the current checkout.
    ensure!(
        selected.is_some() || branch.current,
        "The checked-out branch changed."
    );
    Ok(branch)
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
    pub target_branch: Option<String>,
    pub target_current: Option<bool>,
    pub base_sha: String,
    pub candidate_sha: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct RebaseRequest {
    pub branch: String,
    pub target_branch: Option<String>,
    pub base_sha: String,
    pub candidate_sha: String,
    pub head_sha: String,
}

pub fn delivery_base(task: &Task) -> &str {
    task.trace
        .rebase
        .as_ref()
        .map(|r| &r.base_sha)
        .or_else(|| task.trace.follow_up.as_ref().map(|f| &f.base_sha))
        .unwrap_or(&task.status.base_git_sha)
}

pub(crate) fn candidate(task: &Task) -> Result<&str> {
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

const PATCH_LIMIT: usize = 1024 * 1024;

pub(crate) fn patch_fits(bytes: &[u8]) -> bool {
    bytes.len() <= PATCH_LIMIT && bytes.iter().filter(|b| **b == b'\n').count() <= 20000
}

pub fn patch(root: &Path, task: &Task) -> Result<String> {
    let sha = candidate(task)?;
    read_patch(root, delivery_base(task), sha)
}

pub fn follow_up_patch(root: &Path, task: &Task) -> Result<String> {
    let sha = candidate(task)?;
    ensure!(
        task.trace.follow_up.is_some() && task.trace.rebase.is_none(),
        "The previous candidate is not on this base."
    );
    read_patch(root, &task.status.base_git_sha, sha)
}

fn read_patch(root: &Path, base: &str, sha: &str) -> Result<String> {
    let mut child = Command::new("git")
        .current_dir(root)
        .args([
            "--no-replace-objects",
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            base,
            sha,
            "--",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(PATCH_LIMIT as u64 + 1)
        .read_to_end(&mut bytes);
    let status = child.wait()?;
    read?;
    ensure!(
        patch_fits(&bytes),
        "The diff exceeds 1 MiB or 20,000 lines. Review the commits in Git."
    );
    ensure!(status.success(), "The reviewed commits are unavailable.");
    String::from_utf8(bytes).context("The patch contains non-UTF-8 text. Review it in Git.")
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Feedback {
    pub run_id: String,
    pub candidate_sha: String,
    #[serde(default)]
    pub comments: Vec<LineComment>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LineComment {
    path: String,
    side: String,
    line: usize,
    body: String,
}

// Only the stored task can supply the delivery base and commands to replay.
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FollowUp {
    #[serde(flatten)]
    pub feedback: Feedback,
    pub base_sha: String,
    pub original_goal: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<EarlierVersion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub regression: Option<RegressionChecks>,
}

/// What was asked for and done in a version that this one builds on.
#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct EarlierVersion {
    request: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    comments: Vec<LineComment>,
    summary: String,
}

impl LineComment {
    fn matches(&self, patch: &str) -> bool {
        let (header, prefix, column) = match self.side.as_str() {
            "LEFT" => ("--- ", "a/", 0),
            "RIGHT" => ("+++ ", "b/", 1),
            _ => return false,
        };
        let mut file = false;
        let mut in_hunk = false;
        for line in patch.lines() {
            if line.starts_with("diff --git ") {
                file = false;
                in_hunk = false;
            } else if let Some(hunk) = line.strip_prefix("@@ ") {
                in_hunk = true;
                if file && let Some(range) = hunk.split_whitespace().nth(column) {
                    let mut numbers = range[1..].split(',');
                    let start = numbers
                        .next()
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(0);
                    let count = numbers.next().map_or(1, |s| s.parse().unwrap_or(0));
                    if (start..start.saturating_add(count)).contains(&self.line) {
                        return true;
                    }
                }
            } else if !in_hunk && let Some(path) = line.strip_prefix(header) {
                let path = path.trim_end_matches('\t');
                let decoded = serde_json::from_str::<String>(path).ok();
                file = decoded.as_deref().unwrap_or(path).strip_prefix(prefix) == Some(&self.path);
            }
        }
        false
    }
}

pub(crate) fn follow_up(
    root: &Path,
    db: &TaskDb,
    launch: &crate::orchestrator::Launch,
    feedback: &Feedback,
) -> Result<FollowUp> {
    let id = &feedback.run_id;
    let _lock = db.delivery_lock()?;
    let task = db.get(id)?.context("Unknown task.")?;
    let sha = candidate(&task)?;
    let base = delivery_base(&task);
    ensure!(
        task.delivery == "pending_review"
            && task.status.stages.iter().any(|s| s.kind == "implement")
            && launch.source.is_none()
            && launch.workflow == task.status.workflow_type
            && launch.branch == task.branch
            && launch.base_sha == base
            && feedback.candidate_sha == sha,
        "The implementation changed or is no longer pending review. Refresh Changes."
    );
    check_ref(root, id, base, sha)?;
    if !feedback.comments.is_empty() {
        let patch = patch(root, &task)?;
        for comment in &feedback.comments {
            ensure!(!comment.body.trim().is_empty(), "Enter a comment.");
            ensure!(
                comment.matches(&patch),
                "Invalid diff location. Refresh Changes."
            );
        }
    }
    let checks = task
        .trace
        .regression_checks(None)
        .map_err(|d| anyhow::anyhow!(d.message))?;
    let base_sha = base.to_owned();
    let summary = task
        .status
        .shards
        .iter()
        .filter_map(|s| s.rounds.last()?.implement_summary.as_deref())
        .collect::<Vec<_>>()
        .join("\n\n");
    let (original_goal, mut history, request, comments) =
        if let Some(previous) = task.trace.follow_up {
            (
                previous.original_goal,
                previous.history,
                task.status.goal,
                previous.feedback.comments,
            )
        } else {
            let goal = match task.trace.github_source {
                // A linked task's display title can come from an external author.
                Some(source) => task
                    .trace
                    .github_instructions
                    .filter(|s| !s.is_empty())
                    .unwrap_or(source.url),
                None => task.status.goal,
            };
            (goal.clone(), Vec::new(), goal, Vec::new())
        };
    history.push(EarlierVersion {
        request,
        comments,
        summary,
    });
    Ok(FollowUp {
        feedback: feedback.clone(),
        base_sha,
        original_goal,
        history,
        regression: (!checks.scripts.is_empty()).then_some(checks),
    })
}

pub(crate) fn check_ref(root: &Path, id: &str, base: &str, sha: &str) -> Result<String> {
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
    task: &Task,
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
    let compiled = load_workflows(workflows, config).map_err(diagnostics)?;
    let stage = compiled
        .workflows
        .get(&task.status.workflow_type)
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
    let checks = task
        .trace
        .regression_checks(None)
        .map_err(|d| anyhow::anyhow!(d.message))?;
    let summary = match run_verify_with_replay(
        &VerifyRequest {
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
        },
        &checks,
        &mut ReplayResults::default(),
    )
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
    let selected = expected.target_branch.as_deref();
    let check_target = || -> Result<()> {
        ensure!(
            target(root, &task.branch, selected)?.head_sha == *latest,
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
        if selected.is_some_and(|name| name != task.branch) {
            git(root, &["merge-base", base, latest])
                .context("The target has no common history with the reviewed base.")?;
        } else {
            git(root, &["merge-base", "--is-ancestor", base, latest])
                .context("The target no longer contains the reviewed base.")?;
        }
        db.delivery(id, "pending_review", "rebasing", &task.branch)?;
        reference
    };

    // Do not hold the checkout lock or a database transaction while checks run.
    let result = async {
        let sandbox = WorktreeSandbox::create_at(root, &next_workflow_run_id(), latest)
            .map_err(|d| anyhow::anyhow!(d.message))?;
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
        let (rebased, verification) =
            replay_and_verify(&sandbox, &task, &workflows, &config, expected)
                .await
                .map_err(|e| {
                    anyhow::Error::msg(mask_secrets_and_controls(&e.to_string(), &secrets))
                })?;
        let _lock = db.delivery_lock()?;
        check_target()?;
        git(root, &["update-ref", &reference, &rebased, sha])?;
        if let Err(e) = db.save_rebase(
            id,
            sha,
            &rebased,
            &verification,
            selected.unwrap_or(&task.branch),
        ) {
            git(root, &["update-ref", &reference, sha, &rebased])?;
            return Err(e);
        }
        Ok(())
    }
    .await;
    if result.is_err() {
        db.delivery(id, "rebasing", "pending_review", &task.branch)?;
    }
    result
}

pub fn land(root: &Path, db: &TaskDb, id: &str, expected: &Confirmation) -> Result<()> {
    let _lock = db.delivery_lock()?;
    let task = db.get(id)?.context("Unknown task.")?;
    let sha = candidate(&task)?;
    let base = delivery_base(&task);
    let selected = expected.target_branch.as_deref();
    let confirmed = if task.delivery == "landed" {
        selected.unwrap_or(&expected.branch)
    } else {
        &expected.branch
    };
    ensure!(
        expected.base_sha == base && expected.candidate_sha == sha && confirmed == task.branch,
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
    let destination = target(root, &task.branch, selected)?;
    ensure!(
        destination.head_sha == base
            && expected
                .target_current
                .is_none_or(|current| current == destination.current),
        "The branch or base changed. Refresh Changes before merging."
    );
    let name = &destination.name;
    db.delivery(id, "pending_review", "landing", name)?;
    if let Err(e) = fast_forward(root, &destination, sha) {
        db.delivery(id, "landing", "pending_review", &task.branch)?;
        return Err(e);
    }
    ensure!(
        local_branches(root)?
            .iter()
            .any(|b| b.name == *name && b.head_sha == sha),
        "Verify the target branch before continuing."
    );
    db.delivery(id, "landing", "landed", name)?;
    git(root, &["update-ref", "-d", &reference, sha])
        .context("Merged, but the candidate ref could not be removed.")?;
    Ok(())
}

fn fast_forward(root: &Path, destination: &LocalBranch, sha: &str) -> Result<()> {
    ensure!(
        !destination.current || clean(root)?,
        "Commit or stash local changes before merging."
    );
    ensure!(
        local_branches(root)?.contains(destination),
        "The target branch changed. Refresh Changes before merging."
    );
    if destination.current {
        git(
            root,
            &[
                "merge",
                "--ff-only",
                "--no-autostash",
                "--no-overwrite-ignore",
                sha,
            ],
        )?;
    } else {
        git(
            root,
            &[
                "update-ref",
                "--no-deref",
                &format!("refs/heads/{}", destination.name),
                sha,
                &destination.head_sha,
            ],
        )?;
    }
    Ok(())
}
