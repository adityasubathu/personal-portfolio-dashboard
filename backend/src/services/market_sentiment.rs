//! Port of `app/services/market_sentiment.py`: the Market Sentiment page's four responses,
//! computed on request from index OHLC in `price_history`.

use serde_json::{Map, Value};
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::num::{py_round, to_f64};
use crate::schemas::market_sentiment::{
    HorizonLong, HorizonMid, HorizonShort, Horizons, Sentiment, SentimentFlags, SentimentSummary,
    TrendCell, Vix, VixLong, VixMid, VixShort,
};
use crate::services::charts::price_rows;
use crate::services::market_indicators::{self as mi, Ohlc};
use crate::time::iso_date;

/// `SENTIMENT_INDICES`: the `index` query value → index tradingsymbol.
pub fn sentiment_symbol(index: &str) -> Option<&'static str> {
    match index {
        "nifty50" => Some("NIFTY 50"),
        "nifty500" => Some("NIFTY 500"),
        _ => None,
    }
}

/// `_load_ohlc_df`: the INDEX instrument's daily bars, or `None` if it or its history is missing.
/// A NULL or zero open/high/low falls back to the close, like Python's `float(r.open or r.close)`.
pub async fn load_ohlc(pool: &PgPool, tradingsymbol: &str) -> AppResult<Option<Ohlc>> {
    let ids: Vec<(i32,)> = sqlx::query_as(
        "SELECT id FROM instruments WHERE tradingsymbol = $1 AND instrument_type = 'INDEX'",
    )
    .bind(tradingsymbol)
    .fetch_all(pool)
    .await?;
    let id = match ids.as_slice() {
        [] => return Ok(None),
        [(id,)] => *id,
        _ => {
            return Err(AppError::Internal(format!(
                "multiple INDEX instruments named {tradingsymbol}"
            )));
        }
    };
    let rows = price_rows(pool, id).await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut ohlc = Ohlc::default();
    for r in rows {
        let or_close = |v: Option<rust_decimal::Decimal>| {
            to_f64(v.filter(|d| !d.is_zero()).unwrap_or(r.close))
        };
        ohlc.dates.push(r.price_date);
        ohlc.open.push(or_close(r.open));
        ohlc.high.push(or_close(r.high));
        ohlc.low.push(or_close(r.low));
        ohlc.close.push(to_f64(r.close));
    }
    Ok(Some(ohlc))
}

/// `_safe`: rounded to 2 decimals, or `None` for NaN/inf.
fn safe(x: f64) -> Option<f64> {
    x.is_finite().then(|| py_round(x, 2))
}

fn last(series: &[f64]) -> f64 {
    series.last().copied().unwrap_or(f64::NAN)
}

/// pandas `Series.max()` / `.min()` (skip NaN; NaN if nothing left).
fn nan_max(values: &[f64]) -> f64 {
    values
        .iter()
        .copied()
        .filter(|v| !v.is_nan())
        .reduce(f64::max)
        .unwrap_or(f64::NAN)
}

fn nan_min(values: &[f64]) -> f64 {
    values
        .iter()
        .copied()
        .filter(|v| !v.is_nan())
        .reduce(f64::min)
        .unwrap_or(f64::NAN)
}

fn tail<T>(values: &[T], n: usize) -> &[T] {
    &values[values.len().saturating_sub(n)..]
}

// ── VIX ───────────────────────────────────────────────────────────────────────

fn vix_short(vix: &Ohlc) -> VixShort {
    let close = &vix.close;
    let n = close.len();
    VixShort {
        vix_day_chg: safe((close[n - 1] / close[n - 2] - 1.0) * 100.0),
        vix_5d_chg: safe((close[n - 1] / close[n - 5] - 1.0) * 100.0),
        vix_current: safe(close[n - 1]),
    }
}

fn vix_mid(vix: &Ohlc) -> VixMid {
    let sma20 = last(&mi::rolling_mean(&vix.close, 20));
    let current = last(&vix.close);
    VixMid {
        vix_current: safe(current),
        vix_sma20: safe(sma20),
        vix_vs_sma20_pct: if sma20 != 0.0 && !sma20.is_nan() {
            safe((current / sma20 - 1.0) * 100.0)
        } else {
            None
        },
        vix_above_sma20: (!sma20.is_nan()).then_some(current > sma20),
    }
}

fn vix_long(vix: &Ohlc) -> VixLong {
    let current = last(&vix.close);
    let below = vix.close.iter().filter(|&&c| c < current).count();
    VixLong {
        vix_current: safe(current),
        vix_pct_rank: py_round(below as f64 / vix.close.len() as f64 * 100.0, 1),
    }
}

// ── Trend scoring ─────────────────────────────────────────────────────────────

