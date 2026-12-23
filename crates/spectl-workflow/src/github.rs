//! GitHub references and local checkouts for workflow tasks.
use crate::WorkflowDiagnostic;
use crate::delivery::git;
use crate::pull_request::{run, valid_oid};
use crate::tasks::{Task, diagnostic};
use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use spectl_core::evidence::mask_secrets_and_controls;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use tokio::process::Command;

const COMMENTS: &str = "
query($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    issueOrPullRequest(number: $number) {
      ... on Issue { comments(last: 50) { totalCount nodes { ...remark } } }
      ... on PullRequest {
        comments(last: 50) { totalCount nodes { ...remark } }
        reviews(last: 50) {
          totalCount
          nodes {
            author { login } body createdAt: submittedAt url isMinimized state
            comments(first: 50) {
              totalCount
              nodes { author { login } body createdAt url isMinimized path line originalLine }
            }
          }
        }
      }
    }
  }
}
fragment remark on IssueComment { author { login } body createdAt url isMinimized }";

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) enum Kind {
    #[serde(rename = "github-issue")]
    Issue,
    #[serde(rename = "github-pr")]
    Pr,
}

// Only this small, verified subset travels with a launch and its history.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Source {
    #[serde(rename = "type")]
    pub(crate) kind: Kind,
    pub(crate) url: String,
    pub(crate) title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) base_ref_oid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) head_ref_oid: Option<String>,
}

pub fn is_reference(goal: &str) -> bool {
    parse_url(goal).is_some()
}

fn valid_name(part: &str) -> bool {
    !matches!(part, "" | "." | "..")
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// The HTTPS remote that gh signs in to. The username keeps a local insteadOf rewrite away.
pub(crate) fn remote_url(repo: &str) -> String {
    format!("https://x-access-token@github.com/{repo}.git")
}

pub(crate) fn parse_url(url: &str) -> Option<(&str, Kind, &str)> {
    let path = url
        .trim()
        .strip_prefix("https://github.com/")?
        .split(['?', '#'])
        .next()?;
    let (owner, rest) = path.split_once('/')?;
    let (name, rest) = rest.split_once('/')?;
    if !valid_name(owner) || !valid_name(name) {
        return None;
    }
    let mut parts = rest.split('/');
    let kind = match parts.next()? {
        "issues" => Kind::Issue,
        "pull" => Kind::Pr,
        _ => return None,
    };
    let number = parts.next()?;
    if !number.bytes().all(|b| b.is_ascii_digit()) || number.parse::<u64>().ok()? == 0 {
        return None;
    }
    Some((&path[..owner.len() + 1 + name.len()], kind, number))
}

impl Kind {
    fn url(self, repo: &str, number: &str) -> String {
        let path = match self {
            Kind::Issue => "issues",
            Kind::Pr => "pull",
        };
        format!("https://github.com/{repo}/{path}/{number}")
    }
}

impl Source {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            parse_url(&self.url).is_some_and(
                |(repo, kind, number)| kind == self.kind && self.url == kind.url(repo, number)
            ) && !self.title.trim().is_empty()
                && self.url.len() <= 2048,
            "Invalid GitHub reference."
        );
        Ok(())
    }
}

pub(crate) struct Reference {
    pub source: Source,
    pub details: Value,
    pub instructions: String,
}

