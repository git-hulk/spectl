use crate::cli::{NextArgs, TextOrJsonFormat};
use crate::reporter::print_diagnostics_stderr;
use serde::Serialize;
use spectl_core::error::ExitCode;
use spectl_core::evidence::load_and_validate_report_json;
use spectl_core::value::{SpecNumber, SpecValue};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct NextBacklogItem {
    spec_id: String,
    spec_digest: String,
    complexity: u16,
    status: String,
}

pub fn execute_next(args: NextArgs) -> i32 {
    if args.limit == 0 {
        eprintln!("[SCHEMA_ERROR] --limit must be at least 1");
        return ExitCode::Invalid.as_i32();
    }

    let report_val = match load_and_validate_report_json(&args.report) {
        Ok(v) => v,
        Err(diag) => {
            print_diagnostics_stderr(&[diag]);
            return ExitCode::Invalid.as_i32();
        }
    };

    let obj = report_val.as_object().expect("validated report");
    if obj.get("mode").and_then(SpecValue::as_str) != Some("run") {
        eprintln!("[SCHEMA_ERROR] 'spectl next' requires a normal 'run' mode report (§9.3)");
        return ExitCode::Invalid.as_i32();
    }

    let mut backlog: Vec<NextBacklogItem> = Vec::new();
    if let Some(scenarios) = obj.get("scenarios").and_then(SpecValue::as_array) {
        for sc_v in scenarios {
            let Some(sc_obj) = sc_v.as_object() else {
                continue;
            };
            let status = sc_obj
                .get("status")
                .and_then(SpecValue::as_str)
                .unwrap_or("");
            if !matches!(status, "FAIL" | "XFAIL") {
                continue;
            }
            let spec_id = sc_obj["specId"].as_str().expect("validated").to_string();
            let spec_digest = sc_obj["specDigest"]
                .as_str()
                .expect("validated")
                .to_string();
            let complexity = sc_obj["complexity"]
                .as_number()
                .and_then(SpecNumber::to_u16_exact)
                .unwrap_or(100);
            backlog.push(NextBacklogItem {
                spec_id,
                spec_digest,
                complexity,
                status: status.to_string(),
            });
        }
    }

    backlog.sort_by(|a, b| {
        a.complexity
            .cmp(&b.complexity)
            .then_with(|| a.spec_id.cmp(&b.spec_id))
    });
    backlog.truncate(args.limit);

    match args.format {
        TextOrJsonFormat::Console => {
            for item in &backlog {
                println!(
                    "{:<6} {:<4} {:<36} {}",
                    item.status, item.complexity, item.spec_id, item.spec_digest
                );
            }
        }
        TextOrJsonFormat::Json => {
            println!("{}", serde_json::to_string_pretty(&backlog).unwrap());
        }
    }

    ExitCode::Success.as_i32()
}
