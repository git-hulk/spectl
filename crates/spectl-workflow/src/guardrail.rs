use crate::error::{WorkflowDiagnostic, WorkflowDiagnosticCode};
use crate::glob::path_matches_any;
use crate::init::{default_workflows, parent_dir};
use crate::sandbox::run_git;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use spectl_core::compiler::{load_and_compile_project, sha256_prefixed};
use spectl_core::loader::{MAX_DOCUMENT_BYTES, read_bounded_file};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

/// Cryptographic baseline frozen at the start of `spectl workflow run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaselineManifest {
    pub base_git_sha: String,
    pub workflows_sha256: String,
    pub workflows_rel_path: Option<String>,
    pub config_rel_path: Option<String>,
    pub config_sha256: Option<String>,
    pub known_failures_sha256: Option<String>,
    pub spec_digests: BTreeMap<String, String>,
    pub protected_globs: Vec<String>,
    pub protected_files: BTreeMap<String, String>,
    pub manifest_digest: String,
}

impl BaselineManifest {
    pub fn capture(
        repo_root: &Path,
        workflows_path: &Path,
        config_path: Option<&Path>,
        extra_protected: &[String],
    ) -> Result<Self, Vec<WorkflowDiagnostic>> {
        Self::capture_at(
            repo_root,
            workflows_path,
            config_path,
            extra_protected,
            None,
        )
    }

    pub(crate) fn capture_at(
        repo_root: &Path,
        workflows_path: &Path,
        config_path: Option<&Path>,
        extra_protected: &[String],
        candidate: Option<&str>,
    ) -> Result<Self, Vec<WorkflowDiagnostic>> {
        let canon_repo = fs::canonicalize(repo_root).map_err(|e| {
            vec![WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!(
                    "failed to canonicalize repository root '{}': {e}",
                    repo_root.display()
                ),
            )]
        })?;

        let base_git_sha = match candidate {
            Some(sha) => sha.to_owned(),
            None => git_rev_parse_head(&canon_repo).map_err(|d| vec![d])?,
        };

