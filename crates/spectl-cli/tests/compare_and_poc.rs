use order_api_mock::{SeededDefect, spawn_order_api_server};
use serde_json::Value;
use spectl_core::schema::{SchemaKind, validate_serde_against_schema};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn run_spectl(args: &[&str], envs: &[(&str, &str)], cwd: &Path) -> Output {
    let bin = env!("CARGO_BIN_EXE_spectl");
    let mut cmd = Command::new(bin);
    cmd.current_dir(cwd).args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().expect("failed to execute spectl binary")
}

/// A33–A36: Reference comparison across isolated profiles, projection difference & both-missing detection,
/// reference failure skipping candidate, and preflight rejection of overlapping origins or missing projections.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a33_to_a36_reference_comparison_contract() {
    let (ref_origin, ref_state) = spawn_order_api_server("ref-ord").await;
    let (cand_origin, cand_state) = spawn_order_api_server("cand-ord").await;
    let ref_gql_url = format!("{ref_origin}/graphql");
    let cand_gql_url = format!("{cand_origin}/graphql");

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("specs")).unwrap();
    fs::write(
        tmp.path().join("spectl.config.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Config
name: compare-test
profiles:
  reference:
    auth:
      tenant_a: {headers: {authorization: {env: REF_AUTH}}}
    services:
      order-api:
        type: HTTP
        baseUrl: {env: REF_ORIGIN}
      order-graphql:
        type: GRAPHQL
        baseUrl: {env: REF_GQL_URL}
  candidate:
    auth:
      tenant_a: {headers: {authorization: {env: CAND_AUTH}}}
    services:
      order-api:
        type: HTTP
        baseUrl: {env: CAND_ORIGIN}
      order-graphql:
        type: GRAPHQL
        baseUrl: {env: CAND_GQL_URL}
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/lifecycle.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: cmp.order_lifecycle, title: Compare lifecycle, owner: qa, complexity: 10}
rule: Independent order IDs produce identical projected status transitions.
setup:
  - id: mk
    request: {auth: tenant_a, method: POST, path: [orders], json: {productId: product-001, quantity: 2}}
    expect: {status: 201}
    capture: {order_id: $.id}
steps:
  - id: cancel
    request:
      auth: tenant_a
      document: "mutation CancelOrder($id: ID!) { cancelOrder(id: $id) { id } }"
      operationName: CancelOrder
      variables: {id: {$ref: order_id}}
    expect: {status: 200}
    diff: {status: true}
  - id: check
    request:
      auth: tenant_a
      document: "query GetOrder($id: ID!) { order(id: $id) { id status } }"
      operationName: GetOrder
      variables: {id: {$ref: order_id}}
    expect:
      status: 200
      body:
        - {path: $.data.order.status, op: eq, value: CANCELLED}
    diff:
      status: true
      body:
        - $.data.order.status
teardown:
  - id: rm
    requires: [order_id]
    request: {auth: tenant_a, method: DELETE, path: [orders, {$ref: order_id}], response: empty}
    expect: {status: 204}
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/health_meta.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: cmp.health_meta, title: Compare projected meta, owner: qa, complexity: 5}
rule: Health endpoint passes contract while compare checks /body/compareMeta.
steps:
  - id: h
    request: {method: GET, path: [health]}
    expect:
      status: 200
      body:
        - {path: $.status, op: eq, value: ok}
    diff:
      status: true
      body:
        - $.compareMeta
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/no_projection.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: cmp.no_projection, title: No projection, owner: qa, complexity: 50}
rule: Only for normal run, not compare.
steps:
  - id: h
    request: {method: GET, path: [health]}
    expect: {status: 200}
