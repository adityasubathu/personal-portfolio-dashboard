//! Thin Kite Connect client, ported from `app/services/kite_client.py`. Errors are the text
//! Python's `str(exception)` gives, because the routes show them to the user: an HTTP error
//! status is httpx's `raise_for_status()` message, a `"status" != "success"` body is the
//! module's `ValueError`. Network and JSON-decoding failures use reqwest's/serde's wording.

use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime};
use reqwest::header::LOCATION;
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::pycsv::{Dialect, dict_value, str_repr, tokenize};
use crate::time::{iso_date, py_fromisoformat};

pub const MAX_RETRIES: u32 = 5;
/// Seconds; doubles each retry.
pub const BACKOFF_BASE: f64 = 2.0;
const KITE_LOGIN: &str = "https://kite.zerodha.com/connect/login?v=3&api_key=";
/// httpx's default timeout, which the token, holdings and positions calls use.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const QUOTE_TIMEOUT: Duration = Duration::from_secs(30);
const INSTRUMENTS_TIMEOUT: Duration = Duration::from_secs(60);
const HISTORICAL_TIMEOUT: Duration = Duration::from_secs(30);

pub fn login_url(api_key: &str) -> String {
    format!("{KITE_LOGIN}{api_key}")
}

/// `sha256(api_key + request_token + api_secret)` as lower-case hex.
pub fn checksum(api_key: &str, request_token: &str, api_secret: &str) -> String {
    hex::encode(Sha256::digest(
        format!("{api_key}{request_token}{api_secret}").as_bytes(),
    ))
}

/// Kite's instruments CSV as `csv.DictReader` reads it.
#[derive(Debug, Clone, Default)]
pub struct InstrumentsDump {
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl InstrumentsDump {
    pub fn get<'a>(&self, row: &'a [String], key: &str) -> Option<&'a str> {
        dict_value(&self.header, row, key)
    }
}

/// One daily candle of `get_historical_candles`.
#[derive(Debug, Clone, PartialEq)]
pub struct Candle {
    pub date: NaiveDate,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: i64,
}

#[derive(Clone)]
pub struct KiteClient {
    http: reqwest::Client,
    base: String,
}

