//! USD/INR rate, ported from `app/services/usdinr.py`.

use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;
use serde_json::Value;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::num::{float_repr, py_float};
use crate::schemas::manual_assets::UsdinrInfo;
use crate::services::kite_client::{InstrumentsDump, KiteClient};
use crate::services::kite_sync::usable_config;
use crate::time::{iso_datetime, now_ist, py_strptime_date};

const APP_CONFIG_KEY: &str = "usdinr_rate";
const DEFAULT_RATE: f64 = 85.0;
static USDINR_MONTHLY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^USDINR\d{2}[A-Z]{3}FUT$").unwrap());

/// `pick_near_month_symbol`: the nearest unexpired monthly USDINR future on CDS. Weekly
/// contracts (`USDINR26D24FUT`) are skipped: they barely trade, so their LTP can be stale.
pub fn pick_near_month_symbol(dump: &InstrumentsDump, today: NaiveDate) -> Option<String> {
    let mut candidates: Vec<(NaiveDate, &str)> = Vec::new();
    for row in &dump.rows {
        if dump.get(row, "exchange") != Some("CDS")
            || dump.get(row, "instrument_type") != Some("FUT")
        {
            continue;
        }
        let symbol = dump.get(row, "tradingsymbol").unwrap_or("");
        if !USDINR_MONTHLY_RE.is_match(symbol) {
            continue;
        }
        let Some(expiry) = dump
            .get(row, "expiry")
            .and_then(|e| py_strptime_date(e, "%Y-%m-%d"))
        else {
            continue;
        };
        if expiry >= today {
            candidates.push((expiry, symbol));
        }
    }
    candidates.into_iter().min().map(|(_, s)| s.to_string())
}

/// `refresh_usdinr_rate`: the near-month contract's LTP from Kite, stored and returned. Every
/// failure is an error (the callers treat this as best effort or answer 400).
pub async fn refresh_usdinr_rate(pool: &PgPool, kite: &KiteClient) -> AppResult<UsdinrInfo> {
    let (config, token) = usable_config(pool).await?;
    let symbol = match kite.get_instruments_dump().await {
        Ok(dump) => pick_near_month_symbol(&dump, now_ist().date()),
        Err(_) => None,
    }
    .ok_or_else(|| {
        AppError::Invalid(
            "Could not resolve near-month USDINR futures symbol from Kite instruments dump".into(),
        )
    })?;
    let key = format!("CDS:{symbol}");
    let quotes = kite
        .get_ltp(&config.api_key, &token, std::slice::from_ref(&key))
        .await
        .map_err(AppError::Invalid)?;
    let rate = quotes
        .iter()
        .rev()
        .find(|(k, _, _)| *k == key)
        .map(|(_, rate, _)| *rate)
        .ok_or_else(|| AppError::Invalid(format!("Kite did not return a quote for {key}")))?;
    let info = UsdinrInfo {
        rate,
        source: key,
        fetched_at: iso_datetime(now_ist()),
    };
    store_payload(pool, &info).await?;
    Ok(info)
}

/// `get_usdinr_rate`: the stored rate, or 85.0 when none is stored or it cannot be read.
pub async fn get_usdinr_rate(pool: &PgPool) -> AppResult<f64> {
    let value: Option<Option<String>> =
        sqlx::query_scalar("SELECT value_json FROM app_config WHERE key = $1")
            .bind(APP_CONFIG_KEY)
            .fetch_optional(pool)
            .await?;
    Ok(value
        .flatten()
        .filter(|raw| !raw.is_empty())
        .and_then(|raw| stored_rate(&raw))
        .unwrap_or(DEFAULT_RATE))
}

/// `set_usdinr_rate_manual`: stores a hand-entered rate.
pub async fn set_usdinr_rate_manual(pool: &PgPool, rate: f64) -> AppResult<UsdinrInfo> {
    let info = UsdinrInfo {
        rate,
        source: "manual".into(),
        fetched_at: iso_datetime(now_ist()),
    };
    store_payload(pool, &info).await?;
    Ok(info)
}

/// `_store_payload`: upserts `app_config.usdinr_rate` with Python's `json.dumps(payload)` text.
async fn store_payload(pool: &PgPool, info: &UsdinrInfo) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO app_config (key, value_json) VALUES ($1, $2) \
         ON CONFLICT (key) DO UPDATE SET value_json = excluded.value_json",
    )
    .bind(APP_CONFIG_KEY)
    .bind(payload_json(info))
    .execute(pool)
    .await?;
    Ok(())
}

