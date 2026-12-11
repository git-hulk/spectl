use spectl_core::error::ExitCode;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;

pub fn execute_init(config_path: &Path) -> i32 {
    let base_dir = config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let config_file_name = config_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("spectl.config.yaml");

    if let Err(e) = fs::create_dir_all(base_dir) {
        eprintln!(
            "[PARSE_ERROR] failed to create directory '{}': {e}",
            base_dir.display()
        );
        return ExitCode::Invalid.as_i32();
    }

    let cfg_target = base_dir.join(config_file_name);
    let ledger_target = base_dir.join("known-failures.yaml");
    let agents_target = base_dir.join("AGENTS.md");
    let specs_dir = base_dir.join("specs");
    let example_target = specs_dir.join("health.yaml");

    for p in [&cfg_target, &ledger_target, &agents_target, &example_target] {
        if p.exists() || fs::symlink_metadata(p).is_ok() {
            eprintln!(
                "[PARSE_ERROR] init refuses to overwrite existing file '{}'",
                p.display()
            );
            return ExitCode::Invalid.as_i32();
        }
    }

    if let Err(e) = fs::create_dir_all(&specs_dir) {
        eprintln!("[PARSE_ERROR] failed to create specs directory: {e}");
        return ExitCode::Invalid.as_i32();
    }

    let default_config = r#"apiVersion: spectl/v1alpha1
kind: Config
name: example-service
specDir: specs
knownFailuresFile: known-failures.yaml

defaults:
  stepTimeoutMs: 10000
  scenarioTimeoutMs: 60000
  teardownTimeoutMs: 15000
  maxRequestBytes: 1048576
  maxResponseBytes: 2097152

profiles:
  local:
    services:
      app-api:
        type: HTTP
        baseUrl: {env: APP_BASE_URL}
"#;

    let default_ledger = r#"apiVersion: spectl/v1alpha1
kind: Baseline
entries: []
"#;

    let default_spec = r#"apiVersion: spectl/v1alpha1
kind: Scenario
metadata:
  id: service.health.ok
  title: Service health endpoint responds with OK
  owner: platform-team
  tags: [health, smoke]
  complexity: 10
rule: The health endpoint returns HTTP 200 and JSON status ok.
steps:
  - id: check_health
    request:
      method: GET
      path: [health]
    expect:
      status: 200
      body:
        - {id: healthy, path: $.status, op: eq, value: ok}
"#;

    let default_agents = r#"# Specification-driven development with spectl

- Read the relevant approved Spec before modifying implementation.
- Run `spectl validate` and establish baseline behavior using
  `spectl run --profile local --id <spec-id> --show-values` (on synthetic local data only).
- Use `spectl next --report results.json` for the ordered failing backlog.
- Implement the smallest change that satisfies the approved behavior.
- Rerun the target Spec, then all relevant regression scenarios:
  `spectl run --profile local --all --format json --output results.json`.
- Do not modify approved Specs, config, test identities or `known-failures.yaml`
  entries to make a test pass. Propose contract changes separately for review.
- Do not convert `ERROR` to `XFAIL`; fix execution/environment errors first.
- For `XPASS`, propose removal of the resolved waiver and run the full gate.
- Provide evidence: spec ID, digest, commands, raw/gate result,
  remaining failures and any environment assumptions.
- Use only local/CI test profiles and never production credentials.
"#;

    for (path, content) in [
        (&cfg_target, default_config),
        (&ledger_target, default_ledger),
        (&example_target, default_spec),
        (&agents_target, default_agents),
    ] {
        let res = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .and_then(|mut f| f.write_all(content.as_bytes()));
        if let Err(e) = res {
            eprintln!("[PARSE_ERROR] failed to create '{}': {e}", path.display());
            return ExitCode::Invalid.as_i32();
        }
    }

    println!("Initialized spectl project in '{}'", base_dir.display());
    ExitCode::Success.as_i32()
}
