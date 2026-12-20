//! TRANSITIONAL (stages 1–14): behaviour of the fallback proxy against a fake upstream.

mod common;

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};

#[derive(Clone, Default)]
struct Upstream {
    hits: Arc<AtomicUsize>,
    release_second_event: Arc<Notify>,
}

fn upstream_router(upstream: Upstream) -> Router {
    Router::new()
        .route("/api/v1/echo", any(echo))
        .route("/api/v1/sse", get(sse))
        .route("/api/v1/redirect", get(redirect))
        .fallback(any(echo))
        .layer(DefaultBodyLimit::disable())
        .layer(axum::middleware::from_fn_with_state(
            upstream.clone(),
            count_hits,
        ))
        .with_state(upstream)
}

async fn count_hits(
    State(upstream): State<Upstream>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    upstream.hits.fetch_add(1, Ordering::SeqCst);
    next.run(req).await
}

async fn echo(method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
    let header_map: serde_json::Map<String, Value> = headers
        .iter()
        .map(|(name, value)| {
            (
                name.to_string(),
                Value::String(value.to_str().unwrap_or("").to_string()),
            )
        })
        .collect();
    let payload = json!({
        "method": method.as_str(),
        "uri": uri.to_string(),
        "headers": header_map,
        "body_len": body.len(),
        "body_sum": body.iter().map(|b| u64::from(*b)).sum::<u64>(),
    });
    (
        [(header::ACCESS_CONTROL_ALLOW_ORIGIN, "http://python.invalid")],
        axum::Json(payload),
    )
        .into_response()
}

async fn sse(State(upstream): State<Upstream>) -> Response {
    let (tx, rx) = mpsc::channel::<Bytes>(4);
    tokio::spawn(async move {
        tx.send(Bytes::from_static(b"event: log\ndata: first\n\n"))
            .await
            .unwrap();
        upstream.release_second_event.notified().await;
        tx.send(Bytes::from_static(b"event: done\ndata: {}\n\n"))
            .await
            .unwrap();
    });
    let stream = futures::stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|chunk| (Ok::<_, Infallible>(chunk), rx))
    });
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn redirect() -> Response {
    (
        StatusCode::FOUND,
        [(header::LOCATION, "http://localhost:5173/kite?login=success")],
    )
        .into_response()
}

async fn start() -> (Upstream, String) {
    let upstream = Upstream::default();
    let addr = common::spawn(upstream_router(upstream.clone())).await;
    let base = common::spawn_backend(&format!("http://{addr}")).await;
    (upstream, base)
}

#[tokio::test]
async fn native_route_is_served_without_upstream() {
    let (upstream, base) = start().await;
    let res = common::http_client()
        .get(format!("{base}/api/v1/status"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.text().await.unwrap(), r#"{"demo_mode":false}"#);
    assert_eq!(upstream.hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn forwards_method_path_query_and_headers() {
    let (_upstream, base) = start().await;
    let res = common::http_client()
        .delete(format!("{base}/api/v1/echo?page=2&q=a%20b"))
        .header("x-custom", "1")
        .header("keep-alive", "timeout=5")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["method"], "DELETE");
    assert_eq!(body["uri"], "/api/v1/echo?page=2&q=a%20b");
    assert_eq!(body["headers"]["x-custom"], "1");
    assert!(body["headers"].get("keep-alive").is_none());
    assert!(body["headers"].get("transfer-encoding").is_none());
    assert_eq!(body["body_len"], 0);
}

#[tokio::test]
async fn forwards_the_original_host_header() {
    let (_upstream, base) = start().await;
    let res = common::http_client()
        .get(format!("{base}/api/v1/echo"))
        .header("host", "localhost:8000")
        .send()
        .await
        .unwrap();
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["headers"]["host"], "localhost:8000");
}

#[tokio::test]
async fn unknown_paths_such_as_docs_are_forwarded() {
    let (upstream, base) = start().await;
    let res = common::http_client()
        .get(format!("{base}/docs"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body["uri"], "/docs");
    assert_eq!(upstream.hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn sse_arrives_incrementally() {
    let (upstream, base) = start().await;
    let mut res = common::http_client()
        .get(format!("{base}/api/v1/sse"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.headers()[header::CONTENT_TYPE], "text/event-stream");

    let first = tokio::time::timeout(Duration::from_secs(5), res.chunk())
        .await
        .expect("first event was buffered by the proxy")
        .unwrap()
        .unwrap();
    assert_eq!(&first[..], b"event: log\ndata: first\n\n");

    upstream.release_second_event.notify_one();
    let second = tokio::time::timeout(Duration::from_secs(5), res.chunk())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(&second[..], b"event: done\ndata: {}\n\n");
}

#[tokio::test]
async fn multipart_upload_round_trips() {
    let (_upstream, base) = start().await;
    let boundary = "----parity-boundary";
    let file: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"tradebook.csv\"\r\nContent-Type: text/csv\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(&file);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let expected_len = body.len();
    let expected_sum: u64 = body.iter().map(|b| u64::from(*b)).sum();

    let res = common::http_client()
        .post(format!("{base}/api/v1/echo"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .unwrap();
    let echoed: Value = res.json().await.unwrap();
    assert_eq!(echoed["method"], "POST");
    assert_eq!(echoed["body_len"], expected_len);
    assert_eq!(echoed["body_sum"], expected_sum);
    assert_eq!(
        echoed["headers"]["content-type"],
        format!("multipart/form-data; boundary={boundary}")
    );
    assert_eq!(
        echoed["headers"]["content-length"],
        expected_len.to_string()
    );
}

#[tokio::test]
async fn redirects_are_passed_through_not_followed() {
    let (_upstream, base) = start().await;
    let res = common::http_client()
        .get(format!("{base}/api/v1/redirect"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(
        res.headers()[header::LOCATION],
        "http://localhost:5173/kite?login=success"
    );
}

#[tokio::test]
async fn preflight_is_answered_by_rust() {
    let (upstream, base) = start().await;
    let res = common::http_client()
        .request(Method::OPTIONS, format!("{base}/api/v1/echo"))
        .header(header::ORIGIN, common::FRONTEND_URL)
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "content-type")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        common::FRONTEND_URL
    );
    assert_eq!(upstream.hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn cors_headers_come_from_rust_only() {
    let (_upstream, base) = start().await;
    let res = common::http_client()
        .get(format!("{base}/api/v1/echo"))
        .header(header::ORIGIN, common::FRONTEND_URL)
        .send()
        .await
        .unwrap();
    let allow_origin: Vec<_> = res
        .headers()
        .get_all(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .iter()
        .collect();
    assert_eq!(allow_origin, vec![common::FRONTEND_URL]);
    let body: Value = res.json().await.unwrap();
    assert!(body["headers"].get("origin").is_none());
}

#[tokio::test]
async fn unreachable_upstream_is_502() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let base = common::spawn_backend(&dead).await;
    let res = common::http_client()
        .get(format!("{base}/api/v1/not-a-route"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body, json!({ "detail": "Python backend unavailable" }));
}
