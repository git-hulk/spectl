//! Everything spectl keeps outside a repository lives in `~/.spectl`.
use crate::tasks::lock;
use anyhow::{Context, Result};
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

fn home() -> Result<PathBuf> {
    env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .context("Set HOME to an absolute path. spectl keeps its data in ~/.spectl.")
}

pub fn data_dir() -> Result<PathBuf> {
    Ok(home()?.join(".spectl"))
}

/// Create the data directory and move in anything earlier releases stored elsewhere.
pub fn prepare_data_dir() -> Result<()> {
    let data = data_dir()?;
    create_private(&data)?;
    let old = |var: &str, macos: &str, other: &str| -> Result<PathBuf> {
        let base = env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        let default = if cfg!(target_os = "macos") {
            macos
        } else {
            other
        };
        Ok(match base {
            Some(base) => base,
            None => home()?.join(default),
        }
        .join("spectl"))
    };
    let state = old(
        "XDG_STATE_HOME",
        "Library/Application Support",
        ".local/state",
    )?;
    let cache = old("XDG_CACHE_HOME", "Library/Caches", ".cache")?;
    let config = old("XDG_CONFIG_HOME", ".config", ".config")?;

    let history = state.join("workflows");
    for project in entries(&history)? {
        for file in entries(&project)? {
            if file.extension() == Some(OsStr::new("lock")) {
                lock(&file).with_context(|| {
                    format!(
                        "An earlier spectl is still working on a task in {}. \
                         Wait for it to finish or stop it, then try again.",
                        project.display()
                    )
                })?;
            }
        }
    }
    move_entries(&history, &data.join("workflows"))?;
    move_entries(&cache.join("workflows"), &data.join("worktrees"))?;
    for name in ["projects.yaml", "projects.lock"] {
        move_entry(&config.join(name), &data.join(name))?;
    }
    for dir in [state, cache, config] {
        let _ = fs::remove_dir(dir);
    }
    Ok(())
}

fn create_private(dir: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .with_context(|| format!("Cannot create {}", dir.display()))
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    Ok(fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<_>>()?)
}

fn move_entries(from: &Path, to: &Path) -> Result<()> {
    let found = entries(from)?;
    if !found.is_empty() {
        create_private(to)?;
    }
    for path in found {
        move_entry(&path, &to.join(path.file_name().unwrap()))?;
    }
    let _ = fs::remove_dir(from);
    Ok(())
}

fn move_entry(from: &Path, to: &Path) -> Result<()> {
    // Never replace what this release has already written.
    if !from.exists() || to.exists() {
        return Ok(());
    }
    fs::rename(from, to)
        .with_context(|| format!("Cannot move {} to {}", from.display(), to.display()))
}