"#,
    )
    .unwrap();

    let envs = [
        ("REF_ORIGIN", ref_origin.as_str()),
        ("REF_GQL_URL", ref_gql_url.as_str()),
        ("CAND_ORIGIN", cand_origin.as_str()),
        ("CAND_GQL_URL", cand_gql_url.as_str()),
        ("REF_AUTH", "Bearer ref-tenant-a"),
        ("CAND_AUTH", "Bearer cand-tenant-a"),
    ];

    assert_eq!(
        run_spectl(
            &[
                "diff",
                "--reference",
                "reference",
                "--candidate",
                "reference",
                "--id",
                "cmp.order_lifecycle",
            ],
            &envs,
            tmp.path(),
        )
        .status
        .code(),
        Some(2)
    );

    assert_eq!(
        run_spectl(
            &[
                "diff",
                "--reference",
                "reference",
                "--candidate",
                "candidate",
                "--id",
                "cmp.order_lifecycle",
            ],
            &[
                ("REF_ORIGIN", ref_origin.as_str()),
                ("REF_GQL_URL", ref_gql_url.as_str()),
                ("CAND_ORIGIN", ref_origin.as_str()),
                ("CAND_GQL_URL", ref_gql_url.as_str()),
                ("REF_AUTH", "Bearer a"),
                ("CAND_AUTH", "Bearer b"),
            ],
            tmp.path(),
        )
        .status
        .code(),
        Some(2)
    );

    assert_eq!(
        run_spectl(
            &[
                "diff",
                "--reference",
                "reference",
                "--candidate",
                "candidate",
                "--id",
                "cmp.no_projection",
            ],
            &envs,
            tmp.path(),
        )
        .status
        .code(),
        Some(2)
    );

    let pass_cmp = run_spectl(
        &[
            "diff",
            "--reference",
            "reference",
            "--candidate",
            "candidate",
            "--id",
            "cmp.order_lifecycle",
            "--format",
            "json",
        ],
        &envs,
        tmp.path(),
    );
    assert_eq!(pass_cmp.status.code(), Some(0));
    let pass_json: Value = serde_json::from_slice(&pass_cmp.stdout).unwrap();
    validate_serde_against_schema(SchemaKind::Report, &pass_json, None).unwrap();
    assert_eq!(pass_json["scenarios"][0]["status"], "PASS");

    ref_state.lock().unwrap().defect = SeededDefect::IncludeCompareExtraFieldV1;
    cand_state.lock().unwrap().defect = SeededDefect::DifferingProjectedFieldInCompare;
    let diff_cmp = run_spectl(
        &[
            "diff",
            "--reference",
            "reference",
            "--candidate",
            "candidate",
            "--id",
            "cmp.health_meta",
            "--format",
            "json",
        ],
        &envs,
        tmp.path(),
    );
    assert_eq!(diff_cmp.status.code(), Some(1));
    let diff_json: Value = serde_json::from_slice(&diff_cmp.stdout).unwrap();
    validate_serde_against_schema(SchemaKind::Report, &diff_json, None).unwrap();
    assert_eq!(diff_json["scenarios"][0]["code"], "BEHAVIOR_DIFFERENCE");

    ref_state.lock().unwrap().defect = SeededDefect::OmitCompareExtraField;
    cand_state.lock().unwrap().defect = SeededDefect::OmitCompareExtraField;
    let miss_cmp = run_spectl(
        &[
            "diff",
            "--reference",
            "reference",
            "--candidate",
            "candidate",
            "--id",
            "cmp.health_meta",
            "--format",
            "json",
        ],
        &envs,
        tmp.path(),
    );
    assert_eq!(miss_cmp.status.code(), Some(1));
    let miss_json: Value = serde_json::from_slice(&miss_cmp.stdout).unwrap();
    assert_eq!(
        miss_json["scenarios"][0]["differences"][0]["code"],
        "PROJECTION_MISSING_BOTH"
    );

    ref_state.lock().unwrap().defect = SeededDefect::GraphqlMutationNoStateChange;
    cand_state.lock().unwrap().defect = SeededDefect::None;
    cand_state.lock().unwrap().hit_counter = 0;

    let ref_fail_cmp = run_spectl(
        &[
            "diff",
            "--reference",
            "reference",
            "--candidate",
            "candidate",
            "--id",
            "cmp.order_lifecycle",
            "--format",
            "json",
        ],
        &envs,
        tmp.path(),
    );
    assert_eq!(ref_fail_cmp.status.code(), Some(3));
    let rf_json: Value = serde_json::from_slice(&ref_fail_cmp.stdout).unwrap();
    validate_serde_against_schema(SchemaKind::Report, &rf_json, None).unwrap();
    assert_eq!(rf_json["scenarios"][0]["code"], "REFERENCE_CONTRACT_FAILED");
    assert_eq!(rf_json["scenarios"][0]["candidate"]["status"], "NOT_RUN");
    assert_eq!(cand_state.lock().unwrap().hit_counter, 0);
}

