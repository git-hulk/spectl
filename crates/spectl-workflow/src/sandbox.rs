use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use crate::guardrail::git_rev_parse_head;
use spectl_core::compiler::sha256_prefixed;
use std::collections::BTreeMap;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Reserved set of free local loopback TCP ports for a single shard verification run.
pub struct PortLease {
    ports: Vec<u16>,
    listeners: Vec<TcpListener>,
}

impl PortLease {
    pub fn ports(&self) -> &[u16] {
        &self.ports
    }

    /// Drop held listeners right before spawning verification processes and return the leased port numbers.
    pub fn release(mut self) -> Vec<u16> {
        self.listeners.clear();
        self.ports
    }
}

/// Simultaneously bind `count` distinct free loopback TCP ports.
pub fn lease_ports(count: usize) -> Result<PortLease, WorkflowDiagnostic> {
    let mut ports = Vec::with_capacity(count);
    let mut listeners = Vec::with_capacity(count);

    for _ in 0..count {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::ServiceStartFailed,
                format!("failed to lease free local TCP port: {e}"),
            )
        })?;
        let port = listener
            .local_addr()
            .map_err(|e| {
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::ServiceStartFailed,
                    format!("failed to inspect leased local TCP port: {e}"),
                )
            })?
            .port();
        ports.push(port);
        listeners.push(listener);
    }

    Ok(PortLease { ports, listeners })
}

/// Expand `${PORT_0}`, `${PORT_1}`, ..., `${SHARD_ID}`, and `${WORKTREE_DIR}` placeholders in `shardEnv`.
pub fn expand_shard_env(
    templates: &BTreeMap<String, String>,
    ports: &[u16],
    shard_id: &str,
    worktree_dir: &Path,
) -> BTreeMap<String, String> {
    let wt_str = worktree_dir.to_string_lossy();
    let mut out = BTreeMap::new();

    for (key, tmpl) in templates {
        let mut rendered = tmpl
            .replace("${SHARD_ID}", shard_id)
            .replace("${WORKTREE_DIR}", &wt_str);
        for (idx, port) in ports.iter().enumerate() {
            let token = format!("${{PORT_{idx}}}");
            rendered = rendered.replace(&token, &port.to_string());
        }
        out.insert(key.clone(), rendered);
    }

    out
}

/// Resolve the out-of-tree cache directory for all runs of `repo_root`:
/// `$XDG_CACHE_HOME/spectl/workflows/<repo-id>` (or `~/Library/Caches/spectl/workflows/<repo-id>` on macOS).
pub fn workflow_cache_root(repo_root: &Path) -> Result<PathBuf, WorkflowDiagnostic> {
    let canon_repo = fs::canonicalize(repo_root).map_err(|e| {
        WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::WorktreeError,
            format!(
                "failed to canonicalize repository '{}': {e}",
                repo_root.display()
            ),
        )
    })?;

    let base_cache = if let Ok(xdg) = std::env::var("XDG_CACHE_HOME")
        && !xdg.trim().is_empty()
    {
        PathBuf::from(xdg)
    } else {
        let home = std::env::var("HOME").map_err(|_| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                "neither XDG_CACHE_HOME nor HOME is set in environment",
            )
        })?;
        if cfg!(target_os = "macos") {
            PathBuf::from(home).join("Library").join("Caches")
        } else {
            PathBuf::from(home).join(".cache")
        }
    };

    let repo_name = canon_repo
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("repo");
    let digest = sha256_prefixed(canon_repo.to_string_lossy().as_bytes());
    let short_hash = digest.strip_prefix("sha256:").unwrap_or(&digest);
    let repo_id = format!("{repo_name}-{}", &short_hash[..12.min(short_hash.len())]);

    Ok(base_cache.join("spectl").join("workflows").join(repo_id))
}

/// Out-of-tree `git worktree` sandbox managing integration and per-shard branches for a single workflow run.
pub struct WorktreeSandbox {
    repo_root: PathBuf,
    run_id: String,
    run_dir: PathBuf,
    integration_dir: PathBuf,
    integration_branch: String,
    base_git_sha: String,
    shard_branches: Vec<(PathBuf, String)>,
    cleaned: bool,
}

