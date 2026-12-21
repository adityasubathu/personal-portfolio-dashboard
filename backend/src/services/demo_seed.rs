//! `app/demo_seed.py` and the reset in `app/routers/demo.py`: the fictional demo portfolio,
//! seeded into every table from constants and the fixture files under `data/demo/`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use chrono::{NaiveDate, Utc};
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};

use crate::error::{AppError, AppResult};
use crate::num::{exact_decimal, py_round};
use crate::pyjson::dumps;
use crate::services::kite_client::truthy;
use crate::services::nse_industry::STATUS_CLASSIFIED;
use crate::time::{iso_datetime, now_ist};

/// `reversed(Base.metadata.sorted_tables)` without `app_config`: dependents before the tables
/// they reference. Generated from the SQLAlchemy models during stage 13 planning.
pub const RESET_TABLES: [&str; 21] = [
    "trades",
    "price_history",
    "nav_tracked_instruments",
    "nav_history",
    "holdings",
    "policy_trigger_state",
    "policy_trigger_events",
    "nse_industry_classification",
    "mf_scheme_breakdown",
    "mf_disclosure_book",
    "manual_assets",
    "kite_sync_log",
    "kite_config",
    "instruments",
    "equity_sector_override",
    "equity_category_override",
    "csv_import_log",
    "background_job",
    "asset_class_targets",
    "amfi_market_cap",
    "allocation_targets",
];

const SCALAR_ONE_OR_NONE: &str = "Multiple rows were found when one or none was required";

/// `(isin, tradingsymbol, exchange, name)`.
type InstrumentDef = (
    Option<&'static str>,
    &'static str,
    &'static str,
    &'static str,
);

#[rustfmt::skip]
const STOCKS: [InstrumentDef; 6] = [
    (Some("INE002A01018"), "RELIANCE",   "NSE", "Reliance Industries Ltd"),
    (Some("INE040A01034"), "HDFCBANK",   "NSE", "HDFC Bank Ltd"),
    (Some("INE009A01021"), "INFY",       "NSE", "Infosys Ltd"),
    (Some("INE262H01021"), "PERSISTENT", "NSE", "Persistent Systems Ltd"),
    (Some("INE918I01026"), "CDSL",       "NSE", "Central Depository Services Ltd"),
    (Some("INE670A01012"), "TATAELXSI",  "NSE", "Tata Elxsi Ltd"),
];

#[rustfmt::skip]
const MFS: [InstrumentDef; 3] = [
    (Some("INF789F01YN0"), "INF789F01YN0", "BSE", "UTI Nifty 50 Index Fund - Direct Growth"),
    (Some("INF174KA1CK2"), "INF174KA1CK2", "BSE", "Kotak Emerging Equity Fund - Direct Growth"),
    (Some("INF247L01AP3"), "INF247L01AP3", "BSE", "Motilal Oswal Nasdaq 100 FOF - Direct Growth"),
];

#[rustfmt::skip]
const ETFS: [InstrumentDef; 2] = [
    (Some("INF204KB17I5"), "GOLDBEES",   "NSE", "Nippon India ETF Gold BeES"),
    (Some("INF109KC1Y56"), "SILVERIETF", "NSE", "Nippon India Silver ETF"),
];

const BONDS: [InstrumentDef; 1] = [(None, "SGBAUG29", "NSE", "Sovereign Gold Bond Aug 2029")];

/// `(tradingsymbol, name, ohlc_key)`; every index is on NSE and has no ISIN.
#[rustfmt::skip]
const INDICES: [(&str, &str, &str); 11] = [
    ("NIFTY 50",         "Nifty 50",           "NIFTY50"),
    ("NIFTY NEXT 50",    "Nifty Next 50",      "NIFTYNXT50"),
    ("NIFTY MIDCAP 150", "Nifty Midcap 150",   "NIFTYMIDCAP150"),
    ("NIFTY SMLCAP 250", "Nifty Smallcap 250", "NIFTYSMLCAP250"),
    ("INDIA VIX",        "India VIX",          "INDIAVIX"),
    ("NIFTY 500",        "Nifty 500",          "NIFTY500"),
    ("NIFTY BANK",       "Nifty Bank",         "NIFTYBANK"),
    ("NIFTY IT",         "Nifty IT",           "NIFTYIT"),
    ("NIFTY PHARMA",     "Nifty Pharma",       "NIFTYPHARMA"),
    ("NIFTY AUTO",       "Nifty Auto",         "NIFTYAUTO"),
    ("NIFTY FMCG",       "Nifty FMCG",         "NIFTYFMCG"),
];

/// `(tradingsymbol, date, type, quantity, price)`.
#[rustfmt::skip]
const STOCK_TRADES: [(&str, &str, &str, f64, f64); 12] = [
    ("RELIANCE",   "2024-08-05", "BUY",  10.0, 2420.00),
    ("RELIANCE",   "2025-01-15", "BUY",   5.0, 2580.00),
    ("HDFCBANK",   "2024-07-20", "BUY",  15.0, 1540.00),
    ("HDFCBANK",   "2024-11-10", "BUY",  10.0, 1610.00),
    ("HDFCBANK",   "2025-03-05", "BUY",   5.0, 1680.00),
    ("HDFCBANK",   "2025-06-01", "SELL",  5.0, 1730.00),
    ("INFY",       "2024-09-02", "BUY",  15.0, 1390.00),
    ("INFY",       "2025-02-20", "BUY",   5.0, 1520.00),
    ("PERSISTENT", "2024-10-14", "BUY",  10.0, 4350.00),
    ("CDSL",       "2024-07-10", "BUY",  20.0, 1580.00),
    ("CDSL",       "2025-01-08", "BUY",  10.0, 1720.00),
    ("TATAELXSI",  "2024-08-22", "BUY",   8.0, 6950.00),
];

