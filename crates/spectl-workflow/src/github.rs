//! GitHub references attached to workbench tasks.
use crate::WorkflowDiagnostic;
use crate::pull_request::{run, valid_oid};
use crate::tasks::diagnostic;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use tokio::process::Command;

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

pub(crate) fn parse_url(url: &str) -> Option<(&str, Kind, &str)> {
    let path = url
        .trim()
        .strip_prefix("https://github.com/")?
        .split(['?', '#'])
        .next()?;
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let name = parts.next()?;
    for part in [owner, name] {
        if matches!(part, "" | "." | "..")
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return None;
        }
    }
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
    pub body: String,
    pub instructions: String,
}

pub async fn preview(root: &Path, url: &str) -> Result<Value, WorkflowDiagnostic> {
    let (source, _, mut preview) = lookup(root, url, &AtomicBool::new(false)).await?;
    preview["source"] = json!(source);
    Ok(preview)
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
    let (source, body, _) = lookup(root, url, cancel).await?;
    if expected.is_some_and(|preview| *preview != source) {
        return Err(diagnostic(
            "The GitHub title or PR commits changed. Retry to refresh the preview.",
        ));
    }
    if review && let (Some(base), Some(head)) = (&source.base_ref_oid, &source.head_ref_oid) {
        let (repo, _, _) = parse_url(&source.url).unwrap();
        crate::pull_request::fetch(root, repo, base, head, cancel).await?;
    }
    Ok(Reference {
        instructions: if expected.is_some() && goal != source.url {
            goal.to_owned()
        } else {
            String::new()
        },
        source,
        body,
    })
}

async fn lookup(
    root: &Path,
    url: &str,
    cancel: &AtomicBool,
) -> Result<(Source, String, Value), WorkflowDiagnostic> {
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
            "title,body,state,baseRefName,headRefName,baseRefOid,headRefOid,additions,deletions,changedFiles",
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
    let mut metadata = json!({"state":text("state")?.to_ascii_lowercase()});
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
            metadata["labels"] = json!(labels);
            metadata["comments"] = json!(item["comments"].as_u64().ok_or_else(invalid)?);
        }
        Kind::Pr => {
            let oid = |key| {
                text(key).and_then(|s| valid_oid(s).then(|| s.to_owned()).ok_or_else(invalid))
            };
            source.base_ref_oid = Some(oid("baseRefOid")?);
            source.head_ref_oid = Some(oid("headRefOid")?);
            for key in ["baseRefName", "headRefName"] {
                metadata[key] = json!(text(key)?);
            }
            for key in ["additions", "deletions", "changedFiles"] {
                metadata[key] = json!(item[key].as_u64().ok_or_else(invalid)?);
            }
        }
    }
    let body = item["body"].as_str().unwrap_or_default().to_owned();
    Ok((source, body, metadata))
}
