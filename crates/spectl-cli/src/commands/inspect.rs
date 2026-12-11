use crate::cli::TextOrJsonFormat;
use crate::reporter::print_diagnostics_stderr;
use serde::Serialize;
use spectl_core::compiler::load_and_compile_project;
use spectl_core::error::ExitCode;
use spectl_core::lint::lint_project;
use spectl_core::model::{CompiledScenario, StepOperation};
use spectl_core::profile::{resolve_request_service_name, validate_logical_profile_bindings};
use std::collections::BTreeSet;
use std::path::Path;

pub fn execute_validate(config_path: &Path, profile: Option<&str>) -> i32 {
    match load_and_compile_project(config_path) {
        Ok(proj) => {
            if let Some(prof_name) = profile {
                let all_refs: Vec<&CompiledScenario> = proj.scenarios.iter().collect();
                if let Err(diags) =
                    validate_logical_profile_bindings(&proj.config, prof_name, &all_refs)
                {
                    print_diagnostics_stderr(&diags);
                    return ExitCode::Invalid.as_i32();
                }
            }
            println!("VALID ({} scenario(s) checked)", proj.scenarios.len());
            ExitCode::Success.as_i32()
        }
        Err(diags) => {
            print_diagnostics_stderr(&diags);
            ExitCode::Invalid.as_i32()
        }
    }
}

pub fn execute_lint(config_path: &Path, format: TextOrJsonFormat) -> i32 {
    match lint_project(config_path) {
        Ok(report) => {
            match format {
                TextOrJsonFormat::Console => {
                    if report.ok {
                        println!(
                            "LINT OK ({} scenario(s), {} profile(s) checked)",
                            report.scenario_count, report.profile_count
                        );
                    } else {
                        print_diagnostics_stderr(&report.findings);
                    }
                }
                TextOrJsonFormat::Json => {
                    println!("{}", serde_json::to_string_pretty(&report).unwrap());
                }
            }

            if report.ok {
                ExitCode::Success.as_i32()
            } else {
                ExitCode::FailureGate.as_i32()
            }
        }
        Err(diags) => {
            print_diagnostics_stderr(&diags);
            ExitCode::Invalid.as_i32()
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListItem<'a> {
    id: &'a str,
    title: &'a str,
    owner: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a str>,
    tags: &'a [String],
    complexity: u16,
    file: &'a str,
    spec_digest: &'a str,
}

pub fn execute_list(config_path: &Path, tag: Option<&str>, format: TextOrJsonFormat) -> i32 {
    let proj = match load_and_compile_project(config_path) {
        Ok(p) => p,
        Err(diags) => {
            print_diagnostics_stderr(&diags);
            return ExitCode::Invalid.as_i32();
        }
    };

    let matched: Vec<&CompiledScenario> = proj
        .scenarios
        .iter()
        .filter(|s| match tag {
            Some(t) => s.metadata.tags.iter().any(|st| st == t),
            None => true,
        })
        .collect();

    if matched.is_empty() {
        eprintln!("[NO_MATCH] selection did not match any Scenario");
        return ExitCode::NoMatch.as_i32();
    }

    match format {
        TextOrJsonFormat::Console => {
            for s in &matched {
                println!(
                    "{:<4} {:<36} {} ({})",
                    s.metadata.complexity, s.metadata.id, s.file, s.digest
                );
            }
        }
        TextOrJsonFormat::Json => {
            let items: Vec<ListItem<'_>> = matched
                .iter()
                .map(|s| ListItem {
                    id: &s.metadata.id,
                    title: &s.metadata.title,
                    owner: &s.metadata.owner,
                    source: s.metadata.source.as_deref(),
                    tags: &s.metadata.tags,
                    complexity: s.metadata.complexity,
                    file: &s.file,
                    spec_digest: &s.digest,
                })
                .collect();
            println!("{}", serde_json::to_string_pretty(&items).unwrap());
        }
    }
    ExitCode::Success.as_i32()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShowSummary<'a> {
    id: &'a str,
    title: &'a str,
    owner: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a str>,
    tags: &'a [String],
    complexity: u16,
    rule: &'a str,
    file: &'a str,
    spec_digest: &'a str,
    services: Vec<String>,
    auth: Vec<String>,
    setup_steps: Vec<&'a str>,
    business_steps: Vec<&'a str>,
    teardown_steps: Vec<&'a str>,
}

pub fn execute_show(config_path: &Path, id: &str, format: TextOrJsonFormat) -> i32 {
    let proj = match load_and_compile_project(config_path) {
        Ok(p) => p,
        Err(diags) => {
            print_diagnostics_stderr(&diags);
            return ExitCode::Invalid.as_i32();
        }
    };

    let Some(scen) = proj.scenarios.iter().find(|s| s.metadata.id == id) else {
        eprintln!("[NO_MATCH] scenario '{id}' not found");
        return ExitCode::NoMatch.as_i32();
    };

    let mut services = BTreeSet::new();
    let mut auth = BTreeSet::new();
    let first_prof = proj.config.profiles.iter().next();
    for st in scen
        .setup
        .iter()
        .chain(scen.steps.iter())
        .chain(scen.teardown.iter())
    {
        let StepOperation::Request(ref req) = st.operation else {
            continue;
        };
        if let Some(s) = req.service() {
            services.insert(s.to_string());
        } else if let Some((pname, pcfg)) = first_prof
            && let Ok(resolved) = resolve_request_service_name(req, &pcfg.services, pname, &st.id)
        {
            services.insert(resolved.to_string());
        }
        if let Some(a) = req.auth() {
            auth.insert(a.to_string());
        }
    }

    let summary = ShowSummary {
        id: &scen.metadata.id,
        title: &scen.metadata.title,
        owner: &scen.metadata.owner,
        source: scen.metadata.source.as_deref(),
        tags: &scen.metadata.tags,
        complexity: scen.metadata.complexity,
        rule: &scen.rule,
        file: &scen.file,
        spec_digest: &scen.digest,
        services: services.into_iter().collect(),
        auth: auth.into_iter().collect(),
        setup_steps: scen.setup.iter().map(|s| s.id.as_str()).collect(),
        business_steps: scen.steps.iter().map(|s| s.id.as_str()).collect(),
        teardown_steps: scen.teardown.iter().map(|s| s.id.as_str()).collect(),
    };

    match format {
        TextOrJsonFormat::Json => {
            println!("{}", serde_json::to_string_pretty(&summary).unwrap());
        }
        TextOrJsonFormat::Console => {
            println!("id:          {}", summary.id);
            println!("title:       {}", summary.title);
            println!("owner:       {}", summary.owner);
            if let Some(src) = summary.source {
                println!("source:      {src}");
            }
            println!("complexity:  {}", summary.complexity);
            println!("tags:        {}", summary.tags.join(", "));
            println!("file:        {}", summary.file);
            println!("specDigest:  {}", summary.spec_digest);
            println!("rule:        {}", summary.rule);
            println!("services:    {}", summary.services.join(", "));
            println!("auth:        {}", summary.auth.join(", "));
            println!("setup:       [{}]", summary.setup_steps.join(", "));
            println!("steps:       [{}]", summary.business_steps.join(", "));
            println!("teardown:    [{}]", summary.teardown_steps.join(", "));
        }
    }
    ExitCode::Success.as_i32()
}
