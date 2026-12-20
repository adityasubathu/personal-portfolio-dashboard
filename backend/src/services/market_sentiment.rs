//! Port of `app/services/market_sentiment.py`: the Market Sentiment page's four responses,
//! computed on request from index OHLC in `price_history`.

use chrono::Months;
use serde_json::{Map, Value};
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::num::{np_round, py_round, to_f64};
use crate::schemas::market_sentiment::{
    BreadthDrawdowns, BreadthRatios, BreadthRegime, BreadthReturns, Candle, HorizonLong,
    HorizonMid, HorizonShort, Horizons, IndicatorPoint, MarketBreadth, RelativeStrength,
    SectorTrend, SectorTrendPerf, SectorTrendRow, SectorTrends, Sentiment, SentimentFlags,
    SentimentOscillators, SentimentOverlays, SentimentSeries, SentimentSummary, TrendCell, Vix,
    VixLong, VixMid, VixShort,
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

// ── Series and breadth ────────────────────────────────────────────────────────

/// `_to_points`: one `{time, value}` per bar, value rounded to 2 decimals or `null`.
fn to_points(ohlc: &Ohlc, series: &[f64], from: usize) -> Vec<IndicatorPoint> {
    ohlc.dates[from..]
        .iter()
        .zip(&series[from..])
        .map(|(&date, &v)| IndicatorPoint {
            time: iso_date(date),
            value: v.is_finite().then(|| py_round(v, 2)),
        })
        .collect()
}

// ── Breadth helpers ───────────────────────────────────────────────────────────

fn breadth_regime(r: BreadthReturns) -> &'static str {
    let up = |v: Option<f64>| v.is_some_and(|v| v > 0.0);
    let dn = |v: Option<f64>| v.is_some_and(|v| v < 0.0);
    let all = [r.nifty50, r.next50, r.mid150, r.small250];
    if all.iter().all(|&v| up(v)) {
        "Broad Rally"
    } else if all.iter().all(|&v| dn(v)) {
        "Broad Selloff"
    } else if up(r.nifty50) && dn(r.mid150) && dn(r.small250) {
        "Narrow Rally"
    } else if dn(r.nifty50) && up(r.mid150) && up(r.small250) {
        "Narrow Selloff"
    } else {
        "Rotation"
    }
}