/// `(isin, date, quantity, price)`, all BUYs.
#[rustfmt::skip]
const MF_TRADES: [(&str, &str, f64, f64); 18] = [
    ("INF789F01YN0", "2024-08-01", 58.82, 170.00), ("INF789F01YN0", "2024-09-01", 57.47, 174.00),
    ("INF789F01YN0", "2024-10-01", 56.18, 178.00), ("INF789F01YN0", "2024-11-01", 54.95, 182.00),
    ("INF789F01YN0", "2024-12-01", 53.76, 186.00), ("INF789F01YN0", "2025-01-01", 52.63, 190.00),
    ("INF789F01YN0", "2025-02-01", 51.55, 194.00), ("INF789F01YN0", "2025-03-01", 50.51, 198.00),
    ("INF789F01YN0", "2025-04-01", 49.50, 202.00), ("INF789F01YN0", "2025-05-01", 48.54, 206.00),
    ("INF789F01YN0", "2025-06-01", 47.62, 210.00), ("INF789F01YN0", "2025-07-01", 46.73, 214.00),
    ("INF174KA1CK2", "2024-08-15", 53.19, 188.00), ("INF174KA1CK2", "2024-11-15", 49.50, 202.00),
    ("INF174KA1CK2", "2025-02-15", 46.30, 216.00), ("INF174KA1CK2", "2025-05-15", 43.48, 230.00),
    ("INF247L01AP3", "2024-09-10", 148.81, 67.20), ("INF247L01AP3", "2025-03-10", 136.05, 73.50),
];

#[rustfmt::skip]
const ETF_TRADES: [(&str, &str, f64, f64); 4] = [
    ("INF204KB17I5", "2024-08-01",  5.0, 560.00),
    ("INF204KB17I5", "2025-02-01",  3.0, 640.00),
    ("INF109KC1Y56", "2024-10-01", 10.0, 105.00),
    ("INF109KC1Y56", "2025-04-01",  5.0, 118.00),
];

const BOND_TRADES: [(&str, &str, f64, f64); 1] = [("SGBAUG29", "2024-09-15", 4.0, 6280.00)];

/// `(symbol or ISIN, last price, keyed by ISIN)`, in Python's order.
#[rustfmt::skip]
const HOLDING_DEFS: [(&str, f64, bool); 12] = [
    ("RELIANCE",     3750.00, false),
    ("HDFCBANK",     1820.00, false),
    ("INFY",         1680.00, false),
    ("PERSISTENT",   5100.00, false),
    ("CDSL",         2050.00, false),
    ("TATAELXSI",    7400.00, false),
    ("INF789F01YN0",  171.50, true),
    ("INF174KA1CK2",  232.80, true),
    ("INF247L01AP3",   75.20, true),
    ("INF204KB17I5",  680.00, true),
    ("INF109KC1Y56",  125.00, true),
    ("SGBAUG29",     7450.00, false),
];

/// Price history fixtures by file name: the stocks and the bond, then `INDICES` by `ohlc_key`.
const PRICE_SYMBOLS: [&str; 7] = [
    "RELIANCE",
    "HDFCBANK",
    "INFY",
    "PERSISTENT",
    "CDSL",
    "TATAELXSI",
    "SGBAUG29",
];

const NAV_ISINS: [&str; 5] = [
    "INF789F01YN0",
    "INF174KA1CK2",
    "INF247L01AP3",
    "INF204KB17I5",
    "INF109KC1Y56",
];

/// `isin -> (symbol, [macro_sector, sector, industry, basic_industry])`: real NSE
/// classifications. The last eight are only in `MF_BREAKDOWN`, not in `AMFI_ROWS`.
#[rustfmt::skip]
const DEMO_NSE_LEVELS: [(&str, &str, [&str; 4]); 30] = [
    ("INE002A01018", "RELIANCE",   ["Energy",                     "Oil Gas & Consumable Fuels",     "Petroleum Products",              "Refineries & Marketing"]),
    ("INE040A01034", "HDFCBANK",   ["Financial Services",         "Financial Services",             "Banks",                           "Private Sector Bank"]),
    ("INE009A01021", "INFY",       ["Information Technology",     "Information Technology",         "IT - Software",                   "Computers - Software & Consulting"]),
    ("INE090A01021", "ICICIBANK",  ["Financial Services",         "Financial Services",             "Banks",                           "Private Sector Bank"]),
    ("INE467B01029", "TCS",        ["Information Technology",     "Information Technology",         "IT - Software",                   "Computers - Software & Consulting"]),
    ("INE397D01024", "BHARTIARTL", ["Telecommunication",          "Telecommunication",              "Telecom - Services",              "Telecom - Cellular & Fixed line services"]),
    ("INE237A01028", "KOTAKBANK",  ["Financial Services",         "Financial Services",             "Banks",                           "Private Sector Bank"]),
    ("INE238A01034", "AXISBANK",   ["Financial Services",         "Financial Services",             "Banks",                           "Private Sector Bank"]),
    ("INE018A01030", "LT",         ["Industrials",                "Construction",                   "Construction",                    "Civil Construction"]),
    ("INE030A01027", "HINDUNILVR", ["Fast Moving Consumer Goods", "Fast Moving Consumer Goods",     "Diversified FMCG",                "Diversified FMCG"]),
    ("INE044A01036", "SUNPHARMA",  ["Healthcare",                 "Healthcare",                     "Pharmaceuticals & Biotechnology", "Pharmaceuticals"]),
    ("INE280A01028", "TITAN",      ["Consumer Discretionary",     "Consumer Durables",              "Consumer Durables",               "Gems Jewellery And Watches"]),
    ("INE296A01024", "BAJFINANCE", ["Financial Services",         "Financial Services",             "Finance",                         "Non Banking Financial Company (NBFC)"]),
    ("INE075A01022", "WIPRO",      ["Information Technology",     "Information Technology",         "IT - Software",                   "Computers - Software & Consulting"]),
    ("INE733E01010", "NTPC",       ["Utilities",                  "Power",                          "Power",                           "Power Generation"]),
    ("INE262H01021", "PERSISTENT", ["Information Technology",     "Information Technology",         "IT - Software",                   "Computers - Software & Consulting"]),
    ("INE918I01026", "CDSL",       ["Financial Services",         "Financial Services",             "Capital Markets",                 "Depositories Clearing Houses and Other Intermediaries"]),
    ("INE591G01017", "COFORGE",    ["Information Technology",     "Information Technology",         "IT - Software",                   "Computers - Software & Consulting"]),
    ("INE356A01018", "MPHASIS",    ["Information Technology",     "Information Technology",         "IT - Software",                   "Computers - Software & Consulting"]),
    ("INE226A01021", "VOLTAS",     ["Consumer Discretionary",     "Consumer Durables",              "Consumer Durables",               "Household Appliances"]),
    ("INE660A01013", "SUNDARMFIN", ["Financial Services",         "Financial Services",             "Finance",                         "Non Banking Financial Company (NBFC)"]),
    ("INE670A01012", "TATAELXSI",  ["Information Technology",     "Information Technology",         "IT - Software",                   "Computers - Software & Consulting"]),
    ("INE093I01010", "OBEROIRLTY", ["Consumer Discretionary",     "Realty",                         "Realty",                          "Residential Commercial Projects"]),
    ("INE299U01018", "CROMPTON",   ["Consumer Discretionary",     "Consumer Durables",              "Consumer Durables",               "Household Appliances"]),
    ("INE092A01019", "TATACHEM",   ["Commodities",                "Chemicals",                      "Chemicals & Petrochemicals",      "Commodity Chemicals"]),
    ("INE340A01012", "BIRLACORPN", ["Commodities",                "Construction Materials",         "Cement & Cement Products",        "Cement & Cement Products"]),
    ("INE152A01029", "THERMAX",    ["Industrials",                "Capital Goods",                  "Electrical Equipment",            "Heavy Electrical Equipment"]),
    ("INE572A01036", "JBCHEPHARM", ["Healthcare",                 "Healthcare",                     "Pharmaceuticals & Biotechnology", "Pharmaceuticals"]),
    ("INE513A01022", "SCHAEFFLER", ["Consumer Discretionary",     "Automobile and Auto Components", "Auto Components",                 "Auto Components & Equipments"]),
    ("INE536A01023", "GRINDWELL",  ["Industrials",                "Capital Goods",                  "Industrial Products",             "Abrasives & Bearings"]),
];

