use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use crate::model::{CompiledWorkflow, StageKind, WorkflowDefaults, WorkflowKind};
use crate::plan::CompiledFlowPlan;
use crate::pull_request::PullRequest;
use crate::push::OpenedPullRequest;
use crate::runtime::{
    AgentCallError, AgentOutput, AgentTurnRequest, LivePreview, REPRODUCE_STAGE, ResearchOutput,
    ReviewFinding, ReviewSeverity, ReviewVerdict,
};
use crate::sandbox::workflow_cache_root;
use crate::schema::{WorkflowSchemaKind, validate_serde_workflow_schema};
use crate::tasks::{RunOwner, TaskDb, database_path, diagnostic};
use crate::verify::{
    CommandLog, RegressionChecks, ReplayResults, VerifyOutcome, VerifyRequest, VerifyTarget,
    run_verify_with_replay,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use spectl_core::compiler::sha256_prefixed;
use spectl_core::evidence::mask_secrets_and_controls;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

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
    short_id(&format!("{ts}-{pid}-{seq}"))
}

/// Project and run IDs share this format to keep links short.
pub fn short_id(text: &str) -> String {
    sha256_prefixed(text.as_bytes())
        .trim_start_matches("sha256:")
        .chars()
        .take(16)
        .collect()
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Trace {
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow_kind: Option<WorkflowKind>,
    // Older runs did not record model selection. An empty list means all roles used defaults.
    models: Option<Vec<RoleModel>>,
    stages: Vec<Dependency>,
    shards: Vec<Dependency>,
    activities: Vec<Activity>,
    reviews: Vec<Review>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) pull_request: Option<PullRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) opened_pull_request: Option<OpenedPullRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) github_source: Option<crate::github::Source>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) github_instructions: Option<String>,
    // What the agents received at launch, since the issue or PR can be edited later.
    #[serde(skip_serializing_if = "Option::is_none")]
    github_details: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) follow_up: Option<crate::delivery::FollowUp>,
    // Keep the original run, shard commits and agent reviews tied to their original base.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) rebase: Option<RebaseVerification>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RebaseVerification {
    pub base_sha: String,
    pub manifest_digest: String,
    pub summary: String,
}

#[derive(Serialize, Deserialize)]
struct RoleModel {
    stage: String,
    role: String,
    model: String,
}

#[derive(Serialize, Deserialize)]
struct Dependency {
    id: String,
    title: String,
    requires: Vec<String>,
    mode: Option<String>,
    #[serde(rename = "reviewRoles", default, skip_serializing_if = "Vec::is_empty")]
    review_roles: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Activity {
    stage: String,
    role: String,
    shard: Option<String>,
    round: usize,
    start_ms: u64,
    end_ms: Option<u64>,
    passed: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    command: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response: Option<serde_json::Value>,
    #[serde(flatten, skip_deserializing)]
    live: LivePreview,
}

impl Trace {
    pub(crate) fn for_launch(
        item: Option<&crate::github::Reference>,
        follow_up: Option<crate::delivery::FollowUp>,
    ) -> Self {
        Self {
            follow_up,
            github_source: item.map(|g| g.source.clone()),
            github_instructions: item.map(|g| g.instructions.clone()),
            github_details: item.map(|g| g.details.clone()),
            ..Default::default()
        }
    }

    // Keep indices relative to the original shard and round, including for old GitHub receipts.
    pub fn finding_groups(&self) -> Vec<FindingGroup<'_>> {
        let mut rounds = BTreeMap::new();
        for review in &self.reviews {
            rounds
                .entry((review.shard.as_str(), review.round))
                .or_insert_with(Vec::new)
                .extend(&review.verdict.findings);
        }

        let mut groups: Vec<FindingGroup> = Vec::new();
        for ((shard, round), findings) in rounds {
            let start = groups.len();
            for (index, &finding) in findings.iter().enumerate() {
                // Require agreement with every member so a chain of nearby lines cannot merge.
                let group = groups[start..].iter_mut().find(|g| {
                    g.members
                        .iter()
                        .all(|&i| same_finding(findings[i], finding))
                });
                if let Some(group) = group {
                    group.members.push(index);
                    if finding.severity.as_str() < group.severity.as_str() {
                        group.severity = finding.severity;
                    }
                    let length = |f: &ReviewFinding| {
                        f.detail.len() + f.suggested_fix.as_ref().map_or(0, String::len)
                    };
                    if length(finding) > length(group.finding) {
                        group.index = index;
                        group.finding = finding;
                    }
                } else {
                    groups.push(FindingGroup {
                        shard,
                        round,
                        index,
                        finding,
                        members: vec![index],
                        severity: finding.severity,
                    });
                }
            }
        }
        groups
    }

