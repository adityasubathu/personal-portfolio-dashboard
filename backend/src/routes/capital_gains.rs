use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};

use crate::error::AppResult;
use crate::extract::Path;
use crate::schemas::capital_gains::{AvailableFys, CapitalGainsResponse};
use crate::services::capital_gains;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/capital-gains/years", get(available_years))
        .route("/api/v1/capital-gains/{fy}", get(fy_gains))
}

async fn available_years(State(state): State<AppState>) -> AppResult<Json<AvailableFys>> {
    Ok(Json(AvailableFys {
        fys: capital_gains::get_available_fys(&state.pool).await?,
    }))
}

async fn fy_gains(
    State(state): State<AppState>,
    Path(fy): Path<String>,
) -> AppResult<Json<CapitalGainsResponse>> {
    Ok(Json(
        capital_gains::get_capital_gains(&state.pool, &fy).await?,
    ))
}
