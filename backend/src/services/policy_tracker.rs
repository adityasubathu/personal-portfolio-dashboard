//! `app/services/policy_tracker.py`: the Policy Tracker's fifteen triggers, evaluated from the
//! allocation tables, manual assets, MON100 and Nifty 50 prices, the calendar and the stored
//! acknowledgements.

use std::collections::HashMap;

use chrono::{Datelike, NaiveDate};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::policy_trigger::{POLICY_TRIGGER_STATE_COLUMNS, PolicyTriggerState};
use crate::num::{PyNumber, exact_decimal, py_format_grouped, py_round, to_f64};
use crate::schemas::policy_tracker::{PolicyTracker, Trigger, TriggerSection, TriggerStateUpdate};
use crate::services::allocation::{
    emergency_total, get_allocation_comparison, get_asset_class_comparison,
};
use crate::services::manual_assets::get_manual_assets_summary;
use crate::time::{iso_date, iso_datetime, now_ist, today};

/// `THRESHOLDS`.
const MON100_PREMIUM_LOW: f64 = 3.0;
const MON100_PREMIUM_HIGH: f64 = 8.0;
const TOPLEVEL_DRIFT_BREACH: f64 = 5.0;
const MCAP_ANCHOR_TOLERANCE: f64 = 5.0;
const EMERGENCY_FUND_MIN: i64 = 1_000_000;
const NIFTY_DRAWDOWN_RUNGS: [(i64, i64, &str); 3] = [
    (15, 300_000, "₹3L"),
    (20, 500_000, "₹5L"),
    (25, 700_000, "₹7L"),
];

pub const MON100_ISIN: &str = "INF247L01AP3";

const FOREIGN_SLEEVE: &str = "A — Foreign Sleeve";
const ALLOCATION_DRIFT: &str = "B — Allocation Drift";
const TAX: &str = "C — Tax";
const FUND_AUDIT: &str = "D — Annual Fund Audit";
const HOUSEKEEPING: &str = "E — Cleanup / Housekeeping";
const DRAWDOWN_LADDER: &str = "F — Drawdown Ladder";
const HOUSE_PROTOCOL: &str = "G — House Protocol";
const SECTIONS: [&str; 7] = [
    FOREIGN_SLEEVE,
    ALLOCATION_DRIFT,
    TAX,
    FUND_AUDIT,
    HOUSEKEEPING,
    DRAWDOWN_LADDER,
    HOUSE_PROTOCOL,
];

/// A trigger's fixed fields: `key, label, section` and its `mode`.
struct Def {
    key: &'static str,
    label: &'static str,
    section: &'static str,
    mode: &'static str,
}

const fn def(
    key: &'static str,
    label: &'static str,
    section: &'static str,
    mode: &'static str,
) -> Def {
    Def {
        key,
        label,
        section,
        mode,
    }
}

const MON100_PREMIUM: Def = def("mon100_premium", "MON100 Premium", FOREIGN_SLEEVE, "auto");
const SP500_INFLOWS: Def = def(
    "sp500_inflows_open",
    "S&P 500 Inflows",
    FOREIGN_SLEEVE,
    "manual_input",
);
const FOREIGN_SLEEVE_FUNDED: Def = def(
    "foreign_sleeve_funded",
    "Foreign Sleeve Funded",
    FOREIGN_SLEEVE,
    "auto",
);
const TOPLEVEL_DRIFT: Def = def(
    "toplevel_drift",
    "Top-level Drift",
    ALLOCATION_DRIFT,
    "auto",
);
const MCAP_ANCHOR_DRIFT: Def = def(
    "mcap_anchor_drift",
    "Market-cap Anchor Drift",
    ALLOCATION_DRIFT,
    "auto",
);
const LTCG_HARVEST: Def = def("ltcg_harvest_fy", "LTCG Harvest", TAX, "manual_ack");
const ADVANCE_TAX: Def = def("advance_tax_due", "Advance Tax", TAX, "auto");
const REGIME_REVIEW: Def = def("regime_review", "Tax Regime Review", TAX, "manual_ack");
const KOTAK_AUDIT: Def = def(
    "kotak_midcap_audit",
    "Kotak Midcap Audit",
    FUND_AUDIT,
    "manual_ack",
);
const BANDHAN_AUDIT: Def = def(
    "bandhan_smallcap_audit",
    "Bandhan Smallcap Audit",
    FUND_AUDIT,
    "manual_ack",
);
const NIPPON_CONSOLIDATION: Def = def(
    "nippon_sc_consolidation",
    "Nippon SC Consolidation",
    HOUSEKEEPING,
    "manual_ack",
);
const GOI2064_EXIT: Def = def("goi2064_exit", "GOI 2064 Exit", HOUSEKEEPING, "manual_ack");
const EMERGENCY_FUND: Def = def(
    "emergency_fund_intact",
    "Emergency Fund",
    HOUSEKEEPING,
    "auto",
);
const NIFTY_DRAWDOWN: Def = def(
    "nifty_drawdown_ladder",
    "Nifty Drawdown Ladder",
    DRAWDOWN_LADDER,
    "auto",
);
const HOUSE_TRIGGER: Def = def(
    "house_trigger",
    "House Purchase Protocol",
    HOUSE_PROTOCOL,
    "manual_input",
);

