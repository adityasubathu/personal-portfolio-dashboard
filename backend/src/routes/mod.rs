use axum::Router;

use crate::state::AppState;

mod demo;
mod settings;

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(demo::router())
        .merge(settings::router())
}
