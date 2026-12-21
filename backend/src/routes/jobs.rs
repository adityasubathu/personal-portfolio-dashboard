//! `app/routers/jobs.py`. Starting or cancelling a job of a Python-owned kind is forwarded to the
//! Python app (TRANSITIONAL, `jobs::PYTHON_OWNED_KINDS`); everything else is served here.

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::HeaderMap;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::error::{AppError, AppResult};
use crate::extract::Path;
use crate::jobs::{is_python_owned, manager, runners};
use crate::proxy;
use crate::schemas::jobs::{JobDetail, JobStartRequest, JobSummary};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/jobs",
            get(list_jobs).post(start_job).delete(clear_jobs),
        )
        .route("/api/v1/jobs/{job_id}", get(get_job).delete(delete_job))
        .route("/api/v1/jobs/{job_id}/read", post(mark_read))
        .route("/api/v1/jobs/{job_id}/cancel", post(cancel_job))
}

async fn list_jobs(State(state): State<AppState>) -> AppResult<Json<Vec<JobSummary>>> {
    Ok(Json(manager::list_jobs(&state.pool).await?))
}

async fn start_job(State(state): State<AppState>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(bytes) => bytes,
        Err(error) => return AppError::BadRequest(error.to_string()).into_response(),
    };
    let request = match parse_start_request(&parts.headers, &bytes) {
        Ok(request) => request,
        Err(error) => return error.into_response(),
    };
    if is_python_owned(&request.kind) {
        let req = Request::from_parts(parts, Body::from(bytes));
        return proxy::forward(State(state), req).await;
    }
    start(&state, request).await.into_response()
}

/// FastAPI's JSON body rule: no content type or `application/json` / `application/*+json` is
/// parsed as JSON; anything else, bad JSON, a missing `kind`, a `params` that is not an object or
/// an unknown kind is a 422.
fn parse_start_request(headers: &HeaderMap, body: &Bytes) -> AppResult<JobStartRequest> {
    let is_json = headers.get(CONTENT_TYPE).is_none_or(|value| {
        let mime = value.to_str().unwrap_or("");
        let mime = mime
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let (main, sub) = mime.split_once('/').unwrap_or((mime.as_str(), ""));
        main == "application" && (sub == "json" || sub.ends_with("+json"))
    });
    if !is_json {
        return Err(AppError::Unprocessable(
            "body: Input should be a valid dictionary or object to extract fields from".into(),
        ));
    }
    let request: JobStartRequest = serde_json::from_slice(body)
        .map_err(|error| AppError::Unprocessable(format!("body: {error}")))?;
    if !is_python_owned(&request.kind) && runners::runnable(&request.kind).is_none() {
        return Err(AppError::Unprocessable(format!(
            "body.kind: unknown job kind {:?}",
            request.kind
        )));
    }
    Ok(request)
}

async fn start(state: &AppState, request: JobStartRequest) -> AppResult<Json<JobSummary>> {
    let kind = runners::runnable(&request.kind)
        .ok_or_else(|| AppError::BadRequest(format!("Unknown job kind: {}", request.kind)))?;
    let id = manager::start_job(state, kind, request.params).await?;
    let summary = manager::get_summary(&state.pool, id)
        .await?
        .ok_or_else(|| AppError::Internal(format!("job {id} vanished after starting")))?;
    Ok(Json(summary))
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

async fn cancel_job(
    State(state): State<AppState>,
    Path(job_id): Path<i32>,
    req: Request,
) -> Response {
    match manager::job_kind(&state.pool, job_id).await {
        Ok(Some(kind)) if is_python_owned(&kind) => proxy::forward(State(state), req).await,
        Ok(_) => match manager::cancel_job(&state, job_id).await {
            Ok(()) => Json(json!({"ok": true})).into_response(),
            Err(error) => error.into_response(),
        },
        Err(error) => error.into_response(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(content_type: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(value) = content_type {
            headers.insert(CONTENT_TYPE, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    fn parse(content_type: Option<&str>, body: &str) -> AppResult<JobStartRequest> {
        parse_start_request(&headers(content_type), &Bytes::from(body.to_string()))
    }

    fn is_422(result: AppResult<JobStartRequest>) -> bool {
        matches!(result, Err(AppError::Unprocessable(_)))
    }

    #[test]
    fn json_bodies_parse_with_python_defaults() {
        let request = parse(
            Some("application/json"),
            r#"{"kind": "kite_price_history"}"#,
        )
        .unwrap();
        assert_eq!(request.kind, "kite_price_history");
        assert!(request.params.is_empty());
        let request = parse(
            None,
            r#"{"kind": "mf_nav_history", "params": {"source": "amfi"}, "extra": 1}"#,
        )
        .unwrap();
        assert_eq!(request.params["source"], "amfi");
        assert!(
            parse(
                Some("Application/Vnd.Api+JSON; charset=utf-8"),
                r#"{"kind": "mf_disclosures"}"#
            )
            .is_ok()
        );
    }

    #[test]
    fn invalid_bodies_are_422() {
        let json = Some("application/json");
        assert!(is_422(parse(json, "")));
        assert!(is_422(parse(json, "notjson")));
        assert!(is_422(parse(json, "{}")));
        assert!(is_422(parse(json, r#"{"kind": "bogus"}"#)));
        assert!(is_422(parse(json, r#"{"kind": 5}"#)));
        assert!(is_422(parse(
            json,
            r#"{"kind": "kite_index_history", "params": 5}"#
        )));
        assert!(is_422(parse(
            json,
            r#"{"kind": "kite_index_history", "params": null}"#
        )));
        assert!(is_422(parse(
            Some("application/x-www-form-urlencoded"),
            r#"{"kind": "kite_index_history"}"#
        )));
        assert!(is_422(parse(
            Some("text/plain"),
            r#"{"kind": "kite_index_history"}"#
        )));
    }
}
