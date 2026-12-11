use crate::adapter::AdapterDecodeOutcome;
use crate::adapter::sse::{SseStreamParser, has_sse_media_type};
use crate::assertion::Observation;
use crate::compiler::validate_static_path_segment;
use crate::error::DiagnosticCode;
use crate::model::{HttpRequestPlan, ResponseMode, SseOptions, StringOrRef, ValueTemplate};
use crate::parser::{MAX_NESTING_DEPTH, parse_json_strict};
use crate::profile::ResolvedService;
use crate::transport::{
    DecompressError, RawHttpRequest, RawHttpResponse, TransportError, decompress_response_body,
};
use crate::value::SpecValue;
use std::collections::BTreeMap;

/// Build a `RawHttpRequest` from a compiled `HttpRequestPlan`, resolving `$ref` inputs safely (§5.2, §6.2).
pub fn prepare_http_request(
    plan: &HttpRequestPlan,
    service: &ResolvedService,
    profile_auth: &BTreeMap<String, BTreeMap<String, String>>,
    variables: &BTreeMap<String, SpecValue>,
    extra_headers: &BTreeMap<String, String>,
) -> Result<RawHttpRequest, TransportError> {
    let mut resolved_segments = Vec::with_capacity(plan.path.len());
    for seg in &plan.path {
        let s = resolve_string_ref(seg, variables, "path segment")?;
        validate_static_path_segment(&s).map_err(|msg| TransportError {
            code: DiagnosticCode::InvalidResolvedInput,
            message: format!("invalid resolved path segment: {msg}"),
        })?;
        resolved_segments.push(s);
    }

    let mut url = service.base_url.clone();
    {
        let mut path_mut = url.path_segments_mut().map_err(|()| TransportError {
            code: DiagnosticCode::InvalidResolvedInput,
            message: "service baseUrl cannot accept path segments".to_string(),
        })?;
        path_mut.pop_if_empty();
        for seg in &resolved_segments {
            path_mut.push(seg);
        }
    }

    if !plan.query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for q in &plan.query {
            let val_s = resolve_string_ref(&q.value, variables, "query parameter")?;
            if val_s.chars().any(char::is_control) {
                return Err(TransportError {
                    code: DiagnosticCode::InvalidResolvedInput,
                    message: format!(
                        "resolved query parameter '{}' contains control characters",
                        q.name
                    ),
                });
            }
            pairs.append_pair(&q.name, &val_s);
        }
    }

    // Security invariant (§6.2, §12.1): scheme, host, and port MUST match service.base_url
    if url.scheme() != service.base_url.scheme()
        || url.host_str() != service.base_url.host_str()
        || url.port_or_known_default() != service.base_url.port_or_known_default()
    {
        return Err(TransportError {
            code: DiagnosticCode::InvalidResolvedInput,
            message: "resolved URL attempted to alter service baseUrl host".to_string(),
        });
    }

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

    if plan.response == ResponseMode::Json && !headers.contains_key("accept") {
        headers.insert("accept".to_string(), "application/json".to_string());
    } else if plan.response == ResponseMode::Sse {
        if !headers.contains_key("accept") {
            headers.insert("accept".to_string(), "text/event-stream".to_string());
        }
        if plan
            .sse
            .as_ref()
            .is_some_and(SseOptions::has_stop_condition)
            && !headers.contains_key("accept-encoding")
        {
            headers.insert("accept-encoding".to_string(), "identity".to_string());
        }
    }

    let body = if let Some(ref tpl) = plan.json {
        let resolved_json = resolve_value_template(tpl, variables)?;
        if !headers.contains_key("content-type") {
            headers.insert("content-type".to_string(), "application/json".to_string());
        }
        Some(resolved_json.to_canonical_json().into_bytes())
    } else {
        None
    };

    Ok(RawHttpRequest {
        method: plan.method.to_http_method(),
        url,
        headers,
        body,
    })
}

pub fn resolve_string_ref(
    sr: &StringOrRef,
    variables: &BTreeMap<String, SpecValue>,
    context: &str,
) -> Result<String, TransportError> {
    match sr {
        StringOrRef::Literal(s) => Ok(s.clone()),
        StringOrRef::Ref(var) => {
            let Some(val) = variables.get(var) else {
                return Err(TransportError {
                    code: DiagnosticCode::InvalidResolvedInput,
                    message: format!("referenced variable '{var}' is not bound"),
                });
            };
            let Some(s) = val.as_str() else {
                return Err(TransportError {
                    code: DiagnosticCode::InvalidResolvedInput,
                    message: format!(
                        "{context} reference '{var}' resolved to {}, expected string (§5.2)",
                        val.kind_name()
                    ),
                });
            };
            Ok(s.to_string())
        }
    }
}

