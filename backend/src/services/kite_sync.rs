//! Kite login state and sync, ported from `app/services/kite_sync.py` and the inline logic of
//! `app/routers/kite.py`.

use chrono::{Duration, NaiveDateTime, Timelike};
use rust_decimal::Decimal;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

use crate::error::{AppError, AppResult};
use crate::models::kite::{KiteConfig, KiteSyncLog};
use crate::num::{exact_decimal, py_round};
use crate::progress::Progress;
use crate::schemas::kite::{KiteDiscrepancy, KiteLastSync, KiteStatus, KiteSyncResult, LtpUpdate};
use crate::services::instrument_registry::find_or_create;
use crate::services::kite_client::{self, KiteClient, py_float_or_zero, truthy};
use crate::services::kite_reconcile::compute_discrepancies;
use crate::services::usdinr::refresh_usdinr_rate;
use crate::services::xirr::recompute_and_store_xirr;
use crate::time::{iso_datetime, now_ist};

const CONFIG_COLUMNS: &str =
    "id, api_key, api_secret, access_token, access_token_expiry, redirect_url, updated_at";

/// The `kite_config` row, if any.
pub async fn find_config(pool: &PgPool) -> AppResult<Option<KiteConfig>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {CONFIG_COLUMNS} FROM kite_config WHERE kite_config.id = 1"
    )))
    .fetch_optional(pool)
    .await?)
}

/// `assert_token_valid`'s message, or `None` when the token is usable at `now` (naive IST).
pub fn token_problem(config: &KiteConfig, now: NaiveDateTime) -> Option<&'static str> {
    if config.access_token.as_deref().is_none_or(str::is_empty) {
        return Some("No access token. Please log in via Kite.");
    }
    if config
        .access_token_expiry
        .is_some_and(|expiry| now >= expiry)
    {
        return Some("Access token expired. Please log in via Kite again.");
    }
    None
}

/// `is_token_valid` (also the router's `_is_token_valid`).
pub fn is_token_valid(config: &KiteConfig) -> bool {
    token_problem(config, now_ist()).is_none()
}

/// `get_config` + `assert_token_valid`: the configuration with a usable token, or Python's
/// `ValueError` text as `AppError::Invalid`. Returns the config and its access token.
pub async fn usable_config(pool: &PgPool) -> AppResult<(KiteConfig, String)> {
    let config = find_config(pool).await?.ok_or_else(|| {
        AppError::Invalid("Kite not configured. Add API key and secret first.".into())
    })?;
    if let Some(problem) = token_problem(&config, now_ist()) {
        return Err(AppError::Invalid(problem.into()));
    }
    let token = config.access_token.clone().unwrap_or_default();
    Ok((config, token))
}

/// `next_token_expiry`: Kite tokens expire at 06:00 IST, today if before 06:00, else tomorrow.
pub fn next_token_expiry(now: NaiveDateTime) -> NaiveDateTime {
    let six = now
        .date()
        .and_hms_opt(6, 0, 0)
        .expect("06:00:00 is a valid time");
    if now.hour() >= 6 {
        six + Duration::days(1)
    } else {
        six
    }
}

/// `_status_json`: configuration, token state and the latest sync log.
pub async fn status(pool: &PgPool) -> AppResult<KiteStatus> {
    let Some(config) = find_config(pool).await? else {
        return Ok(KiteStatus {
            configured: false,
            api_key: None,
            token_valid: false,
            token_expiry: None,
            last_sync: None,
            login_url: None,
        });
    };
    let log: Option<KiteSyncLog> = sqlx::query_as(
        "SELECT id, synced_at, status, holdings_count, positions_count, error_message, \
         access_token_hint FROM kite_sync_log ORDER BY kite_sync_log.synced_at DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    let last_sync = match log {
        None => None,
        Some(log) => Some(KiteLastSync {
            synced_at: log.synced_at.map(iso_datetime).ok_or_else(|| {
                AppError::Internal(format!("kite_sync_log {}: synced_at is NULL", log.id))
            })?,
            status: log.status,
            holdings_count: log.holdings_count,
            positions_count: log.positions_count,
            error_message: log.error_message,
        }),
    };
    Ok(KiteStatus {
        configured: true,
        token_valid: is_token_valid(&config),
        token_expiry: config.access_token_expiry.map(iso_datetime),
        last_sync,
        login_url: Some(kite_client::login_url(&config.api_key)),
        api_key: Some(config.api_key),
    })
}

