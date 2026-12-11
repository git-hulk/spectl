use crate::compiler::urls_share_host_port;
use crate::effect::{ActiveEffects, effect_projection_key, start_effect_sinks, stop_effect_sinks};
use crate::error::{Diagnostic, DiagnosticCode, ExitCode};
use crate::evidence::{
    DifferenceEvidence, GateScenarioStatus, RawScenarioStatus, Report, ScenarioReport, SideReport,
    TypedValueEvidence, mask_secrets_and_controls,
};
use crate::model::{CompiledScenario, ProjectDefaults};
use crate::profile::{ResolvedEffectObserver, ResolvedProfile};
use crate::runner::{
    RunOptions, compute_run_exit_code, compute_summary, effective_redact_actual,
    execute_scenario_with_effects, next_run_id, wait_for_cancel,
};
use crate::script::{
    run_profile_setup, run_profile_teardown, start_managed_services, stop_managed_services,
};
use chrono::Utc;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

/// Validate preflight invariants specific to `spectl diff` before any network call (§9.2, A36).
pub fn validate_diff_preflight(
    scenarios: &[&CompiledScenario],
    ref_profile: &ResolvedProfile,
    cand_profile: &ResolvedProfile,
) -> Result<(), Vec<Diagnostic>> {
    let mut diags = Vec::new();

    if ref_profile.name == cand_profile.name {
        diags.push(Diagnostic::new(
            DiagnosticCode::InvalidProfile,
            format!(
                "reference and candidate profiles must differ (both were '{}')",
                ref_profile.name
            ),
        ));
    }

    // Check resolved baseUrl host non-overlap across reference and candidate profiles (§9.2, A36)
    let ref_hosts: BTreeSet<(String, String, Option<u16>)> = ref_profile
        .services
        .values()
        .map(|s| {
            (
                s.base_url.scheme().to_ascii_lowercase(),
                s.base_url.host_str().unwrap_or("").to_ascii_lowercase(),
                s.base_url.port_or_known_default(),
            )
        })
        .collect();

    for (svc_name, csvc) in &cand_profile.services {
        let key = (
            csvc.base_url.scheme().to_ascii_lowercase(),
            csvc.base_url.host_str().unwrap_or("").to_ascii_lowercase(),
            csvc.base_url.port_or_known_default(),
        );
        if ref_hosts.contains(&key) {
            diags.push(Diagnostic::new(
                DiagnosticCode::InvalidProfile,
                format!(
                    "candidate service '{svc_name}' baseUrl '{}' overlaps with reference profile host (§9.2)",
                    csvc.base_url
                ),
            ));
        }
    }

    // Check HTTP_SINK listen non-overlap across reference and candidate profiles and services
    for (ref_eff, ref_obs) in &ref_profile.effects {
        let ResolvedEffectObserver::HttpSink {
            listen: ref_listen, ..
        } = ref_obs
        else {
            continue;
        };
        for (cand_svc, csvc) in &cand_profile.services {
            if urls_share_host_port(ref_listen, &csvc.base_url) {
                diags.push(Diagnostic::new(
                    DiagnosticCode::InvalidProfile,
                    format!(
                        "reference HTTP_SINK effect '{ref_eff}' listen URL '{}' collides with candidate service '{cand_svc}' baseUrl '{}'",
                        ref_listen, csvc.base_url
                    ),
                ));
            }
        }
        for (cand_eff, cand_obs) in &cand_profile.effects {
            if let ResolvedEffectObserver::HttpSink {
                listen: cand_listen,
                ..
            } = cand_obs
                && urls_share_host_port(ref_listen, cand_listen)
            {
                diags.push(Diagnostic::new(
                    DiagnosticCode::InvalidProfile,
                    format!(
                        "candidate HTTP_SINK effect '{cand_eff}' listen URL '{}' overlaps with reference HTTP_SINK effect '{ref_eff}'",
                        cand_listen
                    ),
                ));
            }
        }
    }
    for (cand_eff, cand_obs) in &cand_profile.effects {
        let ResolvedEffectObserver::HttpSink {
            listen: cand_listen,
            ..
        } = cand_obs
        else {
            continue;
        };
        for (ref_svc, rsvc) in &ref_profile.services {
            if urls_share_host_port(cand_listen, &rsvc.base_url) {
                diags.push(Diagnostic::new(
                    DiagnosticCode::InvalidProfile,
                    format!(
                        "candidate HTTP_SINK effect '{cand_eff}' listen URL '{}' collides with reference service '{ref_svc}' baseUrl '{}'",
                        cand_listen, rsvc.base_url
                    ),
                ));
            }
        }
    }

    // Every selected Scenario must declare at least one `diff` projection (§9.2, A36)
    for scen in scenarios {
        let has_projection = scen
            .steps
            .iter()
            .any(|st| !st.diff.is_empty() || st.effects.iter().any(|eff| !eff.diff.is_empty()));
        if !has_projection {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::SchemaError,
                    format!(
                        "selected scenario '{}' declares no 'diff' projections (§9.2)",
                        scen.metadata.id
                    ),
                )
                .with_file(&scen.file)
                .with_spec(&scen.metadata.id),
            );
        }
    }

    if diags.is_empty() { Ok(()) } else { Err(diags) }
}

