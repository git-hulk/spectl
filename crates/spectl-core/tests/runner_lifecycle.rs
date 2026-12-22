use axum::{
    Json, Router,
    extract::{Path as AxumPath, Query},
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use serde_json::{Value, json};
use spectl_core::compiler::load_and_compile_project;
use spectl_core::error::DiagnosticCode;
use spectl_core::evidence::{GateScenarioStatus, RawScenarioStatus, StepExecutionStatus};
use spectl_core::loader::MAX_DOCUMENT_BYTES;
use spectl_core::parser::{MAX_NESTING_DEPTH, parse_json_strict};
use spectl_core::profile::resolve_profile_for_scenarios;
use spectl_core::runner::{RunOptions, run_suite};
use std::collections::BTreeMap;
use std::fs;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::net::TcpListener;

/// A22, A23, A24, A25, A26, A27: Cross-step typed JSONPath & Header captures, missing capture / wrong path type,
/// fail-fast business steps with cleanup execution, setup failure skipping uncaptured cleanup,
/// primary PASS + failed cleanup -> ERROR, and cancellation attempting bounded cleanup.
#[tokio::test]
async fn a22_to_a27_lifecycle_captures_cleanup_and_cancellation() {
    #[derive(Default)]
    struct MockStore {
        items: BTreeMap<String, Value>,
        cleanup_calls: usize,
        fail_delete: bool,
    }
    let store = Arc::new(Mutex::new(MockStore::default()));

    let app = Router::new()
        .route(
            "/items",
            post({
                let store = Arc::clone(&store);
                move |Json(payload): Json<Value>| {
                    let store = Arc::clone(&store);
                    async move {
                        let id = payload
                            .get("customId")
                            .and_then(Value::as_str)
                            .unwrap_or("item-1")
                            .to_string();
                        let count = payload.get("count").cloned().unwrap_or(json!(42));
                        let obj = json!({"id": id, "count": count, "nested": {"flag": true}});
                        store.lock().unwrap().items.insert(id.clone(), obj.clone());
                        (StatusCode::CREATED, [("x-created-id", id)], Json(obj))
                    }
                }
            }),
        )
        .route(
            "/items/{id}",
            get({
                let store = Arc::clone(&store);
                move |AxumPath(id): AxumPath<String>, Query(q): Query<BTreeMap<String, String>>| {
                    let store = Arc::clone(&store);
                    async move {
                        if q.get("slow").is_some_and(|v| v == "1") {
                            tokio::time::sleep(Duration::from_millis(350)).await;
                        }
                        let st = store.lock().unwrap();
                        match st.items.get(&id) {
                            Some(v) => (StatusCode::OK, Json(v.clone())),
                            None => (StatusCode::NOT_FOUND, Json(json!({"error": "NOT_FOUND"}))),
                        }
                    }
                }
            })
            .delete({
                let store = Arc::clone(&store);
                move |AxumPath(id): AxumPath<String>| {
                    let store = Arc::clone(&store);
                    async move {
                        let mut st = store.lock().unwrap();
                        st.cleanup_calls += 1;
                        if st.fail_delete {
                            return StatusCode::INTERNAL_SERVER_ERROR;
                        }
                        st.items.remove(&id);
                        StatusCode::NO_CONTENT
                    }
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("specs")).unwrap();
    fs::write(
        tmp.path().join("spectl.config.yaml"),
        format!(
            r#"
apiVersion: spectl/v1alpha1
kind: Config
name: lifecycle
defaults:
  stepTimeout: 150
profiles:
  local:
    services:
      api:
        type: HTTP
        baseUrl: http://{addr}
"#
        ),
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/a22.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: lc.a22_typed_capture, title: Typed captures, owner: qa, complexity: 1}
rule: Captured JSON types and HTTP header values are preserved across steps.
setup:
  - id: seed
    request:
      method: POST
      path: [items]
      json: {customId: item-a22, count: 99}
    expect:
      status: 201
      headers:
        - {name: x-created-id, op: eq, value: item-a22}
    capture:
      item_id: {header: x-created-id}
      item_count: $.count
      nested_obj: {body: $.nested}
steps:
  - id: clone_with_typed_refs
    request:
      method: POST
      path: [items]
      json:
        customId: item-a22-copy
        count: {$ref: item_count}
        meta: {$ref: nested_obj}
    expect:
      status: 201
      body:
        - {path: $.count, op: eq, value: 99}
  - id: read_original
    request:
      method: GET
      path: [items, {$ref: item_id}]
    expect:
      status: 200
      body:
        - {path: $.nested.flag, op: eq, value: true}
teardown:
  - id: rm_orig
    requires: [item_id]
    request: {method: DELETE, path: [items, {$ref: item_id}], response: empty}
    expect: {status: 204}
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/a23_missing_cap.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: lc.a23_missing_cap, title: Missing capture, owner: qa, complexity: 2}
rule: Missing capture JSONPath produces CAPTURE_MISSING ERROR and runs cleanup.
setup:
  - id: seed
    request: {method: POST, path: [items], json: {customId: item-a23}}
    expect: {status: 201}
    capture: {item_id: $.id}
steps:
  - id: bad_cap
    request: {method: GET, path: [items, {$ref: item_id}]}
    expect: {status: 200}
    capture: {ghost: $.does_not_exist}
teardown:
  - id: rm
    requires: [item_id]
    request: {method: DELETE, path: [items, {$ref: item_id}], response: empty}
    expect: {status: 204}
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/a23_wrong_path_type.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: lc.a23_wrong_type, title: Non-string path ref, owner: qa, complexity: 3}
rule: Numeric variable used in URL path produces INVALID_RESOLVED_INPUT ERROR.
setup:
  - id: seed
    request: {method: POST, path: [items], json: {customId: item-a23b, count: 7}}
    expect: {status: 201}
    capture:
      item_id: $.id
      num_val: $.count
steps:
  - id: bad_path
    request: {method: GET, path: [items, {$ref: num_val}]}
    expect: {status: 200}
teardown:
  - id: rm
    requires: [item_id]
    request: {method: DELETE, path: [items, {$ref: item_id}], response: empty}
    expect: {status: 204}
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/a24.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: lc.a24_fail_fast, title: Fail fast business steps, owner: qa, complexity: 4}
rule: Failed business step skips subsequent business steps and runs cleanup.
setup:
  - id: seed
    request: {method: POST, path: [items], json: {customId: item-a24, count: 1}}
    expect: {status: 201}
    capture: {item_id: $.id}
steps:
  - id: mismatch_step
    request: {method: GET, path: [items, {$ref: item_id}]}
    expect:
      status: 200
      body:
        - {id: wrong_cnt, path: $.count, op: eq, value: 999}
  - id: later_step
    request: {method: GET, path: [items, {$ref: item_id}]}
    expect: {status: 200}
teardown:
  - id: rm
    requires: [item_id]
    request: {method: DELETE, path: [items, {$ref: item_id}], response: empty}
    expect: {status: 204}
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/a25.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: lc.a25_setup_fail, title: Setup failure skips dependent cleanup, owner: qa, complexity: 5}
rule: Setup failure marks dependent cleanup SKIPPED with missing variable name.
setup:
  - id: failing_setup
    request: {method: GET, path: [items, nonexistent]}
    expect: {status: 200}
    capture: {missing_id: $.id}
steps:
  - id: never_runs
    request: {method: GET, path: [items, {$ref: missing_id}]}
    expect: {status: 200}
teardown:
  - id: skipped_rm
    requires: [missing_id]
    request: {method: DELETE, path: [items, {$ref: missing_id}], response: empty}
    expect: {status: 204}
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/a27_timeout.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: lc.a27_timeout, title: Timeout still runs cleanup, owner: qa, complexity: 6}
rule: Timed out business step still runs bounded cleanup.
setup:
  - id: seed
    request: {method: POST, path: [items], json: {customId: item-a27}}
    expect: {status: 201}
    capture: {item_id: $.id}
