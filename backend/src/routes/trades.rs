use axum::extract::State;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};

use crate::error::AppResult;
use crate::extract::Query;
use crate::schemas::trades::{ImportBatch, QuantityDiscrepancy, TradesListResponse, TradesQuery};
use crate::services::{holdings_engine, trades};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/trades", get(list))
        .route("/api/v1/trades/imports", get(imports))
        .route("/api/v1/trades/template", get(template))
        .route("/api/v1/trades/discrepancies", get(discrepancies))
}

async fn list(
    State(state): State<AppState>,
    Query(query): Query<TradesQuery>,
) -> AppResult<Json<TradesListResponse>> {
    query.validate()?;
    Ok(Json(
        trades::list_trades_grouped(&state.pool, query.page, query.per_page, &query.q).await?,
    ))
}

async fn imports(State(state): State<AppState>) -> AppResult<Json<Vec<ImportBatch>>> {
    Ok(Json(trades::list_imports(&state.pool).await?))
}

async fn discrepancies(State(state): State<AppState>) -> AppResult<Json<Vec<QuantityDiscrepancy>>> {
    Ok(Json(
        holdings_engine::list_quantity_discrepancies(&state.pool).await?,
    ))
}

async fn template() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                CONTENT_DISPOSITION,
                "attachment; filename=trades_template.csv",
            ),
        ],
        trades::TEMPLATE_CSV,
    )
}
