//! `app/services/mf_ingest.py`: AMFI's market-cap list (`amfi_market_cap` and
//! `company_master.csv`), the OpenFin disclosure ingest into `mf_scheme_breakdown`, and the
//! company-name normalisation and AMFI lookups that classify every equity holding.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use calamine::{Data, Reader, Xlsx, open_workbook};
use chrono::{Datelike, NaiveDate};
use indexmap::IndexMap;
use regex::{Captures, Regex};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgConnection;

use crate::config::Config;
use crate::db::Session;
use crate::error::{AppError, AppResult};
use crate::models::instrument::Instrument;
use crate::models::mf_breakdown::{
    AMFI_MARKET_CAP_COLUMNS, AmfiMarketCap, EQUITY_SECTOR_OVERRIDE_COLUMNS, EquityCategoryOverride,
    EquitySectorOverride,
};
use crate::num::{exact_decimal, float_repr, py_round, py_sum};
use crate::progress::Progress;
use crate::pycsv::{self, Dialect, decode_latin1, decode_utf8_sig, dict_value, str_repr};
use crate::pyjson::{dumps, no_attribute, py_get, py_iter, py_repr, py_str};
use crate::services::amfi_nav::{self, py_strip};
use crate::services::kite_client::{py_float_value, raise_for_status, truthy, type_name};
use crate::services::mfapi_nav::{py_date_fromisoformat, resolve_scheme_codes};
use crate::services::nse_industry::{
    BASIC_INDUSTRY, INDUSTRY, Levels, MACRO_SECTOR, SECTOR, load_classification_lookup,
};
use crate::services::seqmatch;
use crate::time::{iso_date, iso_datetime, now_ist, today};

pub const MF_BREAKDOWN_CHECK_KEY: &str = "mf_breakdown_last_check";
pub const UNCLASSIFIED_EQUITY: &str = "Unclassified Equity";
pub const EQUITY_FOREIGN: &str = "Equity - Foreign";

/// `ETF_CAP_OVERRIDE`: the cap category of an index ETF's holdings that AMFI does not know.
pub const ETF_CAP_OVERRIDE: [(&str, &str); 4] = [
    ("INF204KB14I2", "Large Cap"),
    ("INF732E01045", "Large Cap"),
    ("INF769K01IC9", "Mid Cap"),
    ("INF0R8F01141", "Small Cap"),
];
/// `FOREIGN_FUND_ISINS`: funds whose equity holdings are all foreign.
pub const FOREIGN_FUND_ISINS: [&str; 1] = ["INF247L01AP3"];
/// `FOREIGN_COMPANY_SUBSTRINGS`: lowercase name fragments that are always foreign equity.
pub const FOREIGN_COMPANY_SUBSTRINGS: [&str; 5] =
    ["alphabet", "amazon", "apple", "meta platforms", "microsoft"];
/// `COMMODITY_ETF_CATEGORY`, in Python's order: commodity ETFs mapped to one category.
pub const COMMODITY_ETF_CATEGORY: [(&str, &str); 3] = [
    ("INF109KC1Y56", "Silver"),
    ("INF204KB17I5", "Gold"),
    ("INF0R8F01042", "Gold"),
];
/// `_SGB_RE`: Sovereign Gold Bond tradingsymbols (`re.match`, so anchored at the start).
pub static SGB_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^SGB").unwrap());

/// `dict.get` on one of the `(key, value)` tables above.
pub fn lookup(table: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// Python's `\s` in a `str` pattern also matches `\x1c`–`\x1f`; Rust's does not.
macro_rules! ws {
    () => {
        r"[\s\x1c-\x1f]"
    };
}

static BRACKET_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\[(].*?[\])]").unwrap());
/// `_GLUED_DOT = \.(?=[a-z])`, without the lookahead: the letter is captured and put back.
static GLUED_DOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.([a-z])").unwrap());
/// `_ABBREV_MAP`: `\bltd\.?(?=\W|$)` and friends. The lookahead becomes a consumed `(\W|$)`
/// that the replacement puts back; the dot branch is tried first, as Python's backtracking does.
static ABBREV_MAP: LazyLock<[(Regex, &str); 4]> = LazyLock::new(|| {
    let abbrev = |stem: &str| Regex::new(&format!(r"(?i)\b{stem}(?:\.(\W|$)|(\W|$))")).unwrap();
    [
        (abbrev("ltd"), "limited"),
        (abbrev("corpn?"), "corporation"),
        (abbrev("pvt"), "private"),
        (abbrev("co"), "company"),
    ]
});
static SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(limited|limted|company|corporation|ordinary",
        ws!(),
        r"+shares|private)\b"
    ))
    .unwrap()
});
static TRAILING_JUNK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\s\x1c-\x1f.*\-]+$").unwrap());
static SHARE_VARIANT_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        ws!(),
        r"*(?:-",
        ws!(),
        r"*rights(?:",
        ws!(),
        r"+entitlements?)?|-?",
        ws!(),
        r"*\bpartly",
        ws!(),
        r"+paid(?:",
        ws!(),
        r"+up)?)$"
    ))
    .unwrap()
});
static POST_SUFFIX_LETTER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(concat!(r"\blimited", ws!(), r"+[a-z]$")).unwrap());
static MULTI_SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!(ws!(), "+")).unwrap());
static EDGE_MARKER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:",
        ws!(),
        r"*(?:\^\^|\*\*))+|(?:(?:\^\^|\*\*)",
        ws!(),
        r"*)+$"
    ))
    .unwrap()
});
static DISPLAY_SUFFIX_LETTER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(concat!(r"(?i)\b(ltd|limited)\b\.?", ws!(), r"+[a-z]$")).unwrap());
const NAME_ALIASES: [(&str, &str); 3] = [
    ("m.r.f.", "mrf"),
    ("m r f", "mrf"),
    ("dixon technologies india", "dixon technologies"),
];

/// `clean_instrument_name`: drops `^^` / `**` footnote markers at either end and a stray
/// share-class letter after the `Ltd` suffix ("HEG Graphite Ltd. A" → "HEG Graphite Ltd").
pub fn clean_instrument_name(name: &str) -> String {
    let stripped = EDGE_MARKER_RE.replace_all(name, "");
    DISPLAY_SUFFIX_LETTER_RE
        .replace_all(py_strip(&stripped), "$1")
        .into_owned()
}

/// `normalize_company_name`: the lowercase, suffix-free key every AMFI lookup uses.
pub fn normalize_company_name(name: &str) -> String {
    let mut s = py_strip(&name.to_lowercase()).to_string();
    s = BRACKET_RE.replace_all(&s, "").into_owned();
    s = GLUED_DOT.replace_all(&s, ". $1").into_owned();
    for (pattern, expansion) in ABBREV_MAP.iter() {
        s = pattern
            .replace_all(&s, |caps: &Captures| {
                let kept = caps.get(1).or(caps.get(2)).map_or("", |m| m.as_str());
                format!("{expansion}{kept}")
            })
            .into_owned();
    }
    s = POST_SUFFIX_LETTER_RE
        .replace_all(&s, "limited")
        .into_owned();
    s = SUFFIX_RE.replace_all(&s, "").into_owned();
    s = s.replace(['(', ')', '.'], " ");
    s = SHARE_VARIANT_SUFFIX_RE
        .replace_all(py_strip(&s), "")
        .into_owned();
    s = TRAILING_JUNK.replace_all(&s, "").into_owned();
    s = py_strip(&MULTI_SPACE.replace_all(&s, " ")).to_string();
    for (alias, canonical) in NAME_ALIASES {
        s = s.replace(alias, canonical);
    }
    s
}

/// Python's `a or b` for optional text: `b` when `a` is missing or empty.
pub fn or_text(a: Option<String>, b: Option<String>) -> Option<String> {
    match a {
        Some(text) if !text.is_empty() => Some(text),
        _ => b,
    }
}

/// `level_override_map`: `{name_normalized: levels}` of the manual taxonomy overrides.
pub fn level_override_map(rows: &[EquitySectorOverride]) -> HashMap<String, Levels> {
    rows.iter()
        .map(|o| (o.name_normalized.clone(), o.levels()))
        .collect()
}

pub async fn load_sector_overrides(
    conn: &mut PgConnection,
) -> AppResult<Vec<EquitySectorOverride>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {EQUITY_SECTOR_OVERRIDE_COLUMNS} FROM equity_sector_override"
    )))
    .fetch_all(conn)
    .await?)
}

/// `load_level_overrides`.
pub async fn load_level_overrides(conn: &mut PgConnection) -> AppResult<HashMap<String, Levels>> {
    Ok(level_override_map(&load_sector_overrides(conn).await?))
}

async fn load_amfi_rows(conn: &mut PgConnection) -> AppResult<Vec<AmfiMarketCap>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {AMFI_MARKET_CAP_COLUMNS} FROM amfi_market_cap"
    )))
    .fetch_all(conn)
    .await?)
}

async fn load_category_overrides(conn: &mut PgConnection) -> AppResult<HashMap<String, String>> {
    let rows: Vec<EquityCategoryOverride> = sqlx::query_as(
        "SELECT equity_category_override.name_normalized, equity_category_override.category \
         FROM equity_category_override",
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|o| (o.name_normalized, o.category))
        .collect())
}

/// `load_amfi_lookups`: the lookups exactly as an ingest builds them.
pub async fn load_amfi_lookups(conn: &mut PgConnection) -> AppResult<AmfiLookups> {
    let amfi = load_amfi_rows(conn).await?;
    let overrides = load_category_overrides(conn).await?;
    let level_overrides = load_level_overrides(conn).await?;
    Ok(AmfiLookups::new(&amfi, overrides, level_overrides))
}

/// `_AmfiLookups`: the AMFI-derived tables that classify equity holdings, built once per run.
/// The two name maps keep Python's dict order (first insertion fixes the position, later rows
/// overwrite the value), because the fuzzy match keeps the first best ratio.
#[derive(Debug, Default)]
pub struct AmfiLookups {
    pub alias_to_isin: HashMap<String, String>,
    pub name_to_isin: HashMap<String, String>,
    pub isin_to_mcap: HashMap<String, String>,
    pub isin_to_sector: HashMap<String, String>,
    /// Macro sector, industry and basic industry per ISIN (the sector slot is unused).
    pub isin_to_levels: HashMap<String, Levels>,
    pub amfi_by_name: IndexMap<String, String>,
    pub amfi_name_sector: IndexMap<String, String>,
    pub overrides: HashMap<String, String>,
    pub level_overrides: HashMap<String, Levels>,
}

fn non_empty(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|t| !t.is_empty())
}

