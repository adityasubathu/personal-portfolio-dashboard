//! Port of `app/services/market_indicators.py`: indicator kernels over daily OHLC series.
//!
//! Every series has one value per bar; `f64::NAN` stands for pandas' missing value. The kernels
//! reproduce pandas 3.0.2's algorithms (`ewm`, `rolling` mean/std/max), not just their formulas,
//! so results match Python bit for bit.

use chrono::{Datelike, Days, NaiveDate};

/// Daily bars, ascending by date, as `_load_ohlc_df` builds them.
#[derive(Debug, Clone, Default)]
pub struct Ohlc {
    pub dates: Vec<NaiveDate>,
    pub open: Vec<f64>,
    pub high: Vec<f64>,
    pub low: Vec<f64>,
    pub close: Vec<f64>,
}

impl Ohlc {
    pub fn len(&self) -> usize {
        self.close.len()
    }

    pub fn is_empty(&self) -> bool {
        self.close.is_empty()
    }
}

pub struct Macd {
    pub macd_line: Vec<f64>,
    pub signal_line: Vec<f64>,
    pub histogram: Vec<f64>,
}

// ── pandas kernels ────────────────────────────────────────────────────────────

/// pandas' center of mass for `ewm(span=..)`.
fn com_from_span(span: usize) -> f64 {
    (span as f64 - 1.0) / 2.0
}

/// pandas' center of mass for `ewm(alpha=..)`.
fn com_from_alpha(alpha: f64) -> f64 {
    (1.0 - alpha) / alpha
}

/// `Series.ewm(com=com, adjust=False).mean()` (pandas `window/aggregations.pyx::ewm`,
/// `ignore_na=False`, `min_periods=0`).
pub fn ewm_mean(values: &[f64], com: f64) -> Vec<f64> {
    let Some(&first) = values.first() else {
        return Vec::new();
    };
    let alpha = 1.0 / (1.0 + com);
    let old_wt_factor = 1.0 - alpha;
    let mut new_wt = alpha;
    let mut out = Vec::with_capacity(values.len());
    let mut weighted = first;
    let mut nobs = usize::from(!first.is_nan());
    let mut old_wt = 1.0;
    out.push(if nobs >= 1 { weighted } else { f64::NAN });
    for &cur in &values[1..] {
        let is_observation = !cur.is_nan();
        nobs += usize::from(is_observation);
        if !weighted.is_nan() {
            old_wt *= old_wt_factor;
            if is_observation {
                if weighted != cur {
                    if com == 1.0 {
                        new_wt = 1.0 - old_wt;
                    }
                    weighted = new_wt.mul_add(cur, old_wt * weighted);
                    weighted /= old_wt + new_wt;
                }
                old_wt = 1.0;
            }
        } else if is_observation {
            weighted = cur;
        }
        out.push(if nobs >= 1 { weighted } else { f64::NAN });
    }
    out
}

/// `Series.rolling(window).mean()` (pandas `roll_mean`: Kahan-compensated running sum).
pub fn rolling_mean(values: &[f64], window: usize) -> Vec<f64> {
    let mut out = Vec::with_capacity(values.len());
    let (mut nobs, mut neg_ct, mut consecutive_same) = (0usize, 0usize, 0usize);
    let (mut sum_x, mut comp_add, mut comp_remove) = (0.0_f64, 0.0_f64, 0.0_f64);
    let mut prev_value = values.first().copied().unwrap_or(f64::NAN);
    for (i, &val) in values.iter().enumerate() {
        if i >= window {
            let old = values[i - window];
            if !old.is_nan() {
                nobs -= 1;
                let y = -old - comp_remove;
                let t = sum_x + y;
                comp_remove = t - sum_x - y;
                sum_x = t;
                if old.is_sign_negative() {
                    neg_ct -= 1;
                }
            }
        }
        if !val.is_nan() {
            nobs += 1;
            let y = val - comp_add;
            let t = sum_x + y;
            comp_add = t - sum_x - y;
            sum_x = t;
            if val.is_sign_negative() {
                neg_ct += 1;
            }
            if val == prev_value {
                consecutive_same += 1;
            } else {
                consecutive_same = 1;
            }
            prev_value = val;
        }
        out.push(if nobs >= window && nobs > 0 {
            let mut result = sum_x / nobs as f64;
            if consecutive_same >= nobs {
                result = prev_value;
            } else if (neg_ct == 0 && result < 0.0) || (neg_ct == nobs && result > 0.0) {
                result = 0.0;
            }
            result
        } else {
            f64::NAN
        });
    }
    out
}

