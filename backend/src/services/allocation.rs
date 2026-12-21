//! `app/services/allocation.py`: the market-cap and asset-class allocation tables, their targets
//! and the rebalance plan. Python builds these responses as dicts in place, so they are
//! `serde_json::Value` objects in Python's key order. Values that Python can leave as the int `0`
//! of a `dict.get(key, 0)` or an empty `sum()` are `PyNumber`s, so the JSON keeps that `0`.

use std::collections::HashMap;

use indexmap::IndexMap;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::allocation_target::{AllocationTarget, AssetClassTarget};
use crate::num::{decimal_eq_float, exact_decimal, py_round, py_round_sum, to_f64};
use crate::services::holdings_engine::HeldInstrument;
use crate::services::manual_assets::get_manual_assets_summary;
use crate::services::mf_ingest::{
    COMMODITY_ETF_CATEGORY, EQUITY_FOREIGN, SGB_RE, UNCLASSIFIED_EQUITY, lookup,
    normalize_company_name,
};
use crate::services::seqmatch;

/// Category totals in first-seen order; every value is a float, as in Python.
pub type Totals = IndexMap<String, f64>;

/// `category_totals[category] = category_totals.get(category, 0) + value`.
fn add(totals: &mut Totals, category: &str, value: f64) {
    match totals.get_mut(category) {
        Some(total) => *total += value,
        None => {
            totals.insert(category.to_string(), value);
        }
    }
}

/// `load_portfolio_holdings`: every holding of an MF, ETF, bond or stock with its instrument, in
/// the join's order (no `ORDER BY`, like Python).
pub(crate) async fn load_portfolio_holdings(pool: &PgPool) -> AppResult<Vec<HeldInstrument>> {
    Ok(sqlx::query_as(
        "SELECT instruments.id, instruments.tradingsymbol, instruments.instrument_type, \
         instruments.isin, instruments.name, holdings.quantity, holdings.average_price, \
         holdings.total_cost, holdings.last_price, holdings.last_price_at \
         FROM holdings JOIN instruments ON holdings.instrument_id = instruments.id \
         WHERE instruments.instrument_type IN ($1, $2, $3, $4)",
    )
    .bind("MF")
    .bind("ETF")
    .bind("BOND")
    .bind("STOCK")
    .fetch_all(pool)
    .await?)
}

/// `Holding.market_value`: quantity × last price, else the book cost.
fn market_value(h: &HeldInstrument) -> f64 {
    match h.last_price.filter(|p| !p.is_zero()).map(to_f64) {
        Some(ltp) if ltp != 0.0 => to_f64(h.quantity) * ltp,
        _ => h.total_cost.map_or(0.0, to_f64),
    }
}

/// `_load_amfi_lookups`: AMFI's market-cap category by ISIN and by normalised name. Names keep
/// Python's dict order (first insertion) for the fuzzy match; a NULL name is a `None` key.
struct CapLookups {
    isin_to_cat: HashMap<String, String>,
    name_to_cat: IndexMap<Option<String>, String>,
}

async fn load_cap_lookups(pool: &PgPool) -> AppResult<CapLookups> {
    let rows: Vec<(Option<String>, String, Option<String>)> =
        sqlx::query_as("SELECT isin, categorization, name_normalized FROM amfi_market_cap")
            .fetch_all(pool)
            .await?;
    let mut lookups = CapLookups {
        isin_to_cat: HashMap::new(),
        name_to_cat: IndexMap::new(),
    };
    for (isin, categorization, name_normalized) in rows {
        if let Some(isin) = isin.filter(|i| !i.is_empty()) {
            lookups.isin_to_cat.insert(isin, categorization.clone());
        }
        lookups.name_to_cat.insert(name_normalized, categorization);
    }
    Ok(lookups)
}