impl AmfiLookups {
    pub fn new(
        amfi: &[AmfiMarketCap],
        overrides: HashMap<String, String>,
        level_overrides: HashMap<String, Levels>,
    ) -> Self {
        let mut lookups = Self {
            overrides,
            level_overrides,
            ..Self::default()
        };
        for a in amfi {
            let norm = a.name_normalized.clone().unwrap_or_default();
            lookups
                .amfi_by_name
                .insert(norm.clone(), a.categorization.clone());
            if let Some(sector) = non_empty(&a.sector) {
                lookups
                    .amfi_name_sector
                    .insert(norm.clone(), sector.to_string());
            }
            let Some(isin) = non_empty(&a.isin) else {
                continue;
            };
            lookups
                .isin_to_mcap
                .insert(isin.to_string(), a.categorization.clone());
            lookups.name_to_isin.insert(norm, isin.to_string());
            if let Some(sector) = non_empty(&a.sector) {
                lookups
                    .isin_to_sector
                    .insert(isin.to_string(), sector.to_string());
            }
            let mut levels: Levels = Default::default();
            levels[MACRO_SECTOR] = a.macro_sector.clone();
            levels[INDUSTRY] = a.industry.clone();
            levels[BASIC_INDUSTRY] = a.basic_industry.clone();
            lookups.isin_to_levels.insert(isin.to_string(), levels);
            if let Some(aliases) = non_empty(&a.aliases) {
                for alias in aliases.split('|') {
                    let alias_norm = normalize_company_name(py_strip(alias));
                    if !alias_norm.is_empty() {
                        lookups.alias_to_isin.insert(alias_norm, isin.to_string());
                    }
                }
            }
        }
        lookups
    }

    /// The ISIN that the alias table, then the name table, gives a normalised name.
    fn isin_by_name(&self, norm: &str) -> [Option<&String>; 2] {
        [self.alias_to_isin.get(norm), self.name_to_isin.get(norm)]
    }

    /// `_resolve_equity_category`.
    fn resolve_equity_category(&self, name: &str) -> String {
        let norm = normalize_company_name(name);
        for isin in self.isin_by_name(&norm).into_iter().flatten() {
            if let Some(cap) = self.isin_to_mcap.get(isin).filter(|_| !isin.is_empty()) {
                return cap.clone();
            }
        }
        if let Some(cat) = self.amfi_by_name.get(&norm).filter(|c| !c.is_empty()) {
            return cat.clone();
        }
        match best_match(&norm, &self.amfi_by_name, FUZZY_MIN_RATIO) {
            Some(cat) if !cat.is_empty() => cat.clone(),
            _ => UNCLASSIFIED_EQUITY.to_string(),
        }
    }

    /// `_resolve_equity_sector`.
    fn resolve_equity_sector(&self, name: &str) -> Option<String> {
        let norm = normalize_company_name(name);
        for isin in self.isin_by_name(&norm).into_iter().flatten() {
            if let Some(sector) = self.isin_to_sector.get(isin).filter(|_| !isin.is_empty()) {
                return Some(sector.clone());
            }
        }
        if let Some(sector) = self.amfi_name_sector.get(&norm).filter(|s| !s.is_empty()) {
            return Some(sector.clone());
        }
        best_match(&norm, &self.amfi_name_sector, FUZZY_MIN_RATIO).cloned()
    }

    /// `classify_equity`: the holding's market-cap category.
    pub fn classify_equity(
        &self,
        name: &str,
        holding_isin: Option<&str>,
        fund_isin: &str,
    ) -> String {
        let holding_isin = holding_isin.filter(|i| !i.is_empty());
        if holding_isin.is_some_and(|i| !i.starts_with("IN"))
            || FOREIGN_FUND_ISINS.contains(&fund_isin)
        {
            return EQUITY_FOREIGN.to_string();
        }
        let name_lower = name.to_lowercase();
        if FOREIGN_COMPANY_SUBSTRINGS
            .iter()
            .any(|s| name_lower.contains(s))
        {
            return EQUITY_FOREIGN.to_string();
        }
        if let Some(isin) = holding_isin {
            if let Some(category) = lookup(&COMMODITY_ETF_CATEGORY, isin) {
                return category.to_string();
            }
            if let Some(cap) = self.isin_to_mcap.get(isin) {
                return cap.clone();
            }
        }
        let category = self.resolve_equity_category(name);
        if category != UNCLASSIFIED_EQUITY {
            return category;
        }
        self.overrides
            .get(&normalize_company_name(name))
            .filter(|c| !c.is_empty())
            .cloned()
            .or_else(|| lookup(&ETF_CAP_OVERRIDE, holding_isin.unwrap_or("")).map(str::to_string))
            .unwrap_or_else(|| UNCLASSIFIED_EQUITY.to_string())
    }

    /// `resolve_sector`.
    pub fn resolve_sector(&self, name: &str, holding_isin: Option<&str>) -> Option<String> {
        if let Some(sector) = holding_isin
            .filter(|i| !i.is_empty())
            .and_then(|i| self.isin_to_sector.get(i))
        {
            return Some(sector.clone());
        }
        self.resolve_equity_sector(name).or_else(|| {
            self.level_overrides
                .get(&normalize_company_name(name))
                .and_then(|levels| levels[SECTOR].clone())
        })
    }

    /// `auto_level`: what the automatic pipeline resolves for a level from the name alone.
    pub fn auto_level(&self, name: &str, level: usize) -> Option<String> {
        if level == SECTOR {
            return self.resolve_equity_sector(name);
        }
        let norm = normalize_company_name(name);
        let isin = self
            .alias_to_isin
            .get(&norm)
            .filter(|i| !i.is_empty())
            .or_else(|| self.name_to_isin.get(&norm));
        self.isin_to_levels
            .get(isin.map_or("", String::as_str))
            .and_then(|levels| levels[level].clone())
    }

    /// `resolve_levels`: automatic resolution at every level, the manual override filling what
    /// is left.
    pub fn resolve_levels(&self, name: &str, holding_isin: Option<&str>) -> Levels {
        let entry = self.isin_to_levels.get(holding_isin.unwrap_or(""));
        let manual = self.level_overrides.get(&normalize_company_name(name));
        let mut out: Levels = Default::default();
        for (level, slot) in out.iter_mut().enumerate() {
            let value = if level == SECTOR {
                self.resolve_sector(name, holding_isin)
            } else {
                or_text(
                    entry.and_then(|levels| levels[level].clone()),
                    self.auto_level(name, level),
                )
            };
            *slot = or_text(value, manual.and_then(|levels| levels[level].clone()));
        }
        out
    }
}

const FUZZY_MIN_RATIO: f64 = 0.85;

/// The value of the first entry, in map order, with the highest `SequenceMatcher` ratio, if that
/// ratio is at least `min_ratio`. A candidate whose cheap upper bound cannot win is not scored.
fn best_match<'a>(
    norm: &str,
    names: &'a IndexMap<String, String>,
    min_ratio: f64,
) -> Option<&'a String> {
    let bounds = seqmatch::UpperBounds::new(norm);
    let mut best: Option<(f64, &String)> = None;
    for (candidate, value) in names {
        let best_ratio = best.map(|(r, _)| r);
        if !can_win(bounds.real_quick_ratio(candidate), min_ratio, best_ratio)
            || !can_win(bounds.quick_ratio(candidate), min_ratio, best_ratio)
        {
            continue;
        }
        let ratio = seqmatch::ratio(norm, candidate);
        if can_win(ratio, min_ratio, best_ratio) {
            best = Some((ratio, value));
        }
    }
    best.map(|(_, value)| value)
}

/// A score reaches the threshold and beats the best so far (ties keep the earlier entry).
fn can_win(score: f64, min_ratio: f64, best: Option<f64>) -> bool {
    score >= min_ratio && best.is_none_or(|b| score > b)
}

static MF_DEBT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(liquid|money",
        ws!(),
        r"+market|savings",
        ws!(),
        r"+fund|low",
        ws!(),
        r"+duration)\b"
    ))
    .unwrap()
});
static REIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)\b(reit|real",
        ws!(),
        r"+estate",
        ws!(),
        r"+trust)\b"
    ))
    .unwrap()
});
/// `_ARBITRAGE_RE`.
pub static ARBITRAGE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\barbitrage\b").unwrap());

/// `_MV_MULTIPLIERS`: OpenFin's `market_value_unit` to rupees.
pub const MV_MULTIPLIERS: [(&str, f64); 3] = [
    ("INR_LAKH", 100_000.0),
    ("INR_CRORE", 10_000_000.0),
    ("INR", 1.0),
];

/// `_MV_MULTIPLIERS.get(unit)`.
pub fn mv_multiplier(unit: &Value) -> Option<f64> {
    let unit = unit.as_str()?;
    MV_MULTIPLIERS
        .iter()
        .find(|(name, _)| *name == unit)
        .map(|(_, m)| *m)
}

/// One `mf_scheme_breakdown`-shaped row of `_map_scheme_holdings` (before `holdings_pct`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MappedRow {
    pub name: String,
    pub holding_type: String,
    pub category: String,
    pub isin: Option<String>,
    pub macro_sector: Option<String>,
    pub sector: Option<String>,
    pub industry: Option<String>,
    pub basic_industry: Option<String>,
    pub market_value: f64,
    pub quantity: Value,
}

impl MappedRow {
    fn new(
        name: &str,
        holding_type: &str,
        category: &str,
        isin: Option<&str>,
        levels: Levels,
        market_value: f64,
        quantity: Value,
    ) -> Self {
        let [macro_sector, sector, industry, basic_industry] = levels;
        Self {
            name: name.to_string(),
            holding_type: holding_type.to_string(),
            category: category.to_string(),
            isin: isin.map(str::to_string),
            macro_sector,
            sector,
            industry,
            basic_industry,
            market_value,
            quantity,
        }
    }

    pub fn levels(&self) -> Levels {
        [
            self.macro_sector.clone(),
            self.sector.clone(),
            self.industry.clone(),
            self.basic_industry.clone(),
        ]
    }
}

/// An equity that no AMFI lookup classified.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Unmatched {
    pub name: String,
    pub scheme_isin: String,
}

/// The same value at all four levels.
fn same_levels(value: Option<&str>) -> Levels {
    std::array::from_fn(|_| value.map(str::to_string))
}

/// Python's `str.capitalize()`.
fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first
            .to_uppercase()
            .chain(chars.flat_map(char::to_lowercase))
            .collect(),
        None => String::new(),
    }
}

/// `h[key]` of a holding: missing is Python's `KeyError` text.
fn item<'a>(h: &'a Value, key: &str) -> Result<&'a Value, String> {
    py_get(h, key)?.ok_or_else(|| format!("'{key}'"))
}

/// `h.get(key)` of a holding as text: `None` when missing or falsy; a non-string fails the way
/// Python's string methods on it would.
fn text_field(h: &Value, key: &str, method: &str) -> Result<Option<String>, String> {
    match py_get(h, key)? {
        Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        Some(v) if truthy(v) => Err(no_attribute(v, method)),
        _ => Ok(None),
    }
}

