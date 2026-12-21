//! `app/services/mfapi_nav.py`: NAV history from mfapi.in or finapi for every MF/ETF ever traded
//! or NAV-tracked (incremental after the first backfill), the MF holdings priced from the newest
//! stored NAV, and the NAV-tracked instrument list.
//!
//! Scheme codes come from AMFI's feed by ISIN. Fetches run concurrently (4 at a time for
//! mfapi.in, one at a time for finapi); the database is written afterwards, in one transaction.

use chrono::NaiveDate;
use serde_json::Value;

use crate::error::{AppError, AppResult};
use crate::num::py_float;
use crate::services::kite_client::{py_float_value, raise_for_status, truthy, type_name};
use crate::time::{iso_date, py_strptime_date, today};

/// One fetched NAV: date and value.
pub type NavRow = (NaiveDate, f64);

/// Why a fetch produced no rows. `Http` is any `httpx.HTTPError` (the fund is reported as failed
/// and the job goes on); `Fatal` is anything else Python lets escape `asyncio.gather` (the job
/// fails).
#[derive(Debug)]
pub enum FetchError {
    Http(String),
    Fatal(AppError),
}

impl From<AppError> for FetchError {
    fn from(error: AppError) -> Self {
        Self::Fatal(error)
    }
}

async fn get_json(request: reqwest::RequestBuilder) -> Result<Value, FetchError> {
    let response = request
        .send()
        .await
        .map_err(|e| FetchError::Http(e.to_string()))?;
    let response = raise_for_status(response).map_err(FetchError::Http)?;
    let body = response
        .bytes()
        .await
        .map_err(|e| FetchError::Http(e.to_string()))?;
    serde_json::from_slice(&body).map_err(|e| FetchError::Fatal(AppError::Upstream(e.to_string())))
}

/// `fetch_history`: mfapi.in's NAVs for a scheme, from `start` when given.
pub async fn fetch_history(
    http: &reqwest::Client,
    base: &str,
    scheme_code: &str,
    start: Option<NaiveDate>,
) -> Result<Vec<NavRow>, FetchError> {
    let mut request = http.get(format!("{base}/{scheme_code}"));
    if let Some(start) = start {
        request = request.query(&[("startDate", iso_date(start))]);
    }
    Ok(mfapi_rows(&get_json(request).await?)?)
}

/// `fetch_history_finapi`: finapi's NAVs by ISIN when there is one, else by scheme code, from
/// `start` (default 2000-01-01) to today (finapi 500s without `endDate`).
pub async fn fetch_history_finapi(
    http: &reqwest::Client,
    base: &str,
    scheme_code: &str,
    isin: Option<&str>,
    start: Option<NaiveDate>,
) -> Result<Vec<NavRow>, FetchError> {
    let start = start.unwrap_or(NaiveDate::from_ymd_opt(2000, 1, 1).expect("valid date"));
    let url = match isin {
        Some(isin) => format!("{base}/isin/{isin}/nav"),
        None => format!("{base}/scheme-code/{scheme_code}/nav"),
    };
    let request = http.get(url).query(&[
        ("startDate", iso_date(start)),
        ("endDate", iso_date(today())),
    ]);
    Ok(finapi_rows(&get_json(request).await?)?)
}

/// Python's `TypeError` / `AttributeError` texts for a payload of the wrong shape.
fn shape_error(message: String) -> AppError {
    AppError::Upstream(message)
}

fn no_get(value: &Value) -> AppError {
    shape_error(format!(
        "'{}' object has no attribute 'get'",
        type_name(value)
    ))
}

/// `for item in value`: the items of a list; Python iterates a dict's keys and a string's
/// characters, which the caller then indexes with a string key (a `TypeError`).
fn items(value: &Value) -> AppResult<&[Value]> {
    match value {
        Value::Array(items) => Ok(items),
        Value::Object(map) if map.is_empty() => Ok(&[]),
        Value::String(s) if s.is_empty() => Ok(&[]),
        Value::Object(_) | Value::String(_) => Err(shape_error(
            "string indices must be integers, not 'str'".into(),
        )),
        other => Err(shape_error(format!(
            "'{}' object is not iterable",
            type_name(other)
        ))),
    }
}