    pub(crate) fn regression_checks(
        &self,
        shard: Option<&str>,
    ) -> Result<RegressionChecks, WorkflowDiagnostic> {
        // The inherited tests already passed on the candidate. Replay them on the
        // integrated result, without requiring a red test on that candidate.
        if let Some(checks) = self.follow_up.as_ref().and_then(|f| f.regression.as_ref()) {
            return Ok(if shard.is_none() {
                checks.clone()
            } else {
                RegressionChecks::default()
            });
        }
        let scripts = self
            .activities
            .iter()
            .filter(|a| a.stage == REPRODUCE_STAGE && a.passed == Some(true))
            .map(|a| {
                a.response
                    .as_ref()
                    .and_then(|r| r["regressionScript"].as_str())
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        WorkflowDiagnostic::new(
                            WorkflowDiagnosticCode::AgentOutputInvalid,
                            "Missing original reproduction script. Run the workflow again.",
                        )
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut checks = RegressionChecks {
            scripts,
            tests: Vec::new(),
        };
        if checks.scripts.is_empty() {
            return Ok(checks);
        }
        // Earlier attempts may have declared obsolete tests. Use only the latest implementation per shard.
        let mut seen = std::collections::BTreeSet::new();
        for activity in self.activities.iter().rev() {
            let (Some(id), Some(response)) = (activity.shard.as_deref(), &activity.response) else {
                continue;
            };
            if response.get("selfVerified").is_none()
                || shard.is_some_and(|s| id != s)
                || !seen.insert(id)
            {
                continue;
            }
            let tests = serde_json::from_value::<Vec<crate::RegressionTest>>(
                response["regressionTests"].clone(),
            )
            .map_err(|_| {
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::AgentOutputInvalid,
                    "Missing regression test commands. Run the workflow again.",
                )
            })?;
            checks.tests.extend(tests);
        }
        Ok(checks)
    }

    pub(crate) fn active_outputs(&mut self) -> impl Iterator<Item = (usize, &mut LivePreview)> {
        self.activities
            .iter_mut()
            .enumerate()
            .filter(|(_, a)| a.end_ms.is_none())
            .map(|(index, a)| (index, &mut a.live))
    }
}

#[derive(Serialize, Deserialize)]
struct Review {
    role: String,
    shard: String,
    round: usize,
    verdict: ReviewVerdict,
    excerpts: Vec<Option<Vec<(usize, String)>>>,
}

#[derive(Serialize)]
pub struct FindingGroup<'a> {
    pub(crate) shard: &'a str,
    pub(crate) round: usize,
    pub(crate) index: usize,
    pub(crate) members: Vec<usize>,
    pub(crate) severity: ReviewSeverity,
    #[serde(skip)]
    pub(crate) finding: &'a ReviewFinding,
}

fn same_finding(a: &ReviewFinding, b: &ReviewFinding) -> bool {
    if a.file.trim_start_matches("./") != b.file.trim_start_matches("./")
        || a.side.as_deref().unwrap_or("RIGHT") != b.side.as_deref().unwrap_or("RIGHT")
    {
        return false;
    }
    let title_threshold = match (a.line, b.line) {
        (x, y) if x == y => 0.5,
        (Some(x), Some(y)) if x.abs_diff(y) <= 3 => 0.7,
        _ => return false,
    };

    // Dice similarity on distinct words. Nearby anchors need a closer title match.
    fn similarity(a: &str, b: &str) -> f64 {
        if a.trim().eq_ignore_ascii_case(b.trim()) {
            return 1.0;
        }
        let words = |s: &str| {
            s.split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|s| s.len() > 1)
                .map(str::to_lowercase)
                .collect::<HashSet<_>>()
        };
        let (a, b) = (words(a), words(b));
        let shared = a.intersection(&b).count();
        if shared < 3 {
            return 0.0;
        }
        2.0 * shared as f64 / (a.len() + b.len()) as f64
    }
    similarity(&a.title, &b.title) >= title_threshold && similarity(&a.detail, &b.detail) >= 0.4
}

