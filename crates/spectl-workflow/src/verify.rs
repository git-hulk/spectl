use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use crate::guardrail::{
    BaselineManifest, compute_worktree_state_hash, list_untracked_files, verify_readonly_unchanged,
    verify_write_scope,
};
use crate::model::{CompiledStage, ExecutionMode};
use crate::runtime::{OutputOrder, RegressionTest, publish_preview, recorded_stream};
use crate::sandbox::WorktreeSandbox;
use crate::status::next_workflow_run_id;
use crate::tasks::diagnostic;
use spectl_core::compiler::load_and_compile_project;
use spectl_core::error::DiagnosticCode;
use spectl_core::evidence::{
    GateScenarioStatus, MAX_EVIDENCE_VALUE_BYTES, mask_secrets_and_controls,
};
use spectl_core::loader::{MAX_DOCUMENT_BYTES, resolve_contained_path};
use spectl_core::model::{
    CompiledScenario, ConfigScriptConfig, ProfileHookConfig, ScriptShell, StringOrEnv,
};
use spectl_core::profile::resolve_profile_for_scenarios;
use spectl_core::runner::{RunOptions, run_suite};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::Semaphore;

pub enum VerifyTarget<'a> {
    Shard {
        shard_id: &'a str,
        owned_paths: &'a [String],
        writable_paths: &'a [String],
        spec_ids: &'a [String],
        spec_tags: &'a [String],
        allow_protected: bool,
    },
    IntegratedAll {
        allow_protected: bool,
    },
}

pub struct VerifyRequest<'a> {
    pub worktree_root: &'a Path,
    pub base_git_sha: &'a str,
    pub stage: &'a CompiledStage,
    pub manifest: &'a BaselineManifest,
    pub shard_env: &'a BTreeMap<String, String>,
    pub max_parallel: usize,
    pub target: VerifyTarget<'a>,
    pub cancel_flag: &'a Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
pub enum VerifyOutcome {
    Passed { summary: String },
    Failed { failures: Vec<String> },
    GuardrailOrScopeViolation(Vec<WorkflowDiagnostic>),
    RuntimeError(Vec<WorkflowDiagnostic>),
    Cancelled,
}

pub(crate) enum CheckExecResult {
    Passed(String),
    Failed {
        code: Option<i32>,
        message: String,
        output: String,
    },
    RuntimeError(WorkflowDiagnostic),
    Cancelled,
}

#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
pub(crate) struct RegressionChecks {
    pub scripts: Vec<String>,
    pub tests: Vec<RegressionTest>,
}

// Checks run in declaration order and stop at the first blocker. A missing entry
// means that command was never run, even if the round has a final verdict.
#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReplayResults {
    reproduction: Vec<CheckResult>,
    before_fix: Vec<CheckResult>,
    after_fix: Vec<CheckResult>,
    #[serde(skip)]
    pub commands: CommandLog,
    #[serde(skip)]
    pub scenarios: Vec<serde_json::Value>,
}

#[derive(Clone, Default)]
pub(crate) struct CommandLog {
    secrets: Vec<String>,
    path: Option<PathBuf>,
    next: usize,
    entries: Arc<Mutex<BTreeMap<usize, CommandOutput>>>,
}

impl CommandLog {
    pub fn new(secrets: &[String], path: &Path) -> Self {
        Self {
            secrets: secrets.to_vec(),
            path: Some(path.to_owned()),
            ..Self::default()
        }
    }

    fn record(&self, entry: CommandOutput) {
        // Parallel checks share one atomic preview, ordered by declaration, not completion.
        let mut entries = self.entries.lock().unwrap();
        entries.insert(self.next, entry);
        if let Some(path) = &self.path {
            let checks = entries.values().collect::<Vec<_>>();
            let _ = publish_preview(path, &serde_json::json!({"liveChecks": checks}));
        }
    }