pub async fn preview(root: &Path, url: &str) -> Result<Value, WorkflowDiagnostic> {
    let (source, mut preview) = lookup(root, url, &AtomicBool::new(false)).await?;
    preview["source"] = json!(source);
    Ok(preview)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page<T> {
    total_count: usize,
    nodes: Vec<T>,
}

impl<T> Page<T> {
    fn truncated(&self) -> bool {
        self.total_count > self.nodes.len()
    }
}

#[derive(Deserialize)]
struct Discussion {
    comments: Page<Remark>,
    reviews: Option<Page<Remark>>,
}

#[derive(Deserialize)]
struct Author {
    login: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Remark {
    // Deleted accounts have no author.
    author: Option<Author>,
    body: String,
    // A review that has not been submitted has no date.
    created_at: Option<String>,
    url: String,
    is_minimized: bool,
    state: Option<String>,
    path: Option<String>,
    line: Option<u64>,
    original_line: Option<u64>,
    comments: Option<Page<Remark>>,
}

/// The latest comments and reviews of the issue or PR a task is linked to, oldest first.
pub async fn comments(root: &Path, task: &Task, secrets: &[String]) -> anyhow::Result<Value> {
    let source = task.trace.github_source.as_ref();
    let (repo, _, number) = source
        .and_then(|s| parse_url(&s.url))
        .context("This task has no GitHub link.")?;
    let (owner, name) = repo.split_once('/').unwrap();
    let mut gh = Command::new("gh");
    gh.env("GH_PROMPT_DISABLED", "1")
        .args(["api", "--hostname", "github.com", "graphql"])
        .args(["-f", &format!("owner={owner}")])
        .args(["-f", &format!("name={name}")])
        .args(["-F", &format!("number={number}")])
        .args(["-f", &format!("query={COMMENTS}")]);
    let message = "Cannot read GitHub comments. Check access and run gh auth login.";
    let bytes = run(&mut gh, root, &AtomicBool::new(false), None, message)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    let mut response: Value = serde_json::from_slice(&bytes)?;
    let found: Discussion =
        serde_json::from_value(response["data"]["repository"]["issueOrPullRequest"].take())
            .context("GitHub returned incomplete comments.")?;

    let mut truncated = found.comments.truncated();
    let mut remarks = found.comments.nodes;
    if let Some(reviews) = found.reviews {
        truncated |= reviews.truncated();
        remarks.extend(reviews.nodes);
    }
    remarks.retain(|r| r.created_at.is_some());
    remarks.sort_by(|a, b| a.created_at.cmp(&b.created_at));

    let mut comments = Vec::new();
    for mut remark in remarks {
        let inline = remark.comments.take();
        // GitHub wraps every inline comment in a review, usually without a message of its own.
        let wrapper = remark.state.as_deref() == Some("COMMENTED") && remark.body.is_empty();
        let mut thread = if wrapper { vec![] } else { vec![remark] };
        if let Some(inline) = inline {
            truncated |= inline.truncated();
            thread.extend(inline.nodes);
        }
        comments.extend(thread.into_iter().filter(|r| !r.is_minimized).map(|r| {
            json!({
                "author": r.author.map_or("ghost".to_owned(), |a| a.login),
                "body": mask_secrets_and_controls(&r.body.replace("\r\n", "\n"), secrets),
                "createdAt": r.created_at, "url": r.url, "state": r.state,
                "path": r.path, "line": r.line.or(r.original_line),
            })
        }));
    }
    Ok(json!({"comments": comments, "truncated": truncated}))
}

// Read the stored URL before Git applies local insteadOf rewrites.
fn origin(root: &Path) -> Option<String> {
    git(root, &["config", "--local", "--get", "remote.origin.url"]).ok()
}

/// The `owner/name` of the GitHub repository this checkout was cloned from.
pub fn origin_repo(root: &Path) -> Option<String> {
    let origin = origin(root)?;
    let path = [
        "https://github.com/",
        "https://x-access-token@github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ]
    .iter()
    .find_map(|prefix| origin.strip_prefix(prefix))?
    .trim_end_matches('/');
    let repo = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = repo.split_once('/')?;
    (valid_name(owner) && valid_name(name)).then(|| repo.to_owned())
}

fn matches_origin(root: &Path, repo: &str) -> bool {
    let Some(origin) = origin(root) else {
        return false;
    };
    let origin = origin.trim_end_matches('/');
    // A local mirror can also be the configured destination of PR fetches.
    let local = Path::new(origin.strip_prefix("file://").unwrap_or(origin));
    if local.is_absolute() {
        return git(root, &["ls-remote", "--get-url", &remote_url(repo)]).is_ok_and(|url| {
            let path = Path::new(url.strip_prefix("file://").unwrap_or(&url));
            path.is_absolute()
                && matches!((path.canonicalize(), local.canonicalize()), (Ok(a), Ok(b)) if a == b)
        });
    }
    origin_repo(root).is_some_and(|name| name.eq_ignore_ascii_case(repo))
}

pub fn matches_checkout(root: &Path, url: &str) -> bool {
    parse_url(url).is_some_and(|(repo, _, _)| matches_origin(root, repo))
}

pub fn checkout_path(dir: &Path, url: &str) -> anyhow::Result<PathBuf> {
    let (repo, _, _) = parse_url(url).context("Expected a github.com Issue or PR URL.")?;
    let (_, name) = repo.split_once('/').unwrap();
    ensure!(
        !name.eq_ignore_ascii_case(".git"),
        "Invalid repository name."
    );
    if matches_origin(dir, repo) {
        return Ok(Path::new(&git(dir, &["rev-parse", "--show-toplevel"])?).canonicalize()?);
    }

    let target = dir.join(name);
    let matches = |path: &Path| {
        !path.is_symlink() && path.join(".git").exists() && matches_origin(path, repo)
    };
    if matches(&target) {
        return Ok(target.canonicalize()?);
    }
    // A checkout may have been cloned under a different name.
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if matches(&path) {
            return Ok(path);
        }
    }
    ensure!(
        !target.is_symlink() && !target.try_exists()?,
        "{} already exists and is not a checkout of {repo}.",
        target.display()
    );
    Ok(target)
}

pub(crate) fn authenticated_git() -> Command {
    let mut git = Command::new("git");
    git.env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .args([
            "-c",
            "credential.helper=",
            "-c",
            // gh refuses a request for any username other than its own login, and PR fetches use a placeholder.
            "credential.https://github.com.helper=!sed '/^username=/d' | gh auth git-credential",
        ]);
    git
}

pub async fn prepare_checkout(
    dir: &Path,
    url: &str,
    expected: Option<&Path>,
    cancel: &AtomicBool,
) -> anyhow::Result<PathBuf> {
    let target = checkout_path(dir, url)?;
    ensure!(
        expected.is_none_or(|path| path == target),
        "The GitHub checkout changed. Refresh the preview."
    );
    let (repo, _, _) = parse_url(url).unwrap();
    if !target.try_exists()? {
        run(
            authenticated_git()
                .args([
                    "clone",
                    "--origin",
                    "origin",
                    "--no-recurse-submodules",
                    "--",
                ])
                .arg(format!("https://github.com/{repo}.git"))
                .arg(&target),
            dir,
            cancel,
            None,
            "Cannot clone this GitHub repository. Check repository access and retry.",
        )
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    }
    ensure!(
        !target.is_symlink() && matches_origin(&target, repo),
        "The checkout does not match {repo}."
    );
    crate::delivery::head(&target)?;
    Ok(target)
}

pub(crate) async fn resolve(
    root: &Path,
    expected: Option<&Source>,
    goal: &str,
    review: bool,
    cancel: &AtomicBool,
) -> Result<Reference, WorkflowDiagnostic> {
    // Older clients send just the URL in the goal field.
    let url = expected.map_or(goal, |s| &s.url);
    let (source, details) = lookup(root, url, cancel).await?;
    if expected.is_some_and(|preview| *preview != source) {
        return Err(diagnostic(
            "The GitHub title or PR commits changed. Retry to refresh the preview.",
        ));
    }
    if review && let (Some(base), Some(head)) = (&source.base_ref_oid, &source.head_ref_oid) {
        let (repo, _, _) = parse_url(&source.url).unwrap();
        crate::pull_request::fetch(root, repo, &[base.as_str(), head], cancel).await?;
    }
    Ok(Reference {
        instructions: if expected.is_some() && goal != source.url {
            goal.to_owned()
        } else {
            String::new()
        },
        source,
        details,
    })
}

async fn lookup(
    root: &Path,
    url: &str,
    cancel: &AtomicBool,
) -> Result<(Source, Value), WorkflowDiagnostic> {
    let (repo, kind, number) =
        parse_url(url).ok_or_else(|| diagnostic("Expected a github.com Issue or PR URL."))?;
    let mut gh = Command::new("gh");
    let url = kind.url(repo, number);
    match kind {
        // The REST issue response includes a count without downloading the conversation.
        Kind::Issue => gh.args([
            "api", "--hostname", "github.com", &format!("repos/{repo}/issues/{number}"),
        ]),
        Kind::Pr => gh.args([
            "pr", "view", &url, "--json",
            "title,body,author,state,baseRefName,headRefName,baseRefOid,headRefOid,additions,deletions,changedFiles",
        ]),
    };
    let bytes = run(
        gh.env("GH_PROMPT_DISABLED", "1"),
        root,
        cancel,
        None,
        "Cannot read this GitHub link. Check access and run gh auth login.",
    )
    .await?;
    let invalid = || diagnostic("GitHub returned incomplete issue or PR details.");
    let item: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let text = |key: &str| {
        item[key]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(invalid)
    };
    let mut source = Source {
        kind,
        url,
        title: text("title")?.to_owned(),
        base_ref_oid: None,
        head_ref_oid: None,
    };
    // GitHub sends CRLF line endings. Task history would show each one as an escaped control character.
    let body = item["body"].as_str().unwrap_or_default();
    let author = match kind {
        Kind::Issue => &item["user"]["login"],
        Kind::Pr => &item["author"]["login"],
    };
    let mut details = json!({
        "state": text("state")?.to_ascii_lowercase(),
        "author": author,
        "body": body.replace("\r\n", "\n"),
    });
    match kind {
        Kind::Issue => {
            if !item["pull_request"].is_null() {
                return Err(diagnostic("This is a pull request. Paste its /pull/ URL."));
            }
            let labels: Vec<_> = item["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["name"].as_str())
                .collect();
            details["labels"] = json!(labels);
            details["comments"] = json!(item["comments"].as_u64().ok_or_else(invalid)?);
        }
        Kind::Pr => {
            let oid = |key| {
                text(key).and_then(|s| valid_oid(s).then(|| s.to_owned()).ok_or_else(invalid))
            };
            source.base_ref_oid = Some(oid("baseRefOid")?);
            source.head_ref_oid = Some(oid("headRefOid")?);
            for key in ["baseRefName", "headRefName"] {
                details[key] = json!(text(key)?);
            }
            for key in ["additions", "deletions", "changedFiles"] {
                details[key] = json!(item[key].as_u64().ok_or_else(invalid)?);
            }
        }
    }
    Ok((source, details))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn git_signs_in_with_the_gh_account_despite_the_placeholder_username() {
        let temp = tempfile::tempdir().unwrap();
        let gh = temp.path().join("gh");
        // Like gh with a stored login, reject every other username.
        std::fs::write(
            &gh,
            r#"#!/bin/sh
            test "$*" = "auth git-credential get" || exit 1
            user=$(sed -n 's/^username=//p')
            test "${user:-mona}" = mona || exit 1
            printf 'protocol=https\nhost=github.com\nusername=mona\npassword=placeholder\n'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::var("PATH").unwrap();
        let output = run(
            authenticated_git()
                .env("PATH", format!("{}:{path}", temp.path().display()))
                .env("GIT_ASKPASS", "false")
                .args(["credential", "fill"]),
            temp.path(),
            &AtomicBool::new(false),
            Some(b"protocol=https\nhost=github.com\nusername=x-access-token\n\n"),
            "no credential",
        )
        .await
        .unwrap();
        assert!(
            String::from_utf8(output)
                .unwrap()
                .contains("username=mona\n")
        );
    }
}
