//! Kite historical prices, ported from `app/services/kite_historical.py`: resolves Kite
//! instrument tokens, pulls day candles into `price_history` (traded equities, indices, or one
//! ticker for the Fetch OHLC stream) and undoes Kite's corporate-action scaling.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::NaiveDate;
use tokio::time::Instant;

use crate::num::py_round;
use crate::services::kite_client::Candle;
use crate::time::iso_date;

/// Kite caps the `day` interval at 2000 candles per request; leave headroom.
pub const KITE_DAY_CANDLE_CAP: i64 = 1800;
/// Start at most 2 instruments a second; Kite historical allows 3 requests a second.
pub const INSTRUMENT_INTERVAL: Duration = Duration::from_millis(500);
/// A fill may sit 1% outside the day's low–high before it counts as a mismatch.
const FILL_RANGE_TOLERANCE: f64 = 0.01;
pub const HISTORY_START: NaiveDate = date(2000, 1, 1);

const fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    match NaiveDate::from_ymd_opt(year, month, day) {
        Some(d) => d,
        None => panic!("invalid date"),
    }
}

/// `INDEX_INSTRUMENTS`: (tradingsymbol, exchange, name), in Python's order.
pub const INDEX_INSTRUMENTS: [(&str, &str, &str); 21] = [
    ("NIFTY 50", "NSE", "Nifty 50"),
    ("NIFTY NEXT 50", "NSE", "Nifty Next 50"),
    ("NIFTY 100", "NSE", "Nifty 100"),
    ("NIFTY MIDCAP 150", "NSE", "Nifty Midcap 150"),
    ("NIFTY SMLCAP 250", "NSE", "Nifty Smallcap 250"),
    ("INDIA VIX", "NSE", "India VIX"),
    ("NIFTY 500", "NSE", "Nifty 500"),
    ("NIFTY AUTO", "NSE", "Nifty Auto"),
    ("NIFTY BANK", "NSE", "Nifty Bank"),
    ("NIFTY FIN SERVICE", "NSE", "Nifty Financial Services"),
    ("NIFTY FMCG", "NSE", "Nifty FMCG"),
    ("NIFTY HEALTHCARE", "NSE", "Nifty Healthcare"),
    ("NIFTY IT", "NSE", "Nifty IT"),
    ("NIFTY MEDIA", "NSE", "Nifty Media"),
    ("NIFTY METAL", "NSE", "Nifty Metal"),
    ("NIFTY PHARMA", "NSE", "Nifty Pharma"),
    ("NIFTY PVT BANK", "NSE", "Nifty Private Bank"),
    ("NIFTY PSU BANK", "NSE", "Nifty PSU Bank"),
    ("NIFTY REALTY", "NSE", "Nifty Realty"),
    ("NIFTY CONSR DURBL", "NSE", "Nifty Consumer Durables"),
    ("NIFTY OIL AND GAS", "NSE", "Nifty Oil & Gas"),
];

/// A symbol that no longer trades but whose history Kite still serves under a successor's
/// token. Candles after `last_date` belong to the successor and are dropped; Kite's scaling of
/// the rest is undone through `KITE_ADJUSTMENTS`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LegacySeries {
    pub token: i64,
    pub last_date: NaiveDate,
}

/// `LEGACY_SERIES`, keyed by upper-case symbol.
pub const LEGACY_SERIES: [(&str, LegacySeries); 1] = [
    // Demerger, ex-date 2025-10-14: renamed TMPV (same token), CV arm listed as TMCV.
    (
        "TATAMOTORS",
        LegacySeries {
            token: 884737,
            last_date: date(2025, 10, 13),
        },
    ),
];

/// Kite multiplies every candle dated before `ex_date` by `kite_factor`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorporateAction {
    pub ex_date: NaiveDate,
    pub kite_factor: f64,
}

const fn action(ex_date: NaiveDate, kite_factor: f64) -> CorporateAction {
    CorporateAction {
        ex_date,
        kite_factor,
    }
}

