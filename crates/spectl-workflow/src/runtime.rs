use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use crate::model::{RuntimeKind, StageKind, StageRoleBinding};
use crate::schema::{WorkflowSchemaKind, validate_serde_workflow_schema};
use crate::verify::{build_toolchain_env, drain_bounded, kill_pg, wait_until_cancelled};
use serde::{Deserialize, Serialize};
use spectl_core::evidence::mask_secrets_and_controls;
use spectl_core::loader::{MAX_DOCUMENT_BYTES, resolve_contained_path};
use spectl_core::model::{ConfigScriptConfig, ScriptShell, StringOrEnv};
use spectl_core::parser::{MAX_NESTING_DEPTH, parse_json_strict};
use spectl_core::value::SpecValue;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

const AGENT_CLI_AUTH_ALLOWLIST: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
];

const MAX_SKILL_FILE_BYTES: usize = 65_536;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResearchOutput {
    pub summary: String,
    #[serde(default)]
    pub citations: Vec<String>,
    #[serde(default)]
    pub constraints: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoderOutput {
    pub summary: String,
    pub assumptions: Vec<String>,
    pub self_verified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewSeverity {
    P0,
    P1,
    P2,
    P3,
}

impl ReviewSeverity {
    pub fn is_blocking(self) -> bool {
        matches!(self, Self::P0 | Self::P1 | Self::P2)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::P0 => "P0",
            Self::P1 => "P1",
            Self::P2 => "P2",
            Self::P3 => "P3",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewFinding {
    pub severity: ReviewSeverity,
    pub title: String,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    pub detail: String,
}

impl ReviewFinding {
    pub fn format_summary(&self, reviewer_role: &str) -> String {
        match self.line {
            Some(line) => format!(
                "[{}][{}] {}:{}: {} — {}",
                self.severity.as_str(),
                reviewer_role,
                self.file,
                line,
                self.title,
                self.detail
            ),
            None => format!(
                "[{}][{}] {}: {} — {}",
                self.severity.as_str(),
                reviewer_role,
                self.file,
                self.title,
                self.detail
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewVerdict {
    pub approved: bool,
    pub findings: Vec<ReviewFinding>,
    pub verification_note: String,
}

impl ReviewVerdict {
    pub fn is_approved(&self) -> bool {
        self.approved && !self.findings.iter().any(|f| f.severity.is_blocking())
    }
}

pub(crate) struct AgentTurnRequest<'a> {
    pub stage_name: &'a str,
    pub stage_kind: StageKind,
    pub role: &'a StageRoleBinding,
    pub worktree_dir: &'a Path,
    pub repo_root: &'a Path,
    pub shard_id: Option<&'a str>,
    pub round: usize,
    pub prompt: &'a str,
    pub context: &'a serde_json::Value,
    pub forbidden_env_vars: &'a BTreeSet<String>,
    pub secret_values: &'a [String],
    pub cancel_flag: &'a Arc<AtomicBool>,
}

pub(crate) enum AgentCallError {
    Diagnostic(Vec<WorkflowDiagnostic>),
    Cancelled,
}

pub(crate) async fn run_research_turn(
    req: &AgentTurnRequest<'_>,
) -> Result<ResearchOutput, AgentCallError> {
    let val = invoke_agent_json(req).await?;
    let json_val = val.to_serde_json();
    validate_serde_workflow_schema(
        WorkflowSchemaKind::ResearchOutput,
        &json_val,
        &req.role.name,
        WorkflowDiagnosticCode::AgentOutputInvalid,
    )
    .map_err(AgentCallError::Diagnostic)?;

    serde_json::from_value(json_val).map_err(|e| {
        AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::AgentOutputInvalid,
            format!(
                "failed to decode research output from role '{}': {e}",
                req.role.name
            ),
        )])
    })
}

pub(crate) async fn run_design_turn(
    req: &AgentTurnRequest<'_>,
) -> Result<SpecValue, AgentCallError> {
    invoke_agent_json(req).await
}

pub(crate) async fn run_implement_turn(
    req: &AgentTurnRequest<'_>,
) -> Result<CoderOutput, AgentCallError> {
    let val = invoke_agent_json(req).await?;
    let json_val = val.to_serde_json();
    validate_serde_workflow_schema(
        WorkflowSchemaKind::CoderOutput,
        &json_val,
        &req.role.name,
        WorkflowDiagnosticCode::AgentOutputInvalid,
    )
    .map_err(AgentCallError::Diagnostic)?;

    serde_json::from_value(json_val).map_err(|e| {
        AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::AgentOutputInvalid,
            format!(
                "failed to decode CoderOutput from role '{}': {e}",
                req.role.name
            ),
        )])
    })
}

pub(crate) async fn run_review_turn(
    req: &AgentTurnRequest<'_>,
) -> Result<ReviewVerdict, AgentCallError> {
    let val = invoke_agent_json(req).await?;
    let json_val = val.to_serde_json();
    validate_serde_workflow_schema(
        WorkflowSchemaKind::ReviewVerdict,
        &json_val,
        &req.role.name,
        WorkflowDiagnosticCode::AgentOutputInvalid,
    )
    .map_err(AgentCallError::Diagnostic)?;

    serde_json::from_value(json_val).map_err(|e| {
        AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::AgentOutputInvalid,
            format!(
                "failed to decode ReviewVerdict from role '{}': {e}",
                req.role.name
            ),
        )])
    })
}

