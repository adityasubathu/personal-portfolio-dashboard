//! `scripts/fetch_demo_data.py`: refreshes the demo fixtures, `<out>/ohlc/<SYMBOL>.json` (Yahoo
//! Finance's chart API, or a seeded random walk when Yahoo fails) and `<out>/nav/<ISIN>.json`
//! (mfapi.in). Run from the repository root: `cargo run --manifest-path backend/Cargo.toml
//! --bin fetch_demo_data [-- <out>]`, where `<out>` defaults to `data/demo`.

use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use backend::num::{float_repr, py_float, py_round};
use backend::services::kite_client::type_name;
use backend::services::nse_industry::BROWSER_UA;
use backend::time::{iso_date, today};
use chrono::{Datelike, NaiveDate, TimeZone, Weekday};
use chrono_tz::Asia::Kolkata;
use serde_json::Value;

const YAHOO_CHART_URL: &str = "https://query1.finance.yahoo.com/v8/finance/chart";
const MFAPI_BASE_URL: &str = "https://api.mfapi.in/mf";

/// `(symbol, Yahoo ticker, base price, annual drift, annual volatility, seed)`.
type OhlcConfig = (&'static str, &'static str, f64, f64, f64, u32);

const STOCK_CONFIG: [OhlcConfig; 6] = [
    ("RELIANCE", "RELIANCE.NS", 2400.0, 0.12, 0.22, 1),
    ("HDFCBANK", "HDFCBANK.NS", 1550.0, 0.08, 0.18, 2),
    ("INFY", "INFY.NS", 1400.0, 0.10, 0.20, 3),
    ("PERSISTENT", "PERSISTENT.NS", 4200.0, 0.28, 0.30, 4),
    ("CDSL", "CDSL.NS", 1600.0, 0.20, 0.28, 5),
    ("TATAELXSI", "TATAELXSI.NS", 6800.0, 0.15, 0.32, 6),
];

const INDEX_CONFIG: [OhlcConfig; 5] = [
    ("NIFTY50", "^NSEI", 19000.0, 0.14, 0.14, 10),
    ("NIFTYNXT50", "^NSMIDCP", 44000.0, 0.16, 0.16, 11),
    (
        "NIFTYMIDCAP150",
        "NIFTY_MIDCAP_150.NS",
        13500.0,
        0.18,
        0.17,
        12,
    ),
    (
        "NIFTYSMLCAP250",
        "NIFTY_SMLCAP_250.NS",
        9000.0,
        0.20,
        0.20,
        13,
    ),
    ("INDIAVIX", "^INDIAVIX", 13.0, -0.05, 0.40, 14),
];

/// `(ISIN, mfapi.in scheme code)`.
const MF_NAV: [(&str, &str); 5] = [
    ("INF789F01YN0", "120716"),
    ("INF174KA1CK2", "120244"),
    ("INF247L01AP3", "118834"),
    ("INF204KB17I5", "135798"),
    ("INF109KC1Y56", "148469"),
];

/// Indian market holidays (approximate, just to skip obvious ones).
const HOLIDAYS: [(i32, u32, u32); 26] = [
    (2024, 1, 26),
    (2024, 3, 25),
    (2024, 4, 14),
    (2024, 4, 17),
    (2024, 5, 23),
    (2024, 6, 17),
    (2024, 8, 15),
    (2024, 10, 2),
    (2024, 10, 24),
    (2024, 11, 1),
    (2024, 11, 15),
    (2024, 12, 25),
    (2025, 1, 26),
    (2025, 2, 26),
    (2025, 3, 14),
    (2025, 3, 31),
    (2025, 4, 14),
    (2025, 4, 18),
    (2025, 5, 1),
    (2025, 6, 7),
    (2025, 8, 15),
    (2025, 8, 27),
    (2025, 10, 2),
    (2025, 10, 21),
    (2025, 11, 5),
    (2025, 12, 25),
];

/// CPython's `random.Random(seed)`: MT19937 seeded through `init_by_array`, with `random()`,
/// `uniform()` and `gauss()` exactly as `Lib/random.py` computes them.
struct PyRandom {
    mt: [u32; 624],
    index: usize,
    gauss_next: Option<f64>,
}

