//! `app/services/composition.py` and the inline `PATCH /classify-batch` of
//! `app/routers/mf_breakdown.py`: what each fund holds, the category and sector rollups across
//! funds, direct stocks and manual assets, and the manual classification fixes. Python builds
//! these responses as dicts, so they are `serde_json::Value` objects in Python's key order.

use std::collections::{BTreeSet, HashMap};

use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::mf_breakdown::{MF_SCHEME_BREAKDOWN_COLUMNS, MfSchemeBreakdown};
use crate::num::{py_round, to_f64};
use crate::services::allocation::market_value;
use crate::services::holdings_engine::HeldInstrument;
use crate::services::mf_ingest::MF_BREAKDOWN_CHECK_KEY;
use crate::services::nse_industry::{CLASSIFICATION_LEVELS, SECTOR, level_index};
use crate::time::{iso_date, iso_datetime};

/// `_CAT_ORDER`: the category order of every per-category list.
pub const CAT_ORDER: [&str; 13] = [
    "Large Cap",
    "Mid Cap",
    "Small Cap",
    "Unclassified Equity",
    "Equity - Foreign",
    "Equity - Arbitrage",
    "Real Estate Trust",
    "Gold",
    "Silver",
    "Debt",
    "Cash",
    "Derivatives - Leveraged",
    "Other",
];

/// `_NON_EQUITY_SECTORS`.
pub const NON_EQUITY_SECTORS: [&str; 4] =
    ["Fixed Income", "Liquid / Money Market", "Gold", "Silver"];

/// `_EQUITY_CATEGORIES`: categories with genuine equity exposure.
pub const EQUITY_CATEGORIES: [&str; 6] = [
    "Large Cap",
    "Mid Cap",
    "Small Cap",
    "Unclassified Equity",
    "Equity - Foreign",
    "Real Estate Trust",
];

/// `_NON_EQUITY_CATEGORIES`: arbitrage pairs and derivative legs, never in an equity rollup.
pub const NON_EQUITY_CATEGORIES: [&str; 2] = ["Equity - Arbitrage", "Derivatives - Leveraged"];

pub const NON_EQUITY_LABEL: &str = "Non-Equity";

/// `_resolve_level`: the requested taxonomy level's index, `SECTOR` for anything else.
pub fn resolve_level(level: &str) -> usize {
    level_index(level).unwrap_or(SECTOR)
}

/// Python's `text or None` for an optional text column.
fn non_blank(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|t| !t.is_empty())
}

/// One holding row as `_summarize_sectors` reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct SectorRow {
    pub category: String,
    pub sector: Option<String>,
    pub pct: f64,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SectorSummary {
    pub sector: String,
    pub pct: f64,
    pub value: f64,
}

/// `_summarize_sectors`: one fund's rows by sector. Equity rows bucket by their own sector (a
/// blank one is "Unknown"), everything else merges into one Non-Equity bucket that sorts last.
/// Buckets that net to zero or below are dropped.
pub fn summarize_sectors(rows: &[SectorRow]) -> Vec<SectorSummary> {
    let mut totals: IndexMap<String, (f64, f64)> = IndexMap::new();
    for r in rows {
        let sector = if EQUITY_CATEGORIES.contains(&r.category.as_str()) {
            non_blank(&r.sector).unwrap_or("Unknown")
        } else {
            NON_EQUITY_LABEL
        };
        let total = totals.entry(sector.to_string()).or_insert((0.0, 0.0));
        total.0 += r.pct;
        total.1 += r.value;
    }

    let mut summary: Vec<SectorSummary> = totals
        .iter()
        .filter(|(sector, (pct, _))| sector.as_str() != NON_EQUITY_LABEL && *pct > 0.0)
        .map(|(sector, (pct, value))| SectorSummary {
            sector: sector.clone(),
            pct: py_round(*pct, 2),
            value: py_round(*value, 2),
        })
        .collect();
    summary.sort_by(|a, b| {
        b.pct
            .partial_cmp(&a.pct)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    if let Some((pct, value)) = totals.get(NON_EQUITY_LABEL)
        && *pct > 0.0
    {
        summary.push(SectorSummary {
            sector: NON_EQUITY_LABEL.to_string(),
            pct: py_round(*pct, 2),
            value: py_round(*value, 2),
        });
    }
    summary
}

/// `get_unclassified_equity_names`: distinct names in PostgreSQL's collation order.
pub async fn get_unclassified_equity_names(pool: &PgPool) -> AppResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT mf_scheme_breakdown.name FROM mf_scheme_breakdown \
         WHERE mf_scheme_breakdown.category = $1 ORDER BY mf_scheme_breakdown.name",
    )
    .bind("Unclassified Equity")
    .fetch_all(pool)
    .await?)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SchemeListItem {
    pub scheme_isin: String,
    pub name: String,
}

