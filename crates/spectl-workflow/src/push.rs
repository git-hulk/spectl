//! Push a confirmed version to GitHub and open or update the task's pull request.
use crate::WorkflowDiagnostic;
use crate::delivery::{candidate, check_ref, delivery_base, git};
use crate::github::{Kind, authenticated_git, origin_repo, parse_url, remote_url};
use crate::pull_request::{fetch, lookup, run, valid_oid};
use crate::tasks::TaskDb;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use tokio::process::Command;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OpenedPullRequest {
    pub url: String,
    pub branch: String,
    pub base_sha: String,
    pub head_sha: String,
    /// The version that the PR has.
    pub run_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PushRequest {
    candidate_sha: String,
    /// The commit subject, and the title of a new PR.
    title: String,
    body: String,
    /// Absent when updating the PR that this task opened.
    open: Option<OpenRequest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenRequest {
    branch: String,
    base: String,
    draft: bool,
}

struct Remote<'a> {
    root: &'a Path,
    repo: String,
    cancel: AtomicBool,
}

struct Branches {
    /// Absent if GitHub does not have the named branch.
    head: Option<String>,
    default: (String, String),
}

fn error(diagnostic: WorkflowDiagnostic) -> anyhow::Error {
    anyhow::anyhow!(diagnostic.message)
}

impl Remote<'_> {
    async fn gh(&self, args: &[&str], input: Option<&[u8]>, message: &str) -> Result<Vec<u8>> {
        let mut gh = Command::new("gh");
        gh.env("GH_PROMPT_DISABLED", "1").args(args);
        run(&mut gh, self.root, &self.cancel, input, message)
            .await
            .map_err(error)
    }

    async fn branches(&self, name: &str) -> Result<Branches> {
        let reference = format!("refs/heads/{name}");
        let url = remote_url(&self.repo);
        let bytes = run(
            authenticated_git().args(["ls-remote", "--symref", &url, "HEAD", &reference]),
            self.root,
            &self.cancel,
            None,
            "Cannot read the GitHub repository. Check access and run gh auth login.",
        )
        .await
        .map_err(error)?;
        let refs = String::from_utf8(bytes)?;
        let head = |name: &str| {
            refs.lines()
                .filter_map(|line| line.split_once('\t'))
                .find(|(value, found)| *found == name && valid_oid(value))
                .map(|(oid, _)| oid.to_owned())
        };
        let default = refs
            .lines()
            .find_map(|l| l.strip_prefix("ref: refs/heads/")?.strip_suffix("\tHEAD"));
        Ok(Branches {
            head: head(&reference),
            default: default
                .map(str::to_owned)
                .zip(head("HEAD"))
                .context("The GitHub repository has no commits.")?,
        })
    }

    async fn fetch(&self, commit: &str) -> Result<()> {
        fetch(self.root, &self.repo, &[commit], &self.cancel)
            .await
            .map_err(error)
    }

    /// Whether an earlier attempt already pushed this version before its response was lost.
    async fn has_version(&self, head: &str, parent: &str, sha: &str) -> Result<bool> {
        self.fetch(head).await?;
        let read = |revision: String| git(self.root, &["rev-parse", "--verify", &revision]);
        Ok(
            read(format!("{head}^{{tree}}"))? == read(format!("{sha}^{{tree}}"))?
                && read(format!("{head}^")).is_ok_and(|p| p == parent),
        )
    }

    /// Pushes the verified tree as one commit by the user on top of `parent`, without forcing.
    async fn push(&self, sha: &str, parent: &str, message: &str, branch: &str) -> Result<String> {
        let commit = run(
            Command::new("git").args([
                "--no-replace-objects",
                "commit-tree",
                &format!("{sha}^{{tree}}"),
                "-p",
                parent,
                "-F",
                "-",
            ]),
            self.root,
            &self.cancel,
            Some(message.as_bytes()),
            "Cannot create the commit. Set user.name and user.email in Git, then retry.",
        )
        .await
        .map_err(error)?;
        let commit = String::from_utf8(commit)?.trim_end().to_owned();
        ensure!(valid_oid(&commit), "Git returned an invalid commit ID.");
        run(
            authenticated_git().args([
                "push",
                "--quiet",
                "--no-follow-tags",
                "--recurse-submodules=no",
                &remote_url(&self.repo),
                &format!("{commit}:refs/heads/{branch}"),
            ]),
            self.root,
            &self.cancel,
            None,
            "GitHub did not accept the push. Check your access, the branch rules and pre-push hooks.",
        )
        .await
        .map_err(error)?;
        Ok(commit)
    }
}