        let wf_display = workflows_path.to_string_lossy();
        let wf_bytes = match default_workflows(workflows_path, config_path) {
            Some(defaults) => defaults.yaml.into_bytes(),
            None => {
                read_bounded_file(workflows_path, &wf_display, MAX_DOCUMENT_BYTES).map_err(|d| {
                    vec![WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::ParseError,
                        d.message,
                    )]
                })?
            }
        };
        let workflows_sha256 = sha256_prefixed(&wf_bytes);
        let workflows_rel_path = fs::canonicalize(workflows_path)
            .or_else(|_| {
                let name = workflows_path.file_name().unwrap_or_default();
                fs::canonicalize(parent_dir(workflows_path)).map(|dir| dir.join(name))
            })
            .ok()
            .and_then(|p| relative_to_root(&canon_repo, &p));

        let mut protected_set: BTreeSet<String> = extra_protected.iter().cloned().collect();
        if let Some(ref wf_rel) = workflows_rel_path {
            protected_set.insert(wf_rel.clone());
        }
        if canon_repo.join("AGENTS.md").is_file() {
            protected_set.insert("AGENTS.md".to_string());
        }

        let mut config_rel_path = None;
        let mut config_sha256 = None;
        let mut known_failures_sha256 = None;
        let mut spec_digests = BTreeMap::new();

        if let Some(cfg_path) = config_path
            && cfg_path.is_file()
        {
            let proj = load_and_compile_project(cfg_path).map_err(|diags| {
                diags
                    .into_iter()
                    .map(|d| {
                        WorkflowDiagnostic::new(WorkflowDiagnosticCode::SchemaError, d.message)
                    })
                    .collect::<Vec<_>>()
            })?;

            config_sha256 = Some(proj.config.config_digest.clone());
            if let Ok(canon_cfg) = fs::canonicalize(cfg_path)
                && let Some(rel_cfg) = relative_to_root(&canon_repo, &canon_cfg)
            {
                protected_set.insert(rel_cfg.clone());
                config_rel_path = Some(rel_cfg);
            }

            let spec_dir_abs = proj.root_dir.join(&proj.config.spec_dir);
            if let Some(rel_spec_dir) = relative_to_root(&canon_repo, &spec_dir_abs) {
                protected_set.insert(format!("{rel_spec_dir}/**"));
            }

            if let Some(ref kf_rel) = proj.config.known_failures_file {
                let kf_abs = proj.root_dir.join(kf_rel);
                if let Some(repo_kf_rel) = relative_to_root(&canon_repo, &kf_abs) {
                    protected_set.insert(repo_kf_rel);
                }
                if kf_abs.is_file()
                    && let Ok(kf_bytes) = fs::read(&kf_abs)
                {
                    known_failures_sha256 = Some(sha256_prefixed(&kf_bytes));
                }
            }

            for scen in &proj.scenarios {
                spec_digests.insert(scen.metadata.id.clone(), scen.digest.clone());
            }
        }

        let protected_globs: Vec<String> = protected_set.into_iter().collect();
        let mut protected_files =
            snapshot_protected_files(&canon_repo, &protected_globs).map_err(|d| vec![d])?;
        if let Some(path) = &workflows_rel_path {
            // A workflow file outside the base commit is local input. Protect its absence in every
            // worktree so it cannot become part of a shard commit or the delivered patch.
            if run_git(
                &canon_repo,
                &["--literal-pathspecs", "ls-tree", &base_git_sha, "--", path],
                "check the workflow file in the base commit",
            )
            .map_err(|d| vec![d])?
            .is_empty()
            {
                protected_files.remove(path);
            } else {
                protected_files.insert(path.clone(), workflows_sha256.clone());
            }
        }

        let mut manifest = Self {
            base_git_sha,
            workflows_sha256,
            workflows_rel_path,
            config_rel_path,
            config_sha256,
            known_failures_sha256,
            spec_digests,
            protected_globs,
            protected_files,
            manifest_digest: String::new(),
        };
        manifest.manifest_digest = compute_manifest_digest(&manifest);
        Ok(manifest)
    }

    pub(crate) fn verify_workflow_file(&self, root: &Path) -> Result<(), WorkflowDiagnostic> {
        let Some(path) = &self.workflows_rel_path else {
            return Ok(());
        };
        let message = if !self.protected_files.contains_key(path) {
            match fs::symlink_metadata(root.join(path)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => {
                    format!("Cannot inspect workflow file '{path}' in the isolated worktree ({e}).")
                }
                Ok(_) => format!("Workflow file '{path}' was created in the isolated worktree."),
            }
        } else {
            match fs::read(root.join(path)) {
                Ok(bytes) if sha256_prefixed(&bytes) == self.workflows_sha256 => return Ok(()),
                Ok(_) => format!(
                    "Workflow file '{path}' in the isolated worktree differs from the local configuration."
                ),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    format!("Workflow file '{path}' is missing from the isolated worktree.")
                }
                Err(e) => {
                    format!("Cannot read workflow file '{path}' in the isolated worktree ({e}).")
                }
            }
        };
        Err(
            WorkflowDiagnostic::new(WorkflowDiagnosticCode::GuardrailViolation, message)
                .with_file(path),
        )
    }

    pub fn verify_worktree(
        &self,
        worktree_root: &Path,
        allow_protected: bool,
    ) -> Result<(), Vec<WorkflowDiagnostic>> {
        let mut diags = Vec::new();
        if let Err(d) = self.verify_workflow_file(worktree_root) {
            diags.push(d);
        }
        if allow_protected {
            return if diags.is_empty() { Ok(()) } else { Err(diags) };
        }

        if let Some(ref cfg_rel) = self.config_rel_path {
            let cfg_abs = worktree_root.join(cfg_rel);
            match load_and_compile_project(&cfg_abs) {
                Ok(proj) => {
                    if Some(&proj.config.config_digest) != self.config_sha256.as_ref() {
                        diags.push(
                            WorkflowDiagnostic::new(
                                WorkflowDiagnosticCode::GuardrailViolation,
                                format!("protected config '{cfg_rel}' digest changed"),
                            )
                            .with_file(cfg_rel),
                        );
                    }
                    let actual_kf = proj.config.known_failures_file.as_ref().and_then(|kf| {
                        let p = proj.root_dir.join(kf);
                        fs::read(p).ok().map(|b| sha256_prefixed(&b))
                    });
                    if actual_kf != self.known_failures_sha256 {
                        diags.push(WorkflowDiagnostic::new(
                            WorkflowDiagnosticCode::GuardrailViolation,
                            "protected known-failures ledger was tampered with",
                        ));
                    }
                    let actual_specs: BTreeMap<String, String> = proj
                        .scenarios
                        .iter()
                        .map(|s| (s.metadata.id.clone(), s.digest.clone()))
                        .collect();
                    if actual_specs != self.spec_digests {
                        diags.push(WorkflowDiagnostic::new(
                            WorkflowDiagnosticCode::GuardrailViolation,
                            "compiled specDigest mismatch detected against frozen BaselineManifest",
                        ));
                    }
                }
                Err(_) => {
                    diags.push(
                        WorkflowDiagnostic::new(
                            WorkflowDiagnosticCode::GuardrailViolation,
                            format!(
                                "protected specification project under '{cfg_rel}' failed verification against BaselineManifest"
                            ),
                        )
                        .with_file(cfg_rel),
                    );
                }
            }
        }

        match snapshot_protected_files(worktree_root, &self.protected_globs) {
            Ok(current_protected) => {
                for (path, expected_hash) in &self.protected_files {
                    if self.workflows_rel_path.as_ref() == Some(path)
                        && diags.iter().any(|d| d.file.as_ref() == Some(path))
                    {
                        continue;
                    }
                    match current_protected.get(path) {
                        Some(actual_hash) if actual_hash == expected_hash => {}
                        Some(_) => diags.push(
                            WorkflowDiagnostic::new(
                                WorkflowDiagnosticCode::GuardrailViolation,
                                format!("protected file '{path}' was modified"),
                            )
                            .with_file(path),
                        ),
                        None => diags.push(
                            WorkflowDiagnostic::new(
                                WorkflowDiagnosticCode::GuardrailViolation,
                                format!("protected file '{path}' was deleted"),
                            )
                            .with_file(path),
                        ),
                    }
                }
                for path in current_protected.keys() {
                    if !self.protected_files.contains_key(path)
                        && self.workflows_rel_path.as_ref() != Some(path)
                    {
                        diags.push(
                            WorkflowDiagnostic::new(
                                WorkflowDiagnosticCode::GuardrailViolation,
                                format!("unauthorized file '{path}' created inside protectedPaths"),
                            )
                            .with_file(path),
                        );
                    }
                }
            }
            Err(d) => diags.push(d),
        }

        if diags.is_empty() { Ok(()) } else { Err(diags) }
    }
}

