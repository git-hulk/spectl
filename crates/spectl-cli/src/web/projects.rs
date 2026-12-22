use super::{Api, App, Server, Workspace, blocking};
use crate::commands::workflow::initialize_workflows;
use crate::reporter::writer::write_file_atomically;
use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    extract::{Path as RoutePath, Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use spectl_core::{compiler::sha256_prefixed, loader::load_document_file};
use spectl_workflow::{
    compile_workflows, delivery, github,
    orchestrator::project_secrets,
    tasks::{TaskDb, database_path},
    workflow_cache_root,
};
use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};
use tokio::sync::Mutex;

pub(super) struct Projects {
    launch_dir: PathBuf,
    file: PathBuf,
    entries: Mutex<Vec<Entry>>,
    current: Option<String>,
    suggested: Option<PathBuf>,
    legacy: Option<App>,
}

#[derive(Clone)]
struct Entry {
    id: String,
    root: PathBuf,
    workspace: Result<App, String>,
}

fn git_root(dir: &Path) -> Result<PathBuf> {
    ensure!(dir.is_dir(), "Choose an existing directory.");
    let output = Command::new("git")
        .current_dir(dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    ensure!(
        output.status.success(),
        "Choose a directory in a Git working tree."
    );
    Ok(Path::new(String::from_utf8(output.stdout)?.trim_end_matches('\n')).canonicalize()?)
}

fn project_id(root: &Path) -> String {
    sha256_prefixed(root.to_string_lossy().as_bytes())
        .trim_start_matches("sha256:")
        .to_owned()
}

impl Workspace {
    fn open(root: PathBuf, workflows: PathBuf, config: PathBuf) -> Result<App> {
        let db = TaskDb::open(&root, &project_secrets(&config))?;
        Ok(Arc::new(Self {
            root,
            workflows,
            config,
            db,
        }))
    }
}

impl Entry {
    fn open(root: PathBuf, workflows: PathBuf, config: PathBuf) -> Self {
        let workspace = git_root(&root).and_then(|actual| {
            ensure!(actual == root, "The Git root has changed.");
            Workspace::open(actual, workflows, config)
        });
        Self {
            id: project_id(&root),
            workspace: workspace.map_err(|e| e.to_string()),
            root,
        }
    }

    fn available(&self) -> Result<&App> {
        let ws = self
            .workspace
            .as_ref()
            .map_err(|s| anyhow::anyhow!("{s}"))?;
        ensure!(
            self.root.join(".git").exists() && self.root.canonicalize()? == self.root,
            "The Git checkout is unavailable."
        );
        Ok(ws)
    }

    fn summary(&self) -> Value {
        let mut summary = json!({
            "id": self.id, "path": self.root,
            "name": self.root.file_name().unwrap_or_default().to_string_lossy(),
            "runs": []
        });
        let runs = self.available().and_then(|ws| {
            ws.db.recover(&ws.root)?;
            ws.db.list()
        });
        match runs {
            Ok(rows) => summary["runs"] = Value::Array(rows),
            Err(e) => summary["error"] = json!(e.to_string()),
        }
        summary
    }
}

#[derive(Deserialize)]
struct SavedProject {
    path: PathBuf,
}

fn read_paths(file: &Path) -> Result<Vec<PathBuf>> {
    if !file.try_exists()? {
        return Ok(Vec::new());
    }
    let mut doc = load_document_file(file, &file.to_string_lossy())
        .map_err(|d| anyhow::anyhow!("Cannot read {}: {}", file.display(), d.message))?
        .to_serde_json();
    let entries: Vec<SavedProject> =
        serde_json::from_value(doc["projects"].take()).context("Invalid projects.yaml")?;
    let mut paths = Vec::new();
    for entry in entries {
        ensure!(
            entry.path.is_absolute(),
            "Use absolute paths in projects.yaml."
        );
        if !paths.contains(&entry.path) {
            paths.push(entry.path);
        }
    }
    Ok(paths)
}

impl Projects {
    pub(super) fn load(dir: PathBuf, mut workflows: PathBuf, mut config: PathBuf) -> Result<Self> {
        let file = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
            .context("Set HOME or XDG_CONFIG_HOME for workflow projects.")?
            .join("spectl/projects.yaml");
        let mut paths = read_paths(&file)?;
        let mut current = None;
        let mut legacy = None;
        let mut remember = None;
        let mut suggested = None;
        let mut entries = Vec::new();
        if let Ok(root) = git_root(&dir) {
            if workflows == Path::new("./workflows.yaml") {
                workflows = root.join("workflows.yaml");
            }
            if config == Path::new("./spectl.config.yaml") {
                config = root.join("spectl.config.yaml");
            }
            if workflows.exists() || paths.contains(&root) {
                if !paths.contains(&root)
                    && workflows == root.join("workflows.yaml")
                    && config == root.join("spectl.config.yaml")
                    && compile_workflows(&workflows).is_ok()
                {
                    remember = Some(root.clone());
                }
                let entry = Entry::open(root.clone(), workflows, config);
                current = Some(entry.id.clone());
                paths.retain(|p| p != &root);
                entries.push(entry);
            } else {
                suggested = Some(root);
            }
        } else if dir.is_dir()
            && (database_path(&dir)?.is_file()
                || workflow_cache_root(&dir).is_ok_and(|path| path.is_dir()))
        {
            // Existing clients can still read archived runs after the Git checkout is gone.
            legacy = Some(Workspace::open(dir.canonicalize()?, workflows, config)?);
        }
        for root in paths {
            entries.push(Entry::open(
                root.clone(),
                root.join("workflows.yaml"),
                root.join("spectl.config.yaml"),
            ));
        }
        let projects = Self {
            launch_dir: env::current_dir()?.canonicalize()?,
            file,
            entries: Mutex::new(entries),
            current,
            suggested,
            legacy,
        };
        if let Some(root) = remember {
            projects.remember(&root, true)?;
        }
        Ok(projects)
    }

    fn github_dir(&self, url: &str) -> PathBuf {
        let entries = self.entries.blocking_lock().clone();
        entries
            .into_iter()
            .find(|p| p.available().is_ok() && github::matches_checkout(&p.root, url))
            .map_or_else(|| self.launch_dir.clone(), |p| p.root)
    }

    // Merge with changes from other local servers before replacing the file.
    fn remember(&self, root: &Path, add: bool) -> Result<()> {
        fs::create_dir_all(self.file.parent().unwrap())?;
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.file.with_extension("lock"))?;
        fs2::FileExt::lock_exclusive(&lock)?;
        let mut paths = read_paths(&self.file)?;
        if paths.iter().any(|p| p == root) == add {
            return Ok(());
        }
        if add {
            paths.push(root.to_owned());
        } else {
            paths.retain(|p| p != root);
        }
        let mut yaml = String::from("projects:");
        if paths.is_empty() {
            yaml.push_str(" []");
        }
        for path in paths {
            yaml.push_str("\n  - path: ");
            yaml.push_str(&serde_json::to_string(&path)?);
        }
        yaml.push('\n');
        write_file_atomically(&self.file, yaml.as_bytes()).map_err(anyhow::Error::msg)
    }
}