async fn invoke_agent_json(req: &AgentTurnRequest<'_>) -> Result<SpecValue, AgentCallError> {
    if req.cancel_flag.load(Ordering::SeqCst) {
        return Err(AgentCallError::Cancelled);
    }

    let canon_wt = fs::canonicalize(req.worktree_dir).map_err(|e| {
        AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::AgentExecutionFailed,
            format!(
                "cannot canonicalize worktree '{}': {e}",
                req.worktree_dir.display()
            ),
        )])
    })?;

    let child_env = build_isolated_agent_env(req)?;
    let skills = load_role_skills(&req.role.spec.skills, req.repo_root);
    let stdin_bytes = build_stdin_payload(req, &skills);

    let mut tmp_holder = None;
    let (mut cmd, working_dir) = match req.role.spec.command {
        Some(ref script_cfg) => {
            let (c, wd, td) = prepare_custom_command(script_cfg, &canon_wt, &child_env)?;
            tmp_holder = Some(td);
            (c, wd)
        }
        None => (
            prepare_builtin_runtime_command(req.role.spec.runtime, req.stage_kind, &child_env),
            canon_wt,
        ),
    };

    cmd.current_dir(&working_dir)
        .env_clear()
        .envs(&child_env)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd.spawn().map_err(|e| {
        AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::AgentExecutionFailed,
            format!(
                "failed to spawn '{}' runtime for role '{}': {e}",
                req.role.spec.runtime.as_str(),
                req.role.name
            ),
        )])
    })?;

    if let Some(mut stdin_pipe) = child.stdin.take() {
        let _ = stdin_pipe.write_all(&stdin_bytes).await;
        let _ = stdin_pipe.shutdown().await;
    }

    let pid = child.id();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_task = tokio::spawn(async move { drain_agent_stdout(stdout_pipe).await });
    let err_task = tokio::spawn(async move { drain_bounded(stderr_pipe).await });

    let timeout_ms = req.role.spec.timeout.unwrap_or(600_000);
    let wait_res = tokio::select! {
        res = tokio::time::timeout(Duration::from_millis(timeout_ms), child.wait()) => Some(res),
        _ = wait_until_cancelled(req.cancel_flag) => None,
    };

    let Some(timed_res) = wait_res else {
        kill_pg(pid);
        let _ = child.wait().await;
        drop(tmp_holder);
        return Err(AgentCallError::Cancelled);
    };

    let status = match timed_res {
        Ok(Ok(st)) => st,
        Ok(Err(e)) => {
            kill_pg(pid);
            drop(tmp_holder);
            return Err(AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::AgentExecutionFailed,
                format!("error waiting on role '{}' process: {e}", req.role.name),
            )]));
        }
        Err(_) => {
            kill_pg(pid);
            let _ = child.wait().await;
            drop(tmp_holder);
            return Err(AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::AgentExecutionFailed,
                format!(
                    "role '{}' ({}) timed out after {timeout_ms}ms",
                    req.role.name,
                    req.role.spec.runtime.as_str()
                ),
            )]));
        }
    };

    let stdout_bytes = out_task.await.unwrap_or_default();
    let stderr_bytes = err_task.await.unwrap_or_default();
    drop(tmp_holder);

    if !status.success() {
        let code = status.code().unwrap_or(-1);
        let err_tail = String::from_utf8_lossy(&stderr_bytes);
        let detail = if !err_tail.trim().is_empty() {
            err_tail.trim().to_string()
        } else {
            String::from_utf8_lossy(&stdout_bytes).trim().to_string()
        };
        let raw_msg = if detail.is_empty() {
            format!("role '{}' exited with code {code}", req.role.name)
        } else {
            format!("role '{}' exited with code {code}: {detail}", req.role.name)
        };
        return Err(AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::AgentExecutionFailed,
            mask_secrets_and_controls(&raw_msg, req.secret_values),
        )]));
    }

    let cleaned = strip_markdown_json_fence(&stdout_bytes);
    parse_json_strict(cleaned, MAX_DOCUMENT_BYTES, MAX_NESTING_DEPTH).map_err(|pe| {
        let preview = String::from_utf8_lossy(cleaned);
        let raw_msg = format!(
            "role '{}' emitted invalid JSON output ({}): {}",
            req.role.name,
            pe.message,
            preview.chars().take(240).collect::<String>()
        );
        AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::AgentOutputInvalid,
            mask_secrets_and_controls(&raw_msg, req.secret_values),
        )])
    })
}

