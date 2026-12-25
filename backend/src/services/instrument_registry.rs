//! Instrument lookup/creation for imported trades, ported from `app/services/instrument_registry.py`.

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;
use sqlx::PgConnection;

use crate::error::AppResult;
use crate::time::now_ist;

/// Instrument renames: an old Kite symbol maps to the current one (upper-cased key).
pub const SYMBOL_ALIASES: &[(&str, &str)] = &[("ZOMATO", "ETERNAL")];

/// Kite symbols for Indian govt bonds / T-bills, which carry no ISIN in tradebooks.
static BOND_SYMBOL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(SGB|\d{2,4}(GS|D|GOI))|(?:GOI|-GB|-GS)$").unwrap());
/// Coupon + letters + maturity year + optional suffix (734GOI2064, 734GS2064-GS).
static GSEC_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{2,4})[A-Z]+(\d{4})(?:-[A-Z]+)?$").unwrap());
/// SGB + 3-letter month + 2-digit year.
static SGB_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(SGB[A-Z]{3}\d{2})").unwrap());

/// SQLAlchemy's `scalar_one_or_none()` found more than one instrument for a symbol + exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultipleRowsFound;

impl fmt::Display for MultipleRowsFound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Multiple rows were found when one or none was required")
    }
}

fn is_bond_symbol(symbol: &str) -> bool {
    BOND_SYMBOL_RE.is_match(&symbol.to_uppercase())
}

/// SQL `ILIKE` pattern for the bond-dedup lookup; `None` for symbols unique per security.
fn bond_like_pattern(symbol: &str) -> Option<String> {
    let sym = symbol.to_uppercase();
    if let Some(m) = GSEC_RE.captures(&sym) {
        return Some(format!("{}%{}", &m[1], &m[2]));
    }
    SGB_RE.captures(&sym).map(|m| format!("{}%", &m[1]))
}

/// `infer_instrument_type`. `None` and `""` both mean "absent", as Python's truthiness does.
pub fn infer_instrument_type(
    segment: Option<&str>,
    series: Option<&str>,
    isin: Option<&str>,
    symbol: Option<&str>,
) -> &'static str {
    if segment == Some("MF") {
        return "MF";
    }
    if matches!(series, Some("BE" | "GB" | "GS")) || segment == Some("BOND") {
        return "BOND";
    }
    if isin.is_some_and(|i| i.starts_with("INF")) && segment == Some("EQ") {
        return "ETF";
    }
    if symbol.is_some_and(|s| !s.is_empty() && is_bond_symbol(s)) {
        return "BOND";
    }
    "STOCK"
}

/// The instrument with this ISIN, else the one bond matching the symbol's canonical pattern,
/// else the one with this symbol on this exchange (or the only one with this symbol when no
/// exchange is known); creates it when none matches. A matched instrument without an ISIN
/// adopts the incoming one. Returns the instrument id.
pub async fn find_or_create(
    conn: &mut PgConnection,
    isin: Option<&str>,
    tradingsymbol: Option<&str>,
    exchange: Option<&str>,
    instrument_type: &str,
    name: Option<&str>,
) -> AppResult<Result<i32, MultipleRowsFound>> {
    let isin = isin.filter(|i| !i.is_empty());
    let exchange = exchange.filter(|e| !e.is_empty());
    let tradingsymbol: Option<String> = tradingsymbol.map(|s| {
        if s.is_empty() {
            return s.to_string();
        }
        let upper = s.to_uppercase();
        SYMBOL_ALIASES
            .iter()
            .find(|(old, _)| *old == upper)
            .map_or_else(|| s.to_string(), |(_, new)| (*new).to_string())
    });
    let symbol = tradingsymbol.as_deref().filter(|s| !s.is_empty());

    if let Some(isin) = isin {
        let found: Option<(i32,)> = sqlx::query_as("SELECT id FROM instruments WHERE isin = $1")
            .bind(isin)
            .fetch_optional(&mut *conn)
            .await?;
        if let Some((id,)) = found {
            return Ok(Ok(id));
        }
    }

    if instrument_type == "BOND"
        && let Some(pattern) = symbol.and_then(bond_like_pattern)
    {
        let candidates: Vec<(i32, Option<String>)> = sqlx::query_as(
            "SELECT id, isin FROM instruments \
             WHERE instrument_type = 'BOND' AND tradingsymbol ILIKE $1",
        )
        .bind(pattern)
        .fetch_all(&mut *conn)
        .await?;
        if let [(id, existing)] = candidates.as_slice() {
            adopt(conn, *id, existing.as_deref(), isin).await?;
            return Ok(Ok(*id));
        }
    }

    if let (Some(symbol), Some(exchange)) = (symbol, exchange) {
        let found: Vec<(i32, Option<String>)> = sqlx::query_as(
            "SELECT id, isin FROM instruments WHERE tradingsymbol = $1 AND exchange = $2",
        )
        .bind(symbol)
        .bind(exchange)
        .fetch_all(&mut *conn)
        .await?;
        match found.as_slice() {
            [] => {}
            [(id, existing)] => {
                adopt(conn, *id, existing.as_deref(), isin).await?;
                return Ok(Ok(*id));
            }
            _ => return Ok(Err(MultipleRowsFound)),
        }
    }

    if let (Some(symbol), None) = (symbol, exchange) {
        let candidates: Vec<(i32, Option<String>)> =
            sqlx::query_as("SELECT id, isin FROM instruments WHERE tradingsymbol = $1")
                .bind(symbol)
                .fetch_all(&mut *conn)
                .await?;
        if let [(id, existing)] = candidates.as_slice() {
            adopt(conn, *id, existing.as_deref(), isin).await?;
            return Ok(Ok(*id));
        }
    }

    let now = now_ist();
    let name = name
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .or_else(|| tradingsymbol.clone());
    let (id,): (i32,) = sqlx::query_as(
        "INSERT INTO instruments (isin, tradingsymbol, exchange, instrument_type, name, \
         created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $6) RETURNING id",
    )
    .bind(isin)
    .bind(&tradingsymbol)
    .bind(exchange)
    .bind(instrument_type)
    .bind(name)
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    Ok(Ok(id))
}