impl Def {
    /// `_t(key, label, section, mode, status, summary)`: `detail` `{}`, no `cta`, no `threshold`.
    fn status(&self, status: &'static str, summary: impl Into<String>) -> Trigger {
        Trigger {
            key: self.key,
            label: self.label,
            section: self.section,
            mode: self.mode,
            status,
            summary: summary.into(),
            detail: json!({}),
            cta: None,
            threshold: None,
        }
    }
}

impl Trigger {
    fn detail(mut self, detail: Value) -> Self {
        self.detail = detail;
        self
    }

    fn cta(mut self, cta: impl Into<String>) -> Self {
        self.cta = Some(cta.into());
        self
    }

    fn threshold(mut self, threshold: Value) -> Self {
        self.threshold = Some(threshold);
        self
    }
}

/// `_STATUS_ORDER` (unknown statuses last).
fn status_order(status: &str) -> u8 {
    match status {
        "action" | "breach" => 0,
        "watch" | "manual" => 1,
        "ok" => 2,
        _ => 99,
    }
}

/// `_current_fy_start`: 1 April of the financial year containing `today`.
fn current_fy_start(today: NaiveDate) -> NaiveDate {
    let year = if today.month() >= 4 {
        today.year()
    } else {
        today.year() - 1
    };
    NaiveDate::from_ymd_opt(year, 4, 1).expect("1 April exists")
}

/// `_fy_label`: `FY27` for the year starting 1 April 2026.
fn fy_label(today: NaiveDate) -> String {
    let end_year = (current_fy_start(today).year() + 1).to_string();
    format!("FY{}", &end_year[end_year.len().saturating_sub(2)..])
}

type States = HashMap<String, PolicyTriggerState>;

/// `_ack_in_current_fy`: acknowledged on or after this FY's 1 April.
fn ack_in_current_fy(state: Option<&PolicyTriggerState>, today: NaiveDate) -> bool {
    state
        .and_then(|s| s.acknowledged_at)
        .is_some_and(|at| at.date() >= current_fy_start(today))
}

/// `state and state.value_bool`.
fn flag(state: Option<&PolicyTriggerState>) -> bool {
    state.and_then(|s| s.value_bool).unwrap_or(false)
}

// ── Evaluators ──────────────────────────────────────────────────────────────────────────────