pub(super) async fn list(State(server): State<Arc<Server>>) -> Api {
    blocking(move || {
        let projects = &server.projects;
        let entries = projects.entries.blocking_lock().clone();
        let items: Vec<_> = entries.iter().map(Entry::summary).collect();
        Ok(json!({
            "projects": items, "currentId": projects.current, "suggestedPath": projects.suggested
        }))
    })
    .await
}

pub(super) async fn select(
    State(server): State<Arc<Server>>,
    RoutePath(params): RoutePath<HashMap<String, String>>,
    mut req: Request,
    next: Next,
) -> Response {
    // Legacy endpoints always address the launch repository, never the last tab's selection.
    let projects = &server.projects;
    let id = params.get("pid").or(projects.current.as_ref());
    if id.is_none()
        && req.method() == "GET"
        && let Some(archived) = &projects.legacy
    {
        req.extensions_mut().insert(archived.clone());
        return next.run(req).await;
    }
    let entry = projects
        .entries
        .lock()
        .await
        .iter()
        .find(|p| Some(&p.id) == id)
        .cloned();
    let Some(entry) = entry else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"error":"Project not found."})),
        )
            .into_response();
    };
    match entry.available() {
        Ok(ws) => req.extensions_mut().insert(ws.clone()),
        Err(e) => {
            return (StatusCode::CONFLICT, Json(json!({"error":e.to_string()}))).into_response();
        }
    };
    next.run(req).await
}

