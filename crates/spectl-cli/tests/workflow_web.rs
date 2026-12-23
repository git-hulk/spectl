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
            sleep 0.1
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
        cat src/data >&2
        printf '{"summary":"Updated data","assumptions":["%s"],"selfVerified":true}' "$(cat src/data)"
  reviewer:
    command:
      run: |
        cat >/dev/null
        cat src/data >&2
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
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", root.parent().unwrap())
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CACHE_HOME")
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
        Self::start(cli(root))
    }
    fn start(mut command: Command) -> Self {
        let mut child = command.arg("web").stdout(Stdio::piped()).spawn().unwrap();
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
        self.keyed_request(path, body, expected, "test").await
    }
    async fn keyed_request(
        &self,
        path: &str,
        body: Option<&Value>,
        expected: StatusCode,
        key: &str,
    ) -> Value {
        let url = format!("{}/api/v1/{path}", self.origin);
        let req = match body {
            Some(data) => self
                .client
                .post(url)
                .header("Origin", &self.origin)
                .header("Idempotency-Key", key)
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

fn init_repo(temp: &tempfile::TempDir) -> std::path::PathBuf {
    let root = &temp.path().join("repo");
    fs::create_dir_all(root.join("src")).unwrap();
    git(root, &["init", "-b", "main"]);
    git(root, &["config", "user.name", "test"]);
    git(root, &["config", "user.email", "test@local"]);
    fs::write(root.join("src/data"), "initial\n").unwrap();
    root.clone()
}

fn repo(temp: &tempfile::TempDir) -> std::path::PathBuf {
    let root = &init_repo(temp);
    assert!(cli(root).arg("init").output().unwrap().status.success());
    assert!(cli(root).arg("list").output().unwrap().status.success());
    fs::write(root.join("workflows.yaml"), WORKFLOW).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "initial"]);
    root.clone()
}

#[tokio::test]
async fn projects_support_launch_shortcuts_and_preserve_untrusted_targets() {
    let temp = tempfile::tempdir().unwrap();
    let root = init_repo(&temp).canonicalize().unwrap();
    let mut cmd = cli(&root);
    cmd.env("HOME", temp.path());
    let server = Server::start(cmd);
    let initial = server.get("projects").await;
    assert_eq!(initial["suggestedPath"], json!(root));
    assert_eq!(initial["projects"], json!([]));
    assert!(!root.join("workflows.yaml").exists());
    let preview = server
        .post("projects/preview", &json!({"path":"~/repo/src/"}))
        .await;
    assert_eq!(preview["root"], json!(root));
    let add = json!({"path":root, "initialize":true});
    let workflow = root.join("workflows.yaml");
    let external = temp.path().join("outside");
    std::os::unix::fs::symlink(&external, &workflow).unwrap();
    server
        .request("projects", Some(&add), StatusCode::CONFLICT)
        .await;
    assert!(!external.exists());
    assert!(!root.join(".agents").exists());
    fs::remove_file(&workflow).unwrap();
    fs::write(&workflow, WORKFLOW).unwrap();
    let preview = server.post("projects/preview", &json!({"path":root})).await;
    assert_eq!(preview["needsInit"], false);
    fs::remove_file(&workflow).unwrap();
    server
        .request(
            "projects",
            Some(&json!({"path":root})),
            StatusCode::CONFLICT,
        )
        .await;
    assert!(!workflow.exists());
    assert!(!root.join(".agents").exists());
}

#[tokio::test]
async fn projects_browse_includes_plain_directories_and_worktrees() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let code = home.join("code");
    let rust = code.join("rust");
    fs::create_dir_all(rust.join("notes")).unwrap();
    fs::write(rust.join("readme"), "plain file").unwrap();
    let repo = rust.join("service");
    fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["config", "user.name", "test"]);
    git(&repo, &["config", "user.email", "test@local"]);
    git(&repo, &["commit", "--allow-empty", "-m", "initial"]);
    git(&repo, &["worktree", "add", "--detach", "../review"]);
    let mut cmd = cli(&code);
    cmd.env("HOME", &home);
    let server = Server::start(cmd);
    let parent = server
        .post("projects/preview", &json!({"path":"~/code"}))
        .await;
    assert_eq!(parent["directory"], json!(code));
    assert_eq!(parent["folders"], json!([rust]));
    assert!(parent.get("error").is_none());
    let list = server.post("projects/preview", &json!({"path":rust})).await;
    assert_eq!(
        list["folders"],
        json!([rust.join("notes"), rust.join("review"), repo])
    );
    let notes = json!({"path":rust.join("notes"), "initialize":true});
    let plain = server.post("projects/preview", &notes).await;
    assert_eq!(plain["directory"], notes["path"]);
    assert!(plain.get("root").is_none());
    server
        .request("projects", Some(&notes), StatusCode::CONFLICT)
        .await;
    assert_eq!(fs::read_dir(rust.join("notes")).unwrap().count(), 0);
    let selected = server
        .post("projects/preview", &json!({"path":rust.join("review")}))
        .await;
    assert_eq!(selected["root"], json!(rust.join("review")));
    assert_eq!(selected["directory"], json!(rust));
    assert_eq!(selected["folders"], list["folders"]);
    assert!(!repo.join("workflows.yaml").exists());
}

#[tokio::test]
async fn projects_pick_folder_handles_selection_cancellation_and_failure() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap().join("home");
    let selected = root.join("team's notes");
    fs::create_dir_all(&selected).unwrap();
    let picker = root.join(if cfg!(target_os = "macos") {
        "osascript"
    } else {
        "zenity"
    });
    fs::write(
        &picker,
        r#"#!/bin/sh
for arg do start=$arg; done
case "$start" in
  "$HOME/") printf "%s\n" "$HOME/team's notes/" ;;
  "$HOME/team's notes/") printf '\n' ;;
  *) exit 2 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&picker, fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = cli(&root);
    cmd.env("HOME", &root)
        .env("PATH", format!("{}:/usr/bin:/bin", root.display()));
    let server = Server::start(cmd);
    let pick = "projects/pick-folder";
    let result = server.post(pick, &json!({"path":"~/"})).await;
    assert_eq!(result["path"], json!(selected));
    assert_eq!(server.post(pick, &result).await, json!({"path":null}));
    server
        .request(pick, Some(&json!({"path":"/"})), StatusCode::CONFLICT)
        .await;
    assert_eq!(server.get("projects").await["projects"], json!([]));
    assert_eq!(fs::read_dir(selected).unwrap().count(), 0);
}