fn eval_mon100_premium(
    ltp: Option<Decimal>,
    nav: Option<Decimal>,
    nav_date: Option<NaiveDate>,
    today: NaiveDate,
) -> Trigger {
    let (Some(ltp), Some(nav)) = (ltp, nav) else {
        return MON100_PREMIUM.status(
            "watch",
            "MON100 price or NAV not found — sync price and NAV history",
        );
    };
    let (ltp_f, nav_f) = (to_f64(ltp), to_f64(nav));
    let premium = if nav_f != 0.0 {
        PyNumber::Float((ltp_f - nav_f) / nav_f * 100.0)
    } else {
        PyNumber::Int(0)
    };
    let weekday = today.weekday().number_from_monday();
    let stale = nav_date.is_some_and(|d| (2..=6).contains(&weekday) && (today - d).num_days() > 1);
    let nav_date_text = nav_date.map_or_else(|| "None".to_string(), iso_date);
    let stale_suffix = if stale {
        format!(" (data as of {nav_date_text}, may be stale)")
    } else {
        format!(" (as of {nav_date_text})")
    };
    let detail = json!({
        "exchange_close": ltp_f,
        "nav": nav_f,
        "premium_pct": premium.round(2),
        "nav_date": nav_date_text,
        "stale": stale,
    });
    let thresh = json!({"low": MON100_PREMIUM_LOW, "high": MON100_PREMIUM_HIGH});
    let pct = format!("{:.1}", premium.as_f64());
    if premium.as_f64() <= MON100_PREMIUM_LOW {
        return MON100_PREMIUM
            .status(
                "ok",
                format!("Premium {pct}%{stale_suffix} — foreign route viable via MON100"),
            )
            .detail(detail)
            .cta("Foreign route viable via MON100")
            .threshold(thresh);
    }
    let verdict = if premium.as_f64() <= MON100_PREMIUM_HIGH {
        "elevated, monitor"
    } else {
        "high, avoid buying"
    };
    MON100_PREMIUM
        .status("watch", format!("Premium {pct}%{stale_suffix} — {verdict}"))
        .detail(detail)
        .threshold(thresh)
}

fn eval_sp500_inflows(states: &States) -> Trigger {
    if flag(states.get(SP500_INFLOWS.key)) {
        return SP500_INFLOWS
            .status("action", "S&P 500 fund open to inflows")
            .cta("Deploy foreign tranche into MO S&P 500");
    }
    SP500_INFLOWS.status("manual", "S&P 500 fund closed to inflows — update manually")
}

fn eval_foreign_sleeve_funded(alloc: &Value) -> Trigger {
    let foreign = &alloc["foreign"];
    let detail = json!({
        "current_pct": foreign["current_pct"],
        "target_pct": foreign["target_pct"],
        "diff": foreign["current_diff"],
    });
    let current_pct = PyNumber::of(&foreign["current_pct"]).as_f64();
    if PyNumber::of(&foreign["current_diff"]).as_f64() < -3.0 {
        let gap = foreign
            .get("current_value_diff")
            .map_or(0.0, |v| PyNumber::of(v).abs().as_f64());
        let target_pct = PyNumber::of(&foreign["target_pct"]).as_f64();
        return FOREIGN_SLEEVE_FUNDED
            .status(
                "watch",
                format!(
                    "Foreign {current_pct:.1}% vs {target_pct:.1}% target — ₹{} gap",
                    py_format_grouped(gap, 0)
                ),
            )
            .detail(detail);
    }
    FOREIGN_SLEEVE_FUNDED
        .status(
            "ok",
            format!("Foreign sleeve {current_pct:.1}% — within tolerance"),
        )
        .detail(detail)
}

fn rows_of(value: &Value) -> Vec<Value> {
    value["rows"].as_array().cloned().unwrap_or_default()
}

/// `{row[name_key]: {current_pct, target_pct, diff}}` over a comparison's rows.
fn drift_detail(rows: &[Value], name_key: &str) -> Value {
    let mut detail = Map::new();
    for r in rows {
        detail.insert(
            r[name_key].as_str().unwrap_or_default().to_string(),
            json!({
                "current_pct": r["current_pct"],
                "target_pct": r["target_pct"],
                "diff": r["current_diff"],
            }),
        );
    }
    Value::Object(detail)
}

