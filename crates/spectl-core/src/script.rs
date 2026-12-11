//! Isolated process-group script execution for Scenario steps, Profile lifecycle hooks,
//! and Profile-managed service daemons.

use crate::assertion::{Observation, extract_capture_value};
use crate::error::{Diagnostic, DiagnosticCode};
use crate::evidence::{
    MAX_EVIDENCE_VALUE_BYTES, StepEvidence, StepExecutionStatus, mask_secrets_and_controls,
};
use crate::loader::{read_bounded_file, resolve_contained_path};
use crate::model::{
    CompiledStep, ProjectDefaults, ResponseMode, ScriptPlan, ScriptShell, StringOrRef,
};
use crate::parser::{MAX_NESTING_DEPTH, parse_json_strict};
use crate::profile::{ResolvedProfile, ResolvedProfileHook, ResolvedScript, ResolvedService};
use crate::transport::{HttpTransport, RawHttpRequest};
use crate::value::SpecValue;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

pub(crate) struct ScriptExecContext<'a> {
    pub profile: &'a ResolvedProfile,
    pub defaults: &'a ProjectDefaults,
    pub effective_timeout: Duration,
    pub cancel_flag: &'a AtomicBool,
}

struct ProfileExecContext<'a> {
    profile: &'a ResolvedProfile,
    defaults: &'a ProjectDefaults,
    cancel_flag: &'a AtomicBool,
}

/// Active process-group handle for a profile-managed service daemon.
pub(crate) struct ManagedServiceGuard {
    pid: Option<u32>,
    child: Child,
    _tmp_dir: tempfile::TempDir,
    stdout_task: Option<JoinHandle<Vec<u8>>>,
    stderr_task: Option<JoinHandle<Vec<u8>>>,
}

impl Drop for ManagedServiceGuard {
    fn drop(&mut self) {
        kill_process_group(self.pid);
        if let Some(ref h) = self.stdout_task {
            h.abort();
        }
        if let Some(ref h) = self.stderr_task {
            h.abort();
        }
    }
}

struct ScriptFailure {
    exit_code: Option<i32>,
    duration: Option<u64>,
    code: DiagnosticCode,
    raw_message: String,
}

impl ScriptExecContext<'_> {
    fn fail_evidence(&self, step: &CompiledStep, failure: ScriptFailure) -> StepEvidence {
        let bounded = mask_and_bound_message(&failure.raw_message, &self.profile.secret_values);

        StepEvidence {
            id: step.id.clone(),
            phase: step.phase.as_str().to_string(),
            status: StepExecutionStatus::Error,
            http_status: None,
            exit_code: failure.exit_code,
            duration: failure.duration,
            code: Some(failure.code),
            message: Some(bounded),
            missing_variables: None,
            skip_reason: None,
            assertions: Vec::new(),
        }
    }
}

