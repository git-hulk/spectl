use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::{delete, get},
};
use serde_json::{Value, json};
use spectl_core::schema::{SchemaKind, validate_serde_against_schema};
use spectl_workflow::RuntimeKind;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::net::TcpListener;

fn run_spectl(args: &[&str], envs: &[(&str, &str)], cwd: &Path) -> Output {
    let bin = env!("CARGO_BIN_EXE_spectl");
    let mut cmd = Command::new(bin);
    cmd.current_dir(cwd).args(args).env_remove("APP_BASE_URL");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("failed to execute spectl binary")
}

/// init, version, A37 (no match -> exit 4), and A44 (offline validate passes without env, run fails preflight).
#[test]
fn init_version_a37_no_match_and_a44_offline_validate() {
    let tmp = tempfile::tempdir().unwrap();

    let ver = run_spectl(&["version"], &[], tmp.path());
    assert_eq!(ver.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&ver.stdout).contains("spectl/v1alpha1"));

    let bad_flag = run_spectl(&["--not-a-real-flag"], &[], tmp.path());
    assert_eq!(bad_flag.status.code(), Some(2));

    let init1 = run_spectl(&["init"], &[], tmp.path());
    assert_eq!(init1.status.code(), Some(0));
    assert!(tmp.path().join("spectl.config.yaml").exists());
    assert!(tmp.path().join("known-failures.yaml").exists());
    assert!(tmp.path().join("specs/health.yaml").exists());
    assert!(tmp.path().join("AGENTS.md").exists());

    let init2 = run_spectl(&["init"], &[], tmp.path());
    assert_eq!(init2.status.code(), Some(2));

    let val1 = run_spectl(&["validate"], &[], tmp.path());
    assert_eq!(val1.status.code(), Some(0));
    let val2 = run_spectl(&["validate", "--profile", "local"], &[], tmp.path());
    assert_eq!(val2.status.code(), Some(0));

    let run_no_env = run_spectl(&["run", "--profile", "local", "--all"], &[], tmp.path());
    assert_eq!(run_no_env.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&run_no_env.stderr).contains("MISSING_ENV"));

    let list_miss = run_spectl(&["list", "--tag", "no_such_tag"], &[], tmp.path());
    assert_eq!(list_miss.status.code(), Some(4));

    let show_miss = run_spectl(&["show", "no.such.spec"], &[], tmp.path());
    assert_eq!(show_miss.status.code(), Some(4));

    let run_miss = run_spectl(
        &["run", "--profile", "local", "--tag", "no_such_tag"],
        &[("APP_BASE_URL", "http://127.0.0.1:9")],
        tmp.path(),
    );
    assert_eq!(run_miss.status.code(), Some(4));
}

#[test]
fn workflow_defaults_apply_only_to_the_standard_file_name() {
    let tmp = tempfile::tempdir().unwrap();
    let list = run_spectl(&["workflow", "list"], &[], tmp.path());
    assert_eq!(list.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&list.stdout).contains("feature [default]"));
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);

    for path in ["workflow.yaml", "missing/workflows.yaml"] {
        let mistyped = run_spectl(&["workflow", "--workflows", path, "list"], &[], tmp.path());
        assert_eq!(mistyped.status.code(), Some(2), "{path}");
    }
}