    pub fn attach(self, response: &mut Option<serde_json::Value>) {
        let entries = self.entries.lock().unwrap();
        if !entries.is_empty() {
            response.get_or_insert_with(|| serde_json::json!({}))["commands"] =
                serde_json::json!(entries.values().collect::<Vec<_>>());
        }
    }
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum CommandPhase {
    Reproduction,
    BeforeFix,
    AfterFix,
    Check,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CommandOutput {
    phase: CommandPhase,
    name: String,
    command: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    running: bool,
    exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'static str>,
    stdout: String,
    stderr: String,
    output: String,
    output_truncated: bool,
    stdout_truncated: bool,
    stderr_truncated: bool,
}

#[derive(serde::Serialize)]
#[serde(tag = "status", content = "exitCode", rename_all = "camelCase")]
enum CheckResult {
    Passed,
    Failed(i32),
    Inconclusive,
    Error,
    Cancelled,
}

impl CheckExecResult {
    fn recorded_result(&self) -> CheckResult {
        match self {
            Self::Passed(_) => CheckResult::Passed,
            Self::Failed {
                code: Some(code), ..
            } => CheckResult::Failed(*code),
            Self::Failed { code: None, .. } | Self::RuntimeError(_) => CheckResult::Error,
            Self::Cancelled => CheckResult::Cancelled,
        }
    }
}

const TOOLCHAIN_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LANG",
    "TERM",
    "TMPDIR",
    "TEMP",
    "CARGO_HOME",
    "CARGO_TARGET_DIR",
    "RUSTUP_HOME",
    "RUSTC_WRAPPER",
    "GOPATH",
    "GOCACHE",
    "GOMODCACHE",
    "NODE_PATH",
    "VIRTUAL_ENV",
];

/// Execute deterministic guardrails, white-box `verify.checks`, and optional `spectl-core` black-box scenarios.
pub async fn run_verify_stage(req: &VerifyRequest<'_>) -> VerifyOutcome {
    run_verify_with_replay(
        req,
        &RegressionChecks::default(),
        &mut ReplayResults::default(),
    )
    .await
}

pub(crate) async fn run_verify_with_replay(
    req: &VerifyRequest<'_>,
    checks: &RegressionChecks,
    replay: &mut ReplayResults,
) -> VerifyOutcome {
    if req.cancel_flag.load(Ordering::SeqCst) {
        return VerifyOutcome::Cancelled;
    }

    let allow_protected = match req.target {
        VerifyTarget::Shard {
            owned_paths,
            writable_paths,
            allow_protected,
            ..
        } => {
            if let Err(diags) = req
                .manifest
                .verify_worktree(req.worktree_root, allow_protected)
            {
                return VerifyOutcome::GuardrailOrScopeViolation(diags);
            }
            if let Err(diags) = verify_write_scope(
                req.worktree_root,
                req.base_git_sha,
                owned_paths,
                writable_paths,
            ) {
                return VerifyOutcome::GuardrailOrScopeViolation(diags);
            }
            allow_protected
        }
        VerifyTarget::IntegratedAll { allow_protected } => {
            if let Err(diags) = req
                .manifest
                .verify_worktree(req.worktree_root, allow_protected)
            {
                return VerifyOutcome::GuardrailOrScopeViolation(diags);
            }
            allow_protected
        }
    };

    for script in &checks.scripts {
        let before = match compute_worktree_state_hash(req.worktree_root) {
            Ok(hash) => hash,
            Err(d) => return VerifyOutcome::RuntimeError(vec![d]),
        };
        let result = run_reproduction(
            script,
            req.worktree_root,
            req.shard_env,
            req.cancel_flag,
            &mut replay.commands,
        )
        .await;
        if let Err(d) = verify_readonly_unchanged(&before, req.worktree_root, "reproduction") {
            replay.reproduction.push(CheckResult::Error);
            return VerifyOutcome::GuardrailOrScopeViolation(vec![d]);
        }
        replay.reproduction.push(result.recorded_result());
        match result {
            CheckExecResult::Passed(_) => {}
            CheckExecResult::Failed { message, .. } => {
                return VerifyOutcome::Failed {
                    failures: vec![format!("Bug still reproduces. {message}")],
                };
            }
            CheckExecResult::RuntimeError(d) => return VerifyOutcome::RuntimeError(vec![d]),
            CheckExecResult::Cancelled => return VerifyOutcome::Cancelled,
        }
    }

    if !checks.tests.is_empty()
        && let Err(outcome) = verify_regression_tests(req, &checks.tests, replay).await
    {
        return outcome;
    }

    let pre_untracked = match list_untracked_files(req.worktree_root) {
        Ok(set) => set,
        Err(d) => return VerifyOutcome::RuntimeError(vec![d]),
    };

    let checks_outcome = execute_whitebox_checks(req, &mut replay.commands).await;
    clean_transient_untracked(req.worktree_root, &pre_untracked);

    if let Err(diags) = req
        .manifest
        .verify_worktree(req.worktree_root, allow_protected)
    {
        return VerifyOutcome::GuardrailOrScopeViolation(diags);
    }

    let mut failures = Vec::new();
    match checks_outcome {
        CheckBatchResult::Passed => {}
        CheckBatchResult::Failed(msgs) => failures.extend(msgs),
        CheckBatchResult::RuntimeError(diags) => return VerifyOutcome::RuntimeError(diags),
        CheckBatchResult::Cancelled => return VerifyOutcome::Cancelled,
    }
    if !failures.is_empty() {
        return VerifyOutcome::Failed { failures };
    }

    let mut ran_scenarios = 0usize;
    if let Some(ref profile_name) = req.stage.profile {
        match execute_blackbox_scenarios(req, profile_name, &mut replay.scenarios).await {
            BlackboxResult::Passed(count) => ran_scenarios = count,
            BlackboxResult::Failed(msgs) => return VerifyOutcome::Failed { failures: msgs },
            BlackboxResult::RuntimeError(diags) => return VerifyOutcome::RuntimeError(diags),
            BlackboxResult::Cancelled => return VerifyOutcome::Cancelled,
        }
    }

    let mut summary = format!(
        "{} check(s) and {} scenario(s) passed",
        req.stage.checks.len(),
        ran_scenarios
    );
    if !checks.scripts.is_empty() {
        summary.push_str(&format!(
            ", {} reproduction check(s) passed",
            checks.scripts.len()
        ));
    }
    if !checks.tests.is_empty() {
        let evidence = match req.target {
            VerifyTarget::Shard { .. } => "failed before and passed after the fix",
            VerifyTarget::IntegratedAll { .. } => "passed after integration",
        };
        summary.push_str(&format!(
            ", {} regression test(s) {evidence}",
            checks.tests.len()
        ));
    }
    VerifyOutcome::Passed { summary }
}

fn regression_failure(message: String) -> VerifyOutcome {
    VerifyOutcome::Failed {
        failures: vec![message],
    }
}

fn regression_baseline(
    req: &VerifyRequest<'_>,
    tests: &[RegressionTest],
) -> Result<WorktreeSandbox, VerifyOutcome> {
    let error = |e| VerifyOutcome::RuntimeError(vec![e]);
    let baseline =
        WorktreeSandbox::create_at(req.worktree_root, &next_workflow_run_id(), req.base_git_sha)
            .map_err(error)?;

    let mut paths = BTreeSet::new();
    for test in tests {
        let path = Path::new(&test.file);
        paths.insert(path.to_owned());
        // A Go test can introduce dependencies in its enclosing module.
        if test.file.ends_with("_test.go")
            && let Some(dir) = path
                .ancestors()
                .skip(1)
                .find(|dir| req.worktree_root.join(dir).join("go.mod").is_file())
        {
            paths.insert(dir.join("go.mod"));
            paths.insert(dir.join("go.sum"));
        }
    }

    // The index holds the test-only snapshot, even when the fix edits the same file.
    let patch = std::process::Command::new("git")
        .args([
            "--literal-pathspecs",
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--unified=0",
            req.base_git_sha,
            "--",
        ])
        .args(paths)
        .current_dir(req.worktree_root)
        .output()
        .map_err(|e| error(diagnostic(e)))?;
    if !patch.status.success() {
        return Err(error(diagnostic(String::from_utf8_lossy(&patch.stderr))));
    }
    let file = tempfile::NamedTempFile::new().map_err(|e| error(diagnostic(e)))?;
    fs::write(file.path(), patch.stdout).map_err(|e| error(diagnostic(e)))?;
    for (root, extra) in [
        (req.worktree_root, &["--reverse", "--check"][..]),
        (baseline.integration_dir(), &[][..]),
    ] {
        let applied = std::process::Command::new("git")
            .args(["apply", "--unidiff-zero"])
            .args(extra)
            .arg(file.path())
            .current_dir(root)
            .output()
            .map_err(|e| error(diagnostic(e)))?;
        if !applied.status.success() {
            return Err(regression_failure(format!(
                "Keep the staged regression tests unchanged in the fix. {}",
                String::from_utf8_lossy(&applied.stderr).trim()
            )));
        }
    }
    Ok(baseline)
}

async fn verify_regression_tests(
    req: &VerifyRequest<'_>,
    tests: &[RegressionTest],
    replay: &mut ReplayResults,
) -> Result<(), VerifyOutcome> {
    if matches!(req.target, VerifyTarget::Shard { .. }) {
        let baseline = regression_baseline(req, tests)?;
        let root = baseline.integration_dir();
        let mut env = req.shard_env.clone();
        for value in env.values_mut() {
            *value = value.replace(
                req.worktree_root.to_string_lossy().as_ref(),
                &root.to_string_lossy(),
            );
        }
        for test in tests {
            run_regression_test(test, root, &env, req.cancel_flag, true, replay).await?;
        }
    }
    for test in tests {
        run_regression_test(
            test,
            req.worktree_root,
            req.shard_env,
            req.cancel_flag,
            false,
            replay,
        )
        .await?;
    }
    Ok(())
}

async fn run_regression_test(
    test: &RegressionTest,
    root: &Path,
    env: &BTreeMap<String, String>,
    cancel: &Arc<AtomicBool>,
    before_fix: bool,
    replay: &mut ReplayResults,
) -> Result<(), VerifyOutcome> {
    let hash =
        compute_worktree_state_hash(root).map_err(|d| VerifyOutcome::RuntimeError(vec![d]))?;
    let (phase, results) = if before_fix {
        (CommandPhase::BeforeFix, &mut replay.before_fix)
    } else {
        (CommandPhase::AfterFix, &mut replay.after_fix)
    };
    let result = run_single_check(
        &bash_check(&test.name, &test.command),
        root,
        env,
        cancel,
        phase,
        &mut replay.commands,
    )
    .await;
    if let Err(d) = verify_readonly_unchanged(&hash, root, &test.name) {
        results.push(CheckResult::Error);
        return Err(VerifyOutcome::GuardrailOrScopeViolation(vec![d]));
    }
    let mut observed = result.recorded_result();
    let name = &test.name;
    let verdict = match result {
        CheckExecResult::Passed(output)
            if !output.contains(name) || !output.contains(&test.success) =>
        {
            observed = CheckResult::Inconclusive;
            Err(regression_failure(format!(
                "No passing result for regression test '{name}'. Run the named case with visible output."
            )))
        }
        CheckExecResult::Passed(_) if before_fix => Err(regression_failure(format!(
            "Regression test '{name}' passed before the fix. Make it expose the original bug."
        ))),
        CheckExecResult::Passed(_) => Ok(()),
        CheckExecResult::Failed {
            code: Some(1..=125),
            message,
            ..
        } if !before_fix => Err(regression_failure(format!(
            "Regression test '{name}' still fails. {message}"
        ))),
        CheckExecResult::Failed {
            code: Some(1..=125),
            output,
            ..
        } if output.contains(name) && output.contains(&test.failure) => Ok(()),
        CheckExecResult::Failed { message, .. } => {
            observed = CheckResult::Error;
            Err(VerifyOutcome::RuntimeError(vec![WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::ProfileHookFailed,
                format!("Could not confirm the expected assertion for '{name}'. {message}"),
            )]))
        }
        CheckExecResult::RuntimeError(d) => Err(VerifyOutcome::RuntimeError(vec![d])),
        CheckExecResult::Cancelled => Err(VerifyOutcome::Cancelled),
    };
    results.push(observed);
    verdict
}