/// `PUT /kite/config`: creates the row, or replaces the credentials and forgets the token.
pub async fn save_config(
    pool: &PgPool,
    api_key: &str,
    api_secret: &str,
    redirect_url: &str,
) -> AppResult<()> {
    let now = now_ist();
    let mut tx = pool.begin().await?;
    let exists: Option<i32> = sqlx::query_scalar("SELECT id FROM kite_config WHERE id = 1")
        .fetch_optional(&mut *tx)
        .await?;
    let sql = if exists.is_some() {
        "UPDATE kite_config SET api_key = $1, api_secret = $2, redirect_url = $3, \
         access_token = NULL, access_token_expiry = NULL, updated_at = $4 WHERE id = 1"
    } else {
        "INSERT INTO kite_config (id, api_key, api_secret, access_token, access_token_expiry, \
         redirect_url, updated_at) VALUES (1, $1, $2, NULL, NULL, $3, $4)"
    };
    sqlx::query(sql)
        .bind(api_key)
        .bind(api_secret)
        .bind(redirect_url)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// `DELETE /kite/config`.
pub async fn delete_config(pool: &PgPool) -> AppResult<()> {
    sqlx::query("DELETE FROM kite_config").execute(pool).await?;
    Ok(())
}

/// `GET /kite/auth/callback`: exchanges the request token and returns the frontend URL to
/// redirect to (`?login=success`, or `?error=` with `login_failed`, `not_configured` or the
/// first 80 characters of the exchange error).
pub async fn complete_login(
    pool: &PgPool,
    kite: &KiteClient,
    frontend: &str,
    status: &str,
    request_token: &str,
) -> AppResult<String> {
    if status != "success" || request_token.is_empty() {
        return Ok(format!("{frontend}/kite?error=login_failed"));
    }
    let Some(config) = find_config(pool).await? else {
        return Ok(format!("{frontend}/kite?error=not_configured"));
    };
    let access_token = match kite
        .exchange_token(&config.api_key, &config.api_secret, request_token)
        .await
    {
        Ok(token) => token,
        Err(error) => {
            let error: String = error.chars().take(80).collect();
            return Ok(format!("{frontend}/kite?error={error}"));
        }
    };
    let now = now_ist();
    sqlx::query(
        "UPDATE kite_config SET access_token = $1, access_token_expiry = $2, updated_at = $3 \
         WHERE id = 1",
    )
    .bind(access_token)
    .bind(next_token_expiry(now))
    .bind(now)
    .execute(pool)
    .await?;
    Ok(format!("{frontend}/kite?login=success"))
}

/// A holding joined with its instrument (the `select(Holding, Instrument)` rows Python reads).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct HoldingRow {
    pub holding_id: i32,
    pub quantity: Decimal,
    pub isin: Option<String>,
    pub tradingsymbol: Option<String>,
    pub exchange: Option<String>,
    pub instrument_type: String,
    pub kite_instrument_token: Option<i32>,
}

/// Every holding with an instrument, in the database's order (no `ORDER BY`, like Python).
pub async fn holding_rows(conn: &mut PgConnection) -> AppResult<Vec<HoldingRow>> {
    Ok(sqlx::query_as(
        "SELECT holdings.id AS holding_id, holdings.quantity, instruments.isin, \
         instruments.tradingsymbol, instruments.exchange, instruments.instrument_type, \
         instruments.kite_instrument_token \
         FROM holdings JOIN instruments ON holdings.instrument_id = instruments.id",
    )
    .fetch_all(conn)
    .await?)
}