pub fn resolve_value_template(
    tpl: &ValueTemplate,
    variables: &BTreeMap<String, SpecValue>,
) -> Result<SpecValue, TransportError> {
    match tpl {
        ValueTemplate::Literal(v) => Ok(v.clone()),
        ValueTemplate::Ref(var) => variables.get(var).cloned().ok_or_else(|| TransportError {
            code: DiagnosticCode::InvalidResolvedInput,
            message: format!("referenced variable '{var}' is not bound"),
        }),
        ValueTemplate::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(resolve_value_template(item, variables)?);
            }
            Ok(SpecValue::Array(out))
        }
        ValueTemplate::Object(map) => {
            let mut out = BTreeMap::new();
            for (k, v) in map {
                out.insert(k.clone(), resolve_value_template(v, variables)?);
            }
            Ok(SpecValue::Object(out))
        }
    }
}

/// Decode a `RawHttpResponse` according to the HTTP action's declared `ResponseMode` (§6.2).
pub fn decode_http_response(
    raw: RawHttpResponse,
    mode: ResponseMode,
    max_response_bytes: usize,
) -> AdapterDecodeOutcome {
    decode_http_response_with_sse(raw, mode, max_response_bytes, None)
}

pub(crate) fn decode_http_response_with_sse(
    raw: RawHttpResponse,
    mode: ResponseMode,
    max_response_bytes: usize,
    sse_options: Option<&SseOptions>,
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

    match mode {
        ResponseMode::Empty => {
            if !body_bytes.is_empty() {
                return AdapterDecodeOutcome::ContractFailure {
                    http_status: raw.status,
                    duration: raw.duration,
                    code: DiagnosticCode::ResponseModeMismatch,
                    message: format!(
                        "expected empty response body, received {} bytes",
                        body_bytes.len()
                    ),
                };
            }
            AdapterDecodeOutcome::Valid(Observation {
                status: raw.status,
                headers: raw.headers,
                body_kind: ResponseMode::Empty,
                body: SpecValue::Null,
                duration: raw.duration,
            })
        }
        ResponseMode::Text => match String::from_utf8(body_bytes) {
            Ok(text) => AdapterDecodeOutcome::Valid(Observation {
                status: raw.status,
                headers: raw.headers,
                body_kind: ResponseMode::Text,
                body: SpecValue::String(text),
                duration: raw.duration,
            }),
            Err(_) => AdapterDecodeOutcome::ContractFailure {
                http_status: raw.status,
                duration: raw.duration,
                code: DiagnosticCode::ResponseModeMismatch,
                message: "response body in 'text' mode is not valid UTF-8".to_string(),
            },
        },
        ResponseMode::Json => {
            if body_bytes.is_empty() {
                return AdapterDecodeOutcome::ContractFailure {
                    http_status: raw.status,
                    duration: raw.duration,
                    code: DiagnosticCode::ResponseModeMismatch,
                    message: "expected non-empty JSON response body, received 0 bytes".to_string(),
                };
            }
            if !has_json_media_type(&raw.headers) {
                return AdapterDecodeOutcome::ContractFailure {
                    http_status: raw.status,
                    duration: raw.duration,
                    code: DiagnosticCode::ResponseModeMismatch,
                    message:
                        "response Content-Type must be application/json or application/*+json (§6.2)"
                            .to_string(),
                };
            }
            match parse_json_strict(&body_bytes, max_response_bytes, MAX_NESTING_DEPTH) {
                Ok(val) => AdapterDecodeOutcome::Valid(Observation {
                    status: raw.status,
                    headers: raw.headers,
                    body_kind: ResponseMode::Json,
                    body: val,
                    duration: raw.duration,
                }),
                Err(pe) => AdapterDecodeOutcome::ContractFailure {
                    http_status: raw.status,
                    duration: raw.duration,
                    code: DiagnosticCode::ResponseModeMismatch,
                    message: format!("invalid JSON in response body: {}", pe.message),
                },
            }
        }
        ResponseMode::Sse => {
            if !has_sse_media_type(&raw.headers) {
                return AdapterDecodeOutcome::ContractFailure {
                    http_status: raw.status,
                    duration: raw.duration,
                    code: DiagnosticCode::ResponseModeMismatch,
                    message: "response Content-Type must be text/event-stream for 'sse' mode"
                        .to_string(),
                };
            }
            let mut parser = SseStreamParser::new(max_response_bytes, sse_options);
            if let Err(msg) = parser.push_bytes(&body_bytes) {
                return AdapterDecodeOutcome::ContractFailure {
                    http_status: raw.status,
                    duration: raw.duration,
                    code: DiagnosticCode::ResponseModeMismatch,
                    message: msg,
                };
            }
            match parser.finish() {
                Ok(val) => AdapterDecodeOutcome::Valid(Observation {
                    status: raw.status,
                    headers: raw.headers,
                    body_kind: ResponseMode::Sse,
                    body: val,
                    duration: raw.duration,
                }),
                Err(msg) => AdapterDecodeOutcome::ContractFailure {
                    http_status: raw.status,
                    duration: raw.duration,
                    code: DiagnosticCode::ResponseModeMismatch,
                    message: msg,
                },
            }
        }
    }
}

pub fn has_json_media_type(headers: &BTreeMap<String, Vec<Option<String>>>) -> bool {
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
    if media == "application/json" {
        return true;
    }
    if let Some(sub) = media.strip_prefix("application/")
        && let Some(prefix) = sub.strip_suffix("+json")
        && !prefix.is_empty()
    {
        return true;
    }
    false
}
