//! `app/routers/mf.py`: the NAV-tracked instruments.

use axum::extract::State;
use axum::routing::{delete, get};
use axum::{Json, Router};

use crate::error::AppResult;
use crate::extract::Path;
use crate::schemas::mf::NavTrackedInstrument;
use crate::services::mfapi_nav;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/mf/nav-tracked", get(list_nav_tracked))
        .route(
            "/api/v1/mf/nav-tracked/{instrument_id}",
            delete(delete_nav_tracked),
        )
}

async fn list_nav_tracked(
    State(state): State<AppState>,
) -> AppResult<Json<Vec<NavTrackedInstrument>>> {
    Ok(Json(
        mfapi_nav::get_nav_tracked_instruments(&state.pool).await?,
    ))
}

async fn delete_nav_tracked(
    State(state): State<AppState>,
    Path(instrument_id): Path<i32>,
) -> AppResult<Json<Vec<NavTrackedInstrument>>> {
    mfapi_nav::remove_nav_tracked_instrument(&state.pool, instrument_id).await?;
    Ok(Json(
        mfapi_nav::get_nav_tracked_instruments(&state.pool).await?,
    ))
}
