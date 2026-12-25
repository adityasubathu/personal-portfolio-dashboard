//! Portfolio NAV reconstruction, like `app/services/nav_history.py`: walk every day from the
//! first trade to today, hold a running quantity and weighted-average cost basis per instrument,
//! value the holdings at the last known close (forward-filled), and compound a daily
//! time-weighted `unit_nav` from 100 at the base date. Benchmarks are rebased onto `unit_nav`.

use std::collections::{BTreeMap, HashMap};

use chrono::{Days, NaiveDate};
use rust_decimal::Decimal;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::trade::Trade;
use crate::num::{py_round, py_round_sum, to_f64};
use crate::schemas::portfolio::NavPoint;
use crate::time::{iso_date, today};

pub const UNIT_NAV_BASE_DATE: NaiveDate = NaiveDate::from_ymd_opt(2022, 11, 5).unwrap();
pub const UNIT_NAV_BASE: f64 = 100.0;
/// Reach back far enough to find the last close on or before a base date that falls on a
/// weekend or a long market holiday.
const BENCHMARK_LOOKBACK: Days = Days::new(14);

/// The `BENCHMARK_INDICES` entries, in Python's dict order (it is the key order in the JSON).
#[derive(Debug, Clone, Copy)]
pub enum Benchmark {
    Nifty50,
    Nifty500,
}

impl Benchmark {
    pub const ALL: [Benchmark; 2] = [Benchmark::Nifty50, Benchmark::Nifty500];

    fn symbol(self) -> &'static str {
        match self {
            Benchmark::Nifty50 => "NIFTY 50",
            Benchmark::Nifty500 => "NIFTY 500",
        }
    }

    fn slot(self, point: &mut NavPoint) -> &mut Option<f64> {
        match self {
            Benchmark::Nifty50 => &mut point.nifty50,
            Benchmark::Nifty500 => &mut point.nifty500,
        }
    }
}

/// `instrument_id`; NULL is a key of its own, as `None` is in the Python dicts.
type Key = Option<i32>;

/// `{date: [(instrument_id, close)]}`; for one instrument, a later entry on the same day wins.
pub type ClosesByDate = HashMap<NaiveDate, Vec<(Key, f64)>>;

/// Python's `defaultdict(float)`: insertion-ordered, and reading a missing key inserts 0.0.
/// The order matters because `value` and `invested` are summed in dict order.
#[derive(Default)]
struct FloatDefaultDict {
    keys: Vec<Key>,
    values: Vec<f64>,
    index: HashMap<Key, usize>,
}

impl FloatDefaultDict {
    fn slot(&mut self, key: Key) -> &mut f64 {
        let i = *self.index.entry(key).or_insert_with(|| {
            self.keys.push(key);
            self.values.push(0.0);
            self.keys.len() - 1
        });
        &mut self.values[i]
    }

    fn items(&self) -> impl Iterator<Item = (Key, f64)> + '_ {
        self.keys.iter().copied().zip(self.values.iter().copied())
    }
}

