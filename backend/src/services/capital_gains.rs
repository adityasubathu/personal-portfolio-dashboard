//! Realised capital gains for an Indian financial year, like `app/services/capital_gains.py`:
//! FIFO lot matching and the date-driven tax rules from FY 2020-21 on.
//!
//! - Budget 2024 (23 Jul 2024): equity 15→20% STCG, 10→12.5% LTCG; 24-month LTCG for
//!   hybrid/specified funds.
//! - §50AA (1 Apr 2023): debt funds are always slab rate; hybrid/specified funds bought on or
//!   after that date are slab rate before Budget 2024.
//! - §112A grandfathering: equity lots bought before 1 Feb 2018 use
//!   `max(cost, min(FMV on 31 Jan 2018, sale value))` as cost.
//! - CII is frozen at 2024-25.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::LazyLock;

use chrono::{Datelike, NaiveDate};
use regex::Regex;
use rust_decimal::Decimal;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::num::{py_round, py_round_sum, py_sum, to_f64};
use crate::schemas::capital_gains::{
    AttentionItem, CapitalGainsResponse, CgTotals, GainBucket, IntradayInfo, RealizedLotOut,
};
use crate::time::iso_date;

/// Cost Inflation Index by FY.
const CII: [(&str, i64); 24] = [
    ("2001-02", 100),
    ("2002-03", 105),
    ("2003-04", 109),
    ("2004-05", 113),
    ("2005-06", 117),
    ("2006-07", 122),
    ("2007-08", 129),
    ("2008-09", 137),
    ("2009-10", 148),
    ("2010-11", 167),
    ("2011-12", 184),
    ("2012-13", 200),
    ("2013-14", 220),
    ("2014-15", 240),
    ("2015-16", 254),
    ("2016-17", 264),
    ("2017-18", 272),
    ("2018-19", 280),
    ("2019-20", 289),
    ("2020-21", 301),
    ("2021-22", 317),
    ("2022-23", 331),
    ("2023-24", 348),
    ("2024-25", 363),
];

pub fn cii(fy: &str) -> Option<i64> {
    CII.iter().find(|(k, _)| *k == fy).map(|(_, v)| *v)
}

const BUDGET_2024: NaiveDate = NaiveDate::from_ymd_opt(2024, 7, 23).unwrap();
const DEBT_50AA_BOUNDARY: NaiveDate = NaiveDate::from_ymd_opt(2023, 4, 1).unwrap();

// No trailing \b on these: ETF names in the instrument table are bare tickers that run words
// together (NIFTYBEES, MIDCAPETF, GOLDBEES), and "manufactur" is a deliberate prefix.
static EQUITY_MF_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(equity|elss|index|flexi.?cap|large.?cap|mid.?cap|small.?cap|multi.?cap|aggressive.?hybrid|balanced.?advantage|nifty|sensex|arbitrage|infrastructure|pharma|healthcare|technology|natural.?resources|new.?energy|opportunities|consumption|manufactur|business.?cycle|value|contra|quant|dividend.?yield|focused|special.?situations|financial.?services)",
    )
    .unwrap()
});
static HYBRID_MF_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bmulti.?asset\b").unwrap());
static INTL_FUND_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(nasdaq|fang|hang.?seng|global|international|overseas|world|us\s+equity|us\s+fund|emerging\s+market|asia\s+pacific|europe|china|japan)\b",
    )
    .unwrap()
});
static DEBT_MF_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(debt|liquid|gilt|money.?market|low.?duration|ultra.?short|banking.?and.?psu|credit.?risk|conservative.?hybrid|overnight|savings|floater|dynamic.?bond|short.?duration|medium.?duration|long.?duration|corporate.?bond|psu.?bond)",
    )
    .unwrap()
});
static GOLD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(gold|silver|commodity|precious.?metal)").unwrap());

/// `equity`, `hybrid_mf`, `gold`, `intl_fund`, `debt_mf` or `unknown_mf`, checked in that order
/// against `"<tradingsymbol> <name>"`.
pub fn classify_mf_orientation(name: Option<&str>, tradingsymbol: Option<&str>) -> &'static str {
    let combined = format!("{} {}", tradingsymbol.unwrap_or(""), name.unwrap_or(""));
    if EQUITY_MF_RE.is_match(&combined) {
        "equity"
    } else if HYBRID_MF_RE.is_match(&combined) {
        "hybrid_mf"
    } else if GOLD_RE.is_match(&combined) {
        "gold"
    } else if INTL_FUND_RE.is_match(&combined) {
        "intl_fund"
    } else if DEBT_MF_RE.is_match(&combined) {
        "debt_mf"
    } else {
        "unknown_mf"
    }
}

/// `"2024-25"` → 1 Apr 2024 and 31 Mar 2025. Python's `int(fy[:4])`: `None` where Python
/// raises (a non-numeric prefix, or a year outside `date`'s range).
pub fn fy_to_dates(fy: &str) -> Option<(NaiveDate, NaiveDate)> {
    let head: String = fy.chars().take(4).collect();
    let year: i32 = head.trim().parse().ok()?;
    if !(1..=9998).contains(&year) {
        return None;
    }
    Some((
        NaiveDate::from_ymd_opt(year, 4, 1)?,
        NaiveDate::from_ymd_opt(year + 1, 3, 31)?,
    ))
}

/// Indian FY of a date, e.g. `"2024-25"`. Also the CII key (`_cii_fy` is the same function).
pub fn date_to_fy(d: NaiveDate) -> String {
    let year = if d.month() >= 4 {
        d.year()
    } else {
        d.year() - 1
    };
    let next = (year + 1).to_string();
    let tail = &next[next.len().saturating_sub(2)..];
    format!("{year}-{tail}")
}

/// Full calendar months from `buy` to `sell`.
pub fn holding_months(buy: NaiveDate, sell: NaiveDate) -> i32 {
    let mut months = (sell.year() - buy.year()) * 12 + (sell.month() as i32 - buy.month() as i32);
    if sell.day() < buy.day() {
        months -= 1;
    }
    months
}

