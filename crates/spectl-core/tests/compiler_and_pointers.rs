use spectl_core::compiler::{compile_scenario, load_and_compile_project};
use spectl_core::error::{Diagnostic, DiagnosticCode};
use spectl_core::loader::MAX_DOCUMENT_BYTES;
use spectl_core::parser::{MAX_NESTING_DEPTH, parse_yaml_strict};
use spectl_core::profile::resolve_profile_for_scenarios;
use std::fs;

fn parse_and_compile_err(yaml: &str) -> Vec<Diagnostic> {
    let val = parse_yaml_strict(yaml.as_bytes(), MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).unwrap();
    compile_scenario(&val, "test.yaml").unwrap_err()
}

/// A03: Duplicate Spec ID, Step ID, assertion ID or capture name -> INVALID.
#[test]
fn a03_rejects_duplicate_ids() {
    let dup_step_yaml = r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata:
  id: orders.dup
  title: Duplicate IDs
  owner: team
rule: Rule
setup:
  - id: same_step
    request: {method: GET, path: [a]}
    expect: {status: 200}
    capture: {tok: $.id}
steps:
  - id: same_step
    request: {method: GET, path: [b]}
    expect:
      status: {id: st, op: eq, value: 200}
      body:
        - {id: st, path: $.ok, op: eq, value: true}
    capture: {tok: $.id2}
"#;
    let errs = parse_and_compile_err(dup_step_yaml);
    let dup_count = errs
        .iter()
        .filter(|d| d.code == DiagnosticCode::DuplicateId)
        .count();
    assert_eq!(
        dup_count, 3,
        "expected 3 DUPLICATE_ID diagnostics, got {errs:?}"
    );

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("specs")).unwrap();
    fs::write(
        tmp.path().join("spectl.config.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Config
name: demo
profiles:
  local:
    services:
      api:
        type: HTTP
        baseUrl: http://127.0.0.1:8080
"#,
    )
    .unwrap();
    let spec_body = r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.same_id, title: T, owner: O}
rule: R
steps:
  - id: s1
    request: {method: GET, path: [x]}
    expect: {status: 200}
"#;
    fs::write(tmp.path().join("specs/one.yaml"), spec_body).unwrap();
    fs::write(tmp.path().join("specs/two.yaml"), spec_body).unwrap();

    let proj_errs = load_and_compile_project(&tmp.path().join("spectl.config.yaml")).unwrap_err();
    assert!(
        proj_errs
            .iter()
            .any(|d| d.code == DiagnosticCode::DuplicateId)
    );
}

/// A04: Forward reference, reference to teardown capture or undefined variable -> INVALID.
#[test]
fn a04_rejects_forward_undefined_and_unrequired_cleanup_references() {
    let forward_yaml = r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.a04.fwd, title: T, owner: O}
rule: R
steps:
  - id: s1
    request: {method: GET, path: [orders, {$ref: later_id}]}
    expect: {status: 200}
  - id: s2
    request: {method: GET, path: [orders]}
    expect: {status: 200}
    capture: {later_id: $.id}
"#;
    assert!(
        parse_and_compile_err(forward_yaml)
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidReference)
    );

    let self_ref_yaml = r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.a04.self_ref, title: T, owner: O}
rule: R
steps:
  - id: s1
    request: {method: GET, path: [orders, {$ref: own_id}]}
    expect: {status: 200}
    capture: {own_id: $.id}
"#;
    assert!(
        parse_and_compile_err(self_ref_yaml)
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidReference)
    );

    let teardown_missing_req = r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.a04.teardown, title: T, owner: O}
rule: R
setup:
  - id: mk
    request: {method: POST, path: [orders]}
    expect: {status: 201}
    capture: {ord_id: $.id}
steps:
  - id: get_it
    request: {method: GET, path: [orders, {$ref: ord_id}]}
    expect: {status: 200}
teardown:
  - id: rm
    requires: []
    request: {method: DELETE, path: [orders, {$ref: ord_id}], response: empty}
    expect: {status: 204}
"#;
    assert!(
        parse_and_compile_err(teardown_missing_req)
            .iter()
            .any(|d| d.code == DiagnosticCode::InvalidReference)
    );

    let teardown_capture = r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.a04.cap, title: T, owner: O}