/// The `name_key` of every row whose `|current_diff|` exceeds `limit`, joined with `, `.
fn drifted(rows: &[Value], name_key: &str, limit: f64) -> String {
    rows.iter()
        .filter(|r| PyNumber::of(&r["current_diff"]).abs().as_f64() > limit)
        .map(|r| r[name_key].as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join(", ")
}

fn eval_toplevel_drift(ac: &Value) -> Trigger {
    let rows = rows_of(ac);
    let names = drifted(&rows, "asset_class", TOPLEVEL_DRIFT_BREACH);
    let detail = drift_detail(&rows, "asset_class");
    let thresh = json!({"breach": TOPLEVEL_DRIFT_BREACH});
    if !names.is_empty() {
        return TOPLEVEL_DRIFT
            .status(
                "breach",
                format!("{names} off target by >{TOPLEVEL_DRIFT_BREACH:.1}%"),
            )
            .detail(detail)
            .cta("Rebalance via fresh flows")
            .threshold(thresh);
    }
    TOPLEVEL_DRIFT
        .status("ok", "All asset class buckets within tolerance")
        .detail(detail)
        .threshold(thresh)
}

fn eval_mcap_anchor_drift(alloc: &Value) -> Trigger {
    let rows = rows_of(alloc);
    let names = drifted(&rows, "category", MCAP_ANCHOR_TOLERANCE);
    let detail = drift_detail(&rows, "category");
    let thresh = json!({"tolerance": MCAP_ANCHOR_TOLERANCE});
    let trigger = if names.is_empty() {
        MCAP_ANCHOR_DRIFT.status("ok", "Market-cap split within tolerance")
    } else {
        MCAP_ANCHOR_DRIFT.status(
            "watch",
            format!("{names} drifted >{MCAP_ANCHOR_TOLERANCE:.1}% — correct via fresh flows"),
        )
    };
    trigger.detail(detail).threshold(thresh)
}

/// `{"fy": .., "acknowledged_at": ..}` of an acknowledged state.
fn acknowledged(fy: &str, state: Option<&PolicyTriggerState>) -> Value {
    let at = state.and_then(|s| s.acknowledged_at).map(iso_datetime);
    json!({"fy": fy, "acknowledged_at": at})
}

fn eval_ltcg_harvest(states: &States, today: NaiveDate) -> Trigger {
    let state = states.get(LTCG_HARVEST.key);
    let fy = fy_label(today);
    if ack_in_current_fy(state, today) {
        return LTCG_HARVEST
            .status("ok", format!("Harvested for {fy}"))
            .detail(acknowledged(&fy, state));
    }
    LTCG_HARVEST
        .status(
            "action",
            format!("Harvest LTCG exemption for {fy} (₹1.25L/FY)"),
        )
        .detail(json!({"fy": fy}))
        .cta("Harvest LTCG exemption (₹1.25L/FY)")
}

fn eval_advance_tax(today: NaiveDate) -> Trigger {
    let fy_year = current_fy_start(today).year();
    let date = |year, month, day| NaiveDate::from_ymd_opt(year, month, day).expect("a due date");
    let due_dates = [
        date(fy_year, 6, 15),
        date(fy_year, 9, 15),
        date(fy_year, 12, 15),
        date(fy_year + 1, 3, 15),
    ];
    let Some(upcoming) = due_dates.into_iter().find(|d| *d >= today) else {
        return ADVANCE_TAX.status("ok", "All advance tax instalments paid for this FY");
    };
    let days_until = (upcoming - today).num_days();
    let due = iso_date(upcoming);
    let detail = json!({"next_due": due, "days_until": days_until});
    let thresh = json!({"action_days": 7, "watch_days": 30});
    let trigger = if days_until <= 7 {
        ADVANCE_TAX
            .status("action", format!("Advance tax due {due} ({days_until}d)"))
            .cta(format!("Pay advance tax by {due}"))
    } else if days_until <= 30 {
        ADVANCE_TAX.status("watch", format!("Advance tax due {due} ({days_until}d)"))
    } else {
        ADVANCE_TAX.status("ok", format!("Next advance tax: {due} ({days_until}d)"))
    };
    trigger.detail(detail).threshold(thresh)
}

fn eval_regime_review(states: &States, today: NaiveDate) -> Trigger {
    let state = states.get(REGIME_REVIEW.key);
    let fy = fy_label(today);
    if ack_in_current_fy(state, today) {
        return REGIME_REVIEW
            .status("ok", format!("Regime reviewed for {fy}"))
            .detail(acknowledged(&fy, state));
    }
    REGIME_REVIEW
        .status("manual", format!("Review old vs new regime for {fy}"))
        .detail(json!({"fy": fy}))
}

fn eval_fund_audit(def: &Def, benchmark: &str, states: &States, today: NaiveDate) -> Trigger {
    let state = states.get(def.key);
    let fy = fy_label(today);
    let note = state.and_then(|s| s.value_text.clone());
    if ack_in_current_fy(state, today) {
        let suffix = note
            .as_deref()
            .filter(|n| !n.is_empty())
            .map_or_else(String::new, |n| format!(": {n}"));
        return def
            .status("ok", format!("{fy} audit recorded{suffix}"))
            .detail(json!({"fy": fy, "result": note}));
    }
    def.status(
        "action",
        format!("Audit vs {benchmark} for {fy} not recorded"),
    )
    .detail(json!({"fy": fy, "benchmark": benchmark}))
    .cta(format!("Record audit result vs {benchmark}"))
}

fn eval_one_time_ack(def: &Def, done: &str, pending: &str, states: &States) -> Trigger {
    if flag(states.get(def.key)) {
        def.status("ok", done)
    } else {
        def.status("manual", pending)
    }
}

fn eval_emergency_fund(total: PyNumber) -> Trigger {
    let detail = json!({"current": total, "minimum": EMERGENCY_FUND_MIN});
    let thresh = json!({"minimum": EMERGENCY_FUND_MIN});
    let total_text = py_format_grouped(total.as_f64(), 0);
    let minimum = EMERGENCY_FUND_MIN as f64;
    let trigger = if total.as_f64() < minimum {
        EMERGENCY_FUND
            .status(
                "action",
                format!(
                    "Emergency fund ₹{total_text} below ₹{} target",
                    py_format_grouped(minimum, 0)
                ),
            )
            .cta("Replenish emergency fund")
    } else {
        EMERGENCY_FUND.status("ok", format!("Emergency fund intact (₹{total_text})"))
    };
    trigger.detail(detail).threshold(thresh)
}

fn eval_nifty_drawdown(peak: Option<Decimal>, current: Option<Decimal>) -> AppResult<Trigger> {
    let (Some(peak), Some(current)) = (peak, current) else {
        return Ok(NIFTY_DRAWDOWN.status(
            "manual",
            "Sync price history to enable Nifty drawdown tracking",
        ));
    };
    let (peak_f, current_f) = (to_f64(peak), to_f64(current));
    if peak_f == 0.0 {
        return Err(AppError::Internal("float division by zero".into()));
    }
    let drawdown_pct = (current_f - peak_f) / peak_f * 100.0;
    let rung_levels: Vec<f64> = NIFTY_DRAWDOWN_RUNGS
        .iter()
        .map(|(pct, _, _)| py_round(peak_f * (1.0 - *pct as f64 / 100.0), 2))
        .collect();
    let rung_pcts: Vec<i64> = NIFTY_DRAWDOWN_RUNGS.iter().map(|r| r.0).collect();
    let detail = json!({
        "peak": peak_f,
        "current": current_f,
        "drawdown_pct": py_round(drawdown_pct, 2),
        "rung_levels": rung_levels,
        "rung_pcts": rung_pcts,
    });
    let rungs: Vec<[i64; 2]> = NIFTY_DRAWDOWN_RUNGS.iter().map(|r| [r.0, r.1]).collect();
    let thresh = json!({"rungs": rungs});
    let active = NIFTY_DRAWDOWN_RUNGS
        .iter()
        .rev()
        .find(|(pct, _, _)| drawdown_pct <= -(*pct as f64));
    let trigger = match active {
        Some((_, _, label)) => NIFTY_DRAWDOWN
            .status(
                "action",
                format!(
                    "Nifty down {:.1}% from peak — deploy {label}",
                    drawdown_pct.abs()
                ),
            )
            .cta(format!("Deploy extra {label}")),
        None => NIFTY_DRAWDOWN.status(
            "ok",
            format!("Nifty {drawdown_pct:.1}% from peak — no rung active"),
        ),
    };
    Ok(trigger.detail(detail).threshold(thresh))
}

fn eval_house_trigger(states: &States) -> Trigger {
    if flag(states.get(HOUSE_TRIGGER.key)) {
        return HOUSE_TRIGGER
            .status(
                "action",
                "Purchase intent active — de-risking protocol in effect",
            )
            .detail(json!({"checklist": [
                "Set up STP for high-beta funds",
                "Sell high-beta first",
                "Maintain 60–70% floor",
            ]}))
            .cta("Follow de-risking checklist");
    }
    HOUSE_TRIGGER.status("ok", "Dormant — no purchase intent within 24 months")
}

// ── Main evaluation ─────────────────────────────────────────────────────────────────────────

/// `scalar_one_or_none()` over the ids of one instrument lookup.
fn one_or_none(ids: Vec<i32>) -> AppResult<Option<i32>> {
    match ids.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some(*id)),
        _ => Err(AppError::Internal(
            "Multiple rows were found when one or none was required".into(),
        )),
    }
}