enum CheckBatchResult {
    Passed,
    Failed(Vec<String>),
    RuntimeError(Vec<WorkflowDiagnostic>),
    Cancelled,
}

async fn execute_whitebox_checks(
    req: &VerifyRequest<'_>,
    commands: &mut CommandLog,
) -> CheckBatchResult {
    if req.stage.checks.is_empty() {
        return CheckBatchResult::Passed;
    }

    if req.stage.mode == ExecutionMode::Sequential || req.stage.checks.len() == 1 {
        for hook in &req.stage.checks {
            match run_single_check(
                hook,
                req.worktree_root,
                req.shard_env,
                req.cancel_flag,
                CommandPhase::Check,
                commands,
            )
            .await
            {
                CheckExecResult::Passed(_) => {}
                CheckExecResult::Failed { message, .. } => {
                    return CheckBatchResult::Failed(vec![message]);
                }
                CheckExecResult::RuntimeError(d) => return CheckBatchResult::RuntimeError(vec![d]),
                CheckExecResult::Cancelled => return CheckBatchResult::Cancelled,
            }
        }
        return CheckBatchResult::Passed;
    }

    let sem = Arc::new(Semaphore::new(req.max_parallel.max(1)));
    let mut handles = Vec::with_capacity(req.stage.checks.len());
    for hook in req.stage.checks.clone() {
        let sem_cl = Arc::clone(&sem);
        let wt = req.worktree_root.to_path_buf();
        let env_cl = req.shard_env.clone();
        let cancel_cl = Arc::clone(req.cancel_flag);
        let mut logs = commands.clone();
        commands.next += 1;
        handles.push(tokio::spawn(async move {
            let _permit = sem_cl.acquire_owned().await.ok();
            run_single_check(
                &hook,
                &wt,
                &env_cl,
                &cancel_cl,
                CommandPhase::Check,
                &mut logs,
            )
            .await
        }));
    }

    let mut failures = Vec::new();
    let mut errors = Vec::new();
    let mut cancelled = false;
    for handle in handles {
        match handle.await {
            Ok(CheckExecResult::Passed(_)) => {}
            Ok(CheckExecResult::Failed { message, .. }) => failures.push(message),
            Ok(CheckExecResult::RuntimeError(d)) => errors.push(d),
            Ok(CheckExecResult::Cancelled) => cancelled = true,
            Err(e) => errors.push(WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::ProfileHookFailed,
                format!("verify check task panicked: {e}"),
            )),
        }
    }

    if cancelled {
        CheckBatchResult::Cancelled
    } else if !errors.is_empty() {
        CheckBatchResult::RuntimeError(errors)
    } else if !failures.is_empty() {
        CheckBatchResult::Failed(failures)
    } else {
        CheckBatchResult::Passed
    }
}

