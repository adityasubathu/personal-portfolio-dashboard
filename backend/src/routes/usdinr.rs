use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};

use crate::error::{AppError, AppResult};
use crate::extract::FormFields;
use crate::schemas::manual_assets::UsdinrInfo;
use crate::services::usdinr;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/usdinr/refresh", post(refresh_rate))
        .route("/api/v1/usdinr/manual", post(set_manual_rate))
}

/// Any failure is a 400 `{"error": ..}`, as Python catches every exception here.
async fn refresh_rate(State(state): State<AppState>) -> AppResult<Json<UsdinrInfo>> {
    usdinr::refresh_usdinr_rate(&state.pool, &state.kite)
        .await
        .map(Json)
        .map_err(|error| AppError::Invalid(error.to_string()))
}

async fn set_manual_rate(
    State(state): State<AppState>,
    form: FormFields,
) -> AppResult<Json<UsdinrInfo>> {
    let rate = form.float("rate")?;
    Ok(Json(
        usdinr::set_usdinr_rate_manual(&state.pool, rate).await?,
    ))
}