/// Tax bucket for one matched lot. `asset_category` is one of `equity`, `debt_mf`, `intl_etf`,
/// `intl_fund`, `gold_etf`, `gold_mf`, `hybrid_mf`, `bond`, `unknown_mf`.
pub fn classify_lot(
    asset_category: &str,
    buy_date: NaiveDate,
    sell_date: NaiveDate,
) -> &'static str {
    let months = holding_months(buy_date, sell_date);
    match asset_category {
        "equity" => {
            let is_lt = months >= 12;
            if sell_date >= BUDGET_2024 {
                if is_lt {
                    "equity_ltcg_125"
                } else {
                    "equity_stcg_20"
                }
            } else if is_lt {
                "equity_ltcg_10"
            } else {
                "equity_stcg_15"
            }
        }
        "debt_mf" | "bond" => "debt_slab",
        "intl_fund" | "gold_mf" | "hybrid_mf" | "gold_etf" | "intl_etf" => {
            if sell_date < BUDGET_2024 {
                if buy_date >= DEBT_50AA_BOUNDARY {
                    return "hybrid_stcg_slab";
                }
                return if months >= 36 {
                    "hybrid_ltcg_20_indexed"
                } else {
                    "hybrid_stcg_slab"
                };
            }
            let threshold = if matches!(asset_category, "gold_etf" | "intl_etf") {
                12
            } else {
                24
            };
            if months >= threshold {
                "hybrid_ltcg_125"
            } else {
                "hybrid_stcg_slab"
            }
        }
        _ => "unknown_mf_slab",
    }
}

const GRANDFATHERING_CUTOFF: NaiveDate = NaiveDate::from_ymd_opt(2018, 2, 1).unwrap();

/// Display label and headline rate per tax bucket. Short/long and §112A membership come from
/// `STCG_KEYS`, `LTCG_KEYS` and `KEYS_112A`.
const BUCKET_META: [(&str, &str, Option<f64>); 9] = [
    ("equity_stcg_15", "Equity STCG (15%) §111A", Some(15.0)),
    ("equity_stcg_20", "Equity STCG (20%) §111A", Some(20.0)),
    ("equity_ltcg_10", "Equity LTCG (10%) §112A", Some(10.0)),
    ("equity_ltcg_125", "Equity LTCG (12.5%) §112A", Some(12.5)),
    ("debt_slab", "Debt / Non-Equity — Slab rate", None),
    ("hybrid_stcg_slab", "Hybrid/Specified MF — Slab rate", None),
    (
        "hybrid_ltcg_20_indexed",
        "Hybrid/Specified MF LTCG (20% + indexation)",
        Some(20.0),
    ),
    (
        "hybrid_ltcg_125",
        "Hybrid/Specified MF LTCG (12.5%)",
        Some(12.5),
    ),
    (
        "unknown_mf_slab",
        "Unclassified MF — Slab (conservative)",
        None,
    ),
];

const STCG_KEYS: [&str; 5] = [
    "equity_stcg_15",
    "equity_stcg_20",
    "debt_slab",
    "hybrid_stcg_slab",
    "unknown_mf_slab",
];
const LTCG_KEYS: [&str; 4] = [
    "equity_ltcg_10",
    "equity_ltcg_125",
    "hybrid_ltcg_20_indexed",
    "hybrid_ltcg_125",
];
const KEYS_112A: [&str; 2] = ["equity_ltcg_10", "equity_ltcg_125"];

const MISSING_COST_BASIS_REASON: &str = "Sell exceeds tracked buys — position likely predates \
     tradebook import or a corporate action (split/bonus) is untracked.";

/// Python's `min(a, b)`: `a` unless `b < a`.
fn py_min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