#[tokio::test]
async fn projects_preview_initialize_restore_and_remove() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = init_repo(&temp).canonicalize().unwrap();
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(root.join("go.mod"), "module example.test/local\n").unwrap();
    fs::write(root.join("Makefile"), "test:\n\ttouch ran-tests\n").unwrap();
    let claude = temp.path().join("claude");
    fs::write(&claude, r#"#!/bin/sh
test -f Makefile && test "$SPECTL_WORKFLOW_STAGE" = init || exit 1
echo called >> "$0.calls"
cat >/dev/null
echo '{"type":"result","structured_output":{"feature":"go vet ./... && make test","fixes":"make test"}}'
"#).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let mut cmd = cli(&outside);
    cmd.env("PATH", format!("{}:/usr/bin:/bin", temp.path().display()));
    let server = Server::start(cmd);
    assert_eq!(server.get("projects").await["projects"], json!([]));
    let input = json!({"path":outside});
    server
        .request("projects", Some(&input), StatusCode::CONFLICT)
        .await;
    assert!(!outside.join("workflows.yaml").exists());
    let skill = root.join(".agents/skills/spectl-backend/SKILL.md");
    fs::create_dir_all(skill.parent().unwrap()).unwrap();
    fs::write(&skill, "keep").unwrap();
    let preview = server
        .post("projects/preview", &json!({"path":root.join("src")}))
        .await;
    assert_eq!(preview["root"], json!(root));
    assert_eq!(preview["needsInit"], true);
    assert!(!root.join("workflows.yaml").exists());
    let partial = server
        .post("projects/preview", &json!({"path":temp.path().join("re")}))
        .await;
    assert!(
        partial["folders"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p.as_str().unwrap().ends_with("/repo"))
    );
    let add = json!({"path":root,"initialize":true});
    assert!(!claude.with_extension("calls").exists());
    let added = server.post("projects", &add).await;
    let workflows = spectl_workflow::compile_workflows(&root.join("workflows.yaml")).unwrap();
    for (name, expected) in [
        ("feature", "go vet ./... && make test"),
        ("fixes", "make test"),
    ] {
        let verify = workflows.workflows[name]
            .stages
            .iter()
            .find(|s| s.name == "verify")
            .unwrap();
        assert_eq!(verify.checks[0].script.run, expected);
    }
    assert!(!root.join("ran-tests").exists());
    let id = added["id"].as_str().unwrap();
    assert_eq!(fs::read_to_string(&skill).unwrap(), "keep");
    assert!(root.join(".agents/skills/spectl-design/SKILL.md").exists());
    assert_eq!(
        server.get(&format!("projects/{id}/workspace")).await["workflows"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(server.post("projects", &add).await["id"], id);
    assert_eq!(
        fs::read_to_string(claude.with_extension("calls")).unwrap(),
        "called\n"
    );
    assert_eq!(
        server.get("projects").await["projects"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    drop(server);
    fs::remove_file(root.join("workflows.yaml")).unwrap();
    let server = Server::new(&outside);
    assert_eq!(server.get("projects").await["projects"][0]["id"], id);
    let workspace = server.get(&format!("projects/{id}/workspace")).await;
    assert_eq!(workspace["workflows"].as_array().unwrap().len(), 3);
    assert!(!root.join("workflows.yaml").exists());
    drop(server);
    let moved = temp.path().join("moved");
    fs::rename(&root, &moved).unwrap();
    let server = Server::new(&outside);
    assert!(server.get("projects").await["projects"][0]["error"].is_string());
    server
        .post(&format!("projects/{id}/remove"), &json!({}))
        .await;
    drop(server);
    assert_eq!(
        Server::new(&outside).get("projects").await["projects"],
        json!([])
    );
    assert_eq!(
        fs::read_to_string(moved.join(".agents/skills/spectl-backend/SKILL.md")).unwrap(),
        "keep"
    );
}

#[tokio::test]
async fn projects_load_existing_workflows_and_isolate_runs() {
    let temp = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let a = repo(&temp);
    let b = repo(&other);
    let server = Server::new(&a);
    let projects = server.get("projects").await;
    let first = projects["currentId"].as_str().unwrap();
    let path = b.join("workflows.yaml");
    fs::write(&path, "invalid: [").unwrap();
    let input = json!({"path":b});
    server
        .request("projects", Some(&input), StatusCode::CONFLICT)
        .await;
    assert_eq!(fs::read_to_string(&path).unwrap(), "invalid: [");
    fs::write(&path, WORKFLOW).unwrap();
    let added = server.post("projects", &input).await;
    let id = added["id"].as_str().unwrap();
    assert_ne!(first, id);
    assert_eq!(fs::read_to_string(&path).unwrap(), WORKFLOW);
    let ws = server.get(&format!("projects/{id}/workspace")).await;
    let launch = json!({"branch":"main","baseSha":ws["baseSha"],"workflow":"feature","goal":"Update data","workflowDigest":ws["workflowDigest"]});
    let run = server.post(&format!("projects/{id}/runs"), &launch).await;
    let run_id = run["runId"].as_str().unwrap();
    assert_eq!([id.len(), run_id.len()], [16, 16]);
    let detail = format!("projects/{id}/runs/{run_id}");
    tokio::time::timeout(Duration::from_secs(30), async {
        while server.get(&detail).await["status"]["state"] == "RUNNING" {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(server.get(&detail).await["status"]["state"], "PASSED");
    assert_eq!(server.get("runs").await, json!([]));
    server
        .request(
            &format!("projects/{first}/runs/{run_id}"),
            None,
            StatusCode::CONFLICT,
        )
        .await;
    server
        .request("projects/unknown/runs", None, StatusCode::NOT_FOUND)
        .await;
    let all = server.get("projects").await;
    let projects = all["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);
    assert_eq!(
        projects.iter().find(|p| p["id"] == id).unwrap()["runs"][0]["runId"],
        run_id
    );
    server
        .post(&format!("projects/{id}/remove"), &json!({}))
        .await;
    server.request(&detail, None, StatusCode::NOT_FOUND).await;
    server.post("projects", &input).await;
    assert_eq!(server.get(&detail).await["status"]["runId"], run_id);
    drop(server);
    let outside = temp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let restored = Server::new(&outside);
    assert_eq!(
        restored.get("projects").await["projects"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(restored.get(&detail).await["status"]["runId"], run_id);
}

#[tokio::test]
async fn delete_task_checks_project_and_revision_and_preserves_git() {
    let temp = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let root = repo(&temp);
    let server = Server::new(&root);
    let projects = server.get("projects").await;
    let pid = projects["currentId"].as_str().unwrap();
    let second = server.post("projects", &json!({"path":repo(&other)})).await;
    let other_id = second["id"].as_str().unwrap();
    let ws = server.get("workspace").await;
    let launch = json!({"branch":"main","baseSha":ws["baseSha"],"workflow":"feature",
        "goal":"Update data","workflowDigest":ws["workflowDigest"]});
    let run = server.post("runs", &launch).await;
    let id = run["runId"].as_str().unwrap();
    let task = server.wait(id).await;
    let revision = json!({"revision":task["revision"]});
    let path = format!("projects/{pid}/runs/{id}/delete");
    let shard = task["trace"]["reviews"][0]["shard"].as_str().unwrap();
    let patch = format!("runs/{id}/review-diffs/{shard}/1");
    assert!(server.get(&patch).await["patch"].is_string());
    server
        .request(
            &format!("projects/{other_id}/runs/{id}/delete"),
            Some(&revision),
            StatusCode::CONFLICT,
        )
        .await;
    server
        .request(&path, Some(&json!({"revision":0})), StatusCode::CONFLICT)
        .await;
    assert_eq!(server.get("runs").await[0]["runId"], id);
    // Reproduce a finished run whose owner is still cleaning up worktrees.
    let lease = fs::read_dir(temp.path().join(".spectl/workflows"))
        .unwrap()
        .map(|entry| entry.unwrap().path().join(format!("{id}.lock")))
        .find(|path| path.is_file())
        .unwrap();
    let owner = fs::File::open(&lease).unwrap();
    fs2::FileExt::lock_exclusive(&owner).unwrap();
    let review = fs::File::create(lease.with_extension("review.lock")).unwrap();
    fs2::FileExt::lock_exclusive(&review).unwrap();
    server
        .request(&path, Some(&revision), StatusCode::CONFLICT)
        .await;
    drop(review);
    server.post(&path, &revision).await;
    drop(owner);
    assert!(server.get(&patch).await["patch"].is_null());
    assert_eq!(
        server.get("projects").await["projects"][0]["runs"],
        json!([])
    );
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), ws["baseSha"]);
    assert_eq!(
        git(
            &root,
            &["rev-parse", &format!("refs/spectl/candidates/{id}")]
        ),
        task["candidateSha"]
    );
    assert_eq!(git(&root, &["status", "--porcelain"]), "");
    drop(server);
    let server = Server::new(&root);
    server
        .request(&format!("runs/{id}"), None, StatusCode::CONFLICT)
        .await;
    server
        .request("runs", Some(&launch), StatusCode::CONFLICT)
        .await;
    assert_eq!(server.get("runs").await, json!([]));
    assert_eq!(
        cli(&root)
            .args(["status", "--id", id])
            .output()
            .unwrap()
            .status
            .code(),
        Some(4)
    );
}

#[test]
fn workflow_type_is_optional_and_does_not_count_as_a_stage() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let list = |body: &str| {
        fs::write(
            root.join("workflows.yaml"),
            format!("apiVersion: spectl/v1alpha1\nkind: Workflows\nworkflows:\n  audit:\n{body}"),
        )
        .unwrap();
        cli(root)
            .args(["list", "--format", "json"])
            .output()
            .unwrap()
    };
    let legacy = list("    type: {kind: review, roles: [a: {}]}");
    assert!(legacy.status.success(), "{legacy:?}");
    let workflows: Value = serde_json::from_slice(&legacy.stdout).unwrap();
    assert!(workflows[0].get("type").is_none());
    assert_eq!(workflows[0]["stages"][0]["name"], "type");
    for body in [
        "    type: code-review",
        "    type: unknown\n    review: {roles: [a: {}]}",
        "    type: code-review\n    review: {roles: [a: {}], requires: [type]}",
    ] {
        let result = list(body);
        assert_eq!(result.status.code(), Some(2), "{result:?}");
    }
}

#[tokio::test]
async fn custom_workflow_keeps_its_name_and_recorded_type() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    git(root, &["switch", "-c", "topic"]);
    let path = root.join("workflows.yaml");
    let config =
        format!("{WORKFLOW}  audit:\n    type: code-review\n    review: {{roles: [reviewer]}}\n");
    fs::write(&path, &config).unwrap();
    git(root, &["commit", "-am", "Add a review workflow"]);
    let server = Server::new(root);
    let ws = server.get("workspace").await;
    let audit = &ws["workflows"][0];
    assert_eq!(audit["name"], "audit", "{ws}");
    assert_eq!(audit["type"], "code-review");
    assert_eq!(audit["stages"].as_array().unwrap().len(), 1);
    let launch = json!({"workflow":"audit","goal":"Check config","branch":"topic",
        "baseSha":ws["baseSha"],"workflowDigest":ws["workflowDigest"]});
    let started = server.post("runs", &launch).await;
    let id = started["runId"].as_str().unwrap();
    let task = server.wait(id).await;
    assert_eq!(task["status"]["state"], "PASSED", "{task}");
    assert_eq!(task["status"]["workflowType"], "audit");
    fs::write(&path, config.replace("type: code-review", "type: feature")).unwrap();
    assert_eq!(
        server.get("workspace").await["workflows"][0]["type"],
        "feature"
    );
    let runs = server.get("runs").await;
    assert_eq!(runs[0]["workflowKind"], "code-review");
    assert_eq!(runs[0]["reviewState"], task["status"]["stages"][0]["state"]);
    let saved = server.get(&format!("runs/{id}")).await;
    assert_eq!(saved["trace"]["workflowKind"], "code-review");
}

fn with_gh(root: &Path, script: &str) -> Command {
    use std::os::unix::fs::PermissionsExt;

    let dir = root.parent().unwrap();
    let gh = dir.join("gh");
    fs::write(&gh, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = cli(root);
    cmd.env(
        "PATH",
        format!("{}:{}", dir.display(), std::env::var("PATH").unwrap()),
    )
    .env("GIT_ALLOW_PROTOCOL", "file");
    cmd
}

#[tokio::test]
async fn github_issue_is_reference_material_even_without_instructions() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let config = WORKFLOW.replace(
        "case \"$(cat)\" in",
        r#"input="$(cat)"
        case "$input" in *'"body":"Steps to reproduce'*) ;; *) exit 1 ;; esac
        case "$input" in *'"goal":"Address the linked GitHub issue."'*) ;; *) exit 1 ;; esac
        case "$input" in"#,
    );
    fs::write(root.join("workflows.yaml"), config).unwrap();
    git(root, &["commit", "-am", "Check issue context"]);
    let server = Server::start(with_gh(
        root,
        r#"
        test "$*" = 'api --hostname github.com repos/acme/widgets/issues/17' || exit 1
        printf '%s' '{"title":"Cannot save","state":"open","user":{"login":"sam"},"body":"Steps to reproduce\r\n1. Save","labels":[{"name":"bug"}],"comments":3}'
    "#,
    ));
    let url = "https://github.com/acme/widgets/issues/17";
    let preview = server
        .post(
            "github-preview",
            &json!({"url":format!("{url}#issuecomment-2")}),
        )
        .await;
    assert_eq!(
        preview["source"],
        json!({"type":"github-issue","url":url,"title":"Cannot save"})
    );
    assert_eq!(preview["labels"], json!(["bug"]));
    assert_eq!(preview["comments"], 3);
    assert_eq!(preview["author"], "sam");
    assert_eq!(preview["body"], "Steps to reproduce\n1. Save");
    let ws = server.get("workspace").await;
    let launch = json!({"workflow":"feature","goal":"","source":preview["source"],"branch":"main",
        "baseSha":ws["baseSha"],"workflowDigest":ws["workflowDigest"]});
    let gh = temp.path().join("gh");
    let script = fs::read_to_string(&gh).unwrap();
    fs::write(&gh, "#!/bin/sh\nexit 1\n").unwrap();
    let failure = server
        .request("runs", Some(&launch), StatusCode::CONFLICT)
        .await;
    assert!(failure["error"].as_str().unwrap().contains("Cannot read"));
    assert_eq!(server.get("runs").await, json!([]));
    fs::write(&gh, &script).unwrap();
    let started = server.post("runs", &launch).await;
    fs::write(&gh, script.replace("1. Save", "2. Reload")).unwrap();
    let task = server.wait(started["runId"].as_str().unwrap()).await;
    assert_eq!(task["status"]["state"], "PASSED", "{task}");
    assert_eq!(task["status"]["goal"], "Cannot save");
    let current = server.post("github-preview", &json!({"url":url})).await;
    assert_eq!(current["body"], "Steps to reproduce\n2. Reload");
    let saved = &task["trace"]["githubDetails"];
    for key in ["body", "author", "state", "labels", "comments"] {
        assert_eq!(saved[key], preview[key], "{key}");
    }
    assert_eq!(server.get("runs").await[0]["goal"], "Cannot save");
    assert_eq!(task["trace"]["githubSource"], preview["source"]);
    assert_eq!(
        server.get("runs").await[0]["githubSource"],
        preview["source"]
    );
    assert!(task["trace"]["pullRequest"].is_null());
    fs::write(&gh, "#!/bin/sh\nexit 1\n").unwrap();
    assert_eq!(server.post("runs", &launch).await, started);
    let mut other = launch.clone();
    other["source"]["url"] = json!("https://github.com/acme/widgets/issues/18");
    let conflict = server
        .request("runs", Some(&other), StatusCode::CONFLICT)
        .await;
    assert!(
        conflict["error"]
            .as_str()
            .unwrap()
            .contains("different inputs")
    );
    for url in [
        "https://github.com.evil/acme/widgets/issues/17",
        "https://github.com/a/../pull/3",
        "https://github.com/acme/widgets/issues/0",
    ] {
        server
            .request(
                "github-preview",
                Some(&json!({"url":url})),
                StatusCode::CONFLICT,
            )
            .await;
    }
}

#[tokio::test]
async fn github_comments_include_submitted_reviews_in_order() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let base = git(root, &["rev-parse", "HEAD"]);
    let details = json!({"baseRefOid":base,"headRefOid":"a".repeat(40),"state":"OPEN","title":"Change data",
        "baseRefName":"main","headRefName":"topic","additions":1,"deletions":0,"changedFiles":1});
    let remark = |body: &str, time: Option<&str>| {
        json!({"author":{"login":"sam"},"body":body,"createdAt":time,
            "url":"https://github.com/acme/widgets/pull/17#1","isMinimized":false})
    };
    let page = |total: usize, nodes: Value| json!({"totalCount":total,"nodes":nodes});
    let review = |body: &str, state: &str, time: Option<&str>, comments: Value| {
        let mut review = remark(body, time);
        review["state"] = json!(state);
        review["comments"] = comments;
        review
    };
    let mut inline = remark("inline", Some("2026-01-01T00:00:00Z"));
    inline["path"] = json!("src/data");
    inline["originalLine"] = json!(3);
    let mut spam = remark("spam", Some("2026-01-01T00:00:00Z"));
    spam["isMinimized"] = json!(true);
    let mut deleted = remark("last", Some("2026-01-04T00:00:00Z"));
    deleted["author"] = Value::Null;
    let mut found = json!({
        "comments": page(3, json!([spam, remark("second\r\nline", Some("2026-01-03T00:00:00Z")), deleted])),
        "reviews": page(2, json!([
            review("", "COMMENTED", Some("2026-01-02T00:00:00Z"), page(1, json!([inline]))),
            review("", "APPROVED", Some("2026-01-05T00:00:00Z"), page(0, json!([]))),
            review("draft", "PENDING", None, page(1, json!([remark("draft", None)]))),
        ])),
    });
    let replies = temp.path().join("comments.json");
    let respond = |found: &Value| {
        let response = json!({"data":{"repository":{"issueOrPullRequest":found}}});
        fs::write(&replies, response.to_string()).unwrap();
    };
    respond(&found);
    let server = Server::start(with_gh(
        root,
        &format!(
            r#"case "$1" in
              pr) echo '{details}' ;;
              api) case "$*" in *owner=acme*name=widgets*number=17*) cat '{}' ;; *) exit 1 ;; esac ;;
            esac"#,
            replies.display()
        ),
    ));
    let url = "https://github.com/acme/widgets/pull/17";
    let preview = server.post("github-preview", &json!({"url":url})).await;
    let ws = server.get("workspace").await;
    let launch = json!({"workflow":"feature","goal":"","source":preview["source"],"branch":"main",
        "baseSha":ws["baseSha"],"workflowDigest":ws["workflowDigest"]});
    let started = server.post("runs", &launch).await;
    let id = started["runId"].as_str().unwrap();
    let path = format!("runs/{id}/github-comments");
    let result = server.get(&path).await;
    let comments = result["comments"].as_array().unwrap();
    let bodies: Vec<_> = comments.iter().map(|c| &c["body"]).collect();
    assert_eq!(bodies, ["inline", "second\nline", "last", ""]);
    assert_eq!(comments[0]["path"], "src/data");
    assert_eq!(comments[0]["line"], 3);
    assert_eq!(comments[2]["author"], "ghost");
    assert_eq!(comments[3]["state"], "APPROVED");
    assert_eq!(result["truncated"], false);

    found["comments"]["totalCount"] = json!(80);
    respond(&found);
    assert_eq!(server.get(&path).await["truncated"], true);
    server.wait(id).await;

    let plain = json!({"workflow":"feature","goal":"No link","branch":"main",
        "baseSha":ws["baseSha"],"workflowDigest":ws["workflowDigest"]});
    let other = server
        .keyed_request("runs", Some(&plain), StatusCode::OK, "plain")
        .await;
    let id = other["runId"].as_str().unwrap();
    let error = server
        .request(
            &format!("runs/{id}/github-comments"),
            None,
            StatusCode::CONFLICT,
        )
        .await;
    assert!(error["error"].as_str().unwrap().contains("no GitHub link"));
    server.wait(id).await;
}

