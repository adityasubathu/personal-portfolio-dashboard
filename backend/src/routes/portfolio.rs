use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};

use crate::error::AppResult;
use crate::extract::Query;
use crate::schemas::portfolio::{
    DirectHoldingsResponse, HoldingsQuery, InstrumentListItem, NavPoint, SummaryCards,
};
use crate::services::{holdings_engine, nav_history, portfolio};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/portfolio/direct", get(direct_holdings))
        .route("/api/v1/portfolio/summary-cards", get(summary_cards))
        .route("/api/v1/portfolio/instruments", get(traded_instruments))
        .route("/api/v1/portfolio/nav-history", get(nav_history_json))
}

async fn direct_holdings(
    State(state): State<AppState>,
    Query(query): Query<HoldingsQuery>,
) -> AppResult<Json<DirectHoldingsResponse>> {
    Ok(Json(
        holdings_engine::get_direct_holdings(&state.pool, &query).await?,
    ))
}

async fn summary_cards(State(state): State<AppState>) -> AppResult<Json<SummaryCards>> {
    Ok(Json(portfolio::summary_cards(&state.pool).await?))
}

async fn traded_instruments(
    State(state): State<AppState>,
) -> AppResult<Json<Vec<InstrumentListItem>>> {
    Ok(Json(portfolio::traded_instruments(&state.pool).await?))
}

async fn nav_history_json(State(state): State<AppState>) -> AppResult<Json<Vec<NavPoint>>> {
    Ok(Json(nav_history::compute_nav_series(&state.pool).await?))
}
