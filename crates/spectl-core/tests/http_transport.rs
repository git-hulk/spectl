use axum::{
    Json, Router,
    extract::Path as AxumPath,
    http::{HeaderMap, Method, StatusCode, header},
    routing::{any, get, post},
};
use serde_json::json;
use spectl_core::compiler::{compile_scenario, load_and_compile_project};
use spectl_core::error::DiagnosticCode;
use spectl_core::evidence::GateScenarioStatus;
use spectl_core::loader::MAX_DOCUMENT_BYTES;
use spectl_core::parser::{MAX_NESTING_DEPTH, parse_yaml_strict};
use spectl_core::profile::resolve_profile_for_scenarios;
use spectl_core::runner::{RunOptions, run_suite};
use spectl_core::schema::{SchemaKind, validate_serde_against_schema};
use std::collections::BTreeMap;
use std::fs;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

/// A08: End-to-end HTTP GET/POST + expected 404/500 PASS + report schema validation.
#[tokio::test]
async fn a08_expected_http_404_and_500_pass_without_transport_error() {
    let app = Router::new()
        .route(
            "/orders",
            post(|| async {
                (
                    StatusCode::CREATED,
                    Json(json!({"id": "ord-1", "status": "PENDING"})),
                )
            }),
        )
        .route(
            "/orders/missing",
            get(|| async {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error": "ORDER_NOT_FOUND"})),
                )
            }),
        )
        .route(
            "/orders/boom",
            get(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": "EXPECTED_FAULT"})),
                )
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("specs")).unwrap();
    fs::write(
        tmp.path().join("spectl.config.yaml"),
        format!(
            r#"
apiVersion: spectl/v1alpha1
kind: Config
name: order-a08
profiles:
  local:
    services:
      order-api:
        type: HTTP
        baseUrl: http://{addr}
"#
        ),
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/a08.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata:
  id: orders.http.expected_errors
  title: Create order and verify expected 404 and 500 responses
  owner: order-team
rule: Expected HTTP 201, 404, and 500 JSON responses all pass contract assertions without transport ERROR.
steps:
  - id: create_order
    request:
      service: order-api
      method: POST
      path: [orders]
      json: {productId: p1, quantity: 1}
    expect:
      status: 201
      body:
        - {path: $.status, op: eq, value: PENDING}
  - id: missing_order
    request:
      service: order-api
      method: GET
      path: [orders, missing]
    expect:
      status: 404
      body:
        - {path: $.error, op: eq, value: ORDER_NOT_FOUND}
  - id: expected_500
    request:
      service: order-api
      method: GET
      path: [orders, boom]
    expect:
      status: 500
      body:
        - {path: $.error, op: eq, value: EXPECTED_FAULT}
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
        Some(proj.config.config_digest.clone()),
        &RunOptions::default(),
    )
    .await;

    assert_eq!(report.exit_code, 0);
    assert_eq!(report.summary.pass, 1);
    assert_eq!(report.scenarios[0].status, GateScenarioStatus::Pass);

    let report_json = serde_json::to_value(&report).unwrap();
    validate_serde_against_schema(SchemaKind::Report, &report_json, None)
        .expect("RunReport must validate against report.schema.json");
}

