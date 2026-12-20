use axum::Router;

use crate::state::AppState;

mod charts;
mod demo;
mod market_sentiment;
mod portfolio;
mod settings;
mod trades;

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(demo::router())
        .merge(settings::router())
        .merge(charts::router())
        .merge(trades::router())
        .merge(market_sentiment::router())
        .merge(portfolio::router())
}
