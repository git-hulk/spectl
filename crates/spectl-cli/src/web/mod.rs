mod projects;

use crate::commands::workflow::workflow_items;
use anyhow::{Context, Result};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use projects::Projects;
use serde::Deserialize;
use serde_json::{Value, json};
use spectl_core::evidence::mask_secrets_and_controls;
use spectl_workflow::{
    WorkflowStatus, delivery, github, inspect_runtimes, load_workflows,
    orchestrator::{Launch, project_secrets, start_web_run},
    pull_request, push,
    tasks::TaskDb,
};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::task::JoinHandle;

struct Workspace {
    root: PathBuf,
    workflows: PathBuf,
    config: PathBuf,
    db: TaskDb,
}
struct Server {
    projects: Projects,
    host: String,
    token: String,
    jobs: Mutex<Vec<(Arc<AtomicBool>, JoinHandle<WorkflowStatus>)>>,
}
type App = Arc<Workspace>;

pub async fn serve(root: PathBuf, workflows: PathBuf, config: PathBuf, port: u16) -> Result<()> {
    let projects = Projects::load(root, workflows, config)?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let host = listener.local_addr()?.to_string();
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!(e))?;
    let token = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let app = Arc::new(Server {
        projects,
        host,
        token,
        jobs: Mutex::default(),
    });
    let scoped = Router::new()
        .route("/workspace", get(workspace))
        .route("/github-preview", post(github_preview))
        .route("/runs", get(list).post(start))
        .route("/runs/{id}", get(detail))
        .route("/runs/{id}/review-diffs/{shard}/{round}", get(review_diff))
        .route("/runs/{id}/changes", get(changes))
        .route("/runs/{id}/follow-up-diff", get(follow_up_diff))
        .route("/runs/{id}/github-comments", get(github_comments))
        .route("/runs/{id}/github-reviews", post(github_review))
        .route(
            "/runs/{id}/pull-request",
            get(pull_request_preview).post(push_version),
        )
        .route("/runs/{id}/rebases", post(rebase))
        .route("/runs/{id}/cancellations", post(stop))
        .route("/runs/{id}/delete", post(delete_task))
        .route("/runs/{id}/landings", post(land))
        .route_layer(middleware::from_fn_with_state(
            app.clone(),
            projects::select,
        ));
    let router = Router::new()
        .route(
            "/licenses.txt",
            get(async || {
                concat!(
                    include_str!("../../../../web/dist/licenses.txt"),
                    "\nLobe Icons 1.107.0 (Claude and Codex)\n",
                    include_str!("../../../../assets/LICENSE-lobe-icons")
                )
            }),
        )
        .route(
            "/",
            get(async || Html(include_str!("../../../../web/dist/index.html"))),
        )
        .route(
            "/logo.png",
            get(async || {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../../../../assets/logo.png").as_slice(),
                )
            }),
        )
        .route(
            "/claude.svg",
            get(async || svg(include_str!("../../../../assets/claude.svg"))),
        )
        .route(
            "/codex.svg",
            get(async || svg(include_str!("../../../../assets/codex.svg"))),
        )
        .route(
            "/app.css",
            get(async || css(include_str!("../../../../web/dist/app.css"))),
        )
        .route(
            "/app.js",
            get(async || js(include_str!("../../../../web/dist/app.js"))),
        )
        .route(
            "/api/v1/runtimes",
            get(async || Json(inspect_runtimes().await)),
        )
        .route("/api/v1/projects", get(projects::list).post(projects::add))
        .route("/api/v1/projects/pick-folder", post(projects::pick_folder))
        .route("/api/v1/projects/preview", post(projects::preview))
        .route(
            "/api/v1/projects/github-preview",
            post(projects::github_preview),
        )
        .route("/api/v1/projects/{pid}/remove", post(projects::remove))
        .nest("/api/v1/projects/{pid}", scoped.clone())
        .nest("/api/v1", scoped)
        .layer(DefaultBodyLimit::max(32 * 1024))
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app.clone());
    println!("http://{}/#{}", app.host, app.token);
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    let jobs = std::mem::take(&mut *app.jobs.lock().unwrap());
    for (flag, _) in &jobs {
        flag.store(true, Ordering::SeqCst);
    }
    for (_, handle) in jobs {
        let _ = handle.await;
    }
    Ok(())
}

fn svg(s: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "image/svg+xml")], s)
}
fn js(s: &'static str) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        s,
    )
}
fn css(s: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], s)
}

async fn guard(State(app): State<Arc<Server>>, req: Request, next: Next) -> Response {
    {
        let value = |name: &str| req.headers().get(name).and_then(|v| v.to_str().ok());
        let origin = format!("http://{}", app.host);
        if value("host") != Some(&app.host)
            || value("origin").is_some_and(|s| s != origin)
            || (req.method() == "POST" && value("origin").is_none())
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        if req.uri().path().starts_with("/api/")
            && value("authorization") != Some(&format!("Bearer {}", app.token))
        {
            return StatusCode::UNAUTHORIZED.into_response();
        }
    }
    let mut response = next.run(req).await;
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    h.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    h.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    h.insert(header::CONTENT_SECURITY_POLICY,
        "default-src 'self'; style-src 'self' 'unsafe-inline'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'".parse().unwrap());
    response
}