pub(crate) async fn execute_script_step(
    step: &CompiledStep,
    plan: &ScriptPlan,
    ctx: ScriptExecContext<'_>,
    variables: &mut BTreeMap<String, SpecValue>,
) -> StepEvidence {
    let working_dir = match resolve_script_working_dir(
        ctx.profile.root_dir.as_ref(),
        plan.working_dir.as_deref(),
        "script.workingDir",
    ) {
        Ok(dir) => dir,
        Err(raw_message) => {
            return ctx.fail_evidence(
                step,
                ScriptFailure {
                    exit_code: None,
                    duration: Some(0),
                    code: DiagnosticCode::ScriptFailed,
                    raw_message,
                },
            );
        }
    };

    let mut child_env = build_base_child_env(ctx.profile);

    for (k, sr) in &plan.env {
        let resolved_str = match sr {
            StringOrRef::Literal(s) => s.clone(),
            StringOrRef::Ref(var) => {
                let Some(val) = variables.get(var) else {
                    return ctx.fail_evidence(
                        step,
                        ScriptFailure {
                            exit_code: None,
                            duration: Some(0),
                            code: DiagnosticCode::InvalidResolvedInput,
                            raw_message: format!("referenced variable '{var}' is not bound"),
                        },
                    );
                };
                match val {
                    SpecValue::Null => {
                        return ctx.fail_evidence(
                            step,
                            ScriptFailure {
                                exit_code: None,
                                duration: Some(0),
                                code: DiagnosticCode::InvalidResolvedInput,
                                raw_message: format!(
                                    "script.env '{k}' reference '{var}' resolved to null"
                                ),
                            },
                        );
                    }
                    SpecValue::String(s) => s.clone(),
                    other => other.to_canonical_json(),
                }
            }
        };

        if resolved_str.contains('\0') {
            return ctx.fail_evidence(
                step,
                ScriptFailure {
                    exit_code: None,
                    duration: Some(0),
                    code: DiagnosticCode::InvalidResolvedInput,
                    raw_message: format!("resolved script.env '{k}' contains NUL bytes"),
                },
            );
        }
        child_env.insert(k.clone(), resolved_str);
    }

    let tmp_dir = match tempfile::tempdir() {
        Ok(d) => d,
        Err(e) => {
            return ctx.fail_evidence(
                step,
                ScriptFailure {
                    exit_code: None,
                    duration: Some(0),
                    code: DiagnosticCode::ScriptFailed,
                    raw_message: format!(
                        "failed to create temporary directory for script step: {e}"
                    ),
                },
            );
        }
    };

    let output_path = tmp_dir.path().join("output.json");
    if let Err(e) = File::create(&output_path) {
        return ctx.fail_evidence(
            step,
            ScriptFailure {
                exit_code: None,
                duration: Some(0),
                code: DiagnosticCode::ScriptFailed,
                raw_message: format!("failed to initialize '$SPECTL_OUTPUT' file: {e}"),
            },
        );
    }

    let script_path = match write_temp_script(tmp_dir.path(), plan.shell, &plan.run) {
        Ok(p) => p,
        Err(raw_message) => {
            return ctx.fail_evidence(
                step,
                ScriptFailure {
                    exit_code: None,
                    duration: Some(0),
                    code: DiagnosticCode::ScriptFailed,
                    raw_message,
                },
            );
        }
    };

    child_env.insert(
        "SPECTL_OUTPUT".to_string(),
        output_path.to_string_lossy().to_string(),
    );

    let mut cmd = build_shell_command(plan.shell, &script_path, &working_dir, &child_env);

    let step_start = Instant::now();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ctx.fail_evidence(
                step,
                ScriptFailure {
                    exit_code: None,
                    duration: Some(step_start.elapsed().as_millis() as u64),
                    code: DiagnosticCode::ScriptFailed,
                    raw_message: format!("failed to spawn '{}': {e}", plan.shell.as_str()),
                },
            );
        }
    };

    let child_pid = child.id();
    let (stdout_task, stderr_task) =
        spawn_stream_drainers(&mut child, ctx.defaults.max_response_bytes);

    enum WaitOutcome {
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let outcome = tokio::select! {
        res = child.wait() => WaitOutcome::Exited(res),
        _ = tokio::time::sleep(ctx.effective_timeout) => WaitOutcome::TimedOut,
        _ = wait_for_cancel(ctx.cancel_flag) => WaitOutcome::Cancelled,
    };

    // Always terminate any remaining processes in the child's process group so background
    // descendants cannot outlive the step or hold inherited stdout/stderr pipes open.
    kill_process_group(child_pid);

    let duration = step_start.elapsed().as_millis() as u64;

    let status = match outcome {
        WaitOutcome::TimedOut => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            return ctx.fail_evidence(
                step,
                ScriptFailure {
                    exit_code: None,
                    duration: Some(duration),
                    code: DiagnosticCode::Timeout,
                    raw_message: "script timed out and process group was killed".to_string(),
                },
            );
        }
        WaitOutcome::Cancelled => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            return ctx.fail_evidence(
                step,
                ScriptFailure {
                    exit_code: None,
                    duration: Some(duration),
                    code: DiagnosticCode::Cancelled,
                    raw_message: "execution interrupted by user".to_string(),
                },
            );
        }
        WaitOutcome::Exited(Err(e)) => {
            stdout_task.abort();
            stderr_task.abort();
            return ctx.fail_evidence(
                step,
                ScriptFailure {
                    exit_code: None,
                    duration: Some(duration),
                    code: DiagnosticCode::ScriptFailed,
                    raw_message: format!("failed while waiting for script process: {e}"),
                },
            );
        }
        WaitOutcome::Exited(Ok(st)) => st,
    };

    let stdout_bytes = stdout_task.await.unwrap_or_default();
    let stderr_bytes = stderr_task.await.unwrap_or_default();
    let exit_code = status_exit_code(status);

    if !status.success() {
        let (_, raw_msg) = format_exit_detail("script", status, &stdout_bytes, &stderr_bytes);
        return ctx.fail_evidence(
            step,
            ScriptFailure {
                exit_code,
                duration: Some(duration),
                code: DiagnosticCode::ScriptFailed,
                raw_message: raw_msg,
            },
        );
    }

    if !step.capture.is_empty() {
        let raw_output = match read_bounded_file(
            &output_path,
            "$SPECTL_OUTPUT",
            ctx.defaults.max_response_bytes,
        ) {
            Ok(b) => b,
            Err(diag) => {
                return ctx.fail_evidence(
                    step,
                    ScriptFailure {
                        exit_code,
                        duration: Some(duration),
                        code: DiagnosticCode::ScriptOutputInvalid,
                        raw_message: diag.message,
                    },
                );
            }
        };

        if raw_output.iter().all(u8::is_ascii_whitespace) {
            return ctx.fail_evidence(
                step,
                ScriptFailure {
                    exit_code,
                    duration: Some(duration),
                    code: DiagnosticCode::ScriptOutputInvalid,
                    raw_message: "script step declares 'capture', but '$SPECTL_OUTPUT' is empty"
                        .to_string(),
                },
            );
        }

        let parsed_val = match parse_json_strict(
            &raw_output,
            ctx.defaults.max_response_bytes,
            MAX_NESTING_DEPTH,
        ) {
            Ok(v) => v,
            Err(pe) => {
                return ctx.fail_evidence(
                    step,
                    ScriptFailure {
                        exit_code,
                        duration: Some(duration),
                        code: DiagnosticCode::ScriptOutputInvalid,
                        raw_message: format!("invalid JSON in '$SPECTL_OUTPUT': {}", pe.message),
                    },
                );
            }
        };

        let obs = Observation {
            status: 200,
            headers: BTreeMap::new(),
            body_kind: ResponseMode::Json,
            body: parsed_val,
            duration,
        };

        for (var_name, cap_src) in &step.capture {
            match extract_capture_value(&obs, cap_src) {
                Ok(Some(captured_val)) => {
                    variables.insert(var_name.clone(), captured_val);
                }
                Ok(None) => {
                    return ctx.fail_evidence(
                        step,
                        ScriptFailure {
                            exit_code,
                            duration: Some(duration),
                            code: DiagnosticCode::CaptureMissing,
                            raw_message: format!(
                                "capture variable '{var_name}' ({}) resolved to missing value in '$SPECTL_OUTPUT'",
                                cap_src.display_target()
                            ),
                        },
                    );
                }
                Err(msg) => {
                    return ctx.fail_evidence(
                        step,
                        ScriptFailure {
                            exit_code,
                            duration: Some(duration),
                            code: DiagnosticCode::CaptureMissing,
                            raw_message: msg,
                        },
                    );
                }
            }
        }
    }

    StepEvidence {
        id: step.id.clone(),
        phase: step.phase.as_str().to_string(),
        status: StepExecutionStatus::Pass,
        http_status: None,
        exit_code,
        duration: Some(duration),
        code: None,
        message: None,
        missing_variables: None,
        skip_reason: None,
        assertions: Vec::new(),
    }
}