#[tokio::test]
async fn stale_preview_and_failed_pr_fetch_leave_no_task() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let base = git(root, &["rev-parse", "HEAD"]);
    let head = "a".repeat(40);
    let details = json!({"baseRefOid":base,"headRefOid":head,"state":"OPEN","title":"Change data",
        "baseRefName":"main","headRefName":"topic","additions":1,"deletions":0,"changedFiles":1});
    let server = Server::start(with_gh(root, &format!("echo '{details}'")));
    let ws = server.get("workspace").await;
    let url = "https://github.com/acme/widgets/pull/17";
    let preview = server.post("github-preview", &json!({"url":url})).await;
    let mut launch = json!({"workflow":"feature","goal":"","source":preview["source"],"branch":"main",
        "baseSha":ws["baseSha"],"workflowDigest":ws["workflowDigest"]});
    launch["source"]["headRefOid"] = json!("b".repeat(40));
    let error = server
        .request("runs", Some(&launch), StatusCode::CONFLICT)
        .await;
    assert!(error["error"].as_str().unwrap().contains("preview"));
    assert_eq!(server.get("runs").await, json!([]));
    let config =
        format!("{WORKFLOW}  audit:\n    type: code-review\n    review: {{roles: [reviewer]}}\n");
    fs::write(root.join("workflows.yaml"), config).unwrap();
    git(root, &["commit", "-am", "Add review"]);
    let ws = server.get("workspace").await;
    let launch = json!({"workflow":"audit","goal":"Check data","source":preview["source"],"branch":"main",
        "baseSha":ws["baseSha"],"workflowDigest":ws["workflowDigest"]});
    let error = server
        .request("runs", Some(&launch), StatusCode::CONFLICT)
        .await;
    assert!(error["error"].as_str().unwrap().contains("Cannot fetch"));
    assert_eq!(server.get("runs").await, json!([]));
}

#[tokio::test]
async fn code_review_checks_out_the_pull_request_without_changing_the_checkout() {
    let temp = tempfile::tempdir().unwrap();
    let remote = &repo(&temp);
    fs::write(
        remote.join("workflows.yaml"),
        r#"apiVersion: spectl/v1alpha1
kind: Workflows
defaults: { runtime: custom }
roles:
  reviewer:
    command:
      run: |
        test "$(cat src/data)" = proposed || exit 1
        input="$(cat)"
        case "$input" in
          *'"github":'*) echo "$input" | grep -q '"goal":"Focus on parsing"' || exit 1 ;;
        esac
        case "$input" in
          *base-only*|*initial*) exit 1 ;;
          *-shared*+proposed*) echo '{"approved":true,"findings":[],"verificationNote":"Checked PR"}' ;;
          *) exit 1 ;;
        esac
workflows:
  code-review:
    review: { requires: [], roles: [reviewer] }
