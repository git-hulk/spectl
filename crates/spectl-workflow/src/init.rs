use spectl_core::compiler::compile_project_config;
use spectl_core::loader::load_document_file;
use std::fmt::Write as _;
use std::path::Path;

struct DetectedStack {
    backend_paths: Vec<&'static str>,
    has_frontend: bool,
    feature_check_id: &'static str,
    feature_check_cmd: &'static str,
    fixes_check_cmd: &'static str,
    spectl_profile: Option<String>,
}

/// Auto-detect the repository stack and scaffold `feature`, `fixes`, and `code-review`.
pub fn scaffold_workflows_yaml(project_dir: &Path, config_path: Option<&Path>) -> String {
    let stack = detect_stack(project_dir, config_path);
    render_workflows_yaml(&stack)
}

fn detect_stack(project_dir: &Path, config_path: Option<&Path>) -> DetectedStack {
    let has_cargo = project_dir.join("Cargo.toml").is_file();
    let has_go = project_dir.join("go.mod").is_file();
    let has_node = project_dir.join("package.json").is_file();
    let has_python = project_dir.join("pyproject.toml").is_file();
    let has_make = project_dir.join("Makefile").is_file();
    let has_web_dir = project_dir.join("web").is_dir() || project_dir.join("frontend").is_dir();

    let (mut backend_paths, feature_check_id, feature_check_cmd, fixes_check_cmd) = if has_cargo {
        let mut paths = Vec::new();
        if project_dir.join("crates").is_dir() {
            paths.push("crates/**");
        }
        if project_dir.join("src").is_dir() || paths.is_empty() {
            paths.push("src/**");
        }
        (
            paths,
            "fmt_clippy_unit",
            "cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace --locked",
            "cargo test --workspace --locked",
        )
    } else if has_go {
        (
            vec!["cmd/**", "internal/**", "pkg/**"],
            "vet_unit",
            "go vet ./... && go test ./...",
            "go test ./...",
        )
    } else if has_python {
        (
            vec!["src/**", "app/**", "tests/**"],
            "unit_test",
            "pytest",
            "pytest",
        )
    } else if has_node {
        (
            vec!["src/**", "packages/**"],
            "lint_and_test",
            "npm test",
            "npm test",
        )
    } else if has_make {
        (vec!["src/**"], "make_test", "make test", "make test")
    } else {
        (vec!["src/**"], "smoke_check", "true", "true")
    };

    if backend_paths.is_empty() {
        backend_paths.push("src/**");
    }

    let has_frontend = has_web_dir || (has_node && (has_cargo || has_go || has_python));
    let spectl_profile = detect_spectl_profile(project_dir, config_path);

    DetectedStack {
        backend_paths,
        has_frontend,
        feature_check_id,
        feature_check_cmd,
        fixes_check_cmd,
        spectl_profile,
    }
}

fn detect_spectl_profile(project_dir: &Path, config_path: Option<&Path>) -> Option<String> {
    let candidate = match config_path {
        Some(p) if p.is_file() => p.to_path_buf(),
        _ => {
            let local_cfg = project_dir.join("spectl.config.yaml");
            if local_cfg.is_file() {
                local_cfg
            } else {
                return None;
            }
        }
    };

    let display = candidate.to_string_lossy();
    let val = load_document_file(&candidate, &display).ok()?;
    let cfg = compile_project_config(&val, &display).ok()?;
    if cfg.profiles.contains_key("local") {
        Some("local".to_string())
    } else {
        cfg.profiles.keys().next().cloned()
    }
}