/// `h.get("isin")` of a holding: kept as given (an empty string included); a non-string ISIN
/// fails like Python's `startswith` on it.
fn isin_field(h: &Value) -> Result<Option<String>, String> {
    match py_get(h, "isin")? {
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(v) if truthy(v) => Err(no_attribute(v, "startswith")),
        _ => Ok(None),
    }
}

/// `h.get(key) or ""` of a holding, for a value Python passes to a regex: a non-string is
/// Python's `TypeError` text.
fn regex_text(h: &Value, key: &str) -> Result<String, String> {
    match py_get(h, key)? {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(v) if truthy(v) => Err(format!(
            "expected string or bytes-like object, got '{}'",
            type_name(v)
        )),
        _ => Ok(String::new()),
    }
}

/// `_classify_non_equity`: `(stored holding_type, category, sector)` for anything that is not an
/// equity or a derivative.
fn classify_non_equity(
    api_holding_type: &Value,
    section: &str,
    instrument_name: &str,
    holding_isin: Option<&str>,
    catalog_by_isin: &HashMap<String, Value>,
) -> Result<(String, &'static str, Option<&'static str>), String> {
    let api = api_holding_type.as_str();
    let sec_lower = py_strip(section).to_lowercase();
    let text = format!("{sec_lower} {instrument_name}").to_lowercase();
    if matches!(
        sec_lower.as_str(),
        "certificate of deposit" | "commercial paper" | "treasury bill"
    ) {
        return Ok((py_strip(section).to_string(), "Debt", Some("Fixed Income")));
    }
    if api == Some("cash") || sec_lower == "cash" {
        return Ok(("Cash".into(), "Cash", Some("Liquid / Money Market")));
    }
    if api == Some("fund_unit") || sec_lower == "mutual fund units" {
        let units = "Mutual Fund Units".to_string();
        let entry = holding_isin.and_then(|isin| catalog_by_isin.get(isin));
        let amfi_category = match entry.filter(|e| truthy(e)) {
            Some(entry) => text_field(entry, "category", "lower")?
                .unwrap_or_default()
                .to_lowercase(),
            None => String::new(),
        };
        if ["debt scheme", "liquid", "money market", "overnight"]
            .iter()
            .any(|k| amfi_category.contains(k))
        {
            return Ok((units, "Debt", Some("Liquid / Money Market")));
        }
        if amfi_category.contains("equity scheme") {
            return Ok((units, "Other", None));
        }
        if MF_DEBT_RE.is_match(instrument_name) {
            return Ok((units, "Debt", Some("Liquid / Money Market")));
        }
        return Ok((units, "Other", None));
    }
    if matches!(api, Some("commodity" | "other")) {
        if text.contains("gold") {
            return Ok(("Commodity".into(), "Gold", Some("Gold")));
        }
        if text.contains("silver") {
            return Ok(("Commodity".into(), "Silver", Some("Silver")));
        }
        return Ok(("Commodity".into(), "Other", None));
    }
    if matches!(api, Some("debt" | "money_market")) {
        return Ok(("Debt".into(), "Debt", Some("Fixed Income")));
    }
    match api_holding_type {
        Value::String(s) if s.is_empty() => Ok(("Other".into(), "Other", None)),
        Value::String(s) => Ok((capitalize(s), "Other", None)),
        other => Err(no_attribute(other, "capitalize")),
    }
}

/// `_map_scheme_holdings`: one fund's raw OpenFin holdings as breakdown rows (market values in
/// rupees) and the equities no lookup classified. In an arbitrage fund, each stock's long equity
/// and short futures (all expiries) on one ISIN are netted: the matched amount is the arbitrage
/// position, the rest unhedged stock or a naked short. Rows without a `market_value` are skipped.
/// An error is the Python exception text for a holding of the wrong shape.
pub fn map_scheme_holdings(
    fund_isin: &str,
    holdings: &Value,
    mv_multiplier: f64,
    catalog_by_isin: &HashMap<String, Value>,
    lookups: &AmfiLookups,
    is_arbitrage_fund: bool,
) -> Result<(Vec<MappedRow>, Vec<Unmatched>), String> {
    let mut rows = Vec::new();
    let mut unmatched = Vec::new();
    let mut plain = Vec::new();
    let mut equity_by_isin: IndexMap<String, Vec<Value>> = IndexMap::new();
    let mut deriv_by_isin: IndexMap<String, Vec<Value>> = IndexMap::new();

    for h in py_iter(holdings)? {
        if py_get(&h, "market_value")?.is_none_or(Value::is_null) {
            continue;
        }
        let holding_type = item(&h, "holding_type")?;
        let has_yield = py_get(&h, "instrument_yield")?.is_some_and(|v| !v.is_null());
        let isin = isin_field(&h)?.filter(|i| !i.is_empty());
        if holding_type == "equity" && has_yield {
            plain.push(h);
        } else if is_arbitrage_fund
            && holding_type == "equity"
            && let Some(isin) = isin.clone()
        {
            equity_by_isin.entry(isin).or_default().push(h);
        } else if is_arbitrage_fund
            && holding_type == "derivative"
            && py_get(&h, "section")? == Some(&Value::from("Futures"))
            && let Some(isin) = isin
        {
            deriv_by_isin.entry(isin).or_default().push(h);
        } else {
            plain.push(h);
        }
    }

    let mut isins: Vec<&String> = equity_by_isin.keys().collect();
    isins.extend(
        deriv_by_isin
            .keys()
            .filter(|i| !equity_by_isin.contains_key(*i)),
    );
    for isin in isins {
        let empty = Vec::new();
        let eq_rows = equity_by_isin.get(isin).unwrap_or(&empty);
        let de_rows = deriv_by_isin.get(isin).unwrap_or(&empty);
        let sum = |rows: &[Value]| -> Result<f64, String> {
            let values = rows
                .iter()
                .map(|r| py_float_value(item(r, "market_value")?))
                .collect::<Result<Vec<f64>, String>>()?;
            Ok(py_sum(values))
        };
        let long_mv = sum(eq_rows)? * mv_multiplier;
        let short_mv = -sum(de_rows)? * mv_multiplier;
        let first = eq_rows
            .first()
            .or(de_rows.first())
            .expect("an ISIN has rows");
        let name = match item(first, "instrument")? {
            Value::String(s) => clean_instrument_name(s),
            other => {
                return Err(format!(
                    "expected string or bytes-like object, got '{}'",
                    type_name(other)
                ));
            }
        };
        let matched = if short_mv < long_mv {
            short_mv
        } else {
            long_mv
        };
        let residual = (long_mv - short_mv).abs();
        if matched > 0.0 {
            rows.push(MappedRow::new(
                &name,
                "Arbitrage",
                "Equity - Arbitrage",
                Some(isin),
                lookups.resolve_levels(&name, Some(isin)),
                matched,
                Value::Null,
            ));
        }
        if residual > 1e-6 {
            let levels = lookups.resolve_levels(&name, Some(isin));
            if long_mv > short_mv {
                let category = lookups.classify_equity(&name, Some(isin), fund_isin);
                if category == UNCLASSIFIED_EQUITY {
                    unmatched.push(Unmatched {
                        name: name.clone(),
                        scheme_isin: fund_isin.to_string(),
                    });
                }
                rows.push(MappedRow::new(
                    &name,
                    "Equity",
                    &category,
                    Some(isin),
                    levels,
                    residual,
                    Value::Null,
                ));
            } else {
                rows.push(MappedRow::new(
                    &name,
                    "Derivative",
                    "Derivatives - Leveraged",
                    Some(isin),
                    levels,
                    -residual,
                    Value::Null,
                ));
            }
        }
    }

    for h in plain {
        let name = clean_instrument_name(&regex_text(&h, "instrument")?);
        if name.is_empty() {
            continue;
        }
        let market_value = py_float_value(item(&h, "market_value")?)? * mv_multiplier;
        let holding_isin = isin_field(&h)?;
        let holding_isin = holding_isin.as_deref();
        let section = regex_text(&h, "section")?;
        let holding_type = item(&h, "holding_type")?;
        let mislabeled_equity = (holding_type == "commodity" || holding_type == "other")
            && py_get(&h, "industry")?.is_some_and(|v| !v.is_null())
            && holding_isin.is_some_and(|i| i.starts_with("IN"));
        let equity = Value::from("equity");
        let api_type = if mislabeled_equity {
            &equity
        } else {
            holding_type
        };
        let has_yield = py_get(&h, "instrument_yield")?.is_some_and(|v| !v.is_null());
        let (stored_type, category, levels) = if api_type == "equity" && has_yield {
            (
                "Certificate of Deposit".to_string(),
                "Debt".to_string(),
                same_levels(Some("Fixed Income")),
            )
        } else if api_type == "equity" {
            if REIT_RE.is_match(&section) || REIT_RE.is_match(&name) {
                (
                    "Reits".to_string(),
                    "Real Estate Trust".to_string(),
                    same_levels(Some("Real Estate Trust")),
                )
            } else {
                let category = lookups.classify_equity(&name, holding_isin, fund_isin);
                if category == UNCLASSIFIED_EQUITY {
                    unmatched.push(Unmatched {
                        name: name.clone(),
                        scheme_isin: fund_isin.to_string(),
                    });
                }
                (
                    "Equity".to_string(),
                    category,
                    lookups.resolve_levels(&name, holding_isin),
                )
            }
        } else if api_type == "derivative" {
            (
                "Derivative".to_string(),
                "Derivatives - Leveraged".to_string(),
                lookups.resolve_levels(&name, holding_isin),
            )
        } else {
            let (stored, category, sector) =
                classify_non_equity(api_type, &section, &name, holding_isin, catalog_by_isin)?;
            (stored, category.to_string(), same_levels(sector))
        };
        rows.push(MappedRow::new(
            &name,
            &stored_type,
            &category,
            holding_isin,
            levels,
            market_value,
            py_get(&h, "quantity")?.cloned().unwrap_or(Value::Null),
        ));
    }
    Ok((rows, unmatched))
}

// ---------------------------------------------------------------------------------------------
// AMFI's market-cap list: `amfi_market_cap` and `company_master.csv`.

