use axum::extract::State;
use axum::routing::{delete, get};
use axum::{Json, Router};

use crate::error::AppResult;
use crate::schemas::settings::{DbInfo, DeleteResult};
use crate::services::settings;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/settings/db-info", get(db_info))
        .route("/api/v1/settings/trades", delete(delete_trades))
        .route(
            "/api/v1/settings/price-history",
            delete(delete_price_history),
        )
        .route("/api/v1/settings/nav-history", delete(delete_nav_history))
        .route("/api/v1/settings/mf-breakdown", delete(delete_mf_breakdown))
        .route(
            "/api/v1/settings/manual-assets",
            delete(delete_manual_assets),
        )
}

async fn db_info(State(state): State<AppState>) -> AppResult<Json<DbInfo>> {
    Ok(Json(settings::db_info(&state.config.database_url)?))
}

async fn delete_trades(State(state): State<AppState>) -> AppResult<Json<DeleteResult>> {
    Ok(Json(settings::delete_trades(&state.pool).await?))
}

async fn delete_price_history(State(state): State<AppState>) -> AppResult<Json<DeleteResult>> {
    Ok(Json(settings::delete_price_history(&state.pool).await?))
}

async fn delete_nav_history(State(state): State<AppState>) -> AppResult<Json<DeleteResult>> {
    Ok(Json(settings::delete_nav_history(&state.pool).await?))
}

async fn delete_mf_breakdown(State(state): State<AppState>) -> AppResult<Json<DeleteResult>> {
    Ok(Json(settings::delete_mf_breakdown(&state.pool).await?))
}

async fn delete_manual_assets(State(state): State<AppState>) -> AppResult<Json<DeleteResult>> {
    Ok(Json(settings::delete_manual_assets(&state.pool).await?))
}
