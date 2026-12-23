//! Shared, checkout-scoped task history. Git objects stay in Git.
use crate::data::data_dir;
use crate::push::OpenedPullRequest;
use crate::sandbox::workflow_cache_root;
use crate::status::{RebaseVerification, Trace, WorkflowRunState, WorkflowStatus, legacy_status};
use crate::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use anyhow::{Context, Result, ensure};
use fs2::FileExt;
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior, params,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use spectl_core::evidence::mask_secrets_and_controls;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
pub struct TaskDb(PathBuf);

/// One version of a task. Asking the agent for changes adds a version to the same task.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    /// The run ID of the first version.
    pub task_id: String,
    pub source: String,
    pub branch: String,
    pub revision: i64,
    pub host_state: String,
    pub delivery: String,
    pub candidate_sha: Option<String>,
    pub status: WorkflowStatus,
    pub trace: Trace,
}

pub(crate) fn diagnostic(error: impl std::fmt::Display) -> WorkflowDiagnostic {
    WorkflowDiagnostic::new(WorkflowDiagnosticCode::WorktreeError, error.to_string())
}

pub fn database_path(root: &Path) -> Result<PathBuf> {
    let cache = workflow_cache_root(root).map_err(|e| anyhow::anyhow!(e.message))?;
    Ok(data_dir()?
        .join("workflows")
        .join(cache.file_name().unwrap())
        .join("tasks.sqlite3"))
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn lock(path: &Path) -> Result<File> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    file.try_lock_exclusive()?;
    Ok(file)
}