/// `(name, holding_type, holdings_pct, category, holding ISIN)`.
type BreakdownRow = (
    &'static str,
    &'static str,
    f64,
    &'static str,
    Option<&'static str>,
);

#[rustfmt::skip]
const MF_BREAKDOWN: [(&str, &[BreakdownRow]); 3] = [
    ("INF789F01YN0", &[  // UTI Nifty 50 — large-cap index
        ("Reliance Industries",       "Equity", 10.20, "Large Cap", Some("INE002A01018")),
        ("HDFC Bank",                 "Equity",  8.50, "Large Cap", Some("INE040A01034")),
        ("Infosys",                   "Equity",  6.80, "Large Cap", Some("INE009A01021")),
        ("ICICI Bank",                "Equity",  6.30, "Large Cap", Some("INE090A01021")),
        ("TCS",                       "Equity",  5.90, "Large Cap", Some("INE467B01029")),
        ("Bharti Airtel",             "Equity",  4.20, "Large Cap", Some("INE397D01024")),
        ("Kotak Mahindra Bank",       "Equity",  3.80, "Large Cap", Some("INE237A01028")),
        ("Axis Bank",                 "Equity",  3.50, "Large Cap", Some("INE238A01034")),
        ("L&T",                       "Equity",  3.20, "Large Cap", Some("INE018A01030")),
        ("HUL",                       "Equity",  2.90, "Large Cap", Some("INE030A01027")),
        ("Sun Pharma",                "Equity",  2.80, "Large Cap", Some("INE044A01036")),
        ("Titan",                     "Equity",  2.10, "Large Cap", Some("INE280A01028")),
        ("Bajaj Finance",             "Equity",  2.00, "Large Cap", Some("INE296A01024")),
        ("Wipro",                     "Equity",  1.80, "Large Cap", Some("INE075A01022")),
        ("NTPC",                      "Equity",  1.60, "Large Cap", Some("INE733E01010")),
        ("Cash and Equivalents",      "Cash",    3.40, "Cash",      None),
    ]),
    ("INF174KA1CK2", &[  // Kotak Emerging — mid-cap
        ("Persistent Systems",        "Equity",  4.50, "Mid Cap", Some("INE262H01021")),
        ("CDSL",                      "Equity",  3.80, "Mid Cap", Some("INE918I01026")),
        ("Coforge",                   "Equity",  3.60, "Mid Cap", Some("INE591G01017")),
        ("Mphasis",                   "Equity",  3.40, "Mid Cap", Some("INE356A01018")),
        ("Voltas",                    "Equity",  3.20, "Mid Cap", Some("INE226A01021")),
        ("Oberoi Realty",             "Equity",  3.00, "Mid Cap", Some("INE093I01010")),
        ("Crompton Greaves Consumer", "Equity",  2.80, "Mid Cap", Some("INE299U01018")),
        ("Sundaram Finance",          "Equity",  2.60, "Mid Cap", Some("INE660A01013")),
        ("Tata Chemicals",            "Equity",  2.40, "Mid Cap", Some("INE092A01019")),
        ("Birla Corporation",         "Equity",  2.20, "Mid Cap", Some("INE340A01012")),
        ("Thermax",                   "Equity",  2.00, "Mid Cap", Some("INE152A01029")),
        ("JB Chemicals",              "Equity",  1.80, "Mid Cap", Some("INE572A01036")),
        ("Schaeffler India",          "Equity",  1.60, "Mid Cap", Some("INE513A01022")),
        ("Grindwell Norton",          "Equity",  1.40, "Mid Cap", Some("INE536A01023")),
        ("Cash and Equivalents",      "Cash",    2.00, "Cash",    None),
    ]),
    ("INF247L01AP3", &[  // MON100 / Nasdaq 100 — all foreign; NSE does not classify US stocks
        ("Apple Inc",                 "Equity", 12.50, "Equity - Foreign", None),
        ("Microsoft Corporation",     "Equity", 11.80, "Equity - Foreign", None),
        ("Nvidia Corporation",        "Equity",  9.20, "Equity - Foreign", None),
        ("Amazon.com Inc",            "Equity",  7.40, "Equity - Foreign", None),
        ("Alphabet Inc Class A",      "Equity",  5.60, "Equity - Foreign", None),
        ("Alphabet Inc Class C",      "Equity",  4.90, "Equity - Foreign", None),
        ("Meta Platforms Inc",        "Equity",  4.30, "Equity - Foreign", None),
        ("Tesla Inc",                 "Equity",  3.10, "Equity - Foreign", None),
        ("Broadcom Inc",              "Equity",  2.80, "Equity - Foreign", None),
        ("Costco Wholesale",          "Equity",  2.20, "Equity - Foreign", None),
        ("Netflix Inc",               "Equity",  1.90, "Equity - Foreign", None),
        ("Adobe Inc",                 "Equity",  1.60, "Equity - Foreign", None),
        ("Cash and Equivalents",      "Cash",    1.50, "Cash",             None),
    ]),
];

