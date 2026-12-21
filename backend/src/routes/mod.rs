use axum::Router;

use crate::state::AppState;

mod capital_gains;
mod charts;
mod demo;
mod jobs;
mod kite;
mod manual_assets;
mod market_sentiment;
mod mf;
mod mf_breakdown;
mod policy_tracker;
mod portfolio;
mod settings;
mod trades;
mod usdinr;

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(demo::router())
        .merge(settings::router())
        .merge(charts::router())
        .merge(trades::router())
        .merge(market_sentiment::router())
        .merge(portfolio::router())
        .merge(capital_gains::router())
        .merge(manual_assets::router())
        .merge(usdinr::router())
        .merge(kite::router())
        .merge(jobs::router())
        .merge(mf::router())
        .merge(mf_breakdown::router())
        .merge(policy_tracker::router())
}