fn build_isolated_agent_env(
    req: &AgentTurnRequest<'_>,
) -> Result<BTreeMap<String, String>, AgentCallError> {
    let mut env = build_toolchain_env();
    for key in AGENT_CLI_AUTH_ALLOWLIST {
        if req.forbidden_env_vars.contains(*key) {
            continue;
        }
        if let Ok(val) = std::env::var(key)
            && !val.is_empty()
            && !val.contains('\0')
        {
            env.insert((*key).to_string(), val);
        }
    }
    for forbidden in req.forbidden_env_vars {
        env.remove(forbidden);
    }

    if let Some(ref cmd_cfg) = req.role.spec.command {
        for (k, sr) in &cmd_cfg.env {
            if req.forbidden_env_vars.contains(k) {
                continue;
            }
            match sr {
                StringOrEnv::Literal(v) => {
                    env.insert(k.clone(), v.clone());
                }
                StringOrEnv::Env(var) => {
                    if req.forbidden_env_vars.contains(var) {
                        continue;
                    }
                    if let Ok(val) = std::env::var(var) {
                        env.insert(k.clone(), val);
                    } else {
                        return Err(AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
                            WorkflowDiagnosticCode::AgentExecutionFailed,
                            format!(
                                "role '{}' command requires missing environment variable '{var}'",
                                req.role.name
                            ),
                        )]));
                    }
                }
            }
        }
    }

    env.insert(
        "SPECTL_WORKFLOW_STAGE".to_string(),
        req.stage_name.to_string(),
    );
    env.insert(
        "SPECTL_WORKFLOW_STAGE_KIND".to_string(),
        req.stage_kind.as_str().to_string(),
    );
    env.insert("SPECTL_WORKFLOW_ROLE".to_string(), req.role.name.clone());
    env.insert("SPECTL_WORKFLOW_ROUND".to_string(), req.round.to_string());
    if let Some(sid) = req.shard_id {
        env.insert("SPECTL_WORKFLOW_SHARD".to_string(), sid.to_string());
    }

    Ok(env)
}

fn prepare_custom_command(
    script_cfg: &ConfigScriptConfig,
    canon_wt: &Path,
    _child_env: &BTreeMap<String, String>,
) -> Result<(Command, PathBuf, tempfile::TempDir), AgentCallError> {
    let working_dir = match script_cfg.working_dir.as_deref() {
        Some(rel_wd) => resolve_contained_path(canon_wt, rel_wd, "role.command.workingDir")
            .map_err(|d| {
                AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::AgentExecutionFailed,
                    d.message,
                )])
            })?,
        None => canon_wt.to_path_buf(),
    };

    let tmp_dir = tempfile::tempdir().map_err(|e| {
        AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::AgentExecutionFailed,
            format!("failed to create temporary agent command directory: {e}"),
        )])
    })?;
    let file_name = match script_cfg.shell {
        ScriptShell::Bash | ScriptShell::Sh => "agent.sh",
        ScriptShell::Python3 => "agent.py",
    };
    let script_path = tmp_dir.path().join(file_name);
    fs::write(&script_path, script_cfg.run.as_bytes()).map_err(|e| {
        AgentCallError::Diagnostic(vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::AgentExecutionFailed,
            format!("failed to write temporary agent script: {e}"),
        )])
    })?;

    let cmd = match script_cfg.shell {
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

    Ok((cmd, working_dir, tmp_dir))
}