pub(crate) async fn run_reproduction(
    script: &str,
    root: &Path,
    env: &BTreeMap<String, String>,
    cancel: &Arc<AtomicBool>,
    commands: &mut CommandLog,
) -> CheckExecResult {
    match run_single_check(
        &bash_check("reproduction", script),
        root,
        env,
        cancel,
        CommandPhase::Reproduction,
        commands,
    )
    .await
    {
        // Only exit 1 means the bug was observed. Inconclusive runs cannot establish a baseline.
        CheckExecResult::Failed { code, message, .. } if code != Some(1) => {
            CheckExecResult::RuntimeError(WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::ProfileHookFailed,
                message,
            ))
        }
        result => result,
    }
}

fn bash_check(id: &str, script: &str) -> ProfileHookConfig {
    ProfileHookConfig {
        id: id.into(),
        script: ConfigScriptConfig {
            shell: ScriptShell::Bash,
            working_dir: None,
            env: BTreeMap::new(),
            run: script.into(),
        },
        timeout: None,
    }
}

async fn run_single_check(
    hook: &ProfileHookConfig,
    worktree_root: &Path,
    shard_env: &BTreeMap<String, String>,
    cancel_flag: &Arc<AtomicBool>,
    phase: CommandPhase,
    commands: &mut CommandLog,
) -> CheckExecResult {
    if cancel_flag.load(Ordering::SeqCst) {
        return CheckExecResult::Cancelled;
    }

    let canon_wt = match fs::canonicalize(worktree_root) {
        Ok(p) => p,
        Err(e) => {
            return CheckExecResult::RuntimeError(WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::ProfileHookFailed,
                format!(
                    "cannot canonicalize worktree '{}': {e}",
                    worktree_root.display()
                ),
            ));
        }
    };

    let working_dir = match hook.script.working_dir.as_deref() {
        Some(rel_wd) => {
            match resolve_contained_path(&canon_wt, rel_wd, "check.script.workingDir") {
                Ok(dir) if dir.is_dir() => dir,
                Ok(_) => {
                    return CheckExecResult::RuntimeError(WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::ProfileHookFailed,
                        format!(
                            "verify check '{}' workingDir '{rel_wd}' is not a directory",
                            hook.id
                        ),
                    ));
                }
                Err(d) => {
                    return CheckExecResult::RuntimeError(WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::ProfileHookFailed,
                        d.message,
                    ));
                }
            }
        }
        None => canon_wt,
    };

    let mut child_env = build_toolchain_env();
    for (k, sr) in &hook.script.env {
        match sr {
            StringOrEnv::Literal(v) => {
                child_env.insert(k.clone(), v.clone());
            }
            StringOrEnv::Env(var) => {
                if let Some(val) = shard_env
                    .get(var)
                    .cloned()
                    .or_else(|| std::env::var(var).ok())
                {
                    child_env.insert(k.clone(), val);
                } else {
                    return CheckExecResult::RuntimeError(WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::ProfileHookFailed,
                        format!(
                            "verify check '{}' requires missing environment variable '{var}'",
                            hook.id
                        ),
                    ));
                }
            }
        }
    }
    for (k, v) in shard_env {
        child_env.insert(k.clone(), v.clone());
    }

    let tmp_dir = match tempfile::tempdir() {
        Ok(d) => d,
        Err(e) => {
            return CheckExecResult::RuntimeError(WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::ProfileHookFailed,
                format!("failed to create temporary check script directory: {e}"),
            ));
        }
    };
    let ext = match hook.script.shell {
        ScriptShell::Bash | ScriptShell::Sh => "check.sh",
        ScriptShell::Python3 => "check.py",
    };
    let script_path = tmp_dir.path().join(ext);
    if let Err(e) = fs::write(&script_path, hook.script.run.as_bytes()) {
        return CheckExecResult::RuntimeError(WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::ProfileHookFailed,
            format!("failed to write temporary check script: {e}"),
        ));
    }

    let mut cmd = match hook.script.shell {
        ScriptShell::Bash => {
            let mut c = Command::new("bash");
            c.args(["--noprofile", "--norc", "-eo", "pipefail"])
                .arg(&script_path);
            c
        }
        ScriptShell::Sh => {
            let mut c = Command::new("sh");
            c.arg("-e").arg(&script_path);
            c
        }
        ScriptShell::Python3 => {
            let mut c = Command::new("python3");
            c.arg(&script_path);
            c
        }
    };

    cmd.current_dir(&working_dir)
        .env_clear()
        .envs(&child_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return CheckExecResult::RuntimeError(WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::ProfileHookFailed,
                format!("failed to spawn verify check '{}': {e}", hook.id),
            ));
        }
    };

    let pid = child.id();
    let mut stdout_pipe = child.stdout.take().unwrap();
    let mut stderr_pipe = child.stderr.take().unwrap();
    let mut secrets = commands.secrets.clone();
    secrets.extend(
        child_env
            .iter()
            .filter(|(key, _)| key.ends_with("_API_KEY") || hook.script.env.contains_key(*key))
            .map(|(_, value)| value.clone()),
    );
    // Keep enough overlap to recognize a secret crossing the start of the visible tail.
    let window = MAX_DOCUMENT_BYTES + secrets.iter().map(String::len).max().unwrap_or(0).max(1);
    let mut stdout = VecDeque::new();
    let mut stderr = VecDeque::new();
    let mut order = OutputOrder::default();
    let snapshot = |order: &OutputOrder,
                    stdout: &mut VecDeque<u8>,
                    stderr: &mut VecDeque<u8>,
                    running,
                    exit_code| {
        let (stdout, stderr) = (stdout.make_contiguous(), stderr.make_contiguous());
        let (output, output_truncated) = order.render(stdout, stderr, &secrets, running);
        let (out, stdout_truncated) = recorded_stream(stdout, &secrets, running);
        let (err, stderr_truncated) = recorded_stream(stderr, &secrets, running);
        CommandOutput {
            phase,
            name: hook.id.clone(),
            command: mask_secrets_and_controls(&hook.script.run, &secrets),
            running,
            exit_code,
            status: None,
            stdout: out,
            stderr: err,
            output,
            output_truncated,
            stdout_truncated,
            stderr_truncated,
        }
    };
    let timeout_ms = hook.timeout.unwrap_or(300_000);
    // Drain both pipes while waiting. Publish partial lines too, even if the next read blocks.
    let run = async {
        let mut out = vec![0; MAX_EVIDENCE_VALUE_BYTES];
        let mut err = vec![0; MAX_EVIDENCE_VALUE_BYTES];
        let (mut read_out, mut read_err) = (true, true);
        let mut status = None;
        let mut dirty = true;
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while status.is_none() || read_out || read_err {
            tokio::select! {
                result = child.wait(), if status.is_none() => status = Some(result?),
                n = stdout_pipe.read(&mut out), if read_out => {
                    let n = n?;
                    order.record(false, n, window);
                    read_out = append_tail(&mut stdout, &out[..n], window);
                    dirty |= read_out;
                }
                n = stderr_pipe.read(&mut err), if read_err => {
                    let n = n?;
                    order.record(true, n, window);
                    read_err = append_tail(&mut stderr, &err[..n], window);
                    dirty |= read_err;
                }
                _ = tick.tick(), if dirty && commands.path.is_some() => {
                    commands.record(snapshot(&order, &mut stdout, &mut stderr, true, None));
                    dirty = false;
                }
            }
        }
        Ok::<_, std::io::Error>(status.unwrap())
    };
    let wait_res = tokio::select! {
        res = tokio::time::timeout(Duration::from_millis(timeout_ms), run) => Some(res),
        _ = wait_until_cancelled(cancel_flag) => None,
    };
    if !matches!(wait_res, Some(Ok(Ok(_)))) {
        kill_pg(pid);
        let _ = child.wait().await;
    }
    let code = match &wait_res {
        Some(Ok(Ok(st))) => st.code(),
        _ => None,
    };
    let mut log = snapshot(&order, &mut stdout, &mut stderr, false, code);
    if code.is_none() {
        log.status = Some(match &wait_res {
            None => "cancelled",
            Some(Err(_)) => "timedOut",
            _ => "error",
        });
    }
    // Match test markers against the original output, but shorten diagnostics only after masking.
    let output = summarize_streams(stdout.make_contiguous(), stderr.make_contiguous());
    let tail = summarize_streams(log.stdout.as_bytes(), log.stderr.as_bytes());
    commands.record(log);
    commands.next += 1;
    let status = match wait_res {
        None => return CheckExecResult::Cancelled,
        Some(Ok(Ok(st))) => st,
        Some(Ok(Err(e))) => {
            return CheckExecResult::RuntimeError(WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::ProfileHookFailed,
                format!("failed waiting on verify check '{}': {e}", hook.id),
            ));
        }
        Some(Err(_)) => {
            return CheckExecResult::Failed {
                code: None,
                message: format!("verify check '{}' timed out after {timeout_ms}ms", hook.id),
                output: String::new(),
            };
        }
    };

    if status.success() {
        CheckExecResult::Passed(output)
    } else {
        let code = status.code().unwrap_or(-1);
        let msg = if tail.is_empty() {
            format!("verify check '{}' exited with code {code}", hook.id)
        } else {
            format!("verify check '{}' exited with code {code}: {tail}", hook.id)
        };
        CheckExecResult::Failed {
            code: status.code(),
            message: msg,
            output,
        }
    }
}