/// `_classify_stock_instrument`: AMFI category by ISIN, else by exact then fuzzy (ratio ≥ 0.85,
/// first best) normalised name, trying the name and then the tradingsymbol.
fn classify_stock_instrument(
    isin: Option<&str>,
    name: Option<&str>,
    tradingsymbol: Option<&str>,
    lookups: &CapLookups,
) -> AppResult<String> {
    if let Some(cat) = isin
        .filter(|i| !i.is_empty())
        .and_then(|i| lookups.isin_to_cat.get(i))
    {
        return Ok(cat.clone());
    }
    for raw in [name, tradingsymbol]
        .into_iter()
        .flatten()
        .filter(|r| !r.is_empty())
    {
        let norm = normalize_company_name(raw);
        if let Some(cat) = lookups
            .name_to_cat
            .get(&Some(norm.clone()))
            .filter(|c| !c.is_empty())
        {
            return Ok(cat.clone());
        }
        let mut best_ratio = 0.0;
        let mut best_cat: Option<&String> = None;
        for (amfi_norm, amfi_cat) in &lookups.name_to_cat {
            let Some(amfi_norm) = amfi_norm else {
                return Err(AppError::Internal(
                    "'NoneType' object is not iterable".into(),
                ));
            };
            let r = seqmatch::ratio(&norm, amfi_norm);
            if r > best_ratio {
                best_ratio = r;
                best_cat = Some(amfi_cat);
            }
        }
        if best_ratio >= 0.85
            && let Some(cat) = best_cat.filter(|c| !c.is_empty())
        {
            return Ok(cat.clone());
        }
    }
    Ok(UNCLASSIFIED_EQUITY.to_string())
}

/// `_build_category_totals_full`: market value (or cost) per allocation category — stocks by AMFI
/// cap, bonds as Gold (SGBs) or Debt, commodity ETFs by metal, other funds through their stored
/// breakdown — plus the manual assets (FD and PPF as Debt, NPS 75/25 Large Cap/Debt, cash,
/// foreign equity).
pub(crate) async fn build_category_totals(
    pool: &PgPool,
    holdings: &[HeldInstrument],
    use_cost: bool,
) -> AppResult<Totals> {
    let lookups = load_cap_lookups(pool).await?;
    let value_of = |h: &HeldInstrument| {
        if use_cost {
            h.total_cost.map_or(0.0, to_f64)
        } else {
            market_value(h)
        }
    };
    let mut totals = Totals::new();
    let mut fund_isins: Vec<&str> = Vec::new();
    for h in holdings {
        let value = value_of(h);
        let isin = h.isin.as_deref().filter(|i| !i.is_empty());
        let symbol = h.tradingsymbol.as_deref().filter(|s| !s.is_empty());
        match h.instrument_type.as_str() {
            "STOCK" => {
                let cat = classify_stock_instrument(
                    h.isin.as_deref(),
                    h.name.as_deref(),
                    h.tradingsymbol.as_deref(),
                    &lookups,
                )?;
                add(&mut totals, &cat, value);
            }
            "BOND" if symbol.is_some_and(|s| SGB_RE.is_match(s)) => {
                add(&mut totals, "Gold", value);
            }
            "BOND" => add(&mut totals, "Debt", value),
            "MF" | "ETF" => {
                if let Some(isin) = isin {
                    match lookup(&COMMODITY_ETF_CATEGORY, isin) {
                        Some(cat) => add(&mut totals, cat, value),
                        None => fund_isins.push(isin),
                    }
                }
            }
            _ => {}
        }
    }

    let mut hv: IndexMap<&str, f64> = IndexMap::new();
    for h in holdings {
        if let Some(isin) = h.isin.as_deref().filter(|i| !i.is_empty())
            && fund_isins.contains(&isin)
        {
            hv.insert(isin, value_of(h));
        }
    }
    if !hv.is_empty() {
        let mut query = sqlx::QueryBuilder::new(
            "SELECT scheme_isin, holdings_pct, category FROM mf_scheme_breakdown \
             WHERE scheme_isin IN (",
        );
        let mut list = query.separated(", ");
        for isin in hv.keys() {
            list.push_bind(*isin);
        }
        list.push_unseparated(")");
        let rows: Vec<(String, Decimal, String)> = query.build_query_as().fetch_all(pool).await?;
        for (scheme_isin, holdings_pct, category) in rows {
            let held = hv.get(scheme_isin.as_str()).copied().unwrap_or(0.0);
            add(
                &mut totals,
                &category,
                held * (to_f64(holdings_pct) / 100.0),
            );
        }
    }

    let manual = get_manual_assets_summary(pool).await?;
    let mut debt = manual.total_fd + manual.total_ppf;
    if let Some(nps) = &manual.nps {
        add(&mut totals, "Large Cap", nps.current_value * 0.75);
        debt += nps.current_value * 0.25;
    }
    if debt > 0.0 {
        add(&mut totals, "Debt", debt);
    }
    if manual.total_cash > 0.0 {
        add(&mut totals, "Cash", manual.total_cash);
    }
    if manual.total_foreign_equity_inr > 0.0 {
        add(&mut totals, EQUITY_FOREIGN, manual.total_foreign_equity_inr);
    }
    Ok(totals)
}