/// Run explicit differential comparison between `ref_profile` and `cand_profile` (§9.2).
pub async fn diff_suite(
    scenarios: &[&CompiledScenario],
    ref_profile: &ResolvedProfile,
    cand_profile: &ResolvedProfile,
    defaults: &ProjectDefaults,
    config_digest: Option<String>,
    options: &RunOptions,
) -> Report {
    let run_id = next_run_id();
    let started_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let suite_start = Instant::now();

    let cmp_opts = RunOptions {
        require_all_pass: false,
        capture_projections: true,
        ..options.clone()
    };

    let redact_values = effective_redact_actual(ref_profile, &cmp_opts)
        || effective_redact_actual(cand_profile, &cmp_opts);

    let mut combined_secrets = ref_profile.secret_values.clone();
    for s in &cand_profile.secret_values {
        if !combined_secrets.contains(s) {
            combined_secrets.push(s.clone());
        }
    }

    let mut scenario_reports = Vec::with_capacity(scenarios.len());
    let mut diagnostics = Vec::new();
    let mut interrupted = false;

    let mut ref_setup_entered = false;
    let mut cand_setup_entered = false;
    let mut ref_effects = ActiveEffects::default();
    let mut cand_effects = ActiveEffects::default();
    let mut ref_sink_guard = None;
    let mut cand_sink_guard = None;
    let mut ref_guards = Vec::new();
    let mut cand_guards = Vec::new();
    let mut startup_failed = false;

    if !scenarios.is_empty() {
        if cmp_opts.cancel_flag.load(Ordering::SeqCst) {
            interrupted = true;
            startup_failed = true;
        } else {
            ref_setup_entered = !ref_profile.setup.is_empty() || !ref_profile.teardown.is_empty();
            if let Err(diag) = run_profile_setup(ref_profile, defaults, &cmp_opts.cancel_flag).await
            {
                interrupted = cmp_opts.cancel_flag.load(Ordering::SeqCst)
                    || diag.code == DiagnosticCode::Cancelled;
                diagnostics.push(diag);
                startup_failed = true;
            }
        }

        if !startup_failed {
            cand_setup_entered =
                !cand_profile.setup.is_empty() || !cand_profile.teardown.is_empty();
            if let Err(diag) =
                run_profile_setup(cand_profile, defaults, &cmp_opts.cancel_flag).await
            {
                interrupted = cmp_opts.cancel_flag.load(Ordering::SeqCst)
                    || diag.code == DiagnosticCode::Cancelled;
                diagnostics.push(diag);
                startup_failed = true;
            }
        }

        if !startup_failed {
            match start_effect_sinks(ref_profile, defaults).await {
                Ok((ae, sg)) => {
                    ref_effects = ae;
                    ref_sink_guard = Some(sg);
                }
                Err(diag) => {
                    diagnostics.push(diag);
                    startup_failed = true;
                }
            }
        }

        if !startup_failed {
            match start_effect_sinks(cand_profile, defaults).await {
                Ok((ae, sg)) => {
                    cand_effects = ae;
                    cand_sink_guard = Some(sg);
                }
                Err(diag) => {
                    diagnostics.push(diag);
                    startup_failed = true;
                }
            }
        }

        if !startup_failed {
            match start_managed_services(ref_profile, defaults, &cmp_opts.cancel_flag).await {
                Ok(guards) => ref_guards = guards,
                Err((partial, diag)) => {
                    ref_guards = partial;
                    interrupted = cmp_opts.cancel_flag.load(Ordering::SeqCst)
                        || diag.code == DiagnosticCode::Cancelled;
                    diagnostics.push(diag);
                    startup_failed = true;
                }
            }
        }

        if !startup_failed {
            match start_managed_services(cand_profile, defaults, &cmp_opts.cancel_flag).await {
                Ok(guards) => cand_guards = guards,
                Err((partial, diag)) => {
                    cand_guards = partial;
                    interrupted = cmp_opts.cancel_flag.load(Ordering::SeqCst)
                        || diag.code == DiagnosticCode::Cancelled;
                    diagnostics.push(diag);
                    startup_failed = true;
                }
            }
        }
    }

    if startup_failed {
        for scen in scenarios {
            scenario_reports.push(not_run_diff_scenario(scen));
        }
    } else if cmp_opts.jobs <= 1 || scenarios.len() <= 1 {
        let ctx = DiffExecContext {
            ref_profile,
            cand_profile,
            ref_effects: &ref_effects,
            cand_effects: &cand_effects,
            defaults,
            run_id: &run_id,
            opts: &cmp_opts,
            redact_values,
            combined_secrets: &combined_secrets,
        };
        for (idx, scen) in scenarios.iter().enumerate() {
            if cmp_opts.cancel_flag.load(Ordering::SeqCst) {
                interrupted = true;
                for rem in &scenarios[idx..] {
                    scenario_reports.push(not_run_diff_scenario(rem));
                }
                break;
            }

            let rep = execute_diff_scenario(scen, &ctx).await;
            if cmp_opts.cancel_flag.load(Ordering::SeqCst) {
                interrupted = true;
            }
            scenario_reports.push(rep);

            if interrupted {
                for rem in &scenarios[idx + 1..] {
                    scenario_reports.push(not_run_diff_scenario(rem));
                }
                break;
            }
        }
    } else {
        let effective_jobs = cmp_opts.jobs.min(scenarios.len());
        let sem = Arc::new(tokio::sync::Semaphore::new(effective_jobs));
        let ref_prof_arc = Arc::new(ref_profile.clone());
        let cand_prof_arc = Arc::new(cand_profile.clone());
        let defs_arc = Arc::new(defaults.clone());
        let run_id_arc = Arc::new(run_id.clone());
        let opts_arc = Arc::new(cmp_opts.clone());
        let secrets_arc = Arc::new(combined_secrets.clone());

        let mut join_set = tokio::task::JoinSet::new();
        let mut results: Vec<Option<ScenarioReport>> = vec![None; scenarios.len()];

        for (idx, scen) in scenarios.iter().enumerate() {
            if cmp_opts.cancel_flag.load(Ordering::SeqCst) {
                interrupted = true;
                break;
            }

            let permit = tokio::select! {
                p = Arc::clone(&sem).acquire_owned() => match p {
                    Ok(p) => p,
                    Err(_) => break,
                },
                _ = wait_for_cancel(&cmp_opts.cancel_flag) => {
                    interrupted = true;
                    break;
                }
            };

            if cmp_opts.cancel_flag.load(Ordering::SeqCst) {
                drop(permit);
                interrupted = true;
                break;
            }

            let scen_owned = (*scen).clone();
            let ref_prof_task = Arc::clone(&ref_prof_arc);
            let cand_prof_task = Arc::clone(&cand_prof_arc);
            let ref_eff_task = ref_effects.clone();
            let cand_eff_task = cand_effects.clone();
            let defs_task = Arc::clone(&defs_arc);
            let run_id_task = Arc::clone(&run_id_arc);
            let opts_task = Arc::clone(&opts_arc);
            let secrets_task = Arc::clone(&secrets_arc);

            join_set.spawn(async move {
                let _permit = permit;
                let ctx = DiffExecContext {
                    ref_profile: &ref_prof_task,
                    cand_profile: &cand_prof_task,
                    ref_effects: &ref_eff_task,
                    cand_effects: &cand_eff_task,
                    defaults: &defs_task,
                    run_id: &run_id_task,
                    opts: &opts_task,
                    redact_values,
                    combined_secrets: &secrets_task,
                };
                let rep = execute_diff_scenario(&scen_owned, &ctx).await;
                (idx, rep)
            });
        }

        while let Some(joined) = join_set.join_next().await {
            if let Ok((idx, rep)) = joined {
                results[idx] = Some(rep);
            }
        }

        if cmp_opts.cancel_flag.load(Ordering::SeqCst) {
            interrupted = true;
        }

        for (idx, scen) in scenarios.iter().enumerate() {
            scenario_reports.push(
                results[idx]
                    .take()
                    .unwrap_or_else(|| not_run_diff_scenario(scen)),
            );
        }
    }

    stop_managed_services(cand_guards).await;
    stop_managed_services(ref_guards).await;
    if let Some(sg) = cand_sink_guard {
        stop_effect_sinks(sg).await;
    }
    if let Some(sg) = ref_sink_guard {
        stop_effect_sinks(sg).await;
    }
    if cand_setup_entered {
        diagnostics.extend(run_profile_teardown(cand_profile, defaults).await);
    }
    if ref_setup_entered {
        diagnostics.extend(run_profile_teardown(ref_profile, defaults).await);
    }
    for diag in &mut diagnostics {
        diag.message = mask_secrets_and_controls(&diag.message, &combined_secrets);
    }

    let summary = compute_summary(scenarios.len(), &scenario_reports);
    let mut exit_code = compute_run_exit_code(&summary, interrupted, false);
    if !interrupted
        && !diagnostics.is_empty()
        && matches!(exit_code, ExitCode::Success | ExitCode::FailureGate)
    {
        exit_code = ExitCode::RuntimeError;
    }

    Report {
        api_version: "spectl/v1alpha1".to_string(),
        kind: "Report".to_string(),
        mode: "diff".to_string(),
        run_id,
        engine_version: env!("CARGO_PKG_VERSION").to_string(),
        profile: None,
        reference_profile: Some(ref_profile.name.clone()),
        candidate_profile: Some(cand_profile.name.clone()),
        config_digest,
        known_failures_digest: None,
        started_at,
        duration: suite_start.elapsed().as_millis() as u64,
        interrupted,
        require_all_pass: false,
        summary,
        scenarios: scenario_reports,
        diagnostics,
        exit_code: exit_code.as_i32(),
    }
}

