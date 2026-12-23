//! Check out a GitHub PR and submit a confirmed review against that exact revision.
use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use crate::github::{Kind, Source, authenticated_git, parse_url, remote_url};
use crate::tasks::{TaskDb, diagnostic};
use crate::verify::{kill_pg, wait_until_cancelled};
use crate::{ReviewFinding, ReviewSeverity, WorkflowRunState};
use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullRequest {
    #[serde(default)]
    url: String,
    pub base_ref_oid: String,
    pub head_ref_oid: String,
    #[serde(default, skip_serializing)]
    pub state: String,
    #[serde(default)]
    reviews: Vec<PublishedReview>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum Event {
    Comment,
    Approve,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PublishedReview {
    id: u64,
    event: Event,
    findings: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ReviewRequest {
    revision: i64,
    head_ref_oid: String,
    event: Event,
    body: String,
    findings: Vec<Selection>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    index: usize,
    // Only findings matched to a rendered diff row have an inline location.
    inline: Option<Anchor>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Anchor {
    path: String,
    side: String,
}

fn target(goal: &str) -> Result<Option<(&str, &str)>, WorkflowDiagnostic> {
    match parse_url(goal) {
        Some((repo, Kind::Pr, number)) => Ok(Some((repo, number))),
        None if goal
            .trim()
            .strip_prefix("https://github.com/")
            .is_some_and(|path| path.split(['?', '#']).next().unwrap().contains("/pull/")) =>
        {
            Err(diagnostic(
                "Expected https://github.com/OWNER/REPO/pull/NUMBER.",
            ))
        }
        _ => Ok(None),
    }
}

pub(crate) fn valid_oid(oid: &str) -> bool {
    oid.len() == 40 && oid.bytes().all(|c| c.is_ascii_hexdigit())
}

pub(crate) async fn lookup(
    worktree: &Path,
    url: String,
    cancel: &AtomicBool,
) -> Result<PullRequest, WorkflowDiagnostic> {
    let metadata = run(
        Command::new("gh")
            .args(["pr", "view", &url, "--json", "baseRefOid,headRefOid,state"])
            .env("GH_PROMPT_DISABLED", "1"),
        worktree,
        cancel,
        None,
        "Cannot read the GitHub PR. Check the URL, install gh and run gh auth login.",
    )
    .await?;
    let mut pr: PullRequest = serde_json::from_slice(&metadata)
        .map_err(|_| diagnostic("gh did not return the PR base and head commits."))?;
    for oid in [&pr.base_ref_oid, &pr.head_ref_oid] {
        if !valid_oid(oid) {
            return Err(diagnostic("gh returned an invalid PR commit ID."));
        }
    }

    pr.url = url;
    Ok(pr)
}

pub(crate) async fn fetch(
    worktree: &Path,
    repo: &str,
    commits: &[&str],
    cancel: &AtomicBool,
) -> Result<(), WorkflowDiagnostic> {
    // Use gh over HTTPS even when plain github.com URLs are rewritten to SSH.
    // Fetch objects only, even for fork heads. Never move a shared ref or overwrite FETCH_HEAD.
    run(
        authenticated_git()
            .args([
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-recurse-submodules",
                "--refmap=",
                &remote_url(repo),
            ])
            .args(commits),
        worktree,
        cancel,
        None,
        "Cannot fetch commits from GitHub. Check repository access and retry.",
    )
    .await
    .map(|_| ())
}

pub(crate) async fn checkout(
    worktree: &Path,
    goal: &str,
    source: Option<&Source>,
    cancel: &AtomicBool,
) -> Result<Option<PullRequest>, WorkflowDiagnostic> {
    let Some((repo, number)) = target(source.map_or(goal, |s| &s.url))? else {
        return Ok(None);
    };
    let url = format!("https://github.com/{repo}/pull/{number}");
    let pr = if let Some(source) = source {
        // The workbench fetched these exact objects before reserving the task.
        PullRequest {
            url,
            base_ref_oid: source.base_ref_oid.clone().unwrap(),
            head_ref_oid: source.head_ref_oid.clone().unwrap(),
            state: String::new(),
            reviews: Vec::new(),
        }
    } else {
        let pr = lookup(worktree, url, cancel).await?;
        let commits = [pr.base_ref_oid.as_str(), &pr.head_ref_oid];
        fetch(worktree, repo, &commits, cancel).await?;
        pr
    };

    run(
        Command::new("git").args([
            "switch",
            "--detach",
            "--no-recurse-submodules",
            &pr.head_ref_oid,
        ]),
        worktree,
        cancel,
        None,
        "Cannot check out the PR head in the isolated worktree.",
    )
    .await?;
    Ok(Some(pr))
}

pub fn review_label(severity: ReviewSeverity) -> &'static str {
    match severity {
        ReviewSeverity::P0 => "🔴 *P0* | 🚨 *Critical issue*",
        ReviewSeverity::P1 => "🟠 *P1* | ⚠️ *Potential issue*",
        ReviewSeverity::P2 => "🟡 *P2* | ⚠️ *Potential issue*",
        ReviewSeverity::P3 => "🔵 *P3* | 💡 *Suggestion*",
    }
}

pub const FIX_SUMMARY: &str = "🛠️ Suggested fix";

fn review_comment(f: &ReviewFinding, severity: ReviewSeverity) -> String {
    let mut text = format!(
        "{}\n\n**{}**\n\n{}",
        review_label(severity),
        f.title,
        f.detail
    );
    if let Some(fix) = &f.suggested_fix {
        text.push_str(&format!(
            "\n\n<details>\n<summary>{FIX_SUMMARY}</summary>\n\n{fix}\n\n</details>"
        ));
    }
    text
}

fn review_payload(
    trace: &crate::status::Trace,
    pr: &PullRequest,
    request: &ReviewRequest,
    patch: Option<&str>,
) -> anyhow::Result<(Vec<u8>, Vec<usize>)> {
    if request.event == Event::Approve {
        ensure!(
            request.findings.is_empty(),
            "Post comments separately from approval."
        );
        ensure!(
            !pr.reviews.iter().any(|r| r.event == Event::Approve),
            "Already approved."
        );
    }

    let groups = trace.finding_groups();
    let mut selected = Vec::new();
    let mut comments = Vec::new();
    let mut body = request.body.trim().to_owned();
    for item in &request.findings {
        let group = groups
            .iter()
            .find(|g| g.shard == "branch" && g.round == 1 && g.index == item.index)
            .context("Unknown or duplicate review finding. Reopen the review.")?;
        ensure!(
            !selected.contains(&item.index)
                && !pr
                    .reviews
                    .iter()
                    .any(|r| r.findings.iter().any(|i| group.members.contains(i))),
            "This finding was already selected or posted."
        );
        selected.push(item.index);
        let f = group.finding;
        let text = review_comment(f, group.severity);
        if let Some(anchor) = &item.inline {
            let line = f.line.context("Missing inline review line.")?;
            let path = f.file.strip_prefix("./").unwrap_or(&f.file);
            // GitHub addresses both sides of a rename by the destination path.
            let renamed = anchor.side == "LEFT"
                && patch.is_some_and(|diff| {
                    diff.contains(&format!(
                        "\nrename from {path}\nrename to {}\n",
                        anchor.path
                    ))
                });
            ensure!(
                matches!(anchor.side.as_str(), "LEFT" | "RIGHT")
                    && f.side.as_ref().is_none_or(|s| s == &anchor.side)
                    && !anchor.path.is_empty()
                    && (anchor.path == path || renamed),
                "Invalid diff location."
            );
            comments
                .push(json!({"path":anchor.path, "line":line, "side":anchor.side, "body":text}));
        } else {
            let line = f.line.map(|n| format!(":{n}")).unwrap_or_default();
            body.push_str(&format!("\n\n`{}{line}`\n\n{text}", f.file));
        }
    }
    if request.event == Event::Comment && body.is_empty() {
        ensure!(!comments.is_empty(), "Write a comment or select a finding.");
        body = "See inline comments.".into();
    }
    let mut payload = json!({"commit_id":pr.head_ref_oid, "event":request.event});
    if !body.is_empty() {
        payload["body"] = json!(body.trim());
    }
    if !comments.is_empty() {
        payload["comments"] = json!(comments);
    }
    Ok((serde_json::to_vec(&payload)?, selected))
}

pub async fn submit_review(
    root: &Path,
    db: &TaskDb,
    id: &str,
    request: ReviewRequest,
) -> anyhow::Result<u64> {
    // Serialize submissions across workbench processes without a database transaction over HTTP.
    let _lock = db.review_lock(id)?;
    let task = db.get(id)?.context("Task not found.")?;
    let pr = task
        .trace
        .pull_request
        .as_ref()
        .context("No reviewed GitHub PR.")?;
    ensure!(
        task.host_state == "finished"
            && matches!(
                task.status.state,
                WorkflowRunState::Passed | WorkflowRunState::FastFail
            )
            && task.revision == request.revision
            && pr.head_ref_oid == request.head_ref_oid,
        "The review is incomplete or has changed. Reopen it before submitting."
    );
    let (repo, number) = target(
        task.trace
            .github_source
            .as_ref()
            .map_or(&task.status.goal, |s| &s.url),
    )
    .map_err(|e| anyhow::anyhow!(e.message))?
    .context("Expected a GitHub PR URL.")?;
    ensure!(
        pr.url == format!("https://github.com/{repo}/pull/{number}"),
        "PR target changed."
    );
    let patch = if request.findings.iter().any(|item| item.inline.is_some()) {
        Some(
            db.review_patch(id, "branch", 1)?
                .context("Reviewed diff unavailable.")?,
        )
    } else {
        None
    };
    let (payload, selected) = review_payload(&task.trace, pr, &request, patch.as_deref())?;
    let cancel = AtomicBool::new(false);
    let live = lookup(root, pr.url.clone(), &cancel)
        .await
        .map_err(|e| anyhow::anyhow!(e.message))?;
    ensure!(live.state == "OPEN", "The pull request is no longer open.");
    ensure!(
        live.base_ref_oid == pr.base_ref_oid && live.head_ref_oid == pr.head_ref_oid,
        "The PR base or head changed. Run a fresh review before submitting."
    );
    let response = run(
        Command::new("gh")
            .args([
                "api",
                "--hostname",
                "github.com",
                "--method",
                "POST",
                &format!("repos/{repo}/pulls/{number}/reviews"),
                "--input",
                "-",
            ])
            .env("GH_PROMPT_DISABLED", "1"),
        root,
        &cancel,
        Some(&payload),
        "GitHub review submission failed. Check the PR, permissions and line locations before retrying.",
    )
    .await
    .map_err(|e| anyhow::anyhow!(e.message))?;
    let response: serde_json::Value = serde_json::from_slice(&response)
        .context("Unexpected response. Check the PR before retrying.")?;
    let expected = match request.event {
        Event::Approve => "APPROVED",
        Event::Comment => "COMMENTED",
    };
    ensure!(
        response["commit_id"] == pr.head_ref_oid && response["state"] == expected,
        "Unexpected review state or commit. Check GitHub before retrying."
    );
    let review_id = response["id"]
        .as_u64()
        .context("Review not confirmed. Check GitHub before retrying.")?;
    let receipt = PublishedReview {
        id: review_id,
        event: request.event,
        findings: selected,
    };
    db.save_pr_review(id, task.revision, &receipt).context(
        "Posted to GitHub but could not save the link. Check the PR before posting again.",
    )?;
    Ok(review_id)
}

pub(crate) async fn run(
    command: &mut Command,
    worktree: &Path,
    cancel: &AtomicBool,
    input: Option<&[u8]>,
    message: &str,
) -> Result<Vec<u8>, WorkflowDiagnostic> {
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command
        .current_dir(worktree)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| diagnostic(format!("{message} ({e})")))?;
    let pid = child.id();
    tokio::select! {
        result = async {
            if let Some(bytes) = input {
                child.stdin.take().unwrap().write_all(bytes).await?;
            }
            child.wait_with_output().await
        } => {
            let output = result.map_err(|e| diagnostic(format!("{message} ({e})")))?;
            if !output.status.success() {
                return Err(diagnostic(message));
            }
            Ok(output.stdout)
        }
        _ = wait_until_cancelled(cancel) => {
            kill_pg(pid);
            Err(WorkflowDiagnostic::new(WorkflowDiagnosticCode::Cancelled, "GitHub operation cancelled."))
        }
        _ = tokio::time::sleep(Duration::from_secs(120)) => {
            kill_pg(pid);
            Err(diagnostic(format!("Timed out. {message}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_review_cannot_repost_another_reviewers_finding() {
        let trace = serde_json::from_value(json!({"reviews":[
            {"role":"design","shard":"branch","round":1,"excerpts":[],
             "verdict":{"approved":false,"verificationNote":"Checked","findings":[
                {"severity":"P2","file":"./parser/format.go","line":2863,
                 "title":"Formatting UPDATE ... IN PARTITION ID 'x' drops the ID keyword",
                 "detail":"The formatter drops the ID keyword and targets a different partition."}
             ]}},
            {"role":"correctness","shard":"branch","round":1,"excerpts":[],
             "verdict":{"approved":true,"verificationNote":"Checked","findings":[
                {"severity":"P3","file":"parser/format.go","line":2866,"side":"RIGHT",
                 "title":"Formatting UPDATE ... IN PARTITION ID drops ID and changes the target partition",
                 "detail":"The formatter drops the ID keyword and can update a different partition.",
                 "suggestedFix":"Write ID before the value."},
                {"severity":"P3","file":"parser/format.go","line":2866,
                 "title":"Incorrect whitespace","detail":"Indent the next clause."}
             ]}}
        ]})).unwrap();
        let mut pr: PullRequest = serde_json::from_value(json!({
            "headRefOid":"head","baseRefOid":"base",
            "reviews":[{"id":42,"event":"COMMENT","findings":[0]}]
        }))
        .unwrap();
        let mut request: ReviewRequest = serde_json::from_value(json!({
            "revision":1,"headRefOid":"head","event":"COMMENT","body":"","findings":[{"index":1}]
        }))
        .unwrap();
        assert!(review_payload(&trace, &pr, &request, None).is_err());
        pr.reviews.clear();
        request.findings.push(Selection {
            index: 2,
            inline: None,
        });
        let (bytes, _) = review_payload(&trace, &pr, &request, None).unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let body = payload["body"].as_str().unwrap();
        assert!(body.contains("*P2*") && body.contains("Write ID before the value."));
        assert!(body.contains("Incorrect whitespace"));
        request.findings.push(Selection {
            index: 0,
            inline: None,
        });
        assert!(review_payload(&trace, &pr, &request, None).is_err());
    }

    #[test]
    fn github_review_formats_inline_and_summary_findings() {
        let trace = serde_json::from_value(json!({"reviews":[{
            "role":"design", "shard":"branch", "round":1, "excerpts":[],
            "verdict":{"approved":false,"verificationNote":"Checked","findings":[
                {"severity":"P2","file":"src/data","line":2,"title":"Missing `ID`",
                 "detail":"Formatting loses the keyword.","suggestedFix":"Write `ID`.\n\nAdd a test."},
                {"severity":"P3","file":"src/data","title":"Naming","detail":"Use a clearer name."}
            ]}
        }]})).unwrap();
        let pr = serde_json::from_value(json!({"headRefOid":"head","baseRefOid":"base"})).unwrap();
        let request = serde_json::from_value(json!({
            "revision":1,"headRefOid":"head","event":"COMMENT","body":"",
            "findings":[{"index":0,"inline":{"path":"src/data","side":"RIGHT"}},{"index":1}]
        }))
        .unwrap();
        let (bytes, selected) = review_payload(&trace, &pr, &request, None).unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(selected, [0, 1]);
        assert_eq!(
            payload["comments"][0]["body"],
            concat!(
                "🟡 *P2* | ⚠️ *Potential issue*\n\n**Missing `ID`**\n\nFormatting loses the keyword.",
                "\n\n<details>\n<summary>🛠️ Suggested fix</summary>\n\nWrite `ID`.\n\nAdd a test.\n\n</details>"
            )
        );
        assert_eq!(
            payload["body"],
            "`src/data`\n\n🔵 *P3* | 💡 *Suggestion*\n\n**Naming**\n\nUse a clearer name."
        );
    }
}
