use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use crate::model::{CompiledWorkflow, StageKind};
use crate::plan::CompiledFlowPlan;
use crate::sandbox::workflow_cache_root;
use crate::schema::{WorkflowSchemaKind, validate_serde_workflow_schema};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

static STATUS_TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static RUN_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WorkflowRunState {
    Running,
    Passed,
    FastFail,
    Error,
    Cancelled,
}

impl WorkflowRunState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "RUNNING",
            Self::Passed => "PASSED",
            Self::FastFail => "FAST_FAIL",
            Self::Error => "ERROR",
            Self::Cancelled => "CANCELLED",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ItemState {
    Pending,
    Running,
    Passed,
    Rejected,
    FastFail,
}

impl ItemState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Running => "RUNNING",
            Self::Passed => "PASSED",
            Self::Rejected => "REJECTED",
            Self::FastFail => "FAST_FAIL",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleProgress {
    pub name: String,
    pub runtime: String,
    pub state: ItemState,
    pub round: usize,
    pub max_rounds: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageProgress {
    pub name: String,
    pub kind: String,
    pub state: ItemState,
    pub roles: Vec<RoleProgress>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoundRecord {
    pub round: usize,
    pub state: ItemState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implement_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocking_findings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub advisory_findings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShardProgress {
    pub id: String,
    pub wave: usize,
    pub role: String,
    pub state: ItemState,
    pub round: usize,
    pub max_rounds: usize,
    pub rounds: Vec<RoundRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrated_commit_sha: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifySummary {
    pub passed: bool,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStatus {
    pub api_version: String,
    pub kind: String,
    pub run_id: String,
    pub workflow_type: String,
    pub goal: String,
    pub state: WorkflowRunState,
    pub started_at: String,
    pub elapsed_ms: u64,
    pub base_git_sha: String,
    pub baseline_manifest_digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_stage: Option<String>,
    pub stages: Vec<StageProgress>,
    pub shards: Vec<ShardProgress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrated_verify: Option<VerifySummary>,
    pub diagnostics: Vec<WorkflowDiagnostic>,
    pub exit_code: i32,
}

pub(crate) fn next_workflow_run_id() -> String {
    let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = Utc::now().timestamp_millis();
    let pid = std::process::id();
    format!("wf-{ts}-{pid}-{seq}")
}

pub(crate) struct StatusStore {
    cache_root: PathBuf,
    status_path: PathBuf,
    started_instant: Instant,
    inner: Mutex<WorkflowStatus>,
}

impl StatusStore {
    pub(crate) fn initialize(
        cache_root: PathBuf,
        workflow: &CompiledWorkflow,
        default_max_rounds: usize,
        initial: WorkflowStatus,
    ) -> Result<Self, WorkflowDiagnostic> {
        let run_dir = cache_root.join(&initial.run_id);
        fs::create_dir_all(&run_dir).map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!(
                    "failed to create status directory '{}': {e}",
                    run_dir.display()
                ),
            )
        })?;

        let mut status = initial;
        status.stages = workflow
            .stages
            .iter()
            .map(|st| {
                let max_r = if matches!(
                    st.kind,
                    StageKind::Implement | StageKind::Verify | StageKind::Review
                ) {
                    default_max_rounds
                } else {
                    1
                };
                let roles = if st.kind == StageKind::Verify {
                    vec![RoleProgress {
                        name: "verify".to_string(),
                        runtime: "spectl".to_string(),
                        state: ItemState::Pending,
                        round: 0,
                        max_rounds: max_r,
                        note: None,
                    }]
                } else {
                    st.roles
                        .iter()
                        .map(|r| RoleProgress {
                            name: r.name.clone(),
                            runtime: r.spec.runtime.as_str().to_string(),
                            state: ItemState::Pending,
                            round: 0,
                            max_rounds: max_r,
                            note: None,
                        })
                        .collect()
                };
                StageProgress {
                    name: st.name.clone(),
                    kind: st.kind.as_str().to_string(),
                    state: ItemState::Pending,
                    roles,
                }
            })
            .collect();

        let status_path = run_dir.join("status.json");
        let store = Self {
            cache_root,
            status_path,
            started_instant: Instant::now(),
            inner: Mutex::new(status),
        };
        store.persist()?;
        store.write_latest_pointer()?;
        Ok(store)
    }

    pub(crate) fn register_plan(&self, plan: &CompiledFlowPlan, default_max_rounds: usize) {
        let mut guard = self.inner.lock().expect("status mutex");
        guard.shards.clear();
        for (w_idx, wave) in plan.waves.iter().enumerate() {
            for shard in wave {
                guard.shards.push(ShardProgress {
                    id: shard.id.clone(),
                    wave: w_idx + 1,
                    role: shard.role.clone(),
                    state: ItemState::Pending,
                    round: 0,
                    max_rounds: shard.max_rounds.unwrap_or(default_max_rounds),
                    rounds: Vec::new(),
                    integrated_commit_sha: None,
                });
            }
        }
        drop(guard);
        let _ = self.persist();
    }

    pub(crate) fn mutate<F>(&self, f: F)
    where
        F: FnOnce(&mut WorkflowStatus),
    {
        let mut guard = self.inner.lock().expect("status mutex");
        f(&mut guard);
        guard.elapsed_ms = self.started_instant.elapsed().as_millis() as u64;
        drop(guard);
        let _ = self.persist();
    }

    pub(crate) fn finish(
        &self,
        state: WorkflowRunState,
        exit_code: i32,
        diags: Vec<WorkflowDiagnostic>,
    ) -> WorkflowStatus {
        let mut guard = self.inner.lock().expect("status mutex");
        guard.state = state;
        guard.exit_code = exit_code;
        guard.elapsed_ms = self.started_instant.elapsed().as_millis() as u64;
        if !matches!(state, WorkflowRunState::Running) {
            guard.current_stage = None;
        }
        for d in diags {
            if !guard.diagnostics.contains(&d) {
                guard.diagnostics.push(d);
            }
        }
        let snapshot = guard.clone();
        drop(guard);
        let _ = self.persist();
        snapshot
    }

    fn persist(&self) -> Result<(), WorkflowDiagnostic> {
        let snapshot = {
            let mut guard = self.inner.lock().expect("status mutex");
            guard.elapsed_ms = self.started_instant.elapsed().as_millis() as u64;
            guard.clone()
        };
        let mut bytes = serde_json::to_vec_pretty(&snapshot).map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!("failed to serialize status.json: {e}"),
            )
        })?;
        bytes.push(b'\n');
        atomic_write_bytes(&self.status_path, &bytes)
    }

    fn write_latest_pointer(&self) -> Result<(), WorkflowDiagnostic> {
        let run_id = {
            let guard = self.inner.lock().expect("status mutex");
            guard.run_id.clone()
        };
        let latest_path = self.cache_root.join("latest-run.txt");
        atomic_write_bytes(&latest_path, format!("{run_id}\n").as_bytes())
    }
}