struct DiffExecContext<'a> {
    ref_profile: &'a ResolvedProfile,
    cand_profile: &'a ResolvedProfile,
    ref_effects: &'a ActiveEffects,
    cand_effects: &'a ActiveEffects,
    defaults: &'a ProjectDefaults,
    run_id: &'a str,
    opts: &'a RunOptions,
    redact_values: bool,
    combined_secrets: &'a [String],
}

async fn execute_diff_scenario(
    scen: &CompiledScenario,
    ctx: &DiffExecContext<'_>,
) -> ScenarioReport {
    let scen_start = Instant::now();
    let ref_exec = execute_scenario_with_effects(
        scen,
        (ctx.ref_profile, ctx.defaults, ctx.ref_effects),
        ctx.run_id,
        ctx.opts,
    )
    .await;

    let ref_side = SideReport {
        status: ref_exec.raw_status,
        primary_status: Some(ref_exec.primary_status),
        teardown_status: Some(ref_exec.teardown_status),
        duration: Some(ref_exec.duration),
        steps: Some(ref_exec.steps),
    };

    // Reference must complete with raw PASS before candidate runs (§9.2, A35)
    if ref_exec.raw_status != RawScenarioStatus::Pass || ctx.opts.cancel_flag.load(Ordering::SeqCst)
    {
        let code = match ref_exec.raw_status {
            RawScenarioStatus::Fail => DiagnosticCode::ReferenceContractFailed,
            _ => DiagnosticCode::ReferenceExecutionError,
        };
        return ScenarioReport {
            spec_id: scen.metadata.id.clone(),
            spec_digest: scen.digest.clone(),
            complexity: scen.metadata.complexity,
            raw_status: None,
            status: GateScenarioStatus::Error,
            primary_status: None,
            teardown_status: None,
            code: Some(code),
            duration: scen_start.elapsed().as_millis() as u64,
            waiver: None,
            steps: None,
            reference: Some(ref_side),
            candidate: Some(SideReport {
                status: RawScenarioStatus::NotRun,
                primary_status: None,
                teardown_status: None,
                duration: None,
                steps: None,
            }),
            differences: None,
        };
    }

    // Run candidate independently
    let cand_exec = execute_scenario_with_effects(
        scen,
        (ctx.cand_profile, ctx.defaults, ctx.cand_effects),
        ctx.run_id,
        ctx.opts,
    )
    .await;

    let cand_side = SideReport {
        status: cand_exec.raw_status,
        primary_status: Some(cand_exec.primary_status),
        teardown_status: Some(cand_exec.teardown_status),
        duration: Some(cand_exec.duration),
        steps: Some(cand_exec.steps),
    };

    let (top_status, top_code, diffs_opt) = match cand_exec.raw_status {
        RawScenarioStatus::Fail => (
            GateScenarioStatus::Fail,
            Some(DiagnosticCode::CandidateContractFailed),
            None,
        ),
        RawScenarioStatus::Error | RawScenarioStatus::NotRun => (
            GateScenarioStatus::Error,
            Some(DiagnosticCode::CandidateExecutionError),
            None,
        ),
        RawScenarioStatus::Pass => {
            let mut diffs = Vec::new();
            for step in &scen.steps {
                for sel in &step.diff {
                    let key = (step.id.clone(), sel.projection_key());
                    let ref_val = ref_exec.projections.get(&key).and_then(Option::as_ref);
                    let cand_val = cand_exec.projections.get(&key).and_then(Option::as_ref);

                    let diff_code = match (ref_val, cand_val) {
                        (None, None) => Some(DiagnosticCode::ProjectionMissingBoth),
                        (Some(rv), Some(cv)) if rv == cv => None,
                        _ => Some(DiagnosticCode::BehaviorDifference),
                    };

                    if let Some(code) = diff_code {
                        let safe_unredacted = sel.is_status();
                        let redact = ctx.redact_values && !safe_unredacted;
                        diffs.push(DifferenceEvidence {
                            step_id: step.id.clone(),
                            region: sel.region_name().to_string(),
                            path: sel.display_path(),
                            code,
                            reference: TypedValueEvidence::from_optional_value(
                                ref_val,
                                redact,
                                ctx.combined_secrets,
                            ),
                            candidate: TypedValueEvidence::from_optional_value(
                                cand_val,
                                redact,
                                ctx.combined_secrets,
                            ),
                        });
                    }
                }

                for (e_idx, eff_chk) in step.effects.iter().enumerate() {
                    for jp in &eff_chk.diff {
                        let key = (
                            step.id.clone(),
                            effect_projection_key(e_idx, &eff_chk.effect, jp),
                        );
                        let ref_val = ref_exec.projections.get(&key).and_then(Option::as_ref);
                        let cand_val = cand_exec.projections.get(&key).and_then(Option::as_ref);

                        let diff_code = match (ref_val, cand_val) {
                            (None, None) => Some(DiagnosticCode::ProjectionMissingBoth),
                            (Some(rv), Some(cv)) if rv == cv => None,
                            _ => Some(DiagnosticCode::BehaviorDifference),
                        };

                        if let Some(code) = diff_code {
                            diffs.push(DifferenceEvidence {
                                step_id: step.id.clone(),
                                region: "effects".to_string(),
                                path: format!("{}:{}", eff_chk.effect, jp.as_str()),
                                code,
                                reference: TypedValueEvidence::from_optional_value(
                                    ref_val,
                                    ctx.redact_values,
                                    ctx.combined_secrets,
                                ),
                                candidate: TypedValueEvidence::from_optional_value(
                                    cand_val,
                                    ctx.redact_values,
                                    ctx.combined_secrets,
                                ),
                            });
                        }
                    }
                }
            }

            if diffs.is_empty() {
                (GateScenarioStatus::Pass, None, None)
            } else {
                let first_code = diffs[0].code;
                (GateScenarioStatus::Fail, Some(first_code), Some(diffs))
            }
        }
    };

    ScenarioReport {
        spec_id: scen.metadata.id.clone(),
        spec_digest: scen.digest.clone(),
        complexity: scen.metadata.complexity,
        raw_status: None,
        status: top_status,
        primary_status: None,
        teardown_status: None,
        code: top_code,
        duration: scen_start.elapsed().as_millis() as u64,
        waiver: None,
        steps: None,
        reference: Some(ref_side),
        candidate: Some(cand_side),
        differences: diffs_opt,
    }
}

fn not_run_diff_scenario(scen: &CompiledScenario) -> ScenarioReport {
    ScenarioReport {
        spec_id: scen.metadata.id.clone(),
        spec_digest: scen.digest.clone(),
        complexity: scen.metadata.complexity,
        raw_status: None,
        status: GateScenarioStatus::NotRun,
        primary_status: None,
        teardown_status: None,
        code: None,
        duration: 0,
        waiver: None,
        steps: None,
        reference: Some(SideReport {
            status: RawScenarioStatus::NotRun,
            primary_status: None,
            teardown_status: None,
            duration: None,
            steps: None,
        }),
        candidate: Some(SideReport {
            status: RawScenarioStatus::NotRun,
            primary_status: None,
            teardown_status: None,
            duration: None,
            steps: None,
        }),
        differences: None,
    }
}