/// `KITE_ADJUSTMENTS`: Kite back-adjusts history for bonuses, splits, demergers and large
/// dividends, but trades are stored at real quantities, so stored prices must be as traded.
/// Keyed by upper-case symbol; actions sorted by ex-date.
pub const KITE_ADJUSTMENTS: [(&str, &[CorporateAction]); 10] = [
    ("ADANIENT", &[action(date(2025, 11, 17), 0.96949)]),
    ("ADANIPOWER", &[action(date(2025, 9, 22), 0.2)]),
    ("HDFCBANK", &[action(date(2025, 8, 26), 0.5)]),
    ("INDUSTOWER", &[action(date(2026, 8, 10), 0.96373)]),
    (
        "ITC",
        &[
            action(date(2025, 1, 6), 0.86491),
            action(date(2026, 2, 4), 0.97946),
            action(date(2026, 5, 27), 0.97349),
        ],
    ),
    (
        "LICI",
        &[
            action(date(2026, 5, 29), 0.5),
            action(date(2026, 6, 25), 0.97709),
        ],
    ),
    ("MOTHERSON", &[action(date(2025, 7, 18), 0.66667)]),
    ("RELIANCE", &[action(date(2024, 10, 28), 0.5)]),
    ("TATAMOTORS", &[action(date(2025, 10, 14), 0.6885)]),
    (
        "VEDL",
        &[
            action(date(2024, 9, 10), 0.95655),
            action(date(2025, 8, 26), 0.96445),
            action(date(2026, 4, 30), 0.5234),
        ],
    ),
];

pub fn legacy_series(key: &str) -> Option<LegacySeries> {
    LEGACY_SERIES
        .iter()
        .find(|(symbol, _)| *symbol == key)
        .map(|(_, series)| *series)
}

fn adjustments(key: &str) -> &'static [CorporateAction] {
    KITE_ADJUSTMENTS
        .iter()
        .find(|(symbol, _)| *symbol == key)
        .map_or(&[], |(_, actions)| *actions)
}

/// Python's `(symbol or "").strip().upper()`.
fn symbol_key(symbol: Option<&str>) -> String {
    symbol.unwrap_or("").trim().to_uppercase()
}

/// `_restore_traded_prices`: undoes Kite's corporate-action scaling so stored prices match what
/// traded, and drops a `LEGACY_SERIES` symbol's candles after its last day. Symbols in neither
/// table pass through unchanged.
pub fn restore_traded_prices(symbol: Option<&str>, candles: Vec<Candle>) -> Vec<Candle> {
    let key = symbol_key(symbol);
    let legacy = legacy_series(&key);
    let actions = adjustments(&key);
    if legacy.is_none() && actions.is_empty() {
        return candles;
    }
    candles
        .into_iter()
        .filter(|c| legacy.is_none_or(|l| c.date <= l.last_date))
        .map(|c| unscale(c, actions))
        .collect()
}

/// `_unscale`: divides open/high/low/close by the product of the factors of every action
/// after the candle's date, rounded to 2 places.
fn unscale(candle: Candle, actions: &[CorporateAction]) -> Candle {
    let divisor = actions
        .iter()
        .filter(|a| candle.date < a.ex_date)
        .fold(1.0_f64, |product, a| product * a.kite_factor);
    if divisor == 1.0 {
        return candle;
    }
    Candle {
        open: py_round(candle.open / divisor, 2),
        high: py_round(candle.high / divisor, 2),
        low: py_round(candle.low / divisor, 2),
        close: py_round(candle.close / divisor, 2),
        ..candle
    }
}

/// The graceful-cancel flag of the two Kite job kinds (Python's module-level `_cancel_event`).
#[derive(Clone, Debug, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    /// `cancel_sync`.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// `reset_cancel`.
    pub fn reset(&self) {
        self.0.store(false, Ordering::SeqCst);
    }

    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// `_wait_turn`: sleeps until `INSTRUMENT_INTERVAL` has passed since `last_start` (`None` =
/// never started) and returns the new start time.
pub async fn wait_turn(last_start: Option<Instant>) -> Instant {
    if let Some(last) = last_start {
        tokio::time::sleep_until(last + INSTRUMENT_INTERVAL).await;
    }
    Instant::now()
}

/// One trade fill and that day's stored price range: (symbol, date, price, low, high).
pub type Fill = (Option<String>, NaiveDate, f64, f64, f64);

