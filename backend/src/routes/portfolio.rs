use axum::extract::{DefaultBodyLimit, State};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Map, json};

use crate::error::{AppError, AppResult};
use crate::extract::{Multipart, Query, form_int, parse_bool};
use crate::schemas::kite::LtpUpdate;
use crate::schemas::portfolio::{
    DirectHoldingsResponse, HoldingsQuery, InstrumentListItem, NavPoint, SummaryCards,
};
use crate::services::manual_ohlc::{self, IngestResult};
use crate::services::{holdings_engine, kite_historical, kite_sync, nav_history, portfolio};
use crate::sse::{sse_error, sse_stream};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/portfolio/direct", get(direct_holdings))
        .route("/api/v1/portfolio/summary-cards", get(summary_cards))
        .route("/api/v1/portfolio/instruments", get(traded_instruments))
        .route("/api/v1/portfolio/nav-history", get(nav_history_json))
        .route("/api/v1/portfolio/update-ltp", post(update_ltp))
        .route(
            "/api/v1/portfolio/upload-ohlc",
            post(upload_ohlc).layer(DefaultBodyLimit::disable()),
        )
        .route(
            "/api/v1/portfolio/fetch-ohlc/stream",
            get(fetch_ohlc_stream),
        )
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

/// A missing config or token is a 400 `{"error": ..}`; other failures are 500s.
async fn update_ltp(State(state): State<AppState>) -> AppResult<Json<LtpUpdate>> {
    Ok(Json(kite_sync::update_ltp(&state.pool, &state.kite).await?))
}

async fn nav_history_json(State(state): State<AppState>) -> AppResult<Json<Vec<NavPoint>>> {
    Ok(Json(nav_history::compute_nav_series(&state.pool).await?))
}

/// Multipart fields `instrument_id` (text) and `file` (a file part); the last of each wins.
async fn upload_ohlc(
    State(state): State<AppState>,
    Multipart(mut multipart): Multipart,
) -> AppResult<Json<IngestResult>> {
    let mut instrument_id = None;
    let mut file = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::Unprocessable(e.body_text()))?
    {
        match field.name() {
            Some("instrument_id") => {
                instrument_id = Some(
                    field
                        .text()
                        .await
                        .map_err(|e| AppError::Unprocessable(e.body_text()))?,
                );
            }
            Some("file") if field.file_name().is_some() => {
                file = Some(
                    field
                        .bytes()
                        .await
                        .map_err(|e| AppError::Unprocessable(e.body_text()))?,
                );
            }
            _ => {}
        }
    }
    let instrument_id = instrument_id
        .ok_or_else(|| AppError::Unprocessable("instrument_id: Field required".into()))?;
    let instrument_id = form_int("instrument_id", &instrument_id)?;
    let file = file.ok_or_else(|| AppError::Unprocessable("file: Field required".into()))?;
    Ok(Json(
        manual_ohlc::ingest_csv(&state.pool, instrument_id, &file).await?,
    ))
}

#[derive(Deserialize)]
struct FetchOhlcQuery {
    ticker: String,
    start_date: String,
    #[serde(default)]
    end_date: String,
    skip_token_check: Option<String>,
}

/// SSE: Kite candles for one ticker, then an LTP and XIRR refresh. Unparseable dates are a lone
/// failed `done` event (HTTP 200); a missing `ticker`/`start_date` or a bad flag is a 422.
async fn fetch_ohlc_stream(
    State(state): State<AppState>,
    Query(query): Query<FetchOhlcQuery>,
) -> AppResult<Response> {
    let skip_token_check = match query.skip_token_check.as_deref() {
        Some(raw) => parse_bool("skip_token_check", raw)?,
        None => false,
    };
    let Some(start) = manual_ohlc::parse_date(&query.start_date) else {
        return Ok(sse_error(format!(
            "Unrecognised start date: '{}'",
            query.start_date
        )));
    };
    let mut end = None;
    if !query.end_date.trim().is_empty() {
        let Some(parsed) = manual_ohlc::parse_date(&query.end_date) else {
            return Ok(sse_error(format!(
                "Unrecognised end date: '{}'",
                query.end_date
            )));
        };
        end = Some(parsed);
    }

    Ok(sse_stream(move |progress| async move {
        let result = kite_historical::fetch_ohlc_for_ticker(
            &state.pool,
            &state.kite,
            &query.ticker,
            start,
            end,
            skip_token_check,
            &progress,
        )
        .await?;
        let ltp = kite_sync::refresh_ltp_and_xirr(&state.pool, &state.kite, &progress).await?;
        Ok(Map::from_iter([
            ("result".to_string(), result),
            ("ltp".to_string(), json!(ltp)),
        ]))
    }))
}