steps:
  - id: slow_step
    request:
      method: GET
      path: [items, {$ref: item_id}]
      query: [{name: slow, value: "1"}]
    expect: {status: 200}
teardown:
  - id: rm
    requires: [item_id]
    request: {method: DELETE, path: [items, {$ref: item_id}], response: empty}
    expect: {status: 204}
"#,
    )
    .unwrap();

    let proj = load_and_compile_project(&tmp.path().join("spectl.config.yaml")).unwrap();
    let selected: Vec<_> = proj.scenarios.iter().collect();
    let resolved =
        resolve_profile_for_scenarios(&proj.config, "local", &selected, |_| None).unwrap();
    let report = run_suite(
        &selected,
        &resolved,
        &proj.config.defaults,
        &proj.ledger,
        None,
        &RunOptions::default(),
    )
    .await;

    let by_id: BTreeMap<_, _> = report
        .scenarios
        .iter()
        .map(|s| (s.spec_id.as_str(), s))
        .collect();

    assert_eq!(
        by_id["lc.a22_typed_capture"].status,
        GateScenarioStatus::Pass
    );

    let r23 = by_id["lc.a23_missing_cap"];
    assert_eq!(r23.status, GateScenarioStatus::Error);
    assert_eq!(
        r23.steps.as_ref().unwrap()[1].code,
        Some(DiagnosticCode::CaptureMissing)
    );
    assert_eq!(
        r23.steps.as_ref().unwrap()[2].status,
        StepExecutionStatus::Pass
    );

    let r23b = by_id["lc.a23_wrong_type"];
    assert_eq!(r23b.status, GateScenarioStatus::Error);
    assert_eq!(
        r23b.steps.as_ref().unwrap()[1].code,
        Some(DiagnosticCode::InvalidResolvedInput)
    );
    assert_eq!(
        r23b.steps.as_ref().unwrap()[2].status,
        StepExecutionStatus::Pass
    );

    let r24 = by_id["lc.a24_fail_fast"];
    assert_eq!(r24.status, GateScenarioStatus::Fail);
    let s24 = r24.steps.as_ref().unwrap();
    assert_eq!(s24[1].status, StepExecutionStatus::Fail);
    assert_eq!(s24[2].status, StepExecutionStatus::NotRun);
    assert_eq!(s24[3].status, StepExecutionStatus::Pass);

    let r25 = by_id["lc.a25_setup_fail"];
    assert_eq!(r25.status, GateScenarioStatus::Fail);
    let s25 = r25.steps.as_ref().unwrap();
    assert_eq!(s25[0].status, StepExecutionStatus::Fail);
    assert_eq!(s25[1].status, StepExecutionStatus::NotRun);
    assert_eq!(s25[2].status, StepExecutionStatus::Skipped);
    assert_eq!(
        s25[2].missing_variables.as_deref(),
        Some(&["missing_id".to_string()][..])
    );

    let r27 = by_id["lc.a27_timeout"];
    assert_eq!(r27.status, GateScenarioStatus::Error);
    assert_eq!(
        r27.steps.as_ref().unwrap()[1].code,
        Some(DiagnosticCode::Timeout)
    );
    assert_eq!(
        r27.steps.as_ref().unwrap()[2].status,
        StepExecutionStatus::Pass
    );

    store.lock().unwrap().fail_delete = true;
    let only_a22 = vec![
        proj.scenarios
            .iter()
            .find(|s| s.metadata.id == "lc.a22_typed_capture")
            .unwrap(),
    ];
    let rep_a26 = run_suite(
        &only_a22,
        &resolved,
        &proj.config.defaults,
        &proj.ledger,
        None,
        &RunOptions::default(),
    )
    .await;
    assert_eq!(rep_a26.exit_code, 3);
    assert_eq!(rep_a26.scenarios[0].status, GateScenarioStatus::Error);
    assert_eq!(
        rep_a26.scenarios[0].primary_status,
        Some(RawScenarioStatus::Pass)
    );
    assert_eq!(
        rep_a26.scenarios[0].teardown_status,
        Some(RawScenarioStatus::Error)
    );

    store.lock().unwrap().fail_delete = false;
    let only_a27 = vec![
        proj.scenarios
            .iter()
            .find(|s| s.metadata.id == "lc.a27_timeout")
            .unwrap(),
    ];
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let cf_trigger = Arc::clone(&cancel_flag);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cf_trigger.store(true, Ordering::SeqCst);
    });
    let rep_cancel = run_suite(
        &only_a27,
        &resolved,
        &proj.config.defaults,
        &proj.ledger,
        None,
        &RunOptions {
            cancel_flag,
            ..RunOptions::default()
        },
    )
    .await;
    assert_eq!(rep_cancel.exit_code, 130);
    assert!(rep_cancel.interrupted);
    assert_eq!(
        rep_cancel.scenarios[0].steps.as_ref().unwrap()[2].status,
        StepExecutionStatus::Pass
    );
}