fn excerpt(root: &Path, file: &str, line: usize) -> Option<Vec<(usize, String)>> {
    use std::io::Read;
    use std::path::Component;
    let path = Path::new(file);
    if line == 0
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let source = root.join(path);
    if !source.symlink_metadata().ok()?.is_file()
        || !source
            .canonicalize()
            .ok()?
            .starts_with(root.canonicalize().ok()?)
    {
        return None;
    }
    let listed = std::process::Command::new("git")
        .current_dir(root)
        .args([
            "--literal-pathspecs",
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            file,
        ])
        .output()
        .ok()?;
    if !listed.status.success() || listed.stdout.is_empty() {
        return None;
    }
    let mut text = String::new();
    fs::File::open(source)
        .ok()?
        .take(512 * 1024)
        .read_to_string(&mut text)
        .ok()?;
    if text.contains('\0') {
        return None;
    }
    let rows: Vec<_> = text
        .lines()
        .enumerate()
        .skip(line.saturating_sub(5))
        .take(9)
        .map(|(n, s)| (n + 1, s.chars().take(500).collect()))
        .collect();
    rows.iter().any(|r| r.0 == line).then_some(rows)
}

struct Snapshot {
    status: WorkflowStatus,
    trace: Trace,
    failure: Option<WorkflowDiagnostic>,
}

pub(crate) struct StatusStore {
    owner: Arc<RunOwner>,
    started_instant: Instant,
    inner: Mutex<Snapshot>,
}