/// `_trend_cell`: score the three signals; `fading` = score 2 with only the direction failing.
fn trend_cell(signals: [(&str, bool); 3], direction_key: &str) -> TrendCell {
    let score = signals.iter().filter(|(_, on)| *on).count();
    let label = match score {
        3 => "Bullish",
        2 => "Mostly Bullish",
        1 => "Mostly Bearish",
        _ => "Bearish",
    };
    let direction = signals
        .iter()
        .find(|(key, _)| *key == direction_key)
        .is_some_and(|(_, on)| *on);
    let mut map = Map::new();
    for (key, on) in signals {
        map.insert(key.to_string(), Value::Bool(on));
    }
    TrendCell {
        label,
        signals: map,
        fading: score == 2 && !direction,
    }
}

fn trend_short(ohlc: &Ohlc) -> TrendCell {
    let close = last(&ohlc.close);
    let e20 = last(&mi::ema(&ohlc.close, 20));
    let hist = last(&mi::macd(&ohlc.close).histogram);
    let ret_1m = last(&mi::rolling_return(&ohlc.close, 21));
    trend_cell(
        [
            ("ema20", close > e20),
            ("macd", hist > 0.0),
            ("ret_1m", ret_1m > 0.0),
        ],
        "macd",
    )
}

fn trend_mid(ohlc: &Ohlc) -> TrendCell {
    let close = last(&ohlc.close);
    let s50 = last(&mi::sma(&ohlc.close, 50));
    let adx = mi::adx(ohlc);
    let ret_3m = last(&mi::rolling_return(&ohlc.close, 63));
    trend_cell(
        [
            ("sma50", close > s50),
            ("di", last(&adx.plus_di) > last(&adx.minus_di)),
            ("ret_3m", ret_3m > 0.0),
        ],
        "di",
    )
}

fn trend_long(ohlc: &Ohlc) -> TrendCell {
    let close = last(&ohlc.close);
    let s200 = mi::sma(&ohlc.close, 200);
    let slope = mi::sma_slope(&s200, 21).last().copied().flatten();
    let ret_1y = last(&mi::rolling_return(&ohlc.close, 252));
    trend_cell(
        [
            ("sma200", close > last(&s200)),
            ("sma200_slope", slope == Some("rising")),
            ("ret_1y", ret_1y > 0.0),
        ],
        "sma200_slope",
    )
}

// ── Composite helpers ─────────────────────────────────────────────────────────

/// `_detect_ema_cross` with `lookback = 3`.
fn detect_ema_cross(ema9: &[f64], ema20: &[f64]) -> Option<&'static str> {
    const LOOKBACK: usize = 3;
    let n = ema9.len();
    if n < LOOKBACK + 1 {
        return None;
    }
    let first = ema9[n - LOOKBACK - 1] > ema20[n - LOOKBACK - 1];
    let now = ema9[n - 1] > ema20[n - 1];
    match (first, now) {
        (false, true) => Some("bullish"),
        (true, false) => Some("bearish"),
        _ => None,
    }
}

fn vol_regime(ohlc: &Ohlc) -> &'static str {
    let atr_pct: Vec<f64> = mi::atr(ohlc)
        .atr_pct
        .into_iter()
        .filter(|v| !v.is_nan())
        .collect();
    let Some(&current) = atr_pct.last() else {
        return "Normal";
    };
    let below = atr_pct.iter().filter(|&&v| v < current).count();
    let pct = below as f64 / atr_pct.len() as f64 * 100.0;
    if pct < 33.0 {
        "Low"
    } else if pct < 66.0 {
        "Normal"
    } else if pct < 90.0 {
        "High"
    } else {
        "Elevated"
    }
}

/// `_momentum_divergence` with `lookback = 20`.
fn momentum_divergence(close: &[f64], rsi14: &[f64]) -> bool {
    const LOOKBACK: usize = 20;
    if close.len() < LOOKBACK + 2 {
        return false;
    }
    let price_tail = tail(close, LOOKBACK);
    let rsi_tail = tail(rsi14, LOOKBACK);
    let (price, rsi) = (last(close), last(rsi14));
    let price_new_high = price >= nan_max(price_tail);
    let rsi_not_high = rsi < nan_max(rsi_tail);
    let price_new_low = price <= nan_min(price_tail);
    let rsi_not_low = rsi > nan_min(rsi_tail);
    (price_new_high && rsi_not_high) || (price_new_low && rsi_not_low)
}

// ── API-facing functions ──────────────────────────────────────────────────────

