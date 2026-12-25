//! `services::market_indicators` against pandas 3.0.2 reference output.
//!
//! The fixtures in `tests/fixtures/indicators/` hold an input OHLC series and every indicator's
//! value as computed by `app/services/market_indicators.py` (null = NaN). `demo.json` is
//! `data/demo/ohlc/NIFTY50.json`; `synthetic.json` adds flat stretches, a missing week and
//! weekend rows. Values must match bit for bit.

use backend::services::market_indicators::{self as mi, Ohlc};
use chrono::NaiveDate;
use serde_json::Value;

struct Fixture {
    ohlc: Ohlc,
    expected: Value,
}

fn load(name: &str) -> Fixture {
    let path = format!(
        "{}/tests/fixtures/indicators/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let column = |key: &str| -> Vec<f64> {
        raw[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect()
    };
    let dates = raw["dates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| NaiveDate::parse_from_str(d.as_str().unwrap(), "%Y-%m-%d").unwrap())
        .collect();
    Fixture {
        ohlc: Ohlc {
            dates,
            open: column("open"),
            high: column("high"),
            low: column("low"),
            close: column("close"),
        },
        expected: raw["expected"].clone(),
    }
}

fn assert_series(fixture: &Fixture, key: &str, actual: &[f64]) {
    let expected = fixture.expected[key].as_array().unwrap();
    assert_eq!(actual.len(), expected.len(), "{key}: length");
    let mismatches: Vec<String> = actual
        .iter()
        .zip(expected)
        .enumerate()
        .filter(|(_, (a, e))| match e.as_f64() {
            None => !a.is_nan(),
            Some(e) => a.to_bits() != e.to_bits() && !(**a == 0.0 && e == 0.0),
        })
        .map(|(i, (a, e))| format!("[{i}] rust {a:?} vs python {e}"))
        .collect();
    assert!(
        mismatches.is_empty(),
        "{key}: {} mismatch(es), first: {:?}",
        mismatches.len(),
        &mismatches[..mismatches.len().min(5)]
    );
}

fn check_moving_averages_and_momentum(name: &str) {
    let f = load(name);
    let close = &f.ohlc.close;

    assert_series(&f, "ema_9", &mi::ema(close, 9));
    assert_series(&f, "ema_20", &mi::ema(close, 20));
    assert_series(&f, "sma_20", &mi::sma(close, 20));
    assert_series(&f, "sma_50", &mi::sma(close, 50));
    assert_series(&f, "sma_200", &mi::sma(close, 200));
    let slope: Vec<Value> = mi::sma_slope(&mi::sma(close, 200), 21)
        .into_iter()
        .map(|s| s.map_or(Value::Null, Value::from))
        .collect();
    assert_eq!(
        Value::Array(slope),
        f.expected["sma_slope_200"],
        "sma_slope_200"
    );
    assert_series(&f, "rsi_14", &mi::rsi(close, 14));
    let macd = mi::macd(close);
    assert_series(&f, "macd_line", &macd.macd_line);
    assert_series(&f, "macd_signal", &macd.signal_line);
    assert_series(&f, "macd_histogram", &macd.histogram);
    assert_series(&f, "weekly_rsi_14", &mi::weekly_rsi(&f.ohlc, 14));
    let streaks: Vec<Value> = mi::streaks(close).into_iter().map(Value::from).collect();
    assert_eq!(Value::Array(streaks), f.expected["streaks"], "streaks");
}

#[test]
fn moving_averages_and_momentum_match_pandas_on_demo_nifty50() {
    check_moving_averages_and_momentum("demo");
}

#[test]
fn moving_averages_and_momentum_match_pandas_on_synthetic_edge_cases() {
    check_moving_averages_and_momentum("synthetic");
}

fn check_trend_volatility_and_drawdown(name: &str) {
    let f = load(name);
    let close = &f.ohlc.close;

    let adx = mi::adx(&f.ohlc);
    assert_series(&f, "adx", &adx.adx);
    assert_series(&f, "plus_di", &adx.plus_di);
    assert_series(&f, "minus_di", &adx.minus_di);
    let cross = mi::golden_death_cross(close);
    assert_eq!(
        serde_json::json!({
            "cross_state": cross.cross_state,
            "days_since_cross": cross.days_since_cross,
        }),
        f.expected["golden_death_cross"],
        "golden_death_cross"
    );
    let atr = mi::atr(&f.ohlc);
    assert_series(&f, "atr", &atr.atr);
    assert_series(&f, "atr_pct", &atr.atr_pct);
    let bb = mi::bollinger(close);
    assert_series(&f, "bb_upper", &bb.upper);
    assert_series(&f, "bb_mid", &bb.mid);
    assert_series(&f, "bb_lower", &bb.lower);
    assert_series(&f, "bb_bw", &bb.bandwidth);
    assert_series(&f, "bb_pct_b", &bb.pct_b);
    assert_series(
        &f,
        "rolling_volatility_20",
        &mi::rolling_volatility(close, 20),
    );
    assert_series(
        &f,
        "rolling_volatility_60",
        &mi::rolling_volatility(close, 60),
    );
    assert_eq!(
        mi::volatility_percentile(close, 60).map(Value::from),
        Some(f.expected["volatility_percentile_60"].clone()),
        "volatility_percentile_60"
    );
    assert_series(
        &f,
        "drawdown_from_recent_high_60",
        &mi::drawdown_from_recent_high(close, 60),
    );
    assert_series(
        &f,
        "drawdown_from_recent_high_252",
        &mi::drawdown_from_recent_high(close, 252),
    );
    let dd = mi::max_drawdown_and_underwater(close);
    assert_eq!(
        serde_json::json!({
            "max_drawdown": dd.max_drawdown,
            "current_drawdown": dd.current_drawdown,
            "underwater_days": dd.underwater_days,
        }),
        f.expected["max_drawdown_and_underwater"],
        "max_drawdown_and_underwater"
    );
    assert_series(&f, "gap_pct", &mi::gap_pct(&f.ohlc));
    for window in [5, 21, 63, 252] {
        assert_series(
            &f,
            &format!("rolling_return_{window}"),
            &mi::rolling_return(close, window),
        );
    }
}

#[test]
fn trend_volatility_and_drawdown_match_pandas_on_demo_nifty50() {
    check_trend_volatility_and_drawdown("demo");
}

#[test]
fn trend_volatility_and_drawdown_match_pandas_on_synthetic_edge_cases() {
    check_trend_volatility_and_drawdown("synthetic");
}
