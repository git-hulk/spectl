use spectl_core::evidence::{GateScenarioStatus, Report, ScenarioReport, StepExecutionStatus};
use std::fmt::Write as _;

/// Render JUnit XML conforming to §11.5.
pub fn render_junit_report(report: &Report) -> String {
    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");

    let suite_name = match report.mode.as_str() {
        "diff" => format!(
            "spectl.diff.{}..{}",
            report.reference_profile.as_deref().unwrap_or("ref"),
            report.candidate_profile.as_deref().unwrap_or("cand")
        ),
        _ => format!(
            "spectl.run.{}",
            report.profile.as_deref().unwrap_or("unknown")
        ),
    };

    if report.scenarios.is_empty() && !report.diagnostics.is_empty() {
        let first = &report.diagnostics[0];
        let _ = writeln!(
            out,
            "<testsuites tests=\"1\" failures=\"0\" errors=\"1\" skipped=\"0\">"
        );
        let _ = writeln!(
            out,
            "  <testsuite name=\"{}\" tests=\"1\" failures=\"0\" errors=\"1\" skipped=\"0\" time=\"0.000\">",
            xml_escape(&suite_name)
        );
        let _ = writeln!(
            out,
            "    <testcase name=\"preflight\" classname=\"spectl.infrastructure\" time=\"0.000\">"
        );
        let _ = writeln!(
            out,
            "      <error type=\"{}\" message=\"{}\"/>",
            xml_escape(first.code.as_str()),
            xml_escape(&first.message)
        );
        out.push_str("    </testcase>\n  </testsuite>\n</testsuites>\n");
        return out;
    }

    let tests = report.scenarios.len();
    let failures = report
        .scenarios
        .iter()
        .filter(|s| {
            matches!(
                s.status,
                GateScenarioStatus::Fail | GateScenarioStatus::Xpass
            ) || (report.require_all_pass && s.status == GateScenarioStatus::Xfail)
        })
        .count();
    let errors = report
        .scenarios
        .iter()
        .filter(|s| s.status == GateScenarioStatus::Error)
        .count();
    let skipped = report
        .scenarios
        .iter()
        .filter(|s| {
            s.status == GateScenarioStatus::NotRun
                || (!report.require_all_pass && s.status == GateScenarioStatus::Xfail)
        })
        .count();
    let suite_secs = (report.duration_ms as f64) / 1000.0;

    let _ = writeln!(
        out,
        "<testsuites tests=\"{tests}\" failures=\"{failures}\" errors=\"{errors}\" skipped=\"{skipped}\">"
    );
    let _ = writeln!(
        out,
        "  <testsuite name=\"{}\" tests=\"{tests}\" failures=\"{failures}\" errors=\"{errors}\" skipped=\"{skipped}\" time=\"{suite_secs:.3}\">",
        xml_escape(&suite_name)
    );

    for sc in &report.scenarios {
        write_junit_testcase(&mut out, sc, report.require_all_pass);
    }

    out.push_str("  </testsuite>\n</testsuites>\n");
    out
}

fn write_junit_testcase(out: &mut String, sc: &ScenarioReport, require_all_pass: bool) {
    let secs = (sc.duration_ms as f64) / 1000.0;
    let name = xml_escape(&sc.spec_id);
    match sc.status {
        GateScenarioStatus::Pass => {
            let _ = writeln!(
                out,
                "    <testcase name=\"{name}\" classname=\"spectl.scenario\" time=\"{secs:.3}\"/>"
            );
        }
        GateScenarioStatus::Fail => {
            let msg = summarize_scenario_issue(sc);
            let typ = sc.code.map(|c| c.as_str()).unwrap_or("CONTRACT_FAILURE");
            let _ = writeln!(
                out,
                "    <testcase name=\"{name}\" classname=\"spectl.scenario\" time=\"{secs:.3}\">"
            );
            let _ = writeln!(
                out,
                "      <failure type=\"{}\" message=\"{}\"/>",
                xml_escape(typ),
                xml_escape(&msg)
            );
            let _ = writeln!(out, "    </testcase>");
        }
        GateScenarioStatus::Xpass => {
            let msg = match &sc.waiver {
                Some(w) => format!("XPASS: known failure ({}) unexpectedly passed", w.issue),
                None => "XPASS: known failure unexpectedly passed".to_string(),
            };
            let _ = writeln!(
                out,
                "    <testcase name=\"{name}\" classname=\"spectl.scenario\" time=\"{secs:.3}\">"
            );
            let _ = writeln!(
                out,
                "      <failure type=\"XPASS\" message=\"{}\"/>",
                xml_escape(&msg)
            );
            let _ = writeln!(out, "    </testcase>");
        }
        GateScenarioStatus::Xfail => {
            let msg = match &sc.waiver {
                Some(w) => format!("XFAIL ({}): {}", w.issue, w.reason),
                None => "XFAIL: approved known failure".to_string(),
            };
            let _ = writeln!(
                out,
                "    <testcase name=\"{name}\" classname=\"spectl.scenario\" time=\"{secs:.3}\">"
            );
            if require_all_pass {
                let _ = writeln!(
                    out,
                    "      <failure type=\"XFAIL_REQUIRED_PASS\" message=\"{}\"/>",
                    xml_escape(&msg)
                );
            } else {
                let _ = writeln!(out, "      <skipped message=\"{}\"/>", xml_escape(&msg));
            }
            let _ = writeln!(out, "    </testcase>");
        }
        GateScenarioStatus::Error => {
            let msg = summarize_scenario_issue(sc);
            let typ = sc.code.map(|c| c.as_str()).unwrap_or("EXECUTION_ERROR");
            let _ = writeln!(
                out,
                "    <testcase name=\"{name}\" classname=\"spectl.scenario\" time=\"{secs:.3}\">"
            );
            let _ = writeln!(
                out,
                "      <error type=\"{}\" message=\"{}\"/>",
                xml_escape(typ),
                xml_escape(&msg)
            );
            let _ = writeln!(out, "    </testcase>");
        }
        GateScenarioStatus::NotRun => {
            let _ = writeln!(
                out,
                "    <testcase name=\"{name}\" classname=\"spectl.scenario\" time=\"0.000\">"
            );
            let _ = writeln!(out, "      <skipped message=\"NOT_RUN\"/>");
            let _ = writeln!(out, "    </testcase>");
        }
    }
}

fn summarize_scenario_issue(sc: &ScenarioReport) -> String {
    if let Some(ref diffs) = sc.differences
        && let Some(first) = diffs.first()
    {
        return format!(
            "step '{}' {} '{}' ({})",
            first.step_id, first.region, first.path, first.code
        );
    }
    if let Some(ref steps) = sc.steps {
        for st in steps {
            if matches!(
                st.status,
                StepExecutionStatus::Fail | StepExecutionStatus::Error
            ) {
                if let Some(fa) = st.assertions.iter().find(|a| a.status == "FAIL") {
                    return format!(
                        "step '{}' assertion '{}' failed on {} '{}'",
                        st.id,
                        fa.id,
                        fa.region.as_deref().unwrap_or("body"),
                        fa.path.as_deref().unwrap_or("")
                    );
                }
                if let Some(code) = st.code {
                    return format!(
                        "step '{}' {}: {}",
                        st.id,
                        code,
                        st.message.as_deref().unwrap_or("")
                    );
                }
            }
        }
    }
    sc.code
        .map(|c| c.as_str().to_string())
        .unwrap_or_else(|| sc.status.as_str().to_string())
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}