type Api = Result<Json<Value>, (StatusCode, Json<Value>)>;

async fn blocking(f: impl FnOnce() -> Result<Value> + Send + 'static) -> Api {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(anyhow::Error::from)
        .and_then(|r| r)
        .map(Json)
        .map_err(|error| {
            (
                StatusCode::CONFLICT,
                Json(json!({"error":error.to_string()})),
            )
        })
}

async fn workspace(Extension(app): Extension<App>) -> Api {
    blocking(move || {
        use spectl_workflow::ReviewSeverity::{P0, P1, P2, P3};
        let review_labels: std::collections::BTreeMap<_, _> = [P0, P1, P2, P3]
            .map(|s| (s.as_str(), pull_request::review_label(s)))
            .into_iter()
            .collect();
        let mut errors = vec![];
        let (workflows, digest) = match load_workflows(&app.workflows, Some(&app.config)) {
            Ok(compiled) => (
                serde_json::to_value(workflow_items(&compiled))?,
                Some(compiled.digest),
            ),
            Err(diags) => {
                errors.extend(diags.into_iter().map(|d| d.message));
                (json!([]), None)
            }
        };
        let branch = delivery::branch(&app.root)
            .map_err(|e| errors.push(e.to_string()))
            .ok();
        let base = delivery::head(&app.root)
            .map_err(|e| errors.push(e.to_string()))
            .ok();
        Ok(json!({
            "name": app.root.file_name().unwrap_or_default().to_string_lossy(),
            "branch": branch, "baseSha": base, "workflows": workflows,
            "githubRepo": github::origin_repo(&app.root),
            "reviewLabels": review_labels, "fixSummary": pull_request::FIX_SUMMARY,
            "workflowDigest": digest, "errors": errors
        }))
    })
    .await
}

async fn github_preview(Extension(app): Extension<App>, Json(input): Json<Value>) -> Api {
    let url = input["url"].as_str().unwrap_or_default();
    let mut preview = github::preview(&app.root, url)
        .await
        .map_err(|e| (StatusCode::CONFLICT, Json(json!({"error": e.message}))))?;
    blocking(move || {
        // Task history masks the saved description. Mask this one too so the two can be compared.
        let body = preview["body"].as_str().unwrap_or_default();
        preview["body"] = json!(mask_secrets_and_controls(
            body,
            &project_secrets(&app.config)
        ));
        Ok(preview)
    })
    .await
}

async fn list(Extension(app): Extension<App>) -> Api {
    blocking(move || {
        app.db.recover(&app.root)?;
        Ok(json!(app.db.list()?))
    })
    .await
}

#[derive(Deserialize)]
struct RunPath {
    id: String,
}

#[derive(Deserialize)]
struct ReviewPath {
    id: String,
    shard: String,
    round: usize,
}

async fn detail(Extension(app): Extension<App>, Path(RunPath { id }): Path<RunPath>) -> Api {
    blocking(move || {
        let task_id = app.db.get(&id)?.context("Task not found.")?.task_id;
        // Read the revision first, so a change in between is picked up by the next poll.
        let (versions, revision) = app.db.versions(&task_id)?;
        let task = app.db.get(&id)?.context("Task not found.")?;
        let mut detail = serde_json::to_value(&task)?;
        if task_id != id {
            // The GitHub link and the opened PR belong to the whole task.
            let first = json!(app.db.get(&task_id)?.context("Task not found.")?.trace);
            for key in [
                "githubSource",
                "githubInstructions",
                "githubDetails",
                "openedPullRequest",
            ] {
                detail["trace"][key] = first[key].clone();
            }
        }
        detail["versions"] = json!(versions);
        detail["taskRevision"] = json!(revision);
        detail["findingGroups"] = json!(task.trace.finding_groups());
        Ok(detail)
    })
    .await
}

async fn start(
    State(server): State<Arc<Server>>,
    Extension(app): Extension<App>,
    headers: HeaderMap,
    Json(launch): Json<Launch>,
) -> Api {
    blocking(move || {
        let key = headers
            .get("Idempotency-Key")
            .and_then(|v| v.to_str().ok())
            .filter(|k| !k.is_empty() && k.len() <= 128)
            .context("Provide an Idempotency-Key.")?;
        let flag = Arc::new(AtomicBool::new(false));
        let (id, job) = tokio::runtime::Handle::current().block_on(start_web_run(
            &app.db,
            app.root.clone(),
            app.workflows.clone(),
            app.config.clone(),
            flag.clone(),
            launch,
            key,
        ))?;
        if let Some(handle) = job {
            let mut jobs = server.jobs.lock().unwrap();
            jobs.retain(|(_, job)| !job.is_finished());
            jobs.push((flag, handle));
        }
        Ok(json!({"runId":id}))
    })
    .await
}

