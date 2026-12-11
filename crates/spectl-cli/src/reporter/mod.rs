pub mod console;
pub mod junit;
pub mod writer;

pub use writer::ProtectedProjectPaths;

use crate::cli::ReportFormat;
use console::render_console_report;
use junit::render_junit_report;
use spectl_core::error::{Diagnostic, ExitCode};
use spectl_core::evidence::{MAX_REPORT_BYTES, Report, mask_secrets_and_controls};
use std::io::Write as _;
use std::path::Path;
use writer::write_file_atomically;

/// Format and emit a `Report` to stdout or atomically to `output_path` (§11.1–§11.5).
pub fn emit_report(
    report: &Report,
    format: ReportFormat,
    output_path: Option<&Path>,
    protected: &ProtectedProjectPaths,
) -> i32 {
    if !report.diagnostics.is_empty() {
        print_diagnostics_stderr(&report.diagnostics);
    }

    if let Some(out) = output_path
        && let Err(msg) = protected.check_output_allowed(out)
    {
        eprintln!("[REPORT_ERROR] {msg}");
        return ExitCode::RuntimeError.as_i32();
    }

    let rendered = match format {
        ReportFormat::Json => match serde_json::to_string_pretty(report) {
            Ok(mut s) => {
                s.push('\n');
                s
            }
            Err(e) => {
                eprintln!("[REPORT_ERROR] failed to serialize JSON report: {e}");
                return ExitCode::RuntimeError.as_i32();
            }
        },
        ReportFormat::Console => render_console_report(report),
        ReportFormat::Junit => render_junit_report(report),
    };

    if rendered.len() > MAX_REPORT_BYTES {
        eprintln!(
            "[REPORT_ERROR] rendered report ({} bytes) exceeds maximum limit of {} bytes",
            rendered.len(),
            MAX_REPORT_BYTES
        );
        return ExitCode::RuntimeError.as_i32();
    }

    if let Some(out) = output_path {
        if let Err(msg) = write_file_atomically(out, rendered.as_bytes()) {
            eprintln!("[REPORT_ERROR] {msg}");
            return ExitCode::RuntimeError.as_i32();
        }
    } else {
        print!("{rendered}");
        if std::io::stdout().flush().is_err() {
            return ExitCode::RuntimeError.as_i32();
        }
    }

    report.exit_code
}

pub fn print_diagnostics_stderr(diags: &[Diagnostic]) {
    for d in diags {
        let safe_msg = mask_secrets_and_controls(&d.message, &[]);
        match (&d.file, d.line, d.column) {
            (Some(f), Some(l), Some(c)) => eprintln!("[{}] {f}:{l}:{c}: {safe_msg}", d.code),
            (Some(f), _, _) => eprintln!("[{}] {f}: {safe_msg}", d.code),
            _ => eprintln!("[{}] {safe_msg}", d.code),
        }
    }
}
