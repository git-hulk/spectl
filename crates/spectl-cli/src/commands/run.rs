use crate::cli::RunArgs;
use crate::commands::{build_protected_paths, filter_selected_scenarios, spawn_ctrlc_listener};
use crate::reporter::emit_report;
use spectl_core::compiler::load_and_compile_project;
use spectl_core::error::{Diagnostic, DiagnosticCode, ExitCode};
use spectl_core::profile::resolve_profile_for_scenarios;
use spectl_core::runner::{
    RunOptions, preflight_invalid_report, run_suite, validate_parallel_options,
};
use std::path::Path;

pub async fn execute_run(config_path: &Path, args: RunArgs) -> i32 {
    let initial_protected = build_protected_paths(config_path, None);
    if args.id.is_none() && args.tag.is_none() && !args.all {
        let diag = Diagnostic::new(
            DiagnosticCode::SchemaError,
            "one of --id, --tag, or --all is required",
        );
        return emit_report(
            &preflight_invalid_report(
                "run",
                Some(args.profile),
                None,
                None,
                args.require_all_pass,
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
                    "run",
                    Some(args.profile),
                    None,
                    None,
                    args.require_all_pass,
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
                "run",
                Some(args.profile),
                None,
                None,
                args.require_all_pass,
                vec![diag],
                ExitCode::NoMatch,
            ),
            args.format,
            args.output.as_deref(),
            &protected,
        );
    }

    let resolved_profile =
        match resolve_profile_for_scenarios(&proj.config, &args.profile, &selected, |var| {
            std::env::var(var).ok()
        }) {
            Ok(rp) => rp,
            Err(diags) => {
                return emit_report(
                    &preflight_invalid_report(
                        "run",
                        Some(args.profile),
                        None,
                        None,
                        args.require_all_pass,
                        diags,
                        ExitCode::Invalid,
                    ),
                    args.format,
                    args.output.as_deref(),
                    &protected,
                );
            }
        };

    if let Err(diags) = validate_parallel_options(&resolved_profile, args.jobs) {
        return emit_report(
            &preflight_invalid_report(
                "run",
                Some(args.profile),
                None,
                None,
                args.require_all_pass,
                diags,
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
        require_all_pass: args.require_all_pass,
        capture_projections: false,
        jobs: args.jobs,
        cancel_flag: spawn_ctrlc_listener(),
    };

    let report = run_suite(
        &selected,
        &resolved_profile,
        &proj.config.defaults,
        &proj.ledger,
        Some(proj.config.config_digest.clone()),
        &opts,
    )
    .await;

    emit_report(&report, args.format, args.output.as_deref(), &protected)
}
