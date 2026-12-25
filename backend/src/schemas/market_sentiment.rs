//! Response shapes of `/api/v1/market-sentiment/*`, mirroring `frontend/src/types/marketSentiment.ts`.
//! Field order is the key order `app/services/market_sentiment.py` emits.

use serde::Serialize;
use serde_json::{Map, Value};

pub use crate::schemas::charts::Candle;

/// A full response, or Python's `{"no_data": true}`.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum Sentiment<T> {
    Data(T),
    NoData(NoData),
}

impl<T> Sentiment<T> {
    pub fn no_data() -> Self {
        Self::NoData(NoData { no_data: true })
    }
}

#[derive(Debug, Serialize)]
pub struct NoData {
    pub no_data: bool,
}

/// A VIX block, or the empty object `{}` Python sends when India VIX has too little history.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum Vix<T> {
    Data(T),
    Empty(Empty),
}

impl<T> Vix<T> {
    pub fn from_option(value: Option<T>) -> Self {
        value.map_or(Self::Empty(Empty {}), Self::Data)
    }
}

#[derive(Debug, Serialize)]
pub struct Empty {}

#[derive(Debug, Serialize)]
pub struct IndicatorPoint {
    pub time: String,
    pub value: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct TrendCell {
    pub label: &'static str,
    pub signals: Map<String, Value>,
    pub fading: bool,
}

// ── /summary ──────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct SentimentSummary {
    pub as_of: String,
    pub close: Option<f64>,
    pub horizons: Horizons,
    pub flags: SentimentFlags,
}

#[derive(Debug, Serialize)]
pub struct Horizons {
    pub short: HorizonShort,
    pub mid: HorizonMid,
    pub long: HorizonLong,
}

#[derive(Debug, Serialize)]
pub struct HorizonShort {
    pub trend: TrendCell,
    pub rsi14: Option<f64>,
    pub macd_hist: Option<f64>,
    pub vol_regime: &'static str,
    pub vix: Vix<VixShort>,
}

#[derive(Debug, Serialize)]
pub struct HorizonMid {
    pub trend: TrendCell,
    pub adx: Option<f64>,
    pub weekly_rsi: Option<f64>,
    pub vol_regime: &'static str,
    pub vix: Vix<VixMid>,
}

#[derive(Debug, Serialize)]
pub struct HorizonLong {
    pub trend: TrendCell,
    pub sma200_slope: Option<&'static str>,
    pub drawdown_from_ath_pct: Option<f64>,
    pub vol_percentile: Option<f64>,
    pub vix: Vix<VixLong>,
}

#[derive(Debug, Serialize)]
pub struct VixShort {
    pub vix_day_chg: Option<f64>,
    pub vix_5d_chg: Option<f64>,
    pub vix_current: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct VixMid {
    pub vix_current: Option<f64>,
    pub vix_sma20: Option<f64>,
    pub vix_vs_sma20_pct: Option<f64>,
    pub vix_above_sma20: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct VixLong {
    pub vix_current: Option<f64>,
    pub vix_pct_rank: f64,
}

#[derive(Debug, Serialize)]
pub struct SentimentFlags {
    pub divergence: bool,
    pub cross_state: &'static str,
    pub days_since_cross: Option<usize>,
    pub streak: i64,
    pub gap_pct: Option<f64>,
    pub rsi14: Option<f64>,
    pub above_200dma: bool,
    pub adx: Option<f64>,
    pub bb_squeeze: bool,
    pub bb_pct_b: Option<f64>,
    pub ema_cross: Option<&'static str>,
    pub underwater_days: usize,
    pub vix_day_chg: Option<f64>,
}

// ── /series ───────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct SentimentSeries {
    pub candles: Vec<Candle>,
    pub overlays: SentimentOverlays,
    pub oscillators: SentimentOscillators,
}

#[derive(Debug, Serialize)]
pub struct SentimentOverlays {
    pub ema9: Vec<IndicatorPoint>,
    pub ema20: Vec<IndicatorPoint>,
    pub sma50: Vec<IndicatorPoint>,
    pub sma100: Vec<IndicatorPoint>,
    pub sma200: Vec<IndicatorPoint>,
    pub bb_upper: Vec<IndicatorPoint>,
    pub bb_mid: Vec<IndicatorPoint>,
    pub bb_lower: Vec<IndicatorPoint>,
}

#[derive(Debug, Serialize)]
pub struct SentimentOscillators {
    pub rsi14: Vec<IndicatorPoint>,
    pub rsi14_weekly: Vec<IndicatorPoint>,
    pub macd_hist: Vec<IndicatorPoint>,
    pub adx: Vec<IndicatorPoint>,
    pub atr_pct: Vec<IndicatorPoint>,
    pub realized_vol_20: Vec<IndicatorPoint>,
    pub realized_vol_60: Vec<IndicatorPoint>,
}

// ── /breadth ──────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct MarketBreadth {
    pub as_of: String,
    pub regime: BreadthRegime,
    pub relative_strength: RelativeStrength,
    pub drawdowns: BreadthDrawdowns,
    pub ratios: BreadthRatios,
}

/// One value per size segment, in Python's dict order.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct BreadthReturns {
    pub nifty50: Option<f64>,
    pub next50: Option<f64>,
    pub mid150: Option<f64>,
    pub small250: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct BreadthRegime {
    pub label: &'static str,
    pub returns_5d: BreadthReturns,
}

#[derive(Debug, Serialize)]
pub struct RelativeStrength {
    pub order: String,
    pub tone: &'static str,
    pub returns_1m: BreadthReturns,
}

#[derive(Debug, Serialize)]
pub struct BreadthDrawdowns {
    pub nifty50: Option<f64>,
    pub next50: Option<f64>,
    pub mid150: Option<f64>,
    pub small250: Option<f64>,
    pub stress_flag: bool,
}

#[derive(Debug, Serialize)]
pub struct BreadthRatios {
    pub benchmark: &'static str,
    pub mid150: Vec<IndicatorPoint>,
    pub small250: Vec<IndicatorPoint>,
}

// ── /sector-trends ────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct SectorTrends {
    pub as_of: Option<String>,
    pub rows: Vec<SectorTrendRow>,
}

#[derive(Debug, Serialize)]
pub struct SectorTrendRow {
    pub symbol: &'static str,
    pub label: &'static str,
    pub is_benchmark: bool,
    pub trend: Option<SectorTrend>,
    pub perf: SectorTrendPerf,
}

#[derive(Debug, Serialize)]
pub struct SectorTrend {
    pub short: TrendCell,
    pub mid: TrendCell,
    pub long: TrendCell,
}

#[derive(Debug, Serialize)]
pub struct SectorTrendPerf {
    pub cagr_2y: Option<f64>,
    pub cagr_5y: Option<f64>,
    pub cagr_10y: Option<f64>,
    pub vs_n50_2y: Option<f64>,
    pub vs_n50_5y: Option<f64>,
    pub vs_n50_10y: Option<f64>,
    pub vs_n500_2y: Option<f64>,
    pub vs_n500_5y: Option<f64>,
    pub vs_n500_10y: Option<f64>,
}