rule: R
steps:
  - id: s1
    request: {method: GET, path: [orders]}
    expect: {status: 200}
teardown:
  - id: rm
    request: {method: DELETE, path: [orders, x], response: empty}
    expect: {status: 204}
    capture: {illegal: $.id}
"#;
    assert!(
        parse_and_compile_err(teardown_capture)
            .iter()
            .any(|d| d.code == DiagnosticCode::SchemaError)
    );
}

#[test]
fn rejects_invalid_references_in_expected_values() {
    for expect in [
        "body: [{path: $.id, op: neq, value: {$ref: missing_id}}]",
        "body: [{path: $.id, op: neq, value: {$ref: own_id}}]",
        "headers: [{name: etag, op: one_of, value: [{$ref: missing_id}]}]",
        "body: [{path: $.id, op: eq, value: {$ref: first_id, extra: 1}}]",
        "body: [{path: $.count, op: gt, value: {$ref: first_id}}]",
    ] {
        let yaml = format!(
            r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {{id: orders.expected_ref, title: T, owner: O}}
rule: R
steps:
  - id: s1
    request: {{method: GET, path: [orders]}}
    expect: {{status: 200}}
    capture: {{first_id: $.id}}
  - id: s2
    request: {{method: GET, path: [orders]}}
    expect: {{status: 200, {expect}}}
    capture: {{own_id: $.id}}
"#
        );
        assert!(!parse_and_compile_err(&yaml).is_empty(), "{expect}");
    }
}

