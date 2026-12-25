//! `app/services/allocation.py`: the market-cap and asset-class allocation tables, their targets
//! and the rebalance plan. Python builds these responses as dicts in place, so they are
//! `serde_json::Value` objects in Python's key order. Values that Python can leave as the int `0`
//! of a `dict.get(key, 0)` or an empty `sum()` are `PyNumber`s, so the JSON keeps that `0`.

use std::collections::HashMap;

use indexmap::IndexMap;
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::allocation_target::{AllocationTarget, AssetClassTarget};
use crate::num::{
    PyNumber, decimal_eq_float, exact_decimal, py_format_grouped, py_round, py_round_sum,
    py_sum_numbers, to_f64,
};
use crate::schemas::manual_assets::ManualAssetsSummary;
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
pub(crate) fn market_value(h: &HeldInstrument) -> f64 {
    match h.last_price.filter(|p| !p.is_zero()).map(to_f64) {
        Some(ltp) if ltp != 0.0 => to_f64(h.quantity) * ltp,
        _ => h.total_cost.map_or(0.0, to_f64),
    }
}

/// `_load_amfi_lookups`: AMFI's market-cap category by ISIN and by normalised name. Names keep
/// Python's dict order (first insertion) for the fuzzy match; a NULL name is a `None` key.
pub(crate) struct CapLookups {
    isin_to_cat: HashMap<String, String>,
    name_to_cat: IndexMap<Option<String>, String>,
}