#[derive(Deserialize)]
pub(super) struct Directory {
    path: String,
    url: Option<String>,
    #[serde(default)]
    initialize: bool,
}

fn expand(path: &str) -> Result<PathBuf> {
    let mut dir = PathBuf::from(path);
    if let Ok(tail) = dir.strip_prefix("~") {
        dir = PathBuf::from(env::var_os("HOME").context("Set HOME to use ~/ paths.")?).join(tail);
    }
    ensure!(
        dir.is_absolute(),
        "Enter an absolute path or start with ~/."
    );
    Ok(dir)
}

pub(super) async fn pick_folder(Json(input): Json<Directory>) -> Api {
    let unavailable = || {
        (
            StatusCode::CONFLICT,
            Json(json!({"error":"Cannot open the system picker. Browse below or enter a path."})),
        )
    };
    let start = expand(&input.path)
        .ok()
        .and_then(|p| p.ancestors().find(|a| a.is_dir()).map(Path::to_owned))
        .or_else(|| expand("~").ok())
        .ok_or_else(unavailable)?;
    let mut picker = if cfg!(target_os = "macos") {
        let mut cmd = tokio::process::Command::new("osascript");
        cmd.arg("-e").arg(r#"on run argv
    try
        activate
        set chosen to choose folder with prompt "Choose a project folder" default location (POSIX file (item 1 of argv))
        return POSIX path of chosen
    on error number -128
        return ""
    end try
end run"#);
        cmd
    } else {
        let mut cmd = tokio::process::Command::new("zenity");
        cmd.args([
            "--file-selection",
            "--directory",
            "--title=Choose a project folder",
            "--filename",
        ]);
        cmd
    };
    // Pass the location as an argument, never as part of the script.
    picker.arg(start.join("")).kill_on_drop(true);
    let output = tokio::select! {
        result = picker.output() => result.map_err(|_| unavailable())?,
        _ = tokio::signal::ctrl_c() => return Err(unavailable()),
    };
    if !cfg!(target_os = "macos") && output.status.code() == Some(1) && output.stderr.is_empty() {
        return Ok(Json(json!({"path":null})));
    }
    if !output.status.success() {
        return Err(unavailable());
    }
    let path = String::from_utf8(output.stdout).map_err(|_| unavailable())?;
    let path = path.strip_suffix('\n').unwrap_or(&path);
    let path = if path == "/" {
        path
    } else {
        path.trim_end_matches('/')
    };
    Ok(Json(json!({"path": (!path.is_empty()).then_some(path)})))
}

fn browse(directory: &Path, prefix: &str) -> Result<Value> {
    let mut folders = Vec::new();
    for item in fs::read_dir(directory)
        .context("Cannot browse this directory.")?
        .flatten()
    {
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if name == ".git"
            || !name.starts_with(prefix)
            || (name.starts_with('.') && !prefix.starts_with('.'))
        {
            continue;
        }
        let path = item.path();
        if path.is_dir() {
            folders.push(path);
        }
    }
    folders.sort();
    ensure!(
        prefix.is_empty() || !folders.is_empty(),
        "No matching directory."
    );
    Ok(json!({
        "directory": directory, "home": env::var("HOME").ok(),
        "folders": folders
    }))
}

fn inspect(root: &Path) -> Result<Option<Vec<String>>> {
    let path = root.join("workflows.yaml");
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(_) => {}
    }
    let compiled = compile_workflows(&path).map_err(|errors| {
        let d = &errors[0];
        let line = d.line.map(|n| format!(" at line {n}")).unwrap_or_default();
        anyhow::anyhow!("Invalid workflows.yaml{line}: {}", d.message)
    })?;
    Ok(Some(compiled.workflows.into_keys().collect()))
}