impl KiteClient {
    /// `base_url` is `KITE_BASE_URL` (`https://api.kite.trade`); redirects are not followed,
    /// as httpx does not follow them.
    pub fn new(base_url: &str) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            http,
            base: base_url.trim_end_matches('/').to_string(),
        })
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.http.get(format!("{}{path}", self.base))
    }

    fn authed(&self, path: &str, api_key: &str, access_token: &str) -> RequestBuilder {
        self.get(path)
            .header("X-Kite-Version", "3")
            .header("Authorization", format!("token {api_key}:{access_token}"))
    }

    /// `exchange_token`: swaps a login `request_token` for an access token.
    pub async fn exchange_token(
        &self,
        api_key: &str,
        api_secret: &str,
        request_token: &str,
    ) -> Result<String, String> {
        let request = self
            .http
            .post(format!("{}/session/token", self.base))
            .header("X-Kite-Version", "3")
            .form(&[
                ("api_key", api_key),
                ("request_token", request_token),
                ("checksum", &checksum(api_key, request_token, api_secret)),
            ])
            .timeout(DEFAULT_TIMEOUT);
        let data = success_json(request, "Kite token exchange failed").await?;
        match data.get("data").and_then(|d| d.get("access_token")) {
            Some(Value::String(token)) => Ok(token.clone()),
            _ => Err("'access_token'".into()),
        }
    }

    /// `get_holdings`: the `data` list of `/portfolio/holdings`.
    pub async fn get_holdings(
        &self,
        api_key: &str,
        access_token: &str,
    ) -> Result<Vec<Value>, String> {
        let request = self
            .authed("/portfolio/holdings", api_key, access_token)
            .timeout(DEFAULT_TIMEOUT);
        let data = success_json(request, "Kite holdings fetch failed").await?;
        match data.get("data") {
            Some(Value::Array(items)) => Ok(items.clone()),
            Some(_) => Err("Kite holdings payload is not a list".into()),
            None => Err("'data'".into()),
        }
    }

    /// `get_positions`: the `net` positions of `/portfolio/positions` (`[]` when absent).
    pub async fn get_positions(
        &self,
        api_key: &str,
        access_token: &str,
    ) -> Result<Vec<Value>, String> {
        let request = self
            .authed("/portfolio/positions", api_key, access_token)
            .timeout(DEFAULT_TIMEOUT);
        let data = success_json(request, "Kite positions fetch failed").await?;
        match data.get("data").map(|d| d.get("net")) {
            Some(None) => Ok(Vec::new()),
            Some(Some(Value::Array(items))) => Ok(items.clone()),
            Some(Some(_)) => Err("Kite positions payload is not a list".into()),
            None => Err("'data'".into()),
        }
    }

    /// `get_ltp`: `(key, last_price, last_trade_time)` per quote, in Kite's order. Quotes without
    /// `last_price` are skipped; the trade time falls back to `timestamp` and is `None` when
    /// neither parses.
    pub async fn get_ltp(
        &self,
        api_key: &str,
        access_token: &str,
        instruments: &[String],
    ) -> Result<Vec<(String, f64, Option<NaiveDateTime>)>, String> {
        let query: Vec<(&str, &str)> = instruments.iter().map(|i| ("i", i.as_str())).collect();
        let request = self
            .authed("/quote", api_key, access_token)
            .query(&query)
            .timeout(QUOTE_TIMEOUT);
        let data = success_json(request, "Kite LTP fetch failed").await?;
        let quotes = match data.get("data") {
            None => return Ok(Vec::new()),
            Some(Value::Object(quotes)) => quotes,
            Some(_) => return Err("Kite quote payload is not an object".into()),
        };
        let mut out = Vec::new();
        for (key, quote) in quotes {
            let Some(last_price) = quote.get("last_price") else {
                continue;
            };
            let ltt = [quote.get("last_trade_time"), quote.get("timestamp")]
                .into_iter()
                .flatten()
                .find(|v| truthy(v))
                .and_then(Value::as_str)
                .and_then(py_fromisoformat);
            out.push((key.clone(), py_float_value(last_price)?, ltt));
        }
        Ok(out)
    }

    /// `get_instruments_dump`: Kite's full instruments CSV (no auth).
    pub async fn get_instruments_dump(&self) -> Result<InstrumentsDump, String> {
        let response = self
            .get("/instruments")
            .timeout(INSTRUMENTS_TIMEOUT)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let response = raise_for_status(response)?;
        let bytes = response.bytes().await.map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&bytes);
        let (records, error) = tokenize(&text, Dialect::PythonCsv);
        if error.is_some() {
            return Err("new-line character seen in unquoted field".into());
        }
        let mut records = records.into_iter().map(|r| r.fields);
        let header = records.next().unwrap_or_default();
        let rows = records.filter(|fields| !fields.is_empty()).collect();
        Ok(InstrumentsDump { header, rows })
    }

    /// `get_historical_candles`: daily (or `interval`) candles. A 429 is retried up to
    /// `MAX_RETRIES` times, sleeping `BACKOFF_BASE * 2^attempt` seconds after each (also after
    /// the last, as Python does); candles whose timestamp does not parse are skipped.
    pub async fn get_historical_candles(
        &self,
        api_key: &str,
        access_token: &str,
        instrument_token: i64,
        from_date: NaiveDate,
        to_date: NaiveDate,
        interval: &str,
    ) -> Result<Vec<Candle>, String> {
        let path = format!("/instruments/historical/{instrument_token}/{interval}");
        let params = [("from", iso_date(from_date)), ("to", iso_date(to_date))];
        let mut last = None;
        for attempt in 0..MAX_RETRIES {
            let response = self
                .authed(&path, api_key, access_token)
                .query(&params)
                .timeout(HISTORICAL_TIMEOUT)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            let limited = response.status() == StatusCode::TOO_MANY_REQUESTS;
            last = Some(response);
            if !limited {
                break;
            }
            let wait = BACKOFF_BASE * 2_f64.powi(attempt as i32);
            tokio::time::sleep(Duration::from_secs_f64(wait)).await;
        }
        let response = last.expect("MAX_RETRIES is at least 1");
        let data = parse_success(response, "Kite historical fetch failed").await?;
        let candles = match data.get("data").map(|d| d.get("candles")) {
            None => return Err("'data'".into()),
            Some(None) => return Ok(Vec::new()),
            Some(Some(Value::Array(candles))) => candles,
            Some(Some(_)) => return Err("Kite candles payload is not a list".into()),
        };
        let mut out = Vec::new();
        for candle in candles {
            let Some(fields) = candle.as_array() else {
                return Err("Kite candle is not a list".into());
            };
            let field = |i: usize| {
                fields
                    .get(i)
                    .ok_or_else(|| "list index out of range".to_string())
            };
            let Some(ts) = field(0)?.as_str() else {
                return Err("fromisoformat: argument must be str".into());
            };
            let Some(ts) = py_fromisoformat(ts) else {
                continue;
            };
            out.push(Candle {
                date: ts.date(),
                open: py_float_value(field(1)?)?,
                high: py_float_value(field(2)?)?,
                low: py_float_value(field(3)?)?,
                close: py_float_value(field(4)?)?,
                volume: match fields.get(5) {
                    Some(v) => py_int_value(v)?,
                    None => 0,
                },
            });
        }
        Ok(out)
    }
}

