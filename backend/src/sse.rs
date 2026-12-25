//! `app/sse.py`'s `sse_stream` (without its lock option, which no route uses): runs a job in
//! its own task and streams its progress lines as `log` events, then exactly one `done` event
//! whose data is `{"ok": true, …result}` or `{"ok": false, "error": "…"}`. As in Python, the
//! job keeps running if the client goes away.

use std::convert::Infallible;
use std::future::Future;
use std::time::Duration;

use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures::{Stream, StreamExt, stream};
use serde_json::{Map, Value, json};
use tokio_stream::wrappers::UnboundedReceiverStream;

use crate::error::AppResult;
use crate::progress::Progress;

/// sse-starlette's default ping interval.
const PING_INTERVAL: Duration = Duration::from_secs(15);

/// Streams `runner`'s progress, then its result (or error) as the `done` event.
pub fn sse_stream<F, Fut>(runner: F) -> Response
where
    F: FnOnce(Progress) -> Fut,
    Fut: Future<Output = AppResult<Map<String, Value>>> + Send + 'static,
{
    let (progress, lines) = Progress::channel();
    let task = tokio::spawn(runner(progress));
    let logs =
        UnboundedReceiverStream::new(lines).map(|line| Event::default().event("log").data(line));
    let done = stream::once(async move {
        let payload = match task.await {
            Ok(Ok(result)) => {
                let mut payload = Map::new();
                payload.insert("ok".into(), Value::Bool(true));
                payload.extend(result);
                Value::Object(payload)
            }
            Ok(Err(error)) => json!({"ok": false, "error": error.to_string()}),
            Err(error) => json!({"ok": false, "error": error.to_string()}),
        };
        done_event(&payload)
    });
    events(logs.chain(done))
}

/// A stream holding only a failed `done` event (HTTP 200), for input rejected before any work.
pub fn sse_error(message: String) -> Response {
    events(stream::once(async move {
        done_event(&json!({"ok": false, "error": message}))
    }))
}

fn done_event(payload: &Value) -> Event {
    Event::default().event("done").data(payload.to_string())
}

fn events(events: impl Stream<Item = Event> + Send + 'static) -> Response {
    Sse::new(events.map(Ok::<_, Infallible>))
        .keep_alive(KeepAlive::new().interval(PING_INTERVAL).text("ping"))
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::AppError;

    async fn body(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn logs_then_done_with_the_result_merged() {
        let response = sse_stream(|progress| async move {
            progress.log("first");
            progress.log("two\nlines");
            let mut result = Map::new();
            result.insert("result".into(), json!({"rows": 2}));
            Ok(result)
        });
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(
            body(response).await,
            "event: log\ndata: first\n\n\
             event: log\ndata: two\ndata: lines\n\n\
             event: done\ndata: {\"ok\":true,\"result\":{\"rows\":2}}\n\n"
        );
    }

    #[tokio::test]
    async fn an_error_becomes_a_failed_done_event_after_the_logs() {
        let response = sse_stream(|progress| async move {
            progress.log("started");
            Err(AppError::Invalid(
                "No access token. Please log in via Kite.".into(),
            ))
        });
        assert_eq!(
            body(response).await,
            "event: log\ndata: started\n\n\
             event: done\ndata: {\"ok\":false,\"error\":\"No access token. Please log in via Kite.\"}\n\n"
        );
    }

    #[tokio::test]
    async fn events_stream_before_the_runner_finishes() {
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let response = sse_stream(|progress| async move {
            progress.log("first");
            released.await.unwrap();
            Ok(Map::new())
        });
        let mut body = response.into_body().into_data_stream();
        let first = body.next().await.unwrap().unwrap();
        assert_eq!(&first[..], b"event: log\ndata: first\n\n");
        release.send(()).unwrap();
        let mut rest = Vec::new();
        while let Some(chunk) = body.next().await {
            rest.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(rest, b"event: done\ndata: {\"ok\":true}\n\n");
    }

    #[tokio::test]
    async fn sse_error_is_a_lone_done_event() {
        assert_eq!(
            body(sse_error("Unrecognised start date: 'x'".into())).await,
            "event: done\ndata: {\"ok\":false,\"error\":\"Unrecognised start date: 'x'\"}\n\n"
        );
    }
}
