//! `app/services/amfi_nav.py`: AMFI's daily NAV feed (`NAVAll.txt`), and the sync that prices the
//! MF holdings from it and stores the day's NAV of every traded ETF.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{NaiveDate, NaiveTime};
use rust_decimal::Decimal;
use serde::Serialize;
use sqlx::PgPool;

use crate::config::Config;
use crate::error::{AppError, AppResult};
use crate::num::{exact_decimal, py_float, py_round, to_f64};
use crate::services::kite_client::raise_for_status;
use crate::time::{iso_date, now_ist, py_strptime_date};

const USER_AGENT: &str = "portfolio-mac-arm/1.0";
/// httpx's `timeout=30.0`: a limit on connecting and on each read, not on the whole request.
const TIMEOUT: Duration = Duration::from_secs(30);

/// One scheme line of the feed.
#[derive(Debug, Clone, PartialEq)]
pub struct AmfiNav {
    pub nav: f64,
    pub nav_date: NaiveDate,
    pub scheme_name: String,
    pub scheme_code: String,
}

/// `sync_mf_navs`' result, keys in Python's order.
#[derive(Debug, Serialize)]
pub struct AmfiSync {
    pub updated: usize,
    pub missing: Vec<String>,
    pub latest_nav_date: Option<String>,
    pub total_isins_in_feed: usize,
    pub etf_nav_rows_upserted: usize,
    pub etf_missing: Vec<String>,
}

/// The HTTP client of the NAV syncs (AMFI, mfapi.in, finapi): follows redirects (AMFI answers
/// with a 302), 30-second connect and read timeouts.
pub fn http_client() -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(TIMEOUT)
        .read_timeout(TIMEOUT)
        .build()
        .map_err(|error| AppError::Internal(error.to_string()))
}

/// `fetch_navs`: the feed as `{isin: AmfiNav}`. An HTTP error status is httpx's
/// `raise_for_status()` message.
pub async fn fetch_navs(http: &reqwest::Client, url: &str) -> AppResult<HashMap<String, AmfiNav>> {
    let response = http.get(url).send().await.map_err(upstream)?;
    let response = raise_for_status(response).map_err(AppError::Upstream)?;
    let body = response.bytes().await.map_err(upstream)?;
    Ok(parse_navs(&String::from_utf8_lossy(&body)))
}

fn upstream(error: reqwest::Error) -> AppError {
    AppError::Upstream(error.to_string())
}

/// The parsing half of `fetch_navs`. NAV and date are the last two fields of a line (the feed
/// grew from 6 to 8 columns); lines with fewer than 6 fields, a non-numeric NAV or a bad date are
/// skipped; both ISIN columns map to the line, and a later line wins.
pub fn parse_navs(text: &str) -> HashMap<String, AmfiNav> {
    let mut navs = HashMap::new();
    for line in py_splitlines(text) {
        let line = py_strip(line);
        if line.is_empty() || line.starts_with("Scheme Code") {
            continue;
        }
        let parts: Vec<&str> = line.split(';').collect();
        if parts.len() < 6 {
            continue;
        }
        let Some(nav) = py_float(parts[parts.len() - 2]) else {
            continue;
        };
        let Some(nav_date) = py_strptime_date(py_strip(parts[parts.len() - 1]), "%d-%b-%Y") else {
            continue;
        };
        let entry = AmfiNav {
            nav,
            nav_date,
            scheme_name: py_strip(parts[3]).to_string(),
            scheme_code: py_strip(parts[0]).to_string(),
        };
        for isin in [py_strip(parts[1]), py_strip(parts[2])] {
            if !isin.is_empty() && isin != "-" {
                navs.insert(isin.to_string(), entry.clone());
            }
        }
    }
    navs
}

/// Python's `str.splitlines()`.
fn py_splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !matches!(
            c,
            '\n' | '\r'
                | '\x0b'
                | '\x0c'
                | '\x1c'
                | '\x1d'
                | '\x1e'
                | '\u{85}'
                | '\u{2028}'
                | '\u{2029}'
        ) {
            continue;
        }
        lines.push(&text[start..i]);
        start = i + c.len_utf8();
        if c == '\r' && chars.next_if(|(_, next)| *next == '\n').is_some() {
            start += 1;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// Python's `str.strip()`: Unicode whitespace and the separators `\x1c`–`\x1f`.
pub fn py_strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c))
}

