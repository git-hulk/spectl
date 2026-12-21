#![cfg(unix)]

use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const WORKFLOW: &str = r#"apiVersion: spectl/v1alpha1
kind: Workflows
defaults:
  runtime: custom
roles:
  researcher:
    command:
      run: |
        case "$(cat)" in *slow*) sleep 30 ;; esac
        echo '{"summary":"Checked existing behavior"}'
  developer:
    model: coder-v1
    writablePaths: ["src/**"]
    command:
      run: |
        request="$(cat)"
        echo "$request" | grep -q '"model":"coder-v1"' || exit 1
        case "$request" in *'"round":1'*) echo first ;; *) echo revised ;; esac > src/data
        echo '{"summary":"Updated data","assumptions":[],"selfVerified":true}'
  reviewer:
    command:
      run: |
        cat >/dev/null
        if grep -q first src/data; then
          echo '{"approved":false,"findings":[{"severity":"P1","title":"Retry","file":"src/data","line":1,"detail":"Revise the change"}],"verificationNote":"Missing fix"}'
        else
          echo '{"approved":true,"findings":[],"verificationNote":"Verified"}'
        fi
workflows:
  feature:
    research:
      roles: [researcher]
      requires: []
    implement:
      roles: [developer]
      requires: [research]
    verify:
      requires: [implement]
      checks:
        - id: exists
          script: { run: "test -s src/data" }
    review:
      requires: [verify]
      roles: [reviewer]
"#;

fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_spectl"));
    cmd.current_dir(root)
        .env("XDG_STATE_HOME", root.parent().unwrap().join("state"))
        .env("XDG_CACHE_HOME", root.parent().unwrap().join("cache"))
        .arg("workflow");
    cmd
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

