//! `app/routers/jobs.py`. Until step 4 of the stage 8 subplan, starting and cancelling jobs is
//! still answered by the Python app (through the fallback proxy).

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::error::{AppError, AppResult};
use crate::extract::Path;
use crate::jobs::manager;
use crate::proxy;
use crate::schemas::jobs::{JobDetail, JobSummary};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/jobs",
            get(list_jobs).post(proxy::forward).delete(clear_jobs),
        )
        .route("/api/v1/jobs/{job_id}", get(get_job).delete(delete_job))
        .route("/api/v1/jobs/{job_id}/read", post(mark_read))
}

async fn list_jobs(State(state): State<AppState>) -> AppResult<Json<Vec<JobSummary>>> {
    Ok(Json(manager::list_jobs(&state.pool).await?))
}

async fn clear_jobs(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let deleted = manager::delete_finished(&state.pool).await?;
    Ok(Json(json!({"deleted": deleted})))
}

async fn get_job(
    State(state): State<AppState>,
    Path(job_id): Path<i32>,
) -> AppResult<Json<JobDetail>> {
    manager::get_detail(&state.pool, job_id)
        .await?
        .map(Json)
        .ok_or_else(|| AppError::NotFound("Job not found".into()))
}

async fn mark_read(
    State(state): State<AppState>,
    Path(job_id): Path<i32>,
) -> AppResult<Json<JobSummary>> {
    manager::mark_read(&state.pool, job_id)
        .await?
        .map(Json)
        .ok_or_else(|| AppError::NotFound("Job not found".into()))
}

async fn delete_job(
    State(state): State<AppState>,
    Path(job_id): Path<i32>,
) -> AppResult<Json<Value>> {
    if !manager::delete_job(&state.pool, job_id).await? {
        return Err(AppError::NotFound("Job not found or still running".into()));
    }
    Ok(Json(json!({"ok": true})))
}