async fn stop(Extension(app): Extension<App>, Path(RunPath { id }): Path<RunPath>) -> Api {
    blocking(move || {
        app.db.stop(&id)?;
        Ok(json!({"runId":id,"hostState":"stopping"}))
    })
    .await
}

#[derive(Deserialize)]
struct DeleteTask {
    revision: i64,
}

async fn delete_task(
    Extension(app): Extension<App>,
    Path(RunPath { id }): Path<RunPath>,
    Json(input): Json<DeleteTask>,
) -> Api {
    blocking(move || {
        app.db.delete(&id, input.revision)?;
        Ok(json!({"runId":id}))
    })
    .await
}

async fn review_diff(
    Extension(app): Extension<App>,
    Path(ReviewPath { id, shard, round }): Path<ReviewPath>,
) -> Api {
    blocking(move || {
        let patch = app.db.review_patch(&id, &shard, round)?;
        Ok(json!({ "patch": patch }))
    })
    .await
}

async fn github_comments(
    Extension(app): Extension<App>,
    Path(RunPath { id }): Path<RunPath>,
) -> Api {
    blocking(move || {
        let task = app.db.get(&id)?.context("Task not found.")?;
        let secrets = project_secrets(&app.config);
        tokio::runtime::Handle::current().block_on(github::comments(&app.root, &task, &secrets))
    })
    .await
}

async fn github_review(
    Extension(app): Extension<App>,
    Path(RunPath { id }): Path<RunPath>,
    Json(request): Json<pull_request::ReviewRequest>,
) -> Api {
    blocking(move || {
        let review_id = tokio::runtime::Handle::current().block_on(pull_request::submit_review(
            &app.root, &app.db, &id, request,
        ))?;
        Ok(json!({"reviewId":review_id}))
    })
    .await
}

async fn pull_request_preview(
    Extension(app): Extension<App>,
    Path(RunPath { id }): Path<RunPath>,
) -> Api {
    blocking(move || {
        tokio::runtime::Handle::current().block_on(push::preview(&app.root, &app.db, &id))
    })
    .await
}

async fn push_version(
    Extension(app): Extension<App>,
    Path(RunPath { id }): Path<RunPath>,
    Json(request): Json<push::PushRequest>,
) -> Api {
    blocking(move || {
        let url = tokio::runtime::Handle::current()
            .block_on(push::submit(&app.root, &app.db, &id, request))?;
        Ok(json!({"url": url}))
    })
    .await
}

async fn follow_up_diff(
    Extension(app): Extension<App>,
    Path(RunPath { id }): Path<RunPath>,
) -> Api {
    blocking(move || {
        let task = app.db.get(&id)?.context("Task not found.")?;
        let patch = delivery::follow_up_patch(&app.root, &task)?;
        Ok(json!({"patch": mask_secrets_and_controls(&patch, &project_secrets(&app.config))}))
    })
    .await
}

async fn changes(Extension(app): Extension<App>, Path(RunPath { id }): Path<RunPath>) -> Api {
    blocking(move || {
        let task = app.db.get(&id)?.context("Task not found.")?;
        let patch = delivery::patch(&app.root, &task)?;
        let clean = delivery::clean(&app.root)?;
        let base = delivery::delivery_base(&task);
        let branches = delivery::local_branches(&app.root)?;
        let head = branches
            .iter()
            .find(|b| b.current && b.name == task.branch)
            .map(|b| b.head_sha.as_str());
        Ok(json!({
            "branch": task.branch, "branches": branches, "baseSha": base, "headSha": head,
            "candidateSha": task.candidate_sha, "clean": clean, "current": head == Some(base),
            "patch": mask_secrets_and_controls(&patch,&project_secrets(&app.config))
        }))
    })
    .await
}

async fn rebase(
    Extension(app): Extension<App>,
    Path(RunPath { id }): Path<RunPath>,
    Json(expected): Json<delivery::RebaseRequest>,
) -> Api {
    blocking(move || {
        tokio::runtime::Handle::current().block_on(delivery::rebase(
            &app.root,
            &app.db,
            &id,
            &app.workflows,
            &app.config,
            &expected,
        ))?;
        Ok(json!({"runId":id}))
    })
    .await
}

async fn land(
    Extension(app): Extension<App>,
    Path(RunPath { id }): Path<RunPath>,
    Json(expected): Json<delivery::Confirmation>,
) -> Api {
    blocking(move || {
        delivery::land(&app.root, &app.db, &id, &expected)?;
        Ok(json!({"runId":id,"delivery":"landed"}))
    })
    .await
}
