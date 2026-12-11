//! Isolated process-group script execution and `$SPECTL_OUTPUT` JSON capture for `setup` and `teardown`.

use crate::assertion::{Observation, extract_capture_value};
use crate::error::DiagnosticCode;
use crate::evidence::{
    MAX_EVIDENCE_VALUE_BYTES, StepEvidence, StepExecutionStatus, mask_secrets_and_controls,
};
use crate::loader::{read_bounded_file, resolve_contained_path};
use crate::model::{
    CompiledStep, ProjectDefaults, ResponseMode, ScriptPlan, ScriptShell, StringOrRef,
};
use crate::parser::{MAX_NESTING_DEPTH, parse_json_strict};
use crate::profile::ResolvedProfile;
use crate::value::SpecValue;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

pub(crate) struct ScriptExecContext<'a> {
    pub profile: &'a ResolvedProfile,
    pub defaults: &'a ProjectDefaults,
    pub effective_timeout: Duration,
    pub cancel_flag: &'a AtomicBool,
}

struct ScriptFailure {
    exit_code: Option<i32>,
    duration_ms: Option<u64>,
    code: DiagnosticCode,
    raw_message: String,
}

impl ScriptExecContext<'_> {
    fn fail_evidence(&self, step: &CompiledStep, failure: ScriptFailure) -> StepEvidence {
        let masked = mask_secrets_and_controls(&failure.raw_message, &self.profile.secret_values);
        let bounded = if masked.len() > MAX_EVIDENCE_VALUE_BYTES {
            let mut cut = MAX_EVIDENCE_VALUE_BYTES;
            while !masked.is_char_boundary(cut) {
                cut -= 1;
            }
            format!("{}...[truncated]", &masked[..cut])
        } else {
            masked
        };

        StepEvidence {
            id: step.id.clone(),
            phase: step.phase.as_str().to_string(),
            status: StepExecutionStatus::Error,
            http_status: None,
            exit_code: failure.exit_code,
            duration_ms: failure.duration_ms,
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
    let base_root = match ctx.profile.root_dir {
        Some(ref r) => r.clone(),
        None => match std::env::current_dir() {
            Ok(cwd) => cwd,
            Err(e) => {
                return ctx.fail_evidence(
                    step,
                    ScriptFailure {
                        exit_code: None,
                        duration_ms: Some(0),
                        code: DiagnosticCode::ScriptFailed,
                        raw_message: format!("cannot resolve working directory: {e}"),
                    },
                );
            }
        },
    };

    let working_dir = match plan.working_dir {
        Some(ref rel_wd) => {
            let resolved = match resolve_contained_path(&base_root, rel_wd, "script.workingDir") {
                Ok(p) => p,
                Err(diag) => {
                    return ctx.fail_evidence(
                        step,
                        ScriptFailure {
                            exit_code: None,
                            duration_ms: Some(0),
                            code: DiagnosticCode::ScriptFailed,
                            raw_message: diag.message,
                        },
                    );
                }
            };
            if !resolved.is_dir() {
                return ctx.fail_evidence(
                    step,
                    ScriptFailure {
                        exit_code: None,
                        duration_ms: Some(0),
                        code: DiagnosticCode::ScriptFailed,
                        raw_message: format!(
                            "script workingDir '{rel_wd}' does not exist or is not a directory"
                        ),
                    },
                );
            }
            resolved
        }
        None => base_root,
    };

    let mut child_env = BTreeMap::new();
    for base_key in ["PATH", "TMPDIR", "TEMP", "HOME", "LANG"] {
        if let Ok(val) = std::env::var(base_key)
            && !val.is_empty()
            && !val.contains('\0')
        {
            child_env.insert(base_key.to_string(), val);
        }
    }

    for (k, v) in &ctx.profile.env {
        child_env.insert(k.clone(), v.clone());
    }

    for (k, sr) in &plan.env {
        let resolved_str = match sr {
            StringOrRef::Literal(s) => s.clone(),
            StringOrRef::Ref(var) => {
                let Some(val) = variables.get(var) else {
                    return ctx.fail_evidence(
                        step,
                        ScriptFailure {
                            exit_code: None,
                            duration_ms: Some(0),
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
                                duration_ms: Some(0),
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
                    duration_ms: Some(0),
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
                    duration_ms: Some(0),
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
                duration_ms: Some(0),
                code: DiagnosticCode::ScriptFailed,
                raw_message: format!("failed to initialize '$SPECTL_OUTPUT' file: {e}"),
            },
        );
    }

    let script_filename = match plan.shell {
        ScriptShell::Bash | ScriptShell::Sh => "step.sh",
        ScriptShell::Python3 => "step.py",
    };
    let script_path = tmp_dir.path().join(script_filename);
    if let Err(e) = fs::write(&script_path, plan.run.as_bytes()) {
        return ctx.fail_evidence(
            step,
            ScriptFailure {
                exit_code: None,
                duration_ms: Some(0),
                code: DiagnosticCode::ScriptFailed,
                raw_message: format!("failed to write temporary script file: {e}"),
            },
        );
    }

    child_env.insert(
        "SPECTL_OUTPUT".to_string(),
        output_path.to_string_lossy().to_string(),
    );

    let mut cmd = match plan.shell {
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

    let step_start = Instant::now();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ctx.fail_evidence(
                step,
                ScriptFailure {
                    exit_code: None,
                    duration_ms: Some(step_start.elapsed().as_millis() as u64),
                    code: DiagnosticCode::ScriptFailed,
                    raw_message: format!("failed to spawn '{}': {e}", plan.shell.as_str()),
                },
            );
        }
    };

    let child_pid = child.id();
    let max_stream_bytes = ctx.defaults.max_response_bytes;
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

    let duration_ms = step_start.elapsed().as_millis() as u64;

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
                    duration_ms: Some(duration_ms),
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
                    duration_ms: Some(duration_ms),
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
                    duration_ms: Some(duration_ms),
                    code: DiagnosticCode::ScriptFailed,
                    raw_message: format!("failed while waiting for script process: {e}"),
                },
            );
        }
        WaitOutcome::Exited(Ok(st)) => st,
    };

    let stdout_bytes = stdout_task.await.unwrap_or_default();
    let stderr_bytes = stderr_task.await.unwrap_or_default();

    #[cfg(unix)]
    let exit_code = {
        use std::os::unix::process::ExitStatusExt;
        status
            .code()
            .or_else(|| status.signal().map(|sig| 128 + sig))
    };
    #[cfg(not(unix))]
    let exit_code = status.code();

    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr_bytes);
        let stdout_text = String::from_utf8_lossy(&stdout_bytes);
        let detail = if !stderr_text.trim().is_empty() {
            stderr_text.trim()
        } else {
            stdout_text.trim()
        };
        let code_num = exit_code.unwrap_or(-1);
        let raw_msg = if detail.is_empty() {
            format!("script exited with code {code_num}")
        } else {
            format!("script exited with code {code_num}: {detail}")
        };

        return ctx.fail_evidence(
            step,
            ScriptFailure {
                exit_code,
                duration_ms: Some(duration_ms),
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
                        duration_ms: Some(duration_ms),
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
                    duration_ms: Some(duration_ms),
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
                        duration_ms: Some(duration_ms),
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
            duration_ms,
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
                            duration_ms: Some(duration_ms),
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
                            duration_ms: Some(duration_ms),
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
        duration_ms: Some(duration_ms),
        code: None,
        message: None,
        missing_variables: None,
        skip_reason: None,
        assertions: Vec::new(),
    }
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
