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
        case "$(cat)" in
          *slow*)
            echo "Reading files $OPENAI_API_KEY" >&2
            printf '{"summary":"Started'
            sleep 30
            echo ' and done"}'
            exit 0 ;;
        esac
        echo '{"summary":"Checked **existing** behavior","citations":["src/data"],"constraints":["Keep the format"]}'
  developer:
    model: coder-v1
    writablePaths: ["src/**"]
    command:
      run: |
        request="$(cat)"
        echo "$request" | grep -q '"model":"coder-v1"' || exit 1
        case "$request" in *'"round":1'*) echo first ;; *) echo revised ;; esac > src/data
        printf '{"summary":"Updated data","assumptions":["%s"],"selfVerified":true}' "$(cat src/data)"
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
async fn fixes_requires_reproduction_before_research_and_implementation() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    assert!(
        cli(root)
            .args(["init", "--force"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let path = root.join("workflows.yaml");
    let mut workflow = spectl_core::loader::load_document_file(&path, "workflows.yaml")
        .unwrap()
        .to_serde_json();
    let fixes = &workflow["workflows"]["fixes"];
    assert_eq!(fixes["reproduce"]["requires"], json!([]));
    assert_eq!(fixes["research"]["requires"], json!(["reproduce"]));
    assert_eq!(fixes["implement"]["requires"], json!(["research"]));
    assert_eq!(fixes["verify"]["requires"], json!(["implement"]));
    assert_eq!(fixes.as_object().unwrap().len(), 4);

    workflow["roles"]["codebase"]["command"] = json!({"run": r#"
        grep -q 'Observed stale data' && echo '{"summary":"Missing update"}'
    "#});
    workflow["roles"]["backend"]["command"] = json!({"run": r#"
        request=$(cat)
        echo "$request" | grep -q 'Observed stale data' || exit 1
        echo "$request" | grep -q 'Missing update' || exit 1
        echo "$request" | grep -q '"regressionScript":' || exit 1
        echo fixed > src/data
        if echo "$request" | grep -q '"round":1'; then
          echo '{"summary":"Only fixed data","assumptions":[],"selfVerified":true}'
          exit 0
        fi
        echo "$request" | grep -q 'regressionTests' || exit 1
        if echo "$request" | grep -q '"round":3'; then
          echo 'test_fresh_data() { grep -qx fixed src/data; }' > src/test_data.sh
          if echo "$request" | grep -q always_green; then
            echo 'test_fresh_data() { true; }' > src/test_data.sh
          elif echo "$request" | grep -q still_red; then
            echo 'test_fresh_data() { false; }' > src/test_data.sh
          elif echo "$request" | grep -q setup_failure; then
            echo 'echo "test_fresh_data failed to compile"; exit 1' > src/test_data.sh
          fi
          echo 'if test_fresh_data; then echo "test_fresh_data passed"; else echo "test_fresh_data stale"; exit 1; fi' >> src/test_data.sh
          git add src/test_data.sh
        fi
        echo '{"summary":"Updated data","assumptions":[],"selfVerified":true,"regressionTests":[{"file":"src/test_data.sh","name":"test_fresh_data","command":"sh src/test_data.sh","failure":"test_fresh_data stale","success":"test_fresh_data passed"}]}'
    "#});
    workflow["defaults"]["maxRounds"] = json!(3);
    workflow["workflows"]["fixes"]["verify"]["checks"][0]["script"]["run"] =
        json!("test -s src/data");
    let mut run = |reply: Value| {
        workflow["roles"]["reproducer"]["command"] =
            json!({"run": format!("grep -q initial src/data && echo '{reply}'")});
        fs::write(&path, workflow.to_string()).unwrap();
        git(root, &["commit", "-am", "Set reproduction result"]);
        let output = cli(root)
            .env("PATH", "/usr/bin:/bin")
            .args([
                "run",
                "--type",
                "fixes",
                "--goal",
                "Fix stale data",
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        let status: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json!(output.status.code()), status["exitCode"]);
        status
    };

    let missing = run(json!({"summary":"Observed stale data"}));
    let invalid = run(json!({"summary":"Observed stale data","reproduced":"true"}));
    let no_script = run(json!({"summary":"Observed stale data","reproduced":true}));
    for error in [&missing, &invalid, &no_script] {
        assert_eq!(error["state"], "ERROR", "{error}");
        assert_eq!(error["diagnostics"][0]["code"], "AGENT_OUTPUT_INVALID");
    }
    let failed = run(json!({"summary":"Data is fresh","reproduced":false}));
    assert_eq!(failed["state"], "FAST_FAIL", "{failed}");
    assert_eq!(failed["exitCode"], 1);
    assert_eq!(failed["diagnostics"][0]["code"], "NOT_REPRODUCED");
    assert_eq!(failed["stages"][0]["state"], "FAST_FAIL");
    assert_eq!(failed["stages"][0]["roles"][0]["note"], "Data is fresh");
    for stopped in [&missing, &invalid, &no_script, &failed] {
        for stage in &stopped["stages"].as_array().unwrap()[1..] {
            assert_eq!(stage["state"], "PENDING");
        }
        assert_eq!(stopped["shards"], json!([]));
        assert!(stopped.get("integratedVerify").is_none());
    }
    let id = failed["runId"].as_str().unwrap();
    let task = Server::new(root).get(&format!("runs/{id}")).await;
    let activities = task["trace"]["activities"].as_array().unwrap();
    assert_eq!(activities.len(), 1);
    assert_eq!(activities[0]["stage"], "reproduce");
    assert_eq!(activities[0]["passed"], false);
    assert_eq!(activities[0]["response"]["reproduced"], false);

    let mut replay = |script: &str| {
        run(json!({
            "summary":"Observed stale data", "reproduced":true, "regressionScript":script
        }))
    };
    let not_reproduced = replay("true");
    assert_eq!(not_reproduced["diagnostics"][0]["code"], "NOT_REPRODUCED");
    assert_eq!(not_reproduced["stages"][1]["state"], "PENDING");

    let still_broken = replay("grep -q expected src/data");
    assert_eq!(still_broken["state"], "FAST_FAIL", "{still_broken}");
    assert!(
        still_broken["shards"][0]["rounds"][2]["blockingFindings"][0]
            .as_str()
            .unwrap()
            .contains("reproduction")
    );
    assert_eq!(
        fs::read_to_string(root.join("src/data")).unwrap(),
        "initial\n"
    );

    let broken_script = replay("if grep -q initial src/data; then exit 1; fi; exit 2");
    assert_eq!(broken_script["state"], "ERROR", "{broken_script}");
    assert_eq!(
        broken_script["diagnostics"][0]["code"],
        "PROFILE_HOOK_FAILED"
    );

    let ineffective = replay("grep -q fixed src/data # always_green");
    assert_eq!(ineffective["state"], "FAST_FAIL", "{ineffective}");
    assert!(
        ineffective["shards"][0]["rounds"][2]["blockingFindings"][0]
            .as_str()
            .unwrap()
            .contains("passed before")
    );
    let broken_test = replay("grep -q fixed src/data # setup_failure");
    assert_eq!(broken_test["state"], "ERROR", "{broken_test}");
    assert_eq!(broken_test["diagnostics"][0]["code"], "PROFILE_HOOK_FAILED");
    let still_red = replay("grep -q fixed src/data # still_red");
    assert_eq!(still_red["state"], "FAST_FAIL", "{still_red}");
    assert!(
        still_red["shards"][0]["rounds"][2]["blockingFindings"][0]
            .as_str()
            .unwrap()
            .contains("still fails")
    );
    assert!(!root.join("src/test_data.sh").exists());
    let status = replay("grep -q fixed src/data");
    assert_eq!(status["state"], "PASSED", "{status}");
    assert_eq!(status["integratedVerify"]["passed"], true);
    let rounds = &status["shards"][0]["rounds"];
    for round in [&rounds[0], &rounds[1]] {
        assert_eq!(round["state"], "REJECTED");
        assert!(round.get("verifySummary").is_none());
        assert!(
            round["blockingFindings"][0]
                .as_str()
                .unwrap()
                .contains("regressionTests")
        );
    }
    assert_eq!(rounds[2]["state"], "PASSED");
    assert!(root.join("src/test_data.sh").is_file());
    for (summary, evidence) in [
        (
            &rounds[2]["verifySummary"],
            "failed before and passed after",
        ),
        (
            &status["integratedVerify"]["summary"],
            "passed after integration",
        ),
    ] {
        assert!(summary.as_str().unwrap().contains(evidence), "{summary}");
        assert!(
            summary.as_str().unwrap().contains("1 reproduction"),
            "{summary}"
        );
    }
}

#[tokio::test]
async fn fixes_retries_verification_with_feedback_within_one_round_limit() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let mut workflow = json!({
        "apiVersion":"spectl/v1alpha1","kind":"Workflows",
        "defaults":{"runtime":"custom","shardEnv":{"SHARD":"${SHARD_ID}"}},
        "roles":{
            "reproducer":{"command":{"run":r#"
                echo '{"summary":"Stale data","reproduced":true,"regressionScript":"grep -qx fixed src/data"}'
            "#}},
            "researcher":{"command":{"run":r#"echo '{"summary":"Missing update"}'"#}},
            "developer":{"writablePaths":["src/**"],"command":{"run":r#"
                request=$(cat)
                case "$request" in
                  *'"round":1'*)
                    echo 'if grep -qx fixed src/data; then echo fresh_data_pass; else echo fresh_data_fail; exit 1; fi' > src/test.sh
                    git add src/test.sh
                    echo incomplete >src/data ;;
                  *'"round":2'*)
                    echo "$request" | grep -q '"reworkFeedback":\["Bug still reproduces'
                    grep -qx incomplete src/data
                    echo fixed >src/data ;;
                  *'"round":3'*)
                    echo "$request" | grep -q '"reworkFeedback":\[.*missing index'
                    grep -qx fixed src/data
                    git diff --cached --name-only | grep -qx src/test.sh
                    echo ready >src/index ;;
                  *) exit 1 ;;
                esac
                echo '{"summary":"Update data","assumptions":[],"selfVerified":true,"regressionTests":[{"file":"src/test.sh","name":"fresh_data","command":"sh src/test.sh","failure":"fresh_data_fail","success":"fresh_data_pass"}]}'
            "#}}
        },
        "workflows":{"fixes":{
            "reproduce":{"kind":"research","roles":["reproducer"]},
            "research":{"requires":["reproduce"],"roles":["researcher"]},
            "implement":{"requires":["research"],"roles":["developer"]},
            "verify":{"requires":["implement"],"checks":[{"id":"index","script":{"run":r#"
                if [ "$SHARD" = integrated ] && [ ! -s src/index ]; then echo 'missing index' >&2; exit 1; fi
            "#}}]}
        }}
    });
    for limit in [2, 3] {
        workflow["defaults"]["maxRounds"] = json!(limit);
        fs::write(root.join("workflows.yaml"), workflow.to_string()).unwrap();
        git(root, &["commit", "-am", "Set repair limit"]);
        let output = cli(root)
            .args([
                "run",
                "--type",
                "fixes",
                "--goal",
                "Refresh data",
                "--format",
                "json",
            ])
            .output()
            .unwrap();
        let status: Value = serde_json::from_slice(&output.stdout).unwrap();
        let rounds = status["shards"][0]["rounds"].as_array().unwrap();
        assert_eq!(rounds.len(), limit, "{status}");
        assert_eq!(status["stages"][3]["state"], status["state"]);
        assert_eq!(status["stages"][3]["roles"][0]["round"], limit);
        assert_eq!(rounds[0]["state"], "REJECTED");
        assert!(
            rounds[1]["blockingFindings"][0]
                .as_str()
                .is_some_and(|s| s.contains("missing index")),
            "{status}"
        );
        if limit == 2 {
            assert_eq!(status["state"], "FAST_FAIL");
            assert_eq!(rounds[1]["state"], "FAST_FAIL");
            assert_eq!(status["integratedVerify"]["passed"], false);
            assert!(status["shards"][0].get("integratedCommitSha").is_none());
            assert!(
                status["diagnostics"][0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("missing index")
            );
            assert!(git(root, &["status", "--porcelain"]).is_empty());
        } else {
            assert_eq!(status["state"], "PASSED", "{status}");
            assert_eq!(rounds[1]["state"], "REJECTED");
            assert_eq!(rounds[2]["state"], "PASSED");
            assert_eq!(status["integratedVerify"]["passed"], true);
            assert!(root.join("src/index").is_file());
            let task = Server::new(root)
                .get(&format!("runs/{}", status["runId"].as_str().unwrap()))
                .await;
            let activities = task["trace"]["activities"].as_array().unwrap();
            let stages: Vec<_> = activities
                .iter()
                .map(|a| (a["stage"].as_str().unwrap(), a["round"].as_u64().unwrap()))
                .collect();
            assert_eq!(
                stages,
                [
                    ("reproduce", 1),
                    ("research", 1),
                    ("implement", 1),
                    ("verify", 1),
                    ("implement", 2),
                    ("verify", 2),
                    ("verify", 2),
                    ("implement", 3),
                    ("verify", 3),
                    ("verify", 3),
                ]
            );
            assert_eq!(
                activities[3]["response"]["failures"],
                rounds[0]["blockingFindings"]
            );
            assert!(
                activities[5]["response"]["summary"]
                    .as_str()
                    .unwrap()
                    .contains("passed after the fix")
            );
            assert!(
                activities[6]["response"]["failures"][0]
                    .as_str()
                    .unwrap()
                    .contains("missing index")
            );
            assert_eq!(
                activities[9]["response"]["summary"],
                status["integratedVerify"]["summary"]
            );
            assert_eq!(task["status"]["shards"][0]["rounds"], json!(rounds));
        }
    }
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

#[test]
fn claude_design_uses_the_structured_plan_instead_of_free_text() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let workflow = WORKFLOW
        .replace(
            "  developer:\n",
            "  planner: { runtime: claude }\n  developer:\n",
        )
        .replace(
            "    implement:\n",
            "    design:\n      roles: [planner]\n      requires: [research]\n    implement:\n",
        )
        .replace(
            "roles: [developer]\n      requires: [research]",
            "roles: [developer]\n      requires: [design]",
        );
    fs::write(root.join("workflows.yaml"), workflow).unwrap();
    git(root, &["commit", "-am", "Use Claude for design"]);

    let malformed = format!(r#"{{"designNotes":["{}","b"].join(" ")}}"#, "a".repeat(300));
    let claude = temp.path().join("claude");
    fs::write(
        &claude,
        r#"#!/bin/sh
cat >/dev/null
case "$*" in
  *'$schema'*) echo 'Unsupported schema dialect' >&2; exit 1 ;;
  *--json-schema*designNotes*) ;;
  *) echo 'Missing FlowPlan schema' >&2; exit 1 ;;
esac
cat "$0.json"
"#,
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |event: &Value| {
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
    let mut event = json!({"type": "result", "result": malformed});
    let failed = run(&event);
    assert_eq!(failed.status.code(), Some(3), "{failed:?}");
    let status: Value = serde_json::from_slice(&failed.stdout).unwrap();
    let error = &status["diagnostics"][0];
    assert_eq!(error["code"], "AGENT_OUTPUT_INVALID");
    assert_eq!(error["line"], 1);
    assert_eq!(error["column"], malformed.find(".join").unwrap() + 1);
    assert!(error["message"].as_str().unwrap().contains(".join("));

    event["structured_output"] = json!({
        "apiVersion": "spectl/v1alpha1", "kind": "FlowPlan", "goal": "Update data",
        "design": {"summary": "Plan", "contracts": []},
        "shards": [{
            "id": "data", "role": "developer", "title": "Data",
            "ownedPaths": ["src/data"], "designNotes": "a b", "acceptanceCriteria": ["Updated"]
        }]
    });
    let result = run(&event);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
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
    let activities = task["trace"]["activities"].as_array().unwrap();
    let command = [
        "bash",
        "--noprofile",
        "--norc",
        "-eo",
        "pipefail",
        "agent.sh",
    ];
    for activity in activities {
        if activity["role"] == "verify" {
            assert!(activity.get("command").is_none());
        } else {
            assert_eq!(activity["command"], json!(command));
        }
    }
    let research = &activities[0]["response"];
    assert_eq!(research["citations"], json!(["src/data"]));
    assert_eq!(research["constraints"], json!(["Keep the format"]));
    for (round, value) in [(1, "first"), (2, "revised")] {
        let turn = activities
            .iter()
            .find(|a| a["role"] == "developer" && a["round"] == round)
            .unwrap();
        assert_eq!(turn["response"]["assumptions"], json!([value]));
        assert_eq!(turn["response"]["selfVerified"], true);
    }
    assert!(!task["trace"].to_string().contains("$(cat)"));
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
async fn rebase_verifies_only_the_replayed_commits_before_confirmed_delivery() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let server = Server::new(root);
    let ws = server.get("workspace").await;
    let launch = json!({"branch":"main","baseSha":ws["baseSha"],"workflow":"feature",
        "goal":"Update data","workflowDigest":ws["workflowDigest"]});
    let run = server.post("runs", &launch).await;
    let id = run["runId"].as_str().unwrap();
    let task = server.wait(id).await;
    let reference = format!("refs/spectl/candidates/{id}");
    let original = git(root, &["rev-parse", &reference]);
    let changes = format!("runs/{id}/changes");
    let rebase = format!("runs/{id}/rebases");
    let land = format!("runs/{id}/landings");
    let old = json!({"branch":"main","baseSha":ws["baseSha"],"candidateSha":original});
    let mut request = old.clone();
    // All agents on the new base fail immediately. Only the integration check can pass.
    let workflow = WORKFLOW
        .replace("run: |\n", "run: |\n        exit 1\n")
        .replace(
            "test -s src/data",
            "grep -q revised src/data && test -e ready",
        );
    fs::write(root.join("workflows.yaml"), &workflow).unwrap();
    git(root, &["commit", "-am", "Require ready on the new base"]);
    let stale = server.get(&changes).await;
    assert_eq!(stale["current"], false);
    assert_eq!(stale["headSha"], git(root, &["rev-parse", "HEAD"]));
    request["headSha"] = stale["headSha"].clone();
    let failed = server
        .request(&rebase, Some(&request), StatusCode::CONFLICT)
        .await;
    assert!(
        failed["error"].as_str().unwrap().contains("exists"),
        "{failed}"
    );
    assert_eq!(git(root, &["rev-parse", &reference]), original);
    assert_eq!(server.get(&changes).await, stale);

    fs::write(root.join("ready"), "ok").unwrap();
    git(root, &["add", "ready"]);
    git(root, &["commit", "-m", "Ready"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    server
        .request(&rebase, Some(&request), StatusCode::CONFLICT)
        .await;
    request["headSha"] = json!(head);
    git(root, &["switch", "-c", "other"]);
    assert!(server.get(&changes).await["headSha"].is_null());
    server
        .request(&rebase, Some(&request), StatusCode::CONFLICT)
        .await;
    git(root, &["switch", "main"]);
    git(root, &["update-ref", &reference, &head, &original]);
    server
        .request(&rebase, Some(&request), StatusCode::CONFLICT)
        .await;
    git(root, &["update-ref", &reference, &original, &head]);
    fs::write(root.join("workflows.yaml"), "local edits").unwrap();
    server.post(&rebase, &request).await;
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        fs::read_to_string(root.join("workflows.yaml")).unwrap(),
        "local edits"
    );
    assert_eq!(
        fs::read_to_string(root.join("src/data")).unwrap(),
        "initial\n"
    );
    drop(server);
    let server = Server::new(root);
    let updated = server.get(&format!("runs/{id}")).await;
    assert_eq!(updated["delivery"], "pending_review");
    assert_eq!(updated["status"], task["status"]);
    assert_eq!(updated["trace"]["rebase"]["baseSha"], head);
    assert_eq!(updated["trace"]["activities"], task["trace"]["activities"]);
    assert_eq!(updated["trace"]["reviews"], task["trace"]["reviews"]);
    assert_eq!(server.get("runs").await.as_array().unwrap().len(), 1);
    let new = server.get(&changes).await;
    assert_eq!(new["current"], true);
    assert_eq!(new["baseSha"], head);
    assert_eq!(new["patch"], stale["patch"]);
    let sha = git(root, &["rev-parse", &reference]);
    assert_eq!(new["candidateSha"], sha);
    assert_eq!(git(root, &["rev-parse", &format!("{sha}^")]), head);
    let confirm = json!({"branch":"main","baseSha":head,"candidateSha":sha});
    server
        .request(&land, Some(&confirm), StatusCode::CONFLICT)
        .await;
    fs::write(root.join("workflows.yaml"), workflow).unwrap();
    server
        .request(&land, Some(&old), StatusCode::CONFLICT)
        .await;
    server
        .request(&rebase, Some(&request), StatusCode::CONFLICT)
        .await;
    assert_eq!(server.post(&land, &confirm).await["delivery"], "landed");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), sha);
    assert_eq!(server.get(&changes).await["patch"], new["patch"]);
}

#[tokio::test]
async fn conflicting_rebase_keeps_the_reviewed_diff_and_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let server = Server::new(root);
    let ws = server.get("workspace").await;
    let run = server
        .post(
            "runs",
            &json!({"branch":"main","baseSha":ws["baseSha"],"workflow":"feature",
        "goal":"Update data","workflowDigest":ws["workflowDigest"]}),
        )
        .await;
    let id = run["runId"].as_str().unwrap();
    let task = server.wait(id).await;
    fs::write(root.join("src/data"), "different\n").unwrap();
    git(root, &["commit", "-am", "Conflict"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    let request = json!({"branch":"main","baseSha":ws["baseSha"],"candidateSha":task["candidateSha"],"headSha":head});
    let error = server
        .request(
            &format!("runs/{id}/rebases"),
            Some(&request),
            StatusCode::CONFLICT,
        )
        .await;
    assert!(
        error["error"].as_str().unwrap().contains("conflict"),
        "{error}"
    );
    let changes = server.get(&format!("runs/{id}/changes")).await;
    assert_eq!(changes["candidateSha"], task["candidateSha"]);
    assert_eq!(changes["baseSha"], ws["baseSha"]);
    assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
    assert!(!git(root, &["worktree", "list"]).contains("integration"));
}

#[tokio::test]
async fn selected_branch_receives_only_the_confirmed_candidate() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let server = Server::new(root);
    let ws = server.get("workspace").await;
    let launch = json!({"branch":"main","baseSha":ws["baseSha"],"workflow":"feature",
        "goal":"Update data","workflowDigest":ws["workflowDigest"]});
    let run = server.post("runs", &launch).await;
    let id = run["runId"].as_str().unwrap();
    let task = server.wait(id).await;
    let sha = task["candidateSha"].as_str().unwrap();
    let base = ws["baseSha"].as_str().unwrap();
    git(root, &["branch", "release/test"]);
    git(root, &["branch", "spectl-wf/test/integration"]);
    git(root, &["worktree", "add", "-b", "busy", "../busy"]);
    git(root, &["tag", "tag-only"]);
    let land = format!("runs/{id}/landings");
    let mut confirm = json!({"branch":"main","baseSha":base,"candidateSha":sha,
        "targetBranch":"release/test","targetCurrent":false});
    git(root, &["switch", "release/test"]);
    server
        .request(&land, Some(&confirm), StatusCode::CONFLICT)
        .await;
    git(root, &["switch", "main"]);
    fs::write(root.join("src/data"), "my edits\n").unwrap();
    let path = format!("runs/{id}/changes");
    let changes = server.get(&path).await;
    let branches = changes["branches"].as_array().unwrap();
    assert_eq!(branches.len(), 3);
    assert!(
        branches
            .iter()
            .any(|b| b["name"] == "busy" && b["busy"] == true)
    );
    assert!(
        branches
            .iter()
            .any(|b| b["name"] == "release/test" && b["headSha"] == base)
    );

    for invalid in [
        "main",
        "busy",
        "missing",
        "tag-only",
        "spectl-wf/test/integration",
        "HEAD~1",
    ] {
        confirm["targetBranch"] = json!(invalid);
        confirm["targetCurrent"] = json!(invalid == "main");
        server
            .request(&land, Some(&confirm), StatusCode::CONFLICT)
            .await;
    }
    confirm["targetBranch"] = json!("release/test");
    git(root, &["branch", "-D", "release/test"]);
    server
        .request(&land, Some(&confirm), StatusCode::CONFLICT)
        .await;
    git(root, &["branch", "release/test"]);
    assert_eq!(server.post(&land, &confirm).await["delivery"], "landed");
    assert_eq!(server.post(&land, &confirm).await["delivery"], "landed");
    assert_eq!(git(root, &["rev-parse", "release/test"]), sha);
    assert_eq!(git(root, &["branch", "--show-current"]), "main");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    assert_eq!(
        fs::read_to_string(root.join("src/data")).unwrap(),
        "my edits\n"
    );
    drop(server);
    let server = Server::new(root);
    assert_eq!(server.get(&path).await["branch"], "release/test");
    confirm["targetBranch"] = json!("main");
    server
        .request(&land, Some(&confirm), StatusCode::CONFLICT)
        .await;
}

#[tokio::test]
async fn selected_branch_with_a_different_tip_requires_its_own_verification() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    git(root, &["branch", "release"]);
    fs::write(root.join("main-only"), "main change").unwrap();
    git(root, &["add", "main-only"]);
    git(
        root,
        &["commit", "-m", "Advance main beyond the release point"],
    );
    let server = Server::new(root);
    let ws = server.get("workspace").await;
    let launch = json!({"branch":"main","baseSha":ws["baseSha"],"workflow":"feature",
        "goal":"Update data","workflowDigest":ws["workflowDigest"]});
    let run = server.post("runs", &launch).await;
    let id = run["runId"].as_str().unwrap();
    let task = server.wait(id).await;
    git(root, &["switch", "release"]);
    fs::write(root.join("release"), "keep").unwrap();
    git(root, &["add", "release"]);
    git(root, &["commit", "-m", "Release changes"]);
    let tip = git(root, &["rev-parse", "HEAD"]);
    git(root, &["switch", "main"]);
    let land = format!("runs/{id}/landings");
    let rebase = format!("runs/{id}/rebases");
    let mut request = json!({"branch":"main","targetBranch":"release",
        "baseSha":ws["baseSha"],"candidateSha":task["candidateSha"]});
    server
        .request(&land, Some(&request), StatusCode::CONFLICT)
        .await;
    request["headSha"] = ws["baseSha"].clone();
    server
        .request(&rebase, Some(&request), StatusCode::CONFLICT)
        .await;
    request["headSha"] = json!(tip);
    server.post(&rebase, &request).await;
    let changes = server.get(&format!("runs/{id}/changes")).await;
    assert_eq!(changes["branch"], "release");
    assert_eq!(changes["baseSha"], tip);
    assert_eq!(git(root, &["rev-parse", "release"]), tip);
    let confirm = json!({"branch":"release","targetBranch":"release",
        "baseSha":tip,"candidateSha":changes["candidateSha"]});
    server.post(&land, &confirm).await;
    assert_eq!(
        git(root, &["rev-parse", "release"]),
        changes["candidateSha"]
    );
    assert_eq!(git(root, &["show", "release:src/data"]), "revised");
    assert_eq!(git(root, &["show", "release:release"]), "keep");
    assert_eq!(git(root, &["ls-tree", "release", "main-only"]), "");
    assert_eq!(git(root, &["rev-parse", "HEAD"]), ws["baseSha"]);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

#[tokio::test]
async fn live_commands_pair_with_outputs_and_leave_only_the_final_reply() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let workflow = WORKFLOW
        .replace(
            "  researcher:\n",
            "  explorer: { runtime: codex }\n  analyst: { runtime: claude }\n  researcher:\n",
        )
        .replace(
            "roles: [researcher]",
            "mode: parallel\n      roles: [explorer, analyst]",
        );
    fs::write(root.join("workflows.yaml"), workflow).unwrap();
    git(root, &["commit", "-am", "Use two local runtime fixtures"]);
    for (name, events, answer) in [
        (
            "codex",
            r#"{"type":"item.completed","item":{"type":"agent_message","phase":"commentary","text":"Checking files"}}
{"type":"item.started","item":{"type":"command_execution","id":"a","command":"cat src/data"}}
{"type":"item.started","item":{"type":"command_execution","id":"b","command":"echo test-key"}}
{"type":"item.completed","item":{"type":"command_execution","id":"b","aggregated_output":"test-key","exit_code":1,"status":"failed"}}
{"type":"item.updated","item":{"type":"command_execution","id":"a","aggregated_output":"partial"}}
{"type":"item.completed","item":{"type":"command_execution","id":"a","aggregated_output":"full output","exit_code":0,"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message","phase":"final_answer","text":"{\"summary\":\"Codex answer\"}"}}
{"type":"turn.completed"}"#,
        ),
        (
            "claude",
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"private"},{"type":"tool_use","name":"Bash","id":"c","input":{"command":"ls -l"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":[{"type":"text","text":"file list"}]}]}}"#,
            r#"{"type":"result","result":"{\"summary\":\"Claude answer\"}"}"#,
        ),
    ] {
        let path = temp.path().join(name);
        fs::write(
            &path,
            format!(
                r#"#!/bin/sh
cat >/dev/null
cat <<'EVENTS'
{events}
EVENTS
while [ -f "$0" ] && [ ! -e "$(dirname "$0")/finish" ]; do sleep 0.1; done
cat <<'ANSWER'
{answer}
ANSWER
"#
            ),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let server = Server::new(root);
    let mut child = cli(root)
        .env("PATH", format!("{}:/usr/bin:/bin", temp.path().display()))
        .env("OPENAI_API_KEY", "test-key")
        .args(["run", "--type", "feature", "--goal", "Update data"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let live = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(id) = server.get("runs").await[0]["runId"].as_str() {
                let task = server.get(&format!("runs/{id}")).await;
                let turns = task["trace"]["activities"].as_array().unwrap();
                if turns.len() == 2 && turns.iter().all(|a| a["liveCommands"].is_array()) {
                    break task;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    fs::write(temp.path().join("finish"), "").unwrap();
    assert!(child.wait().unwrap().success());
    let live = live.unwrap();
    let turns = live["trace"]["activities"].as_array().unwrap();
    let commands = |role: &str| &turns.iter().find(|a| a["role"] == role).unwrap()["liveCommands"];
    assert_eq!(
        commands("explorer"),
        &json!([
            {"command":"cat src/data","output":"full output","passed":true},
            {"command":"echo [masked-secret]","output":"[masked-secret]","passed":false}
        ])
    );
    assert_eq!(
        commands("analyst"),
        &json!([{"command":"ls -l","output":"file list","passed":true}])
    );
    assert!(!live.to_string().contains("private"));
    let done = server.wait(live["status"]["runId"].as_str().unwrap()).await;
    let trace = done["trace"].to_string();
    assert!(trace.contains("Codex answer") && trace.contains("Claude answer"));
    for transient in ["liveCommands", "Checking files", "full output", "file list"] {
        assert!(!trace.contains(transient), "{transient}");
    }
}

#[tokio::test]
async fn web_cancels_cli_run_without_delivering_changes() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let base = git(root, &["rev-parse", "HEAD"]);
    let server = Server::new(root);
    let mut child = cli(root)
        .env("OPENAI_API_KEY", "synthetic-test-key")
        .args(["run", "--type", "feature", "--goal", "slow"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let active = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let latest = server.get("runs").await;
            if let Some(id) = latest[0]["runId"].as_str() {
                assert_eq!(latest[0]["source"], "cli");
                let task = server.get(&format!("runs/{id}")).await;
                let turn = &task["trace"]["activities"][0];
                if let Some(output) = turn["liveOutput"].as_str()
                    && output.contains("Reading files")
                    && output.contains("Started")
                {
                    assert_eq!(turn["command"][0], "bash");
                    assert!(turn["endMs"].is_null());
                    assert!(turn.get("response").is_none());
                    assert!(!output.contains("synthetic-test-key"));
                    break id.to_owned();
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    server
        .post(&format!("runs/{active}/cancellations"), &json!({}))
        .await;
    let stopped = server.wait(&active).await;
    assert_eq!(stopped["status"]["state"], "CANCELLED");
    assert!(
        stopped["trace"]["activities"][0]
            .get("liveOutput")
            .is_none()
    );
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