const NO_XLSX: &str = "No AverageMarketCapitalization*.xlsx found in data/mf_portfolio_breakdown/";
const XLSX_PREFIX: &str = "AverageMarketCapitalization";
const XLSX_SUFFIX: &str = ".xlsx";
const COMPANY_MASTER: &str = "company_master.csv";
/// The columns of `company_master.csv`, in order.
const MASTER_FIELDS: [&str; 10] = [
    "isin",
    "canonical_name",
    "primary_ticker",
    "nse_symbol",
    "bse_symbol",
    "msei_symbol",
    "exchanges",
    "mcap_category",
    "sector",
    "aliases",
];
/// AMFI's three categories, in the order of the result's counts.
const CATEGORIES: [&str; 3] = ["Large Cap", "Mid Cap", "Small Cap"];
const DASHES: [&str; 3] = ["-", "–", "—"];
const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
static AMFI_DATE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)AverageMarketCapitalization([0-9]{1,2})(\w{3})([0-9]{4})").unwrap()
});

/// `_parse_amfi_date`: the date in a file name such as `AverageMarketCapitalization30Jun2026`.
/// An impossible date is Python's `ValueError` text.
pub fn parse_amfi_date(filename: &str) -> Result<Option<NaiveDate>, String> {
    let Some(caps) = AMFI_DATE_RE.captures(filename) else {
        return Ok(None);
    };
    let day: u32 = caps[1].parse().expect("one or two ASCII digits");
    let year: i32 = caps[3].parse().expect("four ASCII digits");
    let mon: String = caps[2].to_lowercase().chars().take(3).collect();
    let Some(month) = MONTHS.iter().position(|m| *m == mon) else {
        return Ok(None);
    };
    let month = month as u32 + 1;
    if !(1..=9999).contains(&year) {
        return Err(format!("year must be in 1..9999, not {year}"));
    }
    NaiveDate::from_ymd_opt(year, month, day)
        .map(Some)
        .ok_or_else(|| {
            let last = NaiveDate::from_ymd_opt(year, month % 12 + 1, 1)
                .unwrap_or_else(|| NaiveDate::from_ymd_opt(year + 1, 1, 1).expect("valid"))
                .pred_opt()
                .expect("valid")
                .day();
            let last = if month == 12 { 31 } else { last };
            format!("day {day} must be in range 1..{last} for month {month} in year {year}")
        })
}

/// `_find_amfi_xlsx`: the `AverageMarketCapitalization*.xlsx` in `dir` with the newest date in
/// its name (undated names sort last; ties keep directory order, as Python's stable sort does).
pub fn find_amfi_xlsx(dir: &Path) -> Result<Option<PathBuf>, String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(None);
    };
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.len() >= XLSX_PREFIX.len() + XLSX_SUFFIX.len()
            && name.starts_with(XLSX_PREFIX)
            && name.ends_with(XLSX_SUFFIX)
        {
            let date = parse_amfi_date(&name)?.unwrap_or(NaiveDate::MIN);
            candidates.push((date, entry.path()));
        }
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.0));
    Ok(candidates.into_iter().next().map(|(_, path)| path))
}

/// The text of `company_master.csv` as Python's `read_text` gives it: UTF-8 (BOM dropped),
/// else latin-1, with universal newlines.
fn read_master_text(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let text = decode_utf8_sig(&bytes).unwrap_or_else(|_| decode_latin1(&bytes));
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// The user-edited `aliases` of the existing `company_master.csv`, by ISIN (a later row wins).
fn preserved_aliases(path: &Path) -> Result<HashMap<String, String>, String> {
    let mut preserved = HashMap::new();
    if !path.exists() {
        return Ok(preserved);
    }
    let text = read_master_text(path)?;
    let (records, error) = pycsv::tokenize(&text, Dialect::PythonCsv);
    if error.is_some() {
        return Err(NEWLINE_IN_FIELD.into());
    }
    let mut records = records.into_iter().map(|r| r.fields);
    let header = records.next().unwrap_or_default();
    for row in records.filter(|row| !row.is_empty()) {
        let isin = py_strip(dict_value(&header, &row, "isin").unwrap_or(""));
        let aliases = py_strip(dict_value(&header, &row, "aliases").unwrap_or(""));
        if !isin.is_empty() && !aliases.is_empty() {
            preserved.insert(isin.to_string(), aliases.to_string());
        }
    }
    Ok(preserved)
}

const NEWLINE_IN_FIELD: &str =
    "new-line character seen in unquoted field - do you need to open the file with newline=''?";

/// One company of AMFI's list, as `sync_amfi_market_cap` stores it.
#[derive(Debug, Clone, PartialEq)]
pub struct AmfiCompany {
    pub company_name: String,
    pub isin: Option<String>,
    pub bse_symbol: Option<String>,
    pub nse_symbol: Option<String>,
    pub msei_symbol: Option<String>,
    pub primary_ticker: Option<String>,
    pub exchanges: Option<String>,
    pub aliases: Option<String>,
    pub categorization: String,
    pub levels: Levels,
    pub name_normalized: String,
}

/// Python's `str(value or "").strip()` for an openpyxl cell value (`read_only`, `data_only`):
/// whole numbers print without a fraction, as openpyxl reads them as `int`.
fn cell_text(cell: Option<&Data>) -> String {
    let text = match cell {
        None | Some(Data::Empty) => String::new(),
        Some(Data::String(s)) => s.clone(),
        Some(Data::Int(i)) if *i == 0 => String::new(),
        Some(Data::Int(i)) => i.to_string(),
        Some(Data::Float(f)) if *f == 0.0 => String::new(),
        Some(Data::Float(f)) if f.fract() == 0.0 && f.abs() < 1e16 => (*f as i64).to_string(),
        Some(Data::Float(f)) => float_repr(*f),
        Some(Data::Bool(false)) => String::new(),
        Some(Data::Bool(true)) => "True".into(),
        Some(Data::DateTime(dt)) => dt.to_string(),
        Some(Data::DateTimeIso(s) | Data::DurationIso(s)) => s.clone(),
        Some(Data::Error(e)) => e.to_string(),
    };
    py_strip(&text).to_string()
}

/// The companies of the first sheet of AMFI's workbook (rows from the third on): company in
/// column B, ISIN in C, BSE / NSE / MSEI symbols in D / F / H (a dash is no symbol), category in
/// K. Rows without a company or with another category are skipped.
pub fn read_amfi_xlsx(
    path: &Path,
    preserved: &HashMap<String, String>,
) -> Result<(Vec<AmfiCompany>, [usize; 3]), String> {
    let mut workbook: Xlsx<_> =
        open_workbook(path).map_err(|e: calamine::XlsxError| e.to_string())?;
    let sheet = workbook
        .sheet_names()
        .first()
        .cloned()
        .ok_or_else(|| "list index out of range".to_string())?;
    let range = workbook
        .worksheet_range(&sheet)
        .map_err(|e| e.to_string())?;
    let mut companies = Vec::new();
    let mut counts = [0usize; 3];
    let Some((last_row, _)) = range.end() else {
        return Ok((companies, counts));
    };
    let symbol = |raw: String| (!raw.is_empty() && !DASHES.contains(&raw.as_str())).then_some(raw);
    for row in 2..=last_row {
        let cell = |col: u32| cell_text(range.get_value((row, col)));
        let company = cell(1);
        let category = cell(10);
        let Some(slot) = CATEGORIES.iter().position(|c| *c == category) else {
            continue;
        };
        if company.is_empty() {
            continue;
        }
        let isin = Some(cell(2)).filter(|i| !i.is_empty());
        let bse = symbol(cell(3));
        let nse = symbol(cell(5));
        let msei = symbol(cell(7));
        let exchanges: Vec<&str> = [(&nse, "NSE"), (&bse, "BSE"), (&msei, "MSEI")]
            .into_iter()
            .filter(|(sym, _)| sym.is_some())
            .map(|(_, name)| name)
            .collect();
        counts[slot] += 1;
        companies.push(AmfiCompany {
            name_normalized: normalize_company_name(&company),
            aliases: preserved
                .get(isin.as_deref().unwrap_or(""))
                .filter(|a| !a.is_empty())
                .cloned(),
            primary_ticker: nse.clone().or(bse.clone()).or(msei.clone()),
            exchanges: Some(exchanges.join(",")).filter(|e| !e.is_empty()),
            company_name: company,
            isin,
            bse_symbol: bse,
            nse_symbol: nse,
            msei_symbol: msei,
            categorization: category,
            levels: Default::default(),
        });
    }
    Ok((companies, counts))
}

/// Python's `csv.DictWriter` field: quoted (inner quotes doubled) when it holds a comma, a quote
/// or a line break.
fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

/// `_write_company_master`: every company, Large → Mid → Small and by normalised name, in
/// `csv.DictWriter`'s format (CRLF line ends, minimal quoting).
pub fn company_master_csv(companies: &[AmfiCompany]) -> String {
    let mut sorted: Vec<&AmfiCompany> = companies.iter().collect();
    let rank = |c: &AmfiCompany| {
        CATEGORIES
            .iter()
            .position(|cat| *cat == c.categorization)
            .unwrap_or(9)
    };
    sorted.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.name_normalized.cmp(&b.name_normalized))
    });
    let mut out = MASTER_FIELDS.join(",") + "\r\n";
    for c in sorted {
        let text = |v: &Option<String>| v.clone().unwrap_or_default();
        let fields = [
            text(&c.isin),
            c.company_name.clone(),
            text(&c.primary_ticker),
            text(&c.nse_symbol),
            text(&c.bse_symbol),
            text(&c.msei_symbol),
            text(&c.exchanges),
            c.categorization.clone(),
            text(&c.levels[SECTOR]),
            text(&c.aliases),
        ];
        let line: Vec<String> = fields.iter().map(|f| csv_field(f)).collect();
        out.push_str(&line.join(","));
        out.push_str("\r\n");
    }
    out
}

