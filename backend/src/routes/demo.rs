use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};

use crate::schemas::status::AppStatus;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/v1/status", get(status))
}

async fn status(State(state): State<AppState>) -> Json<AppStatus> {
    Json(AppStatus {
        demo_mode: state.config.demo_mode,
    })
}
