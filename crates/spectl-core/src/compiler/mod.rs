//! Static specification compiler (zero network side effects, zero runtime credential reads).

pub mod config;
pub mod digest;
pub mod scenario;

pub use config::compile_project_config;
pub use scenario::compile_scenario;

use crate::error::{Diagnostic, DiagnosticCode};
use crate::known_failures::compile_known_failures;
use crate::loader::{discover_spec_files, load_document_file, resolve_contained_path};
use crate::model::{CompiledScenario, KnownFailuresLedger, ProjectConfig, RetryPolicy};
use crate::value::{SpecNumber, SpecValue};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Fully loaded and statically validated project workspace (offline-safe).
#[derive(Debug, Clone)]
pub struct LoadedProject {
    pub root_dir: PathBuf,
    pub config: ProjectConfig,
    pub scenarios: Vec<CompiledScenario>,
    pub ledger: KnownFailuresLedger,
}

pub fn sha256_prefixed(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(7 + 64);
    out.push_str("sha256:");
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub fn is_valid_ident(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

pub fn is_valid_spec_id(s: &str) -> bool {
    if s.is_empty() || s.len() > 128 {
        return false;
    }
    if !s.as_bytes()[0].is_ascii_lowercase() {
        return false;
    }
    for seg in s.split('.') {
        if seg.is_empty() {
            return false;
        }
        if !seg
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        {
            return false;
        }
    }
    true
}

pub fn validate_static_path_segment(seg: &str) -> Result<(), String> {
    if seg.is_empty() {
        return Err("path segment must not be empty".to_string());
    }
    if seg == "." || seg == ".." {
        return Err(format!("dot path segment '{seg}' is forbidden"));
    }
    for ch in seg.chars() {
        if ch == '/' || ch == '\\' {
            return Err(format!(
                "slash character '{ch}' in path segment '{seg}' is forbidden"
            ));
        }
        if ch.is_control() {
            return Err("control characters in path segment are forbidden".to_string());
        }
    }
    Ok(())
}

pub fn validate_base_url(raw: &str) -> Result<url::Url, String> {
    let parsed = url::Url::parse(raw).map_err(|e| format!("invalid baseUrl: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "unsupported baseUrl scheme '{}'; only http and https are allowed",
            parsed.scheme()
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("baseUrl must not contain userinfo credentials".to_string());
    }
    if parsed.host_str().is_none() {
        return Err("baseUrl must contain a valid host".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("baseUrl must not contain query or fragment".to_string());
    }
    if let Some(segs) = parsed.path_segments() {
        for seg in segs {
            let lower = seg.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "." | ".." | "%2e" | "%2e%2e" | ".%2e" | "%2e."
            ) {
                return Err(format!("dot path segment '{seg}' in baseUrl is forbidden"));
            }
        }
    }
    Ok(parsed)
}

pub fn validate_http_sink_listen_url(raw: &str) -> Result<url::Url, String> {
    let parsed = url::Url::parse(raw).map_err(|e| format!("invalid HTTP_SINK listen URL: {e}"))?;
    if parsed.scheme() != "http" {
        return Err(format!(
            "unsupported HTTP_SINK listen scheme '{}'; only 'http' is allowed",
            parsed.scheme()
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("HTTP_SINK listen URL must not contain userinfo credentials".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("HTTP_SINK listen URL must not contain query or fragment".to_string());
    }
    if parsed.path() != "/" {
        return Err("HTTP_SINK listen URL must not declare a non-root path".to_string());
    }
    if parsed.port().is_none() {
        return Err("HTTP_SINK listen URL must specify an explicit port".to_string());
    }
    let is_loopback = match parsed.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        None => false,
    };
    if !is_loopback {
        return Err(
            "HTTP_SINK listen host must be a loopback address ('127.0.0.1', '[::1]', or 'localhost')"
                .to_string(),
        );
    }
    Ok(parsed)
}

pub fn urls_share_host_port(a: &url::Url, b: &url::Url) -> bool {
    let (Some(pa), Some(pb)) = (a.port_or_known_default(), b.port_or_known_default()) else {
        return false;
    };
    if pa != pb {
        return false;
    }
    let ha = a.host_str().unwrap_or("").to_ascii_lowercase();
    let hb = b.host_str().unwrap_or("").to_ascii_lowercase();
    if ha == hb {
        return true;
    }
    let a_loop = matches!(ha.as_str(), "localhost" | "127.0.0.1" | "[::1]");
    let b_loop = matches!(hb.as_str(), "localhost" | "127.0.0.1" | "[::1]");
    a_loop && b_loop && (ha == "localhost" || hb == "localhost")
}

pub(crate) fn compile_retry_policy(
    retry_obj: &BTreeMap<String, SpecValue>,
) -> Result<RetryPolicy, String> {
    let max_attempts = retry_obj["maxAttempts"]
        .as_number()
        .and_then(SpecNumber::to_u64_exact)
        .and_then(|v| u8::try_from(v).ok())
        .expect("validated maxAttempts");

    let backoff = retry_obj
        .get("backoff")
        .and_then(SpecValue::as_number)
        .and_then(SpecNumber::to_u64_exact)
        .unwrap_or(100);

    let max_backoff = retry_obj
        .get("maxBackoff")
        .and_then(SpecValue::as_number)
        .and_then(SpecNumber::to_u64_exact)
        .unwrap_or_else(|| backoff.max(5_000));

    if max_backoff < backoff {
        return Err(format!(
            "retry.maxBackoff ({max_backoff}) must be greater than or equal to retry.backoff ({backoff})"
        ));
    }

    let retry_on_status = match retry_obj.get("retryOnStatus").and_then(SpecValue::as_array) {
        Some(arr) => arr
            .iter()
            .map(|v| {
                v.as_number()
                    .and_then(SpecNumber::to_u16_exact)
                    .expect("validated HTTP status")
            })
            .collect(),
        None => vec![429, 502, 503, 504],
    };

    let retry_on_transport_error = retry_obj
        .get("retryOnTransportError")
        .and_then(SpecValue::as_bool)
        .unwrap_or(true);

    Ok(RetryPolicy {
        max_attempts,
        backoff,
        max_backoff,
        retry_on_status,
        retry_on_transport_error,
    })
}

pub(crate) fn is_reserved_script_env_name(name: &str) -> bool {
    matches!(name, "SPECTL_OUTPUT" | "SPECTL_EFFECT_PARAMS")
}

pub(crate) fn is_forbidden_transport_header(lower_name: &str) -> bool {
    matches!(
        lower_name,
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "keep-alive"
            | "te"
            | "trailer"
            | "proxy-connection"
    )
}

pub(crate) fn is_json_content_type(val: &str) -> bool {
    let media = val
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

pub(crate) fn is_sensitive_env_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.contains("TOKEN")
        || upper.contains("SECRET")
        || upper.contains("PASSWORD")
        || upper.contains("API_KEY")
        || upper.contains("APIKEY")
        || upper.contains("CREDENTIAL")
        || upper.contains("AUTH")
        || upper.contains("PRIVATE_KEY")
}

/// Load and statically compile an entire project from a `spectl.config.yaml` path (no network, no env reads).
pub fn load_and_compile_project(config_path: &Path) -> Result<LoadedProject, Vec<Diagnostic>> {
    let config_display = config_path.to_string_lossy().to_string();
    let meta = fs::symlink_metadata(config_path).map_err(|e| {
        vec![
            Diagnostic::new(
                DiagnosticCode::ParseError,
                format!("cannot access config file '{config_display}': {e}"),
            )
            .with_file(&config_display),
        ]
    })?;
    if meta.file_type().is_symlink() {
        return Err(vec![
            Diagnostic::new(
                DiagnosticCode::ParseError,
                format!("symlink config file '{config_display}' is forbidden"),
            )
            .with_file(&config_display),
        ]);
    }
    let abs_config = fs::canonicalize(config_path).map_err(|e| {
        vec![
            Diagnostic::new(
                DiagnosticCode::ParseError,
                format!("cannot canonicalize config path '{config_display}': {e}"),
            )
            .with_file(&config_display),
        ]
    })?;
    let root_dir = abs_config
        .parent()
        .ok_or_else(|| {
            vec![Diagnostic::new(
                DiagnosticCode::ParseError,
                "config file has no parent directory",
            )]
        })?
        .to_path_buf();
    let config_rel = abs_config
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or(config_display);

    let config_val = load_document_file(&abs_config, &config_rel).map_err(|d| vec![d])?;
    let mut config = compile_project_config(&config_val, &config_rel)?;
    config.root_dir = Some(root_dir.clone());

    let spec_dir_path = resolve_contained_path(&root_dir, &config.spec_dir, "specDir")
        .map_err(|d| vec![d.with_file(&config_rel)])?;
    let spec_files = discover_spec_files(&root_dir, &spec_dir_path).map_err(|d| vec![d])?;

    let mut diags = Vec::new();
    let mut scenarios = Vec::with_capacity(spec_files.len());
    let mut seen_spec_ids: BTreeMap<String, String> = BTreeMap::new();

    for (file_path, rel_display) in spec_files {
        match load_document_file(&file_path, &rel_display) {
            Ok(doc_val) => match compile_scenario(&doc_val, &rel_display) {
                Ok(scen) => {
                    if let Some(prev_file) =
                        seen_spec_ids.insert(scen.metadata.id.clone(), rel_display.clone())
                    {
                        diags.push(
                            Diagnostic::new(
                                DiagnosticCode::DuplicateId,
                                format!(
                                    "duplicate scenario ID '{}' (already defined in '{prev_file}')",
                                    scen.metadata.id
                                ),
                            )
                            .with_file(&rel_display)
                            .with_spec(&scen.metadata.id),
                        );
                    } else {
                        scenarios.push(scen);
                    }
                }
                Err(mut errs) => diags.append(&mut errs),
            },
            Err(d) => diags.push(d),
        }
    }

    if !diags.is_empty() {
        return Err(diags);
    }

    scenarios.sort_by(|a, b| {
        a.metadata
            .complexity
            .cmp(&b.metadata.complexity)
            .then_with(|| a.metadata.id.cmp(&b.metadata.id))
    });

    let ledger = if let Some(ref ledger_rel) = config.known_failures_file {
        let ledger_path = resolve_contained_path(&root_dir, ledger_rel, "knownFailuresFile")
            .map_err(|d| vec![d.with_file(&config_rel)])?;
        if !ledger_path.exists() {
            return Err(vec![
                Diagnostic::new(
                    DiagnosticCode::InvalidLedger,
                    format!("configured knownFailuresFile '{ledger_rel}' does not exist"),
                )
                .with_file(&config_rel),
            ]);
        }
        let ledger_val = load_document_file(&ledger_path, ledger_rel).map_err(|d| vec![d])?;
        compile_known_failures(&ledger_val, ledger_rel, &config, &scenarios)?
    } else {
        KnownFailuresLedger::default()
    };

    Ok(LoadedProject {
        root_dir,
        config,
        scenarios,
        ledger,
    })
}