#[test]
fn workflow_init_binds_each_role_to_its_own_project_skill() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    let existing = root.join(".agents/skills/backend");
    fs::create_dir_all(&existing).unwrap();
    fs::write(existing.join("SKILL.md"), "Team skill").unwrap();
    fs::write(root.join("go.mod"), "module example.test/local\n").unwrap();
    fs::write(root.join("Makefile"), "test:\n\tgo test ./...\n").unwrap();
    let args = ["workflow", "--workflows", "project/workflows.yaml", "init"];
    let init = run_spectl(&args, &[("PATH", "")], tmp.path());
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let path = root.join("workflows.yaml");
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        spectl_workflow::scaffold_workflows_yaml(&root, None)
    );
    let initial = spectl_workflow::compile_workflows(&path).unwrap();
    assert_eq!(initial.roles.len(), 8);
    assert!(!initial.roles.contains_key("frontend"));
    assert!(!root.join(".agents/skills/spectl-frontend").exists());
    assert!(!root.join(".spectl").exists());
    for (name, role) in &initial.roles {
        let skill = format!(".agents/skills/spectl-{name}/SKILL.md");
        assert_eq!(role.skills, [skill.as_str()], "{name}");
        let text = fs::read_to_string(root.join(skill)).unwrap();
        assert!(text.starts_with(&format!("---\nname: spectl-{name}\n")));
        assert!(!text.split_once("\n---\n").unwrap().1.trim().is_empty());
    }

    let backend = root.join(&initial.roles["backend"].skills[0]);
    fs::write(&backend, "Local coding conventions").unwrap();
    fs::create_dir(root.join("web")).unwrap();
    let mut force = args.to_vec();
    force.push("--force");
    let update = run_spectl(&force, &[("PATH", "")], tmp.path());
    assert!(
        update.status.success(),
        "{}",
        String::from_utf8_lossy(&update.stderr)
    );
    let updated = spectl_workflow::compile_workflows(&path).unwrap();
    for name in ["backend", "frontend"] {
        assert_eq!(updated.roles[name].runtime, RuntimeKind::Claude);
    }
    for name in ["design", "correctness", "security"] {
        assert_eq!(updated.roles[name].runtime, RuntimeKind::Codex);
    }
    let frontend = &updated.roles["frontend"];
    assert_eq!(frontend.skills, [".agents/skills/spectl-frontend/SKILL.md"]);
    let text = fs::read_to_string(root.join(&frontend.skills[0])).unwrap();
    assert!(text.starts_with("---\nname: spectl-frontend\n"));
    assert_eq!(
        fs::read_to_string(existing.join("SKILL.md")).unwrap(),
        "Team skill"
    );
    assert_eq!(
        fs::read_to_string(backend).unwrap(),
        "Local coding conventions"
    );
}

#[cfg(unix)]
#[test]
fn workflow_init_refuses_symlinks_in_role_skill_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), tmp.path().join(".agents")).unwrap();
    let init = run_spectl(
        &["workflow", "init", "--force"],
        &[("PATH", "")],
        tmp.path(),
    );
    assert_eq!(init.status.code(), Some(2));
    assert!(!tmp.path().join("workflows.yaml").exists());
    assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
}