impl StatusStore {
    pub(crate) fn initialize(
        owner: Arc<RunOwner>,
        workflow: &CompiledWorkflow,
        default_max_rounds: usize,
        initial: WorkflowStatus,
    ) -> Result<Self, WorkflowDiagnostic> {
        let mut status = initial;
        let has_implementation = workflow
            .stages
            .iter()
            .any(|s| s.kind == StageKind::Implement);
        status.stages = workflow
            .stages
            .iter()
            .map(|st| {
                let max_r = if has_implementation
                    && matches!(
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

        let mut models = Vec::new();
        for stage in &workflow.stages {
            for role in &stage.roles {
                if let Some(model) = &role.spec.model {
                    models.push(RoleModel {
                        stage: stage.name.clone(),
                        role: role.name.clone(),
                        model: model.clone(),
                    });
                }
            }
        }
        let trace = Trace {
            workflow_kind: workflow.kind,
            models: Some(models),
            stages: workflow
                .stages
                .iter()
                .map(|s| Dependency {
                    id: s.name.clone(),
                    title: s.name.clone(),
                    requires: s.requires.clone(),
                    mode: Some(s.mode.as_str().to_owned()),
                    review_roles: Vec::new(),
                })
                .collect(),
            ..Trace::for_launch(owner.github.as_deref(), owner.follow_up.clone())
        };
        owner.save(&status, &trace).map_err(diagnostic)?;
        Ok(Self {
            owner,
            started_instant: Instant::now(),
            inner: Mutex::new(Snapshot {
                status,
                trace,
                failure: None,
            }),
        })
    }

    fn change<T>(&self, f: impl FnOnce(&mut WorkflowStatus, &mut Trace) -> T) -> T {
        let mut snapshot = self.inner.lock().unwrap();
        let Snapshot {
            status,
            trace,
            failure,
        } = &mut *snapshot;
        status.elapsed_ms = self.started_instant.elapsed().as_millis() as u64;
        let result = f(status, trace);
        if let Err(e) = self.owner.save(status, trace) {
            *failure = Some(diagnostic(e));
        }
        result
    }

    pub(crate) fn failure(&self) -> Option<WorkflowDiagnostic> {
        self.inner.lock().unwrap().failure.clone()
    }

    pub(crate) fn mutate(&self, f: impl FnOnce(&mut WorkflowStatus)) {
        self.change(|status, _| f(status))
    }

    fn begin(
        &self,
        stage: &str,
        role: &str,
        shard: Option<&str>,
        round: usize,
        command: Vec<String>,
    ) -> (usize, tempfile::TempPath) {
        let index = self.change(|status, trace| {
            trace.activities.push(Activity {
                stage: stage.to_owned(),
                role: role.to_owned(),
                shard: shard.map(str::to_owned),
                round,
                start_ms: status.elapsed_ms,
                end_ms: None,
                passed: None,
                command,
                response: None,
                live: LivePreview::default(),
            });
            trace.activities.len() - 1
        });
        let path = self.owner.db.live_path(&self.owner.id, index);
        (index, tempfile::TempPath::try_from_path(path).unwrap())
    }

    fn begin_agent(&self, req: &AgentTurnRequest<'_>) -> (usize, tempfile::TempPath) {
        self.begin(
            req.stage_name,
            &req.role.name,
            req.shard_id,
            req.round,
            req.command_args(),
        )
    }

    fn end(&self, index: usize, passed: Option<bool>, response: Option<serde_json::Value>) {
        self.change(|status, trace| {
            let activity = &mut trace.activities[index];
            activity.end_ms = Some(status.elapsed_ms);
            activity.passed = passed;
            activity.response = response;
        })
    }

    pub async fn turn<T>(
        &self,
        req: &AgentTurnRequest<'_>,
        run: impl AsyncFnOnce(
            &AgentTurnRequest<'_>,
            &Path,
            &mut AgentOutput,
        ) -> Result<T, AgentCallError>,
        response: impl FnOnce(&T) -> Option<serde_json::Value>,
    ) -> Result<T, AgentCallError> {
        let (index, path) = self.begin_agent(req);
        let mut captured = AgentOutput::new(req);
        let result = run(req, &path, &mut captured).await;
        let mut response = result.as_ref().ok().and_then(response);
        captured.attach(&mut response);
        self.end(
            index,
            (!matches!(result, Err(AgentCallError::Cancelled))).then_some(result.is_ok()),
            response,
        );
        result
    }

    pub async fn research(
        &self,
        req: &AgentTurnRequest<'_>,
        defaults: &WorkflowDefaults,
    ) -> Result<ResearchOutput, AgentCallError> {
        let (index, path) = self.begin_agent(req);
        let mut captured = AgentOutput::new(req);
        let mut attempted_script = None;
        let mut commands = CommandLog::new(req.secret_values, &path);
        let result = crate::runtime::run_research_turn(
            req,
            &path,
            &mut captured,
            defaults,
            &mut attempted_script,
            &mut commands,
        )
        .await;
        let mut response = result
            .as_ref()
            .ok()
            .and_then(|out| serde_json::to_value(out).ok());
        if let Some(script) = attempted_script {
            response.get_or_insert_with(|| serde_json::json!({}))["attemptedScript"] =
                script.into();
        }
        captured.attach(&mut response);
        commands.attach(&mut response);
        self.end(
            index,
            (!matches!(result, Err(AgentCallError::Cancelled)))
                .then_some(result.as_ref().is_ok_and(ResearchOutput::passed)),
            response,
        );
        result
    }

    pub async fn verify(&self, req: &VerifyRequest<'_>, round: usize) -> VerifyOutcome {
        let shard = match &req.target {
            VerifyTarget::Shard { shard_id, .. } => Some(*shard_id),
            _ => None,
        };
        let (index, path) = self.begin(&req.stage.name, "verify", shard, round, vec![]);
        let checks = self.inner.lock().unwrap().trace.regression_checks(shard);
        let mut replay = ReplayResults::default();
        replay.commands = CommandLog::new(&self.owner.secrets, &path);
        let result = match &checks {
            Ok(checks) => run_verify_with_replay(req, checks, &mut replay).await,
            Err(d) => VerifyOutcome::RuntimeError(vec![d.clone()]),
        };
        // Keep each check's result even when a later integration attempt replaces the task summary.
        let mut response = match &result {
            VerifyOutcome::Passed { summary } => Some(serde_json::json!({ "summary": summary })),
            VerifyOutcome::Failed { failures } => Some(serde_json::json!({ "failures": failures })),
            VerifyOutcome::GuardrailOrScopeViolation(diags)
            | VerifyOutcome::RuntimeError(diags) => {
                let failures: Vec<_> = diags.iter().map(|d| &d.message).collect();
                Some(serde_json::json!({ "failures": failures }))
            }
            VerifyOutcome::Cancelled => None,
        };
        if checks.is_ok_and(|c| !c.scripts.is_empty()) {
            response.get_or_insert_with(|| serde_json::json!({}))["replay"] =
                serde_json::json!(replay);
        }
        if !replay.scenarios.is_empty() {
            response.get_or_insert_with(|| serde_json::json!({}))["scenarios"] =
                serde_json::Value::Array(replay.scenarios);
        }
        replay.commands.attach(&mut response);
        self.end(
            index,
            (!matches!(result, VerifyOutcome::Cancelled))
                .then_some(matches!(result, VerifyOutcome::Passed { .. })),
            response,
        );
        result
    }

    pub(crate) fn record_pull_request(&self, pr: &PullRequest) {
        self.change(|_, trace| trace.pull_request = Some(pr.clone()));
    }

    // A rejected round's worktree can change or disappear before the review is opened.
    // Keep one private snapshot per round, outside SQLite. Excerpts remain the fallback.
    pub(crate) fn record_review_diff(&self, shard: &str, round: usize, diff: &str) {
        if diff.is_empty() || !crate::delivery::patch_fits(diff.as_bytes()) {
            return;
        }
        let patch = mask_secrets_and_controls(diff, &self.owner.secrets);
        let path = self.owner.db.review_path(&self.owner.id, shard, round);
        if crate::delivery::patch_fits(patch.as_bytes())
            && let Ok(mut file) = tempfile::NamedTempFile::new_in(path.parent().unwrap())
            && file.write_all(patch.as_bytes()).is_ok()
        {
            let _ = file.persist_noclobber(path);
        }
    }

    pub async fn review(
        &self,
        req: &AgentTurnRequest<'_>,
    ) -> Result<ReviewVerdict, AgentCallError> {
        let (index, path) = self.begin_agent(req);
        let mut captured = AgentOutput::new(req);
        let result = crate::runtime::run_review_turn(req, &path, &mut captured).await;
        let mut response = None;
        captured.attach(&mut response);
        self.end(
            index,
            (!matches!(result, Err(AgentCallError::Cancelled)))
                .then_some(result.as_ref().is_ok_and(ReviewVerdict::is_approved)),
            response,
        );
        if let Ok(verdict) = &result {
            let excerpts = verdict
                .findings
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    if i >= 32 || f.side.as_deref() == Some("LEFT") {
                        return None;
                    }
                    excerpt(req.worktree_dir, &f.file, f.line?)
                })
                .collect();
            self.change(|_, trace| {
                trace.reviews.push(Review {
                    role: req.role.name.clone(),
                    shard: req.shard_id.unwrap().to_owned(),
                    round: req.round,
                    verdict: verdict.clone(),
                    excerpts,
                })
            });
        }
        result
    }
    pub(crate) fn register_plan(&self, plan: &CompiledFlowPlan, default_max_rounds: usize) {
        self.change(|guard, trace| {
            guard.shards.clear();
            for (w_idx, wave) in plan.waves.iter().enumerate() {
                for shard in wave {
                    trace.shards.push(Dependency {
                        id: shard.id.clone(),
                        title: shard.title.clone(),
                        requires: shard.requires.clone(),
                        mode: None,
                        review_roles: shard.review_roles.clone(),
                    });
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
        })
    }

    pub(crate) fn finish(
        &self,
        state: WorkflowRunState,
        exit_code: i32,
        diags: Vec<WorkflowDiagnostic>,
    ) -> WorkflowStatus {
        let mut guard = self.inner.lock().unwrap().status.clone();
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
        guard
    }
}

pub fn load_workflow_status(
    repo_root: &Path,
    id: Option<&str>,
) -> Result<Option<WorkflowStatus>, Vec<WorkflowDiagnostic>> {
    if database_path(repo_root)
        .map_err(|e| vec![diagnostic(e)])?
        .is_file()
    {
        TaskDb::offline(repo_root, id).map_err(|e| vec![diagnostic(e)])
    } else {
        legacy_status(repo_root, id)
    }
}

/// Offline read-only query of the active or most recent `WorkflowStatus` for `repo_root`.
pub(crate) fn legacy_status(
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

    if !crate::tasks::valid_id(&target_id) {
        return Ok(None);
    }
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
        if crate::tasks::valid_id(id) && cache_root.join(id).join("status.json").is_file() {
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