/// Python's `x or None` for an optional string column: `None` when missing or empty.
pub fn non_empty(text: Option<&str>) -> Option<&str> {
    text.filter(|t| !t.is_empty())
}

/// `round(float(quantity) * nav - float(total_cost or 0), 6)`.
pub fn unrealised_pnl(quantity: Decimal, total_cost: Option<Decimal>, nav: f64) -> f64 {
    let cost = total_cost.map_or(0.0, to_f64);
    py_round(to_f64(quantity) * nav - cost, 6)
}

/// Writes a NAV to a holding the way Python's ORM does: price, price time (midnight of the NAV
/// date), unrealised P&L, `updated_at`.
pub async fn price_holding(
    conn: &mut sqlx::PgConnection,
    holding_id: i32,
    quantity: Decimal,
    total_cost: Option<Decimal>,
    nav: f64,
    nav_date: NaiveDate,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE holdings SET last_price = $2::numeric, last_price_at = $3, \
         unrealised_pnl = $4::numeric, updated_at = $5 WHERE holdings.id = $1",
    )
    .bind(holding_id)
    .bind(exact_decimal(nav))
    .bind(nav_date.and_time(NaiveTime::MIN))
    .bind(exact_decimal(unrealised_pnl(quantity, total_cost, nav)))
    .bind(now_ist())
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct MfHolding {
    id: i32,
    quantity: Decimal,
    total_cost: Option<Decimal>,
    tradingsymbol: Option<String>,
    isin: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Etf {
    id: i32,
    tradingsymbol: Option<String>,
    isin: Option<String>,
}

/// `f"{tradingsymbol} ({isin or 'no ISIN'})"` (a missing symbol prints as `None`).
fn missing_label(tradingsymbol: Option<&str>, isin: Option<&str>) -> String {
    format!(
        "{} ({})",
        tradingsymbol.unwrap_or("None"),
        non_empty(isin).unwrap_or("no ISIN")
    )
}

/// `sync_mf_navs`: prices every MF holding whose ISIN is in the feed, and upserts the feed's NAV
/// of every ETF ever traded into `nav_history`. One transaction, like Python's single commit.
pub async fn sync_mf_navs(pool: &PgPool, config: &Config) -> AppResult<AmfiSync> {
    let http = http_client()?;
    let navs = fetch_navs(&http, &config.amfi_nav_url).await?;
    let lookup = |isin: Option<&str>| non_empty(isin).and_then(|isin| navs.get(isin));
    let mut tx = pool.begin().await?;

    let holdings: Vec<MfHolding> = sqlx::query_as(
        "SELECT holdings.id, holdings.quantity, holdings.total_cost, instruments.tradingsymbol, \
         instruments.isin FROM holdings JOIN instruments ON holdings.instrument_id = instruments.id \
         WHERE instruments.instrument_type = 'MF'",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut updated = 0;
    let mut missing = Vec::new();
    let mut latest: Option<NaiveDate> = None;
    for holding in &holdings {
        let Some(entry) = lookup(holding.isin.as_deref()) else {
            missing.push(missing_label(
                holding.tradingsymbol.as_deref(),
                holding.isin.as_deref(),
            ));
            continue;
        };
        price_holding(
            &mut tx,
            holding.id,
            holding.quantity,
            holding.total_cost,
            entry.nav,
            entry.nav_date,
        )
        .await?;
        updated += 1;
        if latest.is_none_or(|date| entry.nav_date > date) {
            latest = Some(entry.nav_date);
        }
    }

    let etfs: Vec<Etf> = sqlx::query_as(
        "SELECT instruments.id, instruments.tradingsymbol, instruments.isin FROM instruments \
         WHERE instruments.id IN (SELECT DISTINCT trades.instrument_id FROM trades) \
         AND instruments.instrument_type = 'ETF'",
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut etf_nav_rows_upserted = 0;
    let mut etf_missing = Vec::new();
    for etf in &etfs {
        let Some(entry) = lookup(etf.isin.as_deref()) else {
            etf_missing.push(missing_label(
                etf.tradingsymbol.as_deref(),
                etf.isin.as_deref(),
            ));
            continue;
        };
        sqlx::query(
            "INSERT INTO nav_history (instrument_id, nav_date, nav, created_at) \
             VALUES ($1, $2, $3::numeric, $4) \
             ON CONFLICT (instrument_id, nav_date) DO UPDATE SET nav = excluded.nav",
        )
        .bind(etf.id)
        .bind(entry.nav_date)
        .bind(exact_decimal(entry.nav))
        .bind(now_ist())
        .execute(&mut *tx)
        .await?;
        etf_nav_rows_upserted += 1;
    }
    tx.commit().await?;

    Ok(AmfiSync {
        updated,
        missing,
        latest_nav_date: latest.map(iso_date),
        total_isins_in_feed: navs.len(),
        etf_nav_rows_upserted,
        etf_missing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    #[test]
    fn splitlines_matches_python() {
        // "a\r\nb\rc\nd\x0be\x1cf\u2028g\r\n".splitlines() and "x\n\ny".splitlines()
        assert_eq!(
            py_splitlines("a\r\nb\rc\nd\x0be\x1cf\u{2028}g\r\n"),
            ["a", "b", "c", "d", "e", "f", "g"]
        );
        assert_eq!(py_splitlines("x\n\ny"), ["x", "", "y"]);
        assert_eq!(py_splitlines(""), Vec::<&str>::new());
        assert_eq!(py_splitlines("\n"), [""]);
    }

    #[test]
    fn strip_matches_python() {
        assert_eq!(py_strip(" \t\x1f a b \u{a0}\r"), "a b");
        assert_eq!(py_strip(""), "");
    }

    #[test]
    fn parses_the_real_eight_column_feed() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/mf_nav/navall.txt"
        ))
        .unwrap();
        let navs = parse_navs(&text);
        // len(fetch_navs()) on the same file, served by a mock (gen_mf_nav_expected.py)
        assert_eq!(navs.len(), 19);
        assert_eq!(
            navs["INF247L01AP3"],
            AmfiNav {
                nav: 251.2424,
                nav_date: date(2026, 12, 18),
                scheme_name: "Motilal Oswal Nasdaq 100 ETF".into(),
                scheme_code: "114984".into(),
            }
        );
        assert_eq!(navs["INF846K01WQ6"].scheme_code, "135763");
        assert_eq!(navs["INF846K01WS2"].scheme_code, "135763");
        assert!(!navs.contains_key("-"));
    }

    #[test]
    fn parses_the_edge_feed_like_python() {
        let text = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/mf_nav/navall_edge.txt"
        ))
        .unwrap();
        let navs = parse_navs(&text);
        let mut isins: Vec<&str> = navs.keys().map(String::as_str).collect();
        isins.sort_unstable();
        assert_eq!(
            isins,
            [
                "INF174KA1CK2",
                "INF204KB17I5",
                "INF247L01AP3",
                "INF789F01XX0",
                "INF789F01YN0"
            ]
        );
        let reinvest = &navs["INF789F01YN0"];
        assert_eq!(reinvest.scheme_code, "120716");
        assert_eq!(
            reinvest.scheme_name,
            "UTI Nifty 50 Index Fund - IDCW Reinvestment"
        );
        assert_eq!(reinvest.nav_date, date(2026, 12, 19));
        let last_wins = &navs["INF174KA1CK2"];
        assert_eq!(
            (last_wins.scheme_code.as_str(), last_wins.nav),
            ("120720", 152.4)
        );
        assert_eq!(navs["INF204KB17I5"].scheme_code, "");
        assert_eq!(navs["INF247L01AP3"].nav, 1000.5);
    }

    #[test]
    fn pnl_rounds_like_python() {
        // round(float(Decimal("284.860000")) * 251.2424 - float(Decimal("19999.710000")), 6)
        let quantity = Decimal::new(284_860_000, 6);
        let cost = Decimal::new(19_999_710_000, 6);
        assert_eq!(unrealised_pnl(quantity, Some(cost), 251.2424), 51569.200064);
        assert_eq!(unrealised_pnl(quantity, None, 2.0), 569.72);
    }

    #[test]
    fn missing_labels_match_python() {
        assert_eq!(
            missing_label(Some("GOLDBEES"), Some("INF204KB17I5")),
            "GOLDBEES (INF204KB17I5)"
        );
        assert_eq!(missing_label(None, Some("")), "None (no ISIN)");
    }
}