/// `get_available_schemes`: every fund with a stored breakdown, named after its instrument
/// (tradingsymbol, name or ISIN; the last instrument with that ISIN wins), sorted by that name.
pub async fn get_available_schemes(pool: &PgPool) -> AppResult<Vec<SchemeListItem>> {
    let scheme_isins: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT mf_scheme_breakdown.scheme_isin FROM mf_scheme_breakdown",
    )
    .fetch_all(pool)
    .await?;
    if scheme_isins.is_empty() {
        return Ok(Vec::new());
    }

    let mut query = sqlx::QueryBuilder::new(
        "SELECT instruments.isin, instruments.tradingsymbol, instruments.name FROM instruments \
         WHERE instruments.isin IN (",
    );
    let mut list = query.separated(", ");
    for isin in &scheme_isins {
        list.push_bind(isin);
    }
    list.push_unseparated(")");
    let instruments: Vec<(Option<String>, Option<String>, Option<String>)> =
        query.build_query_as().fetch_all(pool).await?;
    let mut isin_to_name: HashMap<Option<String>, String> = HashMap::new();
    for (isin, tradingsymbol, name) in instruments {
        let label = non_blank(&tradingsymbol)
            .or(non_blank(&name))
            .map(str::to_string)
            .or_else(|| isin.clone())
            .unwrap_or_default();
        isin_to_name.insert(isin, label);
    }

    let mut result: Vec<SchemeListItem> = scheme_isins
        .into_iter()
        .map(|isin| {
            let name = isin_to_name
                .get(&Some(isin.clone()))
                .cloned()
                .unwrap_or_else(|| isin.clone());
            SchemeListItem {
                scheme_isin: isin,
                name,
            }
        })
        .collect();
    result.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(result)
}

/// The holding row joined to its instrument, as `select(Holding, Instrument).join(...)` reads it.
const HELD_INSTRUMENT_SELECT: &str = "SELECT instruments.id, instruments.tradingsymbol, \
     instruments.instrument_type, instruments.isin, instruments.name, holdings.quantity, \
     holdings.average_price, holdings.total_cost, holdings.last_price, holdings.last_price_at \
     FROM holdings JOIN instruments ON holdings.instrument_id = instruments.id";

/// `json.loads(value)` of the stored last-check record: a dict, or `{}` when absent or empty.
async fn last_check(pool: &PgPool) -> AppResult<Map<String, Value>> {
    let stored: Option<Option<String>> = sqlx::query_scalar(
        "SELECT app_config.value_json FROM app_config WHERE app_config.key = $1",
    )
    .bind(MF_BREAKDOWN_CHECK_KEY)
    .fetch_optional(pool)
    .await?;
    let Some(text) = stored.flatten().filter(|t| !t.is_empty()) else {
        return Ok(Map::new());
    };
    match serde_json::from_str(&text) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(other) => Err(AppError::Internal(format!(
            "'{}' object has no attribute 'get'",
            crate::services::kite_client::type_name(&other)
        ))),
        Err(err) => Err(AppError::Internal(err.to_string())),
    }
}