fn remote(root: &Path) -> Result<Remote<'_>> {
    Ok(Remote {
        root,
        repo: origin_repo(root).context("The origin remote is not a GitHub repository.")?,
        cancel: AtomicBool::new(false),
    })
}

/// Reads what the confirmation shows. Nothing is pushed.
pub async fn preview(root: &Path, db: &TaskDb, id: &str) -> Result<Value> {
    let task = db.get(id)?.context("Task not found.")?;
    candidate(&task)?;
    let remote = remote(root)?;
    let opened = db.opened_pull_request(&task.task_id)?;

    let account = async {
        let args = ["api", "--hostname", "github.com", "user", "--jq", ".login"];
        let message = "Cannot read the GitHub account. Run gh auth login.";
        let login = remote.gh(&args, None, message).await?;
        Ok::<_, anyhow::Error>(String::from_utf8(login)?.trim().to_owned())
    };
    let live = async {
        match &opened {
            Some(pr) => lookup(root, pr.url.clone(), &remote.cancel)
                .await
                .map(Some)
                .map_err(error),
            None => Ok(None),
        }
    };
    let (account, live) = tokio::try_join!(account, live)?;
    let mut preview = json!({"repo": remote.repo, "account": account});
    if let Some(live) = &live {
        preview["state"] = json!(live.state);
        if live.state != "CLOSED" {
            return Ok(preview);
        }
    }

    // A local branch that GitHub does not have yet is proposed against the default branch.
    let branches = remote.branches(&task.branch).await?;
    let (base, head) = match branches.head {
        Some(head) => (task.branch.clone(), head),
        None => branches.default,
    };
    remote.fetch(&head).await?;
    let start = delivery_base(&task);
    git(root, &["merge-base", &head, start])
        .with_context(|| format!("These changes have no common history with {base} on GitHub."))?;
    let range = format!("{head}..{start}");
    let log = git(
        root,
        &[
            "log",
            "--max-count=100",
            "--no-show-signature",
            "--format=%h%x09%s",
            &range,
        ],
    )?;
    let unpushed: Vec<_> = log
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(sha, subject)| json!({"sha": sha, "subject": subject}))
        .collect();
    preview["base"] = json!(base);
    preview["unpushed"] = json!(unpushed);
    Ok(preview)
}