/// Offline read-only query of the active or most recent `WorkflowStatus` for `repo_root`.
pub fn load_workflow_status(
    repo_root: &Path,
    run_id: Option<&str>,
) -> Result<Option<WorkflowStatus>, Vec<WorkflowDiagnostic>> {
    let cache_root = workflow_cache_root(repo_root).map_err(|d| vec![d])?;
    if !cache_root.is_dir() {
        return Ok(None);
    }

    let target_id = match run_id {
        Some(explicit) => explicit.to_string(),
        None => match resolve_latest_run_id(&cache_root) {
            Some(id) => id,
            None => return Ok(None),
        },
    };

    let status_file = cache_root.join(&target_id).join("status.json");
    if !status_file.is_file() {
        return Ok(None);
    }

    let raw = fs::read_to_string(&status_file).map_err(|e| {
        vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::ParseError,
            format!("failed to read '{}': {e}", status_file.display()),
        )]
    })?;
    let json_val: serde_json::Value = serde_json::from_str(&raw).map_err(|e| {
        vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::ParseError,
            format!("invalid JSON in '{}': {e}", status_file.display()),
        )]
    })?;

    let display = status_file.to_string_lossy();
    validate_serde_workflow_schema(
        WorkflowSchemaKind::WorkflowStatus,
        &json_val,
        &display,
        WorkflowDiagnosticCode::SchemaError,
    )?;

    let status: WorkflowStatus = serde_json::from_value(json_val).map_err(|e| {
        vec![WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::ParseError,
            format!("failed to decode WorkflowStatus: {e}"),
        )]
    })?;
    Ok(Some(status))
}

fn resolve_latest_run_id(cache_root: &Path) -> Option<String> {
    let latest_file = cache_root.join("latest-run.txt");
    if let Ok(txt) = fs::read_to_string(&latest_file) {
        let id = txt.trim();
        if !id.is_empty() && cache_root.join(id).join("status.json").is_file() {
            return Some(id.to_string());
        }
    }

    let entries = fs::read_dir(cache_root).ok()?;
    let mut candidates: Vec<(std::time::SystemTime, String)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let status_file = path.join("status.json");
        if path.is_dir()
            && status_file.is_file()
            && let Some(name) = path.file_name().and_then(|s| s.to_str())
        {
            let mtime = fs::metadata(&status_file)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            candidates.push((mtime, name.to_string()));
        }
    }
    candidates.sort();
    candidates.pop().map(|(_, name)| name)
}

fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<(), WorkflowDiagnostic> {
    let Some(parent) = target.parent() else {
        return Err(WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::WorktreeError,
            format!("path '{}' has no parent directory", target.display()),
        ));
    };
    let pid = std::process::id();
    let seq = STATUS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".spectl-wf-status-{pid}-{seq}.tmp"));

    let res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, target)?;
        Ok(())
    })();

    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::WorktreeError,
            format!("failed atomic write to '{}': {e}", target.display()),
        ));
    }
    Ok(())
}
