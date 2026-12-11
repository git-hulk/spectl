//! Shared deterministic in-memory Order API fixture supporting HTTP, GraphQL,
//! per-scenario `/__test__/reset`, and configurable seeded defects for POC verification.

use axum::{
    Json, Router,
    extract::{Path as AxumPath, RawQuery, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::{get, options, post, put},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SeededDefect {
    #[default]
    None,
    /// §13.3 #1: Incorrect HTTP status (200 instead of 422 on invalid quantity)
    IncorrectHttpStatus,
    /// §13.3 #2: Wrong business field value (wrong totalCents calculation)
    WrongBusinessFieldValue,
    /// §13.3 #3: GraphQL returns errors with HTTP 200 on normal GetOrder
    GraphqlUnexpectedErrorsWith200,
    /// §13.3 #4: GraphQL mutation reports success but state remains PENDING
    GraphqlMutationNoStateChange,
    /// §13.3 #5: Tenant B can read Tenant A's order
    BrokenTenantIsolation,
    /// §13.3 #6: Valid contract status, differing projected field in compare mode
    DifferingProjectedFieldInCompare,
    /// §13.3 #7: Resource cleanup DELETE fails with HTTP 500
    CleanupFails,
    /// Extra compare test hook: omit an optional unasserted field
    OmitCompareExtraField,
    /// Extra compare test hook: set an optional unasserted field to "v1"
    IncludeCompareExtraFieldV1,
}

#[derive(Debug, Clone)]
pub struct OrderRecord {
    pub id: String,
    pub owner: String,
    pub product_id: String,
    pub quantity: i64,
    pub total_cents: i64,
    pub status: String,
    pub note: String,
}

pub struct MockOrderServer {
    pub id_prefix: String,
    pub next_seq: u64,
    pub orders: BTreeMap<String, OrderRecord>,
    pub defect: SeededDefect,
    pub hit_counter: usize,
}

impl MockOrderServer {
    pub fn new(id_prefix: &str) -> Self {
        Self {
            id_prefix: id_prefix.to_string(),
            next_seq: 0,
            orders: BTreeMap::new(),
            defect: SeededDefect::None,
            hit_counter: 0,
        }
    }
}

pub fn build_order_api_router(state: Arc<Mutex<MockOrderServer>>) -> Router {
    Router::new()
        .route(
            "/__test__/reset",
            post(|State(st): State<Arc<Mutex<MockOrderServer>>>| async move {
                let mut s = st.lock().unwrap();
                s.orders.clear();
                s.next_seq = 0;
                StatusCode::NO_CONTENT
            }),
        )
        .route(
            "/health",
            get(|State(st): State<Arc<Mutex<MockOrderServer>>>| async move {
                let mut s = st.lock().unwrap();
                s.hit_counter += 1;
                let mut payload = serde_json::Map::new();
                payload.insert("status".to_string(), json!("ok"));
                match s.defect {
                    SeededDefect::IncludeCompareExtraFieldV1 => {
                        payload.insert("compareMeta".to_string(), json!("v1"));
                    }
                    SeededDefect::DifferingProjectedFieldInCompare => {
                        payload.insert("compareMeta".to_string(), json!("v2"));
                    }
                    SeededDefect::OmitCompareExtraField => {}
                    _ => {
                        payload.insert("compareMeta".to_string(), json!("stable"));
                    }
                }
                (StatusCode::OK, Json(Value::Object(payload)))
            }),
        )
        .route(
            "/ping",
            get(|State(st): State<Arc<Mutex<MockOrderServer>>>| async move {
                st.lock().unwrap().hit_counter += 1;
                (StatusCode::OK, "pong")
            }),
        )
        .route(
            "/catalog/{sku}",
            get(|AxumPath(sku): AxumPath<String>| async move {
                (
                    StatusCode::OK,
                    Json(json!({"sku": sku, "unitPrice": 19.90})),
                )
            }),
        )
        .route(
            "/orders",
            options(|| async {
                (
                    StatusCode::NO_CONTENT,
                    [(header::ALLOW, "GET, POST, OPTIONS")],
                    "",
                )
            })
            .post(
                |State(st): State<Arc<Mutex<MockOrderServer>>>,
                 headers: HeaderMap,
                 Json(body): Json<Value>| async move {
                    let Some(owner) = extract_auth(&headers) else {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"code": "UNAUTHORIZED"})),
                        )
                            .into_response();
                    };
                    let mut s = st.lock().unwrap();
                    s.hit_counter += 1;

                    let product_id = body
                        .get("productId")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let quantity = body.get("quantity").and_then(Value::as_i64).unwrap_or(0);

                    if quantity <= 0 {
                        let code_status = if s.defect == SeededDefect::IncorrectHttpStatus {
                            StatusCode::OK
                        } else {
                            StatusCode::UNPROCESSABLE_ENTITY
                        };
                        return (code_status, Json(json!({"code": "INVALID_QUANTITY"})))
                            .into_response();
                    }

                    if product_id != "product-001" {
                        return (
                            StatusCode::NOT_FOUND,
                            Json(json!({"code": "PRODUCT_NOT_FOUND"})),
                        )
                            .into_response();
                    }

                    s.next_seq += 1;
                    let id = format!("{}-{}", s.id_prefix, s.next_seq);
                    let total_cents = if s.defect == SeededDefect::WrongBusinessFieldValue {
                        999_999
                    } else {
                        1250 * quantity
                    };
                    let rec = OrderRecord {
                        id: id.clone(),
                        owner,
                        product_id,
                        quantity,
                        total_cents,
                        status: "PENDING".to_string(),
                        note: String::new(),
                    };
                    s.orders.insert(id, rec.clone());
                    (StatusCode::CREATED, Json(order_to_json(&rec))).into_response()
                },
            )
            .get(
                |State(st): State<Arc<Mutex<MockOrderServer>>>,
                 headers: HeaderMap,
                 RawQuery(raw_q): RawQuery| async move {
                    let Some(owner) = extract_auth(&headers) else {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"code": "UNAUTHORIZED"})),
                        )
                            .into_response();
                    };
                    let mut status_filter: Option<String> = None;
                    let mut tags = Vec::new();
                    if let Some(q) = raw_q {
                        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
                            if k == "status" {
                                status_filter = Some(v.into_owned());
                            } else if k == "tag" {
                                tags.push(v.into_owned());
                            }
                        }
                    }

                    let s = st.lock().unwrap();
                    let items: Vec<Value> = s
                        .orders
                        .values()
                        .filter(|o| o.owner == owner)
                        .filter(|o| status_filter.as_ref().is_none_or(|sf| &o.status == sf))
                        .map(order_to_json)
                        .collect();
                    (
                        StatusCode::OK,
                        Json(json!({
                            "count": items.len(),
                            "items": items,
                            "appliedTags": tags
                        })),
                    )
                        .into_response()
                },
            ),
        )
        .route(
            "/orders/{id}",
            get(
                |State(st): State<Arc<Mutex<MockOrderServer>>>,
                 headers: HeaderMap,
                 AxumPath(id): AxumPath<String>| async move {
                    let Some(owner) = extract_auth(&headers) else {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"code": "UNAUTHORIZED"})),
                        )
                            .into_response();
                    };
                    let s = st.lock().unwrap();
                    match s.orders.get(&id) {
                        None => (
                            StatusCode::NOT_FOUND,
                            Json(json!({"code": "ORDER_NOT_FOUND"})),
                        )
                            .into_response(),
                        Some(rec) => {
                            if rec.owner != owner && s.defect != SeededDefect::BrokenTenantIsolation
                            {
                                return (
                                    StatusCode::FORBIDDEN,
                                    Json(json!({"code": "FORBIDDEN"})),
                                )
                                    .into_response();
                            }
                            (StatusCode::OK, Json(order_to_json(rec))).into_response()
                        }
                    }
                },
            )
            .patch(
                |State(st): State<Arc<Mutex<MockOrderServer>>>,
                 headers: HeaderMap,
                 AxumPath(id): AxumPath<String>,
                 Json(body): Json<Value>| async move {
                    let Some(owner) = extract_auth(&headers) else {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"code": "UNAUTHORIZED"})),
                        )
                            .into_response();
                    };
                    let mut s = st.lock().unwrap();
                    let defect = s.defect;
                    let Some(rec) = s.orders.get_mut(&id) else {
                        return (
                            StatusCode::NOT_FOUND,
                            Json(json!({"code": "ORDER_NOT_FOUND"})),
                        )
                            .into_response();
                    };
                    if rec.owner != owner {
                        return (
                            StatusCode::FORBIDDEN,
                            Json(json!({"code": "FORBIDDEN"})),
                        )
                            .into_response();
                    }
                    if let Some(q) = body.get("quantity").and_then(Value::as_i64) {
                        rec.quantity = q;
                        rec.total_cents = if defect == SeededDefect::WrongBusinessFieldValue {
                            1
                        } else {
                            1250 * q
                        };
                    }
                    (StatusCode::OK, Json(order_to_json(rec))).into_response()
                },
            )
            .delete(
                |State(st): State<Arc<Mutex<MockOrderServer>>>,
                 headers: HeaderMap,
                 AxumPath(id): AxumPath<String>| async move {
                    let Some(owner) = extract_auth(&headers) else {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"code": "UNAUTHORIZED"})),
                        )
                            .into_response();
                    };
                    let mut s = st.lock().unwrap();
                    if s.defect == SeededDefect::CleanupFails {
                        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                    }
                    let Some(rec) = s.orders.get(&id) else {
                        return (
                            StatusCode::NOT_FOUND,
                            Json(json!({"code": "ORDER_NOT_FOUND"})),
                        )
                            .into_response();
                    };
                    if rec.owner != owner {
                        return (
                            StatusCode::FORBIDDEN,
                            Json(json!({"code": "FORBIDDEN"})),
                        )
                            .into_response();
                    }
                    s.orders.remove(&id);
                    StatusCode::NO_CONTENT.into_response()
                },
            ),
        )
        .route(
            "/orders/{id}/note",
            put(
                |State(st): State<Arc<Mutex<MockOrderServer>>>,
                 headers: HeaderMap,
                 AxumPath(id): AxumPath<String>,
                 Json(body): Json<Value>| async move {
                    let Some(owner) = extract_auth(&headers) else {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"code": "UNAUTHORIZED"})),
                        )
                            .into_response();
                    };
                    let mut s = st.lock().unwrap();
                    let Some(rec) = s.orders.get_mut(&id) else {
                        return (
                            StatusCode::NOT_FOUND,
                            Json(json!({"code": "ORDER_NOT_FOUND"})),
                        )
                            .into_response();
                    };
                    if rec.owner != owner {
                        return (
                            StatusCode::FORBIDDEN,
                            Json(json!({"code": "FORBIDDEN"})),
                        )
                            .into_response();
                    }
                    rec.note = body
                        .get("note")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    (StatusCode::OK, Json(order_to_json(rec))).into_response()
                },
            ),
        )
        .route(
            "/graphql",
            post(
                |State(st): State<Arc<Mutex<MockOrderServer>>>,
                 headers: HeaderMap,
                 Json(payload): Json<Value>| async move {
                    let caller = extract_auth(&headers).unwrap_or_default();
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

                    let open_braces = query.chars().filter(|&c| c == '{').count();
                    let close_braces = query.chars().filter(|&c| c == '}').count();
                    if open_braces == 0 || open_braces != close_braces {
                        return (
                            StatusCode::BAD_REQUEST,
                            [(header::CONTENT_TYPE, "application/graphql-response+json")],
                            Json(json!({
                                "errors": [{
                                    "message": "Syntax Error: Unbalanced braces in GraphQL document",
                                    "extensions": {"code": "GRAPHQL_PARSE_FAILED"}
                                }]
                            })),
                        )
                            .into_response();
                    }

                    let mut s = st.lock().unwrap();
                    s.hit_counter += 1;
                    let defect = s.defect;

                    if defect == SeededDefect::GraphqlUnexpectedErrorsWith200 {
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "data": null,
                                "errors": [{"message": "Unexpected internal GraphQL error"}]
                            })),
                        )
                            .into_response();
                    }

                    if op == "ShipOrder" || query.contains("shipOrder") {
                        if let Some(rec) = s.orders.get_mut(id) {
                            if rec.owner != caller && defect != SeededDefect::BrokenTenantIsolation
                            {
                                return gql_forbidden("shipOrder");
                            }
                            rec.status = "SHIPPED".to_string();
                            return (
                                StatusCode::OK,
                                Json(json!({"data": {"shipOrder": {"id": rec.id, "status": rec.status}}})),
                            )
                                .into_response();
                        }
                        return (StatusCode::OK, Json(json!({"data": {"shipOrder": null}})))
                            .into_response();
                    }

                    if op == "CancelOrder" || query.contains("cancelOrder") {
                        if let Some(rec) = s.orders.get_mut(id) {
                            if rec.owner != caller && defect != SeededDefect::BrokenTenantIsolation
                            {
                                return gql_forbidden("cancelOrder");
                            }
                            if rec.status == "SHIPPED" {
                                return (
                                    StatusCode::OK,
                                    Json(json!({
                                        "data": {"cancelOrder": null},
                                        "errors": [{
                                            "message": "Cannot cancel a shipped order",
                                            "extensions": {"code": "CANNOT_CANCEL_SHIPPED"}
                                        }]
                                    })),
                                )
                                    .into_response();
                            }
                            if defect != SeededDefect::GraphqlMutationNoStateChange {
                                rec.status = "CANCELLED".to_string();
                            }
                            return (
                                StatusCode::OK,
                                Json(json!({"data": {"cancelOrder": {"id": rec.id}}})),
                            )
                                .into_response();
                        }
                        return (StatusCode::OK, Json(json!({"data": {"cancelOrder": null}})))
                            .into_response();
                    }

                    if op == "OrderAudit" || query.contains("orderAudit") {
                        if let Some(rec) = s.orders.get(id) {
                            if rec.owner != caller && defect != SeededDefect::BrokenTenantIsolation
                            {
                                return gql_forbidden("orderAudit");
                            }
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "data": {
                                        "orderAudit": {
                                            "summary": {"status": rec.status},
                                            "restrictedAuditLog": null
                                        }
                                    },
                                    "errors": [{
                                        "message": "Field restrictedAuditLog requires auditor role",
                                        "extensions": {"code": "FORBIDDEN_FIELD"}
                                    }]
                                })),
                            )
                                .into_response();
                        }
                    }

                    if let Some(rec) = s.orders.get(id) {
                        if rec.owner != caller && defect != SeededDefect::BrokenTenantIsolation {
                            return gql_forbidden("order");
                        }
                        return (
                            StatusCode::OK,
                            Json(json!({
                                "data": {
                                    "order": {
                                        "id": rec.id,
                                        "status": rec.status
                                    }
                                }
                            })),
                        )
                            .into_response();
                    }

                    (StatusCode::OK, Json(json!({"data": {"order": null}}))).into_response()
                },
            ),
        )
        .with_state(state)
}

pub async fn spawn_order_api_server(id_prefix: &str) -> (String, Arc<Mutex<MockOrderServer>>) {
    let state = Arc::new(Mutex::new(MockOrderServer::new(id_prefix)));
    let app = build_order_api_router(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral loopback port");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), state)
}

fn extract_auth(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn order_to_json(rec: &OrderRecord) -> Value {
    json!({
        "id": rec.id,
        "productId": rec.product_id,
        "quantity": rec.quantity,
        "totalCents": rec.total_cents,
        "status": rec.status,
        "note": rec.note
    })
}

fn gql_forbidden(field: &str) -> axum::response::Response {
    let mut data = serde_json::Map::new();
    data.insert(field.to_string(), Value::Null);
    (
        StatusCode::OK,
        Json(json!({
            "data": data,
            "errors": [{
                "message": "Forbidden access across tenants",
                "extensions": {"code": "FORBIDDEN"}
            }]
        })),
    )
        .into_response()
}
