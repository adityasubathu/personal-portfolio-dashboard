use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};

use crate::error::AppResult;
use crate::extract::Path;
use crate::schemas::charts::{ChartInstrument, NavChartData, PriceChartData};
use crate::services::charts;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/charts/instruments", get(instruments))
        .route("/api/v1/charts/nav-instruments", get(nav_instruments))
        .route("/api/v1/charts/price/{instrument_id}", get(price))
        .route("/api/v1/charts/nav/{instrument_id}", get(nav))
}

async fn instruments(State(state): State<AppState>) -> AppResult<Json<Vec<ChartInstrument>>> {
    Ok(Json(charts::price_instruments(&state.pool).await?))
}

async fn nav_instruments(State(state): State<AppState>) -> AppResult<Json<Vec<ChartInstrument>>> {
    Ok(Json(charts::nav_instruments(&state.pool).await?))
}

async fn price(
    State(state): State<AppState>,
    Path(instrument_id): Path<i32>,
) -> AppResult<Json<PriceChartData>> {
    Ok(Json(charts::price_chart(&state.pool, instrument_id).await?))
}

async fn nav(
    State(state): State<AppState>,
    Path(instrument_id): Path<i32>,
) -> AppResult<Json<NavChartData>> {
    Ok(Json(charts::nav_chart(&state.pool, instrument_id).await?))
}
