use axum::extract::{DefaultBodyLimit, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post};
use axum::{Json, Router};

use crate::error::{AppError, AppResult};
use crate::extract::{Form, Multipart, Path, Query};
use crate::schemas::trades::{
    ImportBatch, ImportResponse, QuantityDiscrepancy, RollbackResponse, SplitCreditForm,
    SplitCreditResponse, TradesListResponse, TradesQuery,
};
use crate::services::{holdings_engine, trades};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/trades", get(list))
        .route("/api/v1/trades/imports", get(imports))
        .route("/api/v1/trades/template", get(template))
        .route("/api/v1/trades/discrepancies", get(discrepancies))
        .route(
            "/api/v1/trades/import",
            post(import_trades).layer(DefaultBodyLimit::disable()),
        )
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

/// Multipart: every part named `files` must be a file (one without a filename is a 422, as
/// FastAPI's `list[UploadFile]` validation is); at least one is required.
async fn import_trades(
    State(state): State<AppState>,
    Multipart(mut multipart): Multipart,
) -> AppResult<Json<ImportResponse>> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::Unprocessable(e.body_text()))?
    {
        if field.name() != Some("files") {
            continue;
        }
        let Some(filename) = field.file_name().map(str::to_string) else {
            return Err(AppError::Unprocessable("files: Expected UploadFile".into()));
        };
        let content = field
            .bytes()
            .await
            .map_err(|e| AppError::Unprocessable(e.body_text()))?;
        let filename = if filename.is_empty() {
            "upload.csv".to_string()
        } else {
            filename
        };
        files.push((filename, content.to_vec()));
    }
    if files.is_empty() {
        return Err(AppError::Unprocessable("files: Field required".into()));
    }
    Ok(Json(trades::import_trades(&state.pool, &files).await?))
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
