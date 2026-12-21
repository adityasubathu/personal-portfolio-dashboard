//! `app/services/disclosure_changes.py`: latest-vs-previous change of each fund's stored
//! disclosure books. Both books are re-mapped with today's classification, and each bucket's
//! weight change is split against a do-nothing portfolio (the previous quantities at the latest
//! prices) into trades (what the manager did) and drift (what prices did).

use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde_json::Value;

use crate::num::py_sum;
use crate::schemas::mf_changes::ChangeBucket;
use crate::services::composition::{EQUITY_CATEGORIES, NON_EQUITY_LABEL};
use crate::services::kite_client::py_float_value;
use crate::services::mf_ingest::{MappedRow, normalize_company_name};

/// `DIMENSIONS`: asset class, market cap, then the four NSE levels.
pub const DIMENSIONS: [&str; 6] = [
    "asset_class",
    "market_cap",
    "macro_sector",
    "sector",
    "industry",
    "basic_industry",
];

/// One bucket list per entry of `DIMENSIONS`.
pub type Dimensions = [Vec<ChangeBucket>; 6];
/// A position's label in each dimension.
pub type Labels = [String; 6];

/// `_ASSET_CLASS` (anything else is "Other").
const ASSET_CLASS: [(&str, &str); 12] = [
    ("Large Cap", "Equity"),
    ("Mid Cap", "Equity"),
    ("Small Cap", "Equity"),
    ("Unclassified Equity", "Equity"),
    ("Equity - Foreign", "Equity"),
    ("Real Estate Trust", "Real Estate Trust"),
    ("Debt", "Debt"),
    ("Cash", "Cash"),
    ("Gold", "Precious Metals"),
    ("Silver", "Precious Metals"),
    ("Equity - Arbitrage", "Derivatives"),
    ("Derivatives - Leveraged", "Derivatives"),
];
/// `_MARKET_CAPS`.
const MARKET_CAPS: [&str; 5] = [
    "Large Cap",
    "Mid Cap",
    "Small Cap",
    "Unclassified Equity",
    "Equity - Foreign",
];
static FUND_TYPE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Equity Scheme - (.+?)\s*\)").unwrap());

/// One position of a book: summed market value, quantity (unknown once any part has none) and its
/// labels.
#[derive(Debug, Clone, PartialEq)]
pub struct Position {
    pub market_value: f64,
    pub quantity: Option<f64>,
    pub labels: Labels,
}

/// `fund_type_label`: "Small Cap" from "Open Ended Schemes ( Equity Scheme - Small Cap Fund )".
pub fn fund_type_label(amfi_category: Option<&str>) -> Option<String> {
    let caps = FUND_TYPE_RE.captures(amfi_category.unwrap_or(""))?;
    let label = caps.get(1)?.as_str();
    Some(label.strip_suffix(" Fund").unwrap_or(label).to_string())
}

/// `bucket_labels`: asset class, market cap (equity caps only) and the four levels (equity only,
/// a blank level is "Unknown"); everything else is Non-Equity.
pub fn bucket_labels(row: &MappedRow) -> Labels {
    let category = row.category.as_str();
    let asset_class = ASSET_CLASS
        .iter()
        .find(|(c, _)| *c == category)
        .map_or("Other", |(_, a)| *a);
    let market_cap = if MARKET_CAPS.contains(&category) {
        category
    } else {
        NON_EQUITY_LABEL
    };
    let equity = EQUITY_CATEGORIES.contains(&category);
    let level = |value: &Option<String>| {
        if equity {
            value
                .as_deref()
                .filter(|v| !v.is_empty())
                .unwrap_or("Unknown")
                .to_string()
        } else {
            NON_EQUITY_LABEL.to_string()
        }
    };
    [
        asset_class.to_string(),
        market_cap.to_string(),
        level(&row.macro_sector),
        level(&row.sector),
        level(&row.industry),
        level(&row.basic_industry),
    ]
}