/// Execute `profiles.<profile>.setup[*]` one-shot scripts sequentially (fail-fast).
pub(crate) async fn run_profile_setup(
    profile: &ResolvedProfile,
    defaults: &ProjectDefaults,
    cancel_flag: &AtomicBool,
) -> Result<(), Diagnostic> {
    let ctx = ProfileExecContext {
        profile,
        defaults,
        cancel_flag,
    };
    for hook in &profile.setup {
        execute_profile_hook(hook, "setup", &ctx).await?;
    }
    Ok(())
}

/// Execute `profiles.<profile>.teardown[*]` one-shot scripts best-effort with an independent uncancelled budget.
pub(crate) async fn run_profile_teardown(
    profile: &ResolvedProfile,
    defaults: &ProjectDefaults,
) -> Vec<Diagnostic> {
    let uncancelled = AtomicBool::new(false);
    let ctx = ProfileExecContext {
        profile,
        defaults,
        cancel_flag: &uncancelled,
    };
    let mut diags = Vec::new();
    for hook in &profile.teardown {
        if let Err(diag) = execute_profile_hook(hook, "teardown", &ctx).await {
            diags.push(diag);
        }
    }
    diags
}

/// Start or reuse all managed service daemons in `profile.services`, polling until ready.
/// On failure, returns `(already_started_guards, diagnostic)` so callers can tear down in reverse order.
pub(crate) async fn start_managed_services(
    profile: &ResolvedProfile,
    defaults: &ProjectDefaults,
    cancel_flag: &AtomicBool,
) -> Result<Vec<ManagedServiceGuard>, (Vec<ManagedServiceGuard>, Diagnostic)> {
    let ctx = ProfileExecContext {
        profile,
        defaults,
        cancel_flag,
    };

    let needs_http_probe = profile
        .services
        .values()
        .any(|s| s.script.is_some() && s.ready.path.is_some());

    let probe_transport = if needs_http_probe {
        match HttpTransport::new_isolated() {
            Ok(t) => Some(t),
            Err(te) => {
                let msg = mask_and_bound_message(
                    &format!(
                        "failed to initialize readiness HTTP client for profile '{}': {}",
                        profile.name, te.message
                    ),
                    &profile.secret_values,
                );
                return Err((
                    Vec::new(),
                    Diagnostic::new(DiagnosticCode::ServiceStartFailed, msg),
                ));
            }
        }
    } else {
        None
    };

    let mut guards = Vec::new();
    for (svc_name, svc) in &profile.services {
        let Some(ref scr) = svc.script else {
            continue;
        };

        if cancel_flag.load(Ordering::SeqCst) {
            return Err((
                guards,
                Diagnostic::new(
                    DiagnosticCode::Cancelled,
                    format!(
                        "startup of service '{svc_name}' in profile '{}' cancelled by signal",
                        profile.name
                    ),
                ),
            ));
        }

        let endpoint_display = format_endpoint(&svc.base_url);
        if svc.reuse_existing {
            let pre_timeout = Duration::from_millis(2_000.min(svc.ready.timeout));
            if probe_service_ready(svc, probe_transport.as_ref(), pre_timeout, defaults).await {
                continue;
            }
        } else if probe_tcp_open(&svc.base_url, Duration::from_millis(300)).await {
            return Err((
                guards,
                Diagnostic::new(
                    DiagnosticCode::ServiceStartFailed,
                    format!(
                        "service '{svc_name}' in profile '{}' cannot start because {endpoint_display} is already accepting connections (set 'reuseExisting: true' to reuse an external server)",
                        profile.name
                    ),
                ),
            ));
        }

        let mut guard = match spawn_resolved_daemon(svc_name, scr, &ctx) {
            Ok(g) => g,
            Err(diag) => return Err((guards, diag)),
        };

        if let Err(diag) =
            wait_service_ready(svc_name, svc, &mut guard, (&ctx, probe_transport.as_ref())).await
        {
            terminate_and_reap_guard(&mut guard).await;
            return Err((guards, diag));
        }

        guards.push(guard);
    }

    Ok(guards)
}

/// Terminate all managed service process groups in reverse startup order (`SIGKILL` + reap).
pub(crate) async fn stop_managed_services(mut guards: Vec<ManagedServiceGuard>) {
    while let Some(mut guard) = guards.pop() {
        terminate_and_reap_guard(&mut guard).await;
    }
}

