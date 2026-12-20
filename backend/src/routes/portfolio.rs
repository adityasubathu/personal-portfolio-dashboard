use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};

use crate::error::AppResult;
use crate::schemas::portfolio::NavPoint;
use crate::services::nav_history;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/v1/portfolio/nav-history", get(nav_history_json))
}

async fn nav_history_json(State(state): State<AppState>) -> AppResult<Json<Vec<NavPoint>>> {
    Ok(Json(nav_history::compute_nav_series(&state.pool).await?))
}
