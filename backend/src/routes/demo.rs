use std::path::Path;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};

use crate::error::AppResult;
use crate::schemas::status::{AppStatus, DemoReset};
use crate::services::demo_seed;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/status", get(status))
        .route("/api/v1/demo/reset", post(reset_demo))
}

async fn status(State(state): State<AppState>) -> Json<AppStatus> {
    Json(AppStatus {
        demo_mode: state.config.demo_mode,
    })
}

async fn reset_demo(State(state): State<AppState>) -> AppResult<Json<DemoReset>> {
    if !state.config.demo_mode {
        return Ok(Json(DemoReset {
            ok: false,
            message: "Not in demo mode",
        }));
    }
    demo_seed::reset_demo(&state.pool, Path::new(&state.config.demo_data_dir)).await?;
    Ok(Json(DemoReset {
        ok: true,
        message: "Demo data reset",
    }))
}
