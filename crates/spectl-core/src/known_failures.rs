//! Known-failure ledger compilation and strict XFAIL / XPASS regression ratchet (§9.1).

use crate::compiler::sha256_prefixed;
use crate::error::{Diagnostic, DiagnosticCode};
use crate::evidence::{
    GateScenarioStatus, RawScenarioStatus, StepExecutionStatus, WaiverEvidence,
    mask_secrets_and_controls,
};
use crate::model::{CompiledScenario, KnownFailureEntry, KnownFailuresLedger, ProjectConfig};
use crate::runner::RawScenarioExecution;
use crate::schema::{SchemaKind, validate_against_schema};
use crate::value::SpecValue;
use std::collections::{BTreeMap, BTreeSet};

/// Compile and strictly cross-check `known-failures.yaml` against the project's profiles & scenarios (§9.1, A32).
pub fn compile_known_failures(
    val: &SpecValue,
    display_file: &str,
    config: &ProjectConfig,
    scenarios: &[CompiledScenario],
) -> Result<KnownFailuresLedger, Vec<Diagnostic>> {
    if let Err(schema_diags) =
        validate_against_schema(SchemaKind::Baseline, val, Some(display_file))
    {
        let remapped = schema_diags
            .into_iter()
            .map(|mut d| {
                d.code = DiagnosticCode::InvalidLedger;
                d
            })
            .collect();
        return Err(remapped);
    }

    let obj = val.as_object().expect("validated ledger");
    let entries_arr = obj["entries"].as_array().expect("validated entries");

    let scenario_map: BTreeMap<&str, &CompiledScenario> = scenarios
        .iter()
        .map(|s| (s.metadata.id.as_str(), s))
        .collect();

    let mut diags = Vec::new();
    let mut seen_pairs = BTreeSet::new();
    let mut entries = Vec::with_capacity(entries_arr.len());

    for (idx, e_val) in entries_arr.iter().enumerate() {
        let e_obj = e_val.as_object().expect("validated entry");
        let spec_id = e_obj["specId"].as_str().expect("validated").to_string();
        let profile = e_obj["profile"].as_str().expect("validated").to_string();
        let spec_digest = e_obj["specDigest"].as_str().expect("validated").to_string();
        let reason = e_obj["reason"].as_str().expect("validated").to_string();
        let issue = e_obj["issue"].as_str().expect("validated").to_string();

        if !seen_pairs.insert((spec_id.clone(), profile.clone())) {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::InvalidLedger,
                    format!(
                        "duplicate known-failure entry for specId '{spec_id}' and profile '{profile}'"
                    ),
                )
                .with_file(display_file)
                .with_spec(&spec_id)
                .with_path(format!("/entries/{idx}")),
            );
            continue;
        }

        if !config.profiles.contains_key(&profile) {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::InvalidLedger,
                    format!("known-failure entry references unknown profile '{profile}'"),
                )
                .with_file(display_file)
                .with_spec(&spec_id)
                .with_path(format!("/entries/{idx}/profile")),
            );
            continue;
        }

        let Some(&scen) = scenario_map.get(spec_id.as_str()) else {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::InvalidLedger,
                    format!("known-failure entry references unknown specId '{spec_id}'"),
                )
                .with_file(display_file)
                .with_spec(&spec_id)
                .with_path(format!("/entries/{idx}/specId")),
            );
            continue;
        };

        if scen.digest != spec_digest {
            diags.push(
                Diagnostic::new(
                    DiagnosticCode::StaleLedger,
                    format!(
                        "stale specDigest for '{spec_id}': ledger has '{spec_digest}', compiled spec has '{}'",
                        scen.digest
                    ),
                )
                .with_file(display_file)
                .with_spec(&spec_id)
                .with_path(format!("/entries/{idx}/specDigest")),
            );
            continue;
        }

        let fails_arr = e_obj["failures"].as_array().expect("validated failures");
        let mut target_step_id: Option<String> = None;
        let mut assertion_ids = Vec::new();
        let mut seen_aids = BTreeSet::new();
        let mut entry_valid = true;

        for f_val in fails_arr {
            let f_obj = f_val.as_object().expect("validated failure item");
            let st_id = f_obj["stepId"].as_str().expect("validated").to_string();
            let as_id = f_obj["assertionId"]
                .as_str()
                .expect("validated")
                .to_string();

            if let Some(ref prev_st) = target_step_id {
                if prev_st != &st_id {
                    diags.push(
                        Diagnostic::new(
                            DiagnosticCode::InvalidLedger,
                            format!(
                                "known-failure entry for '{spec_id}' spans multiple business steps ('{prev_st}' and '{st_id}'), which is impossible under fail-fast runner (§9.1)"
                            ),
                        )
                        .with_file(display_file)
                        .with_spec(&spec_id),
                    );
                    entry_valid = false;
                    break;
                }
            } else {
                target_step_id = Some(st_id.clone());
            }

            if !seen_aids.insert(as_id.clone()) {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::InvalidLedger,
                        format!(
                            "duplicate assertionId '{as_id}' in known-failure entry for '{spec_id}'"
                        ),
                    )
                    .with_file(display_file)
                    .with_spec(&spec_id),
                );
                entry_valid = false;
                break;
            }

            let Some(bstep) = scen.steps.iter().find(|s| s.id == st_id) else {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::InvalidLedger,
                        format!(
                            "known-failure entry for '{spec_id}' references unknown or non-business step '{st_id}'"
                        ),
                    )
                    .with_file(display_file)
                    .with_spec(&spec_id)
                    .with_step(&st_id),
                );
                entry_valid = false;
                break;
            };
            if !bstep.expect.iter().any(|a| a.id == as_id) {
                diags.push(
                    Diagnostic::new(
                        DiagnosticCode::InvalidLedger,
                        format!(
                            "known-failure entry for '{spec_id}' references unknown assertion '{as_id}' in step '{st_id}'"
                        ),
                    )
                    .with_file(display_file)
                    .with_spec(&spec_id)
                    .with_step(&st_id),
                );
                entry_valid = false;
                break;
            }
            assertion_ids.push(as_id);
        }

        if entry_valid && let Some(step_id) = target_step_id {
            entries.push(KnownFailureEntry {
                spec_id,
                profile,
                spec_digest,
                step_id,
                assertion_ids,
                reason,
                issue,
            });
        }
    }

    if !diags.is_empty() {
        return Err(diags);
    }

    let digest = Some(sha256_prefixed(val.to_canonical_json().as_bytes()));
    Ok(KnownFailuresLedger { entries, digest })
}

