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
use crate::num::{py_round, py_sum, to_f64};
use crate::pyjson::{no_attribute, py_get, py_iter};
use crate::services::allocation::{
    classify_stock_instrument, load_cap_lookups, load_portfolio_holdings, market_value,
};
use crate::services::amfi_nav::py_strip;
use crate::services::holdings_engine::HeldInstrument;
use crate::services::kite_client::truthy;
use crate::services::manual_assets::get_manual_assets_summary;
use crate::services::mf_ingest::{
    COMMODITY_ETF_CATEGORY, MF_BREAKDOWN_CHECK_KEY, SGB_RE, load_level_overrides, lookup,
    normalize_company_name,
};
use crate::services::nse_industry::{
    CLASSIFICATION_LEVELS, Levels, SECTOR, cascade_levels, level_index, load_classification_lookup,
    load_taxonomy_parents,
};
use crate::time::{iso_date, iso_datetime, now_ist};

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

/// One contributor to a category or sector: the source dict as Python builds it, and its
/// (rounded) contribution, which the sort and the total read back.
struct Source {
    fields: Map<String, Value>,
    contribution: f64,
}

impl Source {
    /// A direct holding or manual asset: `{name, source_type, fund_pct, contribution}`.
    fn direct(name: &str, source_type: &str, fund_pct: f64, contribution: f64) -> Self {
        let contribution = py_round(contribution, 2);
        let mut fields = Map::new();
        fields.insert("name".into(), json!(name));
        fields.insert("source_type".into(), json!(source_type));
        fields.insert("fund_pct".into(), json!(fund_pct));
        fields.insert("contribution".into(), json!(contribution));
        Self {
            fields,
            contribution,
        }
    }

    /// A fund's share: `{name, isin, source_type, fund_pct, contribution, fund_value}`.
    fn fund(name: &str, isin: &str, pct: f64, contribution: f64, fund_value: f64) -> Self {
        let contribution = py_round(contribution, 2);
        let mut fields = Map::new();
        fields.insert("name".into(), json!(name));
        fields.insert("isin".into(), json!(isin));
        fields.insert("source_type".into(), json!("fund"));
        fields.insert("fund_pct".into(), json!(py_round(pct, 2)));
        fields.insert("contribution".into(), json!(contribution));
        fields.insert("fund_value".into(), json!(py_round(fund_value, 2)));
        Self {
            fields,
            contribution,
        }
    }
}

/// `composition` (`setdefault(key, []).append(entry)`): sources per key, first-seen order.
type Composition = IndexMap<String, Vec<Source>>;

fn add(composition: &mut Composition, key: &str, source: Source) {
    match composition.get_mut(key) {
        Some(sources) => sources.push(source),
        None => {
            composition.insert(key.to_string(), vec![source]);
        }
    }
}