/// `ltp_request_keys`: the Kite quote key of each non-MF holding — the instrument token when
/// known (bond symbols differ by exchange), else `EXCHANGE:SYMBOL` — mapped to the holding id.
/// A repeated key keeps its first position and its last holding, like a Python dict.
pub fn ltp_request_keys(rows: &[HoldingRow]) -> Vec<(String, i32)> {
    let mut keys: Vec<(String, i32)> = Vec::new();
    for row in rows {
        if row.instrument_type == "MF" {
            continue;
        }
        let key = match (row.kite_instrument_token, &row.exchange, &row.tradingsymbol) {
            (Some(token), _, _) if token != 0 => token.to_string(),
            (_, Some(exchange), Some(symbol)) if !exchange.is_empty() && !symbol.is_empty() => {
                format!("{exchange}:{symbol}")
            }
            _ => continue,
        };
        match keys.iter_mut().find(|(k, _)| *k == key) {
            Some(entry) => entry.1 = row.holding_id,
            None => keys.push((key, row.holding_id)),
        }
    }
    keys
}

/// `update_ltp`: writes Kite's last traded prices (and trade times, else now) to the holdings,
/// then refreshes XIRR and, best effort, the USD/INR rate. A failed quote call is reported in
/// `errors`; a missing config or token is `AppError::Invalid`.
pub async fn update_ltp(pool: &PgPool, kite: &KiteClient) -> AppResult<LtpUpdate> {
    let (config, token) = usable_config(pool).await?;
    let rows = holding_rows(&mut *pool.acquire().await?).await?;
    let keys = ltp_request_keys(&rows);
    if keys.is_empty() {
        return Ok(LtpUpdate {
            updated: 0,
            timestamp: iso_datetime(now_ist()),
            errors: Vec::new(),
        });
    }
    let instruments: Vec<String> = keys.iter().map(|(key, _)| key.clone()).collect();
    let mut errors = Vec::new();
    let quotes = match kite.get_ltp(&config.api_key, &token, &instruments).await {
        Ok(quotes) => quotes,
        Err(error) => {
            errors.push(error);
            Vec::new()
        }
    };

    let fallback = now_ist();
    let mut updated = 0;
    let mut tx = pool.begin().await?;
    for (key, price, trade_time) in &quotes {
        let Some((_, holding_id)) = keys.iter().find(|(k, _)| k == key) else {
            continue;
        };
        sqlx::query(
            "UPDATE holdings SET last_price = $2::numeric, last_price_at = $3, updated_at = $4 \
             WHERE id = $1",
        )
        .bind(holding_id)
        .bind(exact_decimal(*price))
        .bind(trade_time.unwrap_or(fallback))
        .bind(now_ist())
        .execute(&mut *tx)
        .await?;
        updated += 1;
    }
    tx.commit().await?;
    recompute_and_store_xirr(pool).await?;
    if let Err(error) = refresh_usdinr_rate(pool, kite).await {
        tracing::info!(%error, "USD/INR refresh after LTP update skipped");
    }
    Ok(LtpUpdate {
        updated,
        timestamp: iso_datetime(fallback),
        errors,
    })
}

/// `refresh_ltp_and_xirr`: the tail step shared by the Kite price job and the Fetch OHLC stream.
/// Refreshes LTPs (any failure is only reported), then XIRR. Returns the LTP result, if any.
pub async fn refresh_ltp_and_xirr(
    pool: &PgPool,
    kite: &KiteClient,
    progress: &Progress,
) -> AppResult<Option<LtpUpdate>> {
    progress.log("Updating LTPs from Kite…");
    let ltp = match update_ltp(pool, kite).await {
        Ok(ltp) => {
            progress.log(format!("LTP updated: {} instruments", ltp.updated));
            Some(ltp)
        }
        Err(error) => {
            progress.log(format!("LTP update skipped: {error}"));
            None
        }
    };
    progress.log("Recomputing XIRR…");
    recompute_and_store_xirr(pool).await?;
    Ok(ltp)
}