/// Python's `max(a, b)`: `a` unless `b > a`.
fn py_max(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

/// One trade as `_fifo_match` sees it (floats already converted).
#[derive(Debug, Clone)]
pub struct CgTrade {
    pub trade_date: NaiveDate,
    pub trade_type: String,
    pub quantity: f64,
    pub price: f64,
    pub brokerage: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RealizedLot {
    pub symbol: String,
    pub name: Option<String>,
    pub asset_category: &'static str,
    pub buy_date: NaiveDate,
    pub sell_date: NaiveDate,
    pub qty: f64,
    /// Effective cost after grandfathering and indexation.
    pub buy_value: f64,
    pub sell_value: f64,
    /// Apportioned brokerage, buy side plus sell side.
    pub expenses: f64,
    pub gain: f64,
    pub holding_days: i64,
    pub tax_bucket: &'static str,
    pub flags: Vec<&'static str>,
}

struct BuySlot {
    trade_date: NaiveDate,
    qty_remaining: f64,
    price: f64,
    brokerage_per_unit: f64,
}

/// FIFO-match one instrument's trades (ordered by date, id). Same-day buys and sells net off
/// as intraday first; the net buy joins the queue and the net sell consumes it. A sell beyond
/// the queue becomes a `missing_cost_basis` attention item.
pub fn fifo_match(
    sorted_trades: &[CgTrade],
    symbol: &str,
    name: Option<&str>,
    asset_category: &'static str,
    fmv_jan2018: Option<f64>,
) -> (Vec<RealizedLot>, Vec<AttentionItem>, IntradayInfo) {
    let mut by_date: BTreeMap<NaiveDate, Vec<&CgTrade>> = BTreeMap::new();
    for t in sorted_trades {
        by_date.entry(t.trade_date).or_default().push(t);
    }

    let mut intraday_trade_count = 0_i64;
    let mut intraday_pnl = 0.0_f64;
    let mut buy_queue: VecDeque<BuySlot> = VecDeque::new();
    let mut realized = Vec::new();
    let mut attention = Vec::new();

    for (d, day) in by_date {
        let buys: Vec<&CgTrade> = day
            .iter()
            .copied()
            .filter(|t| t.trade_type == "BUY")
            .collect();
        let sells: Vec<&CgTrade> = day
            .iter()
            .copied()
            .filter(|t| t.trade_type == "SELL")
            .collect();
        let value_sum = |ts: &[&CgTrade]| py_sum(ts.iter().map(|t| t.quantity * t.price));

        let total_buy_qty = py_sum(buys.iter().map(|t| t.quantity));
        let total_sell_qty = py_sum(sells.iter().map(|t| t.quantity));
        let intra_qty = py_min(total_buy_qty, total_sell_qty);

        if intra_qty > 1e-6 {
            intraday_trade_count += (buys.len() + sells.len()) as i64;
            let avg_buy_p = if total_buy_qty != 0.0 {
                value_sum(&buys) / total_buy_qty
            } else {
                0.0
            };
            let avg_sell_p = if total_sell_qty != 0.0 {
                value_sum(&sells) / total_sell_qty
            } else {
                0.0
            };
            intraday_pnl += intra_qty * (avg_sell_p - avg_buy_p);
        }

        let net_buy_qty = total_buy_qty - intra_qty;
        if net_buy_qty > 1e-6 && !buys.is_empty() {
            buy_queue.push_back(BuySlot {
                trade_date: d,
                qty_remaining: net_buy_qty,
                price: value_sum(&buys) / total_buy_qty,
                brokerage_per_unit: py_sum(buys.iter().map(|t| t.brokerage)) / total_buy_qty,
            });
        }

        let net_sell_qty = total_sell_qty - intra_qty;
        if net_sell_qty < 1e-6 {
            continue;
        }
        let avg_sell_price = value_sum(&sells) / total_sell_qty;
        let avg_sell_brok = py_sum(sells.iter().map(|t| t.brokerage)) / total_sell_qty;

        let mut qty_to_match = net_sell_qty;
        while qty_to_match > 1e-6 {
            let Some(front) = buy_queue.front_mut() else {
                attention.push(AttentionItem {
                    symbol: symbol.to_string(),
                    name: name.map(str::to_string),
                    asset_category: asset_category.to_string(),
                    sell_date: iso_date(d),
                    qty: py_round(qty_to_match, 6),
                    sell_value: py_round(qty_to_match * avg_sell_price, 2),
                    flags: vec!["missing_cost_basis".to_string()],
                    reason: MISSING_COST_BASIS_REASON.to_string(),
                });
                break;
            };

            let matched = py_min(qty_to_match, front.qty_remaining);
            let raw_buy_value = matched * front.price;
            let sell_value = matched * avg_sell_price;
            let expenses = matched * (front.brokerage_per_unit + avg_sell_brok);
            let mut flags = Vec::new();

            let mut effective_buy_value = raw_buy_value;
            let months = holding_months(front.trade_date, d);
            if asset_category == "equity"
                && front.trade_date < GRANDFATHERING_CUTOFF
                && months >= 12
            {
                if let Some(fmv) = fmv_jan2018 {
                    let fmv_portion = matched * fmv;
                    let lower_of = py_min(fmv_portion, sell_value);
                    effective_buy_value = py_max(raw_buy_value, lower_of);
                    if effective_buy_value != raw_buy_value {
                        flags.push("grandfathered");
                    }
                } else {
                    flags.push("grandfathering_fmv_unavailable");
                }
            }

            let tax_bucket = classify_lot(asset_category, front.trade_date, d);
            if tax_bucket == "hybrid_ltcg_20_indexed" {
                let buy_cii = cii(&date_to_fy(front.trade_date)).unwrap_or(100);
                let sell_cii = cii(&date_to_fy(d)).unwrap_or(363);
                effective_buy_value *= sell_cii as f64 / buy_cii as f64;
            }

            let gain = sell_value - effective_buy_value - expenses;
            realized.push(RealizedLot {
                symbol: symbol.to_string(),
                name: name.map(str::to_string),
                asset_category,
                buy_date: front.trade_date,
                sell_date: d,
                qty: matched,
                buy_value: effective_buy_value,
                sell_value,
                expenses,
                gain,
                holding_days: (d - front.trade_date).num_days(),
                tax_bucket,
                flags,
            });

            front.qty_remaining -= matched;
            if front.qty_remaining < 1e-6 {
                buy_queue.pop_front();
            }
            qty_to_match -= matched;
        }
    }

    let intraday = IntradayInfo {
        trades: intraday_trade_count,
        pnl: py_round(intraday_pnl, 2),
    };
    (realized, attention, intraday)
}

/// Per-bucket taxable amounts after set-off and the §112A exemption. `bucket_gains` is in
/// first-seen order, which is also the output order.
///
/// Set-off: STCL against STCG, the rest of STCL against LTCG, LTCL against LTCG. The §112A
/// exemption (₹1,25,000 from FY 2024-25, ₹1,00,000 before) applies to the equity share of the
/// LTCG left after set-off.
pub fn apply_setoff(bucket_gains: &[(&str, f64)], fy: &str) -> Vec<GainBucket> {
    let limit_112a = if fy >= "2024-25" {
        125_000.0
    } else {
        100_000.0
    };
    let sum_where = |keys: &[&str], positive: bool| {
        py_sum(
            bucket_gains
                .iter()
                .filter(|(k, v)| keys.contains(k) && if positive { *v > 0.0 } else { *v < 0.0 })
                .map(|(_, v)| *v),
        )
    };

    let total_stcg = sum_where(&STCG_KEYS, true);
    let total_stcl = sum_where(&STCG_KEYS, false).abs();
    let total_ltcg = sum_where(&LTCG_KEYS, true);
    let total_ltcl = sum_where(&LTCG_KEYS, false).abs();

    let stcl_on_stcg = py_min(total_stcl, total_stcg);
    let remaining_stcl = total_stcl - stcl_on_stcg;
    let available_ltcg = py_max(0.0, total_ltcg - total_ltcl);
    let stcl_on_ltcg = py_min(remaining_stcl, available_ltcg);
    let remaining_ltcg_after_all = py_max(0.0, available_ltcg - stcl_on_ltcg);

    let net_112a = sum_where(&KEYS_112A, true);
    let fraction_112a = if total_ltcg > 0.0 {
        net_112a / total_ltcg
    } else {
        0.0
    };
    let exemption = py_min(limit_112a, remaining_ltcg_after_all * fraction_112a);

    let mut result = Vec::new();
    for (key, gross_gain) in bucket_gains {
        let (key, gross_gain) = (*key, *gross_gain);
        if gross_gain == 0.0 {
            continue;
        }
        let (label, rate) = BUCKET_META
            .iter()
            .find(|(k, _, _)| *k == key)
            .map_or((key, None), |(_, label, rate)| (*label, *rate));

        let mut setoff_applied = 0.0;
        let mut exemption_applied = 0.0;
        if gross_gain > 0.0 {
            if STCG_KEYS.contains(&key) && total_stcg > 0.0 {
                setoff_applied = stcl_on_stcg * (gross_gain / total_stcg);
            } else if KEYS_112A.contains(&key) && net_112a > 0.0 {
                exemption_applied = exemption * (gross_gain / net_112a);
                setoff_applied = if total_ltcg > 0.0 {
                    (total_ltcl + stcl_on_ltcg) * (gross_gain / total_ltcg)
                } else {
                    0.0
                };
            } else if LTCG_KEYS.contains(&key) && total_ltcg > 0.0 {
                setoff_applied = (total_ltcl + stcl_on_ltcg) * (gross_gain / total_ltcg);
            }
        }

        let taxable = py_max(0.0, gross_gain - setoff_applied - exemption_applied);
        result.push(GainBucket {
            key: key.to_string(),
            label: label.to_string(),
            gross_gain: py_round(gross_gain, 2),
            setoff_applied: py_round(setoff_applied, 2),
            exemption_applied: py_round(exemption_applied, 2),
            taxable: py_round(taxable, 2),
            rate,
            est_tax: rate.map(|r| py_round(taxable * r / 100.0, 2)),
        });
    }
    result
}

const GRANDFATHERING_FMV_DATE: NaiveDate = NaiveDate::from_ymd_opt(2018, 1, 31).unwrap();
/// Start of FY 2020-21, the earliest FY `/years` offers.
const FY_FLOOR_START: NaiveDate = NaiveDate::from_ymd_opt(2020, 4, 1).unwrap();

/// FYs with at least one SELL trade, from FY 2020-21 on, ascending.
pub async fn get_available_fys(pool: &PgPool) -> AppResult<Vec<String>> {
    let dates: Vec<(NaiveDate,)> =
        sqlx::query_as("SELECT DISTINCT trade_date FROM trades WHERE trade_type = 'SELL'")
            .fetch_all(pool)
            .await?;
    let fys: BTreeSet<String> = dates
        .into_iter()
        .filter(|(d,)| *d >= FY_FLOOR_START)
        .map(|(d,)| date_to_fy(d))
        .collect();
    Ok(fys.into_iter().collect())
}

#[derive(sqlx::FromRow)]
struct TradeInstrumentRow {
    trade_date: NaiveDate,
    trade_type: String,
    quantity: Decimal,
    price: Decimal,
    brokerage: Option<Decimal>,
    instrument_id: i32,
    instrument_type: String,
    name: Option<String>,
    tradingsymbol: Option<String>,
}

/// Tax category of an instrument: `STOCK` → equity; `ETF` and `MF` by name keywords; `BOND`.
fn asset_category(
    instrument_type: &str,
    name: Option<&str>,
    tradingsymbol: Option<&str>,
) -> &'static str {
    match instrument_type {
        "STOCK" => "equity",
        "ETF" => match classify_mf_orientation(name, tradingsymbol) {
            "equity" => "equity",
            "gold" => "gold_etf",
            "intl_fund" => "intl_etf",
            "hybrid_mf" => "hybrid_mf",
            _ => "debt_mf",
        },
        "BOND" => "bond",
        "MF" => match classify_mf_orientation(name, tradingsymbol) {
            "gold" => "gold_mf",
            other => other,
        },
        _ => "equity",
    }
}

/// Realised gains for one FY (e.g. `"2024-25"`). Every trade in history is FIFO-matched, so
/// cost bases from earlier years are right; only lots sold inside the FY are reported.
pub async fn get_capital_gains(pool: &PgPool, fy: &str) -> AppResult<CapitalGainsResponse> {
    let (fy_start, fy_end) = fy_to_dates(fy)
        .ok_or_else(|| AppError::Internal(format!("invalid financial year: {fy:?}")))?;

    let rows: Vec<TradeInstrumentRow> = sqlx::query_as(
        "SELECT trades.trade_date, trades.trade_type, trades.quantity, trades.price, \
         trades.brokerage, instruments.id AS instrument_id, instruments.instrument_type, \
         instruments.name, instruments.tradingsymbol \
         FROM trades JOIN instruments ON trades.instrument_id = instruments.id \
         ORDER BY trades.instrument_id, trades.trade_date, trades.id",
    )
    .fetch_all(pool)
    .await?;

    let mut grandfather_ids: Vec<i32> = rows
        .iter()
        .filter(|r| {
            matches!(r.instrument_type.as_str(), "STOCK" | "ETF")
                && r.trade_date < GRANDFATHERING_CUTOFF
        })
        .map(|r| r.instrument_id)
        .collect();
    grandfather_ids.sort_unstable();
    grandfather_ids.dedup();
    let mut fmv_map: HashMap<i32, f64> = HashMap::new();
    if !grandfather_ids.is_empty() {
        let closes: Vec<(Option<i32>, Decimal)> = sqlx::query_as(
            "SELECT instrument_id, close FROM price_history \
             WHERE instrument_id = ANY($1) AND price_date = $2",
        )
        .bind(&grandfather_ids)
        .bind(GRANDFATHERING_FMV_DATE)
        .fetch_all(pool)
        .await?;
        for (id, close) in closes {
            if let Some(id) = id {
                fmv_map.insert(id, to_f64(close));
            }
        }
    }

    let (start_iso, end_iso) = (iso_date(fy_start), iso_date(fy_end));
    let mut all_realized: Vec<RealizedLot> = Vec::new();
    let mut all_attention: Vec<AttentionItem> = Vec::new();
    let mut intraday_totals = IntradayInfo {
        trades: 0,
        pnl: 0.0,
    };
    for group in rows.chunk_by(|a, b| a.instrument_id == b.instrument_id) {
        let first = &group[0];
        let trades = group
            .iter()
            .map(|r| {
                let brokerage = r.brokerage.ok_or_else(|| {
                    AppError::Internal(
                        "float() argument must be a string or a real number, not 'NoneType'".into(),
                    )
                })?;
                Ok(CgTrade {
                    trade_date: r.trade_date,
                    trade_type: r.trade_type.clone(),
                    quantity: to_f64(r.quantity),
                    price: to_f64(r.price),
                    brokerage: to_f64(brokerage),
                })
            })
            .collect::<AppResult<Vec<CgTrade>>>()?;

        let name = first.name.as_deref();
        let tradingsymbol = first.tradingsymbol.as_deref();
        let category = asset_category(&first.instrument_type, name, tradingsymbol);
        let symbol = tradingsymbol
            .filter(|s| !s.is_empty())
            .or(name.filter(|s| !s.is_empty()))
            .map_or_else(|| first.instrument_id.to_string(), str::to_string);
        let fmv = fmv_map.get(&first.instrument_id).copied();

        let (realized, attention, intraday) = fifo_match(&trades, &symbol, name, category, fmv);
        all_realized.extend(
            realized
                .into_iter()
                .filter(|lot| fy_start <= lot.sell_date && lot.sell_date <= fy_end),
        );
        all_attention.extend(
            attention
                .into_iter()
                .filter(|a| start_iso <= a.sell_date && a.sell_date <= end_iso),
        );
        intraday_totals.trades += intraday.trades;
        intraday_totals.pnl = py_round(intraday_totals.pnl + intraday.pnl, 2);
    }

    let mut bucket_gains: Vec<(&str, f64)> = Vec::new();
    for lot in &all_realized {
        match bucket_gains.iter_mut().find(|(k, _)| *k == lot.tax_bucket) {
            Some((_, gain)) => *gain += lot.gain,
            None => bucket_gains.push((lot.tax_bucket, 0.0 + lot.gain)),
        }
    }
    let buckets = apply_setoff(&bucket_gains, fy);

    let total_gross = py_round_sum(all_realized.iter().map(|lot| lot.gain), 2);
    let total_est_tax = py_round_sum(buckets.iter().filter_map(|b| b.est_tax), 2);

    all_realized.sort_by(|a, b| (a.sell_date, &a.symbol).cmp(&(b.sell_date, &b.symbol)));
    let lots = all_realized
        .into_iter()
        .map(|lot| RealizedLotOut {
            symbol: lot.symbol,
            name: lot.name,
            asset_category: lot.asset_category.to_string(),
            buy_date: iso_date(lot.buy_date),
            sell_date: iso_date(lot.sell_date),
            qty: py_round(lot.qty, 4),
            buy_value: py_round(lot.buy_value, 2),
            sell_value: py_round(lot.sell_value, 2),
            expenses: py_round(lot.expenses, 2),
            gain: py_round(lot.gain, 2),
            holding_days: lot.holding_days,
            tax_bucket: lot.tax_bucket.to_string(),
            flags: lot.flags.iter().map(|f| f.to_string()).collect(),
        })
        .collect();

    Ok(CapitalGainsResponse {
        fy: fy.to_string(),
        buckets,
        lots,
        intraday: intraday_totals,
        attention: all_attention,
        totals: CgTotals {
            gross_gain: total_gross,
            est_tax: total_est_tax,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(raw: &str) -> NaiveDate {
        NaiveDate::parse_from_str(raw, "%Y-%m-%d").unwrap()
    }

    fn lot_bucket(category: &str, buy: &str, sell: &str) -> &'static str {
        classify_lot(category, date(buy), date(sell))
    }

    // Ported from tests/test_capital_gains.py.

    #[test]
    fn holding_months_cases() {
        assert_eq!(holding_months(date("2023-01-15"), date("2024-01-15")), 12);
        assert_eq!(holding_months(date("2023-01-15"), date("2024-01-14")), 11);
        assert_eq!(holding_months(date("2024-01-01"), date("2024-01-31")), 0);
        assert_eq!(holding_months(date("2022-04-15"), date("2023-04-15")), 12);
    }

    #[test]
    fn equity_classification() {
        assert_eq!(
            lot_bucket("equity", "2024-01-22", "2024-07-22"),
            "equity_stcg_15"
        );
        assert_eq!(
            lot_bucket("equity", "2023-06-01", "2024-07-22"),
            "equity_ltcg_10"
        );
        assert_eq!(
            lot_bucket("equity", "2024-01-23", "2024-07-23"),
            "equity_stcg_20"
        );
        assert_eq!(
            lot_bucket("equity", "2023-06-01", "2024-07-23"),
            "equity_ltcg_125"
        );
        assert_eq!(
            lot_bucket("equity", "2023-07-01", "2024-07-01"),
            "equity_ltcg_10"
        );
        assert_eq!(
            lot_bucket("equity", "2023-07-23", "2024-07-23"),
            "equity_ltcg_125"
        );
        assert_eq!(
            lot_bucket("equity", "2023-08-01", "2024-07-01"),
            "equity_stcg_15"
        );
    }

    #[test]
    fn debt_mf_is_always_slab() {
        for (buy, sell) in [
            ("2023-04-01", "2025-01-01"),
            ("2023-03-31", "2024-07-22"),
            ("2021-01-01", "2024-07-22"),
            ("2023-03-31", "2024-07-23"),
            ("2022-01-01", "2024-07-23"),
            ("2021-07-22", "2024-07-22"),
            ("2022-07-23", "2024-07-23"),
        ] {
            assert_eq!(
                lot_bucket("debt_mf", buy, sell),
                "debt_slab",
                "{buy} → {sell}"
            );
        }
        assert_eq!(holding_months(date("2021-07-22"), date("2024-07-22")), 36);
        assert_eq!(holding_months(date("2022-07-23"), date("2024-07-23")), 24);
    }

    #[test]
    fn bonds_are_always_slab() {
        for (buy, sell) in [
            ("2024-05-01", "2024-07-22"),
            ("2023-01-01", "2024-07-22"),
            ("2024-05-01", "2024-07-23"),
            ("2023-01-01", "2024-07-23"),
        ] {
            assert_eq!(lot_bucket("bond", buy, sell), "debt_slab", "{buy} → {sell}");
        }
    }

    #[test]
    fn intl_etf_classification() {
        assert_eq!(
            lot_bucket("intl_etf", "2023-04-01", "2024-07-22"),
            "hybrid_stcg_slab"
        );
        assert_eq!(
            lot_bucket("intl_etf", "2020-01-01", "2024-07-22"),
            "hybrid_ltcg_20_indexed"
        );
        assert_eq!(
            lot_bucket("intl_etf", "2023-09-01", "2024-07-23"),
            "hybrid_stcg_slab"
        );
        assert_eq!(
            lot_bucket("intl_etf", "2023-06-01", "2024-07-23"),
            "hybrid_ltcg_125"
        );
        assert_eq!(holding_months(date("2023-07-23"), date("2024-07-23")), 12);
        assert_eq!(
            lot_bucket("intl_etf", "2023-07-23", "2024-07-23"),
            "hybrid_ltcg_125"
        );
    }

    #[test]
    fn intl_fund_classification() {
        assert_eq!(
            lot_bucket("intl_fund", "2023-04-01", "2024-07-22"),
            "hybrid_stcg_slab"
        );
        assert_eq!(
            lot_bucket("intl_fund", "2022-01-01", "2024-07-22"),
            "hybrid_stcg_slab"
        );
        assert_eq!(
            lot_bucket("intl_fund", "2020-01-01", "2024-07-22"),
            "hybrid_ltcg_20_indexed"
        );
        assert_eq!(
            lot_bucket("intl_fund", "2023-06-01", "2024-07-23"),
            "hybrid_stcg_slab"
        );
        assert_eq!(
            lot_bucket("intl_fund", "2022-06-01", "2024-07-23"),
            "hybrid_ltcg_125"
        );
        // 13 months: the listed ETF is long-term, the fund-of-funds is not.
        assert_eq!(
            lot_bucket("intl_etf", "2023-06-01", "2024-07-23"),
            "hybrid_ltcg_125"
        );
        assert_eq!(
            lot_bucket("intl_fund", "2023-06-01", "2024-07-23"),
            "hybrid_stcg_slab"
        );
    }

    #[test]
    fn gold_etf_classification() {
        assert_eq!(
            lot_bucket("gold_etf", "2023-04-01", "2024-07-22"),
            "hybrid_stcg_slab"
        );
        assert_eq!(
            lot_bucket("gold_etf", "2020-01-01", "2024-07-22"),
            "hybrid_ltcg_20_indexed"
        );
        assert_eq!(
            lot_bucket("gold_etf", "2023-09-01", "2024-07-23"),
            "hybrid_stcg_slab"
        );
        assert_eq!(
            lot_bucket("gold_etf", "2023-06-01", "2024-07-23"),
            "hybrid_ltcg_125"
        );
        assert_eq!(
            lot_bucket("gold_etf", "2023-07-23", "2024-07-23"),
            "hybrid_ltcg_125"
        );
    }

    #[test]
    fn gold_mf_classification() {
        assert_eq!(
            lot_bucket("gold_mf", "2023-04-01", "2024-07-22"),
            "hybrid_stcg_slab"
        );
        assert_eq!(
            lot_bucket("gold_mf", "2020-01-01", "2024-07-22"),
            "hybrid_ltcg_20_indexed"
        );
        assert_eq!(
            lot_bucket("gold_mf", "2023-06-01", "2024-07-23"),
            "hybrid_stcg_slab"
        );
        assert_eq!(
            lot_bucket("gold_mf", "2022-06-01", "2024-07-23"),
            "hybrid_ltcg_125"
        );
        assert_eq!(
            lot_bucket("gold_etf", "2023-06-01", "2024-07-23"),
            "hybrid_ltcg_125"
        );
        assert_eq!(
            lot_bucket("gold_mf", "2023-06-01", "2024-07-23"),
            "hybrid_stcg_slab"
        );
    }

    #[test]
    fn unknown_category_is_conservative_slab() {
        assert_eq!(
            lot_bucket("unknown_mf", "2015-01-01", "2024-07-23"),
            "unknown_mf_slab"
        );
    }

    #[test]
    fn cii_and_fy_helpers() {
        assert_eq!(date_to_fy(date("2024-04-01")), "2024-25");
        assert_eq!(date_to_fy(date("2024-03-31")), "2023-24");
        assert_eq!(date_to_fy(date("2020-04-01")), "2020-21");
        assert_eq!(date_to_fy(date("2024-07-23")), "2024-25");
        assert_eq!(date_to_fy(date("2021-04-01")), "2021-22");
        assert_eq!(date_to_fy(date("2099-06-01")), "2099-00");
        assert_eq!(cii("2020-21"), Some(301));
        assert_eq!(cii("2024-25"), Some(363));
        assert_eq!(cii("2025-26"), None);
    }

    #[test]
    fn fy_to_dates_follows_python_int_of_the_first_four_chars() {
        assert_eq!(
            fy_to_dates("2024-25"),
            Some((date("2024-04-01"), date("2025-03-31")))
        );
        assert_eq!(
            fy_to_dates("2024"),
            Some((date("2024-04-01"), date("2025-03-31")))
        );
        assert_eq!(
            fy_to_dates("2024-99"),
            Some((date("2024-04-01"), date("2025-03-31")))
        );
        assert_eq!(
            fy_to_dates(" 202-1"),
            Some((date("0202-04-01"), date("0203-03-31")))
        );
        assert_eq!(fy_to_dates("abcd"), None);
        assert_eq!(fy_to_dates(""), None);
        assert_eq!(fy_to_dates("0000-01"), None);
        assert_eq!(fy_to_dates("9999-00"), None);
    }

    #[test]
    fn mf_orientation_keywords() {
        let o = |name: Option<&str>, sym: Option<&str>| classify_mf_orientation(name, sym);
        assert_eq!(o(Some("Axis Bluechip Equity Fund"), None), "equity");
        assert_eq!(o(Some("Mirae Asset ELSS Tax Saver Fund"), None), "equity");
        assert_eq!(o(None, Some("NIFTYBEES")), "equity");
        assert_eq!(o(Some("Mirae Nifty 50 ETF"), None), "equity");
        for t in ["NIFTYBEES", "MIDCAPETF"] {
            assert_eq!(o(Some(t), Some(t)), "equity", "{t}");
        }
        for t in ["GOLDBEES", "GOLDCASE", "SILVERIETF"] {
            assert_eq!(o(Some(t), Some(t)), "gold", "{t}");
        }
        for t in ["LIQUIDBEES", "LIQUIDCASE"] {
            assert_eq!(o(Some(t), Some(t)), "debt_mf", "{t}");
        }
        assert_eq!(o(Some("HDFC Liquid Fund"), None), "debt_mf");
        assert_eq!(o(Some("Kotak Gilt Fund"), None), "debt_mf");
        assert_eq!(o(Some("SBI Overnight Fund"), None), "debt_mf");
        assert_eq!(o(Some("SBI Magnum Fund"), None), "unknown_mf");
        for name in [
            "Aditya Birla Sun Life Special Opportunities Fund",
            "QUANT INFRASTRUCTURE FUND - DIRECT PLAN",
            "ICICI PRUDENTIAL TECHNOLOGY FUND - DIRECT PLAN",
            "DSP NATURAL RESOURCES AND NEW ENERGY FUND",
            "Kotak Manufacturing Fund",
        ] {
            assert_eq!(o(Some(name), None), "equity", "{name}");
        }
        assert_eq!(
            o(Some("Motilal Oswal Nasdaq 100 ETF"), Some("MON100")),
            "intl_fund"
        );
        assert_eq!(o(Some("Mirae Asset NYSE FANG Plus ETF"), None), "intl_fund");
        assert_eq!(o(Some("SBI Gold ETF"), None), "gold");
        assert_eq!(o(Some("HDFC Gold Fund"), None), "gold");
        assert_eq!(o(Some("Nippon India Silver ETF"), None), "gold");
        assert_eq!(o(Some("DSP World Gold Fund"), None), "gold");
        assert_eq!(
            o(Some("ICICI Prudential Multi Asset Fund"), None),
            "hybrid_mf"
        );
    }

    fn trade(trade_date: &str, trade_type: &str, qty: f64, price: f64, brokerage: f64) -> CgTrade {
        CgTrade {
            trade_date: date(trade_date),
            trade_type: trade_type.into(),
            quantity: qty,
            price,
            brokerage,
        }
    }

    fn realized(
        trades: &[CgTrade],
        category: &'static str,
        fmv: Option<f64>,
    ) -> (Vec<RealizedLot>, Vec<AttentionItem>, IntradayInfo) {
        fifo_match(trades, "TEST", None, category, fmv)
    }

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-6 * b.abs().max(1e-12)
    }

    #[test]
    fn fifo_simple_buy_sell() {
        let trades = [
            trade("2023-01-01", "BUY", 10.0, 100.0, 0.0),
            trade("2024-02-01", "SELL", 10.0, 150.0, 0.0),
        ];
        let (lots, _, intraday) = realized(&trades, "equity", None);
        assert_eq!(lots.len(), 1);
        assert_eq!(lots[0].qty, 10.0);
        assert!(approx(lots[0].buy_value, 1000.0));
        assert!(approx(lots[0].sell_value, 1500.0));
        assert!(approx(lots[0].gain, 500.0));
        assert_eq!(lots[0].tax_bucket, "equity_ltcg_10");
        assert_eq!(intraday.trades, 0);
    }

    #[test]
    fn fifo_partial_lot() {
        let trades = [
            trade("2023-01-01", "BUY", 10.0, 100.0, 0.0),
            trade("2024-02-01", "SELL", 4.0, 150.0, 0.0),
        ];
        let (lots, _, _) = realized(&trades, "equity", None);
        assert_eq!(lots.len(), 1);
        assert!(approx(lots[0].qty, 4.0));
        assert!(approx(lots[0].buy_value, 400.0));
        assert!(approx(lots[0].gain, 200.0));
    }

    #[test]
    fn fifo_multi_lot_sell() {
        let trades = [
            trade("2022-01-01", "BUY", 5.0, 100.0, 0.0),
            trade("2023-06-01", "BUY", 5.0, 120.0, 0.0),
            trade("2024-02-01", "SELL", 8.0, 150.0, 0.0),
        ];
        let (lots, _, _) = realized(&trades, "equity", None);
        assert_eq!(lots.len(), 2);
        assert!(approx(lots[0].qty, 5.0));
        assert!(approx(lots[0].buy_value, 500.0));
        assert!(approx(lots[1].qty, 3.0));
        assert!(approx(lots[1].buy_value, 360.0));
    }

    #[test]
    fn fifo_missing_cost_basis() {
        let trades = [trade("2024-02-01", "SELL", 10.0, 150.0, 0.0)];
        let (lots, attention, _) = realized(&trades, "equity", None);
        assert!(lots.is_empty());
        assert_eq!(attention.len(), 1);
        assert_eq!(attention[0].flags, ["missing_cost_basis"]);
        assert_eq!(attention[0].sell_date, "2024-02-01");
        assert_eq!(attention[0].qty, 10.0);
        assert_eq!(attention[0].sell_value, 1500.0);
    }

    #[test]
    fn fifo_brokerage_apportioned() {
        let trades = [
            trade("2023-01-01", "BUY", 10.0, 100.0, 20.0),
            trade("2024-02-01", "SELL", 10.0, 150.0, 30.0),
        ];
        let (lots, _, _) = realized(&trades, "equity", None);
        assert!(approx(lots[0].expenses, 50.0));
        assert!(approx(lots[0].gain, 450.0));
    }

    #[test]
    fn fifo_intraday_detection() {
        let trades = [
            trade("2024-01-01", "BUY", 10.0, 100.0, 0.0),
            trade("2024-01-01", "SELL", 10.0, 110.0, 0.0),
        ];
        let (lots, _, intraday) = realized(&trades, "equity", None);
        assert!(lots.is_empty());
        assert_eq!(intraday.trades, 2);
        assert!(approx(intraday.pnl, 100.0));
    }

    #[test]
    fn fifo_intraday_partial_then_fifo() {
        let trades = [
            trade("2024-01-01", "BUY", 10.0, 100.0, 0.0),
            trade("2024-01-01", "SELL", 6.0, 110.0, 0.0),
            trade("2024-08-01", "SELL", 4.0, 120.0, 0.0),
        ];
        let (lots, _, intraday) = realized(&trades, "equity", None);
        assert_eq!(intraday.trades, 2);
        assert_eq!(lots.len(), 1);
        assert!(approx(lots[0].qty, 4.0));
        assert!(approx(lots[0].sell_value, 480.0));
    }

    fn one_share(buy: &str, buy_price: f64, sell: &str, sell_price: f64) -> [CgTrade; 2] {
        [
            trade(buy, "BUY", 1.0, buy_price, 0.0),
            trade(sell, "SELL", 1.0, sell_price, 0.0),
        ]
    }

    #[test]
    fn grandfathering_rules() {
        let trades = [
            trade("2018-02-01", "BUY", 10.0, 100.0, 0.0),
            trade("2024-01-01", "SELL", 10.0, 200.0, 0.0),
        ];
        let (lots, _, _) = realized(&trades, "equity", None);
        assert!(!lots[0].flags.contains(&"grandfathered"));

        let (lots, _, _) = realized(
            &one_share("2017-06-01", 100.0, "2024-01-01", 200.0),
            "equity",
            Some(150.0),
        );
        assert!(approx(lots[0].buy_value, 150.0));
        assert!(approx(lots[0].gain, 50.0));
        assert!(lots[0].flags.contains(&"grandfathered"));

        let (lots, _, _) = realized(
            &one_share("2017-06-01", 100.0, "2024-01-01", 200.0),
            "equity",
            Some(250.0),
        );
        assert!(approx(lots[0].buy_value, 200.0));
        assert!(lots[0].gain.abs() < 1e-9);

        let (lots, _, _) = realized(
            &one_share("2017-06-01", 180.0, "2024-01-01", 200.0),
            "equity",
            Some(150.0),
        );
        assert!(approx(lots[0].buy_value, 180.0));

        let (lots, _, _) = realized(
            &one_share("2017-06-01", 100.0, "2024-01-01", 200.0),
            "equity",
            None,
        );
        assert!(lots[0].flags.contains(&"grandfathering_fmv_unavailable"));

        let (lots, _, _) = realized(
            &one_share("2017-06-01", 100.0, "2018-03-01", 200.0),
            "equity",
            Some(300.0),
        );
        assert!(!lots[0].flags.contains(&"grandfathered"));
    }

    #[test]
    fn hybrid_indexation() {
        let trades = one_share("2020-04-01", 1000.0, "2024-04-01", 1400.0);
        let (lots, _, _) = fifo_match(&trades, "GOLDFUND", None, "gold_mf", None);
        assert_eq!(lots[0].tax_bucket, "hybrid_ltcg_20_indexed");
        let expected = 1000.0 * (363.0 / 301.0);
        assert!((lots[0].buy_value - expected).abs() <= 1e-4 * expected);
        assert!((lots[0].gain - (1400.0 - expected)).abs() <= 1e-4 * (1400.0 - expected));

        let (lots, _, _) = fifo_match(&trades, "DEBT", None, "debt_mf", None);
        assert_eq!(lots[0].tax_bucket, "debt_slab");
        assert!(approx(lots[0].buy_value, 1000.0));
        assert!(approx(lots[0].gain, 400.0));
    }

    fn setoff(gains: &[(&str, f64)], fy: &str) -> Vec<GainBucket> {
        apply_setoff(gains, fy)
    }

    fn bucket<'a>(buckets: &'a [GainBucket], key: &str) -> &'a GainBucket {
        buckets.iter().find(|b| b.key == key).unwrap()
    }

    #[test]
    fn setoff_rules() {
        let r = setoff(
            &[("equity_stcg_20", 10_000.0), ("equity_stcg_15", -4_000.0)],
            "2024-25",
        );
        assert!((bucket(&r, "equity_stcg_20").taxable - 6_000.0).abs() <= 1.0);
        assert_eq!(bucket(&r, "equity_stcg_15").taxable, 0.0);

        let r = setoff(
            &[("equity_stcg_20", -5_000.0), ("hybrid_ltcg_125", 200_000.0)],
            "2024-25",
        );
        assert!((bucket(&r, "hybrid_ltcg_125").taxable - 195_000.0).abs() <= 1.0);

        let r = setoff(
            &[
                ("hybrid_ltcg_20_indexed", -5_000.0),
                ("equity_stcg_15", 10_000.0),
                ("hybrid_ltcg_125", 50_000.0),
            ],
            "2024-25",
        );
        assert!(approx(bucket(&r, "equity_stcg_15").taxable, 10_000.0));
        assert!((bucket(&r, "hybrid_ltcg_125").taxable - 45_000.0).abs() <= 100.0);
    }

    #[test]
    fn exemption_112a_rules() {
        let r = setoff(&[("equity_ltcg_125", 200_000.0)], "2024-25");
        assert!(approx(
            bucket(&r, "equity_ltcg_125").exemption_applied,
            125_000.0
        ));
        assert!(approx(bucket(&r, "equity_ltcg_125").taxable, 75_000.0));
        assert!(approx(
            bucket(&r, "equity_ltcg_125").est_tax.unwrap(),
            9_375.0
        ));

        let r = setoff(&[("equity_ltcg_10", 200_000.0)], "2023-24");
        assert!(approx(
            bucket(&r, "equity_ltcg_10").exemption_applied,
            100_000.0
        ));
        assert!(approx(bucket(&r, "equity_ltcg_10").taxable, 100_000.0));

        let r = setoff(&[("equity_ltcg_125", 50_000.0)], "2024-25");
        assert!(approx(
            bucket(&r, "equity_ltcg_125").exemption_applied,
            50_000.0
        ));
        assert_eq!(bucket(&r, "equity_ltcg_125").taxable, 0.0);
    }

    #[test]
    fn slab_bucket_has_no_rate_or_tax() {
        let r = setoff(&[("debt_slab", 50_000.0)], "2024-25");
        assert_eq!(bucket(&r, "debt_slab").est_tax, None);
        assert_eq!(bucket(&r, "debt_slab").rate, None);
    }

    #[test]
    fn setoff_skips_zero_buckets_and_keeps_input_order() {
        let r = setoff(
            &[
                ("hybrid_ltcg_125", 10.0),
                ("debt_slab", 0.0),
                ("equity_stcg_20", 5.0),
            ],
            "2024-25",
        );
        let keys: Vec<&str> = r.iter().map(|b| b.key.as_str()).collect();
        assert_eq!(keys, ["hybrid_ltcg_125", "equity_stcg_20"]);
    }

    #[test]
    fn asset_category_by_instrument_type() {
        assert_eq!(asset_category("STOCK", Some("Gold Corp"), None), "equity");
        assert_eq!(
            asset_category("ETF", Some("Nippon India ETF Gold BeES"), Some("GOLDBEES")),
            "gold_etf"
        );
        assert_eq!(
            asset_category("ETF", Some("Motilal Oswal Nasdaq 100 ETF"), Some("MON100")),
            "intl_etf"
        );
        assert_eq!(
            asset_category("ETF", Some("Nifty 50 ETF"), Some("NIFTYBEES")),
            "equity"
        );
        assert_eq!(
            asset_category("ETF", Some("Some Multi Asset ETF"), None),
            "hybrid_mf"
        );
        assert_eq!(
            asset_category("ETF", Some("Mystery ETF"), Some("MYST")),
            "debt_mf"
        );
        assert_eq!(
            asset_category("BOND", Some("Sovereign Gold Bond"), None),
            "bond"
        );
        assert_eq!(
            asset_category("MF", Some("HDFC Gold Fund"), None),
            "gold_mf"
        );
        assert_eq!(
            asset_category("MF", Some("SBI Magnum Fund"), None),
            "unknown_mf"
        );
        assert_eq!(
            asset_category("MF", Some("Motilal Oswal Nasdaq 100 FOF"), None),
            "intl_fund"
        );
        assert_eq!(asset_category("INDEX", None, None), "equity");
    }
}
