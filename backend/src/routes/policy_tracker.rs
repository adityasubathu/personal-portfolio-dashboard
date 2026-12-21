//! `app/routers/policy_tracker.py`: the Policy Tracker page.

use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::header::CONTENT_TYPE;
use axum::routing::{get, put};
use axum::{Json, Router};

use crate::error::{AppError, AppResult};
use crate::extract::Path;
use crate::schemas::policy_tracker::{PolicyTracker, Trigger, TriggerStateUpdate};
use crate::services::policy_tracker;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/policy-tracker", get(get_policy_tracker))
        .route("/api/v1/policy-tracker/state/{key}", put(set_trigger_state))
}

async fn get_policy_tracker(State(state): State<AppState>) -> AppResult<Json<PolicyTracker>> {
    Ok(Json(policy_tracker::evaluate_all(&state.pool).await?))
}

/// Answers the updated trigger, or `null` for a key no trigger has.
async fn set_trigger_state(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> AppResult<Json<Option<Trigger>>> {
    let content_type = match headers.get(CONTENT_TYPE) {
        Some(value) => Some(
            value
                .to_str()
                .map_err(|_| AppError::Unprocessable("body: invalid content type".into()))?,
        ),
        None => None,
    };
    let update = TriggerStateUpdate::parse(content_type, &body)?;
    Ok(Json(
        policy_tracker::set_trigger_state(&state.pool, &key, &update).await?,
    ))
}
