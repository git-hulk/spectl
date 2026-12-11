use axum::{
    Json, Router,
    extract::{Path as AxumPath, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::{delete, post},
};
use serde_json::{Value, json};
use spectl_core::compiler::{compile_scenario, load_and_compile_project};
use spectl_core::error::DiagnosticCode;
use spectl_core::evidence::GateScenarioStatus;
use spectl_core::loader::MAX_DOCUMENT_BYTES;
use spectl_core::parser::{MAX_NESTING_DEPTH, parse_yaml_strict};
use spectl_core::profile::resolve_profile_for_scenarios;
use spectl_core::runner::{RunOptions, run_suite};
use std::collections::BTreeMap;
use std::fs;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

#[derive(Default)]
struct OrderState {
    next_id: u64,
    orders: BTreeMap<String, (String, String)>,
    last_gql_headers: BTreeMap<String, String>,
}

/// Compile-time enforcement of GraphQL `errors: present` and header override rules (§6.3, A18).
#[test]
fn a18_compile_time_graphql_errors_policy_assertion_rules() {
    let only_exists = r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: gql.bad_present, title: T, owner: O}
rule: R
steps:
  - id: s1
    request:
      document: "query { me { id } }"
      errors: required
    expect:
      status: 200
      body:
        - {path: $.errors, op: exists}
"#;
    let v = parse_yaml_strict(
        only_exists.as_bytes(),
        MAX_DOCUMENT_BYTES,
        MAX_NESTING_DEPTH,
    )
    .unwrap();
    let errs = compile_scenario(&v, "bad.yaml").unwrap_err();
    assert!(errs.iter().any(|d| d.code == DiagnosticCode::SchemaError));

    let override_hdr = r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: gql.bad_hdr, title: T, owner: O}
rule: R
steps:
  - id: s1
    request:
      headers:
        accept: text/plain
      document: "query { me { id } }"
    expect:
      status: 200
"#;
    let v2 = parse_yaml_strict(
        override_hdr.as_bytes(),
        MAX_DOCUMENT_BYTES,
        MAX_NESTING_DEPTH,
    )
    .unwrap();
    let errs2 = compile_scenario(&v2, "bad2.yaml").unwrap_err();
    assert!(errs2.iter().any(|d| d.code == DiagnosticCode::SchemaError));
}