/// Opens the task's pull request, or adds this version to it. Returns the PR URL.
pub async fn submit(root: &Path, db: &TaskDb, id: &str, request: PushRequest) -> Result<String> {
    // Serialize submissions across workbench processes without a database transaction over HTTP.
    let task_id = db.get(id)?.context("Task not found.")?.task_id;
    let _lock = db.review_lock(&task_id)?;
    let task = db.get(id)?.context("Task not found.")?;
    let sha = candidate(&task)?;
    let base = delivery_base(&task);
    ensure!(
        task.delivery == "pending_review" && request.candidate_sha == sha,
        "The changes were merged or replaced. Refresh Changes."
    );
    check_ref(root, id, base, sha)?;
    let title = request.title.trim();
    let body = request.body.trim();
    ensure!(
        !title.is_empty() && !title.contains('\n') && title.chars().count() <= 256,
        "Enter a title of up to 256 characters on one line."
    );
    let message = format!("{title}\n\n{body}").trim_end().to_owned();

    let remote = remote(root)?;
    let opened = db.opened_pull_request(&task_id)?;
    let live = match &opened {
        Some(pr) => Some(
            lookup(root, pr.url.clone(), &remote.cancel)
                .await
                .map_err(error)?,
        ),
        None => None,
    };
    let pull_request = if let Some(open) = &request.open {
        ensure!(
            live.is_none_or(|pr| pr.state == "CLOSED"),
            "This task already has a pull request. Refresh Changes."
        );
        let branch = &open.branch;
        ensure!(
            git(root, &["check-ref-format", &format!("refs/heads/{branch}")]).is_ok(),
            "Enter a valid branch name."
        );
        let mut url = None;
        let head_sha = match remote.branches(branch).await?.head {
            None => remote.push(sha, base, &message, branch).await?,
            Some(head) => {
                ensure!(
                    remote.has_version(&head, base, sha).await?,
                    "The branch {branch} already exists on GitHub. Choose another name."
                );
                url = existing(&remote, branch, &head).await?;
                head
            }
        };
        let url = match url {
            Some(url) => url,
            None => create(&remote, open, title, body, &head_sha).await?,
        };
        OpenedPullRequest {
            url,
            branch: branch.clone(),
            base_sha: base.to_owned(),
            head_sha,
            run_id: id.to_owned(),
        }
    } else {
        let (Some(pr), Some(live)) = (opened, live) else {
            anyhow::bail!("This task has no pull request yet. Refresh Changes.");
        };
        ensure!(
            live.state == "OPEN",
            "The pull request is no longer open. Refresh Changes."
        );
        ensure!(
            pr.run_id != id,
            "The pull request already has this version."
        );
        ensure!(
            pr.base_sha == base,
            "This version starts from a different commit than the pull request."
        );
        let head_sha = if live.head_ref_oid == pr.head_sha {
            remote.push(sha, &pr.head_sha, &message, &pr.branch).await?
        } else {
            ensure!(
                remote
                    .has_version(&live.head_ref_oid, &pr.head_sha, sha)
                    .await?,
                "{} was changed on GitHub after the last push. Nothing was pushed.",
                pr.branch
            );
            live.head_ref_oid
        };
        OpenedPullRequest {
            head_sha,
            run_id: id.to_owned(),
            ..pr
        }
    };
    db.save_opened_pull_request(&task_id, &pull_request)
        .with_context(|| {
            format!(
                "Pushed, but could not save the link. Check {} before retrying.",
                pull_request.url
            )
        })?;
    Ok(pull_request.url)
}

async fn existing(remote: &Remote<'_>, branch: &str, head: &str) -> Result<Option<String>> {
    let args = [
        "pr",
        "list",
        "--repo",
        &remote.repo,
        "--head",
        branch,
        "--state",
        "open",
        "--json",
        "url,headRefOid",
    ];
    let message = "Cannot read the pull requests on GitHub. Check access and retry.";
    let list: Vec<Value> = serde_json::from_slice(&remote.gh(&args, None, message).await?)?;
    Ok(list
        .iter()
        .find(|pr| pr["headRefOid"] == head)
        .and_then(|pr| pr["url"].as_str())
        .map(str::to_owned))
}

async fn create(
    remote: &Remote<'_>,
    open: &OpenRequest,
    title: &str,
    body: &str,
    head: &str,
) -> Result<String> {
    let payload = json!({
        "title": title, "body": body, "head": open.branch, "base": open.base, "draft": open.draft,
    });
    let path = format!("repos/{}/pulls", remote.repo);
    let args = [
        "api",
        "--hostname",
        "github.com",
        "--method",
        "POST",
        &path,
        "--input",
        "-",
    ];
    let message = format!(
        "Pushed {}, but GitHub did not open a pull request. Check your access and retry.",
        open.branch
    );
    let response = remote
        .gh(&args, Some(&serde_json::to_vec(&payload)?), &message)
        .await?;
    let response: Value = serde_json::from_slice(&response)
        .context("Unexpected response. Check GitHub before retrying.")?;
    let url = response["html_url"].as_str().unwrap_or_default();
    ensure!(
        matches!(parse_url(url), Some((_, Kind::Pr, _))) && response["head"]["sha"] == head,
        "Unexpected pull request. Check GitHub before retrying."
    );
    Ok(url.to_owned())
}