impl WorktreeSandbox {
    pub fn create(
        repo_root: &Path,
        run_id: &str,
        require_clean_for_commit: bool,
    ) -> Result<Self, WorkflowDiagnostic> {
        let canon_repo = fs::canonicalize(repo_root).map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!(
                    "failed to canonicalize repository '{}': {e}",
                    repo_root.display()
                ),
            )
        })?;

        if require_clean_for_commit && is_working_tree_dirty(&canon_repo)? {
            return Err(WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::GuardrailViolation,
                "--commit requires a clean main working tree without uncommitted changes",
            ));
        }

        let base_git_sha = git_rev_parse_head(&canon_repo)?;
        Self::create_at(&canon_repo, run_id, &base_git_sha)
    }

    pub(crate) fn create_at(
        canon_repo: &Path,
        run_id: &str,
        base_git_sha: &str,
    ) -> Result<Self, WorkflowDiagnostic> {
        let cache_root = workflow_cache_root(canon_repo)?;
        let run_dir = cache_root.join(run_id);
        let integration_dir = run_dir.join("integration");
        let integration_branch = format!("spectl-wf/{run_id}/integration");

        fs::create_dir_all(run_dir.join("shards")).map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!(
                    "failed to create workflow run cache directory '{}': {e}",
                    run_dir.display()
                ),
            )
        })?;

        run_git(
            canon_repo,
            &[
                "worktree",
                "add",
                "-b",
                &integration_branch,
                integration_dir.to_string_lossy().as_ref(),
                base_git_sha,
            ],
            "create integration worktree",
        )?;

        Ok(Self {
            repo_root: canon_repo.to_owned(),
            run_id: run_id.to_string(),
            run_dir,
            integration_dir,
            integration_branch,
            base_git_sha: base_git_sha.to_owned(),
            shard_branches: Vec::new(),
            cleaned: false,
        })
    }

    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }

    pub fn integration_dir(&self) -> &Path {
        &self.integration_dir
    }

    pub fn base_git_sha(&self) -> &str {
        &self.base_git_sha
    }

    pub fn current_integration_sha(&self) -> Result<String, WorkflowDiagnostic> {
        git_rev_parse_head(&self.integration_dir)
    }

    pub fn create_shard_worktree(&mut self, shard_id: &str) -> Result<PathBuf, WorkflowDiagnostic> {
        let base_sha = self.current_integration_sha()?;
        let shard_dir = self.run_dir.join("shards").join(shard_id);
        let shard_branch = format!("spectl-wf/{}/shard-{shard_id}", self.run_id);

        if shard_dir.exists() {
            let _ = run_git(
                &self.repo_root,
                &[
                    "worktree",
                    "remove",
                    "--force",
                    shard_dir.to_string_lossy().as_ref(),
                ],
                "remove stale shard worktree",
            );
            let _ = fs::remove_dir_all(&shard_dir);
            let _ = run_git(
                &self.repo_root,
                &["branch", "-D", &shard_branch],
                "delete stale shard branch",
            );
        }

        run_git(
            &self.repo_root,
            &[
                "worktree",
                "add",
                "-b",
                &shard_branch,
                shard_dir.to_string_lossy().as_ref(),
                &base_sha,
            ],
            "create shard worktree",
        )?;

        self.shard_branches.push((shard_dir.clone(), shard_branch));
        Ok(shard_dir)
    }

    /// Build a single-shard candidate without losing the implementer's test-only index.
    pub(crate) fn integrate_fix(
        &self,
        shard_dir: &Path,
        shard_id: &str,
        subject: &str,
    ) -> Result<String, WorkflowDiagnostic> {
        let tests = run_git(shard_dir, &["write-tree"], "save staged regression tests")?;
        let commit = self
            .commit_shard_changes(shard_dir, shard_id, subject)?
            .ok_or_else(|| {
                WorkflowDiagnostic::new(WorkflowDiagnosticCode::WorktreeError, "no fix to verify")
            })?;
        // Keep all edits on disk for rework, with just the original tests staged.
        run_git(
            shard_dir,
            &["reset", "--soft", &self.base_git_sha],
            "restore shard base",
        )?;
        run_git(
            shard_dir,
            &["read-tree", &tests],
            "restore staged regression tests",
        )?;
        self.integrate_shard(&commit, shard_id)
    }

    pub(crate) fn discard_fix(&self) -> Result<(), WorkflowDiagnostic> {
        run_git(
            &self.integration_dir,
            &["reset", "--hard", &self.base_git_sha],
            "discard failed candidate in the isolated integration worktree",
        )?;
        Ok(())
    }

    pub fn commit_shard_changes(
        &self,
        shard_dir: &Path,
        shard_id: &str,
        subject: &str,
    ) -> Result<Option<String>, WorkflowDiagnostic> {
        run_git(shard_dir, &["add", "-A"], "stage shard changes")?;

        let status_out = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(shard_dir)
            .output()
            .map_err(|e| {
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::WorktreeError,
                    format!("failed to inspect shard git status: {e}"),
                )
            })?;
        if String::from_utf8_lossy(&status_out.stdout)
            .trim()
            .is_empty()
        {
            return Ok(None);
        }

        run_git(
            shard_dir,
            &[
                "-c",
                "user.name=spectl-workflow",
                "-c",
                "user.email=spectl-workflow@local",
                "commit",
                "-m",
                subject,
            ],
            &format!("commit shard '{shard_id}'"),
        )?;

        git_rev_parse_head(shard_dir).map(Some)
    }

    pub fn integrate_shard(
        &self,
        shard_commit_sha: &str,
        shard_id: &str,
    ) -> Result<String, WorkflowDiagnostic> {
        let res = run_git(
            &self.integration_dir,
            &[
                "-c",
                "user.name=spectl-workflow",
                "-c",
                "user.email=spectl-workflow@local",
                "cherry-pick",
                shard_commit_sha,
            ],
            &format!("cherry-pick shard '{shard_id}' onto integration branch"),
        );
        if let Err(err) = res {
            let _ = run_git(
                &self.integration_dir,
                &["cherry-pick", "--abort"],
                "abort cherry-pick",
            );
            return Err(err);
        }
        git_rev_parse_head(&self.integration_dir)
    }

    pub fn land_into_main(&self, commit: bool) -> Result<(), WorkflowDiagnostic> {
        let integration_sha = self.current_integration_sha()?;
        if integration_sha == self.base_git_sha {
            return Ok(());
        }

        if commit {
            run_git(
                &self.repo_root,
                &["merge", "--ff-only", &self.integration_branch],
                "fast-forward main working tree to integrated commits",
            )?;
            return Ok(());
        }

        let diff_out = Command::new("git")
            .args([
                "diff",
                "--binary",
                &format!("{}..{integration_sha}", self.base_git_sha),
            ])
            .current_dir(&self.integration_dir)
            .output()
            .map_err(|e| {
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::WorktreeError,
                    format!("failed to generate integration patch: {e}"),
                )
            })?;
        if !diff_out.status.success() {
            return Err(WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!(
                    "git diff --binary failed: {}",
                    String::from_utf8_lossy(&diff_out.stderr).trim()
                ),
            ));
        }
        if diff_out.stdout.is_empty() {
            return Ok(());
        }

        let patch_path = self.run_dir.join("landing.patch");
        fs::write(&patch_path, &diff_out.stdout).map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!("failed to write temporary landing patch: {e}"),
            )
        })?;

        let patch_arg = patch_path.to_string_lossy();
        run_git(
            &self.repo_root,
            &["apply", "--check", patch_arg.as_ref()],
            "check landing patch against main working tree",
        )?;
        run_git(
            &self.repo_root,
            &["apply", patch_arg.as_ref()],
            "apply landing patch to main working tree",
        )?;
        let _ = fs::remove_file(&patch_path);
        Ok(())
    }

    pub fn cleanup(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;

        for (shard_dir, shard_branch) in self.shard_branches.drain(..) {
            let _ = run_git(
                &self.repo_root,
                &[
                    "worktree",
                    "remove",
                    "--force",
                    shard_dir.to_string_lossy().as_ref(),
                ],
                "remove shard worktree",
            );
            let _ = fs::remove_dir_all(&shard_dir);
            let _ = run_git(
                &self.repo_root,
                &["branch", "-D", &shard_branch],
                "delete shard branch",
            );
        }

        let _ = run_git(
            &self.repo_root,
            &[
                "worktree",
                "remove",
                "--force",
                self.integration_dir.to_string_lossy().as_ref(),
            ],
            "remove integration worktree",
        );
        let _ = fs::remove_dir_all(&self.integration_dir);
        let _ = fs::remove_dir_all(self.run_dir.join("shards"));
        let _ = run_git(
            &self.repo_root,
            &["branch", "-D", &self.integration_branch],
            "delete integration branch",
        );
        let _ = run_git(&self.repo_root, &["worktree", "prune"], "prune worktrees");
    }
}

impl Drop for WorktreeSandbox {
    fn drop(&mut self) {
        self.cleanup();
    }
}

fn is_working_tree_dirty(repo_root: &Path) -> Result<bool, WorkflowDiagnostic> {
    let out = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(repo_root)
        .output()
        .map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!("failed to check git status: {e}"),
            )
        })?;
    if !out.status.success() {
        return Err(WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::WorktreeError,
            format!(
                "git status failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(!String::from_utf8_lossy(&out.stdout).trim().is_empty())
}

pub(crate) fn run_git(
    cwd: &Path,
    args: &[&str],
    context: &str,
) -> Result<String, WorkflowDiagnostic> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!("failed to {context}: {e}"),
            )
        })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::WorktreeError,
            format!("failed to {context}: {}", stderr.trim()),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}
