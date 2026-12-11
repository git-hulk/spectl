use crate::cli::DiffArgs;
use crate::commands::{build_protected_paths, filter_selected_scenarios, spawn_ctrlc_listener};
use crate::reporter::emit_report;
use spectl_core::compiler::load_and_compile_project;
use spectl_core::diff::{diff_suite, validate_diff_preflight};
use spectl_core::error::{Diagnostic, DiagnosticCode, ExitCode};
use spectl_core::profile::resolve_profile_for_scenarios;
use spectl_core::runner::{RunOptions, preflight_invalid_report, validate_parallel_options};
use std::path::Path;

pub async fn execute_diff(config_path: &Path, args: DiffArgs) -> i32 {
    let initial_protected = build_protected_paths(config_path, None);
    if args.id.is_none() && args.tag.is_none() && !args.all {
        let diag = Diagnostic::new(
            DiagnosticCode::SchemaError,
            "one of --id, --tag, or --all is required",
        );
        return emit_report(
            &preflight_invalid_report(
                "diff",
                None,
                Some(args.reference),
                Some(args.candidate),
                false,
                vec![diag],
                ExitCode::Invalid,
            ),
            args.format,
            args.output.as_deref(),
            &initial_protected,
        );
    }

    let proj = match load_and_compile_project(config_path) {
        Ok(p) => p,
        Err(diags) => {
            return emit_report(
                &preflight_invalid_report(
                    "diff",
                    None,
                    Some(args.reference),
                    Some(args.candidate),
                    false,
                    diags,
                    ExitCode::Invalid,
                ),
                args.format,
                args.output.as_deref(),
                &initial_protected,
            );
        }
    };

    let protected = build_protected_paths(config_path, Some(&proj));
    if let Some(ref out_path) = args.output
        && let Err(msg) = protected.check_output_allowed(out_path)
    {
        eprintln!("[REPORT_ERROR] {msg}");
        return ExitCode::RuntimeError.as_i32();
    }

    let selected = filter_selected_scenarios(
        &proj.scenarios,
        args.id.as_deref(),
        args.tag.as_deref(),
        args.all,
    );

    if selected.is_empty() {
        let diag = Diagnostic::new(
            DiagnosticCode::NoMatch,
            "selection did not match any Scenario",
        );
        return emit_report(
            &preflight_invalid_report(
                "diff",
                None,
                Some(args.reference),
                Some(args.candidate),
                false,
                vec![diag],
                ExitCode::NoMatch,
            ),
            args.format,
            args.output.as_deref(),
            &protected,
        );
    }

    let ref_resolved =
        match resolve_profile_for_scenarios(&proj.config, &args.reference, &selected, |var| {
            std::env::var(var).ok()
        }) {
            Ok(rp) => rp,
            Err(diags) => {
                return emit_report(
                    &preflight_invalid_report(
                        "diff",
                        None,
                        Some(args.reference),
                        Some(args.candidate),
                        false,
                        diags,
                        ExitCode::Invalid,
                    ),
                    args.format,
                    args.output.as_deref(),
                    &protected,
                );
            }
        };

    let cand_resolved =
        match resolve_profile_for_scenarios(&proj.config, &args.candidate, &selected, |var| {
            std::env::var(var).ok()
        }) {
            Ok(cp) => cp,
            Err(diags) => {
                return emit_report(
                    &preflight_invalid_report(
                        "diff",
                        None,
                        Some(args.reference),
                        Some(args.candidate),
                        false,
                        diags,
                        ExitCode::Invalid,
                    ),
                    args.format,
                    args.output.as_deref(),
                    &protected,
                );
            }
        };

    if let Err(diags) = validate_diff_preflight(&selected, &ref_resolved, &cand_resolved) {
        return emit_report(
            &preflight_invalid_report(
                "diff",
                None,
                Some(args.reference),
                Some(args.candidate),
                false,
                diags,
                ExitCode::Invalid,
            ),
            args.format,
            args.output.as_deref(),
            &protected,
        );
    }

    let mut parallel_diags = Vec::new();
    if let Err(mut d) = validate_parallel_options(&ref_resolved, args.jobs) {
        parallel_diags.append(&mut d);
    }
    if args.jobs > 0
        && let Err(mut d) = validate_parallel_options(&cand_resolved, args.jobs)
    {
        parallel_diags.append(&mut d);
    }
    if !parallel_diags.is_empty() {
        return emit_report(
            &preflight_invalid_report(
                "diff",
                None,
                Some(args.reference),
                Some(args.candidate),
                false,
                parallel_diags,
                ExitCode::Invalid,
            ),
            args.format,
            args.output.as_deref(),
            &protected,
        );
    }

    let opts = RunOptions {
        show_values: args.show_values,
        force_redact_values: args.redact_values,
        require_all_pass: false,
        capture_projections: true,
        jobs: args.jobs,
        cancel_flag: spawn_ctrlc_listener(),
    };

    let report = diff_suite(
        &selected,
        &ref_resolved,
        &cand_resolved,
        &proj.config.defaults,
        Some(proj.config.config_digest.clone()),
        &opts,
    )
    .await;

    emit_report(&report, args.format, args.output.as_deref(), &protected)
}
