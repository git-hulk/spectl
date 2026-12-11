use crate::adapter::AdapterDecodeOutcome;
use crate::adapter::http::resolve_value_template;
use crate::assertion::Observation;
use crate::error::DiagnosticCode;
use crate::model::{GraphqlErrorsPolicy, GraphqlRequestPlan, ResponseMode};
use crate::parser::{MAX_NESTING_DEPTH, parse_json_strict};
use crate::profile::ResolvedService;
use crate::transport::{
    DecompressError, RawHttpRequest, RawHttpResponse, TransportError, decompress_response_body,
};
use crate::value::SpecValue;
use std::collections::BTreeMap;

/// Build a `RawHttpRequest` for a `GraphqlRequestPlan` over the shared HTTP transport (§6.3).
pub fn prepare_graphql_request(
    plan: &GraphqlRequestPlan,
    service: &ResolvedService,
    profile_auth: &BTreeMap<String, BTreeMap<String, String>>,
    variables: &BTreeMap<String, SpecValue>,
    extra_headers: &BTreeMap<String, String>,
) -> Result<RawHttpRequest, TransportError> {
    let url = service.base_url.clone();

    let mut headers = extra_headers.clone();
    if let Some(ref auth_name) = plan.auth
        && let Some(auth_hdrs) = profile_auth.get(auth_name)
    {
        for (k, v) in auth_hdrs {
            headers.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in &plan.headers {
        headers.insert(k.clone(), v.clone());
    }
    // Fixed GraphQL over HTTP headers (§6.3)
    headers.insert("content-type".to_string(), "application/json".to_string());
    headers.insert(
        "accept".to_string(),
        "application/graphql-response+json, application/json".to_string(),
    );

    let mut payload = BTreeMap::new();
    payload.insert(
        "query".to_string(),
        SpecValue::String(plan.document.clone()),
    );
    if let Some(ref op_name) = plan.operation_name {
        payload.insert(
            "operationName".to_string(),
            SpecValue::String(op_name.clone()),
        );
    }
    if let Some(ref vars_tpl) = plan.variables {
        let mut resolved_vars = BTreeMap::new();
        for (k, v_tpl) in vars_tpl {
            resolved_vars.insert(k.clone(), resolve_value_template(v_tpl, variables)?);
        }
        payload.insert("variables".to_string(), SpecValue::Object(resolved_vars));
    }

    let body = SpecValue::Object(payload).to_canonical_json().into_bytes();

    Ok(RawHttpRequest {
        method: http::Method::POST,
        url,
        headers,
        body: Some(body),
    })
}

/// Decode and validate a GraphQL HTTP response against envelope rules and `errors` policy (§6.3).
pub fn decode_graphql_response(
    raw: RawHttpResponse,
    errors_policy: GraphqlErrorsPolicy,
    max_response_bytes: usize,
) -> AdapterDecodeOutcome {
    let body_bytes = match decompress_response_body(&raw.headers, raw.body, max_response_bytes) {
        Ok(b) => b,
        Err(DecompressError::ResponseTooLarge(message)) => {
            return AdapterDecodeOutcome::ExecutionError {
                http_status: raw.status,
                duration: raw.duration,
                code: DiagnosticCode::ResponseTooLarge,
                message,
            };
        }
        Err(DecompressError::InvalidEncoding(message)) => {
            return AdapterDecodeOutcome::ContractFailure {
                http_status: raw.status,
                duration: raw.duration,
                code: DiagnosticCode::ResponseModeMismatch,
                message,
            };
        }
    };

    if body_bytes.is_empty() || !has_graphql_media_type(&raw.headers) {
        return AdapterDecodeOutcome::ContractFailure {
            http_status: raw.status,
            duration: raw.duration,
            code: DiagnosticCode::InvalidGraphqlEnvelope,
            message: "GraphQL response must have non-empty body and application/graphql-response+json or application/json Content-Type (§6.3)".to_string(),
        };
    }

    let parsed = match parse_json_strict(&body_bytes, max_response_bytes, MAX_NESTING_DEPTH) {
        Ok(v) => v,
        Err(pe) => {
            return AdapterDecodeOutcome::ContractFailure {
                http_status: raw.status,
                duration: raw.duration,
                code: DiagnosticCode::InvalidGraphqlEnvelope,
                message: format!("GraphQL response is not valid JSON: {}", pe.message),
            };
        }
    };

    let Some(obj) = parsed.as_object() else {
        return AdapterDecodeOutcome::ContractFailure {
            http_status: raw.status,
            duration: raw.duration,
            code: DiagnosticCode::InvalidGraphqlEnvelope,
            message: "GraphQL response root must be a JSON object (§6.3)".to_string(),
        };
    };

    // Envelope rule 2: At least one of `data` or `errors` must be present.
    let data_field = obj.get("data");
    let errors_field = obj.get("errors");
    if data_field.is_none() && errors_field.is_none() {
        return AdapterDecodeOutcome::ContractFailure {
            http_status: raw.status,
            duration: raw.duration,
            code: DiagnosticCode::InvalidGraphqlEnvelope,
            message: "GraphQL response must contain at least 'data' or 'errors' (§6.3)".to_string(),
        };
    }

    // If `data` exists, it must be an object or null.
    if let Some(d) = data_field
        && !matches!(d, SpecValue::Object(_) | SpecValue::Null)
    {
        return AdapterDecodeOutcome::ContractFailure {
            http_status: raw.status,
            duration: raw.duration,
            code: DiagnosticCode::InvalidGraphqlEnvelope,
            message: "GraphQL 'data' field must be an object or null (§6.3)".to_string(),
        };
    }

    // If `errors` exists, it must be a non-empty array of objects each having a string `message`.
    if let Some(errs) = errors_field {
        let Some(arr) = errs.as_array() else {
            return AdapterDecodeOutcome::ContractFailure {
                http_status: raw.status,
                duration: raw.duration,
                code: DiagnosticCode::InvalidGraphqlEnvelope,
                message: "GraphQL 'errors' field must be a non-empty array (§6.3)".to_string(),
            };
        };
        if arr.is_empty() {
            return AdapterDecodeOutcome::ContractFailure {
                http_status: raw.status,
                duration: raw.duration,
                code: DiagnosticCode::InvalidGraphqlEnvelope,
                message: "GraphQL 'errors' array must not be empty (§6.3)".to_string(),
            };
        }
        for item in arr {
            let valid_err_item = item
                .as_object()
                .and_then(|eo| eo.get("message"))
                .and_then(SpecValue::as_str)
                .is_some();
            if !valid_err_item {
                return AdapterDecodeOutcome::ContractFailure {
                    http_status: raw.status,
                    duration: raw.duration,
                    code: DiagnosticCode::InvalidGraphqlEnvelope,
                    message:
                        "each GraphQL error entry must be an object with a string 'message' (§6.3)"
                            .to_string(),
                };
            }
        }
    }

    // If `extensions` exists, it must be an object.
    if let Some(ext) = obj.get("extensions")
        && !matches!(ext, SpecValue::Object(_))
    {
        return AdapterDecodeOutcome::ContractFailure {
            http_status: raw.status,
            duration: raw.duration,
            code: DiagnosticCode::InvalidGraphqlEnvelope,
            message: "GraphQL 'extensions' field must be a JSON object (§6.3)".to_string(),
        };
    }

    // Envelope rule 3: Evaluate declared `errors` policy.
    match errors_policy {
        GraphqlErrorsPolicy::None => {
            if errors_field.is_some() {
                return AdapterDecodeOutcome::ContractFailure {
                    http_status: raw.status,
                    duration: raw.duration,
                    code: DiagnosticCode::GraphqlErrorsPolicy,
                    message: "GraphQL response contains 'errors' under 'errors: none' policy"
                        .to_string(),
                };
            }
            if !matches!(data_field, Some(SpecValue::Object(_))) {
                return AdapterDecodeOutcome::ContractFailure {
                    http_status: raw.status,
                    duration: raw.duration,
                    code: DiagnosticCode::GraphqlErrorsPolicy,
                    message:
                        "GraphQL 'errors: none' policy requires 'data' to be a JSON object (§6.3)"
                            .to_string(),
                };
            }
        }
        GraphqlErrorsPolicy::Required => {
            if errors_field.is_none() {
                return AdapterDecodeOutcome::ContractFailure {
                    http_status: raw.status,
                    duration: raw.duration,
                    code: DiagnosticCode::GraphqlErrorsPolicy,
                    message:
                        "GraphQL response has no 'errors' under 'errors: required' policy (§6.3)"
                            .to_string(),
                };
            }
        }
        GraphqlErrorsPolicy::Allowed => {}
    }

    AdapterDecodeOutcome::Valid(Observation {
        status: raw.status,
        headers: raw.headers,
        body_kind: ResponseMode::Json,
        body: parsed,
        duration: raw.duration,
    })
}

fn has_graphql_media_type(headers: &BTreeMap<String, Vec<Option<String>>>) -> bool {
    let Some(vals) = headers.get("content-type") else {
        return false;
    };
    let Some(Some(first)) = vals.first() else {
        return false;
    };
    let media = first
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    media == "application/graphql-response+json" || media == "application/json"
}