impl PyRandom {
    fn new(seed: u32) -> Self {
        let mut rng = Self {
            mt: [0; 624],
            index: 624,
            gauss_next: None,
        };
        rng.mt[0] = 19650218;
        for i in 1..624 {
            let prev = rng.mt[i - 1];
            rng.mt[i] = 1812433253u32
                .wrapping_mul(prev ^ (prev >> 30))
                .wrapping_add(i as u32);
        }
        let key = [seed];
        let (mut i, mut j) = (1usize, 0usize);
        for _ in 0..624.max(key.len()) {
            let prev = rng.mt[i - 1];
            rng.mt[i] = (rng.mt[i] ^ (prev ^ (prev >> 30)).wrapping_mul(1664525))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= 624 {
                rng.mt[0] = rng.mt[623];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
        }
        for _ in 0..623 {
            let prev = rng.mt[i - 1];
            rng.mt[i] =
                (rng.mt[i] ^ (prev ^ (prev >> 30)).wrapping_mul(1566083941)).wrapping_sub(i as u32);
            i += 1;
            if i >= 624 {
                rng.mt[0] = rng.mt[623];
                i = 1;
            }
        }
        rng.mt[0] = 0x8000_0000;
        rng
    }

    fn next_u32(&mut self) -> u32 {
        if self.index >= 624 {
            for k in 0..624 {
                let y = (self.mt[k] & 0x8000_0000) | (self.mt[(k + 1) % 624] & 0x7fff_ffff);
                let mag = if y & 1 == 1 { 0x9908_b0df } else { 0 };
                self.mt[k] = self.mt[(k + 397) % 624] ^ (y >> 1) ^ mag;
            }
            self.index = 0;
        }
        let mut y = self.mt[self.index];
        self.index += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^ (y >> 18)
    }

    fn random(&mut self) -> f64 {
        let a = (self.next_u32() >> 5) as f64;
        let b = (self.next_u32() >> 6) as f64;
        (a * 67108864.0 + b) * (1.0 / 9007199254740992.0)
    }

    fn uniform(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.random()
    }

    fn gauss(&mut self) -> f64 {
        if let Some(z) = self.gauss_next.take() {
            return z;
        }
        let x2pi = self.random() * (2.0 * PI);
        let g2rad = (-2.0 * (1.0 - self.random()).ln()).sqrt();
        self.gauss_next = Some(x2pi.sin() * g2rad);
        x2pi.cos() * g2rad
    }
}

/// Python's `max(a, b)` / `min(a, b)`: the first argument unless the second is strictly beyond it.
fn py_max(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

fn py_min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

fn trading_days(start: NaiveDate, end: NaiveDate) -> Vec<NaiveDate> {
    let holidays: Vec<NaiveDate> = HOLIDAYS
        .iter()
        .filter_map(|&(y, m, d)| NaiveDate::from_ymd_opt(y, m, d))
        .collect();
    start
        .iter_days()
        .take_while(|d| *d <= end)
        .filter(|d| !matches!(d.weekday(), Weekday::Sat | Weekday::Sun) && !holidays.contains(d))
        .collect()
}

/// One fixture row: `date` then the named prices (`None` is JSON `null`).
type Row = (NaiveDate, Vec<(&'static str, Option<f64>)>);

/// `_synthetic_ohlc`: a geometric Brownian motion with a random intraday range.
fn synthetic_ohlc(config: &OhlcConfig, start: NaiveDate, end: NaiveDate) -> Vec<Row> {
    let &(_, _, base, drift, vol, seed) = config;
    let mut rng = PyRandom::new(seed);
    let dt_daily = 1.0 / 252.0;
    let mut close = base;
    let mut rows = Vec::new();
    for d in trading_days(start, end) {
        let z = rng.gauss();
        let ret = (drift - 0.5 * (vol * vol)) * dt_daily + vol * dt_daily.sqrt() * z;
        let prev_close = close;
        close = py_max(prev_close * ret.exp(), 1.0);
        let gap = prev_close * rng.uniform(-0.005, 0.005);
        let open = py_round(prev_close + gap, 2);
        let wick_range = (close - open).abs() * rng.uniform(0.3, 1.2);
        let high = py_round(py_max(open, close) + wick_range * rng.uniform(0.2, 0.8), 2);
        let low = py_round(py_min(open, close) - wick_range * rng.uniform(0.2, 0.8), 2);
        let low = py_max(low, 1.0);
        rows.push((
            d,
            vec![
                ("open", Some(open)),
                ("high", Some(high)),
                ("low", Some(low)),
                ("close", Some(py_round(close, 2))),
            ],
        ));
    }
    rows
}

/// Midnight IST of `date` as a Unix timestamp (yfinance reads `start`/`end` in the exchange's
/// time zone).
fn ist_midnight(date: NaiveDate) -> i64 {
    Kolkata
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).expect("midnight exists"))
        .single()
        .expect("IST has no DST")
        .timestamp()
}

/// The daily candles of Yahoo's chart API in `[start, end)`, adjusted like yfinance's
/// `auto_adjust=True` (open/high/low scaled by `adjclose / close`, close = `adjclose`) and rounded
/// to 4 places. Candles without a close are skipped.
fn parse_chart(payload: &Value) -> anyhow::Result<Vec<Row>> {
    let result = &payload["chart"]["result"][0];
    if result.is_null() {
        bail!("{}", payload["chart"]["error"]);
    }
    let offset = result["meta"]["gmtoffset"].as_i64().unwrap_or(0);
    let timestamps = result["timestamp"].as_array().cloned().unwrap_or_default();
    let quote = &result["indicators"]["quote"][0];
    let adjclose = &result["indicators"]["adjclose"][0]["adjclose"];
    let mut rows = Vec::new();
    for (i, ts) in timestamps.iter().enumerate() {
        let (Some(ts), Some(close)) = (ts.as_i64(), quote["close"][i].as_f64()) else {
            continue;
        };
        let adj = adjclose[i].as_f64().unwrap_or(close);
        let ratio = adj / close;
        let price = |key: &str| quote[key][i].as_f64().map(|v| py_round(v * ratio, 4));
        let date = chrono::DateTime::from_timestamp(ts + offset, 0)
            .context("timestamp out of range")?
            .date_naive();
        rows.push((
            date,
            vec![
                ("open", price("open")),
                ("high", price("high")),
                ("low", price("low")),
                ("close", Some(py_round(adj, 4))),
            ],
        ));
    }
    if rows.is_empty() {
        bail!("empty response");
    }
    Ok(rows)
}

async fn fetch_yahoo(
    client: &reqwest::Client,
    base: &str,
    ticker: &str,
    start: NaiveDate,
    end: NaiveDate,
) -> anyhow::Result<Vec<Row>> {
    let res = client
        .get(format!("{base}/{ticker}"))
        .query(&[
            ("period1", ist_midnight(start).to_string()),
            ("period2", ist_midnight(end).to_string()),
            ("interval", "1d".to_string()),
        ])
        .send()
        .await?;
    let status = res.status();
    let payload: Value = res.json().await?;
    if !status.is_success() && payload["chart"]["error"].is_null() {
        bail!("HTTP {status}");
    }
    parse_chart(&payload)
}

/// `fetch_nav`'s parsing: `dd-mm-yyyy` dates on or after `start`, NAVs rounded to 4 places,
/// sorted by date; entries that do not parse are skipped.
fn parse_navs(payload: &Value, start: NaiveDate) -> anyhow::Result<Vec<Row>> {
    let Some(map) = payload.as_object() else {
        bail!("'{}' object has no attribute 'get'", type_name(payload));
    };
    let mut rows = Vec::new();
    for entry in map
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(date) = entry["date"].as_str().and_then(parse_dmy) else {
            continue;
        };
        if date < start {
            continue;
        }
        let nav = match &entry["nav"] {
            Value::String(text) => py_float(text),
            Value::Number(n) => n.as_f64(),
            Value::Bool(b) => Some(f64::from(u8::from(*b))),
            _ => None,
        };
        if let Some(nav) = nav {
            rows.push((date, vec![("nav", Some(py_round(nav, 4)))]));
        }
    }
    rows.sort_by_key(|(date, _)| *date);
    Ok(rows)
}

/// `date(int(parts[2]), int(parts[1]), int(parts[0]))` of `text.split("-")`.
fn parse_dmy(text: &str) -> Option<NaiveDate> {
    let parts: Vec<&str> = text.split('-').collect();
    if parts.len() < 3 {
        return None;
    }
    let num = |s: &str| s.trim().parse::<i64>().ok();
    let (d, m, y) = (num(parts[0])?, num(parts[1])?, num(parts[2])?);
    NaiveDate::from_ymd_opt(
        i32::try_from(y).ok()?,
        u32::try_from(m).ok()?,
        u32::try_from(d).ok()?,
    )
}

async fn fetch_navs(
    client: &reqwest::Client,
    base: &str,
    code: &str,
    start: NaiveDate,
) -> anyhow::Result<Vec<Row>> {
    let res = client
        .get(format!("{base}/{code}"))
        .send()
        .await?
        .error_for_status()?;
    parse_navs(&res.json().await?, start)
}

/// `json.dump(rows, f, indent=2)`.
fn to_json(rows: &[Row]) -> String {
    if rows.is_empty() {
        return "[]".into();
    }
    let items: Vec<String> = rows
        .iter()
        .map(|(date, fields)| {
            let mut lines = vec![format!("    \"date\": \"{}\"", iso_date(*date))];
            for (key, value) in fields {
                let text = match value {
                    None => "null".to_string(),
                    Some(x) if x.is_nan() => "NaN".to_string(),
                    Some(x) if x.is_infinite() => {
                        if *x > 0.0 { "Infinity" } else { "-Infinity" }.to_string()
                    }
                    Some(x) => float_repr(*x),
                };
                lines.push(format!("    \"{key}\": {text}"));
            }
            format!("  {{\n{}\n  }}", lines.join(",\n"))
        })
        .collect();
    format!("[\n{}\n]", items.join(",\n"))
}

fn write_rows(path: &Path, rows: &[Row]) -> anyhow::Result<()> {
    std::fs::write(path, to_json(rows)).with_context(|| path.display().to_string())
}

async fn fetch_ohlc(
    client: &reqwest::Client,
    yahoo: &str,
    dir: &Path,
    config: &OhlcConfig,
    (start, end): (NaiveDate, NaiveDate),
) -> anyhow::Result<()> {
    let (symbol, ticker, ..) = *config;
    println!("  {symbol}: trying Yahoo Finance ({ticker})...");
    let path = dir.join(format!("{symbol}.json"));
    match fetch_yahoo(client, yahoo, ticker, start, end).await {
        Ok(rows) => {
            write_rows(&path, &rows)?;
            println!(
                "    Saved {} rows from Yahoo → {}",
                rows.len(),
                path.display()
            );
        }
        Err(err) => {
            println!("    Yahoo failed ({err:#}), generating synthetic OHLC...");
            let rows = synthetic_ohlc(config, start, end);
            write_rows(&path, &rows)?;
            println!(
                "    Saved {} synthetic rows → {}",
                rows.len(),
                path.display()
            );
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let out = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "data/demo".into()),
    );
    let yahoo = std::env::var("YAHOO_CHART_URL").unwrap_or_else(|_| YAHOO_CHART_URL.into());
    let mfapi = std::env::var("MFAPI_BASE_URL").unwrap_or_else(|_| MFAPI_BASE_URL.into());
    let (ohlc_dir, nav_dir) = (out.join("ohlc"), out.join("nav"));
    std::fs::create_dir_all(&ohlc_dir)?;
    std::fs::create_dir_all(&nav_dir)?;
    let end = today();
    let start = end - chrono::Duration::days(730);
    let client = reqwest::Client::builder()
        .user_agent(BROWSER_UA)
        .timeout(Duration::from_secs(15))
        .build()?;

    println!("Fetching stock OHLC...");
    for config in &STOCK_CONFIG {
        fetch_ohlc(&client, &yahoo, &ohlc_dir, config, (start, end)).await?;
    }
    println!("\nFetching index OHLC...");
    for config in &INDEX_CONFIG {
        fetch_ohlc(&client, &yahoo, &ohlc_dir, config, (start, end)).await?;
    }
    println!("\nFetching MF/ETF NAVs from mfapi.in...");
    for (isin, code) in MF_NAV {
        println!("  Fetching NAV {isin} (mfapi code {code})...");
        match fetch_navs(&client, &mfapi, code, start).await {
            Ok(rows) => {
                let path = nav_dir.join(format!("{isin}.json"));
                write_rows(&path, &rows)?;
                println!("    Saved {} rows → {}", rows.len(), path.display());
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            Err(err) => println!("    ERROR: {err:#}"),
        }
    }
    println!("\nDone.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/demo_data");

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!("{FIXTURES}/{name}")).unwrap()
    }