/// Verify that every modified, added, or deleted file in `worktree_root` since `base_git_sha`
/// falls strictly within `shard_owned_paths ∩ role_writable_paths`.
pub fn verify_write_scope(
    worktree_root: &Path,
    base_git_sha: &str,
    shard_owned_paths: &[String],
    role_writable_paths: &[String],
) -> Result<Vec<String>, Vec<WorkflowDiagnostic>> {
    let changed =
        list_changed_and_untracked_files(worktree_root, base_git_sha).map_err(|d| vec![d])?;
    let mut diags = Vec::new();

    for rel in &changed {
        if !path_matches_any(rel, shard_owned_paths) {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::ScopeViolation,
                    format!("modified file '{rel}' is outside shard ownedPaths"),
                )
                .with_file(rel),
            );
            continue;
        }
        if !role_writable_paths.is_empty() && !path_matches_any(rel, role_writable_paths) {
            diags.push(
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::ScopeViolation,
                    format!("modified file '{rel}' is outside role writablePaths"),
                )
                .with_file(rel),
            );
        }
    }

    if diags.is_empty() {
        Ok(changed)
    } else {
        Err(diags)
    }
}

/// Compute a deterministic SHA-256 tree digest over `HEAD` and all tracked/untracked files in `worktree_root`.
pub fn compute_worktree_state_hash(worktree_root: &Path) -> Result<String, WorkflowDiagnostic> {
    let head = git_rev_parse_head(worktree_root)?;
    let out = Command::new("git")
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .current_dir(worktree_root)
        .output()
        .map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!("failed to list worktree files: {e}"),
            )
        })?;

    if !out.status.success() {
        return Err(WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::WorktreeError,
            format!(
                "git ls-files failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }

    let mut rel_files: Vec<String> = out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).to_string())
        .collect();
    rel_files.sort();
    rel_files.dedup();

    let mut hasher = Sha256::new();
    hasher.update(b"HEAD:");
    hasher.update(head.as_bytes());
    hasher.update([0]);

    for rel in rel_files {
        if rel.starts_with(".worktrees/") {
            continue;
        }
        let full = worktree_root.join(&rel);
        hasher.update(rel.as_bytes());
        hasher.update([0]);
        match fs::symlink_metadata(&full) {
            Ok(meta) if meta.file_type().is_symlink() => {
                hasher.update(b"SYMLINK:");
                if let Ok(target) = fs::read_link(&full) {
                    hasher.update(target.to_string_lossy().as_bytes());
                }
            }
            Ok(meta) if meta.is_file() => {
                let bytes = fs::read(&full).map_err(|e| {
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::WorktreeError,
                        format!("failed to read '{rel}' during state hash: {e}"),
                    )
                })?;
                hasher.update(b"FILE:");
                hasher.update(sha256_prefixed(&bytes).as_bytes());
            }
            _ => {
                hasher.update(b"MISSING");
            }
        }
        hasher.update([0]);
    }

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(7 + 64);
    hex.push_str("sha256:");
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