/// `[{date, value, invested, unit_nav, nifty50, nifty500}]` from the earliest trade to today.
/// Loads only the closes the walk can use: traded instruments, from the first trade onwards.
pub async fn compute_nav_series(pool: &PgPool) -> AppResult<Vec<NavPoint>> {
    let trades: Vec<Trade> = sqlx::query_as(
        "SELECT id, instrument_id, trade_date, trade_type, quantity, price, amount, brokerage, \
         exchange, segment, notes, source, import_batch_id, order_id, created_at \
         FROM trades ORDER BY trade_date, id",
    )
    .fetch_all(pool)
    .await?;
    let Some(first) = trades.first() else {
        return Ok(Vec::new());
    };
    let start = first.trade_date;
    let mut traded_ids: Vec<i32> = trades.iter().filter_map(|t| t.instrument_id).collect();
    traded_ids.sort_unstable();
    traded_ids.dedup();

    let mf_ids: Vec<i32> = sqlx::query_as::<_, (i32,)>(
        "SELECT id FROM instruments WHERE id = ANY($1) AND instrument_type = 'MF'",
    )
    .bind(&traded_ids)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|(id,)| id)
    .collect();

    let price_rows: Vec<(Key, NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT instrument_id, price_date, close FROM price_history \
         WHERE instrument_id = ANY($1) AND price_date >= $2",
    )
    .bind(&traded_ids)
    .bind(start)
    .fetch_all(pool)
    .await?;
    let nav_rows: Vec<(Key, NaiveDate, Decimal)> = if mf_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            "SELECT instrument_id, nav_date, nav FROM nav_history \
             WHERE instrument_id = ANY($1) AND nav_date >= $2",
        )
        .bind(&mf_ids)
        .bind(start)
        .fetch_all(pool)
        .await?
    };

    // NAV rows go after price rows, so for an MF holding both, the NAV wins.
    let mut closes_by_date: ClosesByDate = HashMap::new();
    for (iid, d, close) in price_rows.into_iter().chain(nav_rows) {
        closes_by_date
            .entry(d)
            .or_default()
            .push((iid, to_f64(close)));
    }

    let mut series = build_nav_series(&trades, &closes_by_date, today());
    let benchmark_closes = load_benchmark_closes(pool, UNIT_NAV_BASE_DATE.max(start)).await?;
    for (benchmark, closes) in Benchmark::ALL.into_iter().zip(&benchmark_closes) {
        add_benchmark_series(&mut series, benchmark, closes)?;
    }
    Ok(series)
}

/// Walk one day at a time from the first trade to `end`. Missing closes forward-fill; a newly
/// bought instrument with no close yet is valued at its trade price. `unit_nav` is a daily
/// Modified Dietz return (cash flows at day end), `None` before the base date. The benchmark
/// fields are left `None`; `add_benchmark_series` fills them.
pub fn build_nav_series(
    trades: &[Trade],
    closes_by_date: &ClosesByDate,
    end: NaiveDate,
) -> Vec<NavPoint> {
    let Some(first) = trades.first() else {
        return Vec::new();
    };
    let mut trades_by_date: HashMap<NaiveDate, Vec<&Trade>> = HashMap::new();
    for t in trades {
        trades_by_date.entry(t.trade_date).or_default().push(t);
    }

    let start = first.trade_date;
    let base_date = UNIT_NAV_BASE_DATE.max(start);

    let mut qty = FloatDefaultDict::default();
    let mut cost = FloatDefaultDict::default();
    let mut last_close: HashMap<Key, f64> = HashMap::new();
    let mut series = Vec::new();
    let mut prev_value = 0.0_f64;
    let mut unit_nav = UNIT_NAV_BASE;

    let mut cur = start;
    while cur <= end {
        for (iid, close) in closes_by_date.get(&cur).into_iter().flatten() {
            last_close.insert(*iid, *close);
        }

        let mut net_cf = 0.0_f64;
        for t in trades_by_date.get(&cur).into_iter().flatten() {
            let iid = t.instrument_id;
            let q = to_f64(t.quantity);
            let p = to_f64(t.price);
            let brokerage = t.brokerage.map_or(0.0, to_f64);
            if t.trade_type == "BUY" {
                *qty.slot(iid) += q;
                *cost.slot(iid) += q * p + brokerage;
                last_close.entry(iid).or_insert(p);
                net_cf += q * p + brokerage;
            } else {
                let held = *qty.slot(iid);
                if held > 0.0 {
                    let basis = *cost.slot(iid);
                    let sold = if held < q { held } else { q };
                    let cost_removed = basis * sold / held;
                    let remaining = basis - cost_removed;
                    *cost.slot(iid) = if remaining > 0.0 { remaining } else { 0.0 };
                }
                *qty.slot(iid) -= q;
                if *qty.slot(iid) <= 1e-9 {
                    *qty.slot(iid) = 0.0;
                    *cost.slot(iid) = 0.0;
                }
                net_cf -= q * p;
            }
        }

        let mut value = 0.0_f64;
        for (iid, q) in qty.items() {
            if q <= 0.0 {
                continue;
            }
            if let Some(price) = last_close.get(&iid) {
                value += q * price;
            }
        }
        let invested = py_round_sum(cost.items().map(|(_, c)| c).filter(|c| *c > 0.0), 2);

        if cur > base_date && prev_value > 1e-9 {
            let numerator = value - prev_value - net_cf;
            unit_nav *= 1.0 + numerator / prev_value;
        }

        series.push(NavPoint {
            date: iso_date(cur),
            value: py_round(value, 2),
            invested,
            unit_nav: (cur >= base_date).then(|| py_round(unit_nav, 4)),
            nifty50: None,
            nifty500: None,
        });
        prev_value = value;
        cur = cur + Days::new(1);
    }
    series
}

