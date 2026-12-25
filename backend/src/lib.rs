use std::time::Duration;

use axum::Router;
use axum::http::HeaderValue;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use tracing::Level;

use crate::error::AppError;

pub mod config;
pub mod db;
pub mod error;
pub mod extract;
pub mod jobs;
pub mod models;
pub mod num;
pub mod progress;
pub mod pycsv;
pub mod pyjson;
pub mod routes;
pub mod schemas;
pub mod services;
pub mod sse;
pub mod state;
pub mod time;

use state::AppState;

pub fn app(state: AppState) -> Router {
    let frontend_origin = HeaderValue::from_str(&state.config.frontend_url)
        .expect("FRONTEND_URL must be a valid header value");
    let cors = CorsLayer::new()
        .allow_origin(frontend_origin)
        .allow_methods(Any)
        .allow_headers(Any)
        .max_age(Duration::from_secs(600));
    let trace = TraceLayer::new_for_http()
        .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
        .on_response(DefaultOnResponse::new().level(Level::INFO));

    routes::router()
        .fallback(not_found)
        .layer(cors)
        .layer(trace)
        .with_state(state)
}

async fn not_found() -> AppError {
    AppError::NotFound("Not Found".into())
}