/// `sync`: fetches Kite holdings and positions and reconciles them with local holdings. Any
/// discrepancy is logged as `MISMATCH` and nothing else is written; otherwise prices are
/// written to the holdings (creating Kite-only ones) and `SUCCESS` is logged. A failed fetch
/// is `FAILED`; if only the positions fetch failed, the holdings are still written (Python
/// skips the reconciliation then). Everything runs in one transaction.
pub async fn sync(pool: &PgPool, kite: &KiteClient) -> AppResult<KiteSyncResult> {
    let (config, token) = usable_config(pool).await?;
    let mut holdings_data = Vec::new();
    let mut positions_data = Vec::new();
    let mut errors = Vec::new();
    match kite.get_holdings(&config.api_key, &token).await {
        Ok(holdings) => {
            holdings_data = holdings;
            match kite.get_positions(&config.api_key, &token).await {
                Ok(positions) => positions_data = positions,
                Err(e) => errors.push(format!("equity: {e}")),
            }
        }
        Err(e) => errors.push(format!("equity: {e}")),
    }

    let synced_at = now_ist();
    let equity_ok = !errors.iter().any(|e| e.starts_with("equity:"));
    let hint: String = {
        let chars: Vec<char> = token.chars().collect();
        chars[chars.len().saturating_sub(6)..].iter().collect()
    };
    let mut tx = pool.begin().await?;
    let discrepancies = if equity_ok {
        compute_discrepancies(&mut tx, &holdings_data).await?
    } else {
        Vec::new()
    };
    let (status, error_message) = if !discrepancies.is_empty() {
        ("MISMATCH", Some(discrepancy_summary(&discrepancies)))
    } else {
        if !holdings_data.is_empty() || !positions_data.is_empty() {
            upsert_holdings(&mut tx, &holdings_data, synced_at).await?;
            upsert_positions(&mut tx, &positions_data, synced_at).await?;
        }
        let message = (!errors.is_empty()).then(|| errors.join("; "));
        (if equity_ok { "SUCCESS" } else { "FAILED" }, message)
    };
    sqlx::query(
        "INSERT INTO kite_sync_log (synced_at, status, holdings_count, positions_count, \
         error_message, access_token_hint) VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(synced_at)
    .bind(status)
    .bind(holdings_data.len() as i32)
    .bind(positions_data.len() as i32)
    .bind(&error_message)
    .bind(hint)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(KiteSyncResult {
        synced_at: iso_datetime(synced_at),
        status: status.into(),
        holdings_count: holdings_data.len(),
        positions_count: positions_data.len(),
        error_message,
        discrepancies,
    })
}

/// `_discrepancy_summary`.
fn discrepancy_summary(discrepancies: &[KiteDiscrepancy]) -> String {
    let count = |kind: &str| discrepancies.iter().filter(|d| d.kind == kind).count();
    let mut parts = Vec::new();
    match count("new_on_kite") {
        0 => {}
        n => parts.push(format!("{n} new on Kite")),
    }
    match count("missing_from_kite") {
        0 => {}
        n => parts.push(format!("{n} missing from Kite")),
    }
    match count("quantity_mismatch") {
        0 => {}
        n => parts.push(format!("{n} quantity mismatch(es)")),
    }
    format!("Out of sync: {}", parts.join(", "))
}

/// Python's `h.get(key, default)` for a text field: a missing key gives `default`, `null` gives
/// `None`.
fn text_field<'a>(row: &'a Value, key: &str, default: &'a str) -> AppResult<Option<&'a str>> {
    match row.get(key) {
        None => Ok(Some(default)),
        Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(AppError::Invalid(format!("Kite {key} is not a string"))),
    }
}

/// Python's `h.get("isin") or None`.
fn isin_field(row: &Value) -> AppResult<Option<&str>> {
    match row.get("isin") {
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s)),
        Some(v) if truthy(v) => Err(AppError::Invalid("Kite isin is not a string".into())),
        _ => Ok(None),
    }
}

fn number(row: &Value, key: &str) -> AppResult<f64> {
    py_float_or_zero(row.get(key)).map_err(AppError::Invalid)
}

/// `_kite_instrument_type`.
fn kite_instrument_type(row: &Value) -> &'static str {
    let isin = row.get("isin").and_then(Value::as_str).unwrap_or("");
    if isin.starts_with("INF") {
        return "ETF";
    }
    let symbol = row
        .get("tradingsymbol")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_uppercase();
    if symbol.starts_with("SGB") || symbol.starts_with("734") || symbol.ends_with("-GB") {
        return "BOND";
    }
    "STOCK"
}

async fn find_instrument(
    conn: &mut PgConnection,
    isin: Option<&str>,
    symbol: Option<&str>,
    exchange: Option<&str>,
    instrument_type: &str,
) -> AppResult<i32> {
    find_or_create(conn, isin, symbol, exchange, instrument_type, None)
        .await?
        .map_err(|e| AppError::Invalid(e.to_string()))
}

