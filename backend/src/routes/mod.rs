use axum::Router;

use crate::state::AppState;

mod demo;

pub fn router() -> Router<AppState> {
    Router::new().merge(demo::router())
}