/// `sync_amfi_market_cap`: replaces `amfi_market_cap` with the companies of the newest AMFI
/// workbook in the breakdown directory, each enriched with its NSE levels by ISIN, and rewrites
/// `company_master.csv` (keeping the hand-edited aliases). Does not commit. With no workbook the
/// result is `{"error": …}`.
pub async fn sync_amfi_market_cap(
    session: &mut Session,
    config: &Config,
    progress: &Progress,
) -> AppResult<Value> {
    let dir = Path::new(&config.mf_breakdown_dir);
    let Some(xlsx) = find_amfi_xlsx(dir).map_err(AppError::Internal)? else {
        return Ok(json!({ "error": NO_XLSX }));
    };
    let file_name = xlsx
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file_date = parse_amfi_date(&file_name).map_err(AppError::Internal)?;
    let stale_warning = file_date.and_then(|date| {
        let age = (today() - date).num_days();
        (age > 180).then(|| {
            format!(
                "Classification file is {age} days old ({}). Consider updating from AMFI website.",
                date.format("%d %b %Y")
            )
        })
    });
    let master_path = dir.join(COMPANY_MASTER);
    let preserved = preserved_aliases(&master_path).map_err(AppError::Internal)?;

    progress.log(format!("Loading AMFI data from {file_name}…"));
    let (mut companies, counts) = read_amfi_xlsx(&xlsx, &preserved).map_err(AppError::Internal)?;
    progress.log(format!(
        "Parsed {} companies (Large: {}, Mid: {}, Small: {})",
        companies.len(),
        counts[0],
        counts[1],
        counts[2]
    ));

    let lookup = load_classification_lookup(session.conn()).await?;
    let mut sectors_from_nse = 0;
    for company in &mut companies {
        if let Some(levels) = lookup.get(company.isin.as_deref().unwrap_or("")) {
            company.levels = levels.clone();
            sectors_from_nse += 1;
        }
    }
    progress.log(format!(
        "NSE classification: {sectors_from_nse} ISIN mappings applied"
    ));

    store_amfi_companies(session.conn(), &companies).await?;
    std::fs::create_dir_all(dir).map_err(|e| AppError::Internal(e.to_string()))?;
    std::fs::write(&master_path, company_master_csv(&companies))
        .map_err(|e| AppError::Internal(e.to_string()))?;
    progress.log("Company master CSV updated");

    let mut result = json!({
        "rows_loaded": companies.len(),
        "large": counts[0],
        "mid": counts[1],
        "small": counts[2],
        "sectors_from_nse": sectors_from_nse,
        "file": file_name,
    });
    if let Some(date) = file_date {
        result["file_date"] = json!(date.format("%d %b %Y").to_string());
    }
    if let Some(warning) = stale_warning {
        result["stale_warning"] = json!(warning);
    }
    Ok(result)
}

/// Replaces every `amfi_market_cap` row with `companies`, inserted in order (ids follow it).
async fn store_amfi_companies(conn: &mut PgConnection, companies: &[AmfiCompany]) -> AppResult<()> {
    sqlx::query("DELETE FROM amfi_market_cap")
        .execute(&mut *conn)
        .await?;
    if companies.is_empty() {
        return Ok(());
    }
    let column = |f: fn(&AmfiCompany) -> Option<String>| -> Vec<Option<String>> {
        companies.iter().map(f).collect()
    };
    sqlx::query(
        "INSERT INTO amfi_market_cap (company_name, isin, bse_symbol, nse_symbol, msei_symbol, \
         primary_ticker, exchanges, aliases, categorization, sector, macro_sector, industry, \
         basic_industry, name_normalized, updated_at) \
         SELECT c.company_name, c.isin, c.bse_symbol, c.nse_symbol, c.msei_symbol, \
         c.primary_ticker, c.exchanges, c.aliases, c.categorization, c.sector, c.macro_sector, \
         c.industry, c.basic_industry, c.name_normalized, $15 \
         FROM unnest($1::text[], $2::text[], $3::text[], $4::text[], $5::text[], $6::text[], \
         $7::text[], $8::text[], $9::text[], $10::text[], $11::text[], $12::text[], $13::text[], \
         $14::text[]) WITH ORDINALITY AS c(company_name, isin, bse_symbol, nse_symbol, \
         msei_symbol, primary_ticker, exchanges, aliases, categorization, sector, macro_sector, \
         industry, basic_industry, name_normalized, n) ORDER BY c.n",
    )
    .bind(column(|c| Some(c.company_name.clone())))
    .bind(column(|c| c.isin.clone()))
    .bind(column(|c| c.bse_symbol.clone()))
    .bind(column(|c| c.nse_symbol.clone()))
    .bind(column(|c| c.msei_symbol.clone()))
    .bind(column(|c| c.primary_ticker.clone()))
    .bind(column(|c| c.exchanges.clone()))
    .bind(column(|c| c.aliases.clone()))
    .bind(column(|c| Some(c.categorization.clone())))
    .bind(column(|c| c.levels[SECTOR].clone()))
    .bind(column(|c| c.levels[MACRO_SECTOR].clone()))
    .bind(column(|c| c.levels[INDUSTRY].clone()))
    .bind(column(|c| c.levels[BASIC_INDUSTRY].clone()))
    .bind(column(|c| Some(c.name_normalized.clone())))
    .bind(now_ist())
    .execute(conn)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// OpenFin: the catalog, the filings list and one fund's holdings book.

/// Why an OpenFin call failed: `Http` is an `httpx.HTTPError` (the caller reports it and goes
/// on); `Fatal` is anything else Python lets escape (the job fails).
#[derive(Debug)]
pub enum OpenfinError {
    Http(String),
    Fatal(AppError),
}

impl From<AppError> for OpenfinError {
    fn from(error: AppError) -> Self {
        Self::Fatal(error)
    }
}

/// `GET url` and `r.json()`: an HTTP failure (connection, status, body) is `Http`; invalid JSON
/// is `Fatal`.
async fn get_json(request: reqwest::RequestBuilder) -> Result<Value, OpenfinError> {
    let response = request
        .send()
        .await
        .map_err(|e| OpenfinError::Http(e.to_string()))?;
    let response = raise_for_status(response).map_err(OpenfinError::Http)?;
    let body = response
        .bytes()
        .await
        .map_err(|e| OpenfinError::Http(e.to_string()))?;
    serde_json::from_slice(&body)
        .map_err(|e| OpenfinError::Fatal(AppError::Internal(e.to_string())))
}

/// `_fetch_catalog`: the full OpenFin catalog, keyed by AMFI code.
pub async fn fetch_catalog(http: &reqwest::Client, base: &str) -> Result<Value, OpenfinError> {
    get_json(http.get(format!("{base}/catalog"))).await
}

/// `_fetch_fund_holdings`: one holdings book (`None` on any HTTP failure).
pub async fn fetch_fund_holdings(
    http: &reqwest::Client,
    base: &str,
    amfi_code: &str,
    as_of: &str,
) -> AppResult<Option<Value>> {
    let request = http
        .get(format!("{base}/holdings/{amfi_code}"))
        .query(&[("as_of", as_of)]);
    match get_json(request).await {
        Ok(book) => Ok(Some(book)),
        Err(OpenfinError::Http(_)) => Ok(None),
        Err(OpenfinError::Fatal(error)) => Err(error),
    }
}

/// `_fetch_filings`: the newest-first `filings` list (empty on any HTTP failure).
async fn fetch_filings(http: &reqwest::Client, base: &str) -> AppResult<Value> {
    match get_json(http.get(format!("{base}/filings"))).await {
        Ok(body) => Ok(py_get(&body, "filings")
            .map_err(AppError::Internal)?
            .cloned()
            .unwrap_or_else(|| json!([]))),
        Err(OpenfinError::Http(_)) => Ok(json!([])),
        Err(OpenfinError::Fatal(error)) => Err(error),
    }
}

/// `catalog.values()`: an error unless the catalog is a dict.
fn catalog_entries(catalog: &Value) -> AppResult<Vec<&Value>> {
    match catalog {
        Value::Object(map) => Ok(map.values().collect()),
        other => Err(AppError::Internal(no_attribute(other, "values"))),
    }
}

/// `{e["isin"]: e for e in catalog.values() if e.get("isin")}` (string ISINs; a later entry wins).
pub fn catalog_by_isin(catalog: &Value) -> AppResult<HashMap<String, Value>> {
    let mut by_isin = HashMap::new();
    for entry in catalog_entries(catalog)? {
        if let Some(Value::String(isin)) = py_get(entry, "isin")
            .map_err(AppError::Internal)?
            .filter(|v| truthy(v))
        {
            by_isin.insert(isin.clone(), entry.clone());
        }
    }
    Ok(by_isin)
}

/// `catalog.get(i.amfi_scheme_code or "") or catalog_by_isin.get(i.isin)`, kept when truthy.
pub fn catalog_entry<'a>(
    catalog: &'a Value,
    by_isin: &'a HashMap<String, Value>,
    fund: &Instrument,
) -> Option<&'a Value> {
    catalog
        .get(fund.amfi_scheme_code.as_deref().unwrap_or(""))
        .filter(|e| truthy(e))
        .or_else(|| by_isin.get(fund.isin.as_deref().unwrap_or("")))
        .filter(|e| truthy(e))
}

/// Python's `value[name]` on a decoded JSON value: a missing key is the `KeyError` text, any
/// other type the `TypeError` text.
pub fn key<'a>(value: &'a Value, name: &str) -> AppResult<&'a Value> {
    let error = match value {
        Value::Object(map) => {
            return map
                .get(name)
                .ok_or_else(|| AppError::Internal(format!("'{name}'")));
        }
        Value::Array(_) => "list indices must be integers or slices, not str".to_string(),
        Value::String(_) => "string indices must be integers, not 'str'".to_string(),
        other => format!("'{}' object is not subscriptable", type_name(other)),
    };
    Err(AppError::Internal(error))
}

/// `date.fromisoformat(value)` with Python's error texts.
pub fn py_fromisoformat(value: &Value) -> AppResult<NaiveDate> {
    match value {
        Value::String(text) => py_date_fromisoformat(text).ok_or_else(|| {
            AppError::Internal(format!("Invalid isoformat string: {}", str_repr(text)))
        }),
        _ => Err(AppError::Internal(
            "fromisoformat: argument must be str".into(),
        )),
    }
}

/// Every held MF or ETF (no `ORDER BY`, like Python).
pub async fn held_funds(conn: &mut PgConnection, with_isin: bool) -> AppResult<Vec<Instrument>> {
    let isin = if with_isin {
        " AND instruments.isin IS NOT NULL"
    } else {
        ""
    };
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT instruments.id, instruments.isin, instruments.tradingsymbol, \
         instruments.exchange, instruments.instrument_type, instruments.name, \
         instruments.amfi_scheme_code, instruments.kite_instrument_token, \
         instruments.created_at, instruments.updated_at FROM instruments \
         JOIN holdings ON holdings.instrument_id = instruments.id \
         WHERE instruments.instrument_type IN ('MF', 'ETF'){isin}"
    )))
    .fetch_all(conn)
    .await?)
}

/// `i.tradingsymbol or i.name or i.isin`.
pub fn fund_name(fund: &Instrument) -> String {
    [&fund.tradingsymbol, &fund.name, &fund.isin]
        .into_iter()
        .find_map(|v| v.as_deref().filter(|t| !t.is_empty()))
        .unwrap_or_default()
        .to_string()
}

// ---------------------------------------------------------------------------------------------
// The OpenFin ingest into `mf_scheme_breakdown`.

/// One fund of the ingest's `funds` summary.
#[derive(Debug, Serialize)]
struct FundSummary {
    isin: String,
    name: String,
    as_of: Option<String>,
    rows: i64,
}

