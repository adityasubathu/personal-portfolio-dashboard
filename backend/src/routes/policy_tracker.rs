//! `app/routers/policy_tracker.py`: the Policy Tracker page.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};

use crate::error::AppResult;
use crate::schemas::policy_tracker::PolicyTracker;
use crate::services::policy_tracker;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/v1/policy-tracker", get(get_policy_tracker))
}

async fn get_policy_tracker(State(state): State<AppState>) -> AppResult<Json<PolicyTracker>> {
    Ok(Json(policy_tracker::evaluate_all(&state.pool).await?))
}