/// MON100's newest NAV, its date and the exchange close of that date (any of them `None`).
async fn mon100_prices(
    pool: &PgPool,
) -> AppResult<(Option<Decimal>, Option<Decimal>, Option<NaiveDate>)> {
    let ids: Vec<i32> = sqlx::query_scalar("SELECT id FROM instruments WHERE isin = $1")
        .bind(MON100_ISIN)
        .fetch_all(pool)
        .await?;
    let Some(id) = one_or_none(ids)? else {
        return Ok((None, None, None));
    };
    let nav_row: Option<(Decimal, NaiveDate)> = sqlx::query_as(
        "SELECT nav, nav_date FROM nav_history WHERE instrument_id = $1 \
         ORDER BY nav_date DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some((nav, nav_date)) = nav_row else {
        return Ok((None, None, None));
    };
    let ltp = sqlx::query_scalar(
        "SELECT close FROM price_history WHERE instrument_id = $1 AND price_date = $2",
    )
    .bind(id)
    .bind(nav_date)
    .fetch_optional(pool)
    .await?;
    Ok((ltp, Some(nav), Some(nav_date)))
}

/// Nifty 50's highest and newest close.
async fn nifty_prices(pool: &PgPool) -> AppResult<(Option<Decimal>, Option<Decimal>)> {
    let ids: Vec<i32> = sqlx::query_scalar(
        "SELECT id FROM instruments WHERE tradingsymbol = $1 AND instrument_type = $2",
    )
    .bind("NIFTY 50")
    .bind("INDEX")
    .fetch_all(pool)
    .await?;
    let Some(id) = one_or_none(ids)? else {
        return Ok((None, None));
    };
    let peak: Option<Decimal> =
        sqlx::query_scalar("SELECT max(close) FROM price_history WHERE instrument_id = $1")
            .bind(id)
            .fetch_one(pool)
            .await?;
    let current = sqlx::query_scalar(
        "SELECT close FROM price_history WHERE instrument_id = $1 \
         ORDER BY price_date DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok((peak, current))
}

/// `evaluate_all`: every trigger, grouped by section (action/breach first, then watch/manual, then
/// ok, otherwise in evaluation order), with the action count.
pub async fn evaluate_all(pool: &PgPool) -> AppResult<PolicyTracker> {
    let today = today();
    let states: Vec<PolicyTriggerState> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {POLICY_TRIGGER_STATE_COLUMNS} FROM policy_trigger_state"
    )))
    .fetch_all(pool)
    .await?;
    let states: States = states.into_iter().map(|s| (s.key.clone(), s)).collect();
    let (mon100_ltp, mon100_nav, mon100_nav_date) = mon100_prices(pool).await?;
    let alloc = get_allocation_comparison(pool, "anchored").await?;
    let ac = get_asset_class_comparison(pool).await?;
    let manual = get_manual_assets_summary(pool).await?;
    let (nifty_peak, nifty_current) = nifty_prices(pool).await?;

    let triggers = vec![
        eval_mon100_premium(mon100_ltp, mon100_nav, mon100_nav_date, today),
        eval_sp500_inflows(&states),
        eval_foreign_sleeve_funded(&alloc),
        eval_toplevel_drift(&ac),
        eval_mcap_anchor_drift(&alloc),
        eval_ltcg_harvest(&states, today),
        eval_advance_tax(today),
        eval_regime_review(&states, today),
        eval_fund_audit(&KOTAK_AUDIT, "Midcap 150 TRI", &states, today),
        eval_fund_audit(&BANDHAN_AUDIT, "Smallcap 250 TRI", &states, today),
        eval_one_time_ack(
            &NIPPON_CONSOLIDATION,
            "Consolidation done",
            "Consolidate Nippon Small Cap position",
            &states,
        ),
        eval_one_time_ack(
            &GOI2064_EXIT,
            "GOI 2064 exited + loss harvested",
            "Exit GOI 2064 and harvest loss",
            &states,
        ),
        eval_emergency_fund(emergency_total(&manual)),
        eval_nifty_drawdown(nifty_peak, nifty_current)?,
        eval_house_trigger(&states),
    ];

    let action_count = triggers
        .iter()
        .filter(|t| matches!(t.status, "action" | "breach"))
        .count();
    let sections = SECTIONS
        .iter()
        .filter_map(|section| {
            let mut group: Vec<Trigger> = triggers
                .iter()
                .filter(|t| t.section == *section)
                .cloned()
                .collect();
            group.sort_by_key(|t| status_order(t.status));
            (!group.is_empty()).then_some(TriggerSection {
                section,
                triggers: group,
            })
        })
        .collect();
    Ok(PolicyTracker {
        generated_at: iso_datetime(now_ist()),
        sections,
        action_count,
    })
}