/// §13.3 & A45: Full 21-Scenario `examples/order-api` domain-structured POC suite executed 10 times,
/// compare-ready tag comparison across isolated servers, and all 7 required seeded defect detections!
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn business_poc_21_specs_repeatability_and_7_seeded_defects() {
    let example_dir = workspace_root().join("examples/order-api");
    let config_path = example_dir.join("spectl.config.yaml");

    for prof in ["local", "reference", "candidate"] {
        let v = run_spectl(
            &[
                "--config",
                config_path.to_str().unwrap(),
                "validate",
                "--profile",
                prof,
            ],
            &[],
            &example_dir,
        );
        assert_eq!(v.status.code(), Some(0));
    }

    let (local_origin, local_state) = spawn_order_api_server("local-ord").await;
    let (ref_origin, _ref_state) = spawn_order_api_server("ref-ord").await;
    let (cand_origin, cand_state) = spawn_order_api_server("cand-ord").await;

    let local_gql_url = format!("{local_origin}/graphql");
    let ref_gql_url = format!("{ref_origin}/graphql");
    let cand_gql_url = format!("{cand_origin}/graphql");

    let envs = [
        ("ORDER_HTTP_URL", local_origin.as_str()),
        ("ORDER_GRAPHQL_URL", local_gql_url.as_str()),
        ("TENANT_A_AUTH", "Bearer local-tenant-a"),
        ("TENANT_B_AUTH", "Bearer local-tenant-b"),
        ("REF_HTTP_URL", ref_origin.as_str()),
        ("REF_GRAPHQL_URL", ref_gql_url.as_str()),
        ("REF_TENANT_A_AUTH", "Bearer ref-tenant-a"),
        ("REF_TENANT_B_AUTH", "Bearer ref-tenant-b"),
        ("CANDIDATE_HTTP_URL", cand_origin.as_str()),
        ("CANDIDATE_GRAPHQL_URL", cand_gql_url.as_str()),
        ("CANDIDATE_TENANT_A_AUTH", "Bearer cand-tenant-a"),
        ("CANDIDATE_TENANT_B_AUTH", "Bearer cand-tenant-b"),
    ];

    for iter in 1..=10 {
        let out = run_spectl(
            &["run", "--profile", "local", "--all", "--format", "json"],
            &envs,
            &example_dir,
        );
        assert_eq!(out.status.code(), Some(0), "iteration {iter} failed");
        let rep: Value = serde_json::from_slice(&out.stdout).unwrap();
        validate_serde_against_schema(SchemaKind::Report, &rep, None).unwrap();
        assert_eq!(rep["summary"]["selected"], 21);
        assert_eq!(rep["summary"]["pass"], 21);
    }

    let cmp_out = run_spectl(
        &[
            "diff",
            "--reference",
            "reference",
            "--candidate",
            "candidate",
            "--tag",
            "diff-ready",
            "--format",
            "json",
        ],
        &envs,
        &example_dir,
    );
    assert_eq!(cmp_out.status.code(), Some(0));
    let cmp_rep: Value = serde_json::from_slice(&cmp_out.stdout).unwrap();
    validate_serde_against_schema(SchemaKind::Report, &cmp_rep, None).unwrap();
    assert!(cmp_rep["summary"]["pass"].as_u64().unwrap() >= 8);

    // 7 seeded defects (§13.3)
    local_state.lock().unwrap().defect = SeededDefect::IncorrectHttpStatus;
    let d1 = run_spectl(
        &[
            "run",
            "--profile",
            "local",
            "--id",
            "orders.create.invalid_quantity",
            "--format",
            "json",
        ],
        &envs,
        &example_dir,
    );
    assert_eq!(d1.status.code(), Some(1));

    local_state.lock().unwrap().defect = SeededDefect::WrongBusinessFieldValue;
    let d2 = run_spectl(
        &[
            "run",
            "--profile",
            "local",
            "--id",
            "orders.http.create_and_get",
            "--format",
            "json",
        ],
        &envs,
        &example_dir,
    );
    assert_eq!(d2.status.code(), Some(1));

    local_state.lock().unwrap().defect = SeededDefect::GraphqlUnexpectedErrorsWith200;
    let d3 = run_spectl(
        &[
            "run",
            "--profile",
            "local",
            "--id",
            "orders.graphql.get_missing",
            "--format",
            "json",
        ],
        &envs,
        &example_dir,
    );
    assert_eq!(d3.status.code(), Some(1));
    let d3_rep: Value = serde_json::from_slice(&d3.stdout).unwrap();
    assert_eq!(
        d3_rep["scenarios"][0]["steps"][0]["code"],
        "GRAPHQL_ERRORS_POLICY"
    );

    local_state.lock().unwrap().defect = SeededDefect::GraphqlMutationNoStateChange;
    let d4 = run_spectl(
        &[
            "run",
            "--profile",
            "local",
            "--id",
            "orders.cancel.pending",
            "--format",
            "json",
        ],
        &envs,
        &example_dir,
    );
    assert_eq!(d4.status.code(), Some(1));

    local_state.lock().unwrap().defect = SeededDefect::BrokenTenantIsolation;
    let d5 = run_spectl(
        &[
            "run",
            "--profile",
            "local",
            "--id",
            "orders.security.cross_tenant",
            "--format",
            "json",
        ],
        &envs,
        &example_dir,
    );
    assert_eq!(d5.status.code(), Some(1));

    local_state.lock().unwrap().defect = SeededDefect::None;
    cand_state.lock().unwrap().defect = SeededDefect::DifferingProjectedFieldInCompare;
    let tmp_cmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp_cmp.path().join("specs")).unwrap();
    fs::copy(&config_path, tmp_cmp.path().join("spectl.config.yaml")).unwrap();
    fs::copy(
        example_dir.join("known-failures.yaml"),
        tmp_cmp.path().join("known-failures.yaml"),
    )
    .unwrap();
    fs::write(
        tmp_cmp.path().join("specs/meta_diff.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.system.meta_compare, title: Compare meta, owner: qa}
rule: Both implementations satisfy HTTP 200 contract while compare detects projected field drift.
steps:
  - id: check
    request: {method: GET, path: [health]}
    expect:
      status: 200
    diff:
      status: true
      body:
        - $.compareMeta
"#,
    )
    .unwrap();
    let d6 = run_spectl(
        &[
            "diff",
            "--reference",
            "reference",
            "--candidate",
            "candidate",
            "--id",
            "orders.system.meta_compare",
            "--format",
            "json",
        ],
        &envs,
        tmp_cmp.path(),
    );
    assert_eq!(d6.status.code(), Some(1));
    let d6_rep: Value = serde_json::from_slice(&d6.stdout).unwrap();
    assert_eq!(d6_rep["scenarios"][0]["code"], "BEHAVIOR_DIFFERENCE");

    local_state.lock().unwrap().defect = SeededDefect::CleanupFails;
    let d7 = run_spectl(
        &[
            "run",
            "--profile",
            "local",
            "--id",
            "orders.http.create_and_get",
            "--format",
            "json",
        ],
        &envs,
        &example_dir,
    );
    assert_eq!(d7.status.code(), Some(3));
    let d7_rep: Value = serde_json::from_slice(&d7.stdout).unwrap();
    assert_eq!(d7_rep["scenarios"][0]["primaryStatus"], "PASS");
    assert_eq!(d7_rep["scenarios"][0]["teardownStatus"], "ERROR");
}