fn render_workflows_yaml(stack: &DetectedStack) -> String {
    let mut out = String::with_capacity(2048);
    let _ = writeln!(out, "apiVersion: spectl/v1alpha1");
    let _ = writeln!(out, "kind: Workflows");
    let _ = writeln!(out, "defaultWorkflow: feature");
    let _ = writeln!(out);
    let _ = writeln!(out, "defaults:");
    let _ = writeln!(out, "  runtime: claude");
    let _ = writeln!(out, "  maxParallel: 4");
    let _ = writeln!(out, "  maxRounds: 3");
    let _ = writeln!(out, "  portsPerShard: 3");
    let _ = writeln!(out, "  shardEnv:");
    let _ = writeln!(out, "    PORT: \"${{PORT_0}}\"");
    let _ = writeln!(out, "    APP_BASE_URL: \"http://127.0.0.1:${{PORT_0}}\"");
    let _ = writeln!(out);
    let _ = writeln!(out, "roles:");
    let _ = writeln!(out, "  reproducer:");
    let _ = writeln!(
        out,
        "    description: \"Reproduce the bug locally. Return the exact steps as a read-only Bash regressionScript that checks the expected behavior, or explain why reproduction failed.\""
    );
    let _ = writeln!(out, "  codebase:");
    let _ = writeln!(
        out,
        "    description: \"Research codebase module boundaries, call graphs, and adjacent implementations\""
    );
    let _ = writeln!(out, "  contracts:");
    let _ = writeln!(
        out,
        "    description: \"Research external API specifications, backward compatibility, and data model constraints\""
    );
    let _ = writeln!(out, "  orchestrator:");
    let _ = writeln!(
        out,
        "    description: \"Synthesize research evidence, define cross-module contracts, and decompose implementation shards\""
    );
    let _ = writeln!(out, "  backend:");
    let _ = writeln!(out, "    runtime: codex");
    let formatted_paths: Vec<String> = stack
        .backend_paths
        .iter()
        .map(|p| format!("\"{p}\""))
        .collect();
    let _ = writeln!(out, "    writablePaths: [{}]", formatted_paths.join(", "));
    if stack.has_frontend {
        let _ = writeln!(out, "  frontend:");
        let _ = writeln!(out, "    writablePaths: [\"web/**\", \"frontend/**\"]");
    }
    let _ = writeln!(out, "  design:");
    let _ = writeln!(
        out,
        "    description: \"Review module orthogonality, minimal public surface area, and adherence to design contracts\""
    );
    let _ = writeln!(out, "  correctness:");
    let _ = writeln!(
        out,
        "    description: \"Review business logic, boundary conditions, error handling, and resource lifecycles\""
    );
    let _ = writeln!(out, "  security:");
    let _ = writeln!(
        out,
        "    description: \"Review authentication/authorization, data isolation, and secret leakage\""
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "workflows:");
    let _ = writeln!(out, "  feature:");
    let _ = writeln!(out, "    research:");
    let _ = writeln!(out, "      mode: parallel");
    let _ = writeln!(out, "      requires: []");
    let _ = writeln!(out, "      roles: [codebase, contracts]");
    let _ = writeln!(out, "    design:");
    let _ = writeln!(out, "      mode: sequential");
    let _ = writeln!(out, "      requires: [\"research\"]");
    let _ = writeln!(out, "      roles: [orchestrator]");
    let _ = writeln!(out, "    implement:");
    let _ = writeln!(out, "      mode: parallel");
    let _ = writeln!(out, "      requires: [\"design\"]");
    if stack.has_frontend {
        let _ = writeln!(out, "      roles: [backend, frontend]");
    } else {
        let _ = writeln!(out, "      roles: [backend]");
    }
    let _ = writeln!(out, "    verify:");
    let _ = writeln!(out, "      mode: parallel");
    let _ = writeln!(out, "      requires: [\"implement\"]");
    if let Some(ref prof) = stack.spectl_profile {
        let _ = writeln!(out, "      profile: {prof}");
        let _ = writeln!(out, "      allowKnownFailures: true");
    }
    let _ = writeln!(out, "      checks:");
    let _ = writeln!(out, "        - id: {}", stack.feature_check_id);
    let _ = writeln!(out, "          script:");
    let _ = writeln!(out, "            shell: bash");
    let _ = writeln!(out, "            run: {:?}", stack.feature_check_cmd);
    let _ = writeln!(out, "          timeout: 300000");
    let _ = writeln!(out, "    review:");
    let _ = writeln!(out, "      mode: parallel");
    let _ = writeln!(out, "      requires: [\"verify\"]");
    let _ = writeln!(out, "      roles: [design, correctness, security]");
    let _ = writeln!(out);
    let _ = writeln!(out, "  fixes:");
    let _ = writeln!(out, "    reproduce:");
    let _ = writeln!(out, "      kind: research");
    let _ = writeln!(out, "      requires: []");
    let _ = writeln!(out, "      roles: [reproducer]");
    let _ = writeln!(out, "    research:");
    let _ = writeln!(out, "      requires: [\"reproduce\"]");
    let _ = writeln!(out, "      roles: [codebase]");
    let _ = writeln!(out, "    implement:");
    let _ = writeln!(out, "      requires: [\"research\"]");
    let _ = writeln!(out, "      roles: [backend]");
    let _ = writeln!(out, "    verify:");
    let _ = writeln!(out, "      requires: [\"implement\"]");
    if let Some(ref prof) = stack.spectl_profile {
        let _ = writeln!(out, "      profile: {prof}");
    }
    let _ = writeln!(out, "      checks:");
    let _ = writeln!(out, "        - id: unit_test");
    let _ = writeln!(out, "          script:");
    let _ = writeln!(out, "            run: \"{}\"", stack.fixes_check_cmd);
    let _ = writeln!(out);
    let _ = writeln!(out, "  code-review:");
    let _ = writeln!(out, "    review:");
    let _ = writeln!(out, "      mode: parallel");
    let _ = writeln!(out, "      requires: []");
    let _ = writeln!(out, "      roles: [design, correctness, security]");

    out
}