/// `(company name, isin, ticker, categorization)`; Python's unused legacy sector is dropped.
#[rustfmt::skip]
const AMFI_ROWS: [(&str, &str, &str, &str); 22] = [
    ("Reliance Industries Limited",   "INE002A01018", "RELIANCE",   "Large Cap"),
    ("HDFC Bank Limited",             "INE040A01034", "HDFCBANK",   "Large Cap"),
    ("Infosys Limited",               "INE009A01021", "INFY",       "Large Cap"),
    ("ICICI Bank Limited",            "INE090A01021", "ICICIBANK",  "Large Cap"),
    ("Tata Consultancy Services",     "INE467B01029", "TCS",        "Large Cap"),
    ("Bharti Airtel Limited",         "INE397D01024", "BHARTIARTL", "Large Cap"),
    ("Kotak Mahindra Bank Limited",   "INE237A01028", "KOTAKBANK",  "Large Cap"),
    ("Axis Bank Limited",             "INE238A01034", "AXISBANK",   "Large Cap"),
    ("Larsen & Toubro Limited",       "INE018A01030", "LT",         "Large Cap"),
    ("Hindustan Unilever Limited",    "INE030A01027", "HINDUNILVR", "Large Cap"),
    ("Sun Pharmaceutical Industries", "INE044A01036", "SUNPHARMA",  "Large Cap"),
    ("Titan Company Limited",         "INE280A01028", "TITAN",      "Large Cap"),
    ("Bajaj Finance Limited",         "INE296A01024", "BAJFINANCE", "Large Cap"),
    ("Wipro Limited",                 "INE075A01022", "WIPRO",      "Large Cap"),
    ("NTPC Limited",                  "INE733E01010", "NTPC",       "Large Cap"),
    ("Persistent Systems Limited",    "INE262H01021", "PERSISTENT", "Mid Cap"),
    ("Central Depository Services",   "INE918I01026", "CDSL",       "Mid Cap"),
    ("Coforge Limited",               "INE591G01017", "COFORGE",    "Mid Cap"),
    ("Mphasis Limited",               "INE356A01018", "MPHASIS",    "Mid Cap"),
    ("Voltas Limited",                "INE226A01021", "VOLTAS",     "Mid Cap"),
    ("Sundaram Finance Limited",      "INE660A01013", "SUNDARMFIN", "Mid Cap"),
    ("Tata Elxsi Limited",            "INE670A01012", "TATAELXSI",  "Small Cap"),
];

#[rustfmt::skip]
const CATEGORY_TARGETS: [(&str, f64); 4] =
    [("Large Cap", 50.0), ("Mid Cap", 30.0), ("Small Cap", 20.0), ("Equity - Foreign", 20.0)];

const ASSET_CLASS_TARGETS: [(&str, f64); 3] =
    [("Equity", 65.0), ("Debt", 30.0), ("Precious Metals", 5.0)];

/// One `ManualAsset(...)`: `(asset_type, label, principal, interest_rate, start_date,
/// maturity_date, current_value, is_emergency_fund)`; `None` is left unset (NULL).
type ManualAssetDef = (
    &'static str,
    &'static str,
    Option<f64>,
    Option<f64>,
    Option<(i32, u32, u32)>,
    Option<(i32, u32, u32)>,
    Option<f64>,
    bool,
);

#[rustfmt::skip]
const MANUAL_ASSETS: [ManualAssetDef; 6] = [
    ("FD",         "SBI Fixed Deposit",     Some(500000.0),  Some(7.1), Some((2025, 1, 15)), Some((2028, 1, 15)), None,            false),
    ("FD",         "HDFC Emergency FD",     Some(1000000.0), Some(6.5), Some((2025, 6, 1)),  Some((2026, 6, 1)),  None,            true),
    ("PPF",        "PPF",                   None,            None,      None,                None,                Some(800000.0),  false),
    ("NPS",        "NPS",                   None,            None,      None,                None,                Some(300000.0),  false),
    ("CASH",       "Savings / Current",     None,            None,      None,                None,                Some(150000.0),  false),
    ("FOREIGN_EQ", "US Tech (AAPL, GOOGL)", Some(1050.0),    None,      None,                None,                Some(1200.0),    false),
];

static NORM_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(limited|ltd|pvt|private|corporation|corp|inc|co)\b\.?")
        .expect("suffix pattern is valid")
});
static NORM_PUNCT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^a-z0-9 ]").expect("punctuation pattern is valid"));
static NORM_SPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("space pattern is valid"));

/// `_norm_name`: lower case, company suffixes dropped, punctuation to spaces, spaces collapsed.
fn norm_name(name: &str) -> String {
    let n = name.to_lowercase();
    let n = NORM_SUFFIX_RE.replace_all(&n, "");
    let n = NORM_PUNCT_RE.replace_all(&n, " ");
    NORM_SPACE_RE.replace_all(&n, " ").trim().to_string()
}