/// Evaluate the strict Known Failure regression ratchet on a raw scenario outcome (§9.1).
pub fn apply_known_failure_gate(
    scen: &CompiledScenario,
    profile_name: &str,
    raw_exec: &RawScenarioExecution,
    ledger: &KnownFailuresLedger,
) -> (GateScenarioStatus, Option<WaiverEvidence>) {
    let spec_id = scen.metadata.id.as_str();
    let spec_digest = scen.digest.as_str();
    let matching_entry = ledger.entries.iter().find(|e| {
        e.spec_id == spec_id && e.profile == profile_name && e.spec_digest == spec_digest
    });

    match (raw_exec.raw_status, matching_entry) {
        (RawScenarioStatus::NotRun, _) => (GateScenarioStatus::NotRun, None),
        (RawScenarioStatus::Error, _) => (GateScenarioStatus::Error, None),
        (RawScenarioStatus::Pass, None) => (GateScenarioStatus::Pass, None),
        (RawScenarioStatus::Pass, Some(entry)) => {
            (GateScenarioStatus::Xpass, Some(to_waiver_evidence(entry)))
        }
        (RawScenarioStatus::Fail, None) => (GateScenarioStatus::Fail, None),
        (RawScenarioStatus::Fail, Some(entry)) => {
            if raw_exec.primary_status != RawScenarioStatus::Fail
                || raw_exec.teardown_status != RawScenarioStatus::Pass
            {
                return (GateScenarioStatus::Fail, None);
            }

            let mut failed_pairs = BTreeSet::new();
            for st in &raw_exec.steps {
                if st.phase == "setup" && st.status != StepExecutionStatus::Pass {
                    return (GateScenarioStatus::Fail, None);
                }
                if st.phase == "steps" && st.status != StepExecutionStatus::Pass {
                    if st.status == StepExecutionStatus::NotRun {
                        continue;
                    }
                    if st
                        .code
                        .is_some_and(|c| c != DiagnosticCode::AssertionMismatch)
                    {
                        return (GateScenarioStatus::Fail, None);
                    }
                    for a in &st.assertions {
                        if a.status == "FAIL" {
                            if a.code != Some(DiagnosticCode::AssertionMismatch) {
                                return (GateScenarioStatus::Fail, None);
                            }
                            failed_pairs.insert((st.id.as_str(), a.id.as_str()));
                        }
                    }
                }
            }

            let approved_pairs: BTreeSet<(&str, &str)> = entry
                .assertion_ids
                .iter()
                .map(|aid| (entry.step_id.as_str(), aid.as_str()))
                .collect();

            if !failed_pairs.is_empty() && failed_pairs == approved_pairs {
                (GateScenarioStatus::Xfail, Some(to_waiver_evidence(entry)))
            } else {
                (GateScenarioStatus::Fail, None)
            }
        }
    }
}

fn to_waiver_evidence(entry: &KnownFailureEntry) -> WaiverEvidence {
    WaiverEvidence {
        profile: entry.profile.clone(),
        issue: mask_secrets_and_controls(&entry.issue, &[]),
        reason: mask_secrets_and_controls(&entry.reason, &[]),
    }
}
