use crate::adapter::sse::{SseStreamParser, has_sse_media_type};
use crate::error::DiagnosticCode;
use crate::model::SseOptions;
use flate2::read::{DeflateDecoder, MultiGzDecoder, ZlibDecoder};
use std::collections::BTreeMap;
use std::io::Read;
use std::time::{Duration, Instant};

const DEFAULT_ACCEPT_ENCODING: &str = "gzip, deflate, br";
const MAX_CONTENT_ENCODING_LAYERS: usize = 4;

#[derive(Debug, Clone)]
pub(crate) enum DecompressError {
    ResponseTooLarge(String),
    InvalidEncoding(String),
}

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
    pub duration: u64,
}

#[derive(Debug, Clone)]
pub struct TransportError {
    pub code: DiagnosticCode,
    pub message: String,
}

/// Shared bounded HTTP transport (§2.1, §8.3, §12.1).
/// Explicitly disables redirects, system proxies, and cookie jar, and enforces
/// `maxResponseBytes` on both wire streams and transparent decompression.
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
        self.send_bounded_with_sse(req, timeout, max_request_bytes, max_response_bytes, None)
            .await
    }

    pub(crate) async fn send_bounded_with_sse(
        &self,
        req: RawHttpRequest,
        timeout: Duration,
        max_request_bytes: usize,
        max_response_bytes: usize,
        sse_options: Option<&SseOptions>,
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
            if !req.headers.contains_key("accept-encoding") {
                builder = builder.header(http::header::ACCEPT_ENCODING, DEFAULT_ACCEPT_ENCODING);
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

            let mut sse_watcher = if sse_options.is_some_and(SseOptions::has_stop_condition)
                && has_sse_media_type(&headers)
                && !has_non_identity_content_encoding(&headers)
            {
                Some(SseStreamParser::new(max_response_bytes, sse_options))
            } else {
                None
            };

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
                if let Some(ref mut watcher) = sse_watcher {
                    match watcher.push_bytes(&chunk) {
                        Ok(true) | Err(_) => break,
                        Ok(false) => {}
                    }
                }
            }

            let duration = started.elapsed().as_millis() as u64;
            Ok(RawHttpResponse {
                status,
                headers,
                body,
                duration,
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

fn has_non_identity_content_encoding(headers: &BTreeMap<String, Vec<Option<String>>>) -> bool {
    let Some(raw_values) = headers.get("content-encoding") else {
        return false;
    };
    raw_values.iter().any(|opt| match opt {
        None => true,
        Some(val) => val.split(',').any(|tok| {
            let norm = tok.trim();
            !norm.is_empty() && !norm.eq_ignore_ascii_case("identity")
        }),
    })
}

/// Transparently decompress an HTTP response body according to `Content-Encoding`
/// (`gzip`, `x-gzip`, `deflate`, `br`, `identity`) in reverse order per RFC 9110 §8.4,
/// strictly bounded by `max_response_bytes` to prevent decompression bombs.
pub(crate) fn decompress_response_body(
    headers: &BTreeMap<String, Vec<Option<String>>>,
    body: Vec<u8>,
    max_response_bytes: usize,
) -> Result<Vec<u8>, DecompressError> {
    let Some(raw_values) = headers.get("content-encoding") else {
        return Ok(body);
    };

    let mut codings: Vec<String> = Vec::new();
    for opt in raw_values {
        let Some(val) = opt else {
            return Err(DecompressError::InvalidEncoding(
                "Content-Encoding header contains non-UTF-8 bytes".to_string(),
            ));
        };
        for token in val.split(',') {
            let norm = token.trim().to_ascii_lowercase();
            if !norm.is_empty() && norm != "identity" {
                codings.push(norm);
            }
        }
    }

    if codings.is_empty() || body.is_empty() {
        return Ok(body);
    }

    if codings.len() > MAX_CONTENT_ENCODING_LAYERS {
        return Err(DecompressError::InvalidEncoding(format!(
            "Content-Encoding chain length ({}) exceeds limit of {MAX_CONTENT_ENCODING_LAYERS}",
            codings.len()
        )));
    }

    let mut current = body;
    for coding in codings.iter().rev() {
        current = match coding.as_str() {
            "gzip" | "x-gzip" => read_bounded_decoded(
                MultiGzDecoder::new(current.as_slice()),
                coding,
                max_response_bytes,
            )?,
            "deflate" => match read_bounded_decoded(
                ZlibDecoder::new(current.as_slice()),
                coding,
                max_response_bytes,
            ) {
                Ok(decoded) => decoded,
                Err(DecompressError::ResponseTooLarge(msg)) => {
                    return Err(DecompressError::ResponseTooLarge(msg));
                }
                Err(DecompressError::InvalidEncoding(_)) => read_bounded_decoded(
                    DeflateDecoder::new(current.as_slice()),
                    coding,
                    max_response_bytes,
                )?,
            },
            "br" => read_bounded_decoded(
                brotli::Decompressor::new(current.as_slice(), 4096),
                coding,
                max_response_bytes,
            )?,
            other => {
                return Err(DecompressError::InvalidEncoding(format!(
                    "unsupported Content-Encoding '{other}'"
                )));
            }
        };
    }

    Ok(current)
}

fn read_bounded_decoded<R: Read>(
    reader: R,
    coding: &str,
    max_response_bytes: usize,
) -> Result<Vec<u8>, DecompressError> {
    let limit = (max_response_bytes as u64).saturating_add(1);
    let mut out = Vec::new();
    reader.take(limit).read_to_end(&mut out).map_err(|e| {
        DecompressError::InvalidEncoding(format!("failed to decode '{coding}' response body: {e}"))
    })?;
    if out.len() > max_response_bytes {
        return Err(DecompressError::ResponseTooLarge(format!(
            "decompressed '{coding}' response body exceeds maxResponseBytes ({max_response_bytes})"
        )));
    }
    Ok(out)
}