/// `_upsert_holdings`: every Kite holding (any quantity) gets its instrument and a holding row;
/// a holding Kite reports that the trades never created is created with Kite's quantity.
async fn upsert_holdings(
    conn: &mut PgConnection,
    holdings: &[Value],
    synced_at: NaiveDateTime,
) -> AppResult<()> {
    for h in holdings {
        let isin = isin_field(h)?;
        let symbol = text_field(h, "tradingsymbol", "")?;
        let exchange = text_field(h, "exchange", "NSE")?;
        let last_price = number(h, "last_price")?;
        let pnl = number(h, "pnl")?;
        let quantity = number(h, "quantity")?;
        let avg_price = number(h, "average_price")?;
        let instrument_id =
            find_instrument(conn, isin, symbol, exchange, kite_instrument_type(h)).await?;
        let existing: Option<i32> =
            sqlx::query_scalar("SELECT id FROM holdings WHERE holdings.instrument_id = $1")
                .bind(instrument_id)
                .fetch_optional(&mut *conn)
                .await?;
        match existing {
            None => {
                sqlx::query(
                    "INSERT INTO holdings (instrument_id, quantity, average_price, total_cost, \
                     last_price, last_price_at, unrealised_pnl, kite_synced, kite_synced_at, \
                     updated_at) VALUES ($1, $2::numeric, $3::numeric, $4::numeric, $5::numeric, \
                     $6, $7::numeric, true, $6, $8)",
                )
                .bind(instrument_id)
                .bind(exact_decimal(quantity))
                .bind(exact_decimal(avg_price))
                .bind(exact_decimal(py_round(quantity * avg_price, 6)))
                .bind(exact_decimal(last_price))
                .bind(synced_at)
                .bind(exact_decimal(pnl))
                .bind(now_ist())
                .execute(&mut *conn)
                .await?;
            }
            Some(id) => {
                sqlx::query(
                    "UPDATE holdings SET last_price = $2::numeric, last_price_at = $3, \
                     unrealised_pnl = $4::numeric, kite_synced = true, kite_synced_at = $3, \
                     updated_at = $5 WHERE id = $1",
                )
                .bind(id)
                .bind(exact_decimal(last_price))
                .bind(synced_at)
                .bind(exact_decimal(pnl))
                .bind(now_ist())
                .execute(&mut *conn)
                .await?;
            }
        }
    }
    Ok(())
}