/// `_fund_summary`: each held fund's stored disclosure date and row count, by name.
async fn fund_summary(
    conn: &mut PgConnection,
    isin_to_name: &IndexMap<String, String>,
) -> AppResult<Value> {
    let stored: HashMap<String, (Option<NaiveDate>, i64)> =
        sqlx::query_as::<_, (String, Option<NaiveDate>, i64)>(
            "SELECT mf_scheme_breakdown.scheme_isin, max(mf_scheme_breakdown.as_of), count(*) \
             FROM mf_scheme_breakdown GROUP BY mf_scheme_breakdown.scheme_isin",
        )
        .fetch_all(conn)
        .await?
        .into_iter()
        .map(|(isin, as_of, rows)| (isin, (as_of, rows)))
        .collect();
    let mut summary: Vec<FundSummary> = isin_to_name
        .iter()
        .map(|(isin, name)| {
            let (as_of, rows) = stored.get(isin).copied().unwrap_or((None, 0));
            FundSummary {
                isin: isin.clone(),
                name: name.clone(),
                as_of: as_of.map(iso_date),
                rows,
            }
        })
        .collect();
    summary.sort_by(|a, b| a.name.cmp(&b.name));
    serde_json::to_value(summary).map_err(|e| AppError::Internal(e.to_string()))
}

/// `_record_last_check`: upserts `app_config.mf_breakdown_last_check` with Python's
/// `json.dumps(payload)` text, then commits.
async fn record_last_check(session: &mut Session, payload: &Value) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO app_config (key, value_json) VALUES ($1, $2) \
         ON CONFLICT (key) DO UPDATE SET value_json = excluded.value_json",
    )
    .bind(MF_BREAKDOWN_CHECK_KEY)
    .bind(dumps(payload))
    .execute(session.conn())
    .await?;
    session.commit().await?;
    Ok(())
}