/// `_DEMO_NSE_LEVELS.get(isin)`: the four levels, or all `None`.
fn demo_levels(isin: Option<&str>) -> [Option<&'static str>; 4] {
    let isin = isin.unwrap_or("");
    DEMO_NSE_LEVELS
        .iter()
        .find(|(key, _, _)| *key == isin)
        .map_or([None; 4], |(_, _, levels)| levels.map(Some))
}

/// One seeded trade as the holdings step reads it back: `(type, quantity, price)`.
type SeedTrade = (&'static str, f64, f64);

/// The holdings step's running position: `(net quantity, total cost)`. A SELL divides the cost
/// by the quantity left after the sale, as Python does.
fn position(trades: &[SeedTrade]) -> (f64, f64) {
    let mut net_qty = 0.0;
    let mut total_cost = 0.0;
    for &(trade_type, qty, price) in trades {
        if trade_type == "BUY" {
            net_qty += qty;
            total_cost += qty * price;
        } else {
            net_qty -= qty;
            total_cost -= if net_qty > 0.0 {
                (total_cost / net_qty) * qty
            } else {
                0.0
            };
        }
    }
    (net_qty, total_cost)
}

fn iso(text: &str) -> AppResult<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .map_err(|_| AppError::Internal(format!("Invalid isoformat string: '{text}'")))
}

/// An instrument row the seed refers to: what Python reads from the `Instrument` object.
#[derive(Clone)]
struct Seeded {
    id: i32,
    tradingsymbol: Option<String>,
    exchange: Option<String>,
}

/// `_upsert_instrument`: the instrument with this ISIN (or, without one, this symbol), else a
/// new one.
async fn upsert_instrument(
    conn: &mut PgConnection,
    isin: Option<&str>,
    tradingsymbol: &str,
    exchange: &str,
    instrument_type: &str,
    name: &str,
) -> AppResult<Seeded> {
    let existing: Vec<(i32, Option<String>, Option<String>)> = match isin {
        Some(isin) => {
            sqlx::query_as("SELECT id, tradingsymbol, exchange FROM instruments WHERE isin = $1")
                .bind(isin)
                .fetch_all(&mut *conn)
                .await?
        }
        None => {
            sqlx::query_as(
                "SELECT id, tradingsymbol, exchange FROM instruments WHERE tradingsymbol = $1",
            )
            .bind(tradingsymbol)
            .fetch_all(&mut *conn)
            .await?
        }
    };
    if existing.len() > 1 {
        return Err(AppError::Internal(SCALAR_ONE_OR_NONE.into()));
    }
    if let Some((id, tradingsymbol, exchange)) = existing.into_iter().next() {
        return Ok(Seeded {
            id,
            tradingsymbol,
            exchange,
        });
    }
    let now = now_ist();
    let (id,): (i32,) = sqlx::query_as(
        "INSERT INTO instruments (isin, tradingsymbol, exchange, instrument_type, name, \
         created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(isin)
    .bind(tradingsymbol)
    .bind(exchange)
    .bind(instrument_type)
    .bind(name)
    .bind(now)
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    Ok(Seeded {
        id,
        tradingsymbol: Some(tradingsymbol.to_string()),
        exchange: Some(exchange.to_string()),
    })
}

/// `SELECT ... WHERE <column> = $1` through `scalar_one_or_none()`: whether a row exists.
async fn exists<'q, T>(
    conn: &mut PgConnection,
    table: &str,
    column: &str,
    value: T,
) -> AppResult<bool>
where
    T: 'q + sqlx::Encode<'q, Postgres> + sqlx::Type<Postgres> + Send,
{
    let sql = format!("SELECT count(*) FROM {table} WHERE {column} = $1");
    let (count,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(value)
        .fetch_one(&mut *conn)
        .await?;
    if count > 1 {
        return Err(AppError::Internal(SCALAR_ONE_OR_NONE.into()));
    }
    Ok(count == 1)
}

/// `_load_json`: the fixture's rows, or none when the file does not exist.
async fn load_rows(path: &Path) -> AppResult<Vec<Value>> {
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(AppError::Internal(format!("{}: {err}", path.display()))),
    };
    match serde_json::from_slice(&bytes) {
        Ok(Value::Array(rows)) => Ok(rows),
        Ok(other) if !truthy(&other) => Ok(Vec::new()),
        Ok(_) => Err(AppError::Internal(format!(
            "{}: not a list of rows",
            path.display()
        ))),
        Err(err) => Err(AppError::Internal(format!("{}: {err}", path.display()))),
    }
}

/// A fixture value bound into a `NUMERIC` column: ints exactly, floats as `Decimal(float)`.
fn numeric(value: Option<&Value>) -> AppResult<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) if n.is_f64() => Ok(n.as_f64().map(exact_decimal)),
        Some(Value::Number(n)) => Ok(Some(n.to_string())),
        Some(other) => Err(AppError::Internal(format!(
            "invalid input for query argument: {other}"
        ))),
    }
}

/// One fixture row: its `date` and the listed numeric fields (`required` raises when missing).
fn fixture_row(
    row: &Value,
    optional: &[&str],
    required: &str,
) -> AppResult<(NaiveDate, Vec<Option<String>>)> {
    let field = |key: &str| row.get(key);
    let date = match field("date") {
        Some(Value::String(text)) => iso(text)?,
        _ => return Err(AppError::Internal("'date'".into())),
    };
    let mut values = Vec::new();
    for key in optional {
        values.push(numeric(field(key))?);
    }
    match field(required) {
        Some(value) => values.push(numeric(Some(value))?),
        None => return Err(AppError::Internal(format!("'{required}'"))),
    }
    Ok((date, values))
}

