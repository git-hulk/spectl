use crate::commands::workflow::workflow_items;
use anyhow::{Context, Result};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use spectl_core::evidence::mask_secrets_and_controls;
use spectl_workflow::{
    WorkflowStatus, compile_workflows, delivery, github,
    orchestrator::{Launch, project_secrets, start_web_run},
    pull_request,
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
    host: String,
    token: String,
    jobs: Mutex<Vec<(Arc<AtomicBool>, JoinHandle<WorkflowStatus>)>>,
}
type App = Arc<Workspace>;

pub async fn serve(root: PathBuf, workflows: PathBuf, config: PathBuf, port: u16) -> Result<()> {
    let root = root.canonicalize()?;
    let db = TaskDb::open(&root, &project_secrets(&config))?;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let host = listener.local_addr()?.to_string();
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!(e))?;
    let token = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let app = Arc::new(Workspace {
        root,
        workflows,
        config,
        db,
        host,
        token,
        jobs: Mutex::default(),
    });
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
        .route("/api/v1/workspace", get(workspace))
        .route("/api/v1/github-preview", post(github_preview))
        .route("/api/v1/runs", get(list).post(start))
        .route("/api/v1/runs/{id}", get(detail))
        .route(
            "/api/v1/runs/{id}/review-diffs/{shard}/{round}",
            get(review_diff),
        )
        .route("/api/v1/runs/{id}/changes", get(changes))
        .route("/api/v1/runs/{id}/follow-up-diff", get(follow_up_diff))
        .route("/api/v1/runs/{id}/github-reviews", post(github_review))
        .route("/api/v1/runs/{id}/rebases", post(rebase))
        .route("/api/v1/runs/{id}/cancellations", post(stop))
        .route("/api/v1/runs/{id}/landings", post(land))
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

async fn guard(State(app): State<App>, req: Request, next: Next) -> Response {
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

async fn workspace(State(app): State<App>) -> Api {
    blocking(move || {
        use spectl_workflow::ReviewSeverity::{P0, P1, P2, P3};
        let review_labels: std::collections::BTreeMap<_, _> = [P0, P1, P2, P3]
            .map(|s| (s.as_str(), pull_request::review_label(s)))
            .into_iter()
            .collect();
        let mut errors = vec![];
        let (workflows, digest) = match compile_workflows(&app.workflows) {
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
            "reviewLabels": review_labels, "fixSummary": pull_request::FIX_SUMMARY,
            "workflowDigest": digest, "errors": errors
        }))
    })
    .await
}

async fn github_preview(State(app): State<App>, Json(input): Json<Value>) -> Api {
    let url = input["url"].as_str().unwrap_or_default();
    github::preview(&app.root, url)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::CONFLICT, Json(json!({"error": e.message}))))
}

async fn list(State(app): State<App>) -> Api {
    blocking(move || {
        app.db.recover(&app.root)?;
        Ok(json!(app.db.list()?))
    })
    .await
}

async fn detail(State(app): State<App>, Path(id): Path<String>) -> Api {
    blocking(move || {
        Ok(serde_json::to_value(
            app.db.get(&id)?.context("Task not found.")?,
        )?)
    })
    .await
}

async fn start(State(app): State<App>, headers: HeaderMap, Json(launch): Json<Launch>) -> Api {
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
            let mut jobs = app.jobs.lock().unwrap();
            jobs.retain(|(_, job)| !job.is_finished());
            jobs.push((flag, handle));
        }
        Ok(json!({"runId":id}))
    })
    .await
}

async fn stop(State(app): State<App>, Path(id): Path<String>) -> Api {
    blocking(move || {
        app.db.stop(&id)?;
        Ok(json!({"runId":id,"hostState":"stopping"}))
    })
    .await
}

async fn review_diff(
    State(app): State<App>,
    Path((id, shard, round)): Path<(String, String, usize)>,
) -> Api {
    blocking(move || {
        let patch = app.db.review_patch(&id, &shard, round)?;
        Ok(json!({ "patch": patch }))
    })
    .await
}

async fn github_review(
    State(app): State<App>,
    Path(id): Path<String>,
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

async fn follow_up_diff(State(app): State<App>, Path(id): Path<String>) -> Api {
    blocking(move || {
        let task = app.db.get(&id)?.context("Task not found.")?;
        let patch = delivery::follow_up_patch(&app.root, &task)?;
        Ok(json!({"patch": mask_secrets_and_controls(&patch, &project_secrets(&app.config))}))
    })
    .await
}

async fn changes(State(app): State<App>, Path(id): Path<String>) -> Api {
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
    State(app): State<App>,
    Path(id): Path<String>,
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
    State(app): State<App>,
    Path(id): Path<String>,
    Json(expected): Json<delivery::Confirmation>,
) -> Api {
    blocking(move || {
        delivery::land(&app.root, &app.db, &id, &expected)?;
        Ok(json!({"runId":id,"delivery":"landed"}))
    })
    .await
}