/// `Series.rolling(window).std()` (pandas `roll_var` with `ddof=1`, then `zsqrt`).
pub fn rolling_std(values: &[f64], window: usize) -> Vec<f64> {
    const INV_COND_TOL: f64 = f64::EPSILON * 1e3;

    #[derive(Default)]
    struct Welford {
        nobs: f64,
        mean: f64,
        ssqdm: f64,
        unstable: bool,
    }

    impl Welford {
        fn add(&mut self, val: f64, comp: &mut f64) {
            if val.is_nan() {
                return;
            }
            let prev_m2 = self.ssqdm;
            self.nobs += 1.0;
            let prev_mean = self.mean - *comp;
            let y = val - *comp;
            let t = y - self.mean;
            *comp = t + self.mean - y;
            self.mean = if self.nobs != 0.0 {
                self.mean + t / self.nobs
            } else {
                0.0
            };
            self.ssqdm = (val - prev_mean).mul_add(val - self.mean, self.ssqdm);
            if prev_m2 * INV_COND_TOL > self.ssqdm {
                self.unstable = true;
            }
        }

        fn remove(&mut self, val: f64, comp: &mut f64) {
            if val.is_nan() {
                return;
            }
            let prev_m2 = self.ssqdm;
            self.nobs -= 1.0;
            if self.nobs != 0.0 {
                let prev_mean = self.mean - *comp;
                let y = val - *comp;
                let t = y - self.mean;
                *comp = t + self.mean - y;
                self.mean -= t / self.nobs;
                self.ssqdm = (prev_mean - val).mul_add(val - self.mean, self.ssqdm);
                if prev_m2 * INV_COND_TOL > self.ssqdm {
                    self.unstable = true;
                }
            } else {
                self.mean = 0.0;
                self.ssqdm = 0.0;
                self.unstable = false;
            }
        }
    }

    let minp = window.max(1) as f64;
    let mut out = Vec::with_capacity(values.len());
    let mut w = Welford::default();
    let (mut comp_add, mut comp_remove) = (0.0_f64, 0.0_f64);
    for i in 0..values.len() {
        let start = (i + 1).saturating_sub(window);
        if i > 0 {
            if i >= window {
                w.remove(values[i - window], &mut comp_remove);
            }
            w.add(values[i], &mut comp_add);
        }
        if i == 0 || w.unstable {
            w = Welford::default();
            comp_add = 0.0;
            comp_remove = 0.0;
            for &v in &values[start..=i] {
                w.add(v, &mut comp_add);
            }
            w.unstable = false;
        }
        let var = if w.nobs >= minp && w.nobs > 1.0 {
            w.ssqdm / (w.nobs - 1.0)
        } else {
            f64::NAN
        };
        out.push(if var < 0.0 { 0.0 } else { var.sqrt() });
    }
    out
}

/// `Series.rolling(window).max()` for a series without NaN gaps inside full windows.
pub fn rolling_max(values: &[f64], window: usize) -> Vec<f64> {
    (0..values.len())
        .map(|i| {
            if i + 1 < window {
                return f64::NAN;
            }
            let slice = &values[i + 1 - window..=i];
            if slice.iter().any(|v| v.is_nan()) {
                return f64::NAN;
            }
            slice.iter().copied().fold(f64::NEG_INFINITY, f64::max)
        })
        .collect()
}

/// `Series.shift(n)`.
fn shift(values: &[f64], n: usize) -> Vec<f64> {
    (0..values.len())
        .map(|i| if i >= n { values[i - n] } else { f64::NAN })
        .collect()
}

/// `Series.clip(lower=0)`: NaN and `-0.0` pass through.
fn clip_lower_zero(x: f64) -> f64 {
    if x < 0.0 { 0.0 } else { x }
}

/// `Series.replace(0, np.nan)`.
fn zero_to_nan(x: f64) -> f64 {
    if x == 0.0 { f64::NAN } else { x }
}

/// The `W-FRI` week a date belongs to, named by its Friday (pandas `to_period('W-FRI')`).
fn week_ending_friday(date: NaiveDate) -> NaiveDate {
    let ahead = (4 + 7 - date.weekday().num_days_from_monday()) % 7;
    date + Days::new(u64::from(ahead))
}