/// Verify that a read-only agent role (`research`, `design`, or `review`) left the worktree byte-for-byte intact.
pub fn verify_readonly_unchanged(
    before_hash: &str,
    worktree_root: &Path,
    role_name: &str,
) -> Result<(), WorkflowDiagnostic> {
    let after_hash = compute_worktree_state_hash(worktree_root)?;
    if after_hash != before_hash {
        return Err(WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::GuardrailViolation,
            format!(
                "read-only role '{role_name}' mutated worktree files (tree digest changed from {before_hash} to {after_hash})"
            ),
        ));
    }
    Ok(())
}

pub(crate) fn list_untracked_files(
    worktree_root: &Path,
) -> Result<BTreeSet<String>, WorkflowDiagnostic> {
    let out = Command::new("git")
        .args(["ls-files", "--others", "--exclude-standard", "-z"])
        .current_dir(worktree_root)
        .output()
        .map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!("failed to list untracked files: {e}"),
            )
        })?;
    if !out.status.success() {
        return Err(WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::WorktreeError,
            format!(
                "git ls-files --others failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).to_string())
        .filter(|s| !s.starts_with(".worktrees/"))
        .collect())
}

pub(crate) fn git_rev_parse_head(repo_dir: &Path) -> Result<String, WorkflowDiagnostic> {
    let out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repo_dir)
        .output()
        .map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!("failed to invoke git rev-parse HEAD: {e}"),
            )
        })?;
    if !out.status.success() {
        return Err(WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::WorktreeError,
            format!(
                "git rev-parse HEAD failed in '{}': {}",
                repo_dir.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn list_changed_and_untracked_files(
    worktree_root: &Path,
    base_git_sha: &str,
) -> Result<Vec<String>, WorkflowDiagnostic> {
    let diff_out = Command::new("git")
        .args(["diff", "--name-only", "-z", base_git_sha])
        .current_dir(worktree_root)
        .output()
        .map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!("failed to run git diff: {e}"),
            )
        })?;
    if !diff_out.status.success() {
        return Err(WorkflowDiagnostic::new(
            WorkflowDiagnosticCode::WorktreeError,
            format!(
                "git diff failed: {}",
                String::from_utf8_lossy(&diff_out.stderr).trim()
            ),
        ));
    }

    let mut files: BTreeSet<String> = diff_out
        .stdout
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).to_string())
        .filter(|s| !s.starts_with(".worktrees/"))
        .collect();

    for untracked in list_untracked_files(worktree_root)? {
        files.insert(untracked);
    }

    Ok(files.into_iter().collect())
}

fn snapshot_protected_files(
    root: &Path,
    protected_globs: &[String],
) -> Result<BTreeMap<String, String>, WorkflowDiagnostic> {
    let mut map = BTreeMap::new();
    if protected_globs.is_empty() {
        return Ok(map);
    }

    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| {
            WorkflowDiagnostic::new(
                WorkflowDiagnosticCode::WorktreeError,
                format!("failed to scan '{}': {e}", dir.display()),
            )
        })?;
        for entry in entries {
            let entry = entry.map_err(|e| {
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::WorktreeError,
                    format!("directory entry error: {e}"),
                )
            })?;
            let path = entry.path();
            let file_name = entry.file_name();
            if matches!(file_name.to_str(), Some(".git" | ".worktrees" | "target")) {
                continue;
            }
            let meta = fs::symlink_metadata(&path).map_err(|e| {
                WorkflowDiagnostic::new(
                    WorkflowDiagnosticCode::WorktreeError,
                    format!("failed to stat '{}': {e}", path.display()),
                )
            })?;
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file()
                && let Some(rel) = relative_to_root(root, &path)
                && path_matches_any(&rel, protected_globs)
            {
                let bytes = fs::read(&path).map_err(|e| {
                    WorkflowDiagnostic::new(
                        WorkflowDiagnosticCode::WorktreeError,
                        format!("failed to read protected file '{rel}': {e}"),
                    )
                })?;
                map.insert(rel, sha256_prefixed(&bytes));
            }
        }
    }

    Ok(map)
}

fn relative_to_root(canon_root: &Path, target: &Path) -> Option<String> {
    let stripped = target.strip_prefix(canon_root).ok()?;
    let rel = stripped.to_string_lossy().replace('\\', "/");
    (!rel.is_empty()).then_some(rel)
}

fn compute_manifest_digest(manifest: &BaselineManifest) -> String {
    let serialized = serde_json::to_vec(manifest).expect("BaselineManifest is serializable");
    sha256_prefixed(&serialized)
}
