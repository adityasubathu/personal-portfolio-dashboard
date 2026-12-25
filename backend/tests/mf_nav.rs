//! The three NAV upstreams (AMFI's feed, mfapi.in, finapi) against wiremock, with real payloads
//! captured during stage 9 planning (`tests/fixtures/mf_nav/`). No database.

use backend::services::amfi_nav::fetch_navs;
use backend::services::mfapi_nav::{FetchError, fetch_history, fetch_history_finapi};
use backend::time::{iso_date, today};
use chrono::NaiveDate;
use wiremock::matchers::{method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/mf_nav/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn date(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn http() -> reqwest::Client {
    backend::services::amfi_nav::http_client().unwrap()
}

fn http_error(result: Result<Vec<(NaiveDate, f64)>, FetchError>) -> String {
    match result {
        Err(FetchError::Http(message)) => message,
        other => panic!("expected an HTTP failure, got {other:?}"),
    }
}

#[tokio::test]
async fn amfi_feed_follows_the_redirect() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/spages/NAVAll.txt"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "/portal/NAVAll.txt"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/portal/NAVAll.txt"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(fixture("navall.txt"), "text/plain"))
        .mount(&server)
        .await;
    let navs = fetch_navs(&http(), &format!("{}/spages/NAVAll.txt", server.uri()))
        .await
        .unwrap();
    assert_eq!(navs.len(), 19);
    assert_eq!(navs["INF204KB17I5"].scheme_code, "140088");
    assert_eq!(navs["INF204KB17I5"].nav, 102.4703);
}

#[tokio::test]
async fn amfi_feed_error_is_httpx_message() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let url = format!("{}/spages/NAVAll.txt", server.uri());
    let error = fetch_navs(&http(), &url).await.unwrap_err().to_string();
    assert_eq!(
        error,
        format!(
            "Server error '503 Service Unavailable' for url '{url}'\n\
             For more information check: https://developer.mozilla.org/en-US/docs/Web/HTTP/Status/503"
        )
    );
}

#[tokio::test]
async fn mfapi_sends_start_date_only_when_given() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/mf/114984"))
        .and(query_param("startDate", "2026-07-07"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("mfapi_114984.json"), "application/json"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/mf/114984"))
        .and(query_param_is_missing("startDate"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("mfapi_full_114984.json"), "application/json"),
        )
        .mount(&server)
        .await;
    let base = format!("{}/mf", server.uri());
    let since = fetch_history(&http(), &base, "114984", Some(date(2026, 7, 7)))
        .await
        .unwrap();
    assert_eq!(since.len(), 114);
    assert_eq!(since[113], (date(2026, 7, 7), 270.7119));
    let full = fetch_history(&http(), &base, "114984", None).await.unwrap();
    assert_eq!(full.len(), 486);
}

#[tokio::test]
async fn mfapi_error_status_is_an_http_failure() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    let base = format!("{}/mf", server.uri());
    let message = http_error(fetch_history(&http(), &base, "120716", Some(date(2026, 7, 7))).await);
    assert_eq!(
        message,
        format!(
            "Server error '500 Internal Server Error' for url '{base}/120716?startDate=2026-07-07'\n\
             For more information check: https://developer.mozilla.org/en-US/docs/Web/HTTP/Status/500"
        )
    );
}

#[tokio::test]
async fn mfapi_bad_json_fails_the_sync() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("not json", "text/html"))
        .mount(&server)
        .await;
    let base = format!("{}/mf", server.uri());
    let result = fetch_history(&http(), &base, "1", None).await;
    assert!(matches!(result, Err(FetchError::Fatal(_))), "{result:?}");
}

#[tokio::test]
async fn finapi_by_isin_or_scheme_code_up_to_today() {
    let server = MockServer::start().await;
    let today = iso_date(today());
    Mock::given(method("GET"))
        .and(path("/api/mf/isin/INF204KB17I5/nav"))
        .and(query_param("startDate", "2026-07-07"))
        .and(query_param("endDate", today.as_str()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("finapi_INF204KB17I5.json"), "application/json"),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/mf/scheme-code/114984/nav"))
        .and(query_param("startDate", "2000-01-01"))
        .and(query_param("endDate", today.as_str()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(fixture("finapi_INF247L01AP3.json"), "application/json"),
        )
        .mount(&server)
        .await;
    let base = format!("{}/api/mf", server.uri());
    let by_isin = fetch_history_finapi(
        &http(),
        &base,
        "140088",
        Some("INF204KB17I5"),
        Some(date(2026, 7, 7)),
    )
    .await
    .unwrap();
    assert_eq!(by_isin.len(), 114);
    assert_eq!(by_isin[0], (date(2026, 12, 18), 102.4703));
    let by_code = fetch_history_finapi(&http(), &base, "114984", None, None)
        .await
        .unwrap();
    assert_eq!(by_code.len(), 114);
}

#[tokio::test]
async fn finapi_not_found_is_an_http_failure() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_raw(fixture("finapi_not_found.json"), "application/json"),
        )
        .mount(&server)
        .await;
    let base = format!("{}/api/mf", server.uri());
    let message = http_error(
        fetch_history_finapi(
            &http(),
            &base,
            "1",
            Some("INF789F01YN0"),
            Some(date(2026, 7, 7)),
        )
        .await,
    );
    assert_eq!(
        message,
        format!(
            "Client error '404 Not Found' for url '{base}/isin/INF789F01YN0/nav?startDate=2026-07-07&endDate={}'\n\
             For more information check: https://developer.mozilla.org/en-US/docs/Web/HTTP/Status/404",
            iso_date(today())
        )
    );
}