    fn ymd(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn mersenne_twister_matches_cpython() {
        // CPython 3.13: Random(1).random(); Random(10).getrandbits(32); Random(14).gauss(0, 1)
        // twice, then .uniform(0.3, 1.2).
        assert_eq!(PyRandom::new(1).random(), 0.13436424411240122);
        assert_eq!(PyRandom::new(10).next_u32(), 2454155475);
        let mut rng = PyRandom::new(14);
        assert_eq!(rng.gauss(), 1.219479936120244);
        assert_eq!(rng.gauss(), 0.9685689584243671);
        assert_eq!(rng.uniform(0.3, 1.2), 0.8868378182828478);
    }

    #[test]
    fn synthetic_walk_matches_cpython_byte_for_byte() {
        // gen_synthetic.py (stage 13 subplan): CPython's _synthetic_ohlc for 2024-12-21..2026-12-21.
        let (start, end) = (ymd(2024, 12, 21), ymd(2026, 12, 21));
        for (symbol, config) in [
            ("NIFTY50", &INDEX_CONFIG[0]),
            ("INDIAVIX", &INDEX_CONFIG[4]),
        ] {
            let rows = synthetic_ohlc(config, start, end);
            assert_eq!(
                to_json(&rows),
                fixture(&format!("synthetic_{symbol}.json")),
                "{symbol}"
            );
        }
    }

    #[test]
    fn trading_days_skip_weekends_and_holidays() {
        let days = trading_days(ymd(2025, 12, 24), ymd(2025, 12, 29));
        assert_eq!(
            days,
            vec![ymd(2025, 12, 24), ymd(2025, 12, 26), ymd(2025, 12, 29)]
        );
    }

    #[test]
    fn chart_candles_are_adjusted_dated_in_ist_and_skip_missing_closes() {
        let payload: Value = serde_json::from_str(&fixture("yahoo_nsei.json")).unwrap();
        let rows = parse_chart(&payload).unwrap();
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].0, ymd(2026, 1, 12));
        assert_eq!(
            rows[0].1,
            vec![
                ("open", Some(25669.0508)),
                ("high", Some(25813.1504)),
                ("low", Some(25473.4004)),
                ("close", Some(25790.25)),
            ]
        );
        assert_eq!(rows[3].0, ymd(2026, 1, 16));