/// Sorts one key's sources by contribution (largest first, stable), totals them and adds each
/// source's `share_pct` (the int `0` when the total is zero), as `{<key_name>, total, sources}`.
fn finish(key_name: &str, key: &str, mut sources: Vec<Source>) -> Value {
    sources.sort_by(|a, b| {
        b.contribution
            .partial_cmp(&a.contribution)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let total = py_sum(sources.iter().map(|s| s.contribution));
    let sources: Vec<Value> = sources
        .into_iter()
        .map(|s| {
            let mut fields = s.fields;
            let share = if total != 0.0 {
                json!(py_round(s.contribution / total * 100.0, 1))
            } else {
                json!(0)
            };
            fields.insert("share_pct".into(), share);
            Value::Object(fields)
        })
        .collect();
    let mut out = Map::new();
    out.insert(key_name.into(), json!(key));
    out.insert("total".into(), json!(py_round(total, 2)));
    out.insert("sources".into(), Value::Array(sources));
    Value::Object(out)
}

/// `i.name or i.tradingsymbol or <fallback>`.
fn display_name<'a>(h: &'a HeldInstrument, fallback: &'a str) -> &'a str {
    non_blank(&h.name)
        .or(non_blank(&h.tradingsymbol))
        .unwrap_or(fallback)
}

/// The held MF/ETF funds (truthy ISIN): commodity ETFs become whole-value `etf` sources under
/// their metal; every other fund's value and name are returned by ISIN (last holding wins, at the
/// first one's position).
fn split_funds(
    holdings: &[HeldInstrument],
    composition: &mut Composition,
) -> IndexMap<String, (f64, String)> {
    let mut fund_values = IndexMap::new();
    for h in holdings {
        let Some(isin) = non_blank(&h.isin) else {
            continue;
        };
        if h.instrument_type != "MF" && h.instrument_type != "ETF" {
            continue;
        }
        let value = market_value(h);
        let name = display_name(h, isin);
        match lookup(&COMMODITY_ETF_CATEGORY, isin) {
            Some(cat) => add(composition, cat, Source::direct(name, "etf", 100.0, value)),
            None => {
                fund_values.insert(isin.to_string(), (value, name.to_string()));
            }
        }
    }
    fund_values
}

/// `SELECT … FROM mf_scheme_breakdown WHERE scheme_isin IN (…)` plus an optional extra filter.
async fn breakdown_rows(
    pool: &PgPool,
    isins: impl Iterator<Item = &String>,
    filter: &str,
) -> AppResult<Vec<MfSchemeBreakdown>> {
    let mut query = sqlx::QueryBuilder::new(format!(
        "SELECT {MF_SCHEME_BREAKDOWN_COLUMNS} FROM mf_scheme_breakdown \
         WHERE mf_scheme_breakdown.scheme_isin IN ("
    ));
    let mut list = query.separated(", ");
    for isin in isins {
        list.push_bind(isin.clone());
    }
    list.push_unseparated(")");
    query.push(filter);
    Ok(query.build_query_as().fetch_all(pool).await?)
}

/// `NOT IN` both non-equity categories, as SQLAlchemy's `~category.in_(_NON_EQUITY_CATEGORIES)`.
const EQUITY_ONLY_FILTER: &str = " AND (mf_scheme_breakdown.category NOT IN \
     ('Equity - Arbitrage', 'Derivatives - Leveraged'))";

/// Every fund's share of each key: holding percentages summed per (fund, key) in row order, as
/// `fund` sources where the contribution (`value * pct / 100`) is positive.
fn add_fund_shares(
    composition: &mut Composition,
    fund_values: &IndexMap<String, (f64, String)>,
    rows: &[MfSchemeBreakdown],
    key_of: impl Fn(&MfSchemeBreakdown) -> String,
) {
    let mut shares: IndexMap<(String, String), f64> = IndexMap::new();
    for row in rows {
        *shares
            .entry((row.scheme_isin.clone(), key_of(row)))
            .or_insert(0.0) += to_f64(row.holdings_pct);
    }
    for ((isin, key), pct) in shares {
        let (fund_value, fund_name) = &fund_values[&isin];
        let contribution = fund_value * pct / 100.0;
        if contribution <= 0.0 {
            continue;
        }
        add(
            composition,
            &key,
            Source::fund(fund_name, &isin, pct, contribution, *fund_value),
        );
    }
}

/// `get_category_composition`: every allocation category's sources — fund shares, commodity ETFs,
/// direct stocks by AMFI cap, bonds (SGBs as Gold), FD, PPF, NPS (75% Large Cap, 25% Debt), cash
/// and foreign equity — in `_CAT_ORDER`.
pub async fn get_category_composition(pool: &PgPool) -> AppResult<Vec<Value>> {
    let holdings = load_portfolio_holdings(pool).await?;
    let lookups = load_cap_lookups(pool).await?;
    let mut composition = Composition::new();

    let fund_values = split_funds(&holdings, &mut composition);
    if !fund_values.is_empty() {
        let rows = breakdown_rows(pool, fund_values.keys(), "").await?;
        add_fund_shares(&mut composition, &fund_values, &rows, |row| {
            row.category.clone()
        });
    }

    for h in holdings.iter().filter(|h| h.instrument_type == "STOCK") {
        let value = market_value(h);
        if value <= 0.0 {
            continue;
        }
        let cat = classify_stock_instrument(
            h.isin.as_deref(),
            h.name.as_deref(),
            h.tradingsymbol.as_deref(),
            &lookups,
        )?;
        let source = Source::direct(display_name(h, "Unknown"), "stock", 100.0, value);
        add(&mut composition, &cat, source);
    }

    for h in holdings.iter().filter(|h| h.instrument_type == "BOND") {
        let value = market_value(h);
        if value <= 0.0 {
            continue;
        }
        match non_blank(&h.tradingsymbol) {
            Some(symbol) if SGB_RE.is_match(symbol) => {
                add(
                    &mut composition,
                    "Gold",
                    Source::direct(symbol, "bond", 100.0, value),
                );
            }
            symbol => {
                let name = symbol.or(non_blank(&h.name)).unwrap_or("Govt Bond");
                add(
                    &mut composition,
                    "Debt",
                    Source::direct(name, "bond", 100.0, value),
                );
            }
        }
    }

    let manual = get_manual_assets_summary(pool).await?;
    if manual.total_fd > 0.0 {
        let source = Source::direct("Fixed Deposits", "manual", 100.0, manual.total_fd);
        add(&mut composition, "Debt", source);
    }
    if manual.total_ppf > 0.0 {
        add(
            &mut composition,
            "Debt",
            Source::direct("PPF", "manual", 100.0, manual.total_ppf),
        );
    }
    if let Some(nps) = &manual.nps
        && nps.current_value > 0.0
    {
        let equity = Source::direct(
            "NPS (equity portion)",
            "manual",
            75.0,
            nps.current_value * 0.75,
        );
        add(&mut composition, "Large Cap", equity);
        let debt = Source::direct(
            "NPS (debt portion)",
            "manual",
            25.0,
            nps.current_value * 0.25,
        );
        add(&mut composition, "Debt", debt);
    }
    if manual.total_cash > 0.0 {
        let source = Source::direct("Savings / Cash", "manual", 100.0, manual.total_cash);
        add(&mut composition, "Cash", source);
    }
    for fe in &manual.foreign_equities {
        if fe.value_inr > 0.0 {
            let source = Source::direct(&fe.label, "manual", 100.0, fe.value_inr);
            add(&mut composition, "Equity - Foreign", source);
        }
    }

    let mut out = Vec::new();
    for cat in CAT_ORDER {
        if let Some(sources) = composition.shift_remove(cat) {
            out.push(finish("category", cat, sources));
        }
    }
    Ok(out)
}

/// A direct stock's value at `level`: NSE's classification by ISIN, else the manual override for
/// its normalised name.
fn stock_level(
    h: &HeldInstrument,
    name: &str,
    level: usize,
    nse: &HashMap<String, crate::services::nse_industry::Levels>,
    overrides: &HashMap<String, crate::services::nse_industry::Levels>,
) -> Option<String> {
    let from_nse = nse
        .get(h.isin.as_deref().unwrap_or(""))
        .and_then(|levels| levels[level].clone())
        .filter(|v| !v.is_empty());
    from_nse.or_else(|| {
        overrides
            .get(&normalize_company_name(name))
            .and_then(|levels| levels[level].clone())
    })
}

/// `get_sector_composition(equity_only=True)`, the only form the route uses: each value at
/// `level` with its fund shares (non-equity categories excluded) and direct stocks, largest total
/// first; commodity ETFs and the non-equity sectors are dropped.
pub async fn get_sector_composition(pool: &PgPool, level: &str) -> AppResult<Vec<Value>> {
    let level = resolve_level(level);
    let holdings = load_portfolio_holdings(pool).await?;
    let mut conn = pool.acquire().await?;
    let nse = load_classification_lookup(&mut conn).await?;
    let mut composition = Composition::new();

    let fund_values = split_funds(&holdings, &mut composition);
    if !fund_values.is_empty() {
        let rows = breakdown_rows(pool, fund_values.keys(), EQUITY_ONLY_FILTER).await?;
        add_fund_shares(&mut composition, &fund_values, &rows, |row| {
            non_blank(&row.levels()[level])
                .unwrap_or("Unknown")
                .to_string()
        });
    }

    let overrides = load_level_overrides(&mut conn).await?;
    for h in holdings.iter().filter(|h| h.instrument_type == "STOCK") {
        let value = market_value(h);
        if value <= 0.0 {
            continue;
        }
        let name = display_name(h, "Unknown");
        let sector = stock_level(h, name, level, &nse, &overrides);
        let sector = non_blank(&sector).unwrap_or("Unknown").to_string();
        add(
            &mut composition,
            &sector,
            Source::direct(name, "stock", 100.0, value),
        );
    }

    let mut keyed: Vec<(String, Vec<Source>, f64)> = composition
        .into_iter()
        .map(|(sector, sources)| {
            let key = py_sum(sources.iter().map(|s| s.contribution));
            (sector, sources, key)
        })
        .collect();
    keyed.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    Ok(keyed
        .into_iter()
        .filter(|(sector, _, _)| !NON_EQUITY_SECTORS.contains(&sector.as_str()))
        .map(|(sector, sources, _)| finish("sector", &sector, sources))
        .collect())
}

/// `get_sector_stock_breakdown`: each value at `level` with the underlying companies (by
/// normalised name, across funds and direct stocks), largest first. Non-equity categories and
/// sectors are left out.
pub async fn get_sector_stock_breakdown(pool: &PgPool, level: &str) -> AppResult<Vec<Value>> {
    let level = resolve_level(level);
    let funds: Vec<HeldInstrument> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{HELD_INSTRUMENT_SELECT} WHERE instruments.instrument_type IN ($1, $2) \
         AND instruments.isin IS NOT NULL"
    )))
    .bind("MF")
    .bind("ETF")
    .fetch_all(pool)
    .await?;
    let mut fund_values: IndexMap<String, f64> = IndexMap::new();
    for h in &funds {
        let value = market_value(h);
        if value > 0.0
            && let Some(isin) = &h.isin
        {
            fund_values.insert(isin.clone(), value);
        }
    }

    let mut sector_stocks: IndexMap<String, IndexMap<String, f64>> = IndexMap::new();
    let mut names: HashMap<String, String> = HashMap::new();
    let amfi: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT amfi_market_cap.company_name, amfi_market_cap.name_normalized \
         FROM amfi_market_cap",
    )
    .fetch_all(pool)
    .await?;
    for (company_name, name_normalized) in amfi {
        if let Some(key) = name_normalized {
            names.insert(key, company_name);
        }
    }

    if !fund_values.is_empty() {
        let filter = format!(
            "{EQUITY_ONLY_FILTER} AND (mf_scheme_breakdown.sector IS NULL OR \
             (mf_scheme_breakdown.sector NOT IN ('Fixed Income', 'Liquid / Money Market', \
             'Gold', 'Silver')))"
        );
        let rows = breakdown_rows(pool, fund_values.keys(), &filter).await?;
        for row in &rows {
            let contribution = fund_values[&row.scheme_isin] * to_f64(row.holdings_pct) / 100.0;
            if contribution <= 0.0 {
                continue;
            }
            let sector = non_blank(&row.levels()[level])
                .unwrap_or("Unknown")
                .to_string();
            let key = normalize_company_name(&row.name);
            names.entry(key.clone()).or_insert_with(|| row.name.clone());
            *sector_stocks
                .entry(sector)
                .or_default()
                .entry(key)
                .or_insert(0.0) += contribution;
        }
    }

    let mut conn = pool.acquire().await?;
    let nse = load_classification_lookup(&mut conn).await?;
    let overrides = load_level_overrides(&mut conn).await?;
    let stocks: Vec<HeldInstrument> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "{HELD_INSTRUMENT_SELECT} WHERE instruments.instrument_type = $1"
    )))
    .bind("STOCK")
    .fetch_all(&mut *conn)
    .await?;
    for h in &stocks {
        let value = market_value(h);
        if value <= 0.0 {
            continue;
        }
        let name = display_name(h, "Unknown");
        let key = normalize_company_name(name);
        let sector = stock_level(h, name, level, &nse, &overrides);
        if sector
            .as_deref()
            .is_some_and(|s| NON_EQUITY_SECTORS.contains(&s))
        {
            continue;
        }
        let sector = non_blank(&sector).unwrap_or("Unknown").to_string();
        names.entry(key.clone()).or_insert_with(|| name.to_string());
        *sector_stocks
            .entry(sector)
            .or_default()
            .entry(key)
            .or_insert(0.0) += value;
    }

    let mut keyed: Vec<(String, IndexMap<String, f64>, f64)> = sector_stocks
        .into_iter()
        .map(|(sector, stocks)| {
            let total = py_sum(stocks.values().copied());
            (sector, stocks, total)
        })
        .collect();
    keyed.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    Ok(keyed
        .into_iter()
        .map(|(sector, stocks, total)| {
            let mut holdings: Vec<(f64, Value)> = stocks
                .iter()
                .map(|(key, value)| {
                    let rounded = py_round(*value, 2);
                    let name = names.get(key).cloned().unwrap_or_else(|| key.clone());
                    let mut fields = Map::new();
                    fields.insert("name".into(), json!(name));
                    fields.insert("value".into(), json!(rounded));
                    fields.insert("pct".into(), json!(py_round(value / total * 100.0, 1)));
                    (rounded, Value::Object(fields))
                })
                .collect();
            holdings.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            let mut out = Map::new();
            out.insert("sector".into(), json!(sector));
            out.insert("total".into(), json!(py_round(total, 2)));
            out.insert(
                "holdings".into(),
                Value::Array(holdings.into_iter().map(|(_, h)| h).collect()),
            );
            Value::Object(out)
        })
        .collect())
}