/// Execute a `SCRIPT` side-effect probe with `SPECTL_EFFECT_PARAMS` and parse its `$SPECTL_OUTPUT` JSON.
pub(crate) async fn execute_effect_script_probe(
    effect_name: &str,
    scr: &ResolvedScript,
    params_json: &str,
    env: (&ResolvedProfile, &ProjectDefaults, Duration, &AtomicBool),
) -> Result<SpecValue, (DiagnosticCode, String)> {
    let (profile, defaults, effective_timeout, cancel_flag) = env;
    if cancel_flag.load(Ordering::SeqCst) {
        return Err((
            DiagnosticCode::Cancelled,
            "execution cancelled by signal".to_string(),
        ));
    }
    if effective_timeout.is_zero() {
        return Err((
            DiagnosticCode::Timeout,
            format!("phase deadline expired before effect '{effect_name}' script execution"),
        ));
    }

    let field_label = format!(
        "profiles.{}.effects.{effect_name}.script.workingDir",
        profile.name
    );
    let working_dir = resolve_script_working_dir(
        profile.root_dir.as_ref(),
        scr.working_dir.as_deref(),
        &field_label,
    )
    .map_err(|raw| {
        (
            DiagnosticCode::EffectFailed,
            mask_and_bound_message(
                &format!("effect '{effect_name}': {raw}"),
                &profile.secret_values,
            ),
        )
    })?;

    let mut child_env = build_base_child_env(profile);
    for (k, v) in &scr.env {
        child_env.insert(k.clone(), v.clone());
    }

    let tmp_dir = tempfile::tempdir().map_err(|e| {
        (
            DiagnosticCode::EffectFailed,
            mask_and_bound_message(
                &format!("effect '{effect_name}': failed to create temporary directory: {e}"),
                &profile.secret_values,
            ),
        )
    })?;

    let output_path = tmp_dir.path().join("output.json");
    File::create(&output_path).map_err(|e| {
        (
            DiagnosticCode::EffectFailed,
            mask_and_bound_message(
                &format!("effect '{effect_name}': failed to initialize '$SPECTL_OUTPUT': {e}"),
                &profile.secret_values,
            ),
        )
    })?;

    let script_path = write_temp_script(tmp_dir.path(), scr.shell, &scr.run).map_err(|raw| {
        (
            DiagnosticCode::EffectFailed,
            mask_and_bound_message(
                &format!("effect '{effect_name}': {raw}"),
                &profile.secret_values,
            ),
        )
    })?;

    child_env.insert("SPECTL_EFFECT_PARAMS".to_string(), params_json.to_string());
    child_env.insert(
        "SPECTL_OUTPUT".to_string(),
        output_path.to_string_lossy().to_string(),
    );

    let mut cmd = build_shell_command(scr.shell, &script_path, &working_dir, &child_env);
    let mut child = cmd.spawn().map_err(|e| {
        (
            DiagnosticCode::EffectFailed,
            mask_and_bound_message(
                &format!(
                    "effect '{effect_name}': failed to spawn '{}': {e}",
                    scr.shell.as_str()
                ),
                &profile.secret_values,
            ),
        )
    })?;

    let child_pid = child.id();
    let (stdout_task, stderr_task) = spawn_stream_drainers(&mut child, defaults.max_response_bytes);

    enum ProbeWait {
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let outcome = tokio::select! {
        res = child.wait() => ProbeWait::Exited(res),
        _ = tokio::time::sleep(effective_timeout) => ProbeWait::TimedOut,
        _ = wait_for_cancel(cancel_flag) => ProbeWait::Cancelled,
    };

    kill_process_group(child_pid);

    let status = match outcome {
        ProbeWait::TimedOut => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            return Err((
                DiagnosticCode::EffectFailed,
                format!(
                    "effect '{effect_name}' script timed out after {} ms",
                    effective_timeout.as_millis()
                ),
            ));
        }
        ProbeWait::Cancelled => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            return Err((
                DiagnosticCode::Cancelled,
                "execution interrupted by user".to_string(),
            ));
        }
        ProbeWait::Exited(Err(e)) => {
            stdout_task.abort();
            stderr_task.abort();
            return Err((
                DiagnosticCode::EffectFailed,
                mask_and_bound_message(
                    &format!("effect '{effect_name}' failed while waiting for script: {e}"),
                    &profile.secret_values,
                ),
            ));
        }
        ProbeWait::Exited(Ok(st)) => st,
    };

    let stdout_bytes = stdout_task.await.unwrap_or_default();
    let stderr_bytes = stderr_task.await.unwrap_or_default();

    if !status.success() {
        let label = format!("effect '{effect_name}' script");
        let (_, raw_msg) = format_exit_detail(&label, status, &stdout_bytes, &stderr_bytes);
        return Err((
            DiagnosticCode::EffectFailed,
            mask_and_bound_message(&raw_msg, &profile.secret_values),
        ));
    }

    let raw_output = read_bounded_file(&output_path, "$SPECTL_OUTPUT", defaults.max_response_bytes)
        .map_err(|d| {
            (
                DiagnosticCode::EffectFailed,
                mask_and_bound_message(
                    &format!("effect '{effect_name}': {}", d.message),
                    &profile.secret_values,
                ),
            )
        })?;

    if raw_output.iter().all(u8::is_ascii_whitespace) {
        return Err((
            DiagnosticCode::EffectFailed,
            format!("effect '{effect_name}' script produced empty '$SPECTL_OUTPUT'"),
        ));
    }

    parse_json_strict(&raw_output, defaults.max_response_bytes, MAX_NESTING_DEPTH).map_err(|pe| {
        (
            DiagnosticCode::EffectFailed,
            mask_and_bound_message(
                &format!(
                    "effect '{effect_name}' invalid JSON in '$SPECTL_OUTPUT': {}",
                    pe.message
                ),
                &profile.secret_values,
            ),
        )
    })
}

