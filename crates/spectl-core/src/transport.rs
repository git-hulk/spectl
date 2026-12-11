use crate::error::DiagnosticCode;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct RawHttpRequest {
    pub method: http::Method,
    pub url: url::Url,
    /// Lowercase header name -> value
    pub headers: BTreeMap<String, String>,
    pub body: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct RawHttpResponse {
    pub status: u16,
    /// Lowercase header name -> ordered values (`None` if non-UTF-8 bytes)
    pub headers: BTreeMap<String, Vec<Option<String>>>,
    pub body: Vec<u8>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct TransportError {
    pub code: DiagnosticCode,
    pub message: String,
}

/// Shared bounded HTTP transport (§2.1, §8.3, §12.1).
/// Explicitly disables redirects, system proxies, automatic retries, cookie jar,
/// and transparent decompression (`reqwest` compiled without compression features).
#[derive(Clone)]
pub struct HttpTransport {
    client: reqwest::Client,
}

impl HttpTransport {
    pub fn new_isolated() -> Result<Self, TransportError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|e| TransportError {
                code: DiagnosticCode::ConnectError,
                message: format!(
                    "failed to initialize HTTP client: {}",
                    sanitize_reqwest_err(e)
                ),
            })?;
        Ok(Self { client })
    }

    pub async fn send_bounded(
        &self,
        req: RawHttpRequest,
        timeout: Duration,
        max_request_bytes: usize,
        max_response_bytes: usize,
    ) -> Result<RawHttpResponse, TransportError> {
        if timeout.is_zero() {
            return Err(TransportError {
                code: DiagnosticCode::Timeout,
                message: "request deadline expired before send".to_string(),
            });
        }
        if let Some(ref body_bytes) = req.body
            && body_bytes.len() > max_request_bytes
        {
            return Err(TransportError {
                code: DiagnosticCode::InvalidResolvedInput,
                message: format!(
                    "serialized request body ({} bytes) exceeds maxRequestBytes ({max_request_bytes})",
                    body_bytes.len()
                ),
            });
        }

        let started = Instant::now();
        let fut = async {
            let mut builder = self.client.request(req.method, req.url);
            for (k, v) in &req.headers {
                builder = builder.header(k.as_str(), v.as_str());
            }
            if let Some(body_bytes) = req.body {
                builder = builder.body(body_bytes);
            }

            let mut resp = builder.send().await.map_err(classify_reqwest_error)?;
            let status = resp.status().as_u16();

            let mut headers: BTreeMap<String, Vec<Option<String>>> = BTreeMap::new();
            for (h_name, h_val) in resp.headers() {
                let lower = h_name.as_str().to_ascii_lowercase();
                let val_opt = h_val.to_str().ok().map(str::to_string);
                headers.entry(lower).or_default().push(val_opt);
            }

            // Stream response chunks enforcing max_response_bytes before buffering more (§12.1, A15)
            let mut body = Vec::new();
            while let Some(chunk) = resp.chunk().await.map_err(|e| TransportError {
                code: if e.is_timeout() {
                    DiagnosticCode::Timeout
                } else {
                    DiagnosticCode::BodyReadError
                },
                message: format!(
                    "error reading response body stream: {}",
                    sanitize_reqwest_err(e)
                ),
            })? {
                if body.len().saturating_add(chunk.len()) > max_response_bytes {
                    return Err(TransportError {
                        code: DiagnosticCode::ResponseTooLarge,
                        message: format!(
                            "response body exceeds maxResponseBytes ({max_response_bytes})"
                        ),
                    });
                }
                body.extend_from_slice(&chunk);
            }

            let duration_ms = started.elapsed().as_millis() as u64;
            Ok(RawHttpResponse {
                status,
                headers,
                body,
                duration_ms,
            })
        };

        tokio::time::timeout(timeout, fut)
            .await
            .map_err(|_| TransportError {
                code: DiagnosticCode::Timeout,
                message: format!("request timed out after {} ms", timeout.as_millis()),
            })?
    }
}

fn classify_reqwest_error(err: reqwest::Error) -> TransportError {
    if err.is_timeout() {
        return TransportError {
            code: DiagnosticCode::Timeout,
            message: "HTTP request timed out".to_string(),
        };
    }
    let is_body_or_decode = err.is_body() || err.is_decode();
    let msg = sanitize_reqwest_err(err);
    let lower = msg.to_ascii_lowercase();
    let code = if lower.contains("tls")
        || lower.contains("certificate")
        || lower.contains("handshake")
        || lower.contains("ssl")
        || lower.contains("webpki")
    {
        DiagnosticCode::TlsError
    } else if is_body_or_decode {
        DiagnosticCode::BodyReadError
    } else {
        DiagnosticCode::ConnectError
    };
    TransportError { code, message: msg }
}

/// Strip URLs/queries from `reqwest::Error` so query tokens or secrets never leak in diagnostics (§11.4).
fn sanitize_reqwest_err(err: reqwest::Error) -> String {
    err.without_url().to_string()
}
