//! `app/services/mf_ingest.py`: AMFI's market-cap list (`amfi_market_cap` and
//! `company_master.csv`), the OpenFin disclosure ingest into `mf_scheme_breakdown`, and the
//! company-name normalisation and AMFI lookups that classify every equity holding.

use std::collections::HashMap;
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::{Captures, Regex};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;

use crate::error::AppResult;
use crate::models::mf_breakdown::{
    AMFI_MARKET_CAP_COLUMNS, AmfiMarketCap, EQUITY_SECTOR_OVERRIDE_COLUMNS, EquityCategoryOverride,
    EquitySectorOverride,
};
use crate::num::py_sum;
use crate::pyjson::{no_attribute, py_get, py_iter};
use crate::services::amfi_nav::py_strip;
use crate::services::kite_client::{py_float_value, truthy, type_name};
use crate::services::nse_industry::{BASIC_INDUSTRY, INDUSTRY, Levels, MACRO_SECTOR, SECTOR};
use crate::services::seqmatch;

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
        match best_match(&norm, &self.amfi_by_name) {
            Some((ratio, cat)) if ratio >= 0.85 && !cat.is_empty() => cat.clone(),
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
        match best_match(&norm, &self.amfi_name_sector) {
            Some((ratio, sector)) if ratio >= 0.85 => Some(sector.clone()),
            _ => None,
        }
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

/// The first entry with the highest `SequenceMatcher` ratio above 0, in map order.
fn best_match<'a>(norm: &str, names: &'a IndexMap<String, String>) -> Option<(f64, &'a String)> {
    let mut best: Option<(f64, &String)> = None;
    for (candidate, value) in names {
        let ratio = seqmatch::ratio(norm, candidate);
        if ratio > best.map_or(0.0, |(r, _)| r) {
            best = Some((ratio, value));
        }
    }
    best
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
}