// ── Moving averages ───────────────────────────────────────────────────────────

pub fn ema(close: &[f64], span: usize) -> Vec<f64> {
    ewm_mean(close, com_from_span(span))
}

pub fn sma(close: &[f64], window: usize) -> Vec<f64> {
    rolling_mean(close, window)
}

pub const SMA_SLOPE_FLAT_THRESHOLD: f64 = 0.015;

/// `'rising'` / `'flat'` / `'falling'` from the SMA's `pct_change(lookback)` per day (in %).
pub fn sma_slope(sma_series: &[f64], lookback: usize) -> Vec<Option<&'static str>> {
    let prev = shift(sma_series, lookback);
    sma_series
        .iter()
        .zip(prev)
        .map(|(&cur, prev)| {
            let pct_per_day = (cur / prev - 1.0) / lookback as f64 * 100.0;
            if pct_per_day.is_nan() {
                None
            } else if pct_per_day > SMA_SLOPE_FLAT_THRESHOLD {
                Some("rising")
            } else if pct_per_day < -SMA_SLOPE_FLAT_THRESHOLD {
                Some("falling")
            } else {
                Some("flat")
            }
        })
        .collect()
}

// ── Momentum ──────────────────────────────────────────────────────────────────

/// RSI with Wilder's smoothing (EWM `alpha = 1/period`).
pub fn rsi(close: &[f64], period: usize) -> Vec<f64> {
    let prev = shift(close, 1);
    let delta: Vec<f64> = close.iter().zip(&prev).map(|(c, p)| c - p).collect();
    let gain: Vec<f64> = delta.iter().map(|&d| clip_lower_zero(d)).collect();
    let loss: Vec<f64> = delta.iter().map(|&d| clip_lower_zero(-d)).collect();
    let com = com_from_alpha(1.0 / period as f64);
    let avg_gain = ewm_mean(&gain, com);
    let avg_loss = ewm_mean(&loss, com);
    avg_gain
        .iter()
        .zip(avg_loss)
        .map(|(g, l)| {
            let rs = g / zero_to_nan(l);
            100.0 - 100.0 / (1.0 + rs)
        })
        .collect()
}

pub fn macd(close: &[f64]) -> Macd {
    let fast = ewm_mean(close, com_from_span(12));
    let slow = ewm_mean(close, com_from_span(26));
    let macd_line: Vec<f64> = fast.iter().zip(&slow).map(|(f, s)| f - s).collect();
    let signal_line = ewm_mean(&macd_line, com_from_span(9));
    let histogram = macd_line
        .iter()
        .zip(&signal_line)
        .map(|(m, s)| m - s)
        .collect();
    Macd {
        macd_line,
        signal_line,
        histogram,
    }
}

/// RSI on weekly (`W-FRI`) closes, mapped back onto every day of its week.
pub fn weekly_rsi(ohlc: &Ohlc, period: usize) -> Vec<f64> {
    let weeks: Vec<NaiveDate> = ohlc.dates.iter().map(|&d| week_ending_friday(d)).collect();
    let mut week_ends: Vec<NaiveDate> = Vec::new();
    let mut week_closes: Vec<f64> = Vec::new();
    for (&week, &close) in weeks.iter().zip(&ohlc.close) {
        if week_ends.last() == Some(&week) {
            *week_closes.last_mut().expect("pushed together") = close;
        } else {
            week_ends.push(week);
            week_closes.push(close);
        }
    }
    let weekly = rsi(&week_closes, period);
    weeks
        .iter()
        .map(|week| match week_ends.binary_search(week) {
            Ok(i) => weekly[i],
            Err(_) => f64::NAN,
        })
        .collect()
}

/// Consecutive up/down day count at each bar. Positive = up, negative = down.
pub fn streaks(close: &[f64]) -> Vec<i64> {
    let mut out = Vec::with_capacity(close.len());
    let mut streak = 0_i64;
    let mut prev: Option<f64> = None;
    for &c in close {
        if let Some(p) = prev {
            streak = if c > p {
                if streak > 0 { streak + 1 } else { 1 }
            } else if c < p {
                if streak < 0 { streak - 1 } else { -1 }
            } else {
                0
            };
        }
        out.push(streak);
        prev = Some(c);
    }
    out
}