/// `eventually` returns on the first passing sample, so it cannot observe that a sink stays empty.
#[test]
fn rejects_eventually_that_already_passes_on_an_empty_sink() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("specs")).unwrap();
    fs::write(
        tmp.path().join("spectl.config.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Config
name: sink
profiles:
  local:
    services:
      api: {type: HTTP, baseUrl: http://127.0.0.1:9}
    effects:
      hook: {type: HTTP_SINK, listen: http://127.0.0.1:19081}
"#,
    )
    .unwrap();
    let resolve = |policy: &str, count: u64| {
        fs::write(
            tmp.path().join("specs/s1.yaml"),
            format!(
                r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {{id: orders.sink, title: T, owner: O}}
rule: R
steps:
  - id: s1
    request: {{method: POST, path: [orders]}}
    expect: {{status: 202}}
    effects:
      - effect: hook
        {policy}
        expect: [{{path: $.count, op: eq, value: {count}}}]
"#
            ),
        )
        .unwrap();
        let proj = load_and_compile_project(&tmp.path().join("spectl.config.yaml")).unwrap();
        let selected: Vec<_> = proj.scenarios.iter().collect();
        resolve_profile_for_scenarios(&proj.config, "local", &selected, |_| None).map(|_| ())
    };
    let errs = resolve("eventually: {timeout: 500}", 0).unwrap_err();
    assert_eq!(errs[0].code, DiagnosticCode::SchemaError);
    assert!(errs[0].message.contains("consistently"), "{errs:?}");
    resolve("eventually: {timeout: 500}", 1).unwrap();
    resolve("consistently: {duration: 500}", 0).unwrap();
}

/// A05: Missing service or auth in selected profile; missing credential env -> INVALID before any selected request.
#[test]
fn a05_missing_target_actor_or_env_fails_preflight() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("specs")).unwrap();
    fs::write(
        tmp.path().join("spectl.config.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Config
name: a05
profiles:
  local:
    auth:
      tenant_a:
        headers:
          authorization: {env: MISSING_TENANT_A_TOKEN}
    services:
      order-api:
        type: HTTP
        baseUrl: http://127.0.0.1:9
"#,
    )
    .unwrap();
    fs::write(
        tmp.path().join("specs/s1.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.a05.env, title: T, owner: O}
rule: R
steps:
  - id: s1
    request: {auth: tenant_a, method: GET, path: [orders]}
    expect: {status: 200}
"#,
    )
    .unwrap();

    let proj = load_and_compile_project(&tmp.path().join("spectl.config.yaml")).unwrap();
    let selected: Vec<_> = proj.scenarios.iter().collect();

    let errs = resolve_profile_for_scenarios(&proj.config, "local", &selected, |_| None)
        .expect_err("missing env must fail preflight");
    assert!(errs.iter().any(|d| d.code == DiagnosticCode::MissingEnv));

    let errs = resolve_profile_for_scenarios(&proj.config, "nonexistent", &selected, |_| None)
        .expect_err("unknown profile must fail");
    assert!(
        errs.iter()
            .any(|d| d.code == DiagnosticCode::InvalidProfile)
    );

    let bad_auth_val = parse_yaml_strict(
        br#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.a05.auth, title: T, owner: O}
rule: R
steps:
  - id: s1
    request: {auth: ghost_auth, method: GET, path: [orders]}
    expect: {status: 200}
"#,
        MAX_DOCUMENT_BYTES,
        MAX_NESTING_DEPTH,
    )
    .unwrap();
    let bad_auth_scen = compile_scenario(&bad_auth_val, "s2.yaml").unwrap();
    let errs = resolve_profile_for_scenarios(&proj.config, "local", &[&bad_auth_scen], |_| {
        Some("Bearer tok".to_string())
    })
    .unwrap_err();
    assert!(errs.iter().any(|d| d.code == DiagnosticCode::UnknownAuth));

    let bad_svc_val = parse_yaml_strict(
        br#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.a05.svc, title: T, owner: O}
rule: R
steps:
  - id: s1
    request: {service: ghost_service, method: GET, path: [orders]}
    expect: {status: 200}
"#,
        MAX_DOCUMENT_BYTES,
        MAX_NESTING_DEPTH,
    )
    .unwrap();
    let bad_svc_scen = compile_scenario(&bad_svc_val, "s3.yaml").unwrap();
    let errs = resolve_profile_for_scenarios(&proj.config, "local", &[&bad_svc_scen], |_| None)
        .unwrap_err();
    assert!(
        errs.iter()
            .any(|d| d.code == DiagnosticCode::UnknownService)
    );
}

/// A06: Invalid JSONPath, legacy pointer syntax, sensitive header value check, empty response body query,
/// unsupported operator, missing expected value -> INVALID.
#[test]
fn a06_invalid_jsonpaths_headers_and_operators_rejected() {
    for (yaml_snippet, expected_code) in [
        (
            "expect:\n      status: 200\n      body:\n        - {path: /body/legacy, op: exists}",
            DiagnosticCode::InvalidPath,
        ),
        (
            "expect:\n      status: 200\n      body:\n        - {path: '$.items[01]', op: exists}",
            DiagnosticCode::InvalidPath,
        ),
        (
            "expect:\n      status: 200\n      body:\n        - {path: '', op: exists}",
            DiagnosticCode::SchemaError,
        ),
        (
            "expect:\n      status: 200\n      headers:\n        - {name: set-cookie, op: contains, value: sid}",
            DiagnosticCode::InvalidPath,
        ),
        (
            "expect:\n      status: 200\n      body:\n        - {path: $.a, op: matches_regex, value: '.*'}",
            DiagnosticCode::SchemaError,
        ),
        (
            "expect:\n      status: 200\n      body:\n        - {path: $.a, op: eq}",
            DiagnosticCode::SchemaError,
        ),
        (
            "expect:\n      status: 200\n    diff: {}",
            DiagnosticCode::SchemaError,
        ),
    ] {
        let doc = format!(
            r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {{id: orders.a06, title: T, owner: O}}
rule: R
steps:
  - id: s1
    request: {{method: GET, path: [x]}}
    {yaml_snippet}
"#
        );
        let errs = parse_and_compile_err(&doc);
        assert!(
            errs.iter().any(|d| d.code == expected_code),
            "expected {expected_code:?} for snippet:\n{yaml_snippet}\ngot {errs:?}"
        );
    }

    let empty_with_body_expect = r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.a06.empty_body, title: T, owner: O}
rule: R
steps:
  - id: s1
    request: {method: HEAD, path: [x], response: empty}
    expect:
      status: 200
      body:
        - {path: $, op: exists}
"#;
    assert!(
        parse_and_compile_err(empty_with_body_expect)
            .iter()
            .any(|d| d.code == DiagnosticCode::SchemaError)
    );
}
