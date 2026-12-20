//! `services::kite_client` against a wiremock Kite serving the fixtures in `tests/fixtures/kite/`
//! (synthetic payloads in Kite Connect v3's documented shapes).

use backend::services::kite_client::{Candle, KiteClient, checksum};
use chrono::NaiveDate;
use wiremock::matchers::{body_string, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/kite/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{path}: {err}"))
}

fn json(status: u16, name: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(fixture(name), "application/json")
}

async fn kite() -> (MockServer, KiteClient) {
    let server = MockServer::start().await;
    let client = KiteClient::new(&server.uri()).unwrap();
    (server, client)
}

fn date(raw: &str) -> NaiveDate {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").unwrap()
}

#[tokio::test]
async fn token_exchange_posts_the_checksum_form() {
    let (server, client) = kite().await;
    let form = format!(
        "api_key=key&request_token=req&checksum={}",
        checksum("key", "req", "secret")
    );
    Mock::given(method("POST"))
        .and(path("/session/token"))
        .and(header("X-Kite-Version", "3"))
        .and(body_string(form))
        .respond_with(json(200, "token.json"))
        .expect(1)
        .mount(&server)
        .await;
    let token = client.exchange_token("key", "secret", "req").await;
    assert_eq!(token, Ok("demo-access-token-0123456789".to_string()));
}

#[tokio::test]
async fn http_errors_read_like_httpx() {
    let (server, client) = kite().await;
    Mock::given(path("/session/token"))
        .respond_with(json(403, "error_token.json"))
        .mount(&server)
        .await;
    Mock::given(path("/portfolio/holdings"))
        .respond_with(
            ResponseTemplate::new(302).insert_header("location", "https://kite.zerodha.com/"),
        )
        .mount(&server)
        .await;
    let base = server.uri();
    assert_eq!(
        client.exchange_token("key", "secret", "req").await,
        Err(format!(
            "Client error '403 Forbidden' for url '{base}/session/token'\n\
             For more information check: https://developer.mozilla.org/en-US/docs/Web/HTTP/Status/403"
        ))
    );
    assert_eq!(
        client.get_holdings("key", "tok").await,
        Err(format!(
            "Redirect response '302 Found' for url '{base}/portfolio/holdings'\n\
             Redirect location: 'https://kite.zerodha.com/'\n\
             For more information check: https://developer.mozilla.org/en-US/docs/Web/HTTP/Status/302"
        ))
    );
}

#[tokio::test]
async fn error_envelope_with_200_is_a_failure() {
    let (server, client) = kite().await;
    Mock::given(path("/portfolio/positions"))
        .respond_with(json(200, "error_ok_status.json"))
        .mount(&server)
        .await;
    assert_eq!(
        client.get_positions("key", "tok").await,
        Err("Kite positions fetch failed: Kite is under maintenance.".to_string())
    );
}

#[tokio::test]
async fn holdings_and_positions_are_returned_as_sent() {
    let (server, client) = kite().await;
    Mock::given(method("GET"))
        .and(path("/portfolio/holdings"))
        .and(header("Authorization", "token key:tok"))
        .and(header("X-Kite-Version", "3"))
        .respond_with(json(200, "holdings.json"))
        .mount(&server)
        .await;
    Mock::given(path("/portfolio/positions"))
        .respond_with(json(200, "positions.json"))
        .mount(&server)
        .await;
    let holdings = client.get_holdings("key", "tok").await.unwrap();
    assert_eq!(holdings.len(), 8);
    assert_eq!(holdings[1]["last_price"], "1830.75");
    let positions = client.get_positions("key", "tok").await.unwrap();
    let symbols: Vec<&str> = positions
        .iter()
        .map(|p| p["tradingsymbol"].as_str().unwrap())
        .collect();
    assert_eq!(symbols, ["INFY", "RELIANCE", "IRCTC"]);
}

#[tokio::test]
async fn ltp_parses_prices_and_trade_times() {
    let (server, client) = kite().await;
    Mock::given(path("/quote"))
        .and(query_param("i", "738561"))
        .and(query_param("i", "NSE:HDFCBANK"))
        .respond_with(json(200, "quote.json"))
        .mount(&server)
        .await;
    let keys = vec!["738561".to_string(), "NSE:HDFCBANK".to_string()];
    let quotes = client.get_ltp("key", "tok", &keys).await.unwrap();
    let dt = |raw: &str| {
        Some(chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f").unwrap())
    };
    assert_eq!(
        quotes,
        vec![
            ("738561".into(), 3801.4, dt("2020-06-12 15:29:59.0")),
            ("NSE:HDFCBANK".into(), 1833.05, dt("2020-06-12 15:59:00.0")),
            ("NSE:INFY".into(), 1702.0, None),
            ("NSE:TATAELXSI".into(), 7412.6, dt("2020-06-12 15:29:58.0")),
            ("NSE:UNKNOWN".into(), 10.0, dt("2020-06-12 15:29:56.0")),
            ("NSE:SGBAUG29".into(), 7466.5, dt("2020-06-12 15:29:59.25")),
        ]
    );
}

#[tokio::test]
async fn instruments_dump_reads_like_dictreader() {
    let (server, client) = kite().await;
    Mock::given(path("/instruments"))
        .respond_with(
            ResponseTemplate::new(200).set_body_raw(fixture("instruments.csv"), "text/csv"),
        )
        .mount(&server)
        .await;
    let dump = client.get_instruments_dump().await.unwrap();
    assert_eq!(dump.rows.len(), 10);
    let reliance = &dump.rows[1];
    assert_eq!(dump.get(reliance, "name"), Some("RELIANCE INDUSTRIES, LTD"));
    assert_eq!(dump.get(reliance, "expiry"), Some(""));
    assert_eq!(dump.get(reliance, "exchange"), Some("NSE"));
}

#[tokio::test]
async fn historical_candles_skip_bad_timestamps_and_retry_429() {
    let (server, client) = kite().await;
    Mock::given(path("/instruments/historical/738561/day"))
        .and(query_param("from", "2017-12-15"))
        .and(query_param("to", "2017-12-19"))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(path("/instruments/historical/738561/day"))
        .respond_with(json(200, "historical.json"))
        .mount(&server)
        .await;
    let candles = client
        .get_historical_candles(
            "key",
            "tok",
            738561,
            date("2017-12-15"),
            date("2017-12-19"),
            "day",
        )
        .await
        .unwrap();
    let candle = |d: &str, o, h, l, c, v| Candle {
        date: date(d),
        open: o,
        high: h,
        low: l,
        close: c,
        volume: v,
    };
    assert_eq!(
        candles,
        vec![
            candle("2017-12-15", 1704.5, 1705.0, 1691.25, 1702.0, 2499),
            candle("2017-12-18", 1702.0, 1720.0, 1700.0, 1710.4, 1234),
            candle("2017-12-19", 1710.4, 1712.0, 1690.0, 1695.55, 0),
        ]
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}