/// A16–A21 & mixed HTTP/GraphQL lifecycle (§10.1, §10.2).
#[tokio::test]
async fn a16_to_a21_graphql_envelope_policies_and_mixed_lifecycle() {
    let state = Arc::new(Mutex::new(OrderState::default()));

    let app = Router::new()
        .route(
            "/orders",
            post({
                let state = Arc::clone(&state);
                move |headers: HeaderMap, Json(body): Json<Value>| {
                    let state = Arc::clone(&state);
                    async move {
                        let owner = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_string();
                        let qty = body.get("quantity").and_then(Value::as_i64).unwrap_or(0);
                        if qty <= 0 {
                            return (
                                StatusCode::UNPROCESSABLE_ENTITY,
                                Json(json!({"code": "INVALID_QUANTITY"})),
                            );
                        }
                        let mut st = state.lock().unwrap();
                        st.next_id += 1;
                        let id = format!("ord-{}", st.next_id);
                        st.orders
                            .insert(id.clone(), (owner, "PENDING".to_string()));
                        (
                            StatusCode::CREATED,
                            Json(json!({"id": id, "status": "PENDING"})),
                        )
                    }
                }
            }),
        )
        .route(
            "/orders/{id}",
            delete({
                let state = Arc::clone(&state);
                move |AxumPath(id): AxumPath<String>| {
                    let state = Arc::clone(&state);
                    async move {
                        state.lock().unwrap().orders.remove(&id);
                        StatusCode::NO_CONTENT
                    }
                }
            }),
        )
        .route(
            "/graphql",
            post(
                |State(state): State<Arc<Mutex<OrderState>>>,
                 headers: HeaderMap,
                 Json(payload): Json<Value>| async move {
                    let caller = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    {
                        let mut st = state.lock().unwrap();
                        st.last_gql_headers.clear();
                        for (k, v) in &headers {
                            if let Ok(vs) = v.to_str() {
                                st.last_gql_headers
                                    .insert(k.as_str().to_ascii_lowercase(), vs.to_string());
                            }
                        }
                    }

                    let query = payload.get("query").and_then(Value::as_str).unwrap_or("");
                    let op = payload
                        .get("operationName")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let id = payload
                        .get("variables")
                        .and_then(|v| v.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("");

                    if query.contains("SYNTAX_ERROR_HERE") {
                        return (
                            StatusCode::BAD_REQUEST,
                            [(header::CONTENT_TYPE, "application/graphql-response+json")],
                            Json(json!({
                                "errors": [{"message": "Syntax Error: Unexpected Name", "extensions": {"code": "GRAPHQL_PARSE_FAILED"}}]
                            })),
                        )
                            .into_response();
                    }
                    if query.contains("RETURN_EMPTY_ERRORS") {
                        return (StatusCode::OK, Json(json!({"data": {}, "errors": []})))
                            .into_response();
                    }
                    if query.contains("RETURN_NEITHER_DATA_NOR_ERRORS") {
                        return (StatusCode::OK, Json(json!({"foo": 1}))).into_response();
                    }
                    if query.contains("RETURN_HTML_502") {
                        return (
                            StatusCode::BAD_GATEWAY,
                            [(header::CONTENT_TYPE, "text/html")],
                            "<html>Bad Gateway</html>",
                        )
                            .into_response();
                    }

                    if op == "CancelOrder" {
                        let mut st = state.lock().unwrap();
                        if let Some((owner, status)) = st.orders.get_mut(id) {
                            if owner != &caller {
                                return (
                                    StatusCode::OK,
                                    Json(json!({
                                        "data": {"cancelOrder": null},
                                        "errors": [{"message": "Forbidden", "extensions": {"code": "FORBIDDEN"}}]
                                    })),
                                )
                                    .into_response();
                            }
                            *status = "CANCELLED".to_string();
                            return (
                                StatusCode::OK,
                                Json(json!({"data": {"cancelOrder": {"id": id}}})),
                            )
                                .into_response();
                        }
                    }

                    if op == "GetOrder" {
                        let st = state.lock().unwrap();
                        if let Some((owner, status)) = st.orders.get(id) {
                            if owner != &caller {
                                return (
                                    StatusCode::OK,
                                    Json(json!({
                                        "data": {"order": null},
                                        "errors": [{"message": "Forbidden", "extensions": {"code": "FORBIDDEN"}}]
                                    })),
                                )
                                    .into_response();
                            }
                            return (
                                StatusCode::OK,
                                Json(json!({"data": {"order": {"id": id, "status": status}}})),
                            )
                                .into_response();
                        }
                    }

                    (StatusCode::OK, Json(json!({"data": {"order": null}}))).into_response()
                },
            ),
        )
        .with_state(Arc::clone(&state));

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
name: graphql-tests
profiles:
  local:
    auth:
      tenant_a:
        headers:
          authorization: {{env: TENANT_A_AUTH}}
      tenant_b:
        headers:
          authorization: {{env: TENANT_B_AUTH}}
    services:
      order-api:
        type: HTTP
        baseUrl: http://{addr}
      order-graphql:
        type: GRAPHQL
        baseUrl: http://{addr}/graphql
"#
        ),
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/cancel_pending.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.cancel.pending, title: Pending order cancelled, owner: order-team, complexity: 10}
rule: Pending order can be cancelled via GraphQL and verified.
setup:
  - id: create_order
    request:
      auth: tenant_a
      method: POST
      path: [orders]
      json: {productId: p1, quantity: 1}
    expect:
      status: 201
    capture:
      order_id: $.id
steps:
  - id: cancel_order
    request:
      auth: tenant_a
      document: "mutation CancelOrder($id: ID!) { cancelOrder(id: $id) { id } }"
      operationName: CancelOrder
      variables:
        id: {$ref: order_id}
      errors: none
    expect:
      status: 200
      body:
        - {path: $.data.cancelOrder.id, op: exists}
  - id: verify_order
    request:
      auth: tenant_a
      document: "query GetOrder($id: ID!) { order(id: $id) { id status } }"
      operationName: GetOrder
      variables:
        id: {$ref: order_id}
      errors: none
    expect:
      status: 200
      body:
        - {path: $.data.order.status, op: eq, value: CANCELLED}
teardown:
  - id: delete_order
    requires: [order_id]
    request:
      auth: tenant_a
      method: DELETE
      path: [orders, {$ref: order_id}]
      response: empty
    expect:
      status: 204
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/cross_tenant.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: orders.security.cross_tenant, title: Cross tenant forbidden, owner: sec, complexity: 20}
rule: Tenant B cannot read Tenant A order.
setup:
  - id: mk
    request: {auth: tenant_a, method: POST, path: [orders], json: {productId: p1, quantity: 1}}
    expect: {status: 201}
    capture: {private_id: $.id}
steps:
  - id: unauthorized_read
    request:
      auth: tenant_b
      document: "query GetOrder($id: ID!) { order(id: $id) { id status } }"
      operationName: GetOrder
      variables: {id: {$ref: private_id}}
      errors: required
    expect:
      status: 200
      body:
        - {path: $.data.order, op: eq, value: null}
        - {path: "$.errors[0].extensions.code", op: eq, value: FORBIDDEN}