/// `{date: close}` per benchmark, in `Benchmark::ALL` order, from `BENCHMARK_LOOKBACK` before
/// `base_date`. An index with no rows gives an empty map.
async fn load_benchmark_closes(
    pool: &PgPool,
    base_date: NaiveDate,
) -> AppResult<[BTreeMap<NaiveDate, f64>; 2]> {
    let rows: Vec<(Option<String>, NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT instruments.tradingsymbol, price_history.price_date, price_history.close \
         FROM instruments JOIN price_history ON price_history.instrument_id = instruments.id \
         WHERE instruments.tradingsymbol IN ('NIFTY 50', 'NIFTY 500') \
         AND instruments.instrument_type = 'INDEX' AND price_history.price_date >= $1",
    )
    .bind(base_date - BENCHMARK_LOOKBACK)
    .fetch_all(pool)
    .await?;

    let mut closes: [BTreeMap<NaiveDate, f64>; 2] = Default::default();
    for (symbol, d, close) in rows {
        if let Some(i) = Benchmark::ALL
            .iter()
            .position(|b| symbol.as_deref() == Some(b.symbol()))
        {
            closes[i].insert(d, to_f64(close));
        }
    }
    Ok(closes)
}

/// Set the benchmark on every point to the index rebased onto `unit_nav`. Closes forward-fill.
/// The anchor is the first point with both a `unit_nav` and a known close: there the benchmark
/// equals `unit_nav` (already rounded), and after it moves with the index. Points without
/// `unit_nav` or without a close yet get `None`.
pub fn add_benchmark_series(
    series: &mut [NavPoint],
    benchmark: Benchmark,
    closes: &BTreeMap<NaiveDate, f64>,
) -> AppResult<()> {
    let ordered: Vec<(NaiveDate, f64)> = closes.iter().map(|(d, c)| (*d, *c)).collect();
    let mut i = 0;
    let mut last_close: Option<f64> = None;
    let mut anchor: Option<(f64, f64)> = None;

    for point in series.iter_mut() {
        let d = NaiveDate::parse_from_str(&point.date, "%Y-%m-%d")
            .map_err(|err| AppError::Internal(err.to_string()))?;
        while i < ordered.len() && ordered[i].0 <= d {
            last_close = Some(ordered[i].1);
            i += 1;
        }

        let (Some(unit_nav), Some(close)) = (point.unit_nav, last_close) else {
            *benchmark.slot(point) = None;
            continue;
        };
        let (anchor_close, anchor_nav) = *anchor.get_or_insert((close, unit_nav));
        if anchor_close == 0.0 {
            return Err(AppError::Internal("float division by zero".into()));
        }
        *benchmark.slot(point) = Some(py_round(anchor_nav * close / anchor_close, 4));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::num::PyNumber;

    fn date(raw: &str) -> NaiveDate {
        NaiveDate::parse_from_str(raw, "%Y-%m-%d").unwrap()
    }

    fn trade(
        trade_date: &str,
        instrument_id: i32,
        trade_type: &str,
        qty: &str,
        price: &str,
        brokerage: &str,
    ) -> Trade {
        Trade {
            id: 1,
            instrument_id: Some(instrument_id),
            trade_date: date(trade_date),
            trade_type: trade_type.into(),
            quantity: qty.parse().unwrap(),
            price: price.parse().unwrap(),
            amount: None,
            brokerage: Some(brokerage.parse().unwrap()),
            exchange: None,
            segment: None,
            notes: None,
            source: "TEST".into(),
            import_batch_id: None,
            order_id: None,
            created_at: None,
        }
    }

    fn by_date(rows: &[(&str, i32, f64)]) -> ClosesByDate {
        let mut out: ClosesByDate = HashMap::new();
        for (d, iid, close) in rows {
            out.entry(date(d)).or_default().push((Some(*iid), *close));
        }
        out
    }

    fn values(series: &[NavPoint]) -> Vec<f64> {
        series.iter().map(|p| p.value).collect()
    }

    // Ported from tests/test_nav_history.py.

    #[test]
    fn empty_trades_gives_empty_series() {
        assert!(build_nav_series(&[], &HashMap::new(), date("2023-01-10")).is_empty());
    }

    #[test]
    fn value_forward_fills_across_gaps() {
        let trades = [trade("2023-01-01", 1, "BUY", "10", "100", "0")];
        let closes = by_date(&[("2023-01-01", 1, 100.0), ("2023-01-03", 1, 120.0)]);
        let series = build_nav_series(&trades, &closes, date("2023-01-04"));
        let dates: Vec<&str> = series.iter().map(|p| p.date.as_str()).collect();
        assert_eq!(
            dates,
            ["2023-01-01", "2023-01-02", "2023-01-03", "2023-01-04"]
        );
        assert_eq!(values(&series), [1000.0, 1000.0, 1200.0, 1200.0]);
        assert!(series.iter().all(|p| p.invested == PyNumber::Float(1000.0)));
    }

    #[test]
    fn trade_price_seeds_value_when_no_close_yet() {
        let trades = [trade("2023-01-01", 1, "BUY", "10", "100", "25")];
        let series = build_nav_series(&trades, &HashMap::new(), date("2023-01-01"));
        assert_eq!(series[0].value, 1000.0);
        assert_eq!(series[0].invested, PyNumber::Float(1025.0));
    }

    #[test]
    fn sell_shrinks_cost_basis_proportionally() {
        let trades = [
            trade("2023-01-01", 1, "BUY", "10", "100", "0"),
            trade("2023-01-02", 1, "SELL", "4", "150", "0"),
        ];
        let closes = by_date(&[("2023-01-01", 1, 100.0), ("2023-01-02", 1, 150.0)]);
        let series = build_nav_series(&trades, &closes, date("2023-01-02"));
        assert_eq!(series[1].value, 900.0);
        assert_eq!(series[1].invested, PyNumber::Float(600.0));
    }

    #[test]
    fn full_exit_zeroes_qty_and_cost() {
        let trades = [
            trade("2023-01-01", 1, "BUY", "10", "100", "0"),
            trade("2023-01-02", 1, "SELL", "10", "150", "0"),
        ];
        let closes = by_date(&[("2023-01-01", 1, 100.0), ("2023-01-02", 1, 150.0)]);
        let series = build_nav_series(&trades, &closes, date("2023-01-02"));
        assert_eq!(series[1].value, 0.0);
        assert_eq!(series[1].invested, PyNumber::Int(0));
    }

    #[test]
    fn unit_nav_is_null_before_base_date_and_ignores_cash_flows() {
        let trades = [
            trade("2022-11-03", 1, "BUY", "10", "100", "0"),
            trade("2022-11-07", 1, "BUY", "10", "110", "0"),
        ];
        let closes = by_date(&[
            ("2022-11-03", 1, 100.0),
            ("2022-11-05", 1, 100.0),
            ("2022-11-06", 1, 110.0),
            ("2022-11-07", 1, 110.0),
        ]);
        let series = build_nav_series(&trades, &closes, date("2022-11-07"));
        let nav: Vec<Option<f64>> = series.iter().map(|p| p.unit_nav).collect();
        assert_eq!(
            nav,
            [None, None, Some(UNIT_NAV_BASE), Some(110.0), Some(110.0)]
        );
    }

    #[test]
    fn nav_row_wins_over_price_row_on_the_same_day() {
        let trades = [trade("2023-01-01", 1, "BUY", "10", "100", "0")];
        let closes =
            HashMap::from([(date("2023-01-01"), vec![(Some(1), 100.0), (Some(1), 105.0)])]);
        let series = build_nav_series(&trades, &closes, date("2023-01-01"));
        assert_eq!(series[0].value, 1050.0);
    }

    fn points(rows: &[(&str, Option<f64>)]) -> Vec<NavPoint> {
        rows.iter()
            .map(|(d, nav)| NavPoint {
                date: d.to_string(),
                value: 0.0,
                invested: PyNumber::Int(0),
                unit_nav: *nav,
                nifty50: None,
                nifty500: None,
            })
            .collect()
    }

    fn closes(rows: &[(&str, f64)]) -> BTreeMap<NaiveDate, f64> {
        rows.iter().map(|(d, c)| (date(d), *c)).collect()
    }

    #[test]
    fn benchmark_anchors_on_last_close_before_a_weekend_base_date() {
        let mut series = points(&[
            ("2022-11-05", Some(100.0)),
            ("2022-11-06", Some(100.0)),
            ("2022-11-07", Some(101.0)),
        ]);
        let closes = closes(&[("2022-11-04", 18000.0), ("2022-11-07", 18360.0)]);
        add_benchmark_series(&mut series, Benchmark::Nifty50, &closes).unwrap();
        let got: Vec<Option<f64>> = series.iter().map(|p| p.nifty50).collect();
        assert_eq!(got, [Some(100.0), Some(100.0), Some(102.0)]);
    }

    #[test]
    fn benchmark_is_null_before_unit_nav_starts() {
        let mut series = points(&[
            ("2022-11-03", None),
            ("2022-11-04", None),
            ("2022-11-05", Some(100.0)),
            ("2022-11-07", Some(100.0)),
        ]);
        let closes = closes(&[
            ("2022-11-03", 500.0),
            ("2022-11-04", 400.0),
            ("2022-11-07", 440.0),
        ]);
        add_benchmark_series(&mut series, Benchmark::Nifty500, &closes).unwrap();
        let got: Vec<Option<f64>> = series.iter().map(|p| p.nifty500).collect();
        assert_eq!(got, [None, None, Some(100.0), Some(110.0)]);
    }

    #[test]
    fn benchmark_is_all_null_without_closes() {
        let mut series = points(&[("2022-11-05", Some(100.0)), ("2022-11-06", Some(103.0))]);
        add_benchmark_series(&mut series, Benchmark::Nifty50, &BTreeMap::new()).unwrap();
        assert!(series.iter().all(|p| p.nifty50.is_none()));
    }

    #[test]
    fn benchmark_starting_after_unit_nav_anchors_on_that_days_unit_nav() {
        let mut series = points(&[
            ("2023-01-01", Some(100.0)),
            ("2023-01-02", Some(105.0)),
            ("2023-01-03", Some(110.0)),
        ]);
        let closes = closes(&[("2023-01-02", 200.0), ("2023-01-03", 220.0)]);
        add_benchmark_series(&mut series, Benchmark::Nifty50, &closes).unwrap();
        let got: Vec<Option<f64>> = series.iter().map(|p| p.nifty50).collect();
        assert_eq!(got, [None, Some(105.0), Some(115.5)]);
    }

    // Rust-only checks of Python behaviour the ported tests do not reach.

    #[test]
    fn zero_anchor_close_is_an_error_like_python() {
        let mut series = points(&[("2023-01-01", Some(100.0))]);
        let closes = closes(&[("2023-01-01", 0.0)]);
        assert!(add_benchmark_series(&mut series, Benchmark::Nifty50, &closes).is_err());
    }

    #[test]
    fn sell_without_a_buy_zeroes_the_position() {
        let trades = [
            trade("2023-01-01", 2, "SELL", "5", "100", "0"),
            trade("2023-01-02", 1, "BUY", "1", "50", "0"),
        ];
        let series = build_nav_series(&trades, &HashMap::new(), date("2023-01-02"));
        assert_eq!(values(&series), [0.0, 50.0]);
        assert_eq!(series[0].invested, PyNumber::Int(0));
        assert_eq!(series[1].invested, PyNumber::Float(50.0));
    }
}