pub async fn sentiment_summary(
    pool: &PgPool,
    symbol: &str,
) -> AppResult<Sentiment<SentimentSummary>> {
    let Some(df) = load_ohlc(pool, symbol).await?.filter(|o| o.len() >= 20) else {
        return Ok(Sentiment::no_data());
    };
    let close = &df.close;
    let rsi14 = mi::rsi(close, 14);
    let macd = mi::macd(close);
    let adx = mi::adx(&df);
    let cross = mi::golden_death_cross(close);
    let dd = mi::max_drawdown_and_underwater(close);
    let vol_pct = mi::volatility_percentile(close, 60);
    let streak = mi::streaks(close).last().copied().unwrap_or(0);
    let gap = mi::gap_pct(&df);
    let s200 = mi::sma(close, 200);
    let s200_slope = mi::sma_slope(&s200, 21).last().copied().flatten();
    let wrsi = mi::weekly_rsi(&df, 14);
    let vol_reg = vol_regime(&df);
    let bb = mi::bollinger(close);
    let ema9 = mi::ema(close, 9);
    let ema20 = mi::ema(close, 20);

    let bb_bw: Vec<f64> = bb
        .bandwidth
        .iter()
        .copied()
        .filter(|v| !v.is_nan())
        .collect();
    let bb_squeeze = bb_bw.len() >= 60 && last(&bb_bw) <= nan_min(tail(&bb_bw, 60));

    let vix = load_ohlc(pool, "INDIA VIX").await?.unwrap_or_default();
    let vix_s = (vix.len() >= 5).then(|| vix_short(&vix));
    let vix_day_chg = vix_s.as_ref().and_then(|v| v.vix_day_chg);
    let vix_m = (vix.len() >= 20).then(|| vix_mid(&vix));
    let vix_l = (vix.len() >= 2).then(|| vix_long(&vix));

    let rsi_last = safe(last(&rsi14));
    let adx_last = safe(last(&adx.adx));
    Ok(Sentiment::Data(SentimentSummary {
        as_of: iso_date(*df.dates.last().expect("len >= 20")),
        close: safe(last(close)),
        horizons: Horizons {
            short: HorizonShort {
                trend: trend_short(&df),
                rsi14: rsi_last,
                macd_hist: safe(last(&macd.histogram)),
                vol_regime: vol_reg,
                vix: Vix::from_option(vix_s),
            },
            mid: HorizonMid {
                trend: trend_mid(&df),
                adx: adx_last,
                weekly_rsi: safe(last(&wrsi)),
                vol_regime: vol_reg,
                vix: Vix::from_option(vix_m),
            },
            long: HorizonLong {
                trend: trend_long(&df),
                sma200_slope: s200_slope,
                drawdown_from_ath_pct: dd.current_drawdown,
                vol_percentile: vol_pct,
                vix: Vix::from_option(vix_l),
            },
        },
        flags: SentimentFlags {
            divergence: momentum_divergence(close, &rsi14),
            cross_state: cross.cross_state,
            days_since_cross: cross.days_since_cross,
            streak,
            gap_pct: safe(last(&gap)),
            rsi14: rsi_last,
            above_200dma: last(close) > last(&s200),
            adx: adx_last,
            bb_squeeze,
            bb_pct_b: safe(last(&bb.pct_b)),
            ema_cross: detect_ema_cross(&ema9, &ema20),
            underwater_days: dd.underwater_days,
            vix_day_chg,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trend_cell_labels_and_fading() {
        let cell = trend_cell([("a", true), ("dir", false), ("c", true)], "dir");
        assert_eq!(cell.label, "Mostly Bullish");
        assert!(cell.fading);
        let cell = trend_cell([("a", true), ("dir", true), ("c", false)], "dir");
        assert_eq!(cell.label, "Mostly Bullish");
        assert!(!cell.fading);
        assert_eq!(trend_cell([("a", true); 3], "a").label, "Bullish");
        assert_eq!(trend_cell([("a", false); 3], "a").label, "Bearish");
        let cell = trend_cell([("z", true), ("a", true), ("m", true)], "a");
        let keys: Vec<&str> = cell.signals.keys().map(String::as_str).collect();
        assert_eq!(keys, ["z", "a", "m"]);
    }

    #[test]
    fn ema_cross_looks_back_three_bars() {
        assert_eq!(
            detect_ema_cross(&[1.0, 1.0, 1.0, 3.0], &[2.0; 4]),
            Some("bullish")
        );
        assert_eq!(
            detect_ema_cross(&[3.0, 1.0, 1.0, 1.0], &[2.0; 4]),
            Some("bearish")
        );
        assert_eq!(detect_ema_cross(&[3.0, 1.0, 1.0, 3.0], &[2.0; 4]), None);
        assert_eq!(detect_ema_cross(&[1.0, 3.0, 3.0], &[2.0; 3]), None);
    }
}