fn prepare_builtin_runtime_command(
    runtime: RuntimeKind,
    stage_kind: StageKind,
    _child_env: &BTreeMap<String, String>,
) -> Command {
    match runtime {
        RuntimeKind::Claude => {
            let mut c = Command::new("claude");
            c.args(["-p", "--output-format", "text"]);
            if stage_kind != StageKind::Implement {
                c.args(["--permission-mode", "plan"]);
            }
            c
        }
        RuntimeKind::Codex => {
            let mut c = Command::new("codex");
            let sandbox_mode = if stage_kind == StageKind::Implement {
                "workspace-write"
            } else {
                "read-only"
            };
            c.args([
                "exec",
                "--skip-git-repo-check",
                "--sandbox",
                sandbox_mode,
                "-",
            ]);
            c
        }
        RuntimeKind::Custom => Command::new("false"),
    }
}

fn build_stdin_payload(req: &AgentTurnRequest<'_>, skills: &[(String, String)]) -> Vec<u8> {
    if req.role.spec.command.is_some() {
        let envelope = serde_json::json!({
            "stage": req.stage_name,
            "stageKind": req.stage_kind.as_str(),
            "role": req.role.name,
            "description": req.role.spec.description,
            "instructions": req.role.spec.instructions,
            "writablePaths": req.role.spec.writable_paths,
            "shardId": req.shard_id,
            "round": req.round,
            "prompt": req.prompt,
            "skills": skills.iter().map(|(p, c)| serde_json::json!({"path": p, "content": c})).collect::<Vec<_>>(),
            "context": req.context,
        });
        let mut out = serde_json::to_vec(&envelope).unwrap_or_default();
        out.push(b'\n');
        return out;
    }

    let mut prompt = String::new();
    prompt.push_str(req.prompt);
    if let Some(ref desc) = req.role.spec.description {
        prompt.push_str("\n\nRole description:\n");
        prompt.push_str(desc);
    }
    if let Some(ref inst) = req.role.spec.instructions {
        prompt.push_str("\n\nRole instructions:\n");
        prompt.push_str(inst);
    }
    for (path, content) in skills {
        prompt.push_str("\n\nSkill (");
        prompt.push_str(path);
        prompt.push_str("):\n");
        prompt.push_str(content);
    }
    prompt.push_str("\n\nContext JSON:\n");
    prompt.push_str(&serde_json::to_string_pretty(req.context).unwrap_or_default());
    prompt.push_str(
        "\n\nRespond ONLY with a single raw JSON object matching the required output schema.\n",
    );
    prompt.into_bytes()
}

fn load_role_skills(skill_paths: &[String], repo_root: &Path) -> Vec<(String, String)> {
    let mut loaded = Vec::new();
    for raw in skill_paths {
        let resolved = if let Some(stripped) = raw.strip_prefix("~/") {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join(stripped))
        } else {
            let p = Path::new(raw);
            if p.is_absolute() {
                Some(p.to_path_buf())
            } else {
                Some(repo_root.join(p))
            }
        };
        if let Some(path) = resolved
            && let Ok(bytes) = fs::read(&path)
        {
            let slice = &bytes[..bytes.len().min(MAX_SKILL_FILE_BYTES)];
            loaded.push((raw.clone(), String::from_utf8_lossy(slice).to_string()));
        }
    }
    loaded
}

async fn drain_agent_stdout(pipe_opt: Option<impl tokio::io::AsyncRead + Unpin>) -> Vec<u8> {
    let Some(mut reader) = pipe_opt else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    let _ = (&mut reader)
        .take(MAX_DOCUMENT_BYTES as u64)
        .read_to_end(&mut buf)
        .await;
    let _ = tokio::io::copy(&mut reader, &mut tokio::io::sink()).await;
    buf
}

fn strip_markdown_json_fence(raw: &[u8]) -> &[u8] {
    let s = match std::str::from_utf8(raw) {
        Ok(v) => v.trim(),
        Err(_) => return raw,
    };
    if let Some(rest) = s.strip_prefix("```")
        && let Some(end_fence) = rest.rfind("```")
    {
        let inner = &rest[..end_fence];
        let body = match inner.find('\n') {
            Some(nl) => &inner[nl + 1..],
            None => inner,
        };
        return body.trim().as_bytes();
    }
    s.as_bytes()
}