/// A28–A32, A38, A41–A43: Strict Known-Failure regression ratchet, JUnit/JSON stdout purity,
/// atomic report file protections, and `spectl next` backlog ordering.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a28_to_a32_a38_a41_a42_a43_ratchet_reports_and_next_backlog() {
    let server_mode = Arc::new(AtomicUsize::new(0));

    let app = Router::new()
        .route(
            "/order",
            get({
                let mode = Arc::clone(&server_mode);
                move |_headers: HeaderMap| {
                    let mode = Arc::clone(&mode);
                    async move {
                        match mode.load(Ordering::SeqCst) {
                            0 | 3 => (
                                StatusCode::OK,
                                Json(json!({"status": "PENDING", "extra": "OK"})),
                            )
                                .into_response(),
                            1 => (
                                StatusCode::OK,
                                Json(json!({"status": "PENDING", "extra": "BROKEN"})),
                            )
                                .into_response(),
                            2 => (
                                StatusCode::OK,
                                [(header::CONTENT_TYPE, "text/html")],
                                "<html>oops</html>",
                            )
                                .into_response(),
                            _ => (
                                StatusCode::OK,
                                Json(json!({"status": "CANCELLED", "extra": "OK"})),
                            )
                                .into_response(),
                        }
                    }
                }
            }),
        )
        .route(
            "/order/cleanup",
            delete({
                let mode = Arc::clone(&server_mode);
                move || {
                    let mode = Arc::clone(&mode);
                    async move {
                        if mode.load(Ordering::SeqCst) == 3 {
                            StatusCode::INTERNAL_SERVER_ERROR
                        } else {
                            StatusCode::NO_CONTENT
                        }
                    }
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let origin = format!("http://{addr}");

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("specs")).unwrap();
    fs::write(
        tmp.path().join("spectl.config.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Config
name: ratchet-test
specDir: specs
knownFailuresFile: known-failures.yaml
profiles:
  local:
    services:
      api:
        type: HTTP
        baseUrl: {env: API_ORIGIN}
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/waived.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata:
  id: orders.ratchet.target
  title: Order cancellation target
  owner: order-team
  complexity: 50
rule: Order status becomes CANCELLED while extra stays OK.
steps:
  - id: check_order
    request: {method: GET, path: [order]}
    expect:
      status: 200
      body:
        - {id: state, path: $.status, op: eq, value: CANCELLED}
        - {id: extra_ok, path: $.extra, op: eq, value: OK}
teardown:
  - id: clean
    request: {method: DELETE, path: [order, cleanup], response: empty}
    expect:
      status: 204
"#,
    )
    .unwrap();
    fs::write(
        tmp.path().join("known-failures.yaml"),
        "apiVersion: spectl/v1alpha1\nkind: Baseline\nentries: []\n",
    )
    .unwrap();

    let show_out = run_spectl(
        &["show", "orders.ratchet.target", "--format", "json"],
        &[],
        tmp.path(),
    );
    assert_eq!(show_out.status.code(), Some(0));
    let show_json: Value = serde_json::from_slice(&show_out.stdout).unwrap();
    let digest = show_json["specDigest"].as_str().unwrap().to_string();

    let valid_ledger = format!(
        r#"apiVersion: spectl/v1alpha1
kind: Baseline
entries:
  - specId: orders.ratchet.target
    profile: local
    specDigest: {digest}
    failures:
      - {{stepId: check_order, assertionId: state}}
    reason: Cancellation not yet implemented
    issue: ORDER-1024
"#
    );
    fs::write(tmp.path().join("known-failures.yaml"), &valid_ledger).unwrap();

    server_mode.store(0, Ordering::SeqCst);
    let out_xfail = run_spectl(
        &["run", "--profile", "local", "--all", "--format", "json"],
        &[("API_ORIGIN", &origin)],
        tmp.path(),
    );
    assert_eq!(out_xfail.status.code(), Some(0));
    let rep_xfail: Value = serde_json::from_slice(&out_xfail.stdout).unwrap();
    validate_serde_against_schema(SchemaKind::Report, &rep_xfail, None).unwrap();
    assert_eq!(rep_xfail["summary"]["xfail"], 1);

    let out_req_pass = run_spectl(
        &[
            "run",
            "--profile",
            "local",
            "--all",
            "--require-all-pass",
            "--format",
            "junit",
        ],
        &[("API_ORIGIN", &origin)],
        tmp.path(),
    );
    assert_eq!(out_req_pass.status.code(), Some(1));
    let junit_str = String::from_utf8_lossy(&out_req_pass.stdout);
    assert!(junit_str.starts_with("<?xml version=\"1.0\""));
    assert!(junit_str.contains("<failure type=\"XFAIL_REQUIRED_PASS\""));

    server_mode.store(1, Ordering::SeqCst);
    let out_extra_fail = run_spectl(
        &["run", "--profile", "local", "--all", "--format", "json"],
        &[("API_ORIGIN", &origin)],
        tmp.path(),
    );
    assert_eq!(out_extra_fail.status.code(), Some(1));
    let rep_extra: Value = serde_json::from_slice(&out_extra_fail.stdout).unwrap();
    assert_eq!(rep_extra["scenarios"][0]["status"], "FAIL");

    server_mode.store(2, Ordering::SeqCst);
    let out_proto_fail = run_spectl(
        &["run", "--profile", "local", "--all", "--format", "json"],
        &[("API_ORIGIN", &origin)],
        tmp.path(),
    );
    assert_eq!(out_proto_fail.status.code(), Some(1));

    server_mode.store(3, Ordering::SeqCst);
    let out_cleanup_err = run_spectl(
        &["run", "--profile", "local", "--all", "--format", "json"],
        &[("API_ORIGIN", &origin)],
        tmp.path(),
    );
    assert_eq!(out_cleanup_err.status.code(), Some(3));

    let out_conn_err = run_spectl(
        &["run", "--profile", "local", "--all", "--format", "json"],
        &[("API_ORIGIN", "http://127.0.0.1:9")],
        tmp.path(),
    );
    assert_eq!(out_conn_err.status.code(), Some(3));

    server_mode.store(4, Ordering::SeqCst);
    let out_xpass = run_spectl(
        &["run", "--profile", "local", "--all", "--format", "json"],
        &[("API_ORIGIN", &origin)],
        tmp.path(),
    );
    assert_eq!(out_xpass.status.code(), Some(1));
    let rep_xpass: Value = serde_json::from_slice(&out_xpass.stdout).unwrap();
    assert_eq!(rep_xpass["scenarios"][0]["status"], "XPASS");

    for forbidden_out in [
        "spectl.config.yaml",
        "known-failures.yaml",
        "specs/polluted.json",
        "no_such_dir/report.json",
    ] {
        let bad_out = run_spectl(
            &[
                "run",
                "--profile",
                "local",
                "--all",
                "--format",
                "json",
                "--output",
                forbidden_out,
            ],
            &[("API_ORIGIN", &origin)],
            tmp.path(),
        );
        assert_eq!(bad_out.status.code(), Some(3));
    }

    let stale_ledger = valid_ledger.replace(
        &digest,
        "sha256:0000000000000000000000000000000000000000000000000000000000000000",
    );
    fs::write(tmp.path().join("known-failures.yaml"), stale_ledger).unwrap();
    assert_eq!(
        run_spectl(&["validate"], &[], tmp.path()).status.code(),
        Some(2)
    );

    fs::write(
        tmp.path().join("known-failures.yaml"),
        "apiVersion: spectl/v1alpha1\nkind: Baseline\nentries: []\n",
    )
    .unwrap();
    let out_pass = run_spectl(
        &[
            "run",
            "--profile",
            "local",
            "--all",
            "--format",
            "json",
            "--output",
            "results.json",
        ],
        &[("API_ORIGIN", &origin)],
        tmp.path(),
    );
    assert_eq!(out_pass.status.code(), Some(0));
    assert!(tmp.path().join("results.json").exists());

    server_mode.store(0, Ordering::SeqCst);
    let out_regressed = run_spectl(
        &["run", "--profile", "local", "--all", "--format", "json"],
        &[("API_ORIGIN", &origin)],
        tmp.path(),
    );
    assert_eq!(out_regressed.status.code(), Some(1));

    let synthetic_report = json!({
        "apiVersion": "spectl/v1alpha1",
        "kind": "Report",
        "mode": "run",
        "runId": "run-a43",
        "engineVersion": "0.1.0",
        "profile": "local",
        "startedAt": "2026-12-10T06:00:00Z",
        "duration": 20,
        "interrupted": false,
        "requireAllPass": false,
        "summary": {"selected": 6, "pass": 1, "fail": 2, "error": 1, "invalid": 0, "xfail": 1, "xpass": 1, "notRun": 0},
        "scenarios": [
            {"specId": "z.pass", "specDigest": digest, "complexity": 1, "status": "PASS", "duration": 1},
            {"specId": "a.error", "specDigest": digest, "complexity": 2, "status": "ERROR", "duration": 1},
            {"specId": "b.xpass", "specDigest": digest, "complexity": 3, "status": "XPASS", "duration": 1},
            {"specId": "orders.hard_fail", "specDigest": digest, "complexity": 50, "status": "FAIL", "duration": 1},
            {"specId": "orders.easy_xfail", "specDigest": digest, "complexity": 10, "status": "XFAIL", "duration": 1},
            {"specId": "orders.easy_fail", "specDigest": digest, "complexity": 10, "status": "FAIL", "duration": 1}
        ],
        "diagnostics": [],
        "exitCode": 3
    });
    let rep_path = tmp.path().join("mixed-report.json");
    fs::write(
        &rep_path,
        serde_json::to_string_pretty(&synthetic_report).unwrap(),
    )
    .unwrap();

    let empty_cwd = tempfile::tempdir().unwrap();
    let next_out = run_spectl(
        &[
            "next",
            "--report",
            rep_path.to_str().unwrap(),
            "--limit",
            "10",
            "--format",
            "json",
        ],
        &[],
        empty_cwd.path(),
    );
    assert_eq!(next_out.status.code(), Some(0));
    let items: Vec<Value> = serde_json::from_slice(&next_out.stdout).unwrap();
    let ids: Vec<&str> = items
        .iter()
        .map(|i| i["specId"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec!["orders.easy_fail", "orders.easy_xfail", "orders.hard_fail"]
    );
}
