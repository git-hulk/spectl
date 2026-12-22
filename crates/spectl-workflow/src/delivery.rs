//! Only a retained, reviewed commit can be fast-forwarded from the workbench.
use crate::tasks::{Task, TaskDb};
use crate::{WorkflowRunState, WorktreeSandbox};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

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

pub(crate) fn publish(
    root: &Path,
    sandbox: &WorktreeSandbox,
    id: &str,
) -> Result<(&'static str, Option<String>)> {
    let sha = head(sandbox.integration_dir())?;
    let base = sandbox.base_git_sha();
    if sha == base
        || git(root, &["rev-parse", &format!("{base}^{{tree}}")])?
            == git(root, &["rev-parse", &format!("{sha}^{{tree}}")])?
    {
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

fn candidate(task: &Task) -> Result<&str> {
    ensure!(
        task.source == "web"
            && task.status.state == WorkflowRunState::Passed
            && task.host_state == "finished"
            && matches!(task.delivery.as_str(), "pending_review" | "landed"),
        "There are no reviewed commits for this task."
    );
    let sha = task
        .candidate_sha
        .as_deref()
        .context("Missing candidate commit.")?;
    for s in [sha, &task.status.base_git_sha] {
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
            &task.status.base_git_sha,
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

pub fn land(root: &Path, db: &TaskDb, id: &str, expected: &Confirmation) -> Result<()> {
    let _lock = db.delivery_lock()?;
    let task = db.get(id)?.context("Unknown task.")?;
    let sha = candidate(&task)?;
    let base = &task.status.base_git_sha;
    ensure!(
        expected.base_sha == *base
            && expected.candidate_sha == sha
            && expected.branch == task.branch,
        "The selection changed. Review the commits again."
    );
    if task.delivery == "landed" {
        return Ok(());
    }
    let reference = candidate_ref(id);
    ensure!(
        git(root, &["rev-parse", "--verify", &reference])? == sha,
        "The candidate ref changed."
    );
    git(root, &["merge-base", "--is-ancestor", base, sha])?;
    ensure!(
        clean(root)?,
        "Commit or stash local changes before merging."
    );
    ensure!(
        branch(root)? == task.branch && head(root)? == *base,
        "The branch or base changed. Start a new task."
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