/// `_adopt`: backfill an ISIN learned from the incoming row onto a matched instrument.
async fn adopt(
    conn: &mut PgConnection,
    id: i32,
    existing: Option<&str>,
    isin: Option<&str>,
) -> AppResult<()> {
    if let Some(isin) = isin
        && existing.is_none_or(str::is_empty)
    {
        sqlx::query("UPDATE instruments SET isin = $2, updated_at = $3 WHERE id = $1")
            .bind(id)
            .bind(isin)
            .bind(now_ist())
            .execute(conn)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected values from app/services/instrument_registry.py.

    #[test]
    fn bond_symbols_are_detected() {
        for (symbol, expected) in [
            ("SGBAUG29", true),
            ("sgbfeb32iv-gb", true),
            ("734GS2064-GS", true),
            ("706GS2028", true),
            ("182D301123", true),
            ("734GOI2064", true),
            ("XYZGOI", true),
            ("ABC-GB", true),
            ("RELIANCE", false),
            ("12ABC", false),
            ("1GS2030", false),
            ("SG", false),
        ] {
            assert_eq!(is_bond_symbol(symbol), expected, "{symbol}");
        }
    }

    #[test]
    fn bond_like_patterns() {
        for (symbol, expected) in [
            ("734GOI2064", Some("734%2064")),
            ("734gs2064-gs", Some("734%2064")),
            ("706GS2028", Some("706%2028")),
            ("SGBFEB32IV-GB", Some("SGBFEB32%")),
            ("SGBAUG29", Some("SGBAUG29%")),
            ("182D301123", None),
            ("RELIANCE", None),
        ] {
            assert_eq!(bond_like_pattern(symbol).as_deref(), expected, "{symbol}");
        }
    }

    #[test]
    fn instrument_type_inference_follows_python_order() {
        let cases = [
            (
                (Some("MF"), Some("GB"), Some("INF1"), Some("SGBAUG29")),
                "MF",
            ),
            ((Some("EQ"), Some("GB"), None, Some("X")), "BOND"),
            ((Some("EQ"), Some("BE"), None, Some("X")), "BOND"),
            ((Some("BOND"), None, None, None), "BOND"),
            (
                (
                    Some("EQ"),
                    Some("EQ"),
                    Some("INF204KB17I5"),
                    Some("GOLDBEES"),
                ),
                "ETF",
            ),
            (
                (Some("BSE"), Some(""), Some("INF204KB17I5"), Some("X")),
                "STOCK",
            ),
            ((Some("EQ"), Some("EQ"), None, Some("734GS2064-GS")), "BOND"),
            (
                (
                    Some("EQ"),
                    Some("EQ"),
                    Some("INE002A01018"),
                    Some("RELIANCE"),
                ),
                "STOCK",
            ),
            ((None, None, None, Some("")), "STOCK"),
        ];
        for ((segment, series, isin, symbol), expected) in cases {
            assert_eq!(
                infer_instrument_type(segment, series, isin, symbol),
                expected,
                "{segment:?} {series:?} {isin:?} {symbol:?}"
            );
        }
    }

    #[test]
    fn multiple_rows_message_matches_sqlalchemy() {
        assert_eq!(
            MultipleRowsFound.to_string(),
            "Multiple rows were found when one or none was required"
        );
    }
}