/// `to_positions`: one position per holding type and instrument (ISIN, else normalised name).
/// An error is Python's `float(quantity)` failure text.
pub fn to_positions(rows: &[MappedRow]) -> Result<IndexMap<String, Position>, String> {
    let mut positions: IndexMap<String, Position> = IndexMap::new();
    for r in rows {
        let ident = match r.isin.as_deref().filter(|i| !i.is_empty()) {
            Some(isin) => isin.to_string(),
            None => format!("name:{}", normalize_company_name(&r.name)),
        };
        let key = format!("{}|{ident}", r.holding_type);
        let quantity = match &r.quantity {
            Value::Null => None,
            other => Some(py_float_value(other)?),
        };
        match positions.get_mut(&key) {
            None => {
                positions.insert(
                    key,
                    Position {
                        market_value: r.market_value,
                        quantity,
                        labels: bucket_labels(r),
                    },
                );
            }
            Some(existing) => {
                existing.market_value += r.market_value;
                existing.quantity = match (existing.quantity, quantity) {
                    (Some(a), Some(b)) => Some(a + b),
                    _ => None,
                };
            }
        }
    }
    Ok(positions)
}

/// `sort_buckets`: Non-Equity last, then the largest trade, then the largest change.
pub fn sort_buckets(buckets: &mut [ChangeBucket]) {
    buckets.sort_by(|a, b| {
        let larger = |x: f64, y: f64| {
            y.abs()
                .partial_cmp(&x.abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        };
        (a.label == NON_EQUITY_LABEL)
            .cmp(&(b.label == NON_EQUITY_LABEL))
            .then_with(|| larger(a.trade_pp, b.trade_pp))
            .then_with(|| larger(a.delta_pp, b.delta_pp))
    });
}

fn bucket(label: &str) -> ChangeBucket {
    ChangeBucket {
        label: label.to_string(),
        before_pct: 0.0,
        after_pct: 0.0,
        delta_pp: 0.0,
        trade_pp: 0.0,
        drift_pp: 0.0,
        trade_value: 0.0,
    }
}

/// `bucket_changes`: per dimension, each label's weight change in pp of NAV split into
/// `trade_pp + drift_pp`. A previous position's do-nothing value is its quantity at the latest
/// price; exits and quantity-less rows keep their previous value. `None` when a book (or the
/// do-nothing portfolio) has no positive total. Keys are walked previous-book first, then the
/// latest book's new keys (Python walks a set; see the subplan's divergences).
pub fn bucket_changes(
    prev: &IndexMap<String, Position>,
    latest: &IndexMap<String, Position>,
) -> Option<Dimensions> {
    let held_still: Vec<f64> = prev
        .iter()
        .map(|(key, p)| match (latest.get(key), p.quantity) {
            (Some(now), Some(quantity)) => match now.quantity {
                Some(now_quantity) if now_quantity != 0.0 => {
                    quantity * (now.market_value / now_quantity)
                }
                _ => p.market_value,
            },
            _ => p.market_value,
        })
        .collect();
    let total_prev = py_sum(prev.values().map(|p| p.market_value));
    let total_latest = py_sum(latest.values().map(|p| p.market_value));
    let total_still = py_sum(held_still.iter().copied());
    if total_prev <= 0.0 || total_latest <= 0.0 || total_still <= 0.0 {
        return None;
    }

    let keys: Vec<&String> = prev
        .keys()
        .chain(latest.keys().filter(|k| !prev.contains_key(*k)))
        .collect();
    let mut out: Dimensions = Default::default();
    for (dim, buckets) in out.iter_mut().enumerate() {
        let mut acc: IndexMap<&str, [f64; 3]> = IndexMap::new();
        for key in &keys {
            let position = latest.get(*key).unwrap_or_else(|| &prev[*key]);
            let a = acc.entry(position.labels[dim].as_str()).or_insert([0.0; 3]);
            if let Some(i) = prev.get_index_of(*key) {
                a[0] += prev[i].market_value / total_prev * 100.0;
                a[2] += held_still[i] / total_still * 100.0;
            }
            if let Some(now) = latest.get(*key) {
                a[1] += now.market_value / total_latest * 100.0;
            }
        }
        *buckets = acc
            .into_iter()
            .map(|(label, [before, after, still])| ChangeBucket {
                before_pct: before,
                after_pct: after,
                delta_pp: after - before,
                trade_pp: after - still,
                drift_pp: still - before,
                ..bucket(label)
            })
            .collect();
        sort_buckets(buckets);
    }
    Some(out)
}

/// `combine`: the holding-value-weighted average of per-fund bucket changes; `trade_value` is
/// summed.
pub fn combine(funds: &[(f64, &Dimensions)]) -> Dimensions {
    let total = py_sum(funds.iter().map(|(value, _)| *value));
    let mut out: Dimensions = Default::default();
    for (dim, buckets) in out.iter_mut().enumerate() {
        let mut acc: IndexMap<String, ChangeBucket> = IndexMap::new();
        for (value, dims) in funds {
            let weight = if total != 0.0 { value / total } else { 0.0 };
            for b in &dims[dim] {
                let a = acc
                    .entry(b.label.clone())
                    .or_insert_with(|| bucket(&b.label));
                a.before_pct += b.before_pct * weight;
                a.after_pct += b.after_pct * weight;
                a.delta_pp += b.delta_pp * weight;
                a.trade_pp += b.trade_pp * weight;
                a.drift_pp += b.drift_pp * weight;
                a.trade_value += b.trade_value;
            }
        }
        *buckets = acc.into_values().collect();
        sort_buckets(buckets);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;

    use super::*;
    use crate::services::mf_ingest::{AmfiLookups, map_scheme_holdings};

    fn approx(actual: f64, expected: f64) -> bool {
        (actual - expected).abs() <= (1e-6 * expected.abs()).max(1e-12)
    }

    fn pos(market_value: f64, quantity: Option<f64>, label: &str) -> Position {
        Position {
            market_value,
            quantity,
            labels: std::array::from_fn(|_| label.to_string()),
        }
    }

    fn book(entries: &[(&str, Position)]) -> IndexMap<String, Position> {
        entries
            .iter()
            .map(|(key, p)| (key.to_string(), p.clone()))
            .collect()
    }

    const SECTOR_DIM: usize = 3;

    fn by_label(buckets: &[ChangeBucket]) -> HashMap<&str, &ChangeBucket> {
        buckets.iter().map(|b| (b.label.as_str(), b)).collect()
    }

    #[test]
    fn price_move_only_is_all_drift() {
        let prev = book(&[
            ("a", pos(50.0, Some(5.0), "A")),
            ("b", pos(50.0, Some(5.0), "B")),
        ]);
        let latest = book(&[
            ("a", pos(60.0, Some(5.0), "A")),
            ("b", pos(40.0, Some(5.0), "B")),
        ]);
        let dims = bucket_changes(&prev, &latest).unwrap();
        let s = by_label(&dims[SECTOR_DIM]);
        assert!(approx(s["A"].trade_pp, 0.0));
        assert!(approx(s["A"].drift_pp, 10.0));
        assert!(approx(s["B"].drift_pp, -10.0));
    }

    #[test]
    fn proportional_inflow_is_not_a_trade() {
        let prev = book(&[
            ("a", pos(50.0, Some(5.0), "A")),
            ("b", pos(50.0, Some(5.0), "B")),
        ]);
        let latest = book(&[
            ("a", pos(110.0, Some(11.0), "A")),
            ("b", pos(110.0, Some(11.0), "B")),
        ]);
        for b in &bucket_changes(&prev, &latest).unwrap()[SECTOR_DIM] {
            assert!(approx(b.trade_pp, 0.0));
            assert!(approx(b.delta_pp, 0.0));
        }
    }

    #[test]
    fn new_holding_is_a_trade() {
        let prev = book(&[("a", pos(100.0, Some(10.0), "A"))]);
        let latest = book(&[
            ("a", pos(100.0, Some(10.0), "A")),
            ("c", pos(100.0, Some(5.0), "C")),
        ]);
        let dims = bucket_changes(&prev, &latest).unwrap();
        let s = by_label(&dims[SECTOR_DIM]);
        assert_eq!(s["C"].before_pct, 0.0);
        assert!(approx(s["C"].trade_pp, 50.0));
        assert!(approx(s["A"].trade_pp, -50.0));
        assert!(approx(s["A"].drift_pp, 0.0));
    }

    #[test]
    fn exit_is_a_trade() {
        let prev = book(&[
            ("a", pos(50.0, Some(5.0), "A")),
            ("b", pos(50.0, Some(5.0), "B")),
        ]);
        let latest = book(&[("a", pos(100.0, Some(10.0), "A"))]);
        let dims = bucket_changes(&prev, &latest).unwrap();
        let s = by_label(&dims[SECTOR_DIM]);
        assert_eq!(s["B"].after_pct, 0.0);
        assert!(approx(s["B"].trade_pp, -50.0));
        assert!(approx(s["A"].trade_pp, 50.0));
    }

    #[test]
    fn quantity_less_cash_change_is_a_trade() {
        let prev = book(&[
            ("a", pos(90.0, Some(9.0), "A")),
            ("cash", pos(10.0, None, "Cash")),
        ]);
        let latest = book(&[
            ("a", pos(90.0, Some(9.0), "A")),
            ("cash", pos(20.0, None, "Cash")),
        ]);
        let dims = bucket_changes(&prev, &latest).unwrap();
        let s = by_label(&dims[SECTOR_DIM]);
        assert!(approx(s["Cash"].trade_pp, 20.0 / 110.0 * 100.0 - 10.0));
        assert!(approx(s["Cash"].drift_pp, 0.0));
    }

    #[test]
    fn trade_and_drift_each_sum_to_zero() {
        let prev = book(&[
            ("a", pos(40.0, Some(4.0), "A")),
            ("b", pos(35.0, Some(7.0), "B")),
            ("c", pos(25.0, None, "C")),
        ]);
        let latest = book(&[
            ("a", pos(55.0, Some(5.0), "A")),
            ("b", pos(20.0, Some(5.0), "B")),
            ("d", pos(30.0, Some(3.0), "D")),
        ]);
        for buckets in bucket_changes(&prev, &latest).unwrap() {
            assert!(buckets.iter().map(|b| b.trade_pp).sum::<f64>().abs() <= 1e-9);
            assert!(buckets.iter().map(|b| b.drift_pp).sum::<f64>().abs() <= 1e-9);
        }
    }

    #[test]
    fn shared_key_uses_latest_label() {
        let prev = book(&[("a", pos(100.0, Some(10.0), "Old"))]);
        let latest = book(&[("a", pos(100.0, Some(10.0), "New"))]);
        let dims = bucket_changes(&prev, &latest).unwrap();
        let labels: Vec<&str> = dims[SECTOR_DIM].iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, ["New"]);
    }

    #[test]
    fn empty_book_returns_none() {
        let latest = book(&[("a", pos(1.0, Some(1.0), "X"))]);
        assert!(bucket_changes(&IndexMap::new(), &latest).is_none());
    }

    fn change(delta: f64, after: f64, trade_value: f64) -> ChangeBucket {
        ChangeBucket {
            after_pct: after,
            delta_pp: delta,
            trade_pp: delta,
            trade_value,
            ..bucket("X")
        }
    }

    #[test]
    fn combine_is_value_weighted() {
        let f1: Dimensions = std::array::from_fn(|_| vec![change(1.0, 0.0, 1.0)]);
        let f2: Dimensions = std::array::from_fn(|_| vec![change(3.0, 0.0, 9.0)]);
        let x = &combine(&[(100.0, &f1), (300.0, &f2)])[SECTOR_DIM][0];
        assert!(approx(x.trade_pp, 2.5));
        assert!(approx(x.trade_value, 10.0));
    }

    #[test]
    fn combine_bucket_missing_from_one_fund() {
        let f1: Dimensions = std::array::from_fn(|_| vec![change(4.0, 4.0, 0.0)]);
        let f2: Dimensions = Default::default();
        let x = &combine(&[(100.0, &f1), (100.0, &f2)])[SECTOR_DIM][0];
        assert!(approx(x.after_pct, 2.0));
    }

    fn mapped(category: &str, levels: [Option<&str>; 4]) -> MappedRow {
        let [macro_sector, sector, industry, basic_industry] =
            levels.map(|l| l.map(str::to_string));
        MappedRow {
            name: "X".into(),
            holding_type: "Equity".into(),
            category: category.into(),
            isin: None,
            macro_sector,
            sector,
            industry,
            basic_industry,
            market_value: 1.0,
            quantity: Value::Null,
        }
    }

    #[test]
    fn mid_cap_missing_sector() {
        let labels = bucket_labels(&mapped("Mid Cap", [Some("Industrials"), None, None, None]));
        assert_eq!(labels[0], "Equity");
        assert_eq!(labels[1], "Mid Cap");
        assert_eq!(labels[2], "Industrials");
        assert_eq!(labels[3], "Unknown");
    }

    #[test]
    fn cash_is_non_equity() {
        let liquid = Some("Liquid / Money Market");
        let labels = bucket_labels(&mapped("Cash", [liquid, liquid, None, None]));
        assert_eq!(labels[0], "Cash");
        assert_eq!(labels[1], NON_EQUITY_LABEL);
        assert_eq!(labels[3], NON_EQUITY_LABEL);
    }

    #[test]
    fn reit_keeps_sector_but_no_market_cap() {
        let reit = Some("Real Estate Trust");
        let labels = bucket_labels(&mapped("Real Estate Trust", [reit; 4]));
        assert_eq!(labels[0], "Real Estate Trust");
        assert_eq!(labels[1], NON_EQUITY_LABEL);
        assert_eq!(labels[3], "Real Estate Trust");
    }

    fn holding_row(
        name: &str,
        isin: Option<&str>,
        market_value: f64,
        quantity: Value,
        holding_type: &str,
    ) -> MappedRow {
        MappedRow {
            name: name.into(),
            holding_type: holding_type.into(),
            isin: isin.map(str::to_string),
            market_value,
            quantity,
            ..mapped("Large Cap", [None; 4])
        }
    }

    #[test]
    fn same_isin_merges() {
        let p = to_positions(&[
            holding_row("A", Some("INE1"), 10.0, json!(1), "Equity"),
            holding_row("A Ltd", Some("INE1"), 5.0, json!(2), "Equity"),
        ])
        .unwrap();
        assert_eq!(p.len(), 1);
        let only = &p[0];
        assert_eq!((only.market_value, only.quantity), (15.0, Some(3.0)));
    }

    #[test]
    fn missing_quantity_poisons_merge() {
        let p = to_positions(&[
            holding_row("A", Some("INE1"), 10.0, json!(1), "Equity"),
            holding_row("A", Some("INE1"), 5.0, Value::Null, "Equity"),
        ])
        .unwrap();
        assert_eq!(p[0].quantity, None);
    }

    #[test]
    fn equity_and_derivative_same_isin_stay_apart() {
        let p = to_positions(&[
            holding_row("A", Some("INE1"), 10.0, json!(1), "Equity"),
            holding_row("A", Some("INE1"), -5.0, json!(-1), "Derivative"),
        ])
        .unwrap();
        assert_eq!(p.len(), 2);
    }

    #[test]
    fn no_isin_keys_by_name() {
        let p = to_positions(&[
            holding_row("TREPS", None, 10.0, Value::Null, "Equity"),
            holding_row("TREPS", None, 5.0, Value::Null, "Equity"),
        ])
        .unwrap();
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn unparseable_quantity_is_python_float_error() {
        let err = to_positions(&[holding_row("A", None, 1.0, json!("ten"), "Equity")]);
        assert_eq!(
            err,
            Err("could not convert string to float: 'ten'".to_string())
        );
    }

    #[test]
    fn sort_puts_non_equity_last() {
        let mut buckets = vec![
            ChangeBucket {
                trade_pp: 9.0,
                delta_pp: 9.0,
                ..bucket(NON_EQUITY_LABEL)
            },
            ChangeBucket {
                trade_pp: -1.0,
                ..bucket("A")
            },
            ChangeBucket {
                trade_pp: 2.0,
                ..bucket("B")
            },
        ];
        sort_buckets(&mut buckets);
        let labels: Vec<&str> = buckets.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, ["B", "A", NON_EQUITY_LABEL]);
    }

    #[test]
    fn fund_type_labels() {
        for (category, expected) in [
            (
                Some("Open Ended Schemes ( Equity Scheme - Small Cap Fund )"),
                Some("Small Cap"),
            ),
            (
                Some("Open Ended Schemes ( Equity Scheme - ELSS )"),
                Some("ELSS"),
            ),
            (
                Some("Open Ended Schemes ( Equity Scheme - Flexi Cap Fund )"),
                Some("Flexi Cap"),
            ),
            (None, None),
        ] {
            assert_eq!(
                fund_type_label(category).as_deref(),
                expected,
                "{category:?}"
            );
        }
    }

    #[test]
    fn mapping_keeps_quantity() {
        let holdings = json!([{
            "holding_type": "equity", "instrument": "ICICI Bank Limited", "isin": "INE090A01021",
            "section": "(a) Listed", "industry": "Banks", "market_value": 100.0, "quantity": 10,
            "instrument_yield": null,
        }]);
        let (rows, _) = map_scheme_holdings(
            "INF000000000",
            &holdings,
            1.0,
            &HashMap::new(),
            &AmfiLookups::default(),
            false,
        )
        .unwrap();
        assert_eq!(rows[0].quantity, json!(10));
    }
}