/// `seed_demo_data`: every seed step in the caller's transaction; the caller commits.
pub async fn seed_demo_data(conn: &mut PgConnection, data_dir: &Path) -> AppResult<()> {
    tracing::info!("[demo] Seeding demo data...");

    // 1. Instruments
    let mut sym_to_instr: HashMap<&str, Seeded> = HashMap::new();
    let mut isin_to_instr: HashMap<&str, Seeded> = HashMap::new();
    for (defs, instrument_type) in [
        (&STOCKS[..], "STOCK"),
        (&MFS[..], "MF"),
        (&ETFS[..], "ETF"),
        (&BONDS[..], "BOND"),
    ] {
        for &(isin, tradingsymbol, exchange, name) in defs {
            let seeded =
                upsert_instrument(conn, isin, tradingsymbol, exchange, instrument_type, name)
                    .await?;
            if let Some(isin) = isin {
                isin_to_instr.insert(isin, seeded.clone());
            }
            sym_to_instr.insert(tradingsymbol, seeded);
        }
    }
    let mut index_instrs: IndexMap<&str, Seeded> = IndexMap::new();
    for (tradingsymbol, name, ohlc_key) in INDICES {
        let seeded = upsert_instrument(conn, None, tradingsymbol, "NSE", "INDEX", name).await?;
        index_instrs.insert(ohlc_key, seeded);
    }
    tracing::info!(
        "[demo]   instruments: {}",
        sym_to_instr.len() + index_instrs.len()
    );

    // 2. Trades
    let batch_id = uuid::Uuid::new_v4().to_string();
    let mut trades_by_sym: HashMap<Option<String>, Vec<SeedTrade>> = HashMap::new();
    let mut schedule: Vec<(&Seeded, &str, &'static str, f64, f64, &str)> = Vec::new();
    for (sym, d, trade_type, qty, price) in STOCK_TRADES {
        schedule.push((&sym_to_instr[sym], d, trade_type, qty, price, "EQ"));
    }
    for (isin, d, qty, price) in MF_TRADES {
        schedule.push((&isin_to_instr[isin], d, "BUY", qty, price, "MF"));
    }
    for (isin, d, qty, price) in ETF_TRADES {
        schedule.push((&isin_to_instr[isin], d, "BUY", qty, price, "ETF"));
    }
    for (sym, d, qty, price) in BOND_TRADES {
        schedule.push((&sym_to_instr[sym], d, "BUY", qty, price, "BOND"));
    }
    for (instr, d, trade_type, qty, price, segment) in schedule {
        sqlx::query(
            "INSERT INTO trades (instrument_id, trade_date, trade_type, quantity, price, amount, \
             brokerage, exchange, segment, source, import_batch_id, created_at) \
             VALUES ($1, $2, $3, $4::numeric, $5::numeric, $6::numeric, $7::numeric, $8, $9, \
             'CSV_IMPORT', $10, $11)",
        )
        .bind(instr.id)
        .bind(iso(d)?)
        .bind(trade_type)
        .bind(exact_decimal(qty))
        .bind(exact_decimal(price))
        .bind(exact_decimal(py_round(qty * price, 2)))
        .bind(exact_decimal(0.0))
        .bind(&instr.exchange)
        .bind(segment)
        .bind(&batch_id)
        .bind(now_ist())
        .execute(&mut *conn)
        .await?;
        trades_by_sym
            .entry(instr.tradingsymbol.clone())
            .or_default()
            .push((trade_type, qty, price));
    }
    tracing::info!(
        "[demo]   trades: {}",
        trades_by_sym.values().map(Vec::len).sum::<usize>()
    );

    // 3. Holdings, computed from the trades
    let ltp_at = now_ist();
    for (key, ltp, is_isin) in HOLDING_DEFS {
        let instr = if is_isin {
            &isin_to_instr[key]
        } else {
            &sym_to_instr[key]
        };
        let lookup = if is_isin {
            Some(key.to_string())
        } else {
            instr.tradingsymbol.clone()
        };
        let trades = trades_by_sym.get(&lookup).map_or(&[][..], Vec::as_slice);
        let (net_qty, total_cost) = position(trades);
        if net_qty <= 0.0 {
            continue;
        }
        let avg = total_cost / net_qty;
        if exists(conn, "holdings", "instrument_id", instr.id).await? {
            continue;
        }
        sqlx::query(
            "INSERT INTO holdings (instrument_id, quantity, average_price, total_cost, last_price, \
             last_price_at, unrealised_pnl, kite_synced, updated_at) \
             VALUES ($1, $2::numeric, $3::numeric, $4::numeric, $5::numeric, $6, $7::numeric, \
             false, $8)",
        )
        .bind(instr.id)
        .bind(exact_decimal(py_round(net_qty, 6)))
        .bind(exact_decimal(py_round(avg, 4)))
        .bind(exact_decimal(py_round(total_cost, 2)))
        .bind(exact_decimal(ltp))
        .bind(ltp_at)
        .bind(exact_decimal(py_round((ltp - avg) * net_qty, 2)))
        .bind(now_ist())
        .execute(&mut *conn)
        .await?;
    }
    tracing::info!("[demo]   holdings: done");

    // 4. Price history: stocks, the bond, then the indices
    let mut ohlc_map: Vec<(&str, &Seeded)> = PRICE_SYMBOLS
        .iter()
        .map(|sym| (*sym, &sym_to_instr[sym]))
        .collect();
    ohlc_map.extend(index_instrs.iter().map(|(key, instr)| (*key, instr)));
    let mut ph_count = 0;
    for (symbol, instr) in ohlc_map {
        let rows = load_rows(&data_dir.join("ohlc").join(format!("{symbol}.json"))).await?;
        if rows.is_empty() {
            continue;
        }
        let mut parsed = Vec::new();
        for row in &rows {
            parsed.push(fixture_row(row, &["open", "high", "low"], "close")?);
        }
        let mut query = QueryBuilder::<Postgres>::new(
            "INSERT INTO price_history (instrument_id, price_date, open, high, low, close, \
             created_at) ",
        );
        query.push_values(parsed, |mut values, (date, numbers)| {
            values.push_bind(instr.id).push_bind(date);
            for number in numbers {
                values.push_bind(number).push_unseparated("::numeric");
            }
            values.push_bind(now_ist());
        });
        query.push(" ON CONFLICT ON CONSTRAINT uq_price_history_instr_date DO NOTHING");
        query.build().execute(&mut *conn).await?;
        ph_count += rows.len();
    }
    tracing::info!("[demo]   price_history rows: {ph_count}");

    // 5. NAV history: MFs and ETFs
    let mut nh_count = 0;
    for isin in NAV_ISINS {
        let instr = &isin_to_instr[isin];
        let rows = load_rows(&data_dir.join("nav").join(format!("{isin}.json"))).await?;
        if rows.is_empty() {
            continue;
        }
        let mut parsed = Vec::new();
        for row in &rows {
            parsed.push(fixture_row(row, &[], "nav")?);
        }
        let mut query = QueryBuilder::<Postgres>::new(
            "INSERT INTO nav_history (instrument_id, nav_date, nav, created_at) ",
        );
        query.push_values(parsed, |mut values, (date, numbers)| {
            values.push_bind(instr.id).push_bind(date);
            for number in numbers {
                values.push_bind(number).push_unseparated("::numeric");
            }
            values.push_bind(now_ist());
        });
        query.push(" ON CONFLICT ON CONSTRAINT uq_nav_history_instr_date DO NOTHING");
        query.build().execute(&mut *conn).await?;
        nh_count += rows.len();
    }
    tracing::info!("[demo]   nav_history rows: {nh_count}");

    // 6. MF scheme breakdown
    let mut bd_count = 0;
    for (scheme_isin, rows) in MF_BREAKDOWN {
        for &(name, holding_type, pct, category, holding_isin) in rows {
            let [macro_sector, sector, industry, basic_industry] = demo_levels(holding_isin);
            sqlx::query(
                "INSERT INTO mf_scheme_breakdown (scheme_isin, name, holding_type, holdings_pct, \
                 category, isin, macro_sector, sector, industry, basic_industry, updated_at) \
                 VALUES ($1, $2, $3, $4::numeric, $5, $6, $7, $8, $9, $10, $11)",
            )
            .bind(scheme_isin)
            .bind(name)
            .bind(holding_type)
            .bind(exact_decimal(pct))
            .bind(category)
            .bind(holding_isin)
            .bind(macro_sector)
            .bind(sector)
            .bind(industry)
            .bind(basic_industry)
            .bind(now_ist())
            .execute(&mut *conn)
            .await?;
            bd_count += 1;
        }
    }
    tracing::info!("[demo]   mf_scheme_breakdown rows: {bd_count}");

    // 7. AMFI market cap
    let mut amc_count = 0;
    for (company, isin, ticker, cap) in AMFI_ROWS {
        if exists(conn, "amfi_market_cap", "isin", isin).await? {
            continue;
        }
        let [macro_sector, sector, industry, basic_industry] = demo_levels(Some(isin));
        sqlx::query(
            "INSERT INTO amfi_market_cap (company_name, isin, nse_symbol, primary_ticker, \
             exchanges, categorization, macro_sector, sector, industry, basic_industry, \
             name_normalized, updated_at) \
             VALUES ($1, $2, $3, $3, 'NSE', $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(company)
        .bind(isin)
        .bind(ticker)
        .bind(cap)
        .bind(macro_sector)
        .bind(sector)
        .bind(industry)
        .bind(basic_industry)
        .bind(norm_name(company))
        .bind(now_ist())
        .execute(&mut *conn)
        .await?;
        amc_count += 1;
    }

    // 7b. NSE industry classification, one row per ISIN of DEMO_NSE_LEVELS
    let mut nse_count = 0;
    for (isin, symbol, [macro_sector, sector, industry, basic_industry]) in DEMO_NSE_LEVELS {
        let now = now_ist();
        sqlx::query(
            "INSERT INTO nse_industry_classification (isin, symbol, series, macro_sector, sector, \
             industry, basic_industry, status, first_seen_at, updated_at) \
             VALUES ($1, $2, 'EQ', $3, $4, $5, $6, $7, $8, $9) ON CONFLICT (isin) DO NOTHING",
        )
        .bind(isin)
        .bind(symbol)
        .bind(macro_sector)
        .bind(sector)
        .bind(industry)
        .bind(basic_industry)
        .bind(STATUS_CLASSIFIED)
        .bind(now)
        .bind(now)
        .execute(&mut *conn)
        .await?;
        nse_count += 1;
    }
    tracing::info!("[demo]   nse_industry_classification rows: {nse_count}");
    tracing::info!("[demo]   amfi_market_cap rows: {amc_count}");

    // 8. Allocation targets (alloc_mode takes the column default, 'anchored')
    for (category, pct) in CATEGORY_TARGETS {
        if !exists(conn, "allocation_targets", "category", category).await? {
            sqlx::query(
                "INSERT INTO allocation_targets (category, target_pct) VALUES ($1, $2::numeric)",
            )
            .bind(category)
            .bind(exact_decimal(pct))
            .execute(&mut *conn)
            .await?;
        }
    }
    for (asset_class, pct) in ASSET_CLASS_TARGETS {
        if !exists(conn, "asset_class_targets", "asset_class", asset_class).await? {
            sqlx::query(
                "INSERT INTO asset_class_targets (asset_class, target_pct) \
                 VALUES ($1, $2::numeric)",
            )
            .bind(asset_class)
            .bind(exact_decimal(pct))
            .execute(&mut *conn)
            .await?;
        }
    }
    tracing::info!("[demo]   allocation targets: done");

    // 9. Manual assets
    let date =
        |ymd: Option<(i32, u32, u32)>| ymd.and_then(|(y, m, d)| NaiveDate::from_ymd_opt(y, m, d));
    for (asset_type, label, principal, rate, start, maturity, current, emergency) in MANUAL_ASSETS {
        let now = now_ist();
        sqlx::query(
            "INSERT INTO manual_assets (asset_type, label, principal, interest_rate, start_date, \
             maturity_date, current_value, is_emergency_fund, created_at, updated_at) \
             VALUES ($1, $2, $3::numeric, $4::numeric, $5, $6, $7::numeric, $8, $9, $10)",
        )
        .bind(asset_type)
        .bind(label)
        .bind(principal.map(exact_decimal))
        .bind(rate.map(exact_decimal))
        .bind(date(start))
        .bind(date(maturity))
        .bind(current.map(exact_decimal))
        .bind(emergency)
        .bind(now)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }
    tracing::info!("[demo]   manual assets: done");

    // 10. USDINR rate in app_config
    let fetched_at = format!("{}+00:00", iso_datetime(Utc::now().naive_utc()));
    let usdinr = dumps(&json!({"rate": 85.50, "source": "demo", "fetched_at": fetched_at}));
    upsert_config(conn, "usdinr_rate", &usdinr).await?;
    tracing::info!("[demo]   usdinr rate: 85.50");

    // 11. CSV import log
    let second_batch = uuid::Uuid::new_v4().to_string();
    for (batch, filename, count) in [
        (&batch_id, "kite_tradebook_2024_2025.csv", 62),
        (&second_batch, "kite_tradebook_2023_2024.csv", 28),
    ] {
        sqlx::query(
            "INSERT INTO csv_import_log (batch_id, filename, imported_at, row_count, \
             success_count, error_count) VALUES ($1, $2, $3, $4, $4, 0)",
        )
        .bind(batch)
        .bind(filename)
        .bind(now_ist())
        .bind(count)
        .execute(&mut *conn)
        .await?;
    }
    tracing::info!("[demo]   import log: done");

    // 12. NAV-tracked MFs and ETFs
    for isin in NAV_ISINS {
        let instrument_id = isin_to_instr[isin].id;
        if !exists(
            conn,
            "nav_tracked_instruments",
            "instrument_id",
            instrument_id,
        )
        .await?
        {
            sqlx::query(
                "INSERT INTO nav_tracked_instruments (instrument_id, created_at) VALUES ($1, $2)",
            )
            .bind(instrument_id)
            .bind(now_ist())
            .execute(&mut *conn)
            .await?;
        }
    }
    tracing::info!("[demo]   nav tracked instruments: done");

    // 13. One acknowledged policy trigger
    if !exists(conn, "policy_trigger_state", "key", "sp500_inflows_fy27").await? {
        let now = now_ist();
        sqlx::query(
            "INSERT INTO policy_trigger_state (key, value_bool, acknowledged_at, updated_at) \
             VALUES ('sp500_inflows_fy27', true, $1, $2)",
        )
        .bind(now)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }

    // 14. demo_seeded flag
    upsert_config(conn, "demo_seeded", &dumps(&json!("true"))).await?;
    tracing::info!("[demo] Seed complete.");
    Ok(())
}

async fn upsert_config(conn: &mut PgConnection, key: &str, value_json: &str) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO app_config (key, value_json) VALUES ($1, $2) \
         ON CONFLICT (key) DO UPDATE SET value_json = excluded.value_json",
    )
    .bind(key)
    .bind(value_json)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// `POST /api/v1/demo/reset`: every table but `app_config` emptied, then every `app_config` row
/// but `kite_config`, committed; then the seed in a second transaction.
pub async fn reset_demo(pool: &PgPool, data_dir: &Path) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    for table in RESET_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")))
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM app_config WHERE key != 'kite_config'")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut tx = pool.begin().await?;
    seed_demo_data(&mut tx, data_dir).await?;
    tx.commit().await?;
    Ok(())
}