async fn execute_profile_hook(
    hook: &ResolvedProfileHook,
    phase_label: &str,
    ctx: &ProfileExecContext<'_>,
) -> Result<(), Diagnostic> {
    if ctx.cancel_flag.load(Ordering::SeqCst) {
        return Err(Diagnostic::new(
            DiagnosticCode::Cancelled,
            format!(
                "profile '{}' {phase_label} '{}' cancelled by signal",
                ctx.profile.name, hook.id
            ),
        )
        .with_step(&hook.id));
    }

    let field_label = format!(
        "profiles.{}.{phase_label}.script.workingDir",
        ctx.profile.name
    );
    let working_dir = resolve_script_working_dir(
        ctx.profile.root_dir.as_ref(),
        hook.script.working_dir.as_deref(),
        &field_label,
    )
    .map_err(|raw| {
        profile_hook_diag(
            DiagnosticCode::ProfileHookFailed,
            &hook.id,
            &format!(
                "profile '{}' {phase_label} '{}': {raw}",
                ctx.profile.name, hook.id
            ),
            &ctx.profile.secret_values,
        )
    })?;

    let mut child_env = build_base_child_env(ctx.profile);
    for (k, v) in &hook.script.env {
        child_env.insert(k.clone(), v.clone());
    }

    let tmp_dir = tempfile::tempdir().map_err(|e| {
        profile_hook_diag(
            DiagnosticCode::ProfileHookFailed,
            &hook.id,
            &format!(
                "profile '{}' {phase_label} '{}': failed to create temporary directory: {e}",
                ctx.profile.name, hook.id
            ),
            &ctx.profile.secret_values,
        )
    })?;

    let script_path = write_temp_script(tmp_dir.path(), hook.script.shell, &hook.script.run)
        .map_err(|raw| {
            profile_hook_diag(
                DiagnosticCode::ProfileHookFailed,
                &hook.id,
                &format!(
                    "profile '{}' {phase_label} '{}': {raw}",
                    ctx.profile.name, hook.id
                ),
                &ctx.profile.secret_values,
            )
        })?;

    let mut cmd = build_shell_command(hook.script.shell, &script_path, &working_dir, &child_env);
    let mut child = cmd.spawn().map_err(|e| {
        profile_hook_diag(
            DiagnosticCode::ProfileHookFailed,
            &hook.id,
            &format!(
                "profile '{}' {phase_label} '{}': failed to spawn '{}': {e}",
                ctx.profile.name,
                hook.id,
                hook.script.shell.as_str()
            ),
            &ctx.profile.secret_values,
        )
    })?;

    let child_pid = child.id();
    let (stdout_task, stderr_task) =
        spawn_stream_drainers(&mut child, ctx.defaults.max_response_bytes);
    let timeout = Duration::from_millis(hook.timeout.unwrap_or(ctx.defaults.step_timeout));

    enum HookOutcome {
        Exited(std::io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let outcome = tokio::select! {
        res = child.wait() => HookOutcome::Exited(res),
        _ = tokio::time::sleep(timeout) => HookOutcome::TimedOut,
        _ = wait_for_cancel(ctx.cancel_flag) => HookOutcome::Cancelled,
    };

    kill_process_group(child_pid);

    let status = match outcome {
        HookOutcome::TimedOut => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            let stdout_bytes = collect_stream_with_grace(stdout_task).await;
            let stderr_bytes = collect_stream_with_grace(stderr_task).await;
            let tail = extract_output_tail(&stdout_bytes, &stderr_bytes);
            let raw_msg = if tail.is_empty() {
                format!(
                    "profile '{}' {phase_label} '{}' timed out after {} ms",
                    ctx.profile.name,
                    hook.id,
                    timeout.as_millis()
                )
            } else {
                format!(
                    "profile '{}' {phase_label} '{}' timed out after {} ms: {tail}",
                    ctx.profile.name,
                    hook.id,
                    timeout.as_millis()
                )
            };
            return Err(profile_hook_diag(
                DiagnosticCode::ProfileHookFailed,
                &hook.id,
                &raw_msg,
                &ctx.profile.secret_values,
            ));
        }
        HookOutcome::Cancelled => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            return Err(profile_hook_diag(
                DiagnosticCode::Cancelled,
                &hook.id,
                &format!(
                    "profile '{}' {phase_label} '{}' interrupted by user",
                    ctx.profile.name, hook.id
                ),
                &ctx.profile.secret_values,
            ));
        }
        HookOutcome::Exited(Err(e)) => {
            stdout_task.abort();
            stderr_task.abort();
            return Err(profile_hook_diag(
                DiagnosticCode::ProfileHookFailed,
                &hook.id,
                &format!(
                    "profile '{}' {phase_label} '{}' failed while waiting for process: {e}",
                    ctx.profile.name, hook.id
                ),
                &ctx.profile.secret_values,
            ));
        }
        HookOutcome::Exited(Ok(st)) => st,
    };

    let stdout_bytes = stdout_task.await.unwrap_or_default();
    let stderr_bytes = stderr_task.await.unwrap_or_default();

    if !status.success() {
        let label = format!("profile '{}' {phase_label} '{}'", ctx.profile.name, hook.id);
        let (_, raw_msg) = format_exit_detail(&label, status, &stdout_bytes, &stderr_bytes);
        return Err(profile_hook_diag(
            DiagnosticCode::ProfileHookFailed,
            &hook.id,
            &raw_msg,
            &ctx.profile.secret_values,
        ));
    }

    Ok(())
}