/// Auto-prune: a manual override level the pipeline now resolves on its own is cleared, and an
/// override row left with nothing is deleted. Keeps `lookups.level_overrides` in step. Returns
/// how many rows had a level cleared.
async fn prune_level_overrides(
    conn: &mut PgConnection,
    rows: &[EquitySectorOverride],
    lookups: &mut AmfiLookups,
) -> AppResult<usize> {
    let mut pruned = 0;
    for row in rows {
        let mut levels = row.levels();
        let mut cleared = false;
        for (level, value) in levels.iter_mut().enumerate() {
            if value.as_deref().is_some_and(|v| !v.is_empty())
                && lookups.auto_level(&row.raw_name, level).is_some()
            {
                *value = None;
                if let Some(entry) = lookups.level_overrides.get_mut(&row.name_normalized) {
                    entry[level] = None;
                }
                cleared = true;
            }
        }
        if cleared {
            pruned += 1;
        }
        if !levels
            .iter()
            .any(|v| v.as_deref().is_some_and(|v| !v.is_empty()))
        {
            sqlx::query("DELETE FROM equity_sector_override WHERE equity_sector_override.id = $1")
                .bind(row.id)
                .execute(&mut *conn)
                .await?;
            lookups.level_overrides.remove(&row.name_normalized);
        } else if cleared {
            sqlx::query(
                "UPDATE equity_sector_override SET macro_sector = $2, sector = $3, \
                 industry = $4, basic_industry = $5, updated_at = $6 \
                 WHERE equity_sector_override.id = $1",
            )
            .bind(row.id)
            .bind(&levels[MACRO_SECTOR])
            .bind(&levels[SECTOR])
            .bind(&levels[INDUSTRY])
            .bind(&levels[BASIC_INDUSTRY])
            .bind(now_ist())
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(pruned)
}

/// Python's `s[:n]` on text.
fn truncate(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// Replaces one scheme's breakdown with `rows`, inserted in order.
async fn replace_breakdown(
    conn: &mut PgConnection,
    scheme_isin: &str,
    rows: &[BreakdownRow],
) -> AppResult<()> {
    sqlx::query("DELETE FROM mf_scheme_breakdown WHERE mf_scheme_breakdown.scheme_isin = $1")
        .bind(scheme_isin)
        .execute(&mut *conn)
        .await?;
    let now = now_ist();
    for row in rows {
        sqlx::query(
            "INSERT INTO mf_scheme_breakdown (scheme_isin, name, holding_type, holdings_pct, \
             market_value, category, isin, sector, macro_sector, industry, basic_industry, \
             as_of, updated_at) VALUES ($1, $2, $3, $4::numeric, $5::numeric, $6, $7, $8, $9, \
             $10, $11, $12, $13)",
        )
        .bind(scheme_isin)
        .bind(&row.name)
        .bind(&row.holding_type)
        .bind(exact_decimal(row.holdings_pct))
        .bind(row.market_value.map(exact_decimal))
        .bind(&row.category)
        .bind(&row.isin)
        .bind(&row.levels[SECTOR])
        .bind(&row.levels[MACRO_SECTOR])
        .bind(&row.levels[INDUSTRY])
        .bind(&row.levels[BASIC_INDUSTRY])
        .bind(row.as_of)
        .bind(now)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// One `mf_scheme_breakdown` row as the ingest stores it.
struct BreakdownRow {
    name: String,
    holding_type: String,
    holdings_pct: f64,
    market_value: Option<f64>,
    category: String,
    isin: Option<String>,
    levels: Levels,
    as_of: Option<NaiveDate>,
}

/// `mv_unit not in _MV_MULTIPLIERS`, which raises for an unhashable unit.
fn unit_multiplier(unit: Option<&Value>) -> AppResult<Option<f64>> {
    match unit {
        Some(v @ (Value::Array(_) | Value::Object(_))) => Err(AppError::Internal(format!(
            "cannot use '{}' as a dict key (unhashable type: '{}')",
            type_name(v),
            type_name(v)
        ))),
        Some(v) => Ok(mv_multiplier(v)),
        None => Ok(None),
    }
}

/// `server_latest_filing > latest_as_of.isoformat()`.
fn is_newer(filing: &Value, latest: &str) -> AppResult<bool> {
    match filing {
        Value::String(s) => Ok(s.as_str() > latest),
        other => Err(AppError::Internal(format!(
            "'>' not supported between instances of '{}' and 'str'",
            type_name(other)
        ))),
    }
}

/// `ingest_from_openfin`: resolves scheme codes, prunes redundant manual overrides, and replaces
/// the breakdown of every held fund whose OpenFin disclosure is newer than the stored one (a
/// fund without a catalog entry loses its breakdown; one whose fetch fails keeps it). Commodity
/// ETFs OpenFin does not cover get one synthetic 100% row. Records the check in `app_config` and
/// commits; a failed catalog fetch returns early without committing.
pub async fn ingest_from_openfin(
    session: &mut Session,
    config: &Config,
    progress: &Progress,
) -> AppResult<Value> {
    let http = amfi_nav::http_client()?;
    let resolved = resolve_scheme_codes(session, &http, &config.amfi_nav_url).await?;
    if resolved.resolved > 0 || !resolved.unresolved.is_empty() {
        progress.log(format!(
            "AMFI scheme codes: {} resolved, {} unresolved",
            resolved.resolved,
            resolved.unresolved.len()
        ));
    }

    let amfi = load_amfi_rows(session.conn()).await?;
    let overrides = load_category_overrides(session.conn()).await?;
    let override_rows = load_sector_overrides(session.conn()).await?;
    let mut lookups = AmfiLookups::new(&amfi, overrides, level_override_map(&override_rows));
    let pruned = prune_level_overrides(session.conn(), &override_rows, &mut lookups).await?;
    if pruned > 0 {
        progress.log(format!(
            "Auto-removed stale override levels on {pruned} name(s)"
        ));
    }

    let held = held_funds(session.conn(), false).await?;
    let mut isin_to_name: IndexMap<String, String> = IndexMap::new();
    let mut arbitrage: Vec<String> = Vec::new();
    for fund in &held {
        let Some(isin) = fund.isin.as_deref().filter(|i| !i.is_empty()) else {
            continue;
        };
        isin_to_name.insert(isin.to_string(), fund_name(fund));
        let text = [&fund.tradingsymbol, &fund.name]
            .into_iter()
            .filter_map(|v| v.as_deref().filter(|t| !t.is_empty()))
            .collect::<Vec<_>>()
            .join(" ");
        if ARBITRAGE_RE.is_match(&text) {
            arbitrage.push(isin.to_string());
        }
    }
    let held_isins: Vec<&String> = isin_to_name.keys().collect();
    let name_of = |isin: &str| {
        isin_to_name
            .get(isin)
            .cloned()
            .unwrap_or_else(|| isin.to_string())
    };

    let catalog = match fetch_catalog(&http, &config.openfin_base_url).await {
        Ok(catalog) => catalog,
        Err(OpenfinError::Http(error)) => {
            return Ok(json!({
                "schemes_processed": 0, "rows_upserted": 0, "unmatched_equities": [],
                "missing_funds": [], "errors": [format!("OpenFin catalog fetch failed: {error}")],
            }));
        }
        Err(OpenfinError::Fatal(error)) => return Err(error),
    };
    let filings = fetch_filings(&http, &config.openfin_base_url).await?;
    let (server_latest_filing, server_latest_portfolio_count) = if truthy(&filings) {
        let first = match &filings {
            Value::Array(items) => &items[0],
            Value::Object(_) => return Err(AppError::Internal("0".into())),
            Value::String(_) => {
                return Err(AppError::Internal(
                    "string indices must be integers, not 'str'".into(),
                ));
            }
            other => {
                return Err(AppError::Internal(format!(
                    "'{}' object is not subscriptable",
                    type_name(other)
                )));
            }
        };
        (
            key(first, "as_of")?.clone(),
            key(first, "portfolio_count")?.clone(),
        )
    } else {
        (Value::Null, Value::Null)
    };
    let by_isin = catalog_by_isin(&catalog)?;

    let mut fund_entry: IndexMap<String, Value> = IndexMap::new();
    for fund in &held {
        let Some(isin) = fund.isin.as_deref().filter(|i| !i.is_empty()) else {
            continue;
        };
        if let Some(entry) = catalog_entry(&catalog, &by_isin, fund) {
            let has_holdings = py_get(entry, "has_holdings")
                .map_err(AppError::Internal)?
                .is_none_or(truthy);
            if has_holdings {
                fund_entry.insert(isin.to_string(), entry.clone());
            }
        }
    }
    let mut missing: Vec<&String> = held_isins
        .iter()
        .copied()
        .filter(|isin| !fund_entry.contains_key(*isin))
        .collect();
    missing.sort();
    let missing_funds: Vec<Value> = missing
        .iter()
        .map(|isin| json!({"isin": isin, "name": name_of(isin)}))
        .collect();

    let local_as_of: HashMap<String, NaiveDate> = sqlx::query_as::<_, (String, Option<NaiveDate>)>(
        "SELECT DISTINCT mf_scheme_breakdown.scheme_isin, mf_scheme_breakdown.as_of \
             FROM mf_scheme_breakdown",
    )
    .fetch_all(session.conn())
    .await?
    .into_iter()
    .filter_map(|(isin, as_of)| Some((isin, as_of?)))
    .collect();

    let mut schemes_skipped = 0;
    let mut seen: Vec<String> = Vec::new();
    let mut latest_as_of: Option<NaiveDate> = None;
    let mut stale: Vec<(&String, &Value)> = Vec::new();
    for (isin, entry) in &fund_entry {
        let catalog_as_of = py_fromisoformat(key(entry, "latest_as_of")?)?;
        match local_as_of.get(isin) {
            Some(local) if catalog_as_of <= *local => {
                schemes_skipped += 1;
                seen.push(isin.clone());
                if latest_as_of.is_none_or(|l| *local > l) {
                    latest_as_of = Some(*local);
                }
            }
            _ => stale.push((isin, entry)),
        }
    }

    if stale.is_empty() {
        let checked_at = iso_datetime(now_ist());
        let latest = latest_as_of.map(iso_date);
        progress.log(format!(
            "All {schemes_skipped} scheme(s) current at {}.",
            latest.as_deref().unwrap_or("unknown")
        ));
        if truthy(&server_latest_filing)
            && let Some(latest) = &latest
            && is_newer(&server_latest_filing, latest)?
        {
            progress.log(format!(
                "Server's newest filing is {} ({} portfolios) — none of your funds are in it yet.",
                py_str(&server_latest_filing),
                py_str(&server_latest_portfolio_count)
            ));
        }
        record_last_check(
            session,
            &json!({
                "checked_at": checked_at,
                "server_latest_filing": server_latest_filing,
                "server_latest_portfolio_count": server_latest_portfolio_count,
                "schemes_updated": 0,
            }),
        )
        .await?;
        let funds = fund_summary(session.conn(), &isin_to_name).await?;
        return Ok(json!({
            "schemes_processed": 0, "rows_upserted": 0, "schemes_skipped": schemes_skipped,
            "already_current": true, "as_of": latest,
            "unmatched_equities": [], "missing_funds": missing_funds, "errors": [],
            "funds": funds,
            "checked_at": checked_at,
            "server_latest_filing": server_latest_filing,
            "server_latest_portfolio_count": server_latest_portfolio_count,
        }));
    }

    progress.log(format!(
        "{} scheme(s) have newer disclosures ({schemes_skipped} already current)",
        stale.len()
    ));
    let mut schemes_processed = 0;
    let mut rows_upserted = 0;
    let mut unmatched: Vec<Unmatched> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for (isin, entry) in &stale {
        let fund = name_of(isin);
        let as_of_str = py_str(key(entry, "latest_as_of")?);
        progress.log(format!(
            "[{}/{}] {fund} (as of {as_of_str})",
            schemes_processed + 1,
            stale.len()
        ));
        let amfi_code = py_str(key(entry, "amfi_code")?);
        let Some(book) =
            fetch_fund_holdings(&http, &config.openfin_base_url, &amfi_code, &as_of_str).await?
        else {
            errors.push(format!("{fund}: no holdings for {as_of_str}"));
            continue;
        };
        let meta = py_get(&book, "meta").map_err(AppError::Internal)?;
        let unit = match meta {
            Some(meta) => py_get(meta, "market_value_unit").map_err(AppError::Internal)?,
            None => None,
        };
        let Some(multiplier) = unit_multiplier(unit)? else {
            errors.push(format!(
                "{fund}: unrecognised market_value_unit {} — skipped",
                unit.map_or_else(|| "None".to_string(), py_repr)
            ));
            continue;
        };
        let empty = json!([]);
        let holdings = py_get(&book, "holdings")
            .map_err(AppError::Internal)?
            .unwrap_or(&empty);
        let is_arbitrage = arbitrage.iter().any(|a| a == *isin);
        let (rows, scheme_unmatched) =
            map_scheme_holdings(isin, holdings, multiplier, &by_isin, &lookups, is_arbitrage)
                .map_err(AppError::Internal)?;
        let total_mv = py_sum(rows.iter().map(|r| r.market_value));
        let scheme_as_of = py_fromisoformat(key(key(&book, "meta")?, "as_of")?)?;
        let values: Vec<BreakdownRow> = rows
            .iter()
            .map(|r| BreakdownRow {
                name: truncate(&r.name, 255),
                holding_type: truncate(&r.holding_type, 50),
                holdings_pct: if total_mv != 0.0 {
                    py_round(r.market_value / total_mv * 100.0, 8)
                } else {
                    0.0
                },
                market_value: Some(py_round(r.market_value, 2)),
                category: r.category.clone(),
                isin: r.isin.clone(),
                levels: r.levels(),
                as_of: Some(scheme_as_of),
            })
            .collect();
        replace_breakdown(session.conn(), isin, &values).await?;
        rows_upserted += values.len();
        seen.push((*isin).clone());
        schemes_processed += 1;
        if latest_as_of.is_none_or(|l| scheme_as_of > l) {
            latest_as_of = Some(scheme_as_of);
        }
        let mut message = format!("  → {} rows", values.len());
        if iso_date(scheme_as_of) != as_of_str {
            message.push_str(&format!(
                " (server served {}, not the requested {as_of_str})",
                iso_date(scheme_as_of)
            ));
        }
        if !scheme_unmatched.is_empty() {
            message.push_str(&format!(", {} unmatched", scheme_unmatched.len()));
        }
        progress.log(message);
        unmatched.extend(scheme_unmatched);
    }

    for (isin, category) in COMMODITY_ETF_CATEGORY {
        if !isin_to_name.contains_key(isin) || seen.iter().any(|s| s == isin) {
            continue;
        }
        let row = BreakdownRow {
            name: category.to_string(),
            holding_type: category.to_string(),
            holdings_pct: 100.0,
            market_value: None,
            category: category.to_string(),
            isin: None,
            levels: same_levels(Some(category)),
            as_of: None,
        };
        replace_breakdown(session.conn(), isin, std::slice::from_ref(&row)).await?;
        seen.push(isin.to_string());
        rows_upserted += 1;
        progress.log(format!(
            "  → {}: synthesized 100% {category} (not in OpenFin)",
            name_of(isin)
        ));
    }

    let to_clean: Vec<String> = held_isins
        .iter()
        .filter(|isin| !seen.contains(isin) && !fund_entry.contains_key(**isin))
        .map(|isin| (*isin).clone())
        .collect();
    if !to_clean.is_empty() {
        sqlx::query(
            "DELETE FROM mf_scheme_breakdown WHERE mf_scheme_breakdown.scheme_isin = ANY($1)",
        )
        .bind(&to_clean)
        .execute(session.conn())
        .await?;
    }

    let funds = fund_summary(session.conn(), &isin_to_name).await?;
    let checked_at = iso_datetime(now_ist());
    record_last_check(
        session,
        &json!({
            "checked_at": checked_at,
            "server_latest_filing": server_latest_filing,
            "server_latest_portfolio_count": server_latest_portfolio_count,
            "schemes_updated": schemes_processed,
        }),
    )
    .await?;
    errors.truncate(30);
    Ok(json!({
        "schemes_processed": schemes_processed,
        "rows_upserted": rows_upserted,
        "schemes_skipped": schemes_skipped,
        "already_current": false,
        "as_of": latest_as_of.map(iso_date),
        "unmatched_equities": unmatched,
        "missing_funds": missing_funds,
        "errors": errors,
        "funds": funds,
        "checked_at": checked_at,
        "server_latest_filing": server_latest_filing,
        "server_latest_portfolio_count": server_latest_portfolio_count,
    }))
}

#[cfg(test)]
mod tests {
    //! `tests/test_instrument_names.py` and the `level_override_map` cases of
    //! `tests/test_taxonomy_overrides.py`.
    use super::*;

    #[test]
    fn strips_stray_share_class_letter_after_suffix() {
        assert_eq!(
            clean_instrument_name("HEG Graphite Ltd. A"),
            "HEG Graphite Ltd"
        );
        assert_eq!(
            clean_instrument_name("HEG Graphite Ltd. A **"),
            "HEG Graphite Ltd"
        );
    }

    #[test]
    fn leaves_other_names_alone() {
        assert_eq!(
            clean_instrument_name("HEG Graphite Ltd"),
            "HEG Graphite Ltd"
        );
        assert_eq!(
            clean_instrument_name("HEG Advanced Materials Ltd."),
            "HEG Advanced Materials Ltd."
        );
    }

    #[test]
    fn share_variants_normalize_to_parent_company() {
        let parent = normalize_company_name("Ola Electric Mobility Ltd.");
        for variant in [
            "Ola Electric Mobility Ltd Partly Paid",
            "Ola Electric Mobility Ltd - Partly Paid Up",
            "Ola Electric Mobility Ltd - Rights",
        ] {
            assert_eq!(normalize_company_name(variant), parent, "{variant}");
        }
    }

    #[derive(serde::Deserialize)]
    struct NameCase {
        raw: String,
        clean: String,
        normalized: String,
        normalized_clean: String,
    }

    /// `tests/fixtures/mf_ingest/names.json`: every company name of AMFI's June 2026 list, every
    /// holding name of the captured OpenFin disclosures and synthetic edge cases, with CPython's
    /// `clean_instrument_name` / `normalize_company_name` output.
    #[test]
    fn names_match_python() {
        let text = include_str!("../../tests/fixtures/mf_ingest/names.json");
        let cases: Vec<NameCase> = serde_json::from_str(text).unwrap();
        assert!(cases.len() > 5000, "{} cases", cases.len());
        for case in cases {
            assert_eq!(
                clean_instrument_name(&case.raw),
                case.clean,
                "clean {:?}",
                case.raw
            );
            assert_eq!(
                normalize_company_name(&case.raw),
                case.normalized,
                "normalize {:?}",
                case.raw
            );
            assert_eq!(
                normalize_company_name(&case.clean),
                case.normalized_clean,
                "normalize(clean) {:?}",
                case.raw
            );
        }
    }

    fn override_row(name: &str, sector: Option<&str>) -> EquitySectorOverride {
        EquitySectorOverride {
            id: 1,
            name_normalized: name.to_string(),
            raw_name: name.to_string(),
            macro_sector: None,
            sector: sector.map(str::to_string),
            industry: None,
            basic_industry: None,
        }
    }

    #[test]
    fn partial_row_yields_three_nones() {
        let map = level_override_map(&[override_row("acme ltd", Some("Metals & Mining"))]);
        assert_eq!(
            map["acme ltd"],
            [None, Some("Metals & Mining".to_string()), None, None]
        );
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn empty_rows_yield_empty_map() {
        assert!(level_override_map(&[]).is_empty());
    }

    #[test]
    fn sgb_symbols_match_case_insensitively_at_the_start() {
        assert!(SGB_RE.is_match("SGBAUG29"));
        assert!(SGB_RE.is_match("sgbmar31"));
        assert!(!SGB_RE.is_match("XSGB"));
    }

    #[derive(serde::Deserialize)]
    struct MapFixture {
        amfi: Vec<AmfiMarketCap>,
        overrides: HashMap<String, String>,
        level_overrides: HashMap<String, Levels>,
        cases: Vec<MapCase>,
    }

    #[derive(serde::Deserialize)]
    struct MapCase {
        fund_isin: String,
        file: String,
        multiplier: f64,
        arbitrage: bool,
        rows: Vec<Value>,
        unmatched: Vec<Value>,
    }

    fn sorted(mut values: Vec<Value>) -> Vec<Value> {
        values.sort_by_cached_key(Value::to_string);
        values
    }

    /// `tests/fixtures/mf_ingest/map_expected.json`: CPython's `_map_scheme_holdings` over the
    /// real and synthetic disclosures in `tests/fixtures/mf_disclosures/`. Python walks an
    /// arbitrage fund's ISINs in set order, so rows and unmatched names compare as sorted lists.
    #[test]
    fn maps_holdings_like_python() {
        let fixtures = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
        let text =
            std::fs::read_to_string(format!("{fixtures}/mf_ingest/map_expected.json")).unwrap();
        let fixture: MapFixture = serde_json::from_str(&text).unwrap();
        let lookups = AmfiLookups::new(&fixture.amfi, fixture.overrides, fixture.level_overrides);
        let catalog: Value = serde_json::from_str(
            &std::fs::read_to_string(format!("{fixtures}/mf_disclosures/catalog.json")).unwrap(),
        )
        .unwrap();
        let catalog_by_isin: HashMap<String, Value> = catalog
            .as_object()
            .unwrap()
            .values()
            .filter_map(|e| {
                Some((
                    e["isin"].as_str().filter(|i| !i.is_empty())?.to_string(),
                    e.clone(),
                ))
            })
            .collect();
        for case in fixture.cases {
            let book: Value = serde_json::from_str(
                &std::fs::read_to_string(format!("{fixtures}/mf_disclosures/{}", case.file))
                    .unwrap(),
            )
            .unwrap();
            let (rows, unmatched) = map_scheme_holdings(
                &case.fund_isin,
                &book["holdings"],
                case.multiplier,
                &catalog_by_isin,
                &lookups,
                case.arbitrage,
            )
            .unwrap();
            let label = format!("{} arbitrage={}", case.file, case.arbitrage);
            let rows: Vec<Value> = rows
                .iter()
                .map(|r| serde_json::to_value(r).unwrap())
                .collect();
            assert_eq!(sorted(rows), sorted(case.rows), "{label}");
            let unmatched: Vec<Value> = unmatched
                .iter()
                .map(|u| serde_json::to_value(u).unwrap())
                .collect();
            assert_eq!(sorted(unmatched), sorted(case.unmatched), "{label}");
        }
    }

    #[test]
    fn wrongly_shaped_holdings_raise_python_errors() {
        let lookups = AmfiLookups::default();
        let map = |holdings: Value| {
            map_scheme_holdings("F", &holdings, 1.0, &HashMap::new(), &lookups, false).unwrap_err()
        };
        assert_eq!(
            map(serde_json::json!([1])),
            "'int' object has no attribute 'get'"
        );
        assert_eq!(
            map(serde_json::json!([{"market_value": 1}])),
            "'holding_type'"
        );
        assert_eq!(map(serde_json::json!(5)), "'int' object is not iterable");
        assert_eq!(
            map(
                serde_json::json!([{"market_value": "x", "holding_type": "cash", "instrument": "Cash"}])
            ),
            "could not convert string to float: 'x'"
        );
        assert_eq!(
            map(
                serde_json::json!([{"market_value": 1, "holding_type": null, "instrument": "Cash"}])
            ),
            "'NoneType' object has no attribute 'capitalize'"
        );
    }

    #[test]
    fn amfi_dates_like_python() {
        // Expected values and texts from CPython 3.14 `_parse_amfi_date`.
        let d = |y, m, day| Ok(Some(NaiveDate::from_ymd_opt(y, m, day).unwrap()));
        assert_eq!(
            parse_amfi_date("AverageMarketCapitalization30Jun2026.xlsx"),
            d(2026, 6, 30)
        );
        assert_eq!(
            parse_amfi_date("AverageMarketCapitalization31Dec2026.xlsx"),
            d(2026, 12, 31)
        );
        for undated in [
            "averagemarketcapitalization5sept2025.xlsx",
            "AverageMarketCapitalizationJunk.xlsx",
            "xAverageMarketCapitalization1Xyz2026",
        ] {
            assert_eq!(parse_amfi_date(undated), Ok(None), "{undated}");
        }
        assert_eq!(
            parse_amfi_date("AverageMarketCapitalization31Feb2026.xlsx").unwrap_err(),
            "day 31 must be in range 1..28 for month 2 in year 2026"
        );
        assert_eq!(
            parse_amfi_date("AverageMarketCapitalization0Jan2026.xlsx").unwrap_err(),
            "day 0 must be in range 1..31 for month 1 in year 2026"
        );
        assert_eq!(
            parse_amfi_date("AverageMarketCapitalization1Jan0000.xlsx").unwrap_err(),
            "year must be in 1..9999, not 0"
        );
    }

    #[test]
    fn newest_dated_workbook_wins() {
        let dir = std::env::temp_dir().join(format!("amfi-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(find_amfi_xlsx(&dir.join("missing")), Ok(None));
        assert_eq!(find_amfi_xlsx(&dir), Ok(None));
        for name in [
            "AverageMarketCapitalizationJunk.xlsx",
            "AverageMarketCapitalization31Dec2025.xlsx",
            "AverageMarketCapitalization30Jun2026.xlsx",
            "AverageMarketCapitalization31Dec2099.csv",
            "company_master.csv",
        ] {
            std::fs::write(dir.join(name), b"").unwrap();
        }
        assert_eq!(
            find_amfi_xlsx(&dir),
            Ok(Some(dir.join("AverageMarketCapitalization30Jun2026.xlsx")))
        );
        std::fs::write(dir.join("AverageMarketCapitalization31Feb2026.xlsx"), b"").unwrap();
        assert!(find_amfi_xlsx(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn csv_fields_quote_like_dict_writer() {
        // Expected from CPython 3.14 `csv.DictWriter` (excel dialect).
        let row: Vec<String> = ["x,y", "say \"hi\"", "line\nbreak", " lead"]
            .iter()
            .map(|f| csv_field(f))
            .collect();
        assert_eq!(
            row.join(","),
            "\"x,y\",\"say \"\"hi\"\"\",\"line\nbreak\", lead"
        );
        assert_eq!(csv_field(""), "");
    }

    #[test]
    fn cells_print_like_python_str() {
        assert_eq!(cell_text(None), "");
        assert_eq!(
            cell_text(Some(&Data::String("  Large Cap ".into()))),
            "Large Cap"
        );
        assert_eq!(cell_text(Some(&Data::Float(500325.0))), "500325");
        assert_eq!(cell_text(Some(&Data::Float(1.5))), "1.5");
        assert_eq!(cell_text(Some(&Data::Float(0.0))), "");
        assert_eq!(cell_text(Some(&Data::Int(7))), "7");
        assert_eq!(cell_text(Some(&Data::Bool(true))), "True");
        assert_eq!(cell_text(Some(&Data::Empty)), "");
    }

    #[test]
    fn company_master_orders_by_category_then_name() {
        let company = |name: &str, norm: &str, cat: &str, aliases: Option<&str>| AmfiCompany {
            company_name: name.into(),
            isin: Some(format!("INE{norm}")),
            bse_symbol: None,
            nse_symbol: Some(norm.to_uppercase()),
            msei_symbol: None,
            primary_ticker: Some(norm.to_uppercase()),
            exchanges: Some("NSE,BSE".into()),
            aliases: aliases.map(str::to_string),
            categorization: cat.into(),
            levels: [None, Some("Banks".into()), None, None],
            name_normalized: norm.into(),
        };
        let csv = company_master_csv(&[
            company("Zeta Ltd", "zeta", "Small Cap", None),
            company("Beta Ltd", "beta", "Large Cap", Some("B Co| Beta")),
            company("Alpha Ltd", "alpha", "Small Cap", None),
        ]);
        assert_eq!(
            csv,
            "isin,canonical_name,primary_ticker,nse_symbol,bse_symbol,msei_symbol,exchanges,mcap_category,sector,aliases\r\n\
             INEbeta,Beta Ltd,BETA,BETA,,,\"NSE,BSE\",Large Cap,Banks,B Co| Beta\r\n\
             INEalpha,Alpha Ltd,ALPHA,ALPHA,,,\"NSE,BSE\",Small Cap,Banks,\r\n\
             INEzeta,Zeta Ltd,ZETA,ZETA,,,\"NSE,BSE\",Small Cap,Banks,\r\n"
        );
    }

    #[derive(serde::Deserialize)]
    struct Case {
        a: String,
        b: String,
    }

    fn unpruned<'a>(
        norm: &str,
        names: &'a IndexMap<String, String>,
        min_ratio: f64,
    ) -> Option<&'a String> {
        let mut best: Option<(f64, &String)> = None;
        for (candidate, value) in names {
            let r = seqmatch::ratio(norm, candidate);
            if r > best.map_or(0.0, |(b, _)| b) {
                best = Some((r, value));
            }
        }
        best.filter(|(r, _)| *r >= min_ratio).map(|(_, v)| v)
    }

    #[test]
    fn best_match_equals_unpruned_search() {
        let text = include_str!("../../tests/fixtures/seqmatch/ratios.json");
        let cases: Vec<Case> = serde_json::from_str(text).unwrap();
        let mut names: IndexMap<String, String> = IndexMap::new();
        for case in &cases {
            for s in [&case.a, &case.b] {
                if !names.contains_key(s) {
                    let i = names.len();
                    names.insert(s.clone(), format!("v{i}"));
                }
            }
        }
        for min_ratio in [FUZZY_MIN_RATIO, 0.5] {
            for q in names.keys() {
                assert_eq!(
                    best_match(q, &names, min_ratio),
                    unpruned(q, &names, min_ratio),
                    "{q:?} at {min_ratio}"
                );
            }
        }
    }

    fn tie_names() -> IndexMap<String, String> {
        [("abce", "first"), ("abcf", "second")]
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn best_match_keeps_first_on_tie() {
        let names = tie_names();
        assert_eq!(
            best_match("abcd", &names, 0.5).map(String::as_str),
            Some("first")
        );
    }

    #[test]
    fn best_match_below_threshold_is_none() {
        let names = tie_names();
        assert_eq!(best_match("abcd", &names, FUZZY_MIN_RATIO), None);
    }
}