/// `_upsert_positions`: open positions (quantity ≠ 0) update the price of an existing holding;
/// their instrument is created if unknown.
async fn upsert_positions(
    conn: &mut PgConnection,
    positions: &[Value],
    synced_at: NaiveDateTime,
) -> AppResult<()> {
    for p in positions {
        if number(p, "quantity")? == 0.0 {
            continue;
        }
        let isin = isin_field(p)?;
        let symbol = text_field(p, "tradingsymbol", "")?;
        let exchange = text_field(p, "exchange", "NSE")?;
        let last_price = number(p, "last_price")?;
        let instrument_id = find_instrument(conn, isin, symbol, exchange, "STOCK").await?;
        sqlx::query(
            "UPDATE holdings SET last_price = $2::numeric, last_price_at = $3, updated_at = $4 \
             WHERE instrument_id = $1",
        )
        .bind(instrument_id)
        .bind(exact_decimal(last_price))
        .bind(synced_at)
        .bind(now_ist())
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(raw: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f").unwrap()
    }

    fn config(token: Option<&str>, expiry: Option<&str>) -> KiteConfig {
        KiteConfig {
            id: 1,
            api_key: "key".into(),
            api_secret: "secret".into(),
            access_token: token.map(str::to_string),
            access_token_expiry: expiry.map(dt),
            redirect_url: None,
            updated_at: None,
        }
    }

    // The `TestIsTokenValid` cases of tests/test_job_runners.py, at a fixed `now`.
    #[test]
    fn token_validity() {
        let now = dt("2026-12-20 12:00:00.0");
        assert_eq!(
            token_problem(&config(None, None), now),
            Some("No access token. Please log in via Kite.")
        );
        assert_eq!(
            token_problem(&config(Some(""), None), now),
            Some("No access token. Please log in via Kite.")
        );
        assert_eq!(
            token_problem(&config(Some("t"), Some("2026-12-20 11:59:00.0")), now),
            Some("Access token expired. Please log in via Kite again.")
        );
        assert_eq!(
            token_problem(&config(Some("t"), Some("2026-12-20 12:00:00.0")), now),
            Some("Access token expired. Please log in via Kite again.")
        );
        assert_eq!(
            token_problem(&config(Some("t"), Some("2026-12-20 13:00:00.0")), now),
            None
        );
        assert_eq!(token_problem(&config(Some("t"), None), now), None);
    }

    fn holding(
        symbol: Option<&str>,
        exchange: Option<&str>,
        token: Option<i32>,
        kind: &str,
    ) -> HoldingRow {
        HoldingRow {
            holding_id: 1,
            quantity: Decimal::ONE,
            isin: None,
            tradingsymbol: symbol.map(str::to_string),
            exchange: exchange.map(str::to_string),
            instrument_type: kind.into(),
            kite_instrument_token: token,
        }
    }

    // The cases of tests/test_kite_ltp_keys.py.
    #[test]
    fn ltp_request_keys_prefer_the_token() {
        let bond = holding(Some("SGBFEB32IV"), Some("NSE"), Some(204954884), "BOND");
        assert_eq!(
            ltp_request_keys(&[bond]),
            vec![("204954884".to_string(), 1)]
        );
        let stock = holding(Some("INFY"), Some("NSE"), None, "STOCK");
        assert_eq!(
            ltp_request_keys(&[stock]),
            vec![("NSE:INFY".to_string(), 1)]
        );
        let fund = holding(Some("SOME FUND"), Some("NSE"), Some(123), "MF");
        assert!(ltp_request_keys(&[fund]).is_empty());
        let no_symbol = holding(None, Some("NSE"), None, "STOCK");
        let no_exchange = holding(Some("X"), None, None, "STOCK");
        assert!(ltp_request_keys(&[no_symbol, no_exchange]).is_empty());
    }

    #[test]
    fn instrument_type_from_kite_row() {
        use serde_json::json;
        for (row, expected) in [
            (
                json!({"isin": "INF204KB17I5", "tradingsymbol": "GOLDBEES"}),
                "ETF",
            ),
            (
                json!({"isin": "", "tradingsymbol": "sgbfeb32iv-gb"}),
                "BOND",
            ),
            (json!({"tradingsymbol": "734GS2064"}), "BOND"),
            (json!({"isin": null, "tradingsymbol": "XYZ-GB"}), "BOND"),
            (
                json!({"isin": "INE002A01018", "tradingsymbol": "RELIANCE"}),
                "STOCK",
            ),
            (json!({}), "STOCK"),
        ] {
            assert_eq!(kite_instrument_type(&row), expected, "{row}");
        }
    }

    #[test]
    fn discrepancy_summary_counts_in_python_order() {
        let d = |kind| KiteDiscrepancy {
            kind,
            symbol: "X".into(),
            isin: "I".into(),
            kite_qty: None,
            local_qty: None,
        };
        assert_eq!(
            discrepancy_summary(&[
                d("quantity_mismatch"),
                d("new_on_kite"),
                d("quantity_mismatch"),
                d("missing_from_kite"),
            ]),
            "Out of sync: 1 new on Kite, 1 missing from Kite, 2 quantity mismatch(es)"
        );
        assert_eq!(
            discrepancy_summary(&[d("new_on_kite")]),
            "Out of sync: 1 new on Kite"
        );
    }

    #[test]
    fn token_expiry_is_the_next_six_am() {
        assert_eq!(
            next_token_expiry(dt("2026-12-20 05:59:59.999999")),
            dt("2026-12-20 06:00:00.0")
        );
        assert_eq!(
            next_token_expiry(dt("2026-12-20 06:00:00.0")),
            dt("2026-12-21 06:00:00.0")
        );
        assert_eq!(
            next_token_expiry(dt("2026-12-31 23:10:00.0")),
            dt("2027-01-01 06:00:00.0")
        );
    }
}
