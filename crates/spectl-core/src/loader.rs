//! Contained filesystem discovery and bounded file reading (no network side effects).

use crate::error::{Diagnostic, DiagnosticCode};
use crate::parser::{MAX_NESTING_DEPTH, parse_json_strict, parse_yaml_strict};
use crate::value::SpecValue;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Maximum byte size for a single Spec, Project config, or KnownFailures file (§5.3).
pub const MAX_DOCUMENT_BYTES: usize = 1_048_576; // 1 MiB
/// Maximum number of Spec files in a project (§5.3).
pub const MAX_PROJECT_SPECS: usize = 10_000;

/// Safely resolve a relative path inside `canonical_root`, rejecting absolute paths,
/// `..` segments, and symlinks at every path component (§4.2, §12.1, A40).
pub fn resolve_contained_path(
    canonical_root: &Path,
    rel_path: &str,
    display_context: &str,
) -> Result<PathBuf, Diagnostic> {
    if rel_path.is_empty() {
        return Err(Diagnostic::new(
            DiagnosticCode::ParseError,
            format!("{display_context}: path must not be empty"),
        ));
    }
    let p = Path::new(rel_path);
    if p.is_absolute() {
        return Err(Diagnostic::new(
            DiagnosticCode::ParseError,
            format!("{display_context}: absolute path '{rel_path}' is forbidden"),
        ));
    }
    let mut current = canonical_root.to_path_buf();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                current.push(seg);
                if let Ok(meta) = fs::symlink_metadata(&current)
                    && meta.file_type().is_symlink()
                {
                    return Err(Diagnostic::new(
                        DiagnosticCode::ParseError,
                        format!(
                            "{display_context}: symlink traversal at '{rel_path}' is forbidden"
                        ),
                    ));
                }
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(Diagnostic::new(
                    DiagnosticCode::ParseError,
                    format!("{display_context}: path traversal '{rel_path}' is forbidden"),
                ));
            }
        }
    }
    if current.exists() {
        let canon = fs::canonicalize(&current).map_err(|e| {
            Diagnostic::new(
                DiagnosticCode::ParseError,
                format!("{display_context}: failed to canonicalize '{rel_path}': {e}"),
            )
        })?;
        if !canon.starts_with(canonical_root) {
            return Err(Diagnostic::new(
                DiagnosticCode::ParseError,
                format!("{display_context}: path '{rel_path}' escapes project root"),
            ));
        }
        Ok(canon)
    } else {
        Ok(current)
    }
}

/// Bounded file reader that never allocates beyond `max_bytes + 1` even on huge files.
pub fn read_bounded_file(
    path: &Path,
    display_file: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, Diagnostic> {
    let meta = fs::symlink_metadata(path).map_err(|e| {
        Diagnostic::new(
            DiagnosticCode::ParseError,
            format!("cannot read '{display_file}': {e}"),
        )
        .with_file(display_file)
    })?;
    if meta.file_type().is_symlink() {
        return Err(Diagnostic::new(
            DiagnosticCode::ParseError,
            format!("symlink file '{display_file}' is forbidden"),
        )
        .with_file(display_file));
    }
    if !meta.file_type().is_file() {
        return Err(Diagnostic::new(
            DiagnosticCode::ParseError,
            format!("'{display_file}' is not a regular file"),
        )
        .with_file(display_file));
    }
    let file = File::open(path).map_err(|e| {
        Diagnostic::new(
            DiagnosticCode::ParseError,
            format!("cannot open '{display_file}': {e}"),
        )
        .with_file(display_file)
    })?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes + 1));
    file.take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| {
            Diagnostic::new(
                DiagnosticCode::ParseError,
                format!("error reading '{display_file}': {e}"),
            )
            .with_file(display_file)
        })?;
    if buf.len() > max_bytes {
        return Err(Diagnostic::new(
            DiagnosticCode::ParseError,
            format!("file '{display_file}' exceeds maximum size of {max_bytes} bytes"),
        )
        .with_file(display_file));
    }
    Ok(buf)
}

/// Discover all `.yaml`, `.yml`, `.json` files recursively under `spec_dir` in sorted order,
/// rejecting symlinks and enforcing `MAX_PROJECT_SPECS`.
pub fn discover_spec_files(
    canonical_root: &Path,
    spec_dir: &Path,
) -> Result<Vec<(PathBuf, String)>, Diagnostic> {
    if !spec_dir.exists() {
        return Err(Diagnostic::new(
            DiagnosticCode::ParseError,
            format!("specDir '{}' does not exist", spec_dir.display()),
        ));
    }
    let meta = fs::symlink_metadata(spec_dir).map_err(|e| {
        Diagnostic::new(
            DiagnosticCode::ParseError,
            format!("cannot inspect specDir: {e}"),
        )
    })?;
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return Err(Diagnostic::new(
            DiagnosticCode::ParseError,
            "specDir must be a non-symlink directory",
        ));
    }

    let mut results = Vec::new();
    let mut dirs_to_visit = vec![spec_dir.to_path_buf()];
    while let Some(dir) = dirs_to_visit.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| {
            Diagnostic::new(
                DiagnosticCode::ParseError,
                format!("failed to list directory '{}': {e}", dir.display()),
            )
        })?;
        let mut sorted_entries = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| {
                Diagnostic::new(
                    DiagnosticCode::ParseError,
                    format!("directory entry error: {e}"),
                )
            })?;
            sorted_entries.push(entry.path());
        }
        sorted_entries.sort();
        for entry_path in sorted_entries {
            let rel_display = entry_path
                .strip_prefix(canonical_root)
                .unwrap_or(&entry_path)
                .to_string_lossy()
                .replace('\\', "/");
            let emeta = fs::symlink_metadata(&entry_path).map_err(|e| {
                Diagnostic::new(
                    DiagnosticCode::ParseError,
                    format!("failed to stat '{rel_display}': {e}"),
                )
                .with_file(&rel_display)
            })?;
            if emeta.file_type().is_symlink() {
                return Err(Diagnostic::new(
                    DiagnosticCode::ParseError,
                    format!("symlink '{rel_display}' inside specDir is forbidden"),
                )
                .with_file(rel_display));
            }
            if emeta.file_type().is_dir() {
                dirs_to_visit.push(entry_path);
            } else if emeta.file_type().is_file()
                && let Some(ext) = entry_path.extension().and_then(|e| e.to_str())
                && matches!(ext, "yaml" | "yml" | "json")
            {
                results.push((entry_path, rel_display));
                if results.len() > MAX_PROJECT_SPECS {
                    return Err(Diagnostic::new(
                        DiagnosticCode::ParseError,
                        format!("project exceeds maximum of {MAX_PROJECT_SPECS} spec files"),
                    ));
                }
            }
        }
    }
    results.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(results)
}

/// Load and strictly parse a `.json`, `.yaml`, or `.yml` file into `SpecValue`.
pub fn load_document_file(path: &Path, display_file: &str) -> Result<SpecValue, Diagnostic> {
    let bytes = read_bounded_file(path, display_file, MAX_DOCUMENT_BYTES)?;
    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext == "json");
    let res = if is_json {
        parse_json_strict(&bytes, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH)
    } else {
        parse_yaml_strict(&bytes, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH)
    };
    res.map_err(|pe| {
        Diagnostic::new(DiagnosticCode::ParseError, pe.message)
            .with_file(display_file)
            .with_location(pe.line, pe.column)
    })
}
