use axum::extract::State;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};

use crate::error::AppResult;
use crate::extract::{Form, Path, Query};
use crate::schemas::trades::{
    ImportBatch, QuantityDiscrepancy, RollbackResponse, SplitCreditForm, SplitCreditResponse,
    TradesListResponse, TradesQuery,
};
use crate::services::{holdings_engine, trades};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/trades", get(list))
        .route("/api/v1/trades/imports", get(imports))
        .route("/api/v1/trades/template", get(template))
        .route("/api/v1/trades/discrepancies", get(discrepancies))
        .route("/api/v1/trades/split-credit", post(split_credit))
        .route("/api/v1/trades/import/{batch_id}", delete(rollback_import))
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

async fn split_credit(
    State(state): State<AppState>,
    Form(form): Form<SplitCreditForm>,
) -> AppResult<Json<SplitCreditResponse>> {
    Ok(Json(trades::add_split_credit(&state.pool, &form).await?))
}

async fn rollback_import(
    State(state): State<AppState>,
    Path(batch_id): Path<String>,
) -> AppResult<Json<RollbackResponse>> {
    Ok(Json(trades::rollback_import(&state.pool, &batch_id).await?))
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
