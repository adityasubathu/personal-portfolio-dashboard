//! TRANSITIONAL (stages 1–14): forwards every route Rust does not serve yet to the Python app.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{CONTENT_LENGTH, ORIGIN, TRANSFER_ENCODING};
use axum::http::{HeaderMap, HeaderName};
use axum::response::{IntoResponse, Response};
use reqwest::redirect::Policy;

use crate::error::AppError;
use crate::state::AppState;

const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

pub fn client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(Policy::none())
        .no_gzip()
        .build()
}

pub async fn forward(State(state): State<AppState>, req: Request) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    match send(&state, req).await {
        Ok(response) => response,
        Err(err) => {
            tracing::warn!(%method, %path, error = %err, "python backend unreachable");
            AppError::Upstream("Python backend unavailable".to_string()).into_response()
        }
    }
}

async fn send(state: &AppState, req: Request) -> reqwest::Result<Response> {
    let (parts, body) = req.into_parts();
    let path_and_query = parts.uri.path_and_query().map_or("/", |pq| pq.as_str());
    let url = format!(
        "{}{}",
        state.config.python_backend_url.trim_end_matches('/'),
        path_and_query
    );

    let has_body = parts.headers.contains_key(TRANSFER_ENCODING)
        || parts
            .headers
            .get(CONTENT_LENGTH)
            .is_some_and(|len| len.as_bytes() != b"0");

    let mut headers = parts.headers;
    strip_hop_by_hop(&mut headers);
    headers.remove(ORIGIN);

    let mut upstream = state
        .proxy_client
        .request(parts.method, url)
        .headers(headers);
    if has_body {
        upstream = upstream.body(reqwest::Body::wrap_stream(body.into_data_stream()));
    }
    let upstream = upstream.send().await?;

    let status = upstream.status();
    let mut headers = upstream.headers().clone();
    strip_hop_by_hop(&mut headers);

    let mut response = Response::new(Body::from_stream(upstream.bytes_stream()));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    Ok(response)
}

fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let listed: Vec<HeaderName> = headers
        .get_all("connection")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in listed {
        headers.remove(name);
    }
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
}