/// `_relative_strength_order`: segments by 1-month return, highest first (stable; `None` last).
fn relative_strength(returns_1m: BreadthReturns) -> RelativeStrength {
    let mut segments = [
        ("nifty50", "Nifty50", returns_1m.nifty50),
        ("next50", "Next50", returns_1m.next50),
        ("mid150", "Mid150", returns_1m.mid150),
        ("small250", "Small250", returns_1m.small250),
    ];
    let key = |v: Option<f64>| v.unwrap_or(f64::NEG_INFINITY);
    segments.sort_by(|a, b| {
        key(b.2)
            .partial_cmp(&key(a.2))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let order = segments
        .iter()
        .map(|(_, label, _)| *label)
        .collect::<Vec<_>>()
        .join(" > ");
    let mut top2 = [segments[0].0, segments[1].0];
    top2.sort_unstable();
    let tone = match top2 {
        ["mid150", "small250"] => "risk_on",
        ["next50", "nifty50"] => "risk_off",
        _ => "mixed",
    };
    RelativeStrength {
        order,
        tone,
        returns_1m,
    }
}

fn segment_drawdowns(segments: [&Ohlc; 4]) -> BreadthDrawdowns {
    let dd = |ohlc: &Ohlc| safe(last(&mi::drawdown_from_recent_high(&ohlc.close, 252)));
    let [nifty50, next50, mid150, small250] = segments.map(dd);
    let n50_dd = nifty50.unwrap_or(0.0);
    let s250_dd = small250.unwrap_or(0.0);
    BreadthDrawdowns {
        nifty50,
        next50,
        mid150,
        small250,
        stress_flag: n50_dd != 0.0 && s250_dd.abs() > 5.0 && s250_dd.abs() > 2.5 * n50_dd.abs(),
    }
}

pub async fn sentiment_series(
    pool: &PgPool,
    days: i64,
    symbol: &str,
) -> AppResult<Sentiment<SentimentSeries>> {
    let Some(df) = load_ohlc(pool, symbol).await?.filter(|o| !o.is_empty()) else {
        return Ok(Sentiment::no_data());
    };
    let close = &df.close;
    let ema9 = mi::ema(close, 9);
    let ema20 = mi::ema(close, 20);
    let s50 = mi::sma(close, 50);
    let s100 = mi::sma(close, 100);
    let s200 = mi::sma(close, 200);
    let bb = mi::bollinger(close);
    let rsi14 = mi::rsi(close, 14);
    let rsi14_weekly = mi::weekly_rsi(&df, 14);
    let macd = mi::macd(close);
    let adx = mi::adx(&df);
    let atr = mi::atr(&df);
    let rv20 = mi::rolling_volatility(close, 20);
    let rv60 = mi::rolling_volatility(close, 60);

    let from = match usize::try_from(days) {
        Ok(days) if days > 0 => df.len().saturating_sub(days),
        _ => 0,
    };
    let s = |series: &[f64]| to_points(&df, series, from);
    let candles = (from..df.len())
        .map(|i| Candle {
            time: iso_date(df.dates[i]),
            open: np_round(df.open[i], 2),
            high: np_round(df.high[i], 2),
            low: np_round(df.low[i], 2),
            close: np_round(df.close[i], 2),
        })
        .collect();

    Ok(Sentiment::Data(SentimentSeries {
        candles,
        overlays: SentimentOverlays {
            ema9: s(&ema9),
            ema20: s(&ema20),
            sma50: s(&s50),
            sma100: s(&s100),
            sma200: s(&s200),
            bb_upper: s(&bb.upper),
            bb_mid: s(&bb.mid),
            bb_lower: s(&bb.lower),
        },
        oscillators: SentimentOscillators {
            rsi14: s(&rsi14),
            rsi14_weekly: s(&rsi14_weekly),
            macd_hist: s(&macd.histogram),
            adx: s(&adx.adx),
            atr_pct: s(&atr.atr_pct),
            realized_vol_20: s(&rv20),
            realized_vol_60: s(&rv60),
        },
    }))
}

pub async fn market_breadth(pool: &PgPool) -> AppResult<Sentiment<MarketBreadth>> {
    let n50 = load_ohlc(pool, "NIFTY 50").await?;
    let nn50 = load_ohlc(pool, "NIFTY NEXT 50").await?;
    let mid150 = load_ohlc(pool, "NIFTY MIDCAP 150").await?;
    let sml250 = load_ohlc(pool, "NIFTY SMLCAP 250").await?;
    let n100 = load_ohlc(pool, "NIFTY 100").await?;

    let (Some(n50), Some(nn50), Some(mid150), Some(sml250)) = (n50, nn50, mid150, sml250) else {
        return Ok(Sentiment::no_data());
    };
    let segments = [&n50, &nn50, &mid150, &sml250];
    if segments.iter().any(|o| o.len() < 22) {
        return Ok(Sentiment::no_data());
    }
    let returns = |window: usize| {
        let [nifty50, next50, mid150, small250] =
            segments.map(|o| safe(last(&mi::rolling_return(&o.close, window))));
        BreadthReturns {
            nifty50,
            next50,
            mid150,
            small250,
        }
    };
    let returns_5d = returns(5);
    let returns_1m = returns(21);
    let drawdowns = segment_drawdowns(segments);

    let use_n100 = n100.as_ref().is_some_and(|o| o.len() >= 252);
    let large = match &n100 {
        Some(o) if use_n100 => o,
        _ => &n50,
    };
    // Dates present in all three series (pandas outer join + dropna), last 252.
    let mut combined: Vec<(chrono::NaiveDate, f64, f64, f64)> = Vec::new();
    let (mut j, mut k) = (0, 0);
    for (i, &date) in large.dates.iter().enumerate() {
        while j < mid150.len() && mid150.dates[j] < date {
            j += 1;
        }
        while k < sml250.len() && sml250.dates[k] < date {
            k += 1;
        }
        if j < mid150.len()
            && mid150.dates[j] == date
            && k < sml250.len()
            && sml250.dates[k] == date
        {
            combined.push((date, large.close[i], mid150.close[j], sml250.close[k]));
        }
    }
    let combined = tail(&combined, 252);
    let Some(&(_, large0, mid0, small0)) = combined.first() else {
        return Err(AppError::Internal(
            "no common dates across the breadth indices".into(),
        ));
    };
    let (mid_base, small_base) = (mid0 / large0, small0 / large0);
    let point = |date, value: f64| IndicatorPoint {
        time: iso_date(date),
        value: value.is_finite().then(|| py_round(value, 2)),
    };
    let mid_ratio = combined
        .iter()
        .map(|&(d, l, m, _)| point(d, m / l / mid_base * 100.0))
        .collect();
    let small_ratio = combined
        .iter()
        .map(|&(d, l, _, s)| point(d, s / l / small_base * 100.0))
        .collect();

    Ok(Sentiment::Data(MarketBreadth {
        as_of: iso_date(combined.last().expect("non-empty").0),
        regime: BreadthRegime {
            label: breadth_regime(returns_5d),
            returns_5d,
        },
        relative_strength: relative_strength(returns_1m),
        drawdowns,
        ratios: BreadthRatios {
            benchmark: if use_n100 { "Nifty 100" } else { "Nifty 50" },
            mid150: mid_ratio,
            small250: small_ratio,
        },
    }))
}

// ── Sector trends ─────────────────────────────────────────────────────────────

pub const SECTOR_INDICES: [(&str, &str); 16] = [
    ("NIFTY AUTO", "Auto"),
    ("NIFTY BANK", "Bank"),
    ("NIFTY FIN SERVICE", "Fin Services"),
    ("NIFTY FMCG", "FMCG"),
    ("NIFTY HEALTHCARE", "Healthcare"),
    ("NIFTY IT", "IT"),
    ("NIFTY MEDIA", "Media"),
    ("NIFTY METAL", "Metal"),
    ("NIFTY PHARMA", "Pharma"),
    ("NIFTY PVT BANK", "Pvt Bank"),
    ("NIFTY PSU BANK", "PSU Bank"),
    ("NIFTY REALTY", "Realty"),
    ("NIFTY CONSR DURBL", "Consumer Durables"),
    ("NIFTY OIL AND GAS", "Oil & Gas"),
    ("NIFTY MIDCAP 150", "Midcap 150"),
    ("NIFTY SMLCAP 250", "Smallcap 250"),
];
pub const BENCHMARKS: [(&str, &str); 2] = [("NIFTY 50", "Nifty 50"), ("NIFTY 500", "Nifty 500")];

/// `_cagr`: annualised return (%, 1 decimal) from the first bar on or after `end - years`.
fn cagr(ohlc: Option<&Ohlc>, years: u32) -> Option<f64> {
    let ohlc = ohlc.filter(|o| o.len() >= 2)?;
    let end = *ohlc.dates.last()?;
    let target_start = end.checked_sub_months(Months::new(12 * years))?;
    let first = ohlc.dates.iter().position(|&d| d >= target_start)?;
    let actual_years = (end - ohlc.dates[first]).num_days() as f64 / 365.25;
    if actual_years < f64::from(years) * 0.75 {
        return None;
    }
    let start_price = ohlc.close[first];
    let end_price = last(&ohlc.close);
    if start_price <= 0.0 {
        return None;
    }
    Some(py_round(
        ((end_price / start_price).powf(1.0 / actual_years) - 1.0) * 100.0,
        1,
    ))
}

fn vs(index_cagr: Option<f64>, base: Option<f64>) -> Option<f64> {
    Some(py_round(index_cagr? - base?, 1))
}

fn sector_trend(ohlc: &Ohlc) -> Option<SectorTrend> {
    (ohlc.len() >= 21).then(|| SectorTrend {
        short: trend_short(ohlc),
        mid: trend_mid(ohlc),
        long: trend_long(ohlc),
    })
}

pub async fn sector_trends(pool: &PgPool) -> AppResult<Sentiment<SectorTrends>> {
    let mut benchmark_dfs = Vec::with_capacity(BENCHMARKS.len());
    for (symbol, _) in BENCHMARKS {
        benchmark_dfs.push(load_ohlc(pool, symbol).await?);
    }
    let mut sector_dfs = Vec::with_capacity(SECTOR_INDICES.len());
    for (symbol, _) in SECTOR_INDICES {
        sector_dfs.push(load_ohlc(pool, symbol).await?);
    }

    let years = [2, 5, 10];
    let n50_cagr = years.map(|y| cagr(benchmark_dfs[0].as_ref(), y));
    let n500_cagr = years.map(|y| cagr(benchmark_dfs[1].as_ref(), y));
    let perf = |ohlc: &Ohlc, is_n50: bool, is_n500: bool| {
        let c = years.map(|y| cagr(Some(ohlc), y));
        let vs_n50 = |i: usize| if is_n50 { None } else { vs(c[i], n50_cagr[i]) };
        let vs_n500 = |i: usize| {
            if is_n500 {
                None
            } else {
                vs(c[i], n500_cagr[i])
            }
        };
        SectorTrendPerf {
            cagr_2y: c[0],
            cagr_5y: c[1],
            cagr_10y: c[2],
            vs_n50_2y: vs_n50(0),
            vs_n50_5y: vs_n50(1),
            vs_n50_10y: vs_n50(2),
            vs_n500_2y: vs_n500(0),
            vs_n500_5y: vs_n500(1),
            vs_n500_10y: vs_n500(2),
        }
    };

    let mut rows = Vec::new();
    for ((symbol, label), df) in BENCHMARKS.iter().zip(&benchmark_dfs) {
        let Some(df) = df.as_ref().filter(|o| o.len() >= 5) else {
            continue;
        };
        rows.push(SectorTrendRow {
            symbol,
            label,
            is_benchmark: true,
            trend: sector_trend(df),
            perf: perf(df, *symbol == "NIFTY 50", *symbol == "NIFTY 500"),
        });
    }
    for ((symbol, label), df) in SECTOR_INDICES.iter().zip(&sector_dfs) {
        let Some(df) = df.as_ref().filter(|o| o.len() >= 5) else {
            continue;
        };
        rows.push(SectorTrendRow {
            symbol,
            label,
            is_benchmark: false,
            trend: sector_trend(df),
            perf: perf(df, false, false),
        });
    }
    if rows.len() < 2 {
        return Ok(Sentiment::no_data());
    }
    let as_of = benchmark_dfs
        .iter()
        .chain(&sector_dfs)
        .flatten()
        .filter_map(|o| o.dates.last())
        .max()
        .map(|&d| iso_date(d));
    Ok(Sentiment::Data(SectorTrends { as_of, rows }))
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

    fn returns(nifty50: f64, next50: f64, mid150: f64, small250: f64) -> BreadthReturns {
        BreadthReturns {
            nifty50: Some(nifty50),
            next50: Some(next50),
            mid150: Some(mid150),
            small250: Some(small250),
        }
    }

    #[test]
    fn relative_strength_orders_descending_and_keeps_ties_stable() {
        let rs = relative_strength(returns(1.0, 2.0, 4.0, 3.0));
        assert_eq!(rs.order, "Mid150 > Small250 > Next50 > Nifty50");
        assert_eq!(rs.tone, "risk_on");
        let rs = relative_strength(returns(2.0, 2.0, 1.0, 1.0));
        assert_eq!(rs.order, "Nifty50 > Next50 > Mid150 > Small250");
        assert_eq!(rs.tone, "risk_off");
        let rs = relative_strength(BreadthReturns {
            nifty50: None,
            ..returns(0.0, -1.0, 1.0, -5.0)
        });
        assert_eq!(rs.order, "Mid150 > Next50 > Small250 > Nifty50");
        assert_eq!(rs.tone, "mixed");
    }

    #[test]
    fn breadth_regime_labels() {
        assert_eq!(breadth_regime(returns(1.0, 1.0, 1.0, 1.0)), "Broad Rally");
        assert_eq!(
            breadth_regime(returns(-1.0, -1.0, -1.0, -1.0)),
            "Broad Selloff"
        );
        assert_eq!(
            breadth_regime(returns(1.0, 0.0, -1.0, -1.0)),
            "Narrow Rally"
        );
        assert_eq!(
            breadth_regime(returns(-1.0, 0.0, 1.0, 1.0)),
            "Narrow Selloff"
        );
        assert_eq!(breadth_regime(returns(1.0, -1.0, 1.0, -1.0)), "Rotation");
        let missing = BreadthReturns {
            next50: None,
            ..returns(1.0, 1.0, 1.0, 1.0)
        };
        assert_eq!(breadth_regime(missing), "Rotation");
    }

    #[test]
    fn cagr_uses_calendar_years_and_the_three_quarter_rule() {
        let d = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        let ohlc = Ohlc {
            dates: vec![d("2022-02-28"), d("2023-06-01"), d("2024-02-29")],
            close: vec![100.0, 110.0, 121.0],
            ..Ohlc::default()
        };
        // 2024-02-29 minus 2 years is 2022-02-28 (pandas DateOffset clamps the day).
        // Python: round(((121/100) ** (1/(731/365.25)) - 1) * 100, 1) == 10.0
        assert_eq!(cagr(Some(&ohlc), 2), Some(10.0));
        // Only 2 years of data: 5y is below 0.75 × 5.
        assert_eq!(cagr(Some(&ohlc), 5), None);
        assert_eq!(cagr(None, 2), None);
    }
}
