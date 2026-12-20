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

use std::sync::LazyLock;

use chrono::{Datelike, NaiveDate};
use regex::Regex;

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
}