        let adjusted = json!({"chart": {"result": [{
            "meta": {"gmtoffset": 19800},
            "timestamp": [1734925500],
            "indicators": {
                "quote": [{"open": [1230.0], "high": [1240.0], "low": [null], "close": [1222.3]}],
                "adjclose": [{"adjclose": [1211.8347]}]
            }
        }], "error": null}});
        let rows = parse_chart(&adjusted).unwrap();
        let ratio = 1211.8347 / 1222.3;
        assert_eq!(rows[0].0, ymd(2024, 12, 23));
        assert_eq!(
            rows[0].1,
            vec![
                ("open", Some(py_round(1230.0 * ratio, 4))),
                ("high", Some(py_round(1240.0 * ratio, 4))),
                ("low", None),
                ("close", Some(1211.8347)),
            ]
        );
    }

    #[test]
    fn chart_errors_and_empty_results_fail() {
        let missing = json!({"chart": {"result": null, "error": {"code": "Not Found",
            "description": "No data found, symbol may be delisted"}}});
        assert!(
            parse_chart(&missing)
                .unwrap_err()
                .to_string()
                .contains("Not Found")
        );
        let empty = json!({"chart": {"result": [{"meta": {}, "indicators": {"quote": [{}]}}]}});
        assert_eq!(
            parse_chart(&empty).unwrap_err().to_string(),
            "empty response"
        );
    }

    #[test]
    fn navs_are_filtered_rounded_and_sorted() {
        let payload: Value = serde_json::from_str(&fixture("mfapi_120716.json")).unwrap();
        let rows = parse_navs(&payload, ymd(2024, 12, 21)).unwrap();
        let got: Vec<(String, Option<f64>)> =
            rows.iter().map(|(d, f)| (iso_date(*d), f[0].1)).collect();
        assert_eq!(
            got,
            vec![
                ("2024-12-23".to_string(), Some(164.222)),
                ("2024-12-24".to_string(), Some(164.0426)),
                ("2024-12-26".to_string(), Some(164.1969)),
                ("2026-12-16".to_string(), Some(180.8088)),
                ("2026-12-17".to_string(), Some(180.7624)),
                ("2026-12-18".to_string(), Some(181.2431)),
            ]
        );
        let odd = json!({"data": [
            {"date": "1-2-2025", "nav": 10.123456},
            {"date": "31-02-2025", "nav": "1"},
            {"date": "2025-01-01", "nav": "1"},
            {"date": "05-01-2025", "nav": null},
            {"nav": "1"}
        ]});
        let rows = parse_navs(&odd, ymd(2024, 1, 1)).unwrap();
        assert_eq!(rows, vec![(ymd(2025, 2, 1), vec![("nav", Some(10.1235))])]);
        assert!(parse_navs(&json!([1]), ymd(2024, 1, 1)).is_err());
        assert!(parse_navs(&json!({}), ymd(2024, 1, 1)).unwrap().is_empty());
    }

    #[test]
    fn rows_are_written_like_json_dump_with_indent_2() {
        let rows = vec![(
            ymd(2024, 7, 8),
            vec![
                ("open", Some(1604.72)),
                ("high", None),
                ("close", Some(20000.0)),
            ],
        )];
        assert_eq!(
            to_json(&rows),
            "[\n  {\n    \"date\": \"2024-07-08\",\n    \"open\": 1604.72,\n    \"high\": null,\n    \"close\": 20000.0\n  }\n]"
        );
        assert_eq!(to_json(&[]), "[]");
    }

    #[tokio::test]
    async fn fetches_go_to_the_chart_and_mfapi_endpoints() {
        let server = MockServer::start().await;
        let (start, end) = (ymd(2026, 1, 1), ymd(2026, 2, 1));
        Mock::given(method("GET"))
            .and(path("/chart/%5ENSEI"))
            .and(query_param("period1", ist_midnight(start).to_string()))
            .and(query_param("period2", ist_midnight(end).to_string()))
            .and(query_param("interval", "1d"))
            .respond_with(ResponseTemplate::new(200).set_body_string(fixture("yahoo_nsei.json")))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/chart/NOSUCH.NS"))
            .respond_with(ResponseTemplate::new(404).set_body_json(json!({"chart":
                {"result": null, "error": {"code": "Not Found", "description": "x"}}})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/mf/120716"))
            .respond_with(ResponseTemplate::new(200).set_body_string(fixture("mfapi_120716.json")))
            .mount(&server)
            .await;
        let client = reqwest::Client::new();
        let chart = format!("{}/chart", server.uri());
        let rows = fetch_yahoo(&client, &chart, "^NSEI", start, end)
            .await
            .unwrap();
        assert_eq!(rows.len(), 6);
        assert!(
            fetch_yahoo(&client, &chart, "NOSUCH.NS", start, end)
                .await
                .is_err()
        );
        let mf = format!("{}/mf", server.uri());
        assert_eq!(
            fetch_navs(&client, &mf, "120716", start)
                .await
                .unwrap()
                .len(),
            3
        );
        assert!(fetch_navs(&client, &mf, "999", start).await.is_err());
        assert_eq!(ist_midnight(ymd(2024, 12, 23)), 1734892200);
    }
}