/// Python's `json.dumps({"rate": .., "source": .., "fetched_at": ..})`.
fn payload_json(info: &UsdinrInfo) -> String {
    let rate = match info.rate {
        x if x.is_nan() => "NaN".to_string(),
        x if x == f64::INFINITY => "Infinity".to_string(),
        x if x == f64::NEG_INFINITY => "-Infinity".to_string(),
        x => float_repr(x),
    };
    format!(
        "{{\"rate\": {rate}, \"source\": {}, \"fetched_at\": {}}}",
        serde_json::Value::from(info.source.as_str()),
        serde_json::Value::from(info.fetched_at.as_str()),
    )
}

/// Python's `float(json.loads(raw)["rate"])`, or `None` where that raises.
fn stored_rate(raw: &str) -> Option<f64> {
    let value: Value = serde_json::from_str(raw).ok()?;
    match value.get("rate")? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => py_float(s),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump(rows: &[(&str, &str, &str, &str)]) -> InstrumentsDump {
        InstrumentsDump {
            header: ["tradingsymbol", "expiry", "instrument_type", "exchange"]
                .map(String::from)
                .to_vec(),
            rows: rows
                .iter()
                .map(|(s, e, t, x)| [s, e, t, x].map(|v| v.to_string()).to_vec())
                .collect(),
        }
    }

    // The cases of tests/test_usdinr.py.
    #[test]
    fn near_month_symbol_skips_weeklies_and_expired_contracts() {
        let rows = dump(&[
            ("USDINR26D24FUT", "2026-12-24", "FUT", "CDS"),
            ("USDINR26DECFUT", "2026-12-29", "FUT", "CDS"),
            ("USDINR27101FUT", "2027-01-01", "FUT", "CDS"),
            ("USDINR27JANFUT", "2027-01-27", "FUT", "CDS"),
            ("USDINR26NOVFUT", "2026-11-26", "FUT", "CDS"),
            ("USDINR26DECFUT", "2026-12-29", "FUT", "BCD"),
        ]);
        let day = |d| NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap();
        let pick = |d| pick_near_month_symbol(&rows, day(d));
        assert_eq!(pick("2026-12-20").as_deref(), Some("USDINR26DECFUT"));
        assert_eq!(pick("2026-12-29").as_deref(), Some("USDINR26DECFUT"));
        assert_eq!(pick("2026-12-30").as_deref(), Some("USDINR27JANFUT"));
        let weekly_only = dump(&[("USDINR26D24FUT", "2026-12-24", "FUT", "CDS")]);
        assert_eq!(
            pick_near_month_symbol(&weekly_only, day("2026-12-20")),
            None
        );
    }

    #[test]
    fn payload_text_matches_python_json_dumps() {
        // Expected strings from CPython 3.14 `json.dumps(payload)`.
        let info = |rate: f64, source: &str| UsdinrInfo {
            rate,
            source: source.into(),
            fetched_at: "2026-12-20T16:30:59.321222".into(),
        };
        assert_eq!(
            payload_json(&info(92.52, "CDS:USDINR26DECFUT")),
            r#"{"rate": 92.52, "source": "CDS:USDINR26DECFUT", "fetched_at": "2026-12-20T16:30:59.321222"}"#
        );
        assert_eq!(
            payload_json(&info(85.0, "manual")),
            r#"{"rate": 85.0, "source": "manual", "fetched_at": "2026-12-20T16:30:59.321222"}"#
        );
        assert_eq!(
            payload_json(&info(1e16, "manual")),
            r#"{"rate": 1e+16, "source": "manual", "fetched_at": "2026-12-20T16:30:59.321222"}"#
        );
    }

    #[test]
    fn stored_rate_reads_what_python_float_reads() {
        for (raw, expected) in [
            (r#"{"rate": 92.52, "source": "manual"}"#, Some(92.52)),
            (r#"{"rate": 85}"#, Some(85.0)),
            (r#"{"rate": "84.5"}"#, Some(84.5)),
            (r#"{"rate": true}"#, Some(1.0)),
            (r#"{"rate": null}"#, None),
            (r#"{"rate": "abc"}"#, None),
            (r#"{"source": "manual"}"#, None),
            (r#"[1, 2]"#, None),
            (r#""true""#, None),
            ("not json", None),
        ] {
            assert_eq!(stored_rate(raw), expected, "{raw}");
        }
    }
}
