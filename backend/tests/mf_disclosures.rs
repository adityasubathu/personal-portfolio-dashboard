//! OpenFin (catalog, holdings book) and NSE (equity master, quote API) against wiremock, with real
//! payloads captured during stage 10 planning (`tests/fixtures/mf_disclosures/`). No database.
//! The filings call and the job as a whole were checked against the Python backend's recordings
//! until the Python backend was removed (stage 15).

use backend::services::mf_ingest::{OpenfinError, fetch_catalog, fetch_fund_holdings};
use backend::services::nse_industry::{
    BROWSER_UA, MasterError, STATUS_CLASSIFIED, decide_status, fetch_classification,
    fetch_equity_master, new_client,
};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/mf_disclosures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn json(name: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(fixture(name), "application/json")
}

fn http() -> reqwest::Client {
    backend::services::amfi_nav::http_client().unwrap()
}

#[tokio::test]
async fn catalog_is_keyed_by_amfi_code() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/catalog"))
        .and(header("user-agent", "portfolio-mac-arm/1.0"))
        .respond_with(json("catalog.json"))
        .mount(&server)
        .await;
    let catalog = fetch_catalog(&http(), &format!("{}/api/v1", server.uri()))
        .await
        .unwrap();
    assert_eq!(catalog["122639"]["isin"], "INF879O01027");
    assert_eq!(catalog["122639"]["latest_as_of"], "2026-11-30");
}

#[tokio::test]
async fn catalog_failures_split_like_python() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/down/catalog"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/text/catalog"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("not json", "text/plain"))
        .mount(&server)
        .await;
    let base = server.uri();
    match fetch_catalog(&http(), &format!("{base}/down")).await {
        Err(OpenfinError::Http(message)) => assert_eq!(
            message,
            format!(
                "Server error '503 Service Unavailable' for url '{base}/down/catalog'\n\
                 For more information check: https://developer.mozilla.org/en-US/docs/Web/HTTP/Status/503"
            )
        ),
        other => panic!("expected an HTTP failure, got {other:?}"),
    }
    assert!(matches!(
        fetch_catalog(&http(), &format!("{base}/text")).await,
        Err(OpenfinError::Fatal(_))
    ));
}

#[tokio::test]
async fn holdings_book_is_fetched_by_disclosure_date() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/holdings/140088"))
        .and(query_param("as_of", "2026-11-30"))
        .respond_with(json("h_140088_2026-11-30.json"))
        .mount(&server)
        .await;
    let base = format!("{}/api/v1", server.uri());
    let book = fetch_fund_holdings(&http(), &base, "140088", "2026-11-30")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(book["meta"]["market_value_unit"], "INR_LAKH");
    assert_eq!(book["holdings"].as_array().unwrap().len(), 4);
    let missing = fetch_fund_holdings(&http(), &base, "140088", "2026-10-31").await;
    assert!(matches!(missing, Ok(None)));
}

#[tokio::test]
async fn equity_master_indexes_tradable_isins() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/content/equities/EQUITY_L.csv"))
        .and(|request: &wiremock::Request| {
            let raw = |name: &str| request.headers.get(name).and_then(|v| v.to_str().ok());
            raw("user-agent") == Some(BROWSER_UA)
                && raw("accept") == Some("*/*")
                && raw("accept-language") == Some("en-US,en;q=0.9")
        })
        .respond_with(ResponseTemplate::new(200).set_body_raw(fixture("EQUITY_L.csv"), "text/csv"))
        .mount(&server)
        .await;
    let url = format!("{}/content/equities/EQUITY_L.csv", server.uri());
    let master = fetch_equity_master(&new_client().unwrap(), &url)
        .await
        .unwrap();
    assert_eq!(master.len(), 11);
    assert_eq!(master["INE154A01025"].symbol, "ITC");
    assert!(!master.contains_key("DUM000A01010"));
    assert!(!master.contains_key("INE111A01011"));
    let down =
        fetch_equity_master(&new_client().unwrap(), &format!("{}/x.csv", server.uri())).await;
    assert!(matches!(down, Err(MasterError::Http(_))));
}

#[tokio::test]
async fn quote_api_classifies_by_symbol() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/NextApi/apiClient/GetQuoteApi"))
        .and(query_param("functionName", "getSymbolData"))
        .and(query_param("marketType", "N"))
        .and(query_param("series", "EQ"))
        .and(query_param("symbol", "ITC"))
        .respond_with(json("quote_ITC.json"))
        .mount(&server)
        .await;
    let url = format!("{}/api/NextApi/apiClient/GetQuoteApi", server.uri());
    let result = fetch_classification(&new_client().unwrap(), &url, "ITC")
        .await
        .unwrap();
    let classification = result.as_ref().unwrap();
    assert_eq!(classification.isin.as_deref(), Some("INE154A01025"));
    assert!(classification.levels.iter().all(Option::is_some));
    assert_eq!(decide_status("INE154A01025", &result).0, STATUS_CLASSIFIED);
}

#[tokio::test]
async fn quote_api_404_is_final_and_errors_are_retried() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(query_param("symbol", "GONE"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(query_param("symbol", "FLAKY"))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(1)
        .with_priority(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(query_param("symbol", "FLAKY"))
        .respond_with(json("quote_ITC.json"))
        .with_priority(2)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(query_param("symbol", "BROKEN"))
        .respond_with(ResponseTemplate::new(500))
        .expect(3)
        .mount(&server)
        .await;
    let url = format!("{}/quote", server.uri());
    let client = new_client().unwrap();
    assert_eq!(
        fetch_classification(&client, &url, "GONE").await.unwrap(),
        Err("symbol not found on NSE".to_string())
    );
    assert!(
        fetch_classification(&client, &url, "FLAKY")
            .await
            .unwrap()
            .is_ok()
    );
    assert_eq!(
        fetch_classification(&client, &url, "BROKEN").await.unwrap(),
        Err("HTTP 500".to_string())
    );
}