enum BlackboxResult {
    Passed(usize),
    Failed(Vec<String>),
    RuntimeError(Vec<WorkflowDiagnostic>),
    Cancelled,
}

async fn execute_blackbox_scenarios(
    req: &VerifyRequest<'_>,
    profile_name: &str,
    scenarios: &mut Vec<serde_json::Value>,
) -> BlackboxResult {
    let cfg_rel = req
        .manifest
        .config_rel_path
        .as_deref()
        .unwrap_or("spectl.config.yaml");
    let cfg_path = req.worktree_root.join(cfg_rel);
    let proj = match load_and_compile_project(&cfg_path) {
        Ok(p) => p,
        Err(diags) => {
            return BlackboxResult::RuntimeError(
                diags
                    .into_iter()
                    .map(|d| {
                        WorkflowDiagnostic::new(
                            WorkflowDiagnosticCode::ProfileHookFailed,
                            d.message,
                        )
                    })
                    .collect(),
            );
        }
    };

    let selected: Vec<&CompiledScenario> = match req.target {
        VerifyTarget::Shard {
            spec_ids,
            spec_tags,
            ..
        } => {
            if spec_ids.is_empty() && spec_tags.is_empty() {
                return BlackboxResult::Passed(0);
            }
            proj.scenarios
                .iter()
                .filter(|s| {
                    spec_ids.iter().any(|id| id == &s.metadata.id)
                        || spec_tags
                            .iter()
                            .any(|tag| s.metadata.tags.iter().any(|t| t == tag))
                })
                .collect()
        }
        VerifyTarget::IntegratedAll { .. } => proj.scenarios.iter().collect(),
    };

    if selected.is_empty() {
        return BlackboxResult::Passed(0);
    }

    let mut resolved =
        match resolve_profile_for_scenarios(&proj.config, profile_name, &selected, |var| {
            req.shard_env
                .get(var)
                .cloned()
                .or_else(|| std::env::var(var).ok())
        }) {
            Ok(rp) => rp,
            Err(diags) => {
                return BlackboxResult::RuntimeError(
                    diags
                        .into_iter()
                        .map(|d| {
                            WorkflowDiagnostic::new(
                                WorkflowDiagnosticCode::ProfileHookFailed,
                                d.message,
                            )
                        })
                        .collect(),
                );
            }
        };

    if let Ok(canon_wt) = fs::canonicalize(req.worktree_root) {
        resolved.root_dir = Some(canon_wt);
    }
    for (k, v) in req.shard_env {
        resolved.env.insert(k.clone(), v.clone());
        for svc in resolved.services.values_mut() {
            if let Some(ref mut scr) = svc.script {
                scr.env.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
    }

    let opts = RunOptions {
        show_values: false,
        force_redact_values: false,
        require_all_pass: !req.stage.allow_known_failures,
        capture_projections: false,
        jobs: 1,
        cancel_flag: Arc::clone(req.cancel_flag),
    };

    let report = run_suite(
        &selected,
        &resolved,
        &proj.config.defaults,
        &proj.ledger,
        Some(proj.config.config_digest.clone()),
        &opts,
    )
    .await;

    scenarios.extend(
        report
            .scenarios
            .iter()
            .map(|sc| serde_json::json!({ "specId": sc.spec_id, "status": sc.status })),
    );
    match report.exit_code {
        0 => BlackboxResult::Passed(selected.len()),
        130 => BlackboxResult::Cancelled,
        1 => {
            let mut failures = Vec::new();
            for sc in &report.scenarios {
                if matches!(
                    sc.status,
                    GateScenarioStatus::Fail | GateScenarioStatus::Xpass
                ) {
                    let mut reason = format!(
                        "scenario '{}' ended with status {}",
                        sc.spec_id,
                        sc.status.as_str()
                    );
                    for step in sc.steps.iter().flatten() {
                        for assertion in step.assertions.iter().filter(|a| a.status == "FAIL") {
                            reason.push_str(&format!(
                                ", step '{}' assertion '{}' failed on {} '{}'",
                                step.id,
                                assertion.id,
                                assertion.region.as_deref().unwrap_or("body"),
                                assertion.path.as_deref().unwrap_or("")
                            ));
                        }
                    }
                    failures.push(reason);
                }
            }
            if failures.is_empty() {
                for d in &report.diagnostics {
                    failures.push(format!("[{}] {}", d.code, d.message));
                }
            }
            BlackboxResult::Failed(failures)
        }
        _ => {
            let diags = report
                .diagnostics
                .into_iter()
                .map(|d| {
                    let wf_code = match d.code {
                        DiagnosticCode::ServiceStartFailed => {
                            WorkflowDiagnosticCode::ServiceStartFailed
                        }
                        _ => WorkflowDiagnosticCode::ProfileHookFailed,
                    };
                    WorkflowDiagnostic::new(wf_code, d.message)
                })
                .collect();
            BlackboxResult::RuntimeError(diags)
        }
    }
}

pub(crate) fn build_toolchain_env() -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    for key in TOOLCHAIN_ENV_ALLOWLIST {
        if let Ok(val) = std::env::var(key)
            && !val.is_empty()
            && !val.contains('\0')
        {
            env.insert((*key).to_string(), val);
        }
    }
    env
}

pub(crate) fn kill_pg(child_pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = child_pid
        && let Ok(pgid) = libc::pid_t::try_from(pid)
    {
        unsafe {
            let _ = libc::killpg(pgid, libc::SIGKILL);
        }
    }
}

pub(crate) async fn drain_bounded(pipe_opt: Option<impl tokio::io::AsyncRead + Unpin>) -> Vec<u8> {
    let Some(mut reader) = pipe_opt else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    let _ = (&mut reader)
        .take(MAX_EVIDENCE_VALUE_BYTES as u64)
        .read_to_end(&mut buf)
        .await;
    let _ = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await;
    buf
}

pub(crate) async fn wait_until_cancelled(cancel_flag: &AtomicBool) {
    while !cancel_flag.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn append_tail(tail: &mut VecDeque<u8>, bytes: &[u8], window: usize) -> bool {
    tail.extend(bytes);
    tail.drain(..tail.len().saturating_sub(window));
    !bytes.is_empty()
}

fn summarize_streams(stdout_bytes: &[u8], stderr_bytes: &[u8]) -> String {
    // Cargo writes test assertions to stdout and build diagnostics to stderr.
    fn diagnostic(bytes: &[u8]) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(MAX_EVIDENCE_VALUE_BYTES)..])
    }
    let stdout = diagnostic(stdout_bytes);
    let stderr = diagnostic(stderr_bytes);
    match (stdout.trim(), stderr.trim()) {
        ("", err) => err.to_string(),
        (out, "") => out.to_string(),
        (out, err) => format!("stdout:\n{out}\nstderr:\n{err}"),
    }
}