fn connect(path: &Path, write: bool) -> Result<Connection> {
    let flags = if write {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(Duration::from_secs(3))?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    ensure!(
        version == 1 || (version == 0 && write),
        "Unsupported task database version {version}"
    );
    if write {
        conn.execute_batch("PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;")?;
    }
    Ok(conn)
}

fn existing_request(conn: &Connection, key: &str, digest: &str) -> Result<Option<String>> {
    let previous = conn
        .query_row(
            "SELECT id,request_digest FROM runs WHERE request_key=?1",
            [key],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?;
    let Some((id, hash)) = previous else {
        ensure!(
            !conn
                .prepare("SELECT 1 FROM deleted_requests WHERE request_key=?1")?
                .exists([key])?,
            "This task was deleted. Start a new task to run it again."
        );
        return Ok(None);
    };
    ensure!(
        digest == hash,
        "The request key was already used with different inputs."
    );
    Ok(Some(id))
}

fn add_versions(tx: &Transaction) -> Result<()> {
    tx.execute_batch(
        "ALTER TABLE runs ADD COLUMN task_id TEXT;
        CREATE INDEX versions ON runs(task_id);",
    )?;
    // Follow-ups used to be separate tasks. Join each one to the task it continued.
    let follow_ups = tx
        .prepare(
            "SELECT id,json_extract(trace,'$.followUp.runId') FROM runs
             WHERE json_extract(trace,'$.followUp.runId') IS NOT NULL ORDER BY started_ms,id",
        )?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, previous) in follow_ups {
        tx.execute(
            "UPDATE runs SET task_id=(SELECT COALESCE(task_id,id) FROM runs WHERE id=?2)
             WHERE id=?1",
            [id, previous],
        )?;
    }
    Ok(())
}

const SUMMARY: &str = "r.id,r.source,r.host,r.delivery,
    json_extract(r.status,'$.goal'),json_extract(r.status,'$.workflowType'),
    json_extract(r.status,'$.state'),json_extract(r.status,'$.startedAt'),
    json_extract(r.trace,'$.workflowKind'),
    (SELECT json_extract(value,'$.state') FROM json_each(r.status,'$.stages')
     WHERE json_extract(value,'$.kind')='review'
     ORDER BY json_extract(value,'$.state')='FAST_FAIL' DESC LIMIT 1)";

fn summary(row: &Row) -> rusqlite::Result<Value> {
    let s = |i| row.get::<_, String>(i);
    let optional = |i| row.get::<_, Option<String>>(i);
    Ok(json!({
        "runId": s(0)?, "source": s(1)?, "hostState": s(2)?, "delivery": s(3)?,
        "goal": s(4)?, "workflowType": s(5)?, "state": s(6)?, "startedAt": s(7)?,
        "workflowKind": optional(8)?, "reviewState": optional(9)?
    }))
}

impl TaskDb {
    pub(crate) fn previous_run(&self, key: &str, digest: &str) -> Result<Option<String>> {
        existing_request(&connect(&self.0, false)?, key, digest)
    }
    pub fn open(root: &Path, secrets: &[String]) -> Result<Self> {
        let path = database_path(root)?;
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
        }
        let mut conn = connect(&path, true)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        }
        conn.execute_batch("PRAGMA journal_mode=WAL;")?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 0 {
            tx.execute_batch(
                "CREATE TABLE runs(
                id TEXT PRIMARY KEY, started_ms INTEGER NOT NULL,
                source TEXT NOT NULL, branch TEXT NOT NULL, revision INTEGER NOT NULL DEFAULT 1,
                host TEXT NOT NULL, delivery TEXT NOT NULL DEFAULT 'unavailable', candidate TEXT,
                status TEXT NOT NULL, trace TEXT NOT NULL DEFAULT '{}',
                request_key TEXT UNIQUE, request_digest TEXT
            );
            CREATE INDEX recent ON runs(started_ms DESC,id DESC);
            PRAGMA user_version=1;",
            )?;
            let cache = workflow_cache_root(root).map_err(|e| anyhow::anyhow!(e.message))?;
            if cache.is_dir() {
                for entry in fs::read_dir(&cache)? {
                    let entry = entry?;
                    let id = entry.file_name().to_string_lossy().into_owned();
                    if !valid_id(&id) || !entry.file_type()?.is_dir() {
                        continue;
                    }
                    if let Ok(Some(status)) = legacy_status(root, Some(&id))
                        && status.run_id == id
                    {
                        let ts = chrono::DateTime::parse_from_rfc3339(&status.started_at)
                            .map(|t| t.timestamp_millis())
                            .unwrap_or(0);
                        let host = if status.state == WorkflowRunState::Running {
                            "interrupted"
                        } else {
                            "finished"
                        };
                        tx.execute(
                            "INSERT INTO runs(id,started_ms,source,branch,host,status)
                            VALUES(?1,?2,'legacy','',?3,?4)",
                            params![id, ts, host, masked(&status, secrets)?],
                        )?;
                    }
                }
            }
        }
        // Deleting task history must not let a retried launch start another agent.
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS deleted_requests(request_key TEXT PRIMARY KEY);",
        )?;
        if !tx
            .prepare("SELECT 1 FROM pragma_table_info('runs') WHERE name='task_id'")?
            .exists([])?
        {
            add_versions(&tx)?;
        }
        tx.commit()?;
        let db = Self(path);
        db.recover(root)?;
        Ok(db)
    }

    pub(crate) fn offline(root: &Path, id: Option<&str>) -> Result<Option<WorkflowStatus>> {
        let path = database_path(root)?;
        let conn = connect(&path, false)?;
        let data: Option<String> = conn
            .query_row(
                "SELECT status FROM runs WHERE ?1 IS NULL OR id=?1
            ORDER BY started_ms DESC,id DESC LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(data.map(|s| serde_json::from_str(&s)).transpose()?)
    }

    /// The latest tasks. Each one has the state of its merged version, or of its latest one.
    pub fn list(&self) -> Result<Vec<Value>> {
        let conn = connect(&self.0, false)?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SUMMARY},t.id,json_extract(t.status,'$.goal'),
            json_extract(t.trace,'$.githubSource'),json_extract(t.trace,'$.openedPullRequest'),
            (SELECT SUM(revision) FROM runs WHERE id=t.id OR task_id=t.id),
            (SELECT COUNT(*) FROM runs v WHERE (v.id=t.id OR v.task_id=t.id)
             AND (v.started_ms,v.id)<=(r.started_ms,r.id)),
            r.delivery<>'landed' AND EXISTS(
                SELECT 1 FROM runs v WHERE (v.id=t.id OR v.task_id=t.id)
                AND v.delivery='pending_review' AND v.started_ms>COALESCE(
                    (SELECT started_ms FROM runs
                     WHERE id=json_extract(t.trace,'$.openedPullRequest.runId')),-1))
            FROM runs t JOIN runs r ON r.id=(
                SELECT id FROM runs v WHERE v.id=t.id OR v.task_id=t.id
                ORDER BY v.delivery='landed' DESC,v.started_ms DESC,v.id DESC LIMIT 1)
            WHERE t.task_id IS NULL ORDER BY r.started_ms DESC,r.id DESC LIMIT 100"
        ))?;
        let mut rows = stmt.query([])?;
        let mut tasks = Vec::new();
        while let Some(row) = rows.next()? {
            let mut task = summary(row)?;
            task["runId"] = json!(row.get::<_, String>(10)?);
            task["goal"] = json!(row.get::<_, String>(11)?);
            for (key, column) in [("githubSource", 12), ("openedPullRequest", 13)] {
                if let Some(value) = row.get::<_, Option<String>>(column)? {
                    task[key] = serde_json::from_str(&value)?;
                }
            }
            task["revision"] = json!(row.get::<_, i64>(14)?);
            task["version"] = json!(row.get::<_, i64>(15)?);
            task["pending"] = json!(row.get::<_, bool>(16)?);
            tasks.push(task);
        }
        Ok(tasks)
    }

    /// Every version of a task, oldest first, and the task's revision.
    pub fn versions(&self, task_id: &str) -> Result<(Vec<Value>, i64)> {
        let conn = connect(&self.0, false)?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SUMMARY},json_extract(r.trace,'$.followUp.runId'),r.revision,
             json_extract(r.status,'$.diagnostics[0].message') FROM runs r
             WHERE r.id=?1 OR r.task_id=?1 ORDER BY r.started_ms,r.id"
        ))?;
        let mut rows = stmt.query([task_id])?;
        let mut versions = Vec::new();
        let mut revision = 0;
        while let Some(row) = rows.next()? {
            let mut version = summary(row)?;
            version["previousRunId"] = json!(row.get::<_, Option<String>>(10)?);
            version["failure"] = json!(row.get::<_, Option<String>>(12)?);
            revision += row.get::<_, i64>(11)?;
            versions.push(version);
        }
        Ok((versions, revision))
    }

    // Only the current preview is shared across processes. Never put it in the history.
    pub(crate) fn live_path(&self, id: &str, index: usize) -> PathBuf {
        self.0.with_file_name(format!("{id}.{index}.live"))
    }

    pub(crate) fn review_path(&self, id: &str, shard: &str, round: usize) -> PathBuf {
        // Keep arbitrary shard names out of paths, including on case-insensitive filesystems.
        let key = Sha256::digest(shard);
        self.0.with_file_name(format!("{id}.{round}.{key:x}.patch"))
    }

    pub fn contains(&self, id: &str) -> Result<bool> {
        Ok(connect(&self.0, false)?
            .prepare("SELECT 1 FROM runs WHERE id=?1")?
            .exists([id])?)
    }

    pub fn review_patch(&self, id: &str, shard: &str, round: usize) -> Result<Option<String>> {
        ensure!(valid_id(id), "Invalid run ID.");
        let path = self.review_path(id, shard, round);
        if !path.symlink_metadata().is_ok_and(|m| m.is_file()) || !self.contains(id)? {
            return Ok(None);
        }
        Ok(Some(fs::read_to_string(path)?))
    }

    pub fn get(&self, id: &str) -> Result<Option<Task>> {
        let conn = connect(&self.0, false)?;
        let mut stmt = conn.prepare(
            "SELECT source,branch,revision,host,delivery,candidate,status,trace,
             COALESCE(task_id,id) FROM runs WHERE id=?1",
        )?;
        let mut rows = stmt.query([id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let mut trace: Trace = serde_json::from_str(&row.get::<_, String>(7)?)?;
        let host_state: String = row.get(3)?;
        if host_state == "running" && valid_id(id) {
            for (index, output) in trace.active_outputs() {
                if let Ok(bytes) = fs::read(self.live_path(id, index))
                    && let Ok(preview) = serde_json::from_slice(&bytes)
                {
                    *output = preview;
                }
            }
        }
        Ok(Some(Task {
            task_id: row.get(8)?,
            source: row.get(0)?,
            branch: row.get(1)?,
            revision: row.get(2)?,
            host_state,
            delivery: row.get(4)?,
            candidate_sha: row.get(5)?,
            status: serde_json::from_str(&row.get::<_, String>(6)?)?,
            trace,
        }))
    }

    pub fn stop(&self, id: &str) -> Result<()> {
        let conn = connect(&self.0, true)?;
        ensure!(
            conn.execute(
                "UPDATE runs SET host='stopping',revision=revision+1
            WHERE id=?1 AND host IN ('running','stopping')",
                [id]
            )? == 1,
            "This task cannot be stopped."
        );
        Ok(())
    }

    /// Deletes a task with all its versions.
    pub fn delete(&self, task_id: &str, revision: i64) -> Result<()> {
        ensure!(self.contains(task_id)?, "Task not found.");
        let _review = self.review_lock(task_id)?;
        let files = fs::read_dir(self.0.parent().unwrap())?;
        let mut conn = connect(&self.0, true)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let deletable: bool = tx.query_row(
            "SELECT COALESCE(SUM(revision)=?2 AND MIN(host IN ('finished','interrupted')
             AND delivery NOT IN ('landing','rebasing')),0)
             FROM runs WHERE (id=?1 AND task_id IS NULL) OR task_id=?1",
            params![task_id, revision],
            |row| row.get(0),
        )?;
        ensure!(
            deletable,
            "Task changed, is still active or was already deleted. Refresh and try again."
        );
        let versions = tx
            .prepare("DELETE FROM runs WHERE id=?1 OR task_id=?1 RETURNING id,request_key")?
            .query_map([task_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (_, key) in &versions {
            if let Some(key) = key {
                tx.execute("INSERT INTO deleted_requests VALUES(?1)", [key])?;
            }
        }
        tx.commit()?;

        // Review snapshots are private to these runs. Leave Git refs and worktrees intact.
        for entry in files.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let owned = versions.iter().any(|(id, _)| {
                name.strip_prefix(id.as_str())
                    .is_some_and(|rest| rest.starts_with('.'))
            });
            if owned && (name.ends_with(".patch") || name.ends_with(".live")) {
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(())
    }

    pub(crate) fn delivery_lock(&self) -> Result<File> {
        lock(&self.0.with_file_name("delivery.lock"))
            .context("Another task is updating this checkout.")
    }

    pub(crate) fn delivery(&self, id: &str, from: &str, to: &str, branch: &str) -> Result<()> {
        let conn = connect(&self.0, true)?;
        ensure!(
            conn.execute(
                "UPDATE runs SET delivery=?1,branch=?4,revision=revision+1 WHERE id=?2 AND delivery=?3
            AND host='finished' AND source='web'",
                params![to, id, from, branch]
            )? == 1,
            "Task delivery has changed."
        );
        Ok(())
    }

    pub(crate) fn save_rebase(
        &self,
        id: &str,
        previous: &str,
        candidate: &str,
        verification: &RebaseVerification,
        branch: &str,
    ) -> Result<()> {
        let conn = connect(&self.0, true)?;
        ensure!(
            conn.execute(
                "UPDATE runs SET candidate=?1,trace=json_set(trace,'$.rebase',json(?2)),
                 delivery='pending_review',branch=?5,revision=revision+1
                 WHERE id=?3 AND candidate=?4 AND delivery='rebasing' AND host='finished' AND source='web'",
                params![candidate, serde_json::to_string(verification)?, id, previous, branch]
            )? == 1,
            "Task delivery has changed."
        );
        Ok(())
    }

    pub(crate) fn rebase_lock(&self, id: &str) -> Result<File> {
        ensure!(valid_id(id), "Invalid run ID");
        lock(&self.0.with_file_name(format!("{id}.rebase.lock")))
            .context("This candidate is already being verified.")
    }

    // The runner can still own its lease during worktree cleanup after publishing "finished".
    // Serialize deletion with submissions to GitHub separately. Both check the stored run state.
    pub(crate) fn review_lock(&self, id: &str) -> Result<File> {
        ensure!(valid_id(id), "Invalid run ID");
        lock(&self.0.with_file_name(format!("{id}.review.lock")))
            .context("A GitHub submission or deletion is already in progress.")
    }

    // The PR belongs to the whole task, so keep it with the first version.
    pub(crate) fn opened_pull_request(&self, task_id: &str) -> Result<Option<OpenedPullRequest>> {
        Ok(self
            .get(task_id)?
            .context("Task not found.")?
            .trace
            .opened_pull_request)
    }

    pub(crate) fn save_opened_pull_request(
        &self,
        task_id: &str,
        pull_request: &OpenedPullRequest,
    ) -> Result<()> {
        let conn = connect(&self.0, true)?;
        ensure!(
            conn.execute(
                "UPDATE runs SET trace=json_set(trace,'$.openedPullRequest',json(?1)),
                 revision=revision+1 WHERE id=?2",
                params![serde_json::to_string(pull_request)?, task_id]
            )? == 1,
            "Task not found."
        );
        Ok(())
    }

    pub(crate) fn save_pr_review(
        &self,
        id: &str,
        revision: i64,
        review: &crate::pull_request::PublishedReview,
    ) -> Result<()> {
        let conn = connect(&self.0, true)?;
        ensure!(
            conn.execute(
                "UPDATE runs SET trace=json_insert(trace,'$.pullRequest.reviews[#]',json(?1)),
                revision=revision+1 WHERE id=?2 AND revision=?3 AND host='finished'",
                params![serde_json::to_string(review)?, id, revision]
            )? == 1,
            "Task changed after submission."
        );
        Ok(())
    }

    pub(crate) fn owner_lock(&self, id: &str) -> Result<File> {
        ensure!(valid_id(id), "Invalid run ID");
        lock(&self.0.with_file_name(format!("{id}.lock")))
    }

    pub fn recover(&self, root: &Path) -> Result<()> {
        let conn = connect(&self.0, true)?;
        let mut stmt = conn.prepare(
            "SELECT id,delivery FROM runs
 WHERE host IN ('running','stopping','finalizing') OR delivery IN ('landing','rebasing')",
        )?;
        let ids = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, delivery) in ids {
            let lock = if delivery == "rebasing" {
                self.rebase_lock(&id)
            } else {
                self.owner_lock(&id)
            };
            let Ok(_owner) = lock else {
                continue;
            };
            let Some(mut task) = self.get(&id)? else {
                continue;
            };
            if task.delivery != delivery {
                continue;
            }
            if task.delivery == "rebasing" {
                self.delivery(&id, "rebasing", "pending_review", &task.branch)?;
            } else if task.delivery == "landing" {
                if let Ok(_guard) = self.delivery_lock() {
                    let landed = crate::delivery::local_branches(root)?.iter().any(|b| {
                        b.name == task.branch && Some(&b.head_sha) == task.candidate_sha.as_ref()
                    });
                    self.delivery(
                        &id,
                        "landing",
                        if landed { "landed" } else { "pending_review" },
                        &task.branch,
                    )?;
                }
            } else if task.status.state == WorkflowRunState::Running {
                for (index, _) in task.trace.active_outputs() {
                    let _ = fs::remove_file(self.live_path(&id, index));
                }
                let mut status = task.status;
                status.state = WorkflowRunState::Error;
                status.exit_code = 3;
                status.current_stage = None;
                status
                    .diagnostics
                    .push(diagnostic("The workflow process exited before completion."));
                conn.execute(
                    "UPDATE runs SET status=?1,host='interrupted',revision=revision+1
                    WHERE id=?2 AND revision=?3",
                    params![serde_json::to_string(&status)?, id, task.revision],
                )?;
            }
        }
        Ok(())
    }
}

pub(crate) struct RunOwner {
    pub db: TaskDb,
    pub id: String,
    pub branch: String,
    pub web: bool,
    pub github: Option<Arc<crate::github::Reference>>,
    pub follow_up: Option<crate::delivery::FollowUp>,
    pub secrets: Vec<String>,
    conn: Mutex<Connection>,
    _lock: File,
}

pub(crate) enum Reservation {
    New(Arc<RunOwner>),
    Existing(String),
}

fn masked(value: &impl Serialize, secrets: &[String]) -> Result<String> {
    fn visit(v: &mut serde_json::Value, secrets: &[String]) {
        match v {
            serde_json::Value::String(s) => *s = mask_secrets_and_controls(s, secrets),
            serde_json::Value::Array(a) => a.iter_mut().for_each(|v| visit(v, secrets)),
            serde_json::Value::Object(m) => {
                for (key, child) in m {
                    // Mask human-authored text without changing identifiers, enums or Git object IDs.
                    if !matches!(
                        key.as_str(),
                        "apiVersion"
                            | "kind"
                            | "workflowKind"
                            | "runId"
                            | "startedAt"
                            | "baseGitSha"
                            | "baselineManifestDigest"
                            | "integratedCommitSha"
                            | "severity"
                            | "state"
                            | "mode"
                            | "code"
                    ) {
                        visit(child, secrets);
                    }
                }
            }
            _ => (),
        }
    }
    let mut v = serde_json::to_value(value)?;
    visit(&mut v, secrets);
    Ok(serde_json::to_string(&v)?)
}

impl RunOwner {
    pub fn reserve(
        root: &Path,
        status: &WorkflowStatus,
        branch: String,
        request: Option<(&str, &str)>,
        github: Option<Arc<crate::github::Reference>>,
        follow_up: Option<crate::delivery::FollowUp>,
        secrets: Vec<String>,
    ) -> Result<Reservation> {
        let db = TaskDb::open(root, &secrets)?;
        let id = status.run_id.clone();
        let lease = db.owner_lock(&id)?;
        let web = request.is_some();
        let mut conn = connect(&db.0, true)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some((key, digest)) = request
            && let Some(id) = existing_request(&tx, key, digest)?
        {
            return Ok(Reservation::Existing(id));
        }
        let task_id = follow_up
            .as_ref()
            .map(|f| {
                tx.query_row(
                    "SELECT COALESCE(task_id,id) FROM runs WHERE id=?1",
                    [&f.feedback.run_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .context("Task not found.")
            })
            .transpose()?;
        ensure!(
            !tx.prepare(
                "SELECT 1 FROM runs WHERE (id=?1 OR task_id=?1)
                 AND host NOT IN ('finished','interrupted')"
            )?
            .exists([&task_id])?,
            "An agent is already working on this task."
        );
        tx.execute(
            "INSERT INTO runs(id,started_ms,source,branch,host,status,request_key,request_digest,trace,task_id)
            VALUES(?1,?2,?3,?4,'running',?5,?6,?7,?8,?9)",
            params![
                id,
                chrono::Utc::now().timestamp_millis(),
                if web { "web" } else { "cli" },
                branch,
                masked(status, &secrets)?,
                request.map(|r| r.0),
                request.map(|r| r.1),
                masked(&Trace::for_launch(github.as_deref(), follow_up.clone()), &secrets)?,
                task_id,
            ],
        )?;
        tx.commit()?;
        Ok(Reservation::New(Arc::new(Self {
            db,
            id,
            branch,
            web,
            github,
            follow_up,
            secrets,
            conn: Mutex::new(conn),
            _lock: lease,
        })))
    }

    pub fn stopping(&self) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT host='stopping' FROM runs WHERE id=?1",
            [&self.id],
            |r| r.get(0),
        )?)
    }

    pub fn save(&self, status: &WorkflowStatus, trace: &Trace) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        ensure!(
            conn.execute(
                "UPDATE runs SET status=?1,trace=?2,revision=revision+1
            WHERE id=?3 AND host IN ('running','stopping')",
                params![
                    masked(status, &self.secrets)?,
                    masked(trace, &self.secrets)?,
                    self.id
                ]
            )? == 1,
            "The workflow is no longer running."
        );
        Ok(())
    }

    pub fn finalize(&self) -> Result<bool> {
        Ok(self.conn.lock().unwrap().execute(
            "UPDATE runs SET host='finalizing',revision=revision+1
            WHERE id=?1 AND host='running'",
            [&self.id],
        )? == 1)
    }

    pub fn complete(
        &self,
        status: &WorkflowStatus,
        delivery: &str,
        candidate: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        ensure!(conn.execute("UPDATE runs SET status=?1,host='finished',delivery=?2,candidate=?3,revision=revision+1
            WHERE id=?4 AND host IN ('running','stopping','finalizing')",params![
            masked(status,&self.secrets)?,delivery,candidate,self.id])?==1,"Could not finish workflow.");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earlier_follow_up_tasks_become_versions_of_the_task_they_continued() {
        let mut conn = Connection::open_in_memory().unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute_batch(
            r#"CREATE TABLE runs(id TEXT PRIMARY KEY, started_ms INTEGER, trace TEXT);
            INSERT INTO runs VALUES
                ('third',3,'{"followUp":{"runId":"second"}}'),
                ('second',2,'{"followUp":{"runId":"first"}}'),
                ('first',1,'{}'),
                ('orphan',4,'{"followUp":{"runId":"deleted"}}');"#,
        )
        .unwrap();
        add_versions(&tx).unwrap();
        let tasks = tx
            .prepare("SELECT id,task_id FROM runs ORDER BY started_ms")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<(String, Option<String>)>>>()
            .unwrap();
        let expected = [
            ("first", None),
            ("second", Some("first")),
            ("third", Some("first")),
            ("orphan", None),
        ];
        assert_eq!(
            tasks,
            expected.map(|(id, task)| (id.to_owned(), task.map(str::to_owned)))
        );
    }
}
