use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};

use crate::error::AppResult;
use crate::schemas::manual_assets::ManualAssetsSummary;
use crate::services::manual_assets;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/v1/manual-assets", get(list_assets))
}

async fn list_assets(State(state): State<AppState>) -> AppResult<Json<ManualAssetsSummary>> {
    Ok(Json(
        manual_assets::get_manual_assets_summary(&state.pool).await?,
    ))
}