/// A09, A10, A11: Response mode mismatches, path encoding & traversal rejection, repeated query keys, null vs omitted body.
#[tokio::test]
async fn a09_a10_a11_http_protocol_encoding_and_modes() {
    let app = Router::new()
        .route(
            "/bad-json",
            get(|| async {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    "{broken",
                )
            }),
        )
        .route(
            "/wrong-ct",
            get(|| async { (StatusCode::OK, [(header::CONTENT_TYPE, "text/html")], "{}") }),
        )
        .route(
            "/not-empty",
            get(|| async { (StatusCode::OK, "unexpected-bytes") }),
        )
        .route(
            "/gzipped",
            get(|| async {
                (
                    StatusCode::OK,
                    [
                        (header::CONTENT_TYPE, "application/json"),
                        (header::CONTENT_ENCODING, "gzip"),
                    ],
                    "{}",
                )
            }),
        )
        .route(
            "/echo/{seg}",
            any(
                |method: Method,
                 AxumPath(seg): AxumPath<String>,
                 headers: HeaderMap,
                 req_uri: axum::http::Uri,
                 body: axum::body::Bytes| async move {
                    let raw_query = req_uri.query().unwrap_or("").to_string();
                    let has_ct = headers.contains_key(header::CONTENT_TYPE);
                    let raw_body = String::from_utf8_lossy(&body).to_string();
                    (
                        StatusCode::OK,
                        [("x-echo-method", method.as_str().to_string())],
                        Json(json!({
                            "method": method.as_str(),
                            "decodedSeg": seg,
                            "rawPath": req_uri.path(),
                            "rawQuery": raw_query,
                            "hasContentType": has_ct,
                            "rawBody": raw_body,
                            "tags": ["alpha", "beta"],
                            "unicodeText": "你好世界"
                        })),
                    )
                },
            ),
        )
        .route(
            "/plain-text",
            get(|| async { (StatusCode::OK, "plain hello world") }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    for bad_seg in ["..", ".", "a/b", "a\\b", ""] {
        let yaml = format!(
            r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {{id: orders.a10.bad, title: T, owner: O}}
rule: R
steps:
  - id: s1
    request: {{method: GET, path: [echo, "{bad_seg}"]}}
    expect: {{status: 200}}
"#
        );
        let val =
            parse_yaml_strict(yaml.as_bytes(), MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).unwrap();
        let errs = compile_scenario(&val, "bad.yaml").unwrap_err();
        assert!(errs.iter().any(|d| d.code == DiagnosticCode::SchemaError));
    }

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("specs")).unwrap();
    fs::write(
        tmp.path().join("spectl.config.yaml"),
        format!(
            r#"
apiVersion: spectl/v1alpha1
kind: Config
name: proto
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
        tmp.path().join("specs/a10_a11.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: proto.encoding_and_wire, title: Encoding and wire semantics, owner: qa}
rule: Path special chars are percent-encoded, repeated query params preserved, null vs omitted body preserved.
steps:
  - id: special_path_and_repeated_query_no_body
    request:
      method: DELETE
      path: [echo, "50% off 订单"]
      query:
        - {name: filter, value: first}
        - {name: filter, value: second}
    expect:
      status:
        - {op: one_of, value: [200, 201]}
        - {op: gt, value: 199}
        - {op: gte, value: 200}
        - {op: lt, value: 201}
        - {op: lte, value: 200}
      headers:
        - {name: X-Echo-Method, op: eq, value: DELETE}
      body:
        - {path: $.method, op: eq, value: DELETE}
        - {path: $.decodedSeg, op: eq, value: "50% off 订单"}
        - {path: $.rawPath, op: contains, value: "50%25%20off"}
        - {path: $.rawQuery, op: eq, value: "filter=first&filter=second"}
        - {path: $.hasContentType, op: eq, value: false}
        - {path: $.rawBody, op: eq, value: ""}
        - {path: $.tags, op: contains, value: beta}
        - {path: $.tags, op: length, value: 2}
        - {path: $.unicodeText, op: length, value: 4}
        - {path: $.method, op: neq, value: GET}
  - id: explicit_null_json_body
    request:
      method: PATCH
      path: [echo, nullcheck]
      json: null
    expect:
      status: 200
      body:
        - {path: $.hasContentType, op: eq, value: true}
        - {path: $.rawBody, op: eq, value: "null"}
  - id: text_mode_check
    request:
      method: GET
      path: [plain-text]
      response: text
    expect:
      status: 200
      body:
        - {path: $, op: contains, value: "hello world"}
"#,
    )
    .unwrap();

    for (name, path, mode) in [
        ("bad_json", "bad-json", "json"),
        ("wrong_ct", "wrong-ct", "json"),
        ("not_empty", "not-empty", "empty"),
        ("gzipped", "gzipped", "json"),
    ] {
        fs::write(
            tmp.path().join(format!("specs/a09_{name}.yaml")),
            format!(
                r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {{id: proto.a09.{name}, title: A09 {name}, owner: qa}}
rule: Invalid response format fails contract check.
steps:
  - id: s1
    request: {{method: GET, path: [{path}], response: {mode}}}
    expect: {{status: 200}}
"#
            ),
        )
        .unwrap();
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

    assert_eq!(report.summary.pass, 1);
    assert_eq!(report.summary.fail, 4);
    for sc in &report.scenarios {
        if sc.spec_id.starts_with("proto.a09.") {
            assert_eq!(sc.status, GateScenarioStatus::Fail);
            let step_ev = &sc.steps.as_ref().unwrap()[0];
            assert_eq!(step_ev.code, Some(DiagnosticCode::ResponseModeMismatch));
        }
    }
}

/// A12, A13, A14, A15: No redirect follow, no system proxy use, TLS/connect error -> ERROR,
/// slow response body & oversized chunked response -> bounded ERROR.
#[tokio::test]
async fn a12_a13_a14_a15_transport_safety_and_bounds() {
    let second_server_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&second_server_hits);
    let second_app = Router::new().route(
        "/landed",
        get(move || {
            let h = Arc::clone(&hits_clone);
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                (StatusCode::OK, Json(json!({"landed": true})))
            }
        }),
    );
    let second_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second_addr = second_listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(second_listener, second_app).await.unwrap() });

    let proxy_hits = Arc::new(AtomicUsize::new(0));
    let ph_clone = Arc::clone(&proxy_hits);
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    tokio::spawn(async move {
        if proxy_listener.accept().await.is_ok() {
            ph_clone.fetch_add(1, Ordering::SeqCst);
        }
    });

    let tls_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls_addr = tls_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = tls_listener.accept().await {
            let _ = stream.write_all(b"NOT_A_TLS_SERVER\r\n").await;
            let _ = stream.shutdown().await;
        }
    });

    let closed_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closed_addr = closed_listener.local_addr().unwrap();
    drop(closed_listener);

    let chunked_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let chunked_addr = chunked_listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = chunked_listener.accept().await {
            let mut req_buf = [0u8; 512];
            let _ = tokio::io::AsyncReadExt::read(&mut stream, &mut req_buf).await;
            let _ = stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n",
                )
                .await;
            let chunk = format!("{:X}\r\n{}\r\n", 2048, "x".repeat(2048));
            for _ in 0..4 {
                if stream.write_all(chunk.as_bytes()).await.is_err() {
                    break;
                }
            }
            let _ = stream.write_all(b"0\r\n\r\n").await;
        }
    });

    let main_app = Router::new()
        .route(
            "/redirect-me",
            get(move || async move {
                (
                    StatusCode::FOUND,
                    [(header::LOCATION, format!("http://{second_addr}/landed"))],
                    "",
                )
            }),
        )
        .route(
            "/slow-body",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(400)).await;
                (StatusCode::OK, Json(json!({"ok": true})))
            }),
        );
    let main_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let main_addr = main_listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(main_listener, main_app).await.unwrap() });

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("specs")).unwrap();
    fs::write(
        tmp.path().join("spectl.config.yaml"),
        format!(
            r#"
apiVersion: spectl/v1alpha1
kind: Config
name: transport-safety
defaults:
  stepTimeoutMs: 150
  maxResponseBytes: 4096
profiles:
  local:
    services:
      main:
        type: HTTP
        baseUrl: http://{main_addr}
      bad_tls:
        type: HTTP
        baseUrl: https://{tls_addr}
      refused:
        type: HTTP
        baseUrl: http://{closed_addr}
      chunked:
        type: HTTP
        baseUrl: http://{chunked_addr}
"#
        ),
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/a12_redirect.yaml"),
        format!(
            r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {{id: net.a12_redirect, title: No redirect follow, owner: qa, complexity: 1}}
rule: Redirects are not followed automatically.
steps:
  - id: s1
    request: {{service: main, method: GET, path: [redirect-me], response: empty}}
    expect:
      status: 302
      headers:
        - {{name: location, op: eq, value: "http://{second_addr}/landed"}}
"#
        ),
    )
    .unwrap();
    fs::write(
        tmp.path().join("specs/a14_tls.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: net.a14_tls, title: Bad TLS, owner: qa, complexity: 2}
rule: TLS errors classify as ERROR.
steps:
  - id: s1
    request: {service: bad_tls, method: GET, path: [x]}
    expect: {status: 200}
"#,
    )
    .unwrap();
    fs::write(
        tmp.path().join("specs/a14_refused.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: net.a14_refused, title: Connection refused, owner: qa, complexity: 3}
rule: Refused connection classifies as ERROR.
steps:
  - id: s1
    request: {service: refused, method: GET, path: [x]}
    expect: {status: 200}
"#,
    )
    .unwrap();
    fs::write(
        tmp.path().join("specs/a15_oversized.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: net.a15_oversized, title: Oversized chunked stream, owner: qa, complexity: 4}
rule: Oversized response aborts with RESPONSE_TOO_LARGE.
steps:
  - id: s1
    request: {service: chunked, method: GET, path: [oversized], response: text}
    expect: {status: 200}
"#,
    )
    .unwrap();
    fs::write(
        tmp.path().join("specs/a15_slow.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: net.a15_slow, title: Slow endpoint timeout, owner: qa, complexity: 5}
rule: Slow response aborts with TIMEOUT.
steps:
  - id: s1
    request: {service: main, method: GET, path: [slow-body]}
    expect: {status: 200}
"#,
    )
    .unwrap();

    unsafe {
        std::env::set_var("HTTP_PROXY", format!("http://{proxy_addr}"));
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

    unsafe {
        std::env::remove_var("HTTP_PROXY");
    }

    assert_eq!(second_server_hits.load(Ordering::SeqCst), 0);
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 0);

    let by_id: BTreeMap<_, _> = report
        .scenarios
        .iter()
        .map(|s| (s.spec_id.as_str(), s))
        .collect();
    assert_eq!(by_id["net.a12_redirect"].status, GateScenarioStatus::Pass);
    assert_eq!(by_id["net.a14_tls"].status, GateScenarioStatus::Error);
    assert_eq!(by_id["net.a14_refused"].status, GateScenarioStatus::Error);
    assert_eq!(
        by_id["net.a14_refused"].steps.as_ref().unwrap()[0].code,
        Some(DiagnosticCode::ConnectError)
    );
    assert_eq!(by_id["net.a15_oversized"].status, GateScenarioStatus::Error);
    assert_eq!(
        by_id["net.a15_oversized"].steps.as_ref().unwrap()[0].code,
        Some(DiagnosticCode::ResponseTooLarge)
    );
    assert_eq!(by_id["net.a15_slow"].status, GateScenarioStatus::Error);
    assert_eq!(
        by_id["net.a15_slow"].steps.as_ref().unwrap()[0].code,
        Some(DiagnosticCode::Timeout)
    );
    assert_eq!(report.exit_code, 3);
}
