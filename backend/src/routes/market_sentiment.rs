use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use crate::error::{AppError, AppResult};
use crate::extract::Query;
use crate::schemas::market_sentiment::{
    MarketBreadth, SectorTrends, Sentiment, SentimentSeries, SentimentSummary,
};
use crate::services::market_sentiment;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/market-sentiment/summary", get(summary))
        .route("/api/v1/market-sentiment/series", get(series))
        .route("/api/v1/market-sentiment/breadth", get(breadth))
        .route("/api/v1/market-sentiment/sector-trends", get(sector_trends))
}

fn default_index() -> String {
    "nifty50".to_string()
}

fn default_days() -> i64 {
    365
}

#[derive(Deserialize)]
struct SummaryQuery {
    #[serde(default = "default_index")]
    index: String,
}

#[derive(Deserialize)]
struct SeriesQuery {
    #[serde(default = "default_days")]
    days: i64,
    #[serde(default = "default_index")]
    index: String,
}

/// `_resolve`: unknown index → 400 `{"detail": "unknown index: <index>"}`.
fn resolve(index: &str) -> AppResult<&'static str> {
    market_sentiment::sentiment_symbol(index)
        .ok_or_else(|| AppError::BadRequest(format!("unknown index: {index}")))
}

async fn summary(
    State(state): State<AppState>,
    Query(query): Query<SummaryQuery>,
) -> AppResult<Json<Sentiment<SentimentSummary>>> {
    let symbol = resolve(&query.index)?;
    Ok(Json(
        market_sentiment::sentiment_summary(&state.pool, symbol).await?,
    ))
}

async fn series(
    State(state): State<AppState>,
    Query(query): Query<SeriesQuery>,
) -> AppResult<Json<Sentiment<SentimentSeries>>> {
    let symbol = resolve(&query.index)?;
    Ok(Json(
        market_sentiment::sentiment_series(&state.pool, query.days, symbol).await?,
    ))
}

async fn breadth(State(state): State<AppState>) -> AppResult<Json<Sentiment<MarketBreadth>>> {
    Ok(Json(market_sentiment::market_breadth(&state.pool).await?))
}

async fn sector_trends(State(state): State<AppState>) -> AppResult<Json<Sentiment<SectorTrends>>> {
    Ok(Json(market_sentiment::sector_trends(&state.pool).await?))
}