/// `VALID_CATEGORIES` of `PATCH /classify-batch`.
pub const VALID_CATEGORIES: [&str; 5] = [
    "Large Cap",
    "Mid Cap",
    "Small Cap",
    "Unclassified Equity",
    "Equity - Foreign",
];

/// `PATCH /classify-batch` (inline in Python's router): the `name` and `category` fields paired in
/// order; each pair with a valid category moves that name's "Unclassified Equity" rows to it and
/// becomes a category override (one upsert for the batch). Returns `{"updated": <rows moved>}`.
pub async fn classify_batch(pool: &PgPool, form: &[(String, String)]) -> AppResult<Value> {
    let names = form.iter().filter(|(k, _)| k == "name").map(|(_, v)| v);
    let categories = form.iter().filter(|(k, _)| k == "category").map(|(_, v)| v);
    let mut tx = pool.begin().await?;
    let mut updated: u64 = 0;
    let mut overrides = Vec::new();
    for (name, category) in names.zip(categories) {
        if !VALID_CATEGORIES.contains(&category.as_str()) {
            continue;
        }
        let result = sqlx::query(
            "UPDATE mf_scheme_breakdown SET category = $1, updated_at = $2 \
             WHERE mf_scheme_breakdown.name = $3 AND mf_scheme_breakdown.category = $4",
        )
        .bind(category)
        .bind(now_ist())
        .bind(name)
        .bind("Unclassified Equity")
        .execute(&mut *tx)
        .await?;
        updated += result.rows_affected();
        overrides.push((normalize_company_name(name), name, category, now_ist()));
    }

    if !overrides.is_empty() {
        let mut query = sqlx::QueryBuilder::new(
            "INSERT INTO equity_category_override \
             (name_normalized, raw_name, category, updated_at) ",
        );
        query.push_values(&overrides, |mut row, (norm, name, category, at)| {
            row.push_bind(norm)
                .push_bind(*name)
                .push_bind(*category)
                .push_bind(*at);
        });
        query.push(
            " ON CONFLICT (name_normalized) DO UPDATE SET raw_name = excluded.raw_name, \
             category = excluded.category, updated_at = excluded.updated_at",
        );
        query.build().execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(json!({ "updated": updated }))
}

/// `(r.get("value") or "").strip()`.
fn override_value(r: &Value) -> AppResult<String> {
    match py_get(r, "value").map_err(AppError::Internal)? {
        Some(Value::String(s)) => Ok(py_strip(s).to_string()),
        Some(other) if truthy(other) => Err(AppError::Internal(no_attribute(other, "strip"))),
        _ => Ok(String::new()),
    }
}

/// `_resolve_level(r.get("level") or "sector")`: anything but a level name is the sector.
fn override_level(r: &Value) -> AppResult<usize> {
    Ok(match py_get(r, "level").map_err(AppError::Internal)? {
        Some(Value::String(level)) => resolve_level(level),
        _ => SECTOR,
    })
}

/// `r["name"]`, which `normalize_company_name` needs as a string.
fn override_name(r: &Value) -> AppResult<&str> {
    match py_get(r, "name").map_err(AppError::Internal)? {
        Some(Value::String(name)) => Ok(name),
        Some(other) => Err(AppError::Internal(no_attribute(other, "lower"))),
        None => Err(AppError::Internal("'name'".into())),
    }
}

/// `save_sector_overrides`: each `{name, level, value}` with a non-blank value, cascaded up NSE's
/// tree and merged per normalised name, is upserted into `equity_sector_override` (a level left
/// blank keeps its stored value), then written onto every breakdown row of that name whose level
/// is NULL or "Unknown". Returns `{"updated": <names>, "rows_updated": <rows touched>}`.
pub async fn save_sector_overrides(pool: &PgPool, body: &Value) -> AppResult<Value> {
    let mut tx = pool.begin().await?;
    let parents = load_taxonomy_parents(&mut tx).await?;

    let mut merged: IndexMap<String, (String, Levels)> = IndexMap::new();
    for r in py_iter(body).map_err(AppError::Internal)? {
        let value = override_value(&r)?;
        if value.is_empty() {
            continue;
        }
        let level = override_level(&r)?;
        let name = override_name(&r)?;
        let entry = merged
            .entry(normalize_company_name(name))
            .or_insert_with(|| (name.to_string(), Levels::default()));
        for (slot, cascaded) in entry
            .1
            .iter_mut()
            .zip(cascade_levels(&parents, level, &value))
        {
            if let Some(cascaded) = cascaded.filter(|v| !v.is_empty()) {
                *slot = Some(cascaded);
            }
        }
    }
    if merged.is_empty() {
        return Ok(json!({"updated": 0, "rows_updated": 0}));
    }

    let mut query = sqlx::QueryBuilder::new(
        "INSERT INTO equity_sector_override (name_normalized, raw_name, macro_sector, sector, \
         industry, basic_industry, updated_at) ",
    );
    query.push_values(&merged, |mut row, (norm, (raw_name, levels))| {
        row.push_bind(norm).push_bind(raw_name);
        for level in levels {
            row.push_bind(level);
        }
        row.push_bind(now_ist());
    });
    query.push(
        " ON CONFLICT (name_normalized) DO UPDATE SET raw_name = excluded.raw_name, \
         updated_at = excluded.updated_at, \
         macro_sector = coalesce(excluded.macro_sector, equity_sector_override.macro_sector), \
         sector = coalesce(excluded.sector, equity_sector_override.sector), \
         industry = coalesce(excluded.industry, equity_sector_override.industry), \
         basic_industry = coalesce(excluded.basic_industry, equity_sector_override.basic_industry)",
    );
    query.build().execute(&mut *tx).await?;

    let breakdown: Vec<MfSchemeBreakdown> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {MF_SCHEME_BREAKDOWN_COLUMNS} FROM mf_scheme_breakdown"
    )))
    .fetch_all(&mut *tx)
    .await?;
    let mut rows_updated = 0;
    for row in breakdown {
        let Some((_, levels)) = merged.get(&normalize_company_name(&row.name)) else {
            continue;
        };
        let old = row.levels();
        let mut new = old.clone();
        let mut touched = false;
        for (slot, value) in new.iter_mut().zip(levels) {
            if value.is_some() && matches!(slot.as_deref(), None | Some("Unknown")) {
                *slot = value.clone();
                touched = true;
            }
        }
        if touched {
            rows_updated += 1;
        }
        if new != old {
            let [macro_sector, sector, industry, basic_industry] = new;
            sqlx::query(
                "UPDATE mf_scheme_breakdown SET macro_sector = $1, sector = $2, industry = $3, \
                 basic_industry = $4, updated_at = $5 WHERE mf_scheme_breakdown.id = $6",
            )
            .bind(macro_sector)
            .bind(sector)
            .bind(industry)
            .bind(basic_industry)
            .bind(now_ist())
            .bind(row.id)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(json!({"updated": merged.len(), "rows_updated": rows_updated}))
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
