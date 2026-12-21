//! `app/routers/mf_breakdown.py`: the allocation routes (stage 11). The composition and fund
//! change routes are still served by Python through the proxy.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::Value;

use crate::error::AppResult;
use crate::services::allocation;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/v1/mf-breakdown/chart-data", get(chart_data))
}

async fn chart_data(State(state): State<AppState>) -> AppResult<Json<Value>> {
    Ok(Json(
        allocation::get_breakdown_chart_data(&state.pool).await?,
    ))
}