/// The startup step of `app/main.py`'s lifespan: seed unless `demo_seeded` holds a value.
pub async fn seed_if_unseeded(pool: &PgPool, data_dir: &Path) -> AppResult<()> {
    let flag: Option<(Option<String>,)> =
        sqlx::query_as("SELECT value_json FROM app_config WHERE key = 'demo_seeded'")
            .fetch_optional(pool)
            .await?;
    if flag.and_then(|(value,)| value).is_some() {
        tracing::info!("[demo] Already seeded — skipping.");
        return Ok(());
    }
    tracing::info!("[demo] demo_seeded flag not set — running seed...");
    let mut tx = pool.begin().await?;
    seed_demo_data(&mut tx, data_dir).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_company_names_like_python() {
        let expected = [
            "reliance industries",
            "hdfc bank",
            "infosys",
            "icici bank",
            "tata consultancy services",
            "bharti airtel",
            "kotak mahindra bank",
            "axis bank",
            "larsen toubro",
            "hindustan unilever",
            "sun pharmaceutical industries",
            "titan company",
            "bajaj finance",
            "wipro",
            "ntpc",
            "persistent systems",
            "central depository services",
            "coforge",
            "mphasis",
            "voltas",
            "sundaram finance",
            "tata elxsi",
        ];
        for ((company, ..), want) in AMFI_ROWS.iter().zip(expected) {
            assert_eq!(norm_name(company), want, "{company}");
        }
        assert_eq!(norm_name("Acme Co. Pvt Ltd."), "acme");
        assert_eq!(norm_name("Coal India"), "coal india");
    }

    #[test]
    fn levels_come_from_the_demo_table() {
        assert_eq!(
            demo_levels(Some("INE733E01010")),
            [
                Some("Utilities"),
                Some("Power"),
                Some("Power"),
                Some("Power Generation")
            ]
        );
        assert_eq!(demo_levels(None), [None; 4]);
        assert_eq!(demo_levels(Some("US0378331005")), [None; 4]);
    }

    #[test]
    fn a_sell_divides_the_cost_by_the_quantity_left() {
        let hdfc = [
            ("BUY", 15.0, 1540.0),
            ("BUY", 10.0, 1610.0),
            ("BUY", 5.0, 1680.0),
            ("SELL", 5.0, 1730.0),
        ];
        assert_eq!(position(&hdfc), (25.0, 38080.0));
        assert_eq!(
            position(&[("BUY", 2.0, 10.0), ("SELL", 2.0, 11.0)]),
            (0.0, 20.0)
        );
        assert_eq!(position(&[]), (0.0, 0.0));
    }

    #[test]
    fn the_reset_list_covers_every_table_but_app_config() {
        assert_eq!(RESET_TABLES.len(), 21);
        assert!(!RESET_TABLES.contains(&"app_config"));
        let trades = RESET_TABLES.iter().position(|t| *t == "trades");
        let instruments = RESET_TABLES.iter().position(|t| *t == "instruments");
        assert!(trades < instruments);
    }
}