const CHART_ORDER: [&str; 13] = [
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

/// `get_breakdown_chart_data`: the allocation donut, positive categories in `CHART_ORDER`.
pub async fn get_breakdown_chart_data(pool: &PgPool) -> AppResult<Value> {
    let holdings = load_portfolio_holdings(pool).await?;
    let totals = build_category_totals(pool, &holdings, false).await?;
    if totals.is_empty() {
        return Ok(json!({"labels": [], "values": [], "total": 0}));
    }
    let mut labels = Vec::new();
    let mut values = Vec::new();
    for cat in CHART_ORDER {
        let v = totals.get(cat).copied().unwrap_or(0.0);
        if v > 0.0 {
            labels.push(cat);
            values.push(py_round(v, 2));
        }
    }
    let total = py_round_sum(values.iter().copied(), 2);
    Ok(json!({"labels": labels, "values": values, "total": total}))
}

/// `DEFAULT_TARGETS`, by allocation mode.
const DEFAULT_ANCHORED: [(&str, f64); 4] = [
    ("Large Cap", 50.0),
    ("Mid Cap", 30.0),
    ("Small Cap", 20.0),
    ("Equity - Foreign", 0.0),
];
const DEFAULT_FREE_FLOAT: [(&str, f64); 6] = [
    ("Large Cap", 26.0),
    ("Mid Cap", 18.2),
    ("Small Cap", 7.8),
    ("Equity - Foreign", 13.0),
    ("Debt", 25.0),
    ("Precious Metals", 10.0),
];

fn targets_from(pairs: &[(&str, f64)]) -> IndexMap<String, f64> {
    pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

/// `get_allocation_targets`: the saved targets of `mode` in table order, else the defaults of
/// `mode` (or of `anchored` for an unknown mode).
pub async fn get_allocation_targets(pool: &PgPool, mode: &str) -> AppResult<IndexMap<String, f64>> {
    let rows: Vec<AllocationTarget> = sqlx::query_as(
        "SELECT id, category, alloc_mode, target_pct FROM allocation_targets \
         WHERE alloc_mode = $1",
    )
    .bind(mode)
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(match mode {
            "free_float" => targets_from(&DEFAULT_FREE_FLOAT),
            _ => targets_from(&DEFAULT_ANCHORED),
        });
    }
    Ok(rows
        .into_iter()
        .map(|r| (r.category, to_f64(r.target_pct)))
        .collect())
}

/// `save_allocation_targets`: per category in form order, update the stored target only when its
/// value changes (SQLAlchemy skips an unchanged attribute, so the row keeps its place in the table)
/// or insert it; then delete the mode's other categories (all of them for an empty form).
pub async fn save_allocation_targets(
    pool: &PgPool,
    targets: &IndexMap<String, f64>,
    mode: &str,
) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    for (category, pct) in targets {
        let existing: Option<AllocationTarget> = sqlx::query_as(
            "SELECT id, category, alloc_mode, target_pct FROM allocation_targets \
             WHERE category = $1 AND alloc_mode = $2",
        )
        .bind(category)
        .bind(mode)
        .fetch_optional(&mut *tx)
        .await?;
        match existing {
            Some(row) if decimal_eq_float(row.target_pct, *pct) => {}
            Some(row) => {
                sqlx::query("UPDATE allocation_targets SET target_pct = $1::numeric WHERE id = $2")
                    .bind(exact_decimal(*pct))
                    .bind(row.id)
                    .execute(&mut *tx)
                    .await?;
            }
            None => {
                sqlx::query(
                    "INSERT INTO allocation_targets (category, alloc_mode, target_pct) \
                     VALUES ($1, $2, $3::numeric)",
                )
                .bind(category)
                .bind(mode)
                .bind(exact_decimal(*pct))
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    let keys: Vec<&str> = targets.keys().map(String::as_str).collect();
    sqlx::query("DELETE FROM allocation_targets WHERE alloc_mode = $1 AND category <> ALL($2)")
        .bind(mode)
        .bind(keys)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// `DEFAULT_ASSET_CLASS_TARGETS`.
const DEFAULT_ASSET_CLASS_TARGETS: [(&str, f64); 3] =
    [("Equity", 65.0), ("Debt", 30.0), ("Precious Metals", 5.0)];

/// `get_asset_class_targets`: the saved targets in table order, else the defaults.
pub async fn get_asset_class_targets(pool: &PgPool) -> AppResult<IndexMap<String, f64>> {
    let rows: Vec<AssetClassTarget> =
        sqlx::query_as("SELECT id, asset_class, target_pct FROM asset_class_targets")
            .fetch_all(pool)
            .await?;
    if rows.is_empty() {
        return Ok(targets_from(&DEFAULT_ASSET_CLASS_TARGETS));
    }
    Ok(rows
        .into_iter()
        .map(|r| (r.asset_class, to_f64(r.target_pct)))
        .collect())
}

/// `_foreign_target_upsert`: the anchored-mode `Equity - Foreign` target, saved with the asset-class
/// targets. Binds: category, mode, target (`exact_decimal`).
const FOREIGN_TARGET_UPSERT: &str = "INSERT INTO allocation_targets \
     (category, alloc_mode, target_pct) VALUES ($1, $2, $3::numeric) \
     ON CONFLICT (category, alloc_mode) DO UPDATE SET target_pct = $3::numeric";

/// The bind values of `FOREIGN_TARGET_UPSERT`.
fn foreign_target_row(pct: f64) -> (&'static str, &'static str, String) {
    (EQUITY_FOREIGN, "anchored", exact_decimal(pct))
}

/// `save_asset_class_targets`: like `save_allocation_targets` for `asset_class_targets`, then the
/// foreign-equity target (when the form had one) is upserted into `allocation_targets`.
pub async fn save_asset_class_targets(
    pool: &PgPool,
    targets: &IndexMap<String, f64>,
    foreign_pct: Option<f64>,
) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    for (asset_class, pct) in targets {
        let existing: Option<AssetClassTarget> = sqlx::query_as(
            "SELECT id, asset_class, target_pct FROM asset_class_targets WHERE asset_class = $1",
        )
        .bind(asset_class)
        .fetch_optional(&mut *tx)
        .await?;
        match existing {
            Some(row) if decimal_eq_float(row.target_pct, *pct) => {}
            Some(row) => {
                sqlx::query(
                    "UPDATE asset_class_targets SET target_pct = $1::numeric WHERE id = $2",
                )
                .bind(exact_decimal(*pct))
                .bind(row.id)
                .execute(&mut *tx)
                .await?;
            }
            None => {
                sqlx::query(
                    "INSERT INTO asset_class_targets (asset_class, target_pct) \
                     VALUES ($1, $2::numeric)",
                )
                .bind(asset_class)
                .bind(exact_decimal(*pct))
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    let keys: Vec<&str> = targets.keys().map(String::as_str).collect();
    sqlx::query("DELETE FROM asset_class_targets WHERE asset_class <> ALL($1)")
        .bind(keys)
        .execute(&mut *tx)
        .await?;
    if let Some(pct) = foreign_pct {
        let (category, mode, value) = foreign_target_row(pct);
        sqlx::query(FOREIGN_TARGET_UPSERT)
            .bind(category)
            .bind(mode)
            .bind(value)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ported from tests/test_allocation_targets.py.
    #[test]
    fn conflict_target_matches_category_mode_unique_constraint() {
        assert!(FOREIGN_TARGET_UPSERT.contains("ON CONFLICT (category, alloc_mode) DO UPDATE"));
    }

    #[test]
    fn writes_anchored_foreign_row() {
        let (category, mode, value) = foreign_target_row(12.5);
        assert_eq!(category, "Equity - Foreign");
        assert_eq!(mode, "anchored");
        assert_eq!(value.parse::<f64>().unwrap(), 12.5);
    }
}