/// `get_scheme_breakdown`: one fund's holdings (largest first) valued at the fund's market
/// value, its category and sector summaries, and the disclosure freshness record.
pub async fn get_scheme_breakdown(pool: &PgPool, scheme_isin: &str) -> AppResult<Value> {
    let rows: Vec<MfSchemeBreakdown> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {MF_SCHEME_BREAKDOWN_COLUMNS} FROM mf_scheme_breakdown \
         WHERE mf_scheme_breakdown.scheme_isin = $1 \
         ORDER BY mf_scheme_breakdown.holdings_pct DESC"
    )))
    .bind(scheme_isin)
    .fetch_all(pool)
    .await?;

    let check = last_check(pool).await?;
    let freshness = |out: &mut Map<String, Value>| {
        for (key, field) in [
            ("last_checked_at", "checked_at"),
            ("server_latest_filing", "server_latest_filing"),
            (
                "server_latest_portfolio_count",
                "server_latest_portfolio_count",
            ),
        ] {
            out.insert(key.into(), check.get(field).cloned().unwrap_or(Value::Null));
        }
    };

    if rows.is_empty() {
        let mut out = Map::new();
        out.insert("holdings".into(), json!([]));
        out.insert("category_summary".into(), json!([]));
        out.insert("sector_summary".into(), json!([]));
        out.insert("as_of".into(), Value::Null);
        out.insert("fetched_at".into(), Value::Null);
        freshness(&mut out);
        return Ok(Value::Object(out));
    }

    let holding: Option<HeldInstrument> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{HELD_INSTRUMENT_SELECT} WHERE instruments.isin = $1"
    )))
    .bind(scheme_isin)
    .fetch_optional(pool)
    .await?;
    let fund_value = holding.as_ref().map_or(0.0, market_value);

    let mut holdings = Vec::new();
    let mut cat_value_totals: HashMap<&str, f64> = HashMap::new();
    let mut cat_pct_totals: HashMap<&str, f64> = HashMap::new();
    let mut sector_rows = Vec::new();
    for r in &rows {
        let pct = to_f64(r.holdings_pct);
        let value = py_round(fund_value * (pct / 100.0), 2);
        holdings.push(json!({
            "name": r.name,
            "type": r.holding_type,
            "category": r.category,
            "macro_sector": r.macro_sector,
            "sector": r.sector,
            "industry": r.industry,
            "basic_industry": r.basic_industry,
            "pct": py_round(pct, 4),
            "value": value,
        }));
        *cat_value_totals.entry(&r.category).or_insert(0.0) += value;
        *cat_pct_totals.entry(&r.category).or_insert(0.0) += pct;
        sector_rows.push(SectorRow {
            category: r.category.clone(),
            sector: r.sector.clone(),
            pct,
            value,
        });
    }

    let mut category_summary = Vec::new();
    for cat in CAT_ORDER {
        let pct_total = cat_pct_totals.get(cat).copied().unwrap_or(0.0);
        if pct_total > 0.0 {
            category_summary.push(json!({
                "category": cat,
                "pct": py_round(pct_total, 2),
                "value": py_round(cat_value_totals.get(cat).copied().unwrap_or(0.0), 2),
            }));
        }
    }

    let as_of = rows[0].as_of;
    let fetched_at = if rows.len() == 1 {
        rows[0].updated_at
    } else if rows.iter().any(|r| r.updated_at.is_none()) {
        return Err(AppError::Internal(
            "'>' not supported between instances of 'NoneType' and 'datetime.datetime'".into(),
        ));
    } else {
        rows.iter().filter_map(|r| r.updated_at).max()
    };

    let mut out = Map::new();
    out.insert("holdings".into(), Value::Array(holdings));
    out.insert("category_summary".into(), Value::Array(category_summary));
    out.insert(
        "sector_summary".into(),
        serde_json::to_value(summarize_sectors(&sector_rows)).expect("plain struct"),
    );
    out.insert("as_of".into(), json!(as_of.map(iso_date)));
    out.insert("fetched_at".into(), json!(fetched_at.map(iso_datetime)));
    freshness(&mut out);
    Ok(Value::Object(out))
}