fn clean_transient_untracked(worktree_root: &Path, pre_untracked: &BTreeSet<String>) {
    let Ok(post_untracked) = list_untracked_files(worktree_root) else {
        return;
    };
    for rel in post_untracked.difference(pre_untracked) {
        let full = worktree_root.join(rel);
        let _ = fs::remove_file(&full);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_check_keeps_both_output_tails() {
        let root = tempfile::tempdir().unwrap();
        let hook = ProfileHookConfig {
            id: "unit".into(),
            script: ConfigScriptConfig {
                shell: ScriptShell::Sh,
                working_dir: None,
                env: BTreeMap::new(),
                run: r#"printf 'early stdout%10000sassertion failed\n' x
                        printf 'early stderr%10000stest failed\n' x >&2
                        exit 101"#
                    .into(),
            },
            timeout: None,
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let mut logs = CommandLog::default();
        let result = run_single_check(
            &hook,
            root.path(),
            &BTreeMap::new(),
            &cancel,
            CommandPhase::Check,
            &mut logs,
        )
        .await;
        let CheckExecResult::Failed { message, .. } = result else {
            panic!("expected a failed check");
        };
        assert!(message.contains("exited with code 101"));
        assert!(message.contains("assertion failed"));
        assert!(message.contains("test failed"));
        assert!(!message.contains("early"));
        let entries = logs.entries.lock().unwrap();
        assert!(entries[&0].stdout.starts_with("early stdout"));
        assert!(entries[&0].stderr.starts_with("early stderr"));
        assert_eq!(entries[&0].exit_code, Some(101));
    }

    #[tokio::test]
    async fn command_streams_mask_secrets_even_at_the_truncation_boundary() {
        let root = tempfile::tempdir().unwrap();
        let mut hook = bash_check(
            "unit",
            r#"printf '%s%1048568s' "$TOKEN" done
                                             echo "$TOKEN" >&2"#,
        );
        hook.script.env.insert(
            "TOKEN".into(),
            StringOrEnv::Literal("private-credential".into()),
        );
        let mut logs = CommandLog::default();
        let result = run_single_check(
            &hook,
            root.path(),
            &BTreeMap::new(),
            &Arc::new(AtomicBool::new(false)),
            CommandPhase::Check,
            &mut logs,
        )
        .await;
        assert!(matches!(result, CheckExecResult::Passed(_)));
        let entries = logs.entries.lock().unwrap();
        assert!(entries[&0].stdout_truncated);
        assert!(entries[&0].stdout.ends_with("done"));
        assert!(!entries[&0].stdout.contains("dential"));
        assert!(entries[&0].output_truncated);
        assert!(!entries[&0].output.contains("dential"));
        assert!(!entries[&0].stderr_truncated);
        assert_eq!(entries[&0].stderr, "[masked-secret]\n");
    }

    #[tokio::test]
    async fn timed_out_check_keeps_partial_output() {
        let root = tempfile::tempdir().unwrap();
        let mut hook = bash_check("slow", "echo started; echo waiting >&2; sleep 10");
        hook.timeout = Some(500);
        let mut logs = CommandLog::default();
        let result = run_single_check(
            &hook,
            root.path(),
            &BTreeMap::new(),
            &Arc::new(AtomicBool::new(false)),
            CommandPhase::Check,
            &mut logs,
        )
        .await;
        assert!(matches!(result, CheckExecResult::Failed { code: None, .. }));
        let entries = logs.entries.lock().unwrap();
        assert_eq!(entries[&0].stdout, "started\n");
        assert_eq!(entries[&0].stderr, "waiting\n");
        assert_eq!(entries[&0].exit_code, None);
    }
}