pub(super) async fn preview(
    State(server): State<Arc<Server>>,
    Json(input): Json<Directory>,
) -> Api {
    blocking(move || {
        let dir = expand(&input.path)?;
        if !dir.is_dir() {
            let parent = dir.parent().context("Choose an existing directory.")?;
            let prefix = dir.file_name().and_then(|s| s.to_str()).unwrap_or("");
            return browse(parent, prefix);
        }
        let root = match git_root(&dir) {
            Ok(root) => root,
            Err(_) if !dir.join(".git").exists() => return browse(&dir, ""),
            Err(error) => {
                let mut result = browse(dir.parent().unwrap_or(&dir), "")?;
                result["error"] = json!(error.to_string());
                return Ok(result);
            }
        };
        let mut result = browse(root.parent().unwrap_or(&root), "")?;
        let workflows = match inspect(&root) {
            Ok(workflows) => workflows,
            Err(e) => {
                result["error"] = json!(e.to_string());
                return Ok(result);
            }
        };
        let existing = server
            .projects
            .entries
            .blocking_lock()
            .iter()
            .any(|entry| entry.root == root && entry.workspace.is_ok());
        result["root"] = json!(root);
        result["id"] = json!(project_id(&root));
        result["existing"] = json!(existing);
        result["branch"] = json!(delivery::branch(&root).ok());
        result["needsInit"] = json!(workflows.is_none());
        result["workflows"] = json!(workflows.unwrap_or_default());
        Ok(result)
    })
    .await
}

pub(super) async fn github_preview(
    State(server): State<Arc<Server>>,
    Json(input): Json<Value>,
) -> Api {
    let url = input["url"].as_str().unwrap_or_default().to_owned();
    let mut preview = github::preview(&server.projects.launch_dir, &url)
        .await
        .map_err(|e| (StatusCode::CONFLICT, Json(json!({"error": e.message}))))?;
    blocking(move || {
        let projects = &server.projects;
        let root = github::checkout_path(&projects.github_dir(&url), &url)?;
        let needs_clone = !root.try_exists()?;
        let entry = projects
            .entries
            .blocking_lock()
            .iter()
            .find(|p| p.root == root)
            .cloned();
        let workspace = entry.as_ref().and_then(|p| p.available().ok());
        let needs_init = !needs_clone
            && match workspace {
                Some(ws) => {
                    ws.workflows == root.join("workflows.yaml") && !ws.workflows.try_exists()?
                }
                None => inspect(&root)?.is_none(),
            };
        preview["checkout"] = json!({
            "path": root, "id": project_id(&root), "existing": workspace.is_some(),
            "needsClone": needs_clone, "needsInit": needs_init
        });
        Ok(preview)
    })
    .await
}

pub(super) async fn add(State(server): State<Arc<Server>>, Json(input): Json<Directory>) -> Api {
    blocking(move || {
        let dir = expand(&input.path)?;
        let projects = &server.projects;
        if let Some(url) = &input.url {
            tokio::runtime::Handle::current().block_on(github::prepare_checkout(
                &projects.github_dir(url),
                url,
                Some(&dir),
                &std::sync::atomic::AtomicBool::new(false),
            ))?;
        }
        let mut entries = projects.entries.blocking_lock();
        let root = git_root(&dir)?;
        let needs_init = inspect(&root)?.is_none();
        ensure!(
            root == dir.canonicalize()?,
            "The Git root changed. Preview the directory again."
        );
        let workflows = root.join("workflows.yaml");
        let config = root.join("spectl.config.yaml");
        if needs_init {
            ensure!(
                input.initialize,
                "The workflow file is missing. Confirm initialization first."
            );
            initialize_workflows(&root, &workflows, &config, false)?;
        }
        let entry = Entry::open(root.clone(), workflows, config);
        entry.available()?;
        projects.remember(&root, true)?;
        let id = entry.id.clone();
        if let Some(old) = entries.iter_mut().find(|p| p.root == root) {
            *old = entry;
        } else {
            entries.push(entry);
        }
        Ok(json!({"id":id,"initialized":needs_init}))
    })
    .await
}

pub(super) async fn remove(
    State(server): State<Arc<Server>>,
    RoutePath(id): RoutePath<String>,
) -> Api {
    blocking(move || {
        let projects = &server.projects;
        let mut entries = projects.entries.blocking_lock();
        let index = entries
            .iter()
            .position(|p| p.id == id)
            .context("Project not found.")?;
        projects.remember(&entries[index].root, false)?;
        entries.remove(index);
        Ok(json!({}))
    })
    .await
}
