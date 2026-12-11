use spectl_core::evidence::{
    GateScenarioStatus, Report, StepExecutionStatus, TypedValueEvidence, mask_secrets_and_controls,
};
use std::fmt::Write as _;

pub fn render_console_report(report: &Report) -> String {
    let mut out = String::new();
    for sc in &report.scenarios {
        let _ = writeln!(out, "{:<6} {}", sc.status.as_str(), sc.spec_id);
        if let Some(ref waiver) = sc.waiver
            && matches!(
                sc.status,
                GateScenarioStatus::Xfail | GateScenarioStatus::Xpass
            )
        {
            let _ = writeln!(out, "       waiver: {} ({})", waiver.issue, waiver.reason);
        }
        if let Some(ref steps) = sc.steps
            && matches!(
                sc.status,
                GateScenarioStatus::Fail | GateScenarioStatus::Error
            )
        {
            for st in steps {
                if matches!(
                    st.status,
                    StepExecutionStatus::Fail | StepExecutionStatus::Error
                ) {
                    let failed_assertions: Vec<_> = st
                        .assertions
                        .iter()
                        .filter(|a| a.status == "FAIL")
                        .collect();
                    if failed_assertions.is_empty() {
                        if let Some(code) = st.code {
                            let msg = st.message.as_deref().unwrap_or("");
                            let _ = writeln!(out, "       step: {} / {code}: {msg}", st.id);
                        }
                    } else {
                        for fa in failed_assertions {
                            let _ = writeln!(out, "       step: {} / assertion: {}", st.id, fa.id);
                            let region = fa.region.as_deref().unwrap_or("body");
                            let path = fa.path.as_deref().unwrap_or("");
                            let _ = writeln!(
                                out,
                                "       target: {}",
                                format_region_target(region, path)
                            );
                            if let Some(ref op) = fa.operator {
                                let _ = writeln!(out, "       op:     {op}");
                            }
                            if let Some(ref exp) = fa.expected {
                                let _ =
                                    writeln!(out, "       expected: {}", format_value_console(exp));
                            }
                            if let Some(ref act) = fa.actual {
                                let _ =
                                    writeln!(out, "       actual:   {}", format_value_console(act));
                            }
                        }
                    }
                }
            }
        }
        if let Some(ref diffs) = sc.differences {
            for diff in diffs {
                let _ = writeln!(
                    out,
                    "       step: {} / diff: {} ({})",
                    diff.step_id,
                    format_region_target(&diff.region, &diff.path),
                    diff.code
                );
                let _ = writeln!(
                    out,
                    "       reference: {}",
                    format_value_console(&diff.reference)
                );
                let _ = writeln!(
                    out,
                    "       candidate: {}",
                    format_value_console(&diff.candidate)
                );
            }
        }
    }

    if !out.is_empty() {
        out.push('\n');
    }
    let s = &report.summary;
    let _ = writeln!(
        out,
        "{} selected | {} PASS | {} FAIL | {} ERROR | {} XFAIL | {} XPASS",
        s.selected, s.pass, s.fail, s.error, s.xfail, s.xpass
    );
    let _ = writeln!(out, "exit: {}", report.exit_code);
    out
}

fn format_region_target(region: &str, path: &str) -> String {
    match region {
        "status" => "status".to_string(),
        "headers" => format!("headers.{path}"),
        "body" => format!("body {path}"),
        other => format!("{other} {path}"),
    }
}

fn format_value_console(ev: &TypedValueEvidence) -> String {
    match ev.value_type.as_str() {
        "missing" => "[missing]".to_string(),
        "null" => "null".to_string(),
        value_type => {
            if ev.redacted == Some(true) {
                format!("[redacted:{value_type}]")
            } else if let Some(ref val) = ev.value {
                let rendered =
                    serde_json::to_string(val).unwrap_or_else(|_| format!("[{value_type}]"));
                let safe = mask_secrets_and_controls(&rendered, &[]);
                if ev.truncated == Some(true) {
                    format!("{safe}...[truncated]")
                } else {
                    safe
                }
            } else {
                format!("[{value_type}]")
            }
        }
    }
}