struct Server {
    child: Child,
    client: Client,
    origin: String,
    token: String,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Server {
    fn new(root: &Path) -> Self {
        let mut child = cli(root).arg("web").stdout(Stdio::piped()).spawn().unwrap();
        let mut url = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut url)
            .unwrap();
        let (origin, token) = url.trim().split_once("/#").unwrap();
        assert!(origin.starts_with("http://127.0.0.1:"));
        Self {
            child,
            client: Client::builder().no_proxy().build().unwrap(),
            origin: origin.to_string(),
            token: token.to_string(),
        }
    }
    async fn request(&self, path: &str, body: Option<&Value>, expected: StatusCode) -> Value {
        let url = format!("{}/api/v1/{path}", self.origin);
        let req = match body {
            Some(data) => self
                .client
                .post(url)
                .header("Origin", &self.origin)
                .header("Idempotency-Key", "test")
                .header("Content-Type", "application/json")
                .body(data.to_string()),
            None => self.client.get(url),
        };
        let response = req.bearer_auth(&self.token).send().await.unwrap();
        let code = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(code, expected, "{text}");
        serde_json::from_str(&text).unwrap()
    }
    async fn get(&self, path: &str) -> Value {
        self.request(path, None, StatusCode::OK).await
    }
    async fn post(&self, path: &str, body: &Value) -> Value {
        self.request(path, Some(body), StatusCode::OK).await
    }
    async fn wait(&self, id: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let task = self.get(&format!("runs/{id}")).await;
                if task["status"]["state"] != "RUNNING" {
                    return task;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap()
    }
}

fn repo(temp: &tempfile::TempDir) -> std::path::PathBuf {
    let root = &temp.path().join("repo");
    fs::create_dir_all(root.join("src")).unwrap();
    git(root, &["init", "-b", "main"]);
    git(root, &["config", "user.name", "test"]);
    git(root, &["config", "user.email", "test@local"]);
    assert!(cli(root).arg("init").output().unwrap().status.success());
    assert!(cli(root).arg("list").output().unwrap().status.success());
    fs::write(root.join("workflows.yaml"), WORKFLOW).unwrap();
    fs::write(root.join("src/data"), "initial\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "initial"]);
    root.clone()
}

#[tokio::test]
async fn web_bundles_colored_runtime_icons_and_markdown() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::new(&repo(&temp));
    for (path, expected) in [
        ("/claude.svg", "#D97757"),
        ("/codex.svg", "#3941FF"),
        ("/", r#"src="/marked.umd.js""#),
        ("/", r#"<aside id="tasks" aria-label="Tasks">"#),
        ("/marked.umd.js", "marked v"),
        ("/licenses.txt", "MarkedJS"),
    ] {
        let response = server
            .client
            .get(format!("{}{path}", server.origin))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        assert!(response.text().await.unwrap().contains(expected), "{path}");
    }
}

#[tokio::test]
async fn shared_history_rework_and_confirmed_delivery() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let base = git(root, &["rev-parse", "HEAD"]);
    let server = Server::new(root);
    let api = format!("{}/api/v1/runs", server.origin);
    assert_eq!(
        server.client.get(&api).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        server
            .client
            .post(&api)
            .bearer_auth(&server.token)
            .header("Origin", "http://example.com")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let ws = server.get("workspace").await;
    assert_eq!(ws["errors"], json!([]));
    let stages = &ws["workflows"][0]["stages"];
    assert_eq!(stages[1]["roles"][0]["model"], "coder-v1");
    assert!(stages[0]["roles"][0].get("model").is_none());
    let launch = json!({"branch":"main","baseSha":base,"workflow":"feature","goal":"Update data","workflowDigest":ws["workflowDigest"]});
    let started = server.post("runs", &launch).await;
    assert_eq!(server.post("runs", &launch).await, started);
    let id = started["runId"].as_str().unwrap();
    let task = server.wait(id).await;
    assert_eq!(
        task["trace"]["models"],
        json!([{"stage":"implement","role":"developer","model":"coder-v1"}])
    );
    assert_eq!(task["delivery"], "pending_review", "{task}");
    assert_eq!(
        task["trace"]["reviews"][0]["excerpts"][0][0],
        json!([1, "first"])
    );
    assert_eq!(
        task["status"]["shards"][0]["rounds"][0]["state"],
        "REJECTED"
    );
    assert_eq!(task["status"]["shards"][0]["rounds"][1]["state"], "PASSED");
    let status = cli(root)
        .args(["status", "--id", id, "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&status.stdout).unwrap(),
        task["status"]
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    drop(server);
    let server = Server::new(root);
    let changes = server.get(&format!("runs/{id}/changes")).await;
    assert!(changes["patch"].as_str().unwrap().contains("+revised"));
    let sha = task["candidateSha"].as_str().unwrap();
    let reference = format!("refs/spectl/candidates/{id}");
    let expected = json!({"branch":"main","baseSha":base,"candidateSha":sha});
    let land = format!("runs/{id}/landings");
    fs::write(root.join("local"), "keep").unwrap();
    server
        .request(&land, Some(&expected), StatusCode::CONFLICT)
        .await;
    fs::remove_file(root.join("local")).unwrap();
    git(root, &["switch", "-c", "other"]);
    server
        .request(&land, Some(&expected), StatusCode::CONFLICT)
        .await;
    git(root, &["switch", "main"]);
    git(root, &["update-ref", &reference, &base, sha]);
    server
        .request(&land, Some(&expected), StatusCode::CONFLICT)
        .await;
    git(root, &["update-ref", &reference, sha, &base]);
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    assert_eq!(server.post(&land, &expected).await["delivery"], "landed");
    assert_eq!(server.post(&land, &expected).await["delivery"], "landed");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), sha);
    assert!(git(root, &["for-each-ref", "refs/spectl/candidates"]).is_empty());
}

#[tokio::test]
async fn web_cancels_cli_run_without_delivering_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let base = git(root, &["rev-parse", "HEAD"]);
    let server = Server::new(root);
    let mut child = cli(root)
        .args(["run", "--type", "feature", "--goal", "slow"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let active = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let latest = server.get("runs").await;
            if latest[0]["source"] == "cli" {
                break latest[0]["runId"].as_str().unwrap().to_string();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    server
        .post(&format!("runs/{active}/cancellations"), &json!({}))
        .await;
    assert_eq!(server.wait(&active).await["status"]["state"], "CANCELLED");
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn read_only_status_then_import_legacy_history_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = &temp.path().join("repo");
    fs::create_dir(root).unwrap();
    let cache = spectl_workflow::workflow_cache_root(root).unwrap();
    let dir = temp
        .path()
        .join("cache/spectl/workflows")
        .join(cache.file_name().unwrap())
        .join("wf-old");
    fs::create_dir_all(&dir).unwrap();
    let old = json!({
        "apiVersion":"spectl/v1alpha1","kind":"WorkflowStatus","runId":"wf-old",
        "workflowType":"test","goal":"Legacy task","state":"PASSED",
        "startedAt":"2025-01-12T08:35:00Z","elapsedMs":3000,
        "baseGitSha":"unknown","baselineManifestDigest":"unknown",
        "stages":[],"shards":[],"diagnostics":[],"exitCode":0
    });
    let path = dir.join("status.json");
    fs::write(&path, old.to_string()).unwrap();
    let offline = cli(root)
        .args(["status", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&offline.stdout).unwrap(),
        old
    );
    assert!(!temp.path().join("state").exists());
    let server = Server::new(root);
    let item = server.get("runs/wf-old").await;
    assert_eq!(item["source"], "legacy");
    assert!(item["trace"]["models"].is_null());
    assert_eq!(item["delivery"], "unavailable");
    assert_eq!(item["status"], old);
    assert_eq!(fs::read_to_string(&path).unwrap(), old.to_string());
    drop(server);
    fs::remove_file(path).unwrap();
    let server = Server::new(root);
    assert_eq!(server.get("runs/wf-old").await, item);
}

#[test]
fn workflow_must_match_the_base_before_agents_start() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let local = format!("{WORKFLOW}\n# local edit\n");
    fs::write(root.join("workflows.yaml"), &local).unwrap();
    for expected in ["differs", "missing"] {
        if expected == "missing" {
            git(root, &["rm", "--cached", "--", "workflows.yaml"]);
            git(
                root,
                &["commit", "-m", "Remove workflow from test baseline"],
            );
        }
        let output = cli(root)
            .args([
                "run",
                "--type",
                "feature",
                "--goal",
                "Update data",
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let status: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(status["shards"], json!([]), "{status}");
        assert!(
            status["stages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s["state"] == "PENDING")
        );
        assert_eq!(status["diagnostics"].as_array().unwrap().len(), 1);
        let error = &status["diagnostics"][0];
        assert_eq!(error["code"], "GUARDRAIL_VIOLATION");
        assert_eq!(error["file"], "workflows.yaml");
        let message = error["message"].as_str().unwrap();
        assert!(
            message.contains(expected) && message.contains("base commit"),
            "{message}"
        );
        assert_eq!(
            fs::read_to_string(root.join("workflows.yaml")).unwrap(),
            local
        );
    }
}

#[tokio::test]
async fn guardrail_failure_rejects_the_active_shard() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let workflow = WORKFLOW.replace(
        "request=\"$(cat)\"",
        "request=\"$(cat)\"\n        rm workflows.yaml",
    );
    fs::write(root.join("workflows.yaml"), &workflow).unwrap();
    git(root, &["commit", "-am", "Test a protected file deletion"]);
    let server = Server::new(root);
    let ws = server.get("workspace").await;
    let launch = json!({"branch":"main","baseSha":ws["baseSha"],"workflow":"feature",
        "goal":"Update data","workflowDigest":ws["workflowDigest"]});
    let run = server.post("runs", &launch).await;
    let task = server.wait(run["runId"].as_str().unwrap()).await;
    let status = &task["status"];
    assert_eq!(status["state"], "ERROR");
    assert_eq!(status["shards"][0]["state"], "REJECTED");
    assert_eq!(status["stages"][1]["roles"][0]["state"], "REJECTED");
    assert_eq!(status["diagnostics"].as_array().unwrap().len(), 1);
    let error = &status["diagnostics"][0];
    assert_eq!(error["code"], "GUARDRAIL_VIOLATION");
    assert_eq!(error["file"], "workflows.yaml");
    assert!(!error["message"].as_str().unwrap().contains("No agents ran"));
    assert_eq!(
        fs::read_to_string(root.join("workflows.yaml")).unwrap(),
        workflow
    );
}

#[test]
fn claude_review_uses_a_validated_structured_verdict() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let workflow = WORKFLOW
        .replace(
            "  reviewer:\n",
            "  design: { runtime: claude }\n  reviewer:\n",
        )
        .replace("roles: [reviewer]", "roles: [design]")
        .replace("defaults:\n", "defaults:\n  maxRounds: 1\n");
    fs::write(root.join("workflows.yaml"), workflow).unwrap();
    git(root, &["commit", "-am", "Use Claude for review"]);

    let claude = temp.path().join("claude");
    fs::write(
        &claude,
        r#"#!/bin/sh
cat >/dev/null
while [ "$#" -gt 0 ]; do
  if [ "$1" = --json-schema ]; then
    printf '%s' "$2" > "$0.schema"
    cat "$0.json"
    exit 0
  fi
  shift
done
echo '{"type":"result","result":"I finished the read-only review."}'
"#,
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |verdict: Value| {
        let event = json!({
            "type": "result", "result": "I've finished the read-only review.",
            "structured_output": verdict
        });
        fs::write(claude.with_extension("json"), event.to_string()).unwrap();
        cli(root)
            .env("PATH", format!("{}:/usr/bin:/bin", temp.path().display()))
            .args([
                "run",
                "--type",
                "feature",
                "--goal",
                "Update data",
                "--format",
                "json",
            ])
            .output()
            .unwrap()
    };

    let invalid = run(json!({"approved": true, "findings": []}));
    let status: Value = serde_json::from_slice(&invalid.stdout).unwrap();
    assert_eq!(status["diagnostics"][0]["code"], "AGENT_OUTPUT_INVALID");
    let rejected = run(json!({
        "approved": false, "verificationNote": "Missing update",
        "findings": [{"severity":"P1","file":"src/data","title":"Missing","detail":"Update data"}]
    }));
    let status: Value = serde_json::from_slice(&rejected.stdout).unwrap();
    assert_eq!(status["state"], "FAST_FAIL");
    let verdict = json!({"approved": true, "findings": [], "verificationNote": "Checked"});
    let valid = run(verdict.clone());
    assert!(
        valid.status.success(),
        "{}",
        String::from_utf8_lossy(&valid.stdout)
    );
    let schema: Value =
        serde_json::from_slice(&fs::read(claude.with_extension("schema")).unwrap()).unwrap();
    assert!(schema.get("$schema").is_none());
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&verdict));
    assert!(!validator.is_valid(&json!({"summary": "not a verdict"})));
}