fn spawn_resolved_daemon(
    svc_name: &str,
    scr: &ResolvedScript,
    ctx: &ProfileExecContext<'_>,
) -> Result<ManagedServiceGuard, Diagnostic> {
    let field_label = format!(
        "profiles.{}.services.{svc_name}.script.workingDir",
        ctx.profile.name
    );
    let working_dir = resolve_script_working_dir(
        ctx.profile.root_dir.as_ref(),
        scr.working_dir.as_deref(),
        &field_label,
    )
    .map_err(|raw| {
        Diagnostic::new(
            DiagnosticCode::ServiceStartFailed,
            mask_and_bound_message(
                &format!(
                    "service '{svc_name}' in profile '{}': {raw}",
                    ctx.profile.name
                ),
                &ctx.profile.secret_values,
            ),
        )
    })?;

    let mut child_env = build_base_child_env(ctx.profile);
    for (k, v) in &scr.env {
        child_env.insert(k.clone(), v.clone());
    }

    let tmp_dir = tempfile::tempdir().map_err(|e| {
        Diagnostic::new(
            DiagnosticCode::ServiceStartFailed,
            mask_and_bound_message(
                &format!(
                    "service '{svc_name}' in profile '{}': failed to create temporary directory: {e}",
                    ctx.profile.name
                ),
                &ctx.profile.secret_values,
            ),
        )
    })?;

    let script_path = write_temp_script(tmp_dir.path(), scr.shell, &scr.run).map_err(|raw| {
        Diagnostic::new(
            DiagnosticCode::ServiceStartFailed,
            mask_and_bound_message(
                &format!(
                    "service '{svc_name}' in profile '{}': {raw}",
                    ctx.profile.name
                ),
                &ctx.profile.secret_values,
            ),
        )
    })?;

    let mut cmd = build_shell_command(scr.shell, &script_path, &working_dir, &child_env);
    let mut child = cmd.spawn().map_err(|e| {
        Diagnostic::new(
            DiagnosticCode::ServiceStartFailed,
            mask_and_bound_message(
                &format!(
                    "service '{svc_name}' in profile '{}': failed to spawn '{}': {e}",
                    ctx.profile.name,
                    scr.shell.as_str()
                ),
                &ctx.profile.secret_values,
            ),
        )
    })?;

    let pid = child.id();
    let (stdout_task, stderr_task) =
        spawn_stream_drainers(&mut child, ctx.defaults.max_response_bytes);

    Ok(ManagedServiceGuard {
        pid,
        child,
        _tmp_dir: tmp_dir,
        stdout_task: Some(stdout_task),
        stderr_task: Some(stderr_task),
    })
}