/// Sends `request`, applies `raise_for_status`, parses JSON and requires `"status": "success"`.
async fn success_json(request: RequestBuilder, failure: &str) -> Result<Value, String> {
    let response = request.send().await.map_err(|e| e.to_string())?;
    parse_success(response, failure).await
}

async fn parse_success(response: Response, failure: &str) -> Result<Value, String> {
    let response = raise_for_status(response)?;
    let text = response.text().await.map_err(|e| e.to_string())?;
    let data: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    if data.get("status").and_then(Value::as_str) != Some("success") {
        let detail = match data.get("message") {
            Some(Value::String(message)) => message.clone(),
            Some(Value::Null) => "None".into(),
            Some(other) => other.to_string(),
            None => data.to_string(),
        };
        return Err(format!("{failure}: {detail}"));
    }
    Ok(data)
}

/// httpx's `Response.raise_for_status()`: any non-2xx status is an error with httpx's message.
pub fn raise_for_status(response: Response) -> Result<Response, String> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let code = status.as_u16();
    let error_type = match code / 100 {
        1 => "Informational response",
        3 => "Redirect response",
        4 => "Client error",
        5 => "Server error",
        _ => "Invalid status code",
    };
    let reason = status.canonical_reason().unwrap_or("");
    let url = response.url();
    let location = response
        .headers()
        .get(LOCATION)
        .filter(|_| matches!(code, 301 | 302 | 303 | 307 | 308))
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
    let redirect = location.map_or(String::new(), |l| format!("Redirect location: '{l}'\n"));
    Err(format!(
        "{error_type} '{code} {reason}' for url '{url}'\n{redirect}\
         For more information check: https://developer.mozilla.org/en-US/docs/Web/HTTP/Status/{code}"
    ))
}

/// Python's truthiness of a JSON value.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Python's `type(value).__name__` for a decoded JSON value.
pub fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// Python's `float(value)` for a decoded JSON value.
pub fn py_float_value(value: &Value) -> Result<f64, String> {
    match value {
        Value::Number(n) => Ok(n.as_f64().unwrap_or(f64::NAN)),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => crate::num::py_float(s)
            .ok_or_else(|| format!("could not convert string to float: {}", str_repr(s))),
        other => Err(format!(
            "float() argument must be a string or a real number, not '{}'",
            type_name(other)
        )),
    }
}

/// Python's `float(value or 0)`.
pub fn py_float_or_zero(value: Option<&Value>) -> Result<f64, String> {
    match value {
        Some(v) if truthy(v) => py_float_value(v),
        _ => Ok(0.0),
    }
}

/// Python's `int(value)` for a decoded JSON value (floats truncate toward zero).
fn py_int_value(value: &Value) -> Result<i64, String> {
    match value {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| {
                n.as_f64()
                    .filter(|x| x.is_finite())
                    .map(|x| x.trunc() as i64)
            })
            .ok_or_else(|| "cannot convert float to integer".to_string()),
        Value::Bool(b) => Ok(i64::from(*b)),
        Value::String(s) => s
            .trim()
            .parse()
            .map_err(|_| format!("invalid literal for int() with base 10: {}", str_repr(s))),
        other => Err(format!(
            "int() argument must be a string, a bytes-like object or a real number, not '{}'",
            type_name(other)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checksum_is_sha256_hex_of_key_token_secret() {
        // hashlib.sha256(b"kitekeyreqtokensecret").hexdigest()
        assert_eq!(
            checksum("kitekey", "reqtoken", "secret"),
            "2ed8c1687a6ba296a518b5688de38372054bd07eb49c7f181542c204faac08eb"
        );
    }

    #[test]
    fn login_url_is_not_encoded() {
        assert_eq!(
            login_url("abc123"),
            "https://kite.zerodha.com/connect/login?v=3&api_key=abc123"
        );
    }

    #[test]
    fn float_values_convert_like_python() {
        assert_eq!(py_float_value(&json!(12)), Ok(12.0));
        assert_eq!(py_float_value(&json!("2450.15")), Ok(2450.15));
        assert_eq!(
            py_float_value(&json!("abc")),
            Err("could not convert string to float: 'abc'".into())
        );
        assert_eq!(
            py_float_value(&json!(null)),
            Err("float() argument must be a string or a real number, not 'NoneType'".into())
        );
        assert_eq!(py_float_or_zero(None), Ok(0.0));
        assert_eq!(py_float_or_zero(Some(&json!(""))), Ok(0.0));
        assert_eq!(py_float_or_zero(Some(&json!(null))), Ok(0.0));
        assert_eq!(py_float_or_zero(Some(&json!(3.5))), Ok(3.5));
        assert_eq!(py_int_value(&json!(12.9)), Ok(12));
        assert_eq!(py_int_value(&json!(-12.9)), Ok(-12));
        assert_eq!(py_int_value(&json!("42")), Ok(42));
    }
}