/// `get_sector_list`: every non-blank value at a level, from the breakdown rows and the classified
/// NSE rows, without "Unknown", in code-point order.
pub async fn get_sector_list(pool: &PgPool, level: &str) -> AppResult<Vec<String>> {
    let column = CLASSIFICATION_LEVELS[resolve_level(level)];
    let breakdown: Vec<Option<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT mf_scheme_breakdown.{column} FROM mf_scheme_breakdown \
         WHERE mf_scheme_breakdown.{column} IS NOT NULL"
    )))
    .fetch_all(pool)
    .await?;
    let nse: Vec<Option<String>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT nse_industry_classification.{column} FROM nse_industry_classification \
         WHERE nse_industry_classification.{column} IS NOT NULL \
         AND nse_industry_classification.status = $1"
    )))
    .bind(crate::services::nse_industry::STATUS_CLASSIFIED)
    .fetch_all(pool)
    .await?;
    let values: BTreeSet<String> = breakdown
        .into_iter()
        .chain(nse)
        .flatten()
        .filter(|v| !v.is_empty() && v != "Unknown")
        .collect();
    Ok(values.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(category: &str, sector: Option<&str>, pct: f64) -> SectorRow {
        SectorRow {
            category: category.into(),
            sector: sector.map(str::to_string),
            pct,
            value: pct * 100.0,
        }
    }

    fn summary(sector: &str, pct: f64, value: f64) -> SectorSummary {
        SectorSummary {
            sector: sector.into(),
            pct,
            value,
        }
    }

    #[test]
    fn groups_equity_rows_by_sector_across_market_caps() {
        let out = summarize_sectors(&[
            row("Large Cap", Some("Financial Services"), 10.0),
            row("Mid Cap", Some("Financial Services"), 5.0),
            row("Small Cap", Some("Healthcare"), 3.0),
        ]);
        assert_eq!(
            out,
            [
                summary("Financial Services", 15.0, 1500.0),
                summary("Healthcare", 3.0, 300.0)
            ]
        );
    }

    #[test]
    fn null_sector_becomes_unknown() {
        let out = summarize_sectors(&[
            row("Small Cap", None, 4.0),
            row("Unclassified Equity", None, 1.0),
        ]);
        assert_eq!(out, [summary("Unknown", 5.0, 500.0)]);
    }

    #[test]
    fn real_estate_trust_stays_a_real_sector() {
        let out = summarize_sectors(&[row("Real Estate Trust", Some("Real Estate Trust"), 4.21)]);
        assert_eq!(out, [summary("Real Estate Trust", 4.21, 421.0)]);
    }

    #[test]
    fn sorted_by_pct_descending() {
        let out = summarize_sectors(&[
            row("Large Cap", Some("Healthcare"), 2.0),
            row("Large Cap", Some("Financial Services"), 9.0),
            row("Large Cap", Some("Power"), 5.0),
        ]);
        let sectors: Vec<&str> = out.iter().map(|s| s.sector.as_str()).collect();
        assert_eq!(sectors, ["Financial Services", "Power", "Healthcare"]);
    }

    #[test]
    fn non_equity_categories_merge() {
        for category in ["Debt", "Cash", "Gold", "Silver", "Other"] {
            let out = summarize_sectors(&[row(category, Some("Fixed Income"), 20.0)]);
            assert_eq!(out, [summary(NON_EQUITY_LABEL, 20.0, 2000.0)], "{category}");
        }
    }

    #[test]
    fn arbitrage_and_derivatives_merge_into_non_equity() {
        let out = summarize_sectors(&[
            row("Equity - Arbitrage", Some("Financial Services"), 73.64),
            row("Derivatives - Leveraged", Some("Financial Services"), -0.14),
            row("Debt", Some("Fixed Income"), 25.95),
            row("Large Cap", Some("Financial Services"), 0.41),
        ]);
        assert_eq!(
            out,
            [
                summary("Financial Services", 0.41, 41.0),
                summary(NON_EQUITY_LABEL, 99.45, 9945.0)
            ]
        );
    }

    #[test]
    fn non_equity_always_sorts_last_even_when_largest() {
        let out = summarize_sectors(&[
            row("Debt", Some("Fixed Income"), 80.0),
            row("Large Cap", Some("Healthcare"), 20.0),
        ]);
        let sectors: Vec<&str> = out.iter().map(|s| s.sector.as_str()).collect();
        assert_eq!(sectors, ["Healthcare", NON_EQUITY_LABEL]);
    }

    #[test]
    fn gold_etf_is_entirely_non_equity() {
        let out = summarize_sectors(&[row("Gold", Some("Gold"), 100.0)]);
        assert_eq!(out, [summary(NON_EQUITY_LABEL, 100.0, 10000.0)]);
    }

    #[test]
    fn non_equity_categories_are_exactly_the_two_and_not_equity() {
        assert_eq!(
            NON_EQUITY_CATEGORIES,
            ["Equity - Arbitrage", "Derivatives - Leveraged"]
        );
        assert!(
            NON_EQUITY_CATEGORIES
                .iter()
                .all(|c| !EQUITY_CATEGORIES.contains(c))
        );
    }

    #[test]
    fn empty_input() {
        assert_eq!(summarize_sectors(&[]), []);
    }

    #[test]
    fn zero_and_negative_buckets_dropped() {
        let out = summarize_sectors(&[
            row("Large Cap", Some("Financial Services"), 10.0),
            row("Large Cap", Some("Textiles"), 0.0),
            row("Mid Cap", Some("Chemicals"), -1.0),
        ]);
        assert_eq!(out, [summary("Financial Services", 10.0, 1000.0)]);
    }

    #[test]
    fn net_negative_non_equity_bucket_dropped() {
        let out = summarize_sectors(&[
            row("Large Cap", Some("Power"), 100.0),
            row("Derivatives - Leveraged", Some("Power"), -0.5),
        ]);
        assert_eq!(out, [summary("Power", 100.0, 10000.0)]);
    }

    #[test]
    fn resolve_level_keeps_each_level_and_falls_back_to_sector() {
        for (i, level) in CLASSIFICATION_LEVELS.iter().enumerate() {
            assert_eq!(resolve_level(level), i);
        }
        assert_eq!(resolve_level("nonsense"), SECTOR);
        assert_eq!(resolve_level(""), SECTOR);
    }
}