teardown:
  - id: rm
    requires: [private_id]
    request: {auth: tenant_a, method: DELETE, path: [orders, {$ref: private_id}], response: empty}
    expect: {status: 204}
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/a17_unexpected_errors.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: gql.a17_errors_none_fail, title: A17, owner: qa, complexity: 30}
rule: HTTP 200 with GraphQL errors fails under default errors:none policy.
setup:
  - id: mk
    request: {auth: tenant_a, method: POST, path: [orders], json: {productId: p1, quantity: 1}}
    expect: {status: 201}
    capture: {private_id: $.id}
steps:
  - id: read_with_none_policy
    request:
      auth: tenant_b
      document: "query GetOrder($id: ID!) { order(id: $id) { id } }"
      operationName: GetOrder
      variables: {id: {$ref: private_id}}
    expect:
      status: 200
teardown:
  - id: rm
    requires: [private_id]
    request: {auth: tenant_a, method: DELETE, path: [orders, {$ref: private_id}], response: empty}
    expect: {status: 204}
"#,
    )
    .unwrap();

    fs::write(
        tmp.path().join("specs/a19_a21_syntax_error.yaml"),
        r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {id: gql.a19_a21_bad_syntax_400, title: A19 and A21, owner: qa, complexity: 40}
rule: Invalid GraphQL document reaches server and expected HTTP 400 with GraphQL error passes.
steps:
  - id: send_invalid_doc
    request:
      auth: tenant_a
      document: "query { SYNTAX_ERROR_HERE"
      errors: required
    expect:
      status: 400
      body:
        - {path: "$.errors[0].extensions.code", op: eq, value: GRAPHQL_PARSE_FAILED}
"#,
    )
    .unwrap();

    for (name, marker, status) in [
        ("empty_errors", "RETURN_EMPTY_ERRORS", 200),
        ("no_data_no_errors", "RETURN_NEITHER_DATA_NOR_ERRORS", 200),
        ("html_502", "RETURN_HTML_502", 502),
    ] {
        fs::write(
            tmp.path().join(format!("specs/a20_{name}.yaml")),
            format!(
                r#"
apiVersion: spectl/v1alpha1
kind: Scenario
metadata: {{id: gql.a20.{name}, title: A20 {name}, owner: qa, complexity: 50}}
rule: Malformed GraphQL envelope fails contract check.
steps:
  - id: s1
    request:
      auth: tenant_a
      document: "query {{ {marker} }}"
      errors: allowed
    expect:
      status: {status}
      body:
        - {{path: $.data, op: not_exists}}
"#
            ),
        )
        .unwrap();
    }

    let proj = load_and_compile_project(&tmp.path().join("spectl.config.yaml")).unwrap();
    let selected: Vec<_> = proj.scenarios.iter().collect();
    let resolved =
        resolve_profile_for_scenarios(&proj.config, "local", &selected, |var| match var {
            "TENANT_A_AUTH" => Some("Bearer tenant-a-token".to_string()),
            "TENANT_B_AUTH" => Some("Bearer tenant-b-token".to_string()),
            _ => None,
        })
        .unwrap();

    let report = run_suite(
        &selected,
        &resolved,
        &proj.config.defaults,
        &proj.ledger,
        None,
        &RunOptions::default(),
    )
    .await;

    {
        let st = state.lock().unwrap();
        assert_eq!(
            st.last_gql_headers.get("content-type").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(
            st.last_gql_headers.get("accept").map(String::as_str),
            Some("application/graphql-response+json, application/json")
        );
    }

    let by_id: BTreeMap<_, _> = report
        .scenarios
        .iter()
        .map(|s| (s.spec_id.as_str(), s))
        .collect();

    assert_eq!(
        by_id["orders.cancel.pending"].status,
        GateScenarioStatus::Pass
    );
    assert_eq!(
        by_id["orders.security.cross_tenant"].status,
        GateScenarioStatus::Pass
    );
    assert_eq!(
        by_id["gql.a19_a21_bad_syntax_400"].status,
        GateScenarioStatus::Pass
    );
    assert_eq!(
        by_id["gql.a17_errors_none_fail"].status,
        GateScenarioStatus::Fail
    );
    assert_eq!(
        by_id["gql.a17_errors_none_fail"].steps.as_ref().unwrap()[1].code,
        Some(DiagnosticCode::GraphqlErrorsPolicy)
    );

    for name in ["empty_errors", "no_data_no_errors", "html_502"] {
        let key = format!("gql.a20.{name}");
        assert_eq!(by_id[key.as_str()].status, GateScenarioStatus::Fail);
        assert_eq!(
            by_id[key.as_str()].steps.as_ref().unwrap()[0].code,
            Some(DiagnosticCode::InvalidGraphqlEnvelope)
        );
    }
}