pub(crate) async fn load_cap_lookups(pool: &PgPool) -> AppResult<CapLookups> {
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
pub(crate) fn classify_stock_instrument(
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

/// `category_totals.get(category, 0)`.
fn get(totals: &Totals, category: &str) -> PyNumber {
    totals
        .get(category)
        .map_or(PyNumber::Int(0), |v| PyNumber::Float(*v))
}

// ── Comparisons ─────────────────────────────────────────────────────────────────────────────

/// `_AC_EQUITY`, `_AC_DEBT`, `_AC_PRECIOUS_METALS` (Python sets; summed in this order).
const AC_EQUITY: [&str; 5] = [
    "Large Cap",
    "Mid Cap",
    "Small Cap",
    "Unclassified Equity",
    "Equity - Foreign",
];
const AC_DEBT: [&str; 2] = ["Debt", "Equity - Arbitrage"];
const AC_PRECIOUS_METALS: [&str; 2] = ["Gold", "Silver"];
/// `DOMESTIC_EQUITY_CATS`; `EQUITY_CATS` adds `Equity - Foreign`.
const DOMESTIC_EQUITY_CATS: [&str; 4] =
    ["Large Cap", "Mid Cap", "Small Cap", "Unclassified Equity"];

fn is_equity(category: &str) -> bool {
    DOMESTIC_EQUITY_CATS.contains(&category) || category == EQUITY_FOREIGN
}

/// `sum(category_totals.get(c, 0) for c in categories)`.
fn sum_of(totals: &Totals, categories: &[&str]) -> PyNumber {
    py_sum_numbers(categories.iter().map(|c| get(totals, c)))
}

/// The manual summary's `total_cash`: the int `0` when there is neither cash nor USD cash.
pub fn total_cash(manual: &ManualAssetsSummary) -> PyNumber {
    if manual.cash.is_none() && manual.usd_cash.is_none() {
        PyNumber::Int(0)
    } else {
        PyNumber::Float(manual.total_cash)
    }
}

/// The manual summary's `emergency_total`: the int `0` when no FD is an emergency fund.
pub fn emergency_total(manual: &ManualAssetsSummary) -> PyNumber {
    if manual.fds.iter().any(|f| f.is_emergency_fund) {
        PyNumber::Float(manual.emergency_total)
    } else {
        PyNumber::Int(0)
    }
}

/// `_investable_debt`: the debt categories plus cash held inside funds (total `Cash` less the
/// manual savings cash) less the emergency fund, floored at `0.0`.
pub fn investable_debt(
    totals: &Totals,
    total_cash: PyNumber,
    emergency_total: PyNumber,
) -> PyNumber {
    let mf_cash = get(totals, "Cash") - total_cash;
    let debt = sum_of(totals, &AC_DEBT) + mf_cash - emergency_total;
    if debt.as_f64() > 0.0 {
        debt
    } else {
        PyNumber::Float(0.0)
    }
}

/// `get_asset_class_comparison`: Equity / Debt / Precious Metals against their targets, as a share
/// of the investable total (savings cash and the emergency fund excluded).
pub async fn get_asset_class_comparison(pool: &PgPool) -> AppResult<Value> {
    let holdings = load_portfolio_holdings(pool).await?;
    let totals = build_category_totals(pool, &holdings, false).await?;
    let manual = get_manual_assets_summary(pool).await?;
    let savings_cash = total_cash(&manual);
    let emergency_fund = emergency_total(&manual);

    let equity = sum_of(&totals, &AC_EQUITY);
    let debt = investable_debt(&totals, savings_cash, emergency_fund);
    let precious_metals = sum_of(&totals, &AC_PRECIOUS_METALS);
    let investable_total = equity + debt + precious_metals;
    let grand_total = investable_total + savings_cash + emergency_fund;

    let targets = get_asset_class_targets(pool).await?;
    let foreign_target: Option<AllocationTarget> = sqlx::query_as(
        "SELECT id, category, alloc_mode, target_pct FROM allocation_targets \
         WHERE category = $1 AND alloc_mode = $2",
    )
    .bind(EQUITY_FOREIGN)
    .bind("anchored")
    .fetch_optional(pool)
    .await?;
    let foreign_equity_target = foreign_target.map_or(20.0, |r| to_f64(r.target_pct));

    let hundred = PyNumber::Int(100);
    let mut rows = Vec::new();
    for (asset_class, current_value) in [
        ("Equity", equity),
        ("Debt", debt),
        ("Precious Metals", precious_metals),
    ] {
        let default = DEFAULT_ASSET_CLASS_TARGETS
            .iter()
            .find(|(k, _)| *k == asset_class)
            .map_or(0.0, |(_, v)| *v);
        let target_pct = PyNumber::Float(targets.get(asset_class).copied().unwrap_or(default));
        let current_pct = if investable_total.as_f64() > 0.0 {
            current_value / investable_total * hundred
        } else {
            PyNumber::Float(0.0)
        };
        let ideal_value = if investable_total.as_f64() > 0.0 {
            investable_total * target_pct / hundred
        } else {
            PyNumber::Float(0.0)
        };
        rows.push(json!({
            "asset_class": asset_class,
            "target_pct": target_pct,
            "current_pct": current_pct.round(2),
            "current_value": current_value.round(2),
            "current_diff": (current_pct - target_pct).round(2),
            "ideal_value": ideal_value.round(2),
            "shortfall": (current_value - ideal_value).round(2),
        }));
    }

    Ok(json!({
        "rows": rows,
        "foreign_equity_target": foreign_equity_target,
        "investable_total": investable_total.round(2),
        "excluded": {
            "emergency_fund": emergency_fund.round(2),
            "cash": savings_cash.round(2),
            "total_excluded": (savings_cash + emergency_fund).round(2),
        },
        "grand_total": grand_total.round(2),
    }))
}

/// `_foreign_anchor_ratio`: foreign ideal value as a share of Large Cap in anchored mode,
/// `foreign / (large × domestic)` as fractions (0.5 when either divisor is zero).
pub fn foreign_anchor_ratio(foreign_target: f64, large_target: f64) -> f64 {
    let foreign_frac = foreign_target / 100.0;
    let large_frac = large_target / 100.0;
    let domestic_frac = 1.0 - foreign_frac;
    if large_frac == 0.0 || domestic_frac == 0.0 {
        return 0.5;
    }
    foreign_frac / (large_frac * domestic_frac)
}

fn anchor_note(anchor_ratio: f64) -> String {
    format!("{:.1}% of LC", anchor_ratio * 100.0)
}

/// `_comparison_row`: one target-vs-actual row; `extra` goes after `target_pct`.
#[allow(clippy::too_many_arguments)]
fn comparison_row(
    category: &str,
    target_pct: PyNumber,
    cur_pct: PyNumber,
    cur_val: PyNumber,
    cur_ideal: PyNumber,
    inv_pct: PyNumber,
    inv_val: PyNumber,
    inv_ideal: PyNumber,
    extra: Option<(&str, Value)>,
) -> Value {
    let mut row = Map::new();
    row.insert("category".into(), json!(category));
    row.insert("target_pct".into(), json!(target_pct));
    if let Some((key, value)) = extra {
        row.insert(key.into(), value);
    }
    for (key, value) in [
        ("current_pct", cur_pct.round(2)),
        ("current_value", cur_val.round(2)),
        ("current_diff", (cur_pct - target_pct).round(2)),
        ("invested_pct", inv_pct.round(2)),
        ("invested_value", inv_val.round(2)),
        ("invested_diff", (inv_pct - target_pct).round(2)),
        ("current_ideal_value", cur_ideal.round(2)),
        ("current_value_diff", (cur_val - cur_ideal).round(2)),
        ("invested_ideal_value", inv_ideal.round(2)),
        ("invested_value_diff", (inv_val - inv_ideal).round(2)),
    ] {
        row.insert(key.into(), json!(value));
    }
    Value::Object(row)
}

/// The targets dict as a JSON object, in its order.
fn targets_json(targets: &IndexMap<String, f64>) -> Value {
    Value::Object(targets.iter().map(|(k, v)| (k.clone(), json!(v))).collect())
}

/// `targets.get(category, default)`.
fn target(targets: &IndexMap<String, f64>, category: &str, default: PyNumber) -> PyNumber {
    targets
        .get(category)
        .map_or(default, |v| PyNumber::Float(*v))
}

/// `x / of * 100 if of > 0 else 0`.
fn share(x: PyNumber, of: PyNumber) -> PyNumber {
    if of.as_f64() > 0.0 {
        x / of * PyNumber::Int(100)
    } else {
        PyNumber::Int(0)
    }
}

/// `get_allocation_comparison`: the market-cap split against the targets of `mode`. Anchored mode
/// sizes Mid/Small Cap and foreign equity from the Large Cap value; free-float mode compares six
/// buckets as shares of one pool (`free_float_comparison`).
pub async fn get_allocation_comparison(pool: &PgPool, mode: &str) -> AppResult<Value> {
    let targets = get_allocation_targets(pool, mode).await?;
    let holdings = load_portfolio_holdings(pool).await?;
    let current = build_category_totals(pool, &holdings, false).await?;
    let invested = build_category_totals(pool, &holdings, true).await?;

    let equity_sum = |totals: &Totals| {
        py_sum_numbers(
            totals
                .iter()
                .filter(|(c, _)| is_equity(c))
                .map(|(_, v)| PyNumber::Float(*v)),
        )
    };
    let current_equity = equity_sum(&current);
    let invested_equity = equity_sum(&invested);
    let foreign_cur = get(&current, EQUITY_FOREIGN);
    let foreign_inv = get(&invested, EQUITY_FOREIGN);
    let domestic_cur = current_equity - foreign_cur;
    let domestic_inv = invested_equity - foreign_inv;

    if mode == "free_float" {
        let manual = get_manual_assets_summary(pool).await?;
        return Ok(free_float_comparison(
            &targets,
            &current,
            &invested,
            &manual,
            [current_equity, invested_equity],
            [foreign_cur, foreign_inv],
            [domestic_cur, domestic_inv],
        ));
    }

    let hundred = PyNumber::Int(100);
    let foreign_target = target(&targets, EQUITY_FOREIGN, PyNumber::Int(0));
    let domestic_target = PyNumber::Float(100.0) - foreign_target;
    let large_target = target(&targets, "Large Cap", PyNumber::Int(50));
    let cur_large = get(&current, "Large Cap");
    let inv_large = get(&invested, "Large Cap");

    let mut domestic_categories: Vec<&String> = targets
        .keys()
        .filter(|c| DOMESTIC_EQUITY_CATS.contains(&c.as_str()))
        .collect();
    domestic_categories.sort();
    let mut rows = Vec::new();
    for cat in domestic_categories {
        let target_pct = PyNumber::Float(targets[cat]);
        let cur_val = get(&current, cat);
        let inv_val = get(&invested, cat);
        let cur_pct = share(cur_val, domestic_cur);
        let inv_pct = share(inv_val, domestic_inv);
        let (cur_ideal, inv_ideal) = if cat == "Large Cap" {
            (cur_large, inv_large)
        } else if large_target.as_f64() > 0.0 {
            (
                cur_large * (target_pct / large_target),
                inv_large * (target_pct / large_target),
            )
        } else {
            (PyNumber::Int(0), PyNumber::Int(0))
        };
        rows.push(comparison_row(
            cat, target_pct, cur_pct, cur_val, cur_ideal, inv_pct, inv_val, inv_ideal, None,
        ));
    }

    let anchor_ratio = foreign_anchor_ratio(foreign_target.as_f64(), large_target.as_f64());
    let cur_foreign_ideal = cur_large * PyNumber::Float(anchor_ratio);
    let inv_foreign_ideal = inv_large * PyNumber::Float(anchor_ratio);
    let foreign_cur_pct = share(foreign_cur, current_equity);
    let foreign_inv_pct = share(foreign_inv, invested_equity);
    let foreign_display_target = if current_equity.as_f64() > 0.0 {
        (cur_foreign_ideal / current_equity * hundred).round(2)
    } else {
        PyNumber::Int(0)
    };
    rows.push(comparison_row(
        EQUITY_FOREIGN,
        foreign_display_target,
        foreign_cur_pct,
        foreign_cur,
        cur_foreign_ideal,
        foreign_inv_pct,
        foreign_inv,
        inv_foreign_ideal,
        Some(("anchor_note", json!(anchor_note(anchor_ratio)))),
    ));

    let domestic_cur_pct = share(domestic_cur, current_equity);
    let domestic_inv_pct = share(domestic_inv, invested_equity);
    let domestic_cur_ideal = current_equity * domestic_target / hundred;
    Ok(json!({
        "rows": rows,
        "foreign": {
            "target_pct": foreign_target,
            "current_pct": foreign_cur_pct.round(2),
            "current_value": foreign_cur.round(2),
            "current_diff": (foreign_cur_pct - foreign_target).round(2),
            "current_value_diff": (foreign_cur - cur_foreign_ideal).round(2),
            "invested_pct": foreign_inv_pct.round(2),
            "invested_value": foreign_inv.round(2),
        },
        "domestic": {
            "target_pct": domestic_target,
            "current_pct": domestic_cur_pct.round(2),
            "current_value": domestic_cur.round(2),
            "current_diff": (domestic_cur_pct - domestic_target).round(2),
            "current_value_diff": (domestic_cur - domestic_cur_ideal).round(2),
            "invested_pct": domestic_inv_pct.round(2),
            "invested_value": domestic_inv.round(2),
        },
        "targets": targets_json(&targets),
        "current_equity": current_equity.round(2),
        "invested_equity": invested_equity.round(2),
        "domestic_equity": domestic_cur.round(2),
        "mode": mode,
    }))
}

/// `_get_free_float_comparison`: Large, Mid, Small, Foreign, Debt and Precious Metals as shares of
/// one pool (equity + investable debt + precious metals). Arrays are `[current, invested]`.
fn free_float_comparison(
    targets: &IndexMap<String, f64>,
    current: &Totals,
    invested: &Totals,
    manual: &ManualAssetsSummary,
    equity: [PyNumber; 2],
    foreign: [PyNumber; 2],
    domestic: [PyNumber; 2],
) -> Value {
    let (cash, emergency) = (total_cash(manual), emergency_total(manual));
    let debt_cur = investable_debt(current, cash, emergency);
    let debt_inv = investable_debt(invested, cash, emergency);
    let pm_cur = sum_of(current, &AC_PRECIOUS_METALS);
    let pm_inv = sum_of(invested, &AC_PRECIOUS_METALS);
    let pool_cur = equity[0] + debt_cur + pm_cur;
    let pool_inv = equity[1] + debt_inv + pm_inv;

    let hundred = PyNumber::Int(100);
    let mut rows = Vec::new();
    for (cat, cur_val, inv_val) in [
        (
            "Large Cap",
            get(current, "Large Cap"),
            get(invested, "Large Cap"),
        ),
        ("Mid Cap", get(current, "Mid Cap"), get(invested, "Mid Cap")),
        (
            "Small Cap",
            get(current, "Small Cap"),
            get(invested, "Small Cap"),
        ),
        (EQUITY_FOREIGN, foreign[0], foreign[1]),
        ("Debt", debt_cur, debt_inv),
        ("Precious Metals", pm_cur, pm_inv),
    ] {
        let target_pct = target(targets, cat, PyNumber::Float(0.0));
        rows.push(comparison_row(
            cat,
            target_pct,
            share(cur_val, pool_cur),
            cur_val,
            pool_cur * target_pct / hundred,
            share(inv_val, pool_inv),
            inv_val,
            pool_inv * target_pct / hundred,
            Some(("anchor_note", Value::Null)),
        ));
    }

    json!({
        "rows": rows,
        "foreign": {
            "target_pct": target(targets, EQUITY_FOREIGN, PyNumber::Int(0)),
            "current_pct": share(foreign[0], pool_cur).round(2),
            "current_value": foreign[0].round(2),
            "current_diff": 0,
            "current_value_diff": 0,
            "invested_pct": 0,
            "invested_value": foreign[1].round(2),
        },
        "domestic": {
            "target_pct": 0,
            "current_pct": 0,
            "current_value": domestic[0].round(2),
            "current_diff": 0,
            "current_value_diff": 0,
            "invested_pct": 0,
            "invested_value": domestic[1].round(2),
        },
        "targets": targets_json(targets),
        "current_equity": equity[0].round(2),
        "invested_equity": equity[1].round(2),
        "domestic_equity": domestic[0].round(2),
        "pool": pool_cur.round(2),
        "mode": "free_float",
    })
}

/// The result of `_full_rebalance_plan`.
struct Plan {
    cash_amount: PyNumber,
    new_pool: PyNumber,
    total_buy: PyNumber,
    total_sell: PyNumber,
    buckets: Vec<Value>,
}

/// A JSON object's number (`b["current_value"]`).
fn num(value: &Value, key: &str) -> PyNumber {
    PyNumber::of(&value[key])
}

/// `_full_rebalance_plan`: the buy (or sell) per bucket that lands every bucket exactly on its
/// target share of the pool plus `cash_amount`. Each bucket keeps its own keys, then gains
/// `invest`, `new_value`, `new_pct` and `remaining_drift`.
fn full_rebalance_plan(buckets: Vec<Value>, pool: PyNumber, cash_amount: Option<f64>) -> Plan {
    let cash = PyNumber::Float(cash_amount.filter(|c| *c != 0.0).unwrap_or(0.0));
    let new_pool = pool + cash;
    let hundred = PyNumber::Int(100);
    let mut total_buy = 0.0;
    let mut total_sell = 0.0;
    let mut result = Vec::new();
    for b in buckets {
        let target_pct = num(&b, "target_pct");
        let target_value = new_pool * target_pct / hundred;
        let invest = target_value - num(&b, "current_value");
        if invest.as_f64() > 0.0 {
            total_buy += invest.as_f64();
        } else {
            total_sell += -invest.as_f64();
        }
        let new_pct = if new_pool.as_f64() > 0.0 {
            target_value / new_pool * hundred
        } else {
            PyNumber::Float(0.0)
        };
        let mut bucket = match b {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        bucket.insert("invest".into(), json!(invest.round(2)));
        bucket.insert("new_value".into(), json!(target_value.round(2)));
        bucket.insert("new_pct".into(), json!(new_pct.round(2)));
        bucket.insert(
            "remaining_drift".into(),
            json!((new_pct - target_pct).round(2)),
        );
        result.push(Value::Object(bucket));
    }
    Plan {
        cash_amount: cash.round(2),
        new_pool: new_pool.round(2),
        total_buy: PyNumber::Float(total_buy).round(2),
        total_sell: PyNumber::Float(total_sell).round(2),
        buckets: result,
    }
}

/// `_conflict_note`: the asset-class moves outside equity (|invest| > 1) that the equity-only
/// category plan does not cover.
fn conflict_note(asset_class_plan: &Plan) -> Option<String> {
    let parts: Vec<String> = asset_class_plan
        .buckets
        .iter()
        .filter(|b| b["category"] != "Equity" && num(b, "invest").abs().as_f64() > 1.0)
        .map(|b| {
            let invest = num(b, "invest");
            format!(
                "{} ₹{} {}",
                if invest.as_f64() > 0.0 { "buy" } else { "sell" },
                py_format_grouped(invest.abs().as_f64(), 0),
                b["category"].as_str().unwrap_or_default()
            )
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "Asset-class rebalance also calls for: {} — the equity-only plan above doesn't cover this.",
        parts.join(", ")
    ))
}

/// `get_rebalance_plan`: the category plan of `mode` (free float: the six buckets; anchored: the
/// equity pool solved as one, domestic shown as shares of the domestic sub-pool) and the
/// asset-class plan, both with optional extra cash.
pub async fn get_rebalance_plan(
    pool: &PgPool,
    mode: &str,
    cash_amount: Option<f64>,
) -> AppResult<Value> {
    let comparison = get_allocation_comparison(pool, mode).await?;
    let asset_class = get_asset_class_comparison(pool).await?;
    let rows = |value: &Value| value["rows"].as_array().cloned().unwrap_or_default();

    let asset_class_buckets = rows(&asset_class)
        .iter()
        .map(|r| {
            json!({
                "category": r["asset_class"],
                "current_value": r["current_value"],
                "target_pct": r["target_pct"],
                "current_pct": r["current_pct"],
            })
        })
        .collect();
    let asset_class_plan = full_rebalance_plan(
        asset_class_buckets,
        num(&asset_class, "investable_total"),
        cash_amount,
    );
    let note = conflict_note(&asset_class_plan);

    if mode == "free_float" {
        let buckets = rows(&comparison)
            .iter()
            .map(|r| {
                json!({
                    "category": r["category"],
                    "current_value": r["current_value"],
                    "target_pct": r["target_pct"],
                    "current_pct": r["current_pct"],
                })
            })
            .collect();
        let pool_value = num(&comparison, "pool");
        let category_plan = full_rebalance_plan(buckets, pool_value, cash_amount);
        return Ok(json!({
            "mode": mode,
            "pool": pool_value.round(2),
            "cash_amount": category_plan.cash_amount,
            "new_pool": category_plan.new_pool,
            "total_buy": category_plan.total_buy,
            "total_sell": category_plan.total_sell,
            "buckets": category_plan.buckets,
            "asset_class": asset_class_plan.buckets,
            "asset_class_total_buy": asset_class_plan.total_buy,
            "asset_class_total_sell": asset_class_plan.total_sell,
            "conflict_note": note,
        }));
    }

    let rows = rows(&comparison);
    let (domestic_rows, foreign_rows): (Vec<&Value>, Vec<&Value>) =
        rows.iter().partition(|r| r["category"] != EQUITY_FOREIGN);
    let foreign_row = foreign_rows
        .first()
        .copied()
        .ok_or_else(|| AppError::Internal("StopIteration: no Equity - Foreign row".into()))?;

    let targets = &comparison["targets"];
    let target_of = |key: &str, default: PyNumber| match targets.get(key) {
        Some(v) => PyNumber::of(v),
        None => default,
    };
    let large_target = target_of("Large Cap", PyNumber::Int(50));
    let foreign_target_pct = target_of(EQUITY_FOREIGN, PyNumber::Int(0));
    let anchor_ratio = foreign_anchor_ratio(foreign_target_pct.as_f64(), large_target.as_f64());
    let domestic_target_total = PyNumber::Float(100.0) - foreign_target_pct;
    let hundred = PyNumber::Int(100);

    let total_equity_pool = num(&comparison, "domestic_equity") + num(foreign_row, "current_value");
    let mut solve_buckets: Vec<Value> = domestic_rows
        .iter()
        .map(|r| {
            json!({
                "category": r["category"],
                "current_value": r["current_value"],
                "target_pct": num(r, "target_pct") * domestic_target_total / hundred,
            })
        })
        .collect();
    solve_buckets.push(json!({
        "category": EQUITY_FOREIGN,
        "current_value": foreign_row["current_value"],
        "target_pct": foreign_target_pct,
    }));
    let equity_plan = full_rebalance_plan(solve_buckets, total_equity_pool, cash_amount);
    let (foreign_solved, domestic_solved) = equity_plan
        .buckets
        .split_last()
        .expect("the plan has the foreign bucket");
    let domestic_new_subtotal = py_sum_numbers(domestic_solved.iter().map(|b| num(b, "new_value")));

    let mut result_buckets = Vec::new();
    for (src, solved) in domestic_rows.iter().zip(domestic_solved) {
        let new_pct = if domestic_new_subtotal.as_f64() > 0.0 {
            (num(solved, "new_value") / domestic_new_subtotal * hundred).round(2)
        } else {
            PyNumber::Float(0.0)
        };
        result_buckets.push(json!({
            "category": src["category"],
            "current_value": src["current_value"],
            "target_pct": src["target_pct"],
            "current_pct": src["current_pct"],
            "invest": solved["invest"],
            "new_value": solved["new_value"],
            "new_pct": new_pct,
            "remaining_drift": (new_pct - num(src, "target_pct")).round(2),
        }));
    }
    let foreign_target_display = foreign_target_pct.round(2);
    result_buckets.push(json!({
        "category": EQUITY_FOREIGN,
        "current_value": foreign_row["current_value"],
        "target_pct": foreign_target_display,
        "anchor_note": anchor_note(anchor_ratio),
        "current_pct": foreign_row["current_pct"],
        "invest": foreign_solved["invest"],
        "new_value": foreign_solved["new_value"],
        "new_pct": foreign_solved["new_pct"],
        "remaining_drift": (num(foreign_solved, "new_pct") - foreign_target_display).round(2),
    }));

    Ok(json!({
        "mode": mode,
        "pool": total_equity_pool.round(2),
        "cash_amount": equity_plan.cash_amount,
        "new_pool": equity_plan.new_pool,
        "total_buy": equity_plan.total_buy,
        "total_sell": equity_plan.total_sell,
        "buckets": result_buckets,
        "asset_class": asset_class_plan.buckets,
        "asset_class_total_buy": asset_class_plan.total_buy,
        "asset_class_total_sell": asset_class_plan.total_sell,
        "conflict_note": note,
    }))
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

    fn totals(pairs: &[(&str, f64)]) -> Totals {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    // Ported from tests/test_allocation_debt.py (`manual(total_cash, emergency_total)`).
    fn debt(pairs: &[(&str, f64)], total_cash: f64, emergency_total: f64) -> f64 {
        investable_debt(
            &totals(pairs),
            PyNumber::Float(total_cash),
            PyNumber::Float(emergency_total),
        )
        .as_f64()
    }

    #[test]
    fn sums_debt_and_arbitrage() {
        let t = [
            ("Debt", 1000.0),
            ("Equity - Arbitrage", 500.0),
            ("Large Cap", 9999.0),
        ];
        assert_eq!(debt(&t, 0.0, 0.0), 1500.0);
    }

    #[test]
    fn mf_cash_counts_towards_debt() {
        assert_eq!(debt(&[("Debt", 1000.0), ("Cash", 300.0)], 0.0, 0.0), 1300.0);
    }

    #[test]
    fn savings_and_wallet_cash_excluded() {
        assert_eq!(
            debt(&[("Debt", 1000.0), ("Cash", 700.0)], 500.0, 0.0),
            1200.0
        );
    }

    #[test]
    fn emergency_fund_subtracted() {
        assert_eq!(
            debt(&[("Debt", 1000.0), ("Cash", 100.0)], 100.0, 400.0),
            600.0
        );
    }

    #[test]
    fn negative_mf_cash_reduces_debt() {
        assert_eq!(
            debt(&[("Debt", 1000.0), ("Cash", 450.0)], 500.0, 0.0),
            950.0
        );
    }

    #[test]
    fn clamped_at_zero() {
        assert_eq!(debt(&[("Debt", 100.0)], 0.0, 500.0), 0.0);
    }

    #[test]
    fn missing_keys_default_to_zero() {
        let got = investable_debt(&Totals::new(), PyNumber::Int(0), PyNumber::Int(0));
        assert_eq!(got, PyNumber::Float(0.0));
    }

    #[test]
    fn anchor_ratio_matches_python() {
        // Expected values from CPython 3.14 `_foreign_anchor_ratio`.
        assert_eq!(foreign_anchor_ratio(20.0, 50.0), 0.5);
        assert_eq!(foreign_anchor_ratio(0.0, 50.0), 0.0);
        assert_eq!(foreign_anchor_ratio(20.0, 0.0), 0.5);
        assert_eq!(foreign_anchor_ratio(100.0, 50.0), 0.5);
        assert_eq!(foreign_anchor_ratio(13.0, 26.0), 0.5747126436781609);
        assert_eq!(anchor_note(0.5747126436781609), "57.5% of LC");
    }

    #[test]
    fn rebalance_plan_lands_every_bucket_on_target() {
        let buckets = vec![
            json!({"category": "Equity", "current_value": 600.0, "target_pct": 65.0, "current_pct": 60.0}),
            json!({"category": "Debt", "current_value": 400.0, "target_pct": 35.0, "current_pct": 40.0}),
        ];
        let plan = full_rebalance_plan(buckets, PyNumber::Float(1000.0), Some(100.0));
        assert_eq!(plan.new_pool, PyNumber::Float(1100.0));
        assert_eq!(plan.total_buy, PyNumber::Float(115.0));
        assert_eq!(plan.total_sell, PyNumber::Float(15.0));
        assert_eq!(
            serde_json::to_string(&plan.buckets[1]).unwrap(),
            r#"{"category":"Debt","current_value":400.0,"target_pct":35.0,"current_pct":40.0,"invest":-15.0,"new_value":385.0,"new_pct":35.0,"remaining_drift":0.0}"#
        );
        assert_eq!(
            conflict_note(&plan).as_deref(),
            Some(
                "Asset-class rebalance also calls for: sell ₹15 Debt — the equity-only plan above doesn't cover this."
            )
        );
        let unchanged = full_rebalance_plan(vec![], PyNumber::Int(0), Some(0.0));
        assert_eq!(
            serde_json::to_string(&unchanged.cash_amount).unwrap(),
            "0.0"
        );
        assert_eq!(conflict_note(&unchanged), None);
    }
}