/// `describe_price_mismatches`: one line per symbol with at least one fill outside
/// `[low, high]` widened by `FILL_RANGE_TOLERANCE`, in order of each symbol's first miss.
pub fn describe_price_mismatches(fills: &[Fill]) -> Vec<String> {
    let mut total: HashMap<Option<&str>, usize> = HashMap::new();
    let mut misses: Vec<(Option<&str>, Vec<&Fill>)> = Vec::new();
    for fill in fills {
        let (symbol, _, price, low, high) = fill;
        let symbol = symbol.as_deref();
        *total.entry(symbol).or_default() += 1;
        let inside = low * (1.0 - FILL_RANGE_TOLERANCE) <= *price
            && *price <= high * (1.0 + FILL_RANGE_TOLERANCE);
        if !inside {
            match misses.iter_mut().find(|(s, _)| *s == symbol) {
                Some((_, outside)) => outside.push(fill),
                None => misses.push((symbol, vec![fill])),
            }
        }
    }
    misses
        .into_iter()
        .map(|(symbol, outside)| {
            let (_, d, price, low, high) = outside[0];
            format!(
                "{}: {} of {} fills outside Kite's day range (e.g. {} fill {price:.2} vs \
                 {low:.2}–{high:.2}) — Kite likely rescaled history for a corporate action; \
                 add it to KITE_ADJUSTMENTS",
                symbol.unwrap_or("None"),
                outside.len(),
                total[&symbol],
                iso_date(*d),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candle(d: NaiveDate, price: f64) -> Candle {
        Candle {
            date: d,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: 1,
        }
    }

    fn fill(symbol: &str, d: NaiveDate, price: f64, low: f64, high: f64) -> Fill {
        (Some(symbol.to_string()), d, price, low, high)
    }

    #[tokio::test]
    async fn starts_are_spaced_by_interval() {
        let mut starts = Vec::new();
        let mut last_start = None;
        for _ in 0..4 {
            let start = wait_turn(last_start).await;
            starts.push(start);
            last_start = Some(start);
        }
        for pair in starts.windows(2) {
            let gap = (pair[1] - pair[0]).as_secs_f64();
            assert!((0.49..0.6).contains(&gap), "gap {gap}");
        }
    }

    #[tokio::test]
    async fn slow_instrument_does_not_add_extra_wait() {
        let last_start = Instant::now() - INSTRUMENT_INTERVAL * 2;
        let before = Instant::now();
        wait_turn(Some(last_start)).await;
        assert!(before.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn legacy_prices_divided_by_kite_factor() {
        // Kite's 2024-03-14 TATAMOTORS close; the user's fills that day were 965.40–967.50.
        let out = restore_traded_prices(Some("TATAMOTORS"), vec![candle(date(2024, 3, 14), 666.3)]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].close, 967.76);
        assert_eq!(
            (out[0].open, out[0].high, out[0].low),
            (967.76, 967.76, 967.76)
        );
        assert_eq!(out[0].volume, 1);
    }

    #[test]
    fn legacy_candles_after_last_date_dropped() {
        let last = legacy_series("TATAMOTORS").unwrap().last_date;
        let candles = vec![candle(last, 454.95), candle(date(2025, 10, 14), 395.45)];
        let out = restore_traded_prices(Some("TATAMOTORS"), candles);
        assert_eq!(out.iter().map(|c| c.date).collect::<Vec<_>>(), vec![last]);
    }

    #[test]
    fn legacy_symbol_match_ignores_case_and_whitespace() {
        let out =
            restore_traded_prices(Some(" tatamotors "), vec![candle(date(2024, 3, 14), 666.3)]);
        assert_eq!(out[0].close, 967.76);
    }

    #[test]
    fn non_legacy_symbol_passes_through_unchanged() {
        let candles = vec![candle(date(2026, 1, 1), 100.0)];
        assert_eq!(
            restore_traded_prices(Some("INFY"), candles.clone()),
            candles
        );
        assert_eq!(restore_traded_prices(None, candles.clone()), candles);
    }

    #[test]
    fn tatamotors_uses_tmpv_token() {
        assert_eq!(legacy_series("TATAMOTORS").unwrap().token, 884737);
    }

    #[test]
    fn bonus_before_ex_date_restored() {
        let out = restore_traded_prices(Some("RELIANCE"), vec![candle(date(2024, 10, 25), 1316.0)]);
        assert_eq!(out[0].close, 2632.0);
    }

    #[test]
    fn candle_on_ex_date_untouched() {
        let out =
            restore_traded_prices(Some("RELIANCE"), vec![candle(date(2024, 10, 28), 1334.35)]);
        assert_eq!(out[0].close, 1334.35);
    }

    #[test]
    fn multiple_actions_compound() {
        let out = restore_traded_prices(
            Some("VEDL"),
            vec![
                candle(date(2024, 8, 1), 225.0),
                candle(date(2025, 9, 1), 225.0),
            ],
        );
        assert_eq!(
            out[0].close,
            py_round(225.0 / (0.95655 * 0.96445 * 0.5234), 2)
        );
        assert_eq!(out[1].close, py_round(225.0 / 0.5234, 2));
    }

    #[test]
    fn split_restored() {
        let out = restore_traded_prices(Some("ADANIPOWER"), vec![candle(date(2025, 6, 10), 119.2)]);
        assert_eq!(out[0].close, 596.0);
    }

    #[test]
    fn adjustments_keyed_upper_case() {
        for (key, actions) in KITE_ADJUSTMENTS {
            assert_eq!(key, key.trim().to_uppercase());
            assert!(
                actions
                    .windows(2)
                    .all(|pair| pair[0].ex_date <= pair[1].ex_date)
            );
        }
    }

    #[test]
    fn fills_inside_range_not_reported() {
        let fills = [
            fill("INFY", date(2024, 1, 2), 1500.0, 1490.0, 1510.0),
            fill("INFY", date(2024, 1, 3), 1490.0, 1490.0, 1510.0),
        ];
        assert!(describe_price_mismatches(&fills).is_empty());
    }

    #[test]
    fn fill_within_tolerance_not_reported() {
        let fills = [fill(
            "INFY",
            date(2024, 1, 2),
            1510.0 * 1.009,
            1490.0,
            1510.0,
        )];
        assert!(describe_price_mismatches(&fills).is_empty());
    }

    #[test]
    fn fill_outside_range_reported() {
        let fills = [
            fill("RELIANCE", date(2024, 4, 12), 2959.5, 1450.0, 1480.0),
            fill("RELIANCE", date(2024, 11, 11), 1275.0, 1260.0, 1290.0),
        ];
        let lines = describe_price_mismatches(&fills);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with(
            "RELIANCE: 1 of 2 fills outside Kite's day range (e.g. 2024-04-12 fill 2959.50 vs 1450.00–1480.00)"
        ));
    }

    #[test]
    fn one_line_per_symbol_in_input_order() {
        let fills = [
            fill("HDFCBANK", date(2025, 1, 2), 1700.0, 850.0, 860.0),
            fill("HDFCBANK", date(2025, 1, 3), 1710.0, 855.0, 865.0),
            fill("VEDL", date(2024, 8, 1), 450.0, 225.0, 230.0),
        ];
        let lines = describe_price_mismatches(&fills);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("HDFCBANK: 2 of 2"));
        assert!(lines[1].starts_with("VEDL: 1 of 1"));
    }

    #[test]
    fn mismatch_line_matches_python_text() {
        // describe_price_mismatches([("X", date(2024, 1, 2), 100.125, 50.0, 60.005)])
        let lines =
            describe_price_mismatches(&[fill("X", date(2024, 1, 2), 100.125, 50.0, 60.005)]);
        assert_eq!(
            lines,
            vec![
                "X: 1 of 1 fills outside Kite's day range (e.g. 2024-01-02 fill 100.12 vs \
                 50.00–60.01) — Kite likely rescaled history for a corporate action; add it to \
                 KITE_ADJUSTMENTS"
                    .to_string()
            ]
        );
        // describe_price_mismatches([(None, date(2024, 1, 2), 0.125, 50.0, 60.015)])
        let lines = describe_price_mismatches(&[(None, date(2024, 1, 2), 0.125, 50.0, 60.015)]);
        assert!(lines[0].starts_with(
            "None: 1 of 1 fills outside Kite's day range (e.g. 2024-01-02 fill 0.12 vs 50.00–60.02)"
        ));
    }

    #[test]
    fn cancel_flag_sets_and_resets() {
        let flag = CancelFlag::default();
        let clone = flag.clone();
        assert!(!flag.is_set());
        clone.cancel();
        assert!(flag.is_set());
        flag.reset();
        assert!(!clone.is_set());
    }
}