async fn wait_service_ready(
    svc_name: &str,
    svc: &ResolvedService,
    guard: &mut ManagedServiceGuard,
    env: (&ProfileExecContext<'_>, Option<&HttpTransport>),
) -> Result<(), Diagnostic> {
    let (ctx, probe_transport) = env;
    let deadline = Instant::now() + Duration::from_millis(svc.ready.timeout);

    loop {
        if ctx.cancel_flag.load(Ordering::SeqCst) {
            return Err(Diagnostic::new(
                DiagnosticCode::Cancelled,
                format!(
                    "startup of service '{svc_name}' in profile '{}' interrupted by user",
                    ctx.profile.name
                ),
            ));
        }

        match guard.child.try_wait() {
            Ok(Some(status)) => {
                return Err(build_premature_exit_diag(svc_name, status, guard, ctx).await);
            }
            Ok(None) => {}
            Err(e) => {
                return Err(Diagnostic::new(
                    DiagnosticCode::ServiceStartFailed,
                    mask_and_bound_message(
                        &format!(
                            "service '{svc_name}' in profile '{}' failed while polling process state: {e}",
                            ctx.profile.name
                        ),
                        &ctx.profile.secret_values,
                    ),
                ));
            }
        }

        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if remaining.is_zero() {
            break;
        }

        let attempt_timeout = remaining.min(Duration::from_millis(2_000));
        let ready = tokio::select! {
            r = probe_service_ready(svc, probe_transport, attempt_timeout, ctx.defaults) => r,
            _ = wait_for_cancel(ctx.cancel_flag) => {
                return Err(Diagnostic::new(
                    DiagnosticCode::Cancelled,
                    format!(
                        "startup of service '{svc_name}' in profile '{}' interrupted by user",
                        ctx.profile.name
                    ),
                ));
            }
        };

        if ready {
            if let Ok(Some(status)) = guard.child.try_wait() {
                return Err(build_premature_exit_diag(svc_name, status, guard, ctx).await);
            }
            return Ok(());
        }

        let Some(after_rem) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if after_rem.is_zero() {
            break;
        }
        let sleep_dur = Duration::from_millis(svc.ready.interval).min(after_rem);

        tokio::select! {
            wait_res = guard.child.wait() => {
                return match wait_res {
                    Ok(status) => Err(build_premature_exit_diag(svc_name, status, guard, ctx).await),
                    Err(e) => Err(Diagnostic::new(
                        DiagnosticCode::ServiceStartFailed,
                        mask_and_bound_message(
                            &format!(
                                "service '{svc_name}' in profile '{}' failed while waiting for daemon process: {e}",
                                ctx.profile.name
                            ),
                            &ctx.profile.secret_values,
                        ),
                    )),
                };
            }
            _ = tokio::time::sleep(sleep_dur) => {}
            _ = wait_for_cancel(ctx.cancel_flag) => {
                return Err(Diagnostic::new(
                    DiagnosticCode::Cancelled,
                    format!(
                        "startup of service '{svc_name}' in profile '{}' interrupted by user",
                        ctx.profile.name
                    ),
                ));
            }
        }
    }

    let (stdout_bytes, stderr_bytes) = kill_and_collect_guard_output(guard).await;
    let tail = extract_output_tail(&stdout_bytes, &stderr_bytes);
    let raw_msg = if tail.is_empty() {
        format!(
            "service '{svc_name}' in profile '{}' did not become ready at {} within {} ms",
            ctx.profile.name,
            format_endpoint(&svc.base_url),
            svc.ready.timeout
        )
    } else {
        format!(
            "service '{svc_name}' in profile '{}' did not become ready at {} within {} ms: {tail}",
            ctx.profile.name,
            format_endpoint(&svc.base_url),
            svc.ready.timeout
        )
    };
    Err(Diagnostic::new(
        DiagnosticCode::ServiceStartFailed,
        mask_and_bound_message(&raw_msg, &ctx.profile.secret_values),
    ))
}

async fn build_premature_exit_diag(
    svc_name: &str,
    status: std::process::ExitStatus,
    guard: &mut ManagedServiceGuard,
    ctx: &ProfileExecContext<'_>,
) -> Diagnostic {
    let (stdout_bytes, stderr_bytes) = kill_and_collect_guard_output(guard).await;
    let label = format!(
        "service '{svc_name}' in profile '{}' exited before becoming ready",
        ctx.profile.name
    );
    let (code_opt, detail_msg) = if status.success() {
        let tail = extract_output_tail(&stdout_bytes, &stderr_bytes);
        let msg = if tail.is_empty() {
            format!("{label} (code 0; daemon scripts must stay running in the foreground)")
        } else {
            format!("{label} (code 0; daemon scripts must stay running in the foreground): {tail}")
        };
        (Some(0), msg)
    } else {
        let prefix = format!("service '{svc_name}' in profile '{}'", ctx.profile.name);
        format_exit_detail(&prefix, status, &stdout_bytes, &stderr_bytes)
    };
    let _ = code_opt;
    Diagnostic::new(
        DiagnosticCode::ServiceStartFailed,
        mask_and_bound_message(&detail_msg, &ctx.profile.secret_values),
    )
}

async fn kill_and_collect_guard_output(guard: &mut ManagedServiceGuard) -> (Vec<u8>, Vec<u8>) {
    kill_process_group(guard.pid);
    let _ = guard.child.kill().await;
    let _ = guard.child.wait().await;
    guard.pid = None;

    let stdout_bytes = match guard.stdout_task.take() {
        Some(h) => collect_stream_with_grace(h).await,
        None => Vec::new(),
    };
    let stderr_bytes = match guard.stderr_task.take() {
        Some(h) => collect_stream_with_grace(h).await,
        None => Vec::new(),
    };
    (stdout_bytes, stderr_bytes)
}

async fn terminate_and_reap_guard(guard: &mut ManagedServiceGuard) {
    kill_process_group(guard.pid);
    let _ = guard.child.kill().await;
    let _ = guard.child.wait().await;
    if let Some(h) = guard.stdout_task.take() {
        h.abort();
    }
    if let Some(h) = guard.stderr_task.take() {
        h.abort();
    }
    guard.pid = None;
}

async fn collect_stream_with_grace(mut handle: JoinHandle<Vec<u8>>) -> Vec<u8> {
    match tokio::time::timeout(Duration::from_millis(200), &mut handle).await {
        Ok(Ok(bytes)) => bytes,
        _ => {
            handle.abort();
            Vec::new()
        }
    }
}

async fn probe_service_ready(
    svc: &ResolvedService,
    transport: Option<&HttpTransport>,
    timeout: Duration,
    defaults: &ProjectDefaults,
) -> bool {
    if timeout.is_zero() {
        return false;
    }
    match svc.ready.path {
        None => probe_tcp_open(&svc.base_url, timeout).await,
        Some(ref segments) => {
            let Some(http_client) = transport else {
                return false;
            };
            let Ok(url) = build_ready_url(&svc.base_url, segments) else {
                return false;
            };
            let req = RawHttpRequest {
                method: http::Method::GET,
                url,
                headers: BTreeMap::new(),
                body: None,
            };
            match http_client
                .send_bounded(
                    req,
                    timeout,
                    defaults.max_request_bytes,
                    defaults.max_response_bytes,
                )
                .await
            {
                Ok(resp) => svc.ready.expected_status.contains(&resp.status),
                Err(_) => false,
            }
        }
    }
}

async fn probe_tcp_open(base_url: &url::Url, timeout: Duration) -> bool {
    if timeout.is_zero() {
        return false;
    }
    let Some(port) = base_url.port_or_known_default() else {
        return false;
    };
    let connect_res = match base_url.host() {
        Some(url::Host::Ipv4(ip)) => {
            tokio::time::timeout(timeout, TcpStream::connect((ip, port))).await
        }
        Some(url::Host::Ipv6(ip)) => {
            tokio::time::timeout(timeout, TcpStream::connect((ip, port))).await
        }
        Some(url::Host::Domain(domain)) => {
            tokio::time::timeout(timeout, TcpStream::connect((domain, port))).await
        }
        None => return false,
    };
    matches!(connect_res, Ok(Ok(_)))
}

fn build_ready_url(base_url: &url::Url, segments: &[String]) -> Result<url::Url, String> {
    let mut url = base_url.clone();
    {
        let mut path_mut = url
            .path_segments_mut()
            .map_err(|()| "service baseUrl cannot be extended with path segments".to_string())?;
        path_mut.pop_if_empty();
        for seg in segments {
            path_mut.push(seg);
        }
    }
    Ok(url)
}

fn format_endpoint(base_url: &url::Url) -> String {
    let host = base_url.host_str().unwrap_or("<unknown>");
    match base_url.port_or_known_default() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

fn profile_hook_diag(
    code: DiagnosticCode,
    hook_id: &str,
    raw_message: &str,
    secret_values: &[String],
) -> Diagnostic {
    Diagnostic::new(code, mask_and_bound_message(raw_message, secret_values)).with_step(hook_id)
}

fn mask_and_bound_message(raw_message: &str, secret_values: &[String]) -> String {
    let masked = mask_secrets_and_controls(raw_message, secret_values);
    if masked.len() > MAX_EVIDENCE_VALUE_BYTES {
        let mut cut = MAX_EVIDENCE_VALUE_BYTES;
        while !masked.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}...[truncated]", &masked[..cut])
    } else {
        masked
    }
}

fn resolve_script_working_dir(
    root_dir: Option<&PathBuf>,
    rel_working_dir: Option<&str>,
    field_label: &str,
) -> Result<PathBuf, String> {
    let base_root = match root_dir {
        Some(r) => r.clone(),
        None => {
            std::env::current_dir().map_err(|e| format!("cannot resolve working directory: {e}"))?
        }
    };

    match rel_working_dir {
        Some(rel_wd) => {
            let resolved = resolve_contained_path(&base_root, rel_wd, field_label)
                .map_err(|diag| diag.message)?;
            if !resolved.is_dir() {
                return Err(format!(
                    "script workingDir '{rel_wd}' does not exist or is not a directory"
                ));
            }
            Ok(resolved)
        }
        None => Ok(base_root),
    }
}

fn build_base_child_env(profile: &ResolvedProfile) -> BTreeMap<String, String> {
    let mut child_env = BTreeMap::new();
    for base_key in ["PATH", "TMPDIR", "TEMP", "HOME", "LANG"] {
        if let Ok(val) = std::env::var(base_key)
            && !val.is_empty()
            && !val.contains('\0')
        {
            child_env.insert(base_key.to_string(), val);
        }
    }
    for (k, v) in &profile.env {
        child_env.insert(k.clone(), v.clone());
    }
    child_env
}

fn write_temp_script(dir: &Path, shell: ScriptShell, source: &str) -> Result<PathBuf, String> {
    let script_filename = match shell {
        ScriptShell::Bash | ScriptShell::Sh => "step.sh",
        ScriptShell::Python3 => "step.py",
    };
    let script_path = dir.join(script_filename);
    fs::write(&script_path, source.as_bytes())
        .map_err(|e| format!("failed to write temporary script file: {e}"))?;
    Ok(script_path)
}

fn build_shell_command(
    shell: ScriptShell,
    script_path: &Path,
    working_dir: &Path,
    child_env: &BTreeMap<String, String>,
) -> Command {
    let mut cmd = match shell {
        ScriptShell::Bash => {
            let mut c = Command::new("bash");
            c.args(["--noprofile", "--norc", "-eo", "pipefail"])
                .arg(script_path);
            c
        }
        ScriptShell::Sh => {
            let mut c = Command::new("sh");
            c.arg("-e").arg(script_path);
            c
        }
        ScriptShell::Python3 => {
            let mut c = Command::new("python3");
            c.arg(script_path);
            c
        }
    };

    cmd.current_dir(working_dir)
        .env_clear()
        .envs(child_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    cmd.process_group(0);

    cmd
}

fn spawn_stream_drainers(
    child: &mut Child,
    max_stream_bytes: usize,
) -> (JoinHandle<Vec<u8>>, JoinHandle<Vec<u8>>) {
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let stdout_task = tokio::spawn(async move {
        match stdout_pipe {
            Some(pipe) => drain_bounded_stream(pipe, max_stream_bytes).await,
            None => Vec::new(),
        }
    });
    let stderr_task = tokio::spawn(async move {
        match stderr_pipe {
            Some(pipe) => drain_bounded_stream(pipe, max_stream_bytes).await,
            None => Vec::new(),
        }
    });
    (stdout_task, stderr_task)
}

fn status_exit_code(status: std::process::ExitStatus) -> Option<i32> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|sig| 128 + sig))
    }
    #[cfg(not(unix))]
    {
        status.code()
    }
}