/// A forbidden result must fail whether it is compared with a captured value or arrives late.
#[tokio::test]
async fn negative_checks_detect_equal_captures_and_late_effects() {
    let sink = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let app = Router::new()
        .route("/item", get(async || Json(json!({"id": "item-1"}))))
        .route(
            "/act",
            post(async move |Query(q): Query<BTreeMap<String, String>>| {
                if q.contains_key("notify") {
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(150)).await;
                        reqwest::Client::new()
                            .post(format!("http://{sink}/hook"))
                            .send()
                            .await
                            .unwrap();
                    });
                }
                (StatusCode::ACCEPTED, Json(json!({})))
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("specs")).unwrap();
    fs::write(
        tmp.path().join("spectl.config.yaml"),
        format!(
            r#"
apiVersion: spectl/v1alpha1
kind: Config
name: negative
defaults: {{scenarioTimeout: 2000}}
profiles:
  local:
    services:
      api: {{type: HTTP, baseUrl: "http://{addr}"}}
    effects:
      hook: {{type: HTTP_SINK, listen: "http://{sink}"}}
"#
        ),
    )
    .unwrap();
    let write_spec = |name: &str, steps: &str| {
        fs::write(
            tmp.path().join(format!("specs/{name}.yaml")),
            format!(
                "apiVersion: spectl/v1alpha1\nkind: Scenario\nmetadata: {{id: neg.{name}, title: T, owner: qa}}\nrule: R\nsteps:\n{steps}"
            ),
        )
        .unwrap();
    };
    for op in ["eq", "neq"] {
        write_spec(
            op,
            &format!(
                r#"
  - id: first
    request: {{method: GET, path: [item]}}
    expect: {{status: 200}}
    capture: {{item_id: $.id}}
  - id: second
    request: {{method: GET, path: [item]}}
    expect:
      status: 200
      body: [{{id: compare, path: $.id, op: {op}, value: {{$ref: item_id}}}}]
"#
            ),
        );
    }
    for (name, query, duration) in [
        ("late", "[{name: notify, value: '1'}]", 600),
        ("quiet", "[]", 300),
        ("cut_short", "[]", 60000),
    ] {
        write_spec(
            name,
            &format!(
                r#"
  - id: act
    request: {{method: POST, path: [act], query: {query}}}
    expect: {{status: 202}}
    effects:
      - effect: hook
        consistently: {{duration: {duration}, interval: 30}}
        expect: [{{id: silent, path: $.count, op: eq, value: 0}}]
"#
            ),
        );
    }

    let proj = load_and_compile_project(&tmp.path().join("spectl.config.yaml")).unwrap();
    let selected: Vec<_> = proj.scenarios.iter().collect();
    let resolved =
        resolve_profile_for_scenarios(&proj.config, "local", &selected, |_| None).unwrap();
    let report = run_suite(
        &selected,
        &resolved,
        &proj.config.defaults,
        &proj.ledger,
        None,
        &RunOptions::default(),
    )
    .await;
    let by_id: BTreeMap<_, _> = report
        .scenarios
        .iter()
        .map(|s| (s.spec_id.as_str(), s))
        .collect();
    for (id, expected) in [
        ("neg.eq", GateScenarioStatus::Pass),
        ("neg.neq", GateScenarioStatus::Fail),
        ("neg.late", GateScenarioStatus::Fail),
        ("neg.quiet", GateScenarioStatus::Pass),
        ("neg.cut_short", GateScenarioStatus::Error),
    ] {
        assert_eq!(by_id[id].status, expected, "{id}: {:?}", by_id[id].steps);
    }
    assert_eq!(
        by_id["neg.cut_short"].steps.as_ref().unwrap()[0].code,
        Some(DiagnosticCode::Timeout)
    );
    let compared = &by_id["neg.neq"].steps.as_ref().unwrap()[1].assertions;
    let expected = compared
        .iter()
        .find(|a| a.id == "compare")
        .and_then(|a| a.expected.as_ref())
        .unwrap();
    assert_eq!((expected.redacted, &expected.value), (Some(true), &None));
}