"#,
    )
    .unwrap();
    git(remote, &["commit", "-am", "Configure code review"]);
    git(remote, &["clone", "--no-local", ".", "../checkout"]);
    let root = &temp.path().join("checkout");
    fs::write(remote.join("src/data"), "shared\n").unwrap();
    git(remote, &["commit", "-am", "shared"]);
    git(remote, &["switch", "-c", "release"]);
    fs::write(remote.join("src/data"), "base-only\n").unwrap();
    git(remote, &["commit", "-am", "advance base"]);
    let base = git(remote, &["rev-parse", "HEAD"]);
    git(remote, &["switch", "-c", "topic", "HEAD~1"]);
    fs::write(remote.join("src/data"), "proposed\n").unwrap();
    git(remote, &["commit", "-am", "proposed"]);
    let head = git(remote, &["rev-parse", "HEAD"]);

    let response = json!({"baseRefOid":base,"headRefOid":head,"state":"OPEN","title":"Improve parser",
        "body":"PR details","baseRefName":"release","headRefName":"topic","additions":1,"deletions":1,"changedFiles":1});
    let script = format!(
        r#"
        case "$1" in
          pr) echo '{response}' ;;
          api) cat >/dev/null; echo '{{"state":"APPROVED","id":45,"commit_id":"{head}"}}' ;;
          *) exit 1 ;;
        esac"#
    );
    git(
        root,
        &[
            "config",
            &format!("url.file://{}.insteadOf", remote.display()),
            "https://x-access-token@github.com/AfterShip/clickhouse-sql-parser.git",
        ],
    );
    fs::write(root.join("src/data"), "staged\n").unwrap();
    git(root, &["add", "src/data"]);
    fs::write(root.join("src/data"), "local\n").unwrap();
    let refs = git(root, &["show-ref", "--head"]);
    let worktrees = git(root, &["worktree", "list", "--porcelain"]);
    let output = with_gh(root, &script)
        .args([
            "run",
            "--type",
            "code-review",
            "--goal",
            "https://github.com/AfterShip/clickhouse-sql-parser/pull/373",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let server = Server::start(with_gh(root, &script));
    let url = "https://github.com/AfterShip/clickhouse-sql-parser/pull/373";
    let preview = server
        .post(
            "github-preview",
            &json!({"url":format!("{url}/files?diff=split")}),
        )
        .await;
    assert_eq!(preview["source"]["url"], url);
    assert_eq!(preview["source"]["headRefOid"], head);
    assert_eq!(preview["changedFiles"], 1);
    let ws = server.get("workspace").await;
    let launch = json!({"workflow":"code-review","goal":"Focus on parsing","source":preview["source"],
        "branch":"main","baseSha":ws["baseSha"],"workflowDigest":ws["workflowDigest"]});
    let started = server.post("runs", &launch).await;
    let id = started["runId"].as_str().unwrap();
    let task = server.wait(id).await;
    assert_eq!(task["status"]["state"], "PASSED", "{task}");
    assert_eq!(task["status"]["goal"], "Improve parser");
    assert_eq!(task["trace"]["githubInstructions"], "Focus on parsing");
    assert_eq!(task["trace"]["pullRequest"]["url"], url);
    let result = server.post(&format!("runs/{id}/github-reviews"), &json!({
        "revision":task["revision"], "headRefOid":head, "event":"APPROVE", "body":"", "findings":[]
    })).await;
    assert_eq!(result["reviewId"], 45);
    assert_eq!(git(root, &["show-ref", "--head"]), refs);
    assert_eq!(git(root, &["worktree", "list", "--porcelain"]), worktrees);
    assert_eq!(git(root, &["show", ":src/data"]), "staged");
    assert_eq!(
        fs::read_to_string(root.join("src/data")).unwrap(),
        "local\n"
    );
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
    assert_eq!(workflow["workflows"]["feature"]["type"], "feature");
    assert_eq!(workflow["workflows"]["code-review"]["type"], "code-review");
    assert_eq!(fixes["type"], "fixes");
    assert_eq!(fixes["reproduce"]["requires"], json!([]));
    assert_eq!(fixes["research"]["requires"], json!(["reproduce"]));
    assert_eq!(fixes["implement"]["requires"], json!(["research"]));
    assert_eq!(fixes["verify"]["requires"], json!(["implement"]));
    assert_eq!(fixes.as_object().unwrap().len(), 5);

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
    let server = Server::new(root);
    let stopped = server
        .get(&format!(
            "runs/{}",
            not_reproduced["runId"].as_str().unwrap()
        ))
        .await;
    let attempt = &stopped["trace"]["activities"][0]["response"];
    assert_eq!(attempt["attemptedScript"], "true");
    assert_eq!(attempt["reproduced"], false);
    assert!(attempt.get("regressionScript").is_none());
    assert_eq!(attempt["commands"][0]["exitCode"], 0);
    assert_eq!(attempt["commands"][0]["stdout"], "");
    assert_eq!(attempt["commands"][0]["stderr"], "");
    for (run, before, after) in [
        (&ineffective, "passed", None),
        (&broken_test, "error", None),
        (&still_red, "failed", Some("failed")),
        (&status, "failed", Some("passed")),
    ] {
        let task = server
            .get(&format!("runs/{}", run["runId"].as_str().unwrap()))
            .await;
        let verify = task["trace"]["activities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["stage"] == "verify" && a["shard"].is_string())
            .unwrap();
        let replay = &verify["response"]["replay"];
        assert_eq!(replay["beforeFix"][0]["status"], before);
        assert_eq!(replay["afterFix"][0]["status"].as_str(), after);
    }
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

fn run_go_fix(name: &str, stage: &str, check: &str) -> Value {
    let temp = tempfile::tempdir().unwrap();
    let root = &init_repo(&temp);
    fs::write(root.join("go.mod"), "module example.org/service\n").unwrap();
    // Simulate go test -v so the CLI suite needs no Go installation.
    let command = format!(
        "{check}; if grep -qx fixed src/data; then echo PASS {name}; else echo FAIL {name}; exit 1; fi"
    );
    let report = json!({"summary":"Fixed data","assumptions":[],"selfVerified":true,
        "regressionTests":[{"file":"src/manager_test.go","name":name,"command":command,
            "failure":"FAIL","success":"PASS"}]});
    let developer = format!(
        r#"
        cat > src/manager_test.go <<'GO'
package manager
import "testing"
func TestHandler(t *testing.T) {{
    for _, mode := range []string{{"single", "batch"}} {{
        t.Run(mode, func(t *testing.T) {{}})
    }}
}}
GO
        git add src/manager_test.go
        echo fixed > src/data
        {stage}
        echo '{report}'
    "#
    );
    let workflow = json!({
        "apiVersion":"spectl/v1alpha1","kind":"Workflows",
        "defaults":{"runtime":"custom","maxRounds":1},
        "roles":{
            "reproducer":{"command":{"run":r#"echo '{"summary":"Stale","reproduced":true,"regressionScript":"grep -qx fixed src/data"}'"#}},
            "developer":{"command":{"run":developer}}
        },
        "workflows":{"fixes":{
            "reproduce":{"kind":"research","roles":["reproducer"]},
            "implement":{"requires":["reproduce"],"roles":["developer"]},
            "verify":{"requires":["implement"],"checks":[{"id":"data","script":{"run":"grep -qx fixed src/data"}}]}
        }}
    });
    fs::write(root.join("workflows.yaml"), workflow.to_string()).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "Go regression"]);
    run_workflow(root, "fixes").1
}

#[test]
fn fixes_recognizes_table_driven_go_subtests() {
    let status = run_go_fix("TestHandler/single", "", "test -s src/manager_test.go");
    assert_eq!(status["state"], "PASSED", "{status}");

    for name in ["TestOther/single", "TestHandler/sing"] {
        let status = run_go_fix(name, "", "true");
        assert_eq!(status["state"], "FAST_FAIL", "{status}");
    }
}

#[test]
fn fixes_replays_staged_go_test_dependencies() {
    // Even accidentally staging the fix must leave the original behavior in the baseline.
    let status = run_go_fix(
        "TestHandler",
        "echo require example.org/kfake v1.0.0 >> go.mod; echo checksum > go.sum; git add go.mod go.sum src/data",
        "grep -q kfake go.mod && grep -qx checksum go.sum || exit 2",
    );
    assert_eq!(status["state"], "PASSED", "{status}");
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
                echo '{"summary":"Stale data","reproduced":true,"regressionScript":"cat src/data; echo checking >&2; grep -qx fixed src/data"}'
            "#}},
            "researcher":{"command":{"run":r#"echo '{"summary":"Missing update"}'"#}},
            "developer":{"writablePaths":["src/**"],"command":{"run":r#"
                request=$(cat)
                case "$request" in
                  *'"round":1'*)
                    echo 'echo test_log >&2; if grep -qx fixed src/data; then echo fresh_data_pass; else echo fresh_data_fail; exit 1; fi' > src/test.sh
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
            "verify":{"requires":["implement"],"mode":"parallel","checks":[{"id":"index","script":{"run":r#"
                if [ "$SHARD" = integrated ] && [ ! -s src/index ]; then echo 'missing index' >&2; exit 1; fi
            "#}},{"id":"parallel","script":{"run":"echo separate; echo diagnostic >&2"}}]}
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
            assert_eq!(
                activities[0]["response"]["regressionScript"],
                "cat src/data; echo checking >&2; grep -qx fixed src/data"
            );
            for (i, data, code) in [
                (0, "initial\n", 1),
                (3, "incomplete\n", 1),
                (5, "fixed\n", 0),
            ] {
                let cmd = &activities[i]["response"]["commands"][0];
                assert_eq!(
                    cmd["command"],
                    activities[0]["response"]["regressionScript"]
                );
                assert_eq!(cmd["stdout"], data);
                assert_eq!(cmd["stderr"], "checking\n");
                assert_eq!(cmd["exitCode"], code);
            }
            assert_eq!(
                activities[3]["response"]["commands"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
            for (i, phase, output, code) in [
                (1, "beforeFix", "fresh_data_fail\n", 1),
                (2, "afterFix", "fresh_data_pass\n", 0),
            ] {
                let cmd = &activities[5]["response"]["commands"][i];
                assert_eq!(cmd["phase"], phase);
                assert_eq!(cmd["command"], "sh src/test.sh");
                assert_eq!(cmd["stdout"], output);
                assert_eq!(cmd["stderr"], "test_log\n");
                assert_eq!(cmd["exitCode"], code);
            }
            let integrated = &activities[6]["response"]["commands"];
            assert_eq!(integrated[1]["stdout"], "fresh_data_pass\n");
            assert_eq!(integrated[2]["name"], "index");
            assert_eq!(integrated[2]["stderr"], "missing index\n");
            assert_eq!(integrated[3]["name"], "parallel");
            assert_eq!(integrated[3]["stdout"], "separate\n");
            assert_eq!(integrated[3]["stderr"], "diagnostic\n");
            assert_eq!(activities[9]["response"]["commands"][2]["stderr"], "");
            let passed = json!({"status":"passed"});
            let failed = json!({"status":"failed","exitCode":1});
            assert_eq!(
                activities[3]["response"]["replay"],
                json!({
                    "reproduction":[failed], "beforeFix":[], "afterFix":[]
                })
            );
            for i in [5, 8] {
                assert_eq!(
                    activities[i]["response"]["replay"],
                    json!({
                        "reproduction":[passed], "beforeFix":[failed], "afterFix":[passed]
                    })
                );
            }
            for i in [6, 9] {
                assert_eq!(
                    activities[i]["response"]["replay"],
                    json!({
                        "reproduction":[passed], "beforeFix":[], "afterFix":[passed]
                    })
                );
            }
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
async fn fixes_streams_each_check_before_the_command_finishes() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let workflow = json!({
        "apiVersion":"spectl/v1alpha1","kind":"Workflows",
        "defaults":{"runtime":"custom","shardEnv":{"SYNC":temp.path(),"TEST_API_KEY":"private-value"}},
        "roles":{
            "reproducer":{"command":{"run":r#"
                echo '{"summary":"Stale data","reproduced":true,"regressionScript":"sh src/repro.sh"}'
            "#}},
            "researcher":{"command":{"run":r#"echo '{"summary":"Missing update"}'"#}},
            "developer":{"writablePaths":["src/**"],"command":{"run":r#"
                echo 'echo testing >&2; if grep -qx fixed src/data; then echo fresh_pass; else echo fresh_fail; exit 1; fi' >src/test.sh
                git add src/test.sh
                echo fixed >src/data
                echo '{"summary":"Refresh","assumptions":[],"selfVerified":true,"regressionTests":[{"file":"src/test.sh","name":"fresh","command":"sh src/test.sh","failure":"fresh_fail","success":"fresh_pass"}]}'
            "#}}
        },
        "workflows":{"fixes":{
            "reproduce":{"kind":"research","roles":["reproducer"]},
            "research":{"requires":["reproduce"],"roles":["researcher"]},
            "implement":{"requires":["research"],"roles":["developer"]},
            "verify":{"requires":["implement"],"mode":"parallel","checks":[
                {"id":"one","script":{"run":r#"printf one; printf first >&2; while test -f "$SYNC/checks"; do sleep 0.1; done"#}},
                {"id":"two","script":{"run":r#"printf two; printf second >&2; while test -f "$SYNC/checks"; do sleep 0.1; done"#}}
            ]}
        }}
    });
    fs::write(root.join("workflows.yaml"), workflow.to_string()).unwrap();
    fs::write(
        root.join("src/repro.sh"),
        r#"
        echo start >&2
        sleep 0.1
        cat src/data
        sleep 0.1
        printf diagnosticprivate- >&2
        while test -f "$SYNC/$(cat src/data)"; do sleep 0.1; done
        echo value >&2
        sleep 0.1
        printf done
        grep -qx fixed src/data
    "#,
    )
    .unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "Pause running checks"]);
    for gate in ["initial", "fixed", "checks"] {
        fs::write(temp.path().join(gate), "").unwrap();
    }
    let server = Server::new(root);
    let ws = server.get("workspace").await;
    let launch = json!({"branch":"main","baseSha":ws["baseSha"],"workflow":"fixes",
        "goal":"Refresh data","workflowDigest":ws["workflowDigest"]});
    let started = server.post("runs", &launch).await;
    let id = started["runId"].as_str().unwrap();
    let path = format!("runs/{id}");
    for gate in ["initial", "fixed", "checks"] {
        let active = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let task = server.get(&path).await;
                let activities = task["trace"]["activities"].as_array().unwrap();
                if let Some(a) = activities.last() {
                    let cmds = &a["liveChecks"];
                    let ready = if gate == "checks" {
                        cmds[3]["stderr"] == "first" && cmds[4]["stderr"] == "second"
                    } else {
                        cmds[0]["stdout"] == format!("{gate}\n")
                            && cmds[0]["stderr"] == "start\ndiagnostic"
                    };
                    if ready {
                        break a.clone();
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("no command output while the script was paused");
        assert!(active["endMs"].is_null() && active.get("response").is_none());
        let cmds = &active["liveChecks"];
        if gate == "checks" {
            assert_eq!(cmds[0]["exitCode"], 0);
            assert_eq!(cmds[1]["stdout"], "fresh_fail\n");
            assert_eq!(cmds[2]["stdout"], "fresh_pass\n");
            assert_eq!(cmds[3]["stdout"], "one");
            assert_eq!(cmds[4]["stdout"], "two");
            assert_eq!(cmds[3]["running"], true);
            assert_eq!(cmds[4]["running"], true);
        } else {
            assert_eq!(cmds[0]["running"], true);
            assert_eq!(cmds[0]["output"], format!("start\n{gate}\ndiagnostic"));
        }
        fs::remove_file(temp.path().join(gate)).unwrap();
    }
    let task = server.wait(id).await;
    assert_eq!(task["status"]["state"], "PASSED");
    let activities = &task["trace"]["activities"];
    assert_eq!(
        activities[0]["response"]["commands"][0]["stderr"],
        "start\ndiagnostic[masked-secret]\n"
    );
    for (i, value) in [(0, "initial"), (3, "fixed")] {
        let cmd = &activities[i]["response"]["commands"][0];
        assert_eq!(
            cmd["output"],
            format!("start\n{value}\ndiagnostic[masked-secret]\ndone")
        );
        assert_eq!(cmd["stdout"], format!("{value}\ndone"));
    }
    assert!(!activities.to_string().contains("liveChecks"));
    assert_eq!(activities[3]["response"]["commands"][4]["stderr"], "second");
}

#[tokio::test]
async fn web_bundles_runtime_icons_markdown_and_syntax_highlighting() {
    let temp = tempfile::tempdir().unwrap();
    let server = Server::new(&repo(&temp));
    for (path, expected) in [
        ("/claude.svg", "#D97757"),
        ("/codex.svg", "#3941FF"),
        ("/", r#"type="module""#),
        ("/", r#"src="/app.js""#),
        ("/", r#"href="/app.css""#),
        ("/", r#"<aside id="tasks" aria-label="Tasks">"#),
        ("/app.js", "/api/v1/"),
        ("/app.js", ".languages.bash"),
        ("/app.js", ".languages.log"),
        ("/app.css", ".token-keyword"),
        ("/app.css", ".hljs-keyword"),
        ("/app.css", ".d2h-file-wrapper"),
        ("/licenses.txt", "highlight.js"),
        ("/licenses.txt", "LobeHub"),
        ("/licenses.txt", "MarkedJS"),
        ("/licenses.txt", "Lea Verou"),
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
async fn claude_design_uses_the_structured_plan_instead_of_free_text() {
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
cat <<'EVENTS'
{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","id":"plan","input":{"command":"cat src/data"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"plan","content":"initial"}]},"tool_use_result":{"stdout":"initial","stderr":"plan warning"}}
EVENTS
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
    let status: Value = serde_json::from_slice(&result.stdout).unwrap();
    let task = Server::new(root)
        .get(&format!("runs/{}", status["runId"].as_str().unwrap()))
        .await;
    let design = &task["trace"]["activities"][1]["response"];
    assert_eq!(design["summary"], "Plan");
    assert_eq!(
        design["commands"],
        json!([{"command":"cat src/data","stdout":"initial","stderr":"plan warning",
            "output":"initial\nplan warning","orderUnavailable":true,"passed":true}])
    );
}

#[tokio::test]
async fn trace_preserves_the_reviewers_assigned_to_a_shard() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let path = root.join("workflows.yaml");
    let mut workflow = spectl_core::loader::load_document_file(&path, "workflows.yaml")
        .unwrap()
        .to_serde_json();
    let reviewers = json!(["correctness", "security"]);
    let plan = json!({
        "apiVersion":"spectl/v1alpha1", "kind":"FlowPlan", "goal":"Update data",
        "design":{"summary":"Plan", "contracts":[]},
        "shards":[{
            "id":"data", "role":"developer", "title":"Data", "reviewRoles":reviewers,
            "ownedPaths":["src/data"], "designNotes":"Update data", "acceptanceCriteria":["Updated"]
        }]
    });
    let roles = &mut workflow["roles"];
    roles["planner"] = json!({"command":{"run":format!("cat >/dev/null; echo '{plan}'")}});
    roles["correctness"] = roles["reviewer"].clone();
    roles["security"] = roles["reviewer"].clone();
    // Keep each adapter running until the web server has published both streams.
    let watched = ["planner", "correctness", "security"];
    for role in watched {
        let gate = temp.path().join(role);
        fs::write(&gate, "").unwrap();
        let script = &mut roles[role]["command"]["run"];
        *script = json!(format!(
            "{}\nprintf '{role}' >&2\nwhile [ -f '{}' ]; do sleep 0.1; done",
            script.as_str().unwrap(),
            gate.display()
        ));
    }
    let feature = &mut workflow["workflows"]["feature"];
    feature["design"] = json!({"roles":["planner"], "requires":["research"]});
    feature["implement"]["requires"] = json!(["design"]);
    feature["review"]["roles"] = json!(["reviewer", "correctness", "security"]);
    feature["review"]["mode"] = json!("parallel");
    fs::write(path, workflow.to_string()).unwrap();
    git(root, &["commit", "-am", "Assign a subset of reviewers"]);

    let server = Server::new(root);
    let ws = server.get("workspace").await;
    let launch = json!({
        "branch":"main", "baseSha":git(root, &["rev-parse", "HEAD"]),
        "workflow":"feature", "goal":"Update data", "workflowDigest":ws["workflowDigest"]
    });
    let started = server.post("runs", &launch).await;
    let id = started["runId"].as_str().unwrap();
    for role in watched {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let task = server.get(&format!("runs/{id}")).await;
                let turns = task["trace"]["activities"].as_array().unwrap();
                if let Some(turn) = turns.iter().find(|a| a["role"] == role) {
                    let cmd = &turn["liveCommands"][0];
                    if cmd["stderr"].as_str().is_some_and(|s| s.ends_with(role))
                        && cmd["stdout"].as_str().is_some_and(|s| s.contains('{'))
                    {
                        assert!(turn["endMs"].is_null());
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        fs::remove_file(temp.path().join(role)).unwrap();
    }
    let task = server.wait(id).await;
    assert_eq!(task["status"]["state"], "PASSED", "{task}");
    assert_eq!(task["trace"]["shards"][0]["reviewRoles"], reviewers);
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
    let cmd = &research["commands"][0];
    assert!(
        cmd["stdout"]
            .as_str()
            .unwrap()
            .contains("Checked **existing** behavior")
    );
    assert_eq!(cmd["stderr"], "");
    assert_eq!(cmd["exitCode"], 0);
    assert_eq!(research["citations"], json!(["src/data"]));
    assert_eq!(research["constraints"], json!(["Keep the format"]));
    for (round, value) in [(1, "first"), (2, "revised")] {
        let turn = activities
            .iter()
            .find(|a| a["role"] == "developer" && a["round"] == round)
            .unwrap();
        assert_eq!(turn["response"]["assumptions"], json!([value]));
        assert_eq!(turn["response"]["selfVerified"], true);
        let cmd = &turn["response"]["commands"][0];
        assert_eq!(cmd["stderr"], format!("{value}\n"));
        assert!(cmd["stdout"].as_str().unwrap().contains(value));
        assert_eq!(
            cmd["command"],
            "bash --noprofile --norc -eo pipefail agent.sh"
        );
        let review = activities
            .iter()
            .find(|a| a["role"] == "reviewer" && a["round"] == round)
            .unwrap();
        let cmd = &review["response"]["commands"][0];
        assert_eq!(cmd["stderr"], format!("{value}\n"));
        assert_eq!(cmd["exitCode"], 0);
        let verdict: Value = serde_json::from_str(cmd["stdout"].as_str().unwrap()).unwrap();
        assert_eq!(verdict["approved"], round == 2);
        assert_eq!(review["passed"], round == 2);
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
async fn asking_the_agent_adds_versions_to_the_task_and_keeps_earlier_candidates() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let workflow = WORKFLOW.replace(
        "case \"$request\" in *'\"round\":1'*) echo first ;; *) echo revised ;; esac > src/data",
        r#"case "$request" in
          *"Add an index"*)
            grep -qx adjusted src/data || exit 1
            echo "$request" | grep -q '"originalGoal":"Update data"' || exit 1
            echo "$request" | grep -q '"request":"Address the inline comments"' || exit 1
            echo ready > src/index ;;
          *"Change the new value"*)
            grep -qx revised src/data || exit 1
            echo "$request" | grep -q 'Keep the old format' || exit 1
            echo "$request" | grep -q '"path":"src/data"' || exit 1
            echo "$request" | grep -q '"side":"LEFT"' || exit 1
            echo adjusted > src/data ;;
          *) echo revised > src/data ;;
        esac"#,
    );
    fs::write(root.join("workflows.yaml"), workflow).unwrap();
    git(root, &["commit", "-am", "Handle user feedback"]);
    let server = Server::new(root);
    let ws = server.get("workspace").await;
    let mut launch = json!({"branch":"main","baseSha":ws["baseSha"],"workflow":"feature",
        "goal":"Update data","workflowDigest":ws["workflowDigest"]});
    let run = server.post("runs", &launch).await;
    let id = run["runId"].as_str().unwrap();
    let original = server.wait(id).await;
    let sha = &original["candidateSha"];
    launch["goal"] = json!("");
    launch["followUp"] = json!({"runId":id,"candidateSha":sha,"comments":[]});
    for (key, value) in [
        ("empty", json!([])),
        (
            "blank",
            json!([{"path":"src/data","side":"RIGHT","line":1,"body":"  "}]),
        ),
        (
            "missing",
            json!([{"path":"src/other","side":"RIGHT","line":1,"body":"edit"}]),
        ),
        (
            "outside",
            json!([{"path":"src/data","side":"LEFT","line":2,"body":"edit"}]),
        ),
    ] {
        launch["followUp"]["comments"] = value;
        server
            .keyed_request("runs", Some(&launch), StatusCode::CONFLICT, key)
            .await;
    }
    launch["followUp"]["comments"] = json!([
        {"path":"src/data","side":"LEFT","line":1,"body":"Keep the old format"},
        {"path":"src/data","side":"RIGHT","line":1,"body":"Change the new value"}
    ]);
    let mut stale = launch.clone();
    stale["followUp"]["candidateSha"] = ws["baseSha"].clone();
    server
        .keyed_request("runs", Some(&stale), StatusCode::CONFLICT, "stale")
        .await;
    assert_eq!(server.get("runs").await.as_array().unwrap().len(), 1);

    fs::write(root.join("src/data"), "local edits\n").unwrap();
    let next = server
        .keyed_request("runs", Some(&launch), StatusCode::OK, "inline")
        .await;
    assert_eq!(
        next,
        server
            .keyed_request("runs", Some(&launch), StatusCode::OK, "inline")
            .await
    );
    let child = next["runId"].as_str().unwrap();
    assert_ne!(child, id);
    let adjusted = server.wait(child).await;
    assert_eq!(adjusted["delivery"], "pending_review", "{adjusted}");
    assert_eq!(adjusted["trace"]["followUp"]["runId"], id);
    assert_eq!(
        adjusted["trace"]["followUp"]["comments"],
        launch["followUp"]["comments"]
    );
    assert_eq!(adjusted["trace"]["reviews"][0]["verdict"]["approved"], true);
    assert_eq!(adjusted["status"]["integratedVerify"]["passed"], true);
    let first = server.get(&format!("runs/{id}")).await;
    for key in ["status", "trace", "candidateSha", "delivery"] {
        assert_eq!(first[key], original[key]);
    }
    assert_eq!(
        git(
            root,
            &[
                "rev-parse",
                &format!("{}^", adjusted["candidateSha"].as_str().unwrap())
            ]
        ),
        *sha
    );

    launch["goal"] = json!("Add an index");
    launch["followUp"] =
        json!({"runId":child,"candidateSha":adjusted["candidateSha"],"comments":[]});
    let next = server
        .keyed_request("runs", Some(&launch), StatusCode::OK, "message")
        .await;
    let last = next["runId"].as_str().unwrap();
    let finished = server.wait(last).await;
    assert_eq!(finished["delivery"], "pending_review", "{finished}");
    let changes = server.get(&format!("runs/{last}/changes")).await;
    assert_eq!(changes["baseSha"], ws["baseSha"]);
    let delta = server.get(&format!("runs/{last}/follow-up-diff")).await;
    let delta = delta["patch"].as_str().unwrap();
    assert!(delta.contains("+ready") && !delta.contains("src/data"));
    let patch = changes["patch"].as_str().unwrap();
    assert!(patch.contains("-initial") && patch.contains("+adjusted") && patch.contains("+ready"));
    assert_eq!(
        fs::read_to_string(root.join("src/data")).unwrap(),
        "local edits\n"
    );
    git(root, &["restore", "src/data"]);
    server
        .post(
            &format!("runs/{last}/landings"),
            &json!({
                "branch":"main","baseSha":ws["baseSha"],"candidateSha":finished["candidateSha"]
            }),
        )
        .await;
    assert_eq!(git(root, &["show", "HEAD:src/data"]), "adjusted");
    assert_eq!(git(root, &["show", "HEAD:src/index"]), "ready");
    launch["followUp"] =
        json!({"runId":last,"candidateSha":finished["candidateSha"],"comments":[]});
    server
        .keyed_request("runs", Some(&launch), StatusCode::CONFLICT, "landed")
        .await;

    let tasks = server.get("runs").await;
    assert_eq!(tasks.as_array().unwrap().len(), 1);
    let row = &tasks[0];
    assert_eq!(row["runId"], id);
    assert_eq!(row["goal"], "Update data");
    assert_eq!(row["version"], 3);
    assert_eq!(row["delivery"], "landed");
    assert_eq!(row["pending"], false);
    let detail = server.get(&format!("runs/{last}")).await;
    assert_eq!(detail["taskId"], id);
    assert_eq!(detail["taskRevision"], row["revision"]);
    let versions: Vec<_> = detail["versions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| (&v["runId"], &v["previousRunId"]))
        .collect();
    assert_eq!(
        versions,
        [
            (&json!(id), &Value::Null),
            (&json!(child), &json!(id)),
            (&json!(last), &json!(child)),
        ]
    );

    let revision = json!({"revision":row["revision"]});
    server
        .request(
            &format!("runs/{child}/delete"),
            Some(&json!({"revision":adjusted["revision"]})),
            StatusCode::CONFLICT,
        )
        .await;
    server.post(&format!("runs/{id}/delete"), &revision).await;
    assert_eq!(server.get("runs").await, json!([]));
    server
        .request(&format!("runs/{last}"), None, StatusCode::CONFLICT)
        .await;
}

#[tokio::test]
async fn confirmed_versions_open_and_update_one_pull_request_without_forcing() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let workflow = WORKFLOW.replace(
        "case \"$request\" in *'\"round\":1'*) echo first ;; *) echo revised ;; esac > src/data",
        r#"case "$request" in
          *"Add an index"*) echo ready > src/index ;;
          *) echo revised > src/data ;;
        esac"#,
    );
    fs::write(root.join("workflows.yaml"), workflow).unwrap();
    git(root, &["commit", "-am", "Configure agents"]);
    let remote = &temp.path().join("remote.git");
    git(root, &["clone", "--bare", ".", "../remote.git"]);
    fs::write(root.join("notes"), "local\n").unwrap();
    git(root, &["add", "notes"]);
    git(root, &["commit", "-m", "Add local notes"]);
    git(
        root,
        &[
            "config",
            "remote.origin.url",
            "git@github.com:acme/data.git",
        ],
    );
    git(
        root,
        &[
            "config",
            &format!("url.file://{}.insteadOf", remote.display()),
            "https://x-access-token@github.com/acme/data.git",
        ],
    );
    // The first request to open a PR fails after the branch was pushed.
    let url = "https://github.com/acme/data/pull/51";
    let script = format!(
        r#"
        head=$(git --git-dir='{remote}' rev-parse refs/heads/spectl/data 2>/dev/null)
        case "$*" in
          "api --hostname github.com user --jq .login") echo mona ;;
          "pr list "*) echo '[]' ;;
          "pr view {url} "*) echo "{{\"baseRefOid\":\"$head\",\"headRefOid\":\"$head\",\"state\":\"OPEN\"}}" ;;
          "api --hostname github.com --method POST repos/acme/data/pulls --input -")
            test -f '{payload}' || {{ cat > '{payload}'; exit 1; }}
            cat > '{payload}'
            echo "{{\"html_url\":\"{url}\",\"head\":{{\"sha\":\"$head\"}}}}" ;;
          *) exit 1 ;;
        esac"#,
        remote = remote.display(),
        payload = temp.path().join("payload.json").display(),
    );
    let server = Server::start(with_gh(root, &script));
    let ws = server.get("workspace").await;
    assert_eq!(ws["githubRepo"], "acme/data");
    let mut launch = json!({"branch":"main","baseSha":ws["baseSha"],"workflow":"feature",
        "goal":"Update data","workflowDigest":ws["workflowDigest"]});
    let started = server.post("runs", &launch).await;
    let id = started["runId"].as_str().unwrap();
    let first = server.wait(id).await;
    assert_eq!(first["delivery"], "pending_review", "{first}");

    let refs = git(remote, &["show-ref"]);
    let path = format!("runs/{id}/pull-request");
    let preview = server.get(&path).await;
    assert_eq!(preview["repo"], "acme/data");
    assert_eq!(preview["account"], "mona");
    assert_eq!(preview["base"], "main");
    assert_eq!(preview["unpushed"].as_array().unwrap().len(), 1);
    assert_eq!(preview["unpushed"][0]["subject"], "Add local notes");
    let mut request = json!({"candidateSha":first["candidateSha"],"title":"Update data","body":"Refresh it.",
        "open":{"branch":"main","base":"main","draft":true}});
    server
        .request(&path, Some(&request), StatusCode::CONFLICT)
        .await;
    assert_eq!(git(remote, &["show-ref"]), refs);

    request["open"]["branch"] = json!("spectl/data");
    server
        .request(&path, Some(&request), StatusCode::CONFLICT)
        .await;
    let head = git(remote, &["rev-parse", "spectl/data"]);
    assert_eq!(server.post(&path, &request).await["url"], url);
    assert_eq!(git(remote, &["rev-parse", "spectl/data"]), head);
    let payload: Value =
        serde_json::from_str(&fs::read_to_string(temp.path().join("payload.json")).unwrap())
            .unwrap();
    assert_eq!(
        payload,
        json!({"title":"Update data","body":"Refresh it.","head":"spectl/data","base":"main","draft":true})
    );
    let tree =
        |repo: &Path, revision: &str| git(repo, &["rev-parse", &format!("{revision}^{{tree}}")]);
    let candidate = first["candidateSha"].as_str().unwrap();
    assert_eq!(tree(remote, &head), tree(root, candidate));
    assert_eq!(
        git(remote, &["log", "-1", "--format=%P %an %ae %s", &head]),
        format!(
            "{} test test@local Update data",
            ws["baseSha"].as_str().unwrap()
        )
    );
    let row = &server.get("runs").await[0];
    assert_eq!(row["pending"], false);
    assert_eq!(row["openedPullRequest"]["url"], url);

    launch["goal"] = json!("Add an index");
    launch["followUp"] = json!({"runId":id,"candidateSha":candidate,"comments":[]});
    let next = server
        .keyed_request("runs", Some(&launch), StatusCode::OK, "index")
        .await;
    let next = next["runId"].as_str().unwrap();
    let second = server.wait(next).await;
    assert_eq!(second["delivery"], "pending_review", "{second}");
    assert_eq!(second["trace"]["openedPullRequest"]["runId"], id);
    assert_eq!(server.get("runs").await[0]["pending"], true);
    let path = format!("runs/{next}/pull-request");
    let update =
        json!({"candidateSha":second["candidateSha"],"title":"Add an index","body":"","open":null});

    let edit = git(
        root,
        &["commit-tree", &tree(root, &head), "-p", &head, "-m", "Edit"],
    );
    git(
        root,
        &[
            "push",
            remote.to_str().unwrap(),
            &format!("{edit}:refs/heads/spectl/data"),
        ],
    );
    server
        .request(&path, Some(&update), StatusCode::CONFLICT)
        .await;
    assert_eq!(git(remote, &["rev-parse", "spectl/data"]), edit);
    git(remote, &["update-ref", "refs/heads/spectl/data", &head]);

    server.post(&path, &update).await;
    let updated = git(remote, &["rev-parse", "spectl/data"]);
    assert_eq!(git(remote, &["rev-parse", "spectl/data^"]), head);
    assert_eq!(
        tree(remote, &updated),
        tree(root, second["candidateSha"].as_str().unwrap())
    );
    let row = &server.get("runs").await[0];
    assert_eq!(row["pending"], false);
    assert_eq!(row["openedPullRequest"]["runId"], next);
    assert_eq!(git(root, &["rev-parse", "HEAD"]), ws["baseSha"]);
}

#[tokio::test]
async fn follow_up_replays_the_original_fix_checks_without_reproducing_on_fixed_code() {
    let temp = tempfile::tempdir().unwrap();
    let root = &init_repo(&temp);
    fs::write(root.join("workflows.yaml"), r#"apiVersion: spectl/v1alpha1
kind: Workflows
defaults:
  runtime: custom
roles:
  reproducer:
    command:
      run: |
        grep -qx initial src/data || exit 1
        echo '{"summary":"Stale data","reproduced":true,"regressionScript":"grep -qx fixed src/data"}'
  developer:
    writablePaths: ["src/**"]
    command:
      run: |
        request=$(cat)
        case "$request" in
          *'"followUp"'*)
            test -f src/test.sh || exit 1
            if echo "$request" | grep -q '"round":1'; then
              echo broken > src/data
            else
              echo "$request" | grep -q 'Bug still reproduces' || exit 1
              echo fixed > src/data
              echo ready > src/index
            fi
            echo '{"summary":"Added index","assumptions":[],"selfVerified":true}' ;;
          *)
            echo 'if grep -qx fixed src/data; then echo fresh_pass; else echo fresh_fail; exit 1; fi' > src/test.sh
            git add src/test.sh
            echo fixed > src/data
            echo '{"summary":"Fixed data","assumptions":[],"selfVerified":true,"regressionTests":[{"file":"src/test.sh","name":"fresh","command":"sh src/test.sh","failure":"fresh_fail","success":"fresh_pass"}]}' ;;
        esac
workflows:
  fixes:
    type: fixes
    reproduce: {kind: research, roles: [reproducer]}
    implement: {requires: [reproduce], roles: [developer]}
    verify:
      requires: [implement]
      checks:
        - id: exists
          script: { run: "test -s src/data" }
"#).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "initial"]);
    let server = Server::new(root);
    let ws = server.get("workspace").await;
    let mut launch = json!({"branch":"main","baseSha":ws["baseSha"],"workflow":"fixes",
        "goal":"Fix stale data","workflowDigest":ws["workflowDigest"]});
    let run = server.post("runs", &launch).await;
    let id = run["runId"].as_str().unwrap();
    let parent = server.wait(id).await;
    assert_eq!(parent["delivery"], "pending_review", "{parent}");
    launch["goal"] = json!("Add the index");
    launch["followUp"] = json!({"runId":id, "candidateSha":parent["candidateSha"]});
    let next = server
        .keyed_request("runs", Some(&launch), StatusCode::OK, "fix")
        .await;
    let task = server.wait(next["runId"].as_str().unwrap()).await;
    assert_eq!(task["delivery"], "pending_review", "{task}");
    assert_eq!(task["status"]["shards"][0]["round"], 2);
    let activities = task["trace"]["activities"].as_array().unwrap();
    assert_eq!(activities[0]["stage"], "implement");
    let replay = &activities.last().unwrap()["response"]["replay"];
    assert_eq!(replay["reproduction"][0]["status"], "passed");
    assert_eq!(replay["afterFix"][0]["status"], "passed");
    assert_eq!(git(root, &["status", "--porcelain"]), "");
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
async fn live_commands_pair_with_outputs_and_survive_the_final_reply() {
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
{"type":"item.completed","item":{"type":"command_execution","id":"b","stdout":"before failure","stderr":"test-key","exit_code":1,"status":"failed"}}
{"type":"item.updated","item":{"type":"command_execution","id":"a","aggregated_output":"partial"}}
{"type":"item.completed","item":{"type":"command_execution","id":"a","aggregated_output":"full output","exit_code":0,"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"type":"agent_message","phase":"final_answer","text":"{\"summary\":\"Codex answer\"}"}}
{"type":"turn.completed"}"#,
        ),
        (
            "claude",
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"private"},{"type":"tool_use","name":"Bash","id":"c","input":{"command":"ls -l"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":[{"type":"text","text":"warning\nfile list"}]}]},"tool_use_result":{"stdout":"file list","stderr":"warning"}}"#,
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
            {"command":"cat src/data","output":"full output","exitCode":0,"passed":true},
            {"command":"echo [masked-secret]","stdout":"before failure","stderr":"[masked-secret]",
             "output":"before failure\n[masked-secret]","orderUnavailable":true,"exitCode":1,"passed":false}
        ])
    );
    assert_eq!(
        commands("analyst"),
        &json!([{"command":"ls -l","stdout":"file list","stderr":"warning","output":"warning\nfile list","passed":true}])
    );
    assert!(!live.to_string().contains("private"));
    drop(server);
    let done = Server::new(root)
        .wait(live["status"]["runId"].as_str().unwrap())
        .await;
    for activity in &done["trace"]["activities"].as_array().unwrap()[..2] {
        assert_eq!(
            &activity["response"]["commands"],
            commands(activity["role"].as_str().unwrap())
        );
    }
    let trace = done["trace"].to_string();
    assert!(trace.contains("Codex answer") && trace.contains("Claude answer"));
    for transient in ["liveCommands", "Checking files", "private", "test-key"] {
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
                    let command = &turn["liveCommands"][0];
                    assert_eq!(command["stdout"], r#"{"summary":"Started"#);
                    assert_eq!(command["stderr"], "Reading files [masked-secret]\n");
                    assert_eq!(command["output"], output);
                    assert_eq!(
                        output,
                        "Reading files [masked-secret]\n{\"summary\":\"Started"
                    );
                    break id.to_owned();
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let delete = format!("runs/{active}/delete");
    let current = server.get(&format!("runs/{active}")).await;
    server
        .request(
            &delete,
            Some(&json!({"revision":current["revision"]})),
            StatusCode::CONFLICT,
        )
        .await;
    server
        .post(&format!("runs/{active}/cancellations"), &json!({}))
        .await;
    let stopped = server.wait(&active).await;
    assert_eq!(stopped["status"]["state"], "CANCELLED");
    let command = &stopped["trace"]["activities"][0]["response"]["commands"][0];
    assert_eq!(command["stdout"], r#"{"summary":"Started"#);
    assert_eq!(command["stderr"], "Reading files [masked-secret]\n");
    assert_eq!(
        command["output"],
        "Reading files [masked-secret]\n{\"summary\":\"Started"
    );
    assert!(command["passed"].is_null());
    assert!(
        stopped["trace"]["activities"][0]
            .get("liveOutput")
            .is_none()
    );
    assert_eq!(child.wait().unwrap().code(), Some(130));
    server
        .post(&delete, &json!({"revision":stopped["revision"]}))
        .await;
    assert_eq!(server.get("runs").await, json!([]));
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(root, &["status", "--porcelain"]), "");
}

fn legacy_run(temp: &tempfile::TempDir, root: &Path) -> (std::path::PathBuf, Value) {
    let cache = spectl_workflow::workflow_cache_root(root).unwrap();
    let dir = temp
        .path()
        .join(".spectl/worktrees")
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
    (path, old)
}

#[tokio::test]
async fn data_from_earlier_releases_moves_once_no_task_uses_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp).canonicalize().unwrap();
    legacy_run(&temp, root);
    drop(Server::new(root));
    let [data, state, config, outside] =
        [".spectl", "state", "config", "outside"].map(|name| temp.path().join(name));
    let history = state.join("spectl/workflows");
    for dir in [&state.join("spectl"), &config.join("spectl"), &outside] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::rename(data.join("workflows"), &history).unwrap();
    fs::rename(
        data.join("projects.yaml"),
        config.join("spectl/projects.yaml"),
    )
    .unwrap();
    fs::remove_dir_all(&data).unwrap();
    let upgraded = || {
        let mut cmd = cli(&outside);
        cmd.env("XDG_STATE_HOME", &state)
            .env("XDG_CONFIG_HOME", &config);
        cmd
    };

    let project = fs::read_dir(&history).unwrap().next().unwrap().unwrap();
    let owner = fs::File::create(project.path().join("wf-busy.lock")).unwrap();
    fs2::FileExt::lock_exclusive(&owner).unwrap();
    let busy = upgraded().arg("status").output().unwrap();
    assert_eq!(busy.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&busy.stderr).contains("still working on a task"));
    assert!(project.path().join("tasks.sqlite3").is_file());
    drop(owner);

    let server = Server::start(upgraded());
    let projects = server.get("projects").await;
    assert_eq!(projects["projects"][0]["path"], json!(root));
    assert_eq!(projects["projects"][0]["runs"][0]["runId"], "wf-old");
    assert!(!state.join("spectl").exists());
    assert!(!config.join("spectl").exists());
}

#[tokio::test]
async fn read_only_status_then_import_legacy_history_once() {
    let temp = tempfile::tempdir().unwrap();
    let root = &temp.path().join("repo");
    fs::create_dir(root).unwrap();
    let (path, old) = legacy_run(&temp, root);
    let offline = cli(root)
        .args(["status", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&offline.stdout).unwrap(),
        old
    );
    assert!(!temp.path().join(".spectl/workflows").exists());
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
fn uncommitted_workflows_run_as_local_input() {
    runs_without_a_committed_workflow(json!(["**"]), |root| {
        assert!(cli(root).arg("init").output().unwrap().status.success());
    });
    runs_without_a_committed_workflow(json!(["storage/**"]), |root| {
        assert!(cli(root).arg("init").output().unwrap().status.success());
        let path = root.join("workflows.yaml");
        let config = fs::read_to_string(&path).unwrap();
        let limited = config.replace(
            "  backend:\n",
            "  backend:\n    writablePaths: [\"storage/**\"]\n",
        );
        assert_ne!(config, limited);
        fs::write(path, limited).unwrap();
    });
}

#[test]
fn a_project_without_workflows_runs_the_defaults() {
    runs_without_a_committed_workflow(json!(["**"]), |_| {});
}

fn runs_without_a_committed_workflow(writable: Value, prepare: impl Fn(&Path)) {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().unwrap();
    let root = &init_repo(&temp);
    fs::write(root.join("go.mod"), "module example.test/local\n").unwrap();
    fs::create_dir_all(root.join("storage/kafka")).unwrap();
    fs::write(root.join("storage/kafka/manager.go"), "package kafka\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "initial"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    prepare(root);
    let untracked = git(root, &["ls-files", "--others"]);

    for name in ["claude", "codex", "go"] {
        let path = temp.path().join(name);
        fs::write(
            &path,
            r#"#!/bin/sh
if [ "${0##*/}" = go ]; then grep -q updated storage/kafka/manager.go; exit; fi
request="$(cat)"
case "$request" in
  *"name: spectl-orchestrator"*)
    printf '%s' "$request" > "$0.orchestrator.prompt"
    echo '{"type":"result","structured_output":{"apiVersion":"spectl/v1alpha1","kind":"FlowPlan","goal":"Update data","design":{"summary":"Plan","contracts":[]},"shards":[{"id":"data","role":"backend","title":"Data","ownedPaths":["storage/kafka/**"],"designNotes":"Update data","acceptanceCriteria":["Updated"]}]}}' ;;
  *"name: spectl-backend"*)
    printf '%s' "$request" > "$0.backend.prompt"
    echo '// updated' >> storage/kafka/manager.go
    echo '{"type":"result","structured_output":{"summary":"Updated","assumptions":[],"selfVerified":true}}' ;;
  *"name: spectl-codebase"*|*"name: spectl-contracts"*)
    echo '{"type":"result","structured_output":{"summary":"Checked data"}}' ;;
  *)
    test "${0##*/}" = codex || exit 1
    printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","phase":"final_answer","text":"{\"approved\":true,\"findings\":[],\"verificationNote\":\"Checked\"}"}}' ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let output = cli(root)
        .env("PATH", format!("{}:/usr/bin:/bin", temp.path().display()))
        .args(["run", "--goal", "Update data"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let context = |name: &str| -> Value {
        let prompt = fs::read_to_string(temp.path().join(format!("{name}.prompt"))).unwrap();
        let (_, json) = prompt.split_once("Context JSON:\n").unwrap();
        serde_json::from_str(json.split("\n\n").next().unwrap()).unwrap()
    };
    assert_eq!(
        context("claude.orchestrator")["writablePathsByRole"]["backend"],
        writable
    );
    let coder = context("claude.backend");
    assert_eq!(coder["role"]["writablePaths"], writable);
    assert_eq!(coder["shard"]["ownedPaths"], json!(["storage/kafka/**"]));
    assert_eq!(coder["protectedPaths"], json!(["workflows.yaml"]));
    assert_eq!(
        fs::read_to_string(root.join("storage/kafka/manager.go")).unwrap(),
        "package kafka\n// updated\n"
    );
    assert_eq!(git(root, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(root, &["ls-files", "--others"]), untracked);
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "");
}

#[test]
fn workflow_must_match_the_base_before_agents_start() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let path = root.join("workflows.yaml");
    let edited = format!("{WORKFLOW}\n# local edit\n");
    for local in [Some(edited), None] {
        match &local {
            Some(text) => fs::write(&path, text).unwrap(),
            None => fs::remove_file(&path).unwrap(),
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
            message.contains("differs") && message.contains("base commit"),
            "{message}"
        );
        assert_eq!(fs::read_to_string(&path).ok(), local);
    }
}

fn run_workflow(root: &Path, name: &str) -> (Option<i32>, Value) {
    let output = cli(root)
        .args([
            "run",
            "--type",
            name,
            "--goal",
            "Update data",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    let status =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"));
    (output.status.code(), status)
}

#[test]
fn implementers_and_reviewers_receive_the_goal_behind_a_plan() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let plan = json!({
        "apiVersion":"spectl/v1alpha1", "kind":"FlowPlan", "goal":"Reworded",
        "design":{"summary":"Reworded", "contracts":[]},
        "shards":[{
            "id":"data", "role":"developer", "title":"Reworded", "ownedPaths":["src/data"],
            "designNotes":"Reworded", "acceptanceCriteria":["Reworded"]
        }]
    });
    let replies = [
        ("planner", plan),
        (
            "developer",
            json!({"summary":"Done", "assumptions":[], "selfVerified":true}),
        ),
        (
            "reviewer",
            json!({"approved":true, "findings":[], "verificationNote":"Fine"}),
        ),
    ];
    let path = root.join("workflows.yaml");
    let mut workflow = spectl_core::loader::load_document_file(&path, "workflows.yaml")
        .unwrap()
        .to_serde_json();
    let input = |role: &str| temp.path().join(format!("{role}.json"));
    for (role, reply) in &replies {
        let run = format!("cat >'{}'\necho '{reply}'", input(role).display());
        workflow["roles"][role] = json!({"command":{"run":run}});
    }
    let feature = &mut workflow["workflows"]["feature"];
    feature["design"] = json!({"roles":["planner"], "requires":["research"]});
    feature["implement"]["requires"] = json!(["design"]);
    fs::write(path, workflow.to_string()).unwrap();
    git(root, &["commit", "-am", "Plan the change"]);

    let (code, status) = run_workflow(root, "feature");
    assert_eq!(code, Some(0), "{status}");
    for (role, _) in &replies {
        let envelope: Value = serde_json::from_slice(&fs::read(input(role)).unwrap()).unwrap();
        assert_eq!(envelope["context"]["goal"], "Update data", "{role}");
    }
}

#[test]
fn every_review_stage_must_approve() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    let roles = r#"  approver:
    command:
      run: |
        cat >/dev/null
        echo '{"approved":true,"findings":[],"verificationNote":"Fine"}'
  auditor:
    command:
      run: |
        cat >/dev/null
        echo '{"approved":false,"findings":[{"severity":"P0","title":"Unsafe","file":"src/data","line":1,"detail":"Never ship this"}],"verificationNote":"Rejected"}'
workflows:
"#;
    let workflows = r#"    security_review: {kind: review, requires: [review], roles: [auditor]}
  concurrent:
    implement: {roles: [developer]}
    verify:
      requires: [implement]
      checks: [{id: ok, script: {run: "true"}}]
    review: {requires: [verify], roles: [approver]}
    security_review: {kind: review, requires: [implement], roles: [auditor]}
  audit:
    review: {roles: [approver]}
    security_review: {kind: review, requires: [review], roles: [auditor]}
"#;
    let config = WORKFLOW.replace("workflows:\n", roles) + workflows;
    fs::write(root.join("workflows.yaml"), config).unwrap();
    git(root, &["commit", "-am", "Add a security review"]);
    git(root, &["switch", "-c", "topic"]);
    fs::write(root.join("src/data"), "topic\n").unwrap();
    git(root, &["commit", "-am", "Change data"]);

    for name in ["feature", "concurrent", "audit"] {
        let (code, status) = run_workflow(root, name);
        assert_ne!(code, Some(0), "{name}");
        assert_eq!(status["state"], "FAST_FAIL", "{name}: {status}");
        let rejected = status["stages"].as_array().unwrap().last().unwrap();
        assert_eq!(rejected["roles"][0]["name"], "auditor", "{name}: {status}");
        assert_eq!(
            rejected["roles"][0]["state"], "REJECTED",
            "{name}: {status}"
        );
        assert_eq!(
            fs::read_to_string(root.join("src/data")).unwrap(),
            "topic\n"
        );
    }
}

#[test]
fn configuration_that_cannot_run_stops_before_agents_start() {
    let temp = tempfile::tempdir().unwrap();
    let root = &repo(&temp);
    for (config, expected) in [
        (
            format!(
                "{WORKFLOW}    ui_implement: {{kind: implement, requires: [implement], roles: [developer]}}\n"
            ),
            "ui_implement",
        ),
        (
            format!(
                "{WORKFLOW}    e2e: {{kind: verify, requires: [implement], checks: [{{id: e2e, script: {{run: 'true'}}}}]}}\n"
            ),
            "e2e",
        ),
        (
            WORKFLOW.replace(
                "    model: coder-v1\n",
                "    model: coder-v1\n    skills: [.agents/skills/missing/SKILL.md]\n",
            ),
            ".agents/skills/missing/SKILL.md",
        ),
    ] {
        fs::write(root.join("workflows.yaml"), config).unwrap();
        git(root, &["commit", "-am", expected]);
        let (code, status) = run_workflow(root, "feature");
        assert_eq!(code, Some(2), "{status}");
        assert_eq!(status["state"], "ERROR", "{status}");
        assert_eq!(status["shards"], json!([]), "{status}");
        let message = status["diagnostics"][0]["message"].as_str().unwrap();
        assert!(message.contains(expected), "{message}");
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
        "findings": [{"severity":"P1","file":"src/data","title":"Missing","detail":"Data is stale.",
                      "suggestedFix":"Update data"}]
    }));
    let status: Value = serde_json::from_slice(&rejected.stdout).unwrap();
    assert_eq!(status["state"], "FAST_FAIL");
    assert!(
        status["shards"][0]["rounds"][0]["blockingFindings"][0]
            .as_str()
            .unwrap()
            .contains("Data is stale.\nSuggested fix: Update data")
    );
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