fn extract_output_tail(stdout_bytes: &[u8], stderr_bytes: &[u8]) -> String {
    let stderr_text = String::from_utf8_lossy(stderr_bytes);
    if !stderr_text.trim().is_empty() {
        stderr_text.trim().to_string()
    } else {
        String::from_utf8_lossy(stdout_bytes).trim().to_string()
    }
}

fn format_exit_detail(
    label: &str,
    status: std::process::ExitStatus,
    stdout_bytes: &[u8],
    stderr_bytes: &[u8],
) -> (Option<i32>, String) {
    let exit_code = status_exit_code(status);
    let detail = extract_output_tail(stdout_bytes, stderr_bytes);
    let code_num = exit_code.unwrap_or(-1);
    let raw_msg = if detail.is_empty() {
        format!("{label} exited with code {code_num}")
    } else {
        format!("{label} exited with code {code_num}: {detail}")
    };
    (exit_code, raw_msg)
}

async fn drain_bounded_stream<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    max_bytes: usize,
) -> Vec<u8> {
    let mut bounded = Vec::new();
    let _ = (&mut reader)
        .take(max_bytes as u64)
        .read_to_end(&mut bounded)
        .await;
    let _ = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await;
    bounded
}

fn kill_process_group(child_pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = child_pid
        && let Ok(pgid) = libc::pid_t::try_from(pid)
    {
        unsafe {
            let _ = libc::killpg(pgid, libc::SIGKILL);
        }
    }
}

async fn wait_for_cancel(cancel_flag: &AtomicBool) {
    while !cancel_flag.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}
