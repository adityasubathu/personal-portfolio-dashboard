//! AMFI's NAV feed against wiremock, with a trimmed slice of the real feed captured during
//! stage 9 planning (`tests/fixtures/mf_nav/`). No database.

use backend::services::amfi_nav::fetch_navs;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/mf_nav/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn http() -> reqwest::Client {
    backend::services::amfi_nav::http_client().unwrap()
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