/// `evaluate_one`: the trigger with `key` after a full evaluation, if any.
pub async fn evaluate_one(pool: &PgPool, key: &str) -> AppResult<Option<Trigger>> {
    let data = evaluate_all(pool).await?;
    Ok(data
        .sections
        .into_iter()
        .flat_map(|s| s.triggers)
        .find(|t| t.key == key))
}

/// `upsert_state`: sets the given fields (missing ones keep their value) and stamps
/// `acknowledged_at`; an update also stamps `updated_at` (SQLAlchemy's `onupdate`), a new row
/// gets `updated_at = acknowledged_at`.
pub async fn upsert_state(pool: &PgPool, key: &str, update: &TriggerStateUpdate) -> AppResult<()> {
    let existing: Option<i32> =
        sqlx::query_scalar("SELECT id FROM policy_trigger_state WHERE key = $1")
            .bind(key)
            .fetch_optional(pool)
            .await?;
    let ts = now_ist();
    let value_num = update.value_num.map(exact_decimal);
    let Some(id) = existing else {
        sqlx::query(
            "INSERT INTO policy_trigger_state \
             (key, value_bool, value_text, value_num, acknowledged_at, updated_at) \
             VALUES ($1, $2, $3, $4::numeric, $5, $5)",
        )
        .bind(key)
        .bind(update.value_bool)
        .bind(&update.value_text)
        .bind(value_num)
        .bind(ts)
        .execute(pool)
        .await?;
        return Ok(());
    };
    let mut query = sqlx::QueryBuilder::new("UPDATE policy_trigger_state SET ");
    let mut set = query.separated(", ");
    if let Some(value_bool) = update.value_bool {
        set.push("value_bool = ").push_bind_unseparated(value_bool);
    }
    if let Some(value_text) = &update.value_text {
        set.push("value_text = ")
            .push_bind_unseparated(value_text.clone());
    }
    if let Some(value_num) = value_num {
        set.push("value_num = ")
            .push_bind_unseparated(value_num)
            .push_unseparated("::numeric");
    }
    set.push("acknowledged_at = ").push_bind_unseparated(ts);
    set.push("updated_at = ").push_bind_unseparated(now_ist());
    query.push(" WHERE id = ").push_bind(id);
    query.build().execute(pool).await?;
    Ok(())
}