/// `item[key]` on a list item: `None` for a missing key (Python's `KeyError`, skipped).
fn field<'a>(item: &'a Value, key: &str) -> AppResult<Option<&'a Value>> {
    match item {
        Value::Object(map) => Ok(map.get(key)),
        Value::Array(_) => Err(shape_error(
            "list indices must be integers or slices, not str".into(),
        )),
        Value::String(_) => Err(shape_error(
            "string indices must be integers, not 'str'".into(),
        )),
        other => Err(shape_error(format!(
            "'{}' object is not subscriptable",
            type_name(other)
        ))),
    }
}

/// `float(value)`: `None` for an unparseable string (Python's `ValueError`, skipped); a value of
/// another type that `float()` rejects is a `TypeError`.
fn nav_value(value: &Value) -> AppResult<Option<f64>> {
    match value {
        Value::String(s) => Ok(py_float(s)),
        other => py_float_value(other).map(Some).map_err(shape_error),
    }
}

/// The row loop of `fetch_history`.
fn mfapi_rows(payload: &Value) -> AppResult<Vec<NavRow>> {
    let Value::Object(map) = payload else {
        return Err(no_get(payload));
    };
    if map.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        return Ok(Vec::new());
    }
    let data = match map.get("data") {
        Some(data) if truthy(data) => items(data)?,
        _ => &[],
    };
    let mut rows = Vec::new();
    for item in data {
        let Some(date) = field(item, "date")? else {
            continue;
        };
        let Value::String(date) = date else {
            return Err(shape_error(format!(
                "strptime() argument 1 must be str, not {}",
                type_name(date)
            )));
        };
        let Some(date) = py_strptime_date(date, "%d-%m-%Y") else {
            continue;
        };
        let Some(nav) = field(item, "nav")? else {
            continue;
        };
        if let Some(nav) = nav_value(nav)? {
            rows.push((date, nav));
        }
    }
    Ok(rows)
}

/// The row loop of `fetch_history_finapi`.
fn finapi_rows(payload: &Value) -> AppResult<Vec<NavRow>> {
    let Value::Object(map) = payload else {
        return Err(no_get(payload));
    };
    if map.get("status").and_then(Value::as_str) != Some("success") {
        return Ok(Vec::new());
    }
    let history = match map.get("data") {
        None => return Ok(Vec::new()),
        Some(Value::Object(data)) => match data.get("navHistory") {
            None => return Ok(Vec::new()),
            Some(history) => items(history)?,
        },
        Some(other) => return Err(no_get(other)),
    };
    let mut rows = Vec::new();
    for item in history {
        let Some(date) = field(item, "navDate")? else {
            continue;
        };
        let Value::String(date) = date else {
            return Err(shape_error("fromisoformat: argument must be str".into()));
        };
        let Some(date) = py_date_fromisoformat(date) else {
            continue;
        };
        let Some(nav) = field(item, "nav")? else {
            continue;
        };
        if let Some(nav) = nav_value(nav)? {
            rows.push((date, nav));
        }
    }
    Ok(rows)
}

