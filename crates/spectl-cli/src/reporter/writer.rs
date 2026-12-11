use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Protected paths within a loaded project that `--output` must never overwrite (§11.1).
#[derive(Debug, Clone, Default)]
pub struct ProtectedProjectPaths {
    pub config_file: Option<PathBuf>,
    pub spec_dir: Option<PathBuf>,
    pub ledger_file: Option<PathBuf>,
    pub agents_file: Option<PathBuf>,
}

impl ProtectedProjectPaths {
    pub fn check_output_allowed(&self, output_path: &Path) -> Result<(), String> {
        if let Ok(meta) = fs::symlink_metadata(output_path) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "refusing to write report to symlink '{}'",
                    output_path.display()
                ));
            }
            if meta.is_dir() {
                return Err(format!(
                    "output path '{}' is a directory",
                    output_path.display()
                ));
            }
        }

        let resolved_out = resolve_candidate_output_path(output_path)?;

        if let Some(ref cfg) = self.config_file
            && resolved_out == *cfg
        {
            return Err(format!(
                "refusing to overwrite project config '{}'",
                output_path.display()
            ));
        }
        if let Some(ref ledger) = self.ledger_file
            && resolved_out == *ledger
        {
            return Err(format!(
                "refusing to overwrite known-failures ledger '{}'",
                output_path.display()
            ));
        }
        if let Some(ref agents) = self.agents_file
            && resolved_out == *agents
        {
            return Err(format!(
                "refusing to overwrite AGENTS.md '{}'",
                output_path.display()
            ));
        }
        if let Some(ref sdir) = self.spec_dir
            && resolved_out.starts_with(sdir)
        {
            return Err(format!(
                "refusing to write report inside specDir '{}'",
                sdir.display()
            ));
        }
        Ok(())
    }
}

pub fn resolve_candidate_output_path(output_path: &Path) -> Result<PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("cannot resolve current dir: {e}"))?;
    let joined = if output_path.is_absolute() {
        output_path.to_path_buf()
    } else {
        cwd.join(output_path)
    };
    let Some(parent) = joined.parent() else {
        return Err(format!(
            "output path '{}' has no parent directory",
            output_path.display()
        ));
    };
    let Some(file_name) = joined.file_name() else {
        return Err(format!(
            "output path '{}' has no file name",
            output_path.display()
        ));
    };
    let canon_parent = fs::canonicalize(parent).map_err(|e| {
        format!(
            "output directory '{}' is not accessible: {e}",
            parent.display()
        )
    })?;
    Ok(canon_parent.join(file_name))
}

pub fn write_file_atomically(target: &Path, contents: &[u8]) -> Result<(), String> {
    let resolved = resolve_candidate_output_path(target)?;
    let parent = resolved
        .parent()
        .ok_or_else(|| "target path has no parent directory".to_string())?;

    let pid = std::process::id();
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".spectl-tmp-{pid}-{seq}"));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        f.write_all(contents)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp_path, &resolved)?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "failed atomic report write to '{}': {e}",
            target.display()
        ));
    }
    Ok(())
}