/// `PUT /api/v1/policy-tracker/state/{key}`: upsert the state, re-evaluate, log a
/// `policy_trigger_events` row (status `manual` and `{}` for a key no trigger has) and return the
/// trigger.
pub async fn set_trigger_state(
    pool: &PgPool,
    key: &str,
    update: &TriggerStateUpdate,
) -> AppResult<Option<Trigger>> {
    upsert_state(pool, key, update).await?;
    let result = evaluate_one(pool, key).await?;
    let (status, detail) = match &result {
        Some(t) => (
            t.status,
            serde_json::to_value(t).map_err(|e| AppError::Internal(e.to_string()))?,
        ),
        None => ("manual", json!({})),
    };
    sqlx::query(
        "INSERT INTO policy_trigger_events (trigger_key, status, detail, created_at) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(key)
    .bind(status)
    .bind(detail)
    .bind(now_ist())
    .execute(pool)
    .await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn dec(s: &str) -> Option<Decimal> {
        Some(s.parse().unwrap())
    }

    #[test]
    fn financial_year_starts_in_april() {
        assert_eq!(current_fy_start(d(2026, 12, 21)), d(2026, 4, 1));
        assert_eq!(current_fy_start(d(2027, 3, 31)), d(2026, 4, 1));
        assert_eq!(current_fy_start(d(2027, 4, 1)), d(2027, 4, 1));
        assert_eq!(fy_label(d(2026, 12, 21)), "FY27");
        assert_eq!(fy_label(d(2099, 5, 1)), "FY00");
    }

    #[test]
    fn advance_tax_follows_the_due_dates() {
        let t = eval_advance_tax(d(2026, 12, 21));
        assert_eq!(t.status, "ok");
        assert_eq!(t.summary, "Next advance tax: 2027-03-15 (84d)");
        let t = eval_advance_tax(d(2026, 12, 10));
        assert_eq!(t.status, "action");
        assert_eq!(t.cta.as_deref(), Some("Pay advance tax by 2026-12-15"));
        let t = eval_advance_tax(d(2026, 11, 20));
        assert_eq!(t.status, "watch");
        assert_eq!(t.summary, "Advance tax due 2026-12-15 (25d)");
        let t = eval_advance_tax(d(2027, 3, 20));
        assert_eq!(t.summary, "All advance tax instalments paid for this FY");
        assert_eq!(t.detail, json!({}));
        assert_eq!(t.threshold, None);
    }

    #[test]
    fn mon100_premium_bands_and_staleness() {
        // Monday 2026-12-21: never stale.
        let t = eval_mon100_premium(
            dec("102.0"),
            dec("100.0"),
            Some(d(2026, 12, 11)),
            d(2026, 12, 21),
        );
        assert_eq!(t.status, "ok");
        assert_eq!(
            t.summary,
            "Premium 2.0% (as of 2026-12-11) — foreign route viable via MON100"
        );
        // Wednesday 2026-12-23 with a NAV two days old: stale.
        let t = eval_mon100_premium(
            dec("105.0"),
            dec("100.0"),
            Some(d(2026, 12, 21)),
            d(2026, 12, 23),
        );
        assert_eq!(
            t.summary,
            "Premium 5.0% (data as of 2026-12-21, may be stale) — elevated, monitor"
        );
        let t = eval_mon100_premium(
            dec("110.0"),
            dec("100.0"),
            Some(d(2026, 12, 22)),
            d(2026, 12, 23),
        );
        assert_eq!(
            t.summary,
            "Premium 10.0% (as of 2026-12-22) — high, avoid buying"
        );
        let t = eval_mon100_premium(dec("5.0"), dec("0"), Some(d(2026, 12, 22)), d(2026, 12, 23));
        assert_eq!(
            serde_json::to_string(&t.detail["premium_pct"]).unwrap(),
            "0"
        );
        assert_eq!(
            eval_mon100_premium(None, dec("1"), None, d(2026, 12, 23)).status,
            "watch"
        );
    }

    #[test]
    fn nifty_rungs_pick_the_deepest_crossed() {
        let t = eval_nifty_drawdown(dec("1000"), dec("790")).unwrap();
        assert_eq!(t.summary, "Nifty down 21.0% from peak — deploy ₹5L");
        assert_eq!(
            serde_json::to_string(&t.detail).unwrap(),
            r#"{"peak":1000.0,"current":790.0,"drawdown_pct":-21.0,"rung_levels":[850.0,800.0,750.0],"rung_pcts":[15,20,25]}"#
        );
        let t = eval_nifty_drawdown(dec("1000"), dec("990")).unwrap();
        assert_eq!(t.summary, "Nifty -1.0% from peak — no rung active");
        assert!(eval_nifty_drawdown(dec("0"), dec("1")).is_err());
        assert_eq!(eval_nifty_drawdown(None, None).unwrap().status, "manual");
    }

    #[test]
    fn emergency_fund_formats_like_python() {
        let t = eval_emergency_fund(PyNumber::Int(0));
        assert_eq!(t.summary, "Emergency fund ₹0 below ₹1,000,000 target");
        assert_eq!(
            serde_json::to_string(&t.detail).unwrap(),
            r#"{"current":0,"minimum":1000000}"#
        );
        let t = eval_emergency_fund(PyNumber::Float(1234567.5));
        assert_eq!(t.summary, "Emergency fund intact (₹1,234,568)");
    }
}