/// `date.fromisoformat` for its calendar forms `YYYY-MM-DD` and `YYYYMMDD` (the ISO week forms
/// it also accepts are not parsed).
fn py_date_fromisoformat(text: &str) -> Option<NaiveDate> {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let (year, month, day) = match text.len() {
        10 if text.as_bytes()[4] == b'-' && text.as_bytes()[7] == b'-' => {
            (text.get(0..4)?, text.get(5..7)?, text.get(8..10)?)
        }
        8 => (text.get(0..4)?, text.get(4..6)?, text.get(6..8)?),
        _ => return None,
    };
    if !(digits(year) && digits(month) && digits(day)) {
        return None;
    }
    NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn fixture(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/mf_nav/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn message(result: AppResult<Vec<NavRow>>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn mfapi_real_response() {
        let rows = mfapi_rows(&fixture("mfapi_114984.json")).unwrap();
        assert_eq!(rows.len(), 114);
        assert_eq!(rows[0], (date(2026, 12, 18), 251.2424));
        assert_eq!(rows[113], (date(2026, 7, 7), 270.7119));
    }

    #[test]
    fn mfapi_edge_rows_match_python() {
        // fetch_history() on mfapi_edge.json, served by a mock
        assert_eq!(
            mfapi_rows(&fixture("mfapi_edge.json")).unwrap(),
            [
                (date(2026, 12, 19), 103.1),
                (date(2026, 12, 18), 102.4703),
                (date(2026, 12, 18), 999.0),
                (date(2026, 12, 14), 100.25),
                (date(2026, 7, 6), 44.5),
            ]
        );
        assert!(mfapi_rows(&fixture("mfapi_fail.json")).unwrap().is_empty());
        assert!(
            mfapi_rows(&fixture("mfapi_unknown_code.json"))
                .unwrap()
                .is_empty()
        );
        assert!(
            mfapi_rows(&json!({"status": "SUCCESS", "data": null}))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn mfapi_shape_errors_match_python() {
        assert_eq!(
            message(mfapi_rows(&fixture("mfapi_null_nav.json"))),
            "float() argument must be a string or a real number, not 'NoneType'"
        );
        assert_eq!(
            message(mfapi_rows(&json!([1]))),
            "'list' object has no attribute 'get'"
        );
        assert_eq!(
            message(mfapi_rows(&json!({"status": "SUCCESS", "data": 5}))),
            "'int' object is not iterable"
        );
        assert_eq!(
            message(mfapi_rows(&json!({"status": "SUCCESS", "data": {"a": 1}}))),
            "string indices must be integers, not 'str'"
        );
        assert_eq!(
            message(mfapi_rows(&json!({"status": "SUCCESS", "data": [null]}))),
            "'NoneType' object is not subscriptable"
        );
        assert_eq!(
            message(mfapi_rows(
                &json!({"status": "SUCCESS", "data": [{"date": 5}]})
            )),
            "strptime() argument 1 must be str, not int"
        );
    }

    #[test]
    fn finapi_edge_rows_match_python() {
        // fetch_history_finapi() on finapi_edge.json, served by a mock
        assert_eq!(
            finapi_rows(&fixture("finapi_edge.json")).unwrap(),
            [
                (date(2026, 12, 19), 252.5),
                (date(2026, 12, 18), 251.2424),
                (date(2026, 12, 15), 240.0),
                (date(2026, 7, 6), 179.5),
            ]
        );
        assert_eq!(
            finapi_rows(&fixture("finapi_INF204KB17I5.json"))
                .unwrap()
                .len(),
            114
        );
        assert!(
            finapi_rows(&fixture("finapi_error_status.json"))
                .unwrap()
                .is_empty()
        );
        assert!(
            finapi_rows(&fixture("finapi_not_found.json"))
                .unwrap()
                .is_empty()
        );
        assert!(
            finapi_rows(&json!({"status": "success"}))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn finapi_shape_errors_match_python() {
        assert_eq!(
            message(finapi_rows(&json!({"status": "success", "data": null}))),
            "'NoneType' object has no attribute 'get'"
        );
        assert_eq!(
            message(finapi_rows(
                &json!({"status": "success", "data": {"navHistory": null}})
            )),
            "'NoneType' object is not iterable"
        );
        assert_eq!(
            message(finapi_rows(
                &json!({"status": "success", "data": {"navHistory": [{"navDate": 5}]}})
            )),
            "fromisoformat: argument must be str"
        );
        assert_eq!(
            message(finapi_rows(
                &json!({"status": "success", "data": {"navHistory": [{"navDate": "2026-12-19", "nav": [1]}]}})
            )),
            "float() argument must be a string or a real number, not 'list'"
        );
    }

    #[test]
    fn date_fromisoformat_calendar_forms() {
        assert_eq!(
            py_date_fromisoformat("2026-12-15"),
            Some(date(2026, 12, 15))
        );
        assert_eq!(py_date_fromisoformat("20261215"), Some(date(2026, 12, 15)));
        for bad in [
            "2026-1-15",
            "2026-12-15T00:00",
            "",
            "18-12-2026",
            "2026-02-30",
            "2026+12+15",
        ] {
            assert_eq!(py_date_fromisoformat(bad), None, "{bad}");
        }
    }
}