/// A39, A40, A46 & repeatability: Secret redaction, symlink escape & deep/oversized input rejection,
/// and optional profile `reset` hook across 10 runs.
#[tokio::test]
async fn a39_a40_a46_security_containment_reset_and_repeatability() {
    let deep_json = format!("{}{}{}", "[".repeat(65), "1", "]".repeat(65));
    assert!(
        parse_json_strict(deep_json.as_bytes(), MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).is_err()
    );
    let huge_json = format!("\"{}\"", "a".repeat(MAX_DOCUMENT_BYTES + 10));
    assert!(
        parse_json_strict(huge_json.as_bytes(), MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).is_err()
    );

    #[cfg(unix)]
    {
        let outer = tempfile::tempdir().unwrap();
        let outside_file = outer.path().join("outside.yaml");
        fs::write(&outside_file, "apiVersion: spectl/v1alpha1\n").unwrap();

        let proj_dir = outer.path().join("proj");
        fs::create_dir_all(proj_dir.join("specs")).unwrap();
        fs::write(
            proj_dir.join("spectl.config.yaml"),
            r#"
apiVersion: spectl/v1alpha1
kind: Config
name: sym
profiles:
  local:
    services:
      api: {type: HTTP, baseUrl: http://127.0.0.1:8080}
"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside_file, proj_dir.join("specs/escaped.yaml")).unwrap();
        let errs = load_and_compile_project(&proj_dir.join("spectl.config.yaml")).unwrap_err();
        assert!(errs.iter().any(|d| d.code == DiagnosticCode::ParseError));
    }

    let counter = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/__test__/reset",
            post({
                let counter = Arc::clone(&counter);
                move || {
                    let counter = Arc::clone(&counter);
                    async move {
                        counter.store(0, Ordering::SeqCst);
                        StatusCode::NO_CONTENT
                    }
                }
            }),
        )
        .route(
            "/counter",
            post({
                let counter = Arc::clone(&counter);
                move |headers: HeaderMap| {
                    let counter = Arc::clone(&counter);
                    async move {
                        let val = counter.fetch_add(1, Ordering::SeqCst) + 1;
                        let auth_echo = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        (
                            StatusCode::OK,
                            Json(json!({
                                "count": val,
                                "echoSecret": format!("leaked:{auth_echo}")
                            })),
                        )
                    }
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("specs")).unwrap();
    fs::write(
        tmp.path().join("spectl.config.yaml"),
        format!(
            r#"
apiVersion: spectl/v1alpha1
kind: Config
name: reset-and-secrets
profiles:
  local:
    reset:
      method: POST
      path: [__test__, reset]
      expectedStatus: 204
    traceHeaders: true
    auth:
      tenant_a:
        headers:
          authorization: {{env: TEST_SECRET_TOKEN}}
    services:
      api:
        type: HTTP
        baseUrl: http://{addr}
"#
        ),
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/s1_count.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: stateful.first, title: Counter starts at 1, owner: qa, complexity: 1}
rule: With profile reset hook, counter always starts cleanly at 1.
steps:
  - id: inc
    request: {auth: tenant_a, method: POST, path: [counter]}
    expect:
      status: 200
      body:
        - {path: $.count, op: eq, value: 1}
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/s2_secret_mismatch.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: stateful.second_redaction, title: Reset works across scenarios and redacts secrets, owner: qa, complexity: 2}
rule: Counter resets before second scenario, expected literal is visible, actual secret never leaks.
steps:
  - id: inc_and_fail_echo
    request: {auth: tenant_a, method: POST, path: [counter]}
    expect:
      status: 200
      body:
        - {path: $.count, op: eq, value: 1}
        - {id: check_echo, path: $.echoSecret, op: eq, value: SAFE_EXPECTED_LITERAL}
"#,
    )
    .unwrap();

    let secret = "Bearer super-secret-credential-98765";
    let proj = load_and_compile_project(&tmp.path().join("spectl.config.yaml")).unwrap();
    let selected: Vec<_> = proj.scenarios.iter().collect();
    let resolved = resolve_profile_for_scenarios(&proj.config, "local", &selected, |var| {
        if var == "TEST_SECRET_TOKEN" {
            Some(secret.to_string())
        } else {
            None
        }
    })
    .unwrap();

    for _ in 0..10 {
        let rep = run_suite(
            &selected,
            &resolved,
            &proj.config.defaults,
            &proj.ledger,
            None,
            &RunOptions::default(),
        )
        .await;
        assert_eq!(rep.scenarios[0].status, GateScenarioStatus::Pass);
        assert_eq!(rep.scenarios[1].status, GateScenarioStatus::Fail);

        let serialized = serde_json::to_string(&rep).unwrap();
        assert!(!serialized.contains("super-secret-credential-98765"));
        assert!(serialized.contains("SAFE_EXPECTED_LITERAL"));
        let failed_assert = &rep.scenarios[1].steps.as_ref().unwrap()[0].assertions[2];
        assert_eq!(failed_assert.region.as_deref(), Some("body"));
        assert_eq!(failed_assert.path.as_deref(), Some("$.echoSecret"));
        assert_eq!(
            failed_assert.expected.as_ref().unwrap().redacted,
            Some(false)
        );
        assert_eq!(failed_assert.actual.as_ref().unwrap().redacted, Some(true));
        assert!(failed_assert.actual.as_ref().unwrap().value.is_none());
    }

    let rep_show = run_suite(
        &selected,
        &resolved,
        &proj.config.defaults,
        &proj.ledger,
        None,
        &RunOptions {
            show_values: true,
            ..RunOptions::default()
        },
    )
    .await;
    let serialized_show = serde_json::to_string(&rep_show).unwrap();
    assert!(!serialized_show.contains("super-secret-credential-98765"));
    assert!(serialized_show.contains("[masked-secret]"));
}
