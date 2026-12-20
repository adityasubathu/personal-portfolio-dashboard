use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};

use crate::error::AppResult;
use crate::extract::FormFields;
use crate::schemas::manual_assets::UsdinrInfo;
use crate::services::usdinr;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/api/v1/usdinr/manual", post(set_manual_rate))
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
