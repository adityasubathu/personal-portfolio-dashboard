//! `app/services/nse_industry.py`: NSE's four-level industry taxonomy (macro sector → sector →
//! industry → basic industry), fetched per held ISIN, stored in `nse_industry_classification`
//! and pushed onto `amfi_market_cap` and `mf_scheme_breakdown`.
//!
//! Two NSE website endpoints: the equity master CSV (ISIN → symbol) and the per-symbol quote API.
//! Every URL, header and response-shape assumption about NSE lives in this file.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Map, Value, json};
use sqlx::PgConnection;

use crate::config::Config;
use crate::db::Session;
use crate::error::{AppError, AppResult};
use crate::models::mf_breakdown::NseIndustryClassification;
use crate::progress::Progress;
use crate::pycsv::{self, Dialect, decode_latin1, decode_utf8_sig, dict_value};
use crate::pyjson::{py_get, py_iter, py_str_or_none, py_strip_or_none};
use crate::services::amfi_nav::py_strip;
use crate::services::kite_client::raise_for_status;
use crate::time::now_ist;

/// NSE serves the quote API to anything with a browser User-Agent; with none it hangs.
pub const BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";
pub const ALLOWED_SERIES: [&str; 3] = ["EQ", "BE", "BZ"];
pub const NSE_REQUEST_DELAY: Duration = Duration::from_millis(400);
pub const MAX_ATTEMPTS: usize = 3;
pub const BACKOFF_SECONDS: [u64; MAX_ATTEMPTS] = [0, 2, 5];
const TIMEOUT: Duration = Duration::from_secs(30);

/// `CLASSIFICATION_LEVELS`; `Levels` holds one value per level, in this order.
pub const CLASSIFICATION_LEVELS: [&str; 4] =
    ["macro_sector", "sector", "industry", "basic_industry"];
pub const MACRO_SECTOR: usize = 0;
pub const SECTOR: usize = 1;
pub const INDUSTRY: usize = 2;
pub const BASIC_INDUSTRY: usize = 3;
pub type Levels = [Option<String>; 4];

pub const STATUS_CLASSIFIED: &str = "CLASSIFIED";
pub const STATUS_UNCLASSIFIED: &str = "UNCLASSIFIED";
pub const STATUS_API_ERROR: &str = "API_ERROR";
pub const STATUS_ISIN_MISMATCH: &str = "ISIN_MISMATCH";

/// `_CLASSIFIABLE_CATEGORIES`: categories whose rows are a listed Indian company.
pub const CLASSIFIABLE_CATEGORIES: [&str; 5] = [
    "Large Cap",
    "Mid Cap",
    "Small Cap",
    "Unclassified Equity",
    "Equity - Arbitrage",
];
/// `_RETRY_STATUSES`: rows worth another attempt next run (CLASSIFIED never is).
const RETRY_STATUSES: [&str; 3] = [STATUS_UNCLASSIFIED, STATUS_API_ERROR, STATUS_ISIN_MISMATCH];

/// The index of a level name in `CLASSIFICATION_LEVELS`.
pub fn level_index(name: &str) -> Option<usize> {
    CLASSIFICATION_LEVELS.iter().position(|l| *l == name)
}

/// One equity of the NSE master.
#[derive(Debug, Clone, PartialEq)]
pub struct MasterEntry {
    pub symbol: String,
    pub company_name: String,
    pub series: String,
}

/// `extract_classification`'s result.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Classification {
    pub levels: Levels,
    pub isin: Option<String>,
    pub company_name: Option<String>,
}

/// `_read_csv`: `csv.DictReader` rows with stripped header names and stripped values (a short
/// row's missing values are `""`; columns without a header name are dropped). UTF-8 (BOM
/// dropped), else latin-1.
fn read_csv(payload: &[u8]) -> Result<(Vec<String>, Vec<Vec<String>>), String> {
    let text = decode_utf8_sig(payload).unwrap_or_else(|_| decode_latin1(payload));
    let (records, error) = pycsv::tokenize(&text, Dialect::PythonCsv);
    if error.is_some() {
        return Err("new-line character seen in unquoted field - do you need to open the file with newline=''?".into());
    }
    let mut records = records.into_iter().map(|r| r.fields);
    let Some(header) = records.next() else {
        return Ok((Vec::new(), Vec::new()));
    };
    let header: Vec<String> = header.iter().map(|f| py_strip(f).to_string()).collect();
    let rows = records.filter(|row| !row.is_empty()).collect();
    Ok((header, rows))
}

/// `parse_equity_master`: `{isin: entry}` for EQ/BE/BZ rows with a symbol and an `IN…` ISIN
/// (which also drops NSE's `DUM…` placeholders); the first row of an ISIN wins.
pub fn parse_equity_master(payload: &[u8]) -> Result<HashMap<String, MasterEntry>, String> {
    let (header, rows) = read_csv(payload)?;
    let mut index = HashMap::new();
    if header.is_empty() {
        return Ok(index);
    }
    for row in rows {
        let value = |key: &str| {
            if key.is_empty() {
                return String::new();
            }
            py_strip(dict_value(&header, &row, key).unwrap_or("")).to_string()
        };
        let (series, isin, symbol) = (value("SERIES"), value("ISIN NUMBER"), value("SYMBOL"));
        if !ALLOWED_SERIES.contains(&series.as_str())
            || symbol.is_empty()
            || !isin.starts_with("IN")
        {
            continue;
        }
        index.entry(isin).or_insert_with(|| MasterEntry {
            symbol,
            company_name: value("NAME OF COMPANY"),
            series,
        });
    }
    Ok(index)
}

/// `extract_classification`: the four levels and identity of a quote API response, nested under
/// `equityResponse[0]` (`secInfo.industryInfo` is a string holding the Industry level). Blank
/// values are `None`. An error is the Python exception text for a payload of the wrong shape.
pub fn extract_classification(payload: &Value) -> Result<Classification, String> {
    let fallback = json!([{}]);
    let response = py_get(payload, "equityResponse")?
        .filter(|v| crate::services::kite_client::truthy(v))
        .unwrap_or(&fallback);
    let first = match response {
        Value::Array(items) => items.first().cloned().unwrap_or(Value::Null),
        Value::Object(_) => return Err("0".into()),
        Value::String(s) => Value::String(s.chars().next().map(String::from).unwrap_or_default()),
        other => {
            return Err(format!(
                "'{}' object is not subscriptable",
                crate::services::kite_client::type_name(other)
            ));
        }
    };
    let empty = json!({});
    let entry = if crate::services::kite_client::truthy(&first) {
        &first
    } else {
        &empty
    };
    let section = |key: &str| -> Result<Value, String> {
        Ok(py_get(entry, key)?
            .filter(|v| crate::services::kite_client::truthy(v))
            .cloned()
            .unwrap_or_else(|| json!({})))
    };
    let sec = section("secInfo")?;
    let meta = section("metaData")?;
    Ok(Classification {
        levels: [
            py_strip_or_none(py_get(&sec, "macro")?)?,
            py_strip_or_none(py_get(&sec, "sector")?)?,
            py_strip_or_none(py_get(&sec, "industryInfo")?)?,
            py_strip_or_none(py_get(&sec, "basicIndustry")?)?,
        ],
        isin: py_strip_or_none(py_get(&meta, "isinCode")?)?,
        company_name: py_strip_or_none(py_get(&meta, "companyName")?)?,
    })
}

/// `new_client`: browser User-Agent and headers, redirects followed, 30-second connect and read
/// timeouts.
pub fn new_client() -> AppResult<reqwest::Client> {
    use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, HeaderMap, HeaderValue};
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("*/*"));
    headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_static("en-US,en;q=0.9"));
    reqwest::Client::builder()
        .user_agent(BROWSER_UA)
        .default_headers(headers)
        .connect_timeout(TIMEOUT)
        .read_timeout(TIMEOUT)
        .build()
        .map_err(|error| AppError::Internal(error.to_string()))
}

/// Why the equity master could not be read: `Http` is an `httpx.HTTPError` (the caller skips
/// classification); `Fatal` is anything else (the job fails).
#[derive(Debug)]
pub enum MasterError {
    Http(String),
    Fatal(String),
}

/// `fetch_equity_master`.
pub async fn fetch_equity_master(
    client: &reqwest::Client,
    url: &str,
) -> Result<HashMap<String, MasterEntry>, MasterError> {
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| MasterError::Http(e.to_string()))?;
    let response = raise_for_status(response).map_err(MasterError::Http)?;
    let body = response
        .bytes()
        .await
        .map_err(|e| MasterError::Http(e.to_string()))?;
    parse_equity_master(&body).map_err(MasterError::Fatal)
}

/// `fetch_classification`: `Ok(Ok(classification))` or `Ok(Err(error text))`. A 404 is final
/// ("symbol not found on NSE"); anything else is retried with the `BACKOFF_SECONDS` waits, and
/// the last failure is the error. `Err` is a payload of the wrong shape (the job fails).
pub async fn fetch_classification(
    client: &reqwest::Client,
    url: &str,
    symbol: &str,
) -> Result<Result<Classification, String>, String> {
    let mut last_error = "unknown error".to_string();
    for backoff in BACKOFF_SECONDS {
        if backoff > 0 {
            tokio::time::sleep(Duration::from_secs(backoff)).await;
        }
        let request = client.get(url).query(&[
            ("functionName", "getSymbolData"),
            ("marketType", "N"),
            ("series", "EQ"),
            ("symbol", symbol),
        ]);
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                last_error = format!("{error:?}");
                continue;
            }
        };
        let status = response.status().as_u16();
        let body = match response.bytes().await {
            Ok(body) => body,
            Err(error) => {
                last_error = format!("{error:?}");
                continue;
            }
        };
        if status == 404 {
            return Ok(Err("symbol not found on NSE".into()));
        }
        if status != 200 {
            last_error = format!("HTTP {status}");
            continue;
        }
        match serde_json::from_slice::<Value>(&body) {
            Ok(payload) => return extract_classification(&payload).map(Ok),
            Err(error) => last_error = format!("malformed response: {error}"),
        }
    }
    Ok(Err(last_error))
}

/// `decide_status`: the row status for one fetch. The response's ISIN must be the one the symbol
/// was looked up by (a missing ISIN is not a mismatch).
pub fn decide_status(
    isin: &str,
    result: &Result<Classification, String>,
) -> (&'static str, Option<String>) {
    let result = match result {
        Err(error) => return (STATUS_API_ERROR, Some(error.clone())),
        Ok(result) => result,
    };
    if let Some(got) = result.isin.as_deref().filter(|got| *got != isin) {
        return (
            STATUS_ISIN_MISMATCH,
            Some(format!("expected {isin}, NSE returned {got}")),
        );
    }
    if result.levels.iter().any(Option::is_some) {
        return (STATUS_CLASSIFIED, None);
    }
    (
        STATUS_UNCLASSIFIED,
        Some("NSE returned no industry data".into()),
    )
}

fn classifiable_sql() -> String {
    CLASSIFIABLE_CATEGORIES
        .iter()
        .map(|c| format!("'{c}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `_held_isins`: `{isin: display name}` for every Indian equity held directly, inside a fund's
/// breakdown, or in a stored disclosure book (the first name seen wins).
async fn held_isins(conn: &mut PgConnection) -> AppResult<HashMap<String, String>> {
    let mut held: HashMap<String, String> = HashMap::new();
    let rows: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT mf_scheme_breakdown.isin, mf_scheme_breakdown.name \
         FROM mf_scheme_breakdown WHERE mf_scheme_breakdown.category IN ({}) \
         AND mf_scheme_breakdown.isin IS NOT NULL",
        classifiable_sql()
    )))
    .fetch_all(&mut *conn)
    .await?;
    for (isin, name) in rows {
        if isin.starts_with("IN") {
            held.entry(isin).or_insert(name);
        }
    }

    let books: Vec<(Value,)> =
        sqlx::query_as("SELECT mf_disclosure_book.holdings FROM mf_disclosure_book")
            .fetch_all(&mut *conn)
            .await?;
    for (holdings,) in books {
        for h in py_iter(&holdings).map_err(AppError::Internal)? {
            let isin = py_get(&h, "isin").map_err(AppError::Internal)?;
            let is_equity =
                py_get(&h, "holding_type").map_err(AppError::Internal)? == Some(&json!("equity"));
            let isin = match isin {
                Some(Value::String(s)) if is_equity && s.starts_with("IN") => s.clone(),
                Some(v)
                    if is_equity && crate::services::kite_client::truthy(v) && !v.is_string() =>
                {
                    return Err(AppError::Internal(crate::pyjson::no_attribute(
                        v,
                        "startswith",
                    )));
                }
                _ => continue,
            };
            let name = py_str_or_none(py_get(&h, "instrument").map_err(AppError::Internal)?)
                .unwrap_or_else(|| isin.clone());
            held.entry(isin).or_insert(name);
        }
    }

    let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT DISTINCT instruments.isin, instruments.name, instruments.tradingsymbol \
         FROM instruments JOIN holdings ON holdings.instrument_id = instruments.id \
         WHERE instruments.instrument_type = 'STOCK' AND instruments.isin IS NOT NULL",
    )
    .fetch_all(&mut *conn)
    .await?;
    for (isin, name, tradingsymbol) in rows {
        if isin.starts_with("IN") {
            let display = name
                .filter(|n| !n.is_empty())
                .or(tradingsymbol.filter(|s| !s.is_empty()))
                .unwrap_or_else(|| isin.clone());
            held.entry(isin).or_insert(display);
        }
    }
    Ok(held)
}

fn counts(held: usize, error: Option<String>) -> Value {
    let mut out = json!({
        "held_isins": held, "resolved": 0, "queried": 0, "classified": 0,
        "unclassified": 0, "errors": 0, "mismatched": 0, "skipped_cached": 0,
        "amfi_enriched": 0, "breakdown_backfilled": 0, "unresolved_isins": [],
    });
    if let Some(error) = error {
        out["error"] = json!(error);
    }
    out
}

/// `refresh_held_classifications`: classifies every held ISIN NSE has not classified yet
/// (CLASSIFIED rows are never fetched again; no row is deleted), pushes the levels onto
/// `amfi_market_cap` and `mf_scheme_breakdown`, and commits. With no held ISIN, or when the
/// equity master is unavailable, it returns without committing.
pub async fn refresh_held_classifications(
    session: &mut Session,
    config: &Config,
    progress: &Progress,
) -> AppResult<Value> {
    let held = held_isins(session.conn()).await?;
    if held.is_empty() {
        return Ok(counts(0, None));
    }
    let existing: HashMap<String, String> = sqlx::query_as::<_, NseIndustryClassification>(
        "SELECT nse_industry_classification.isin, nse_industry_classification.status \
         FROM nse_industry_classification",
    )
    .fetch_all(session.conn())
    .await?
    .into_iter()
    .map(|row| (row.isin, row.status))
    .collect();

    let client = new_client()?;
    let master = match fetch_equity_master(&client, &config.nse_equity_master_url).await {
        Ok(master) => master,
        Err(MasterError::Http(error)) => {
            progress.log(format!(
                "NSE equity master unavailable ({error}) — skipping classification"
            ));
            return Ok(counts(held.len(), Some(error)));
        }
        Err(MasterError::Fatal(error)) => return Err(AppError::Internal(error)),
    };
    progress.log(format!("NSE equity master: {} securities", master.len()));

    let mut sorted: Vec<&String> = held.keys().collect();
    sorted.sort();
    let mut unresolved = Vec::new();
    let mut pending: Vec<(&str, &MasterEntry)> = Vec::new();
    let mut skipped = 0;
    for isin in sorted {
        let Some(entry) = master.get(isin.as_str()) else {
            unresolved.push(json!({"isin": isin, "name": held[isin]}));
            continue;
        };
        if existing
            .get(isin.as_str())
            .is_some_and(|status| !RETRY_STATUSES.contains(&status.as_str()))
        {
            skipped += 1;
            continue;
        }
        pending.push((isin, entry));
    }
    progress.log(format!(
        "Held ISINs: {} total, {} not on NSE, {skipped} already classified, {} to fetch",
        held.len(),
        unresolved.len(),
        pending.len()
    ));

    let (mut classified, mut unclassified, mut errors, mut mismatched) = (0, 0, 0, 0);
    for (done, (isin, entry)) in pending.iter().enumerate() {
        let done = done + 1;
        let result = fetch_classification(&client, &config.nse_quote_url, &entry.symbol)
            .await
            .map_err(AppError::Internal)?;
        let (status, error_message) = decide_status(isin, &result);
        let mut levels: Levels = Default::default();
        let mut company_name = None;
        match status {
            STATUS_API_ERROR => errors += 1,
            STATUS_ISIN_MISMATCH => mismatched += 1,
            STATUS_CLASSIFIED => {
                let result = result.as_ref().expect("classified implies a result");
                levels = result.levels.clone();
                company_name = Some(
                    result
                        .company_name
                        .clone()
                        .unwrap_or_else(|| entry.company_name.clone()),
                );
                classified += 1;
            }
            _ => unclassified += 1,
        }
        store_classification(
            session.conn(),
            isin,
            entry,
            existing.contains_key(*isin),
            status,
            error_message,
            (status == STATUS_CLASSIFIED).then_some((levels, company_name)),
        )
        .await?;
        if done % 25 == 0 {
            progress.log(format!("Classified {done}/{} ISINs…", pending.len()));
        }
        tokio::time::sleep(NSE_REQUEST_DELAY).await;
    }

    let (enriched, backfilled) = apply_classifications(session.conn()).await?;
    session.commit().await?;
    progress.log(format!(
        "NSE classification: {classified} new, {unclassified} unclassified, {errors} errors, \
         {mismatched} ISIN mismatches; enriched {enriched} AMFI rows and {backfilled} holding rows"
    ));
    unresolved.sort_by(|a, b| a["isin"].as_str().cmp(&b["isin"].as_str()));
    let mut out = Map::new();
    out.insert("held_isins".into(), json!(held.len()));
    out.insert("resolved".into(), json!(held.len() - unresolved.len()));
    out.insert("queried".into(), json!(pending.len()));
    out.insert("classified".into(), json!(classified));
    out.insert("unclassified".into(), json!(unclassified));
    out.insert("errors".into(), json!(errors));
    out.insert("mismatched".into(), json!(mismatched));
    out.insert("skipped_cached".into(), json!(skipped));
    out.insert("amfi_enriched".into(), json!(enriched));
    out.insert("breakdown_backfilled".into(), json!(backfilled));
    out.insert("unresolved_isins".into(), Value::Array(unresolved));
    Ok(Value::Object(out))
}

/// One fetched ISIN's row: a new row gets `first_seen_at`; levels and company name are written
/// only when classified (an existing row keeps its old ones otherwise).
async fn store_classification(
    conn: &mut PgConnection,
    isin: &str,
    entry: &MasterEntry,
    exists: bool,
    status: &str,
    error_message: Option<String>,
    classified: Option<(Levels, Option<String>)>,
) -> AppResult<()> {
    let now = now_ist();
    if !exists {
        let (levels, company_name) = classified.unwrap_or_default();
        sqlx::query(
            "INSERT INTO nse_industry_classification (isin, symbol, company_name, series, \
             macro_sector, sector, industry, basic_industry, status, error_message, \
             first_seen_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $11)",
        )
        .bind(isin)
        .bind(&entry.symbol)
        .bind(company_name)
        .bind(&entry.series)
        .bind(&levels[MACRO_SECTOR])
        .bind(&levels[SECTOR])
        .bind(&levels[INDUSTRY])
        .bind(&levels[BASIC_INDUSTRY])
        .bind(status)
        .bind(error_message)
        .bind(now)
        .execute(conn)
        .await?;
        return Ok(());
    }
    match classified {
        Some((levels, company_name)) => {
            sqlx::query(
                "UPDATE nse_industry_classification SET symbol = $2, series = $3, status = $4, \
                 error_message = $5, macro_sector = $6, sector = $7, industry = $8, \
                 basic_industry = $9, company_name = $10, updated_at = $11 \
                 WHERE nse_industry_classification.isin = $1",
            )
            .bind(isin)
            .bind(&entry.symbol)
            .bind(&entry.series)
            .bind(status)
            .bind(error_message)
            .bind(&levels[MACRO_SECTOR])
            .bind(&levels[SECTOR])
            .bind(&levels[INDUSTRY])
            .bind(&levels[BASIC_INDUSTRY])
            .bind(company_name)
            .bind(now)
            .execute(conn)
            .await?;
        }
        None => {
            sqlx::query(
                "UPDATE nse_industry_classification SET symbol = $2, series = $3, status = $4, \
                 error_message = $5, updated_at = $6 WHERE nse_industry_classification.isin = $1",
            )
            .bind(isin)
            .bind(&entry.symbol)
            .bind(&entry.series)
            .bind(status)
            .bind(error_message)
            .bind(now)
            .execute(conn)
            .await?;
        }
    }
    Ok(())
}

/// The four level columns of a classified row.
#[derive(sqlx::FromRow)]
struct LevelRow {
    isin: String,
    macro_sector: Option<String>,
    sector: Option<String>,
    industry: Option<String>,
    basic_industry: Option<String>,
}

impl LevelRow {
    fn levels(self) -> Levels {
        [
            self.macro_sector,
            self.sector,
            self.industry,
            self.basic_industry,
        ]
    }
}

/// `load_classification_lookup`: `{isin: levels}` for every CLASSIFIED stock.
pub async fn load_classification_lookup(
    conn: &mut PgConnection,
) -> AppResult<HashMap<String, Levels>> {
    let rows: Vec<LevelRow> = sqlx::query_as(
        "SELECT nse_industry_classification.isin, nse_industry_classification.macro_sector, \
         nse_industry_classification.sector, nse_industry_classification.industry, \
         nse_industry_classification.basic_industry FROM nse_industry_classification \
         WHERE nse_industry_classification.status = 'CLASSIFIED'",
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.isin.clone(), row.levels()))
        .collect())
}

/// `load_taxonomy_parents`: for each level, `{value: ancestors}` (the ancestors' levels set,
/// the rest `None`), built from the classified rows; the first row seen for a value wins.
pub async fn load_taxonomy_parents(
    conn: &mut PgConnection,
) -> AppResult<[HashMap<String, Levels>; 4]> {
    type Row = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT DISTINCT nse_industry_classification.macro_sector, \
         nse_industry_classification.sector, nse_industry_classification.industry, \
         nse_industry_classification.basic_industry FROM nse_industry_classification \
         WHERE nse_industry_classification.status = 'CLASSIFIED'",
    )
    .fetch_all(conn)
    .await?;
    let mut parents: [HashMap<String, Levels>; 4] = Default::default();
    for (macro_sector, sector, industry, basic_industry) in rows {
        let values: Levels = [macro_sector, sector, industry, basic_industry];
        for depth in 0..CLASSIFICATION_LEVELS.len() {
            let Some(value) = values[depth].as_ref().filter(|v| !v.is_empty()) else {
                continue;
            };
            let mut ancestors: Levels = Default::default();
            for (anc, slot) in ancestors.iter_mut().enumerate().take(depth) {
                *slot = values[anc].clone().filter(|v| !v.is_empty());
            }
            if ancestors.iter().any(Option::is_some) {
                parents[depth].entry(value.clone()).or_insert(ancestors);
            }
        }
    }
    Ok(parents)
}

/// `cascade_levels`: one manually chosen value expanded to all four levels; ancestors come from
/// NSE's tree, levels below the chosen one stay `None`.
pub fn cascade_levels(parents: &[HashMap<String, Levels>; 4], level: usize, value: &str) -> Levels {
    let mut out: Levels = parents[level].get(value).cloned().unwrap_or_default();
    out[level] = Some(value.to_string());
    out
}

/// `apply_classifications`: copies every non-blank classified level onto the `amfi_market_cap`
/// and classifiable `mf_scheme_breakdown` rows with the same ISIN. Returns how many rows of each
/// matched a classified ISIN. A breakdown row's `updated_at` moves only when a value changes.
pub async fn apply_classifications(conn: &mut PgConnection) -> AppResult<(u64, u64)> {
    let set = |t: &str| {
        CLASSIFICATION_LEVELS
            .iter()
            .map(|l| format!("{l} = COALESCE(NULLIF(n.{l}, ''), {t}.{l})"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let enriched = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE amfi_market_cap a SET {} FROM nse_industry_classification n \
         WHERE n.status = 'CLASSIFIED' AND a.isin = n.isin",
        set("a")
    )))
    .execute(&mut *conn)
    .await?
    .rows_affected();
    let new_values = CLASSIFICATION_LEVELS
        .iter()
        .map(|l| format!("COALESCE(NULLIF(n.{l}, ''), b.{l})"))
        .collect::<Vec<_>>()
        .join(", ");
    let old_values = CLASSIFICATION_LEVELS
        .iter()
        .map(|l| format!("b.{l}"))
        .collect::<Vec<_>>()
        .join(", ");
    let backfilled = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE mf_scheme_breakdown b SET {}, updated_at = CASE WHEN ({new_values}) \
         IS DISTINCT FROM ({old_values}) THEN $1 ELSE b.updated_at END \
         FROM nse_industry_classification n WHERE n.status = 'CLASSIFIED' AND b.isin = n.isin \
         AND b.category IN ({})",
        set("b"),
        classifiable_sql()
    )))
    .bind(now_ist())
    .execute(&mut *conn)
    .await?
    .rows_affected();
    Ok((enriched, backfilled))
}

#[cfg(test)]
mod tests {
    //! `tests/test_nse_industry.py` (the `nse_industry` cases) and the `cascade_levels` cases of
    //! `tests/test_taxonomy_overrides.py`.
    use super::*;

    const MASTER: &[u8] = b"SYMBOL,NAME OF COMPANY, SERIES, DATE OF LISTING, PAID UP VALUE, MARKET LOT, ISIN NUMBER, FACE VALUE\n\
VENUSPIPES,Venus Pipes & Tubes Limited,EQ,24-05-2022,10,1,INE00BK01011,10\n\
KAMDHENU,Kamdhenu Limited,BE,10-11-2005,1,1,INE390H01020,1\n\
DUMMYHEG,Dummy HEG Ltd.,EQ,01-01-2020,10,1,DUM545A01024,10\n\
SMEONE,Some SME Limited,SM,01-01-2023,10,1,INE111A01011,10\n";

    #[test]
    fn indexes_allowed_series_by_isin() {
        let index = parse_equity_master(MASTER).unwrap();
        assert_eq!(index["INE00BK01011"].symbol, "VENUSPIPES");
        assert_eq!(index["INE390H01020"].series, "BE");
        assert_eq!(
            index["INE00BK01011"].company_name,
            "Venus Pipes & Tubes Limited"
        );
    }

    #[test]
    fn skips_placeholder_isins_and_other_series() {
        let index = parse_equity_master(MASTER).unwrap();
        assert!(!index.contains_key("DUM545A01024"));
        assert!(!index.contains_key("INE111A01011"));
        assert_eq!(index.len(), 2);
    }

    #[test]
    fn handles_empty_payload() {
        assert!(parse_equity_master(b"").unwrap().is_empty());
        assert!(parse_equity_master(b"\nSYMBOL\n").unwrap().is_empty());
    }

    #[test]
    fn first_row_of_an_isin_wins_and_short_rows_are_blank() {
        let master = b"SYMBOL, SERIES, ISIN NUMBER,NAME OF COMPANY\nAAA,EQ,INE1,First\nBBB,EQ,INE1,Second\nCCC,EQ,INE2\n";
        let index = parse_equity_master(master).unwrap();
        assert_eq!(index["INE1"].symbol, "AAA");
        assert_eq!(index["INE2"].company_name, "");
    }

    #[test]
    fn maps_all_four_levels() {
        let out = extract_classification(&json!({"equityResponse": [{
            "secInfo": {"macro": "Industrials", "sector": "Capital Goods",
                        "industryInfo": "Electrical Equipment", "basicIndustry": "Heavy Electrical Equipment"},
            "metaData": {"isinCode": "INE921L01032", "companyName": "Powerica Limited"},
        }]}))
        .unwrap();
        assert_eq!(
            out,
            Classification {
                levels: [
                    Some("Industrials".into()),
                    Some("Capital Goods".into()),
                    Some("Electrical Equipment".into()),
                    Some("Heavy Electrical Equipment".into()),
                ],
                isin: Some("INE921L01032".into()),
                company_name: Some("Powerica Limited".into()),
            }
        );
    }

    #[test]
    fn blank_and_missing_fields_become_none() {
        let out =
            extract_classification(&json!({"equityResponse": [{"secInfo": {"macro": "  "}}]}))
                .unwrap();
        assert_eq!(out.levels[MACRO_SECTOR], None);
        assert_eq!(out.levels[BASIC_INDUSTRY], None);
        assert_eq!(out.isin, None);
    }

    #[test]
    fn empty_response_does_not_raise() {
        assert_eq!(
            extract_classification(&json!({})).unwrap(),
            Classification::default()
        );
        assert_eq!(
            extract_classification(&json!({"equityResponse": []})).unwrap(),
            Classification::default()
        );
    }

    #[test]
    fn wrongly_shaped_payloads_raise_python_errors() {
        assert_eq!(
            extract_classification(&json!([])).unwrap_err(),
            "'list' object has no attribute 'get'"
        );
        assert_eq!(
            extract_classification(&json!({"equityResponse": {"a": 1}})).unwrap_err(),
            "0"
        );
        assert_eq!(
            extract_classification(&json!({"equityResponse": 5})).unwrap_err(),
            "'int' object is not subscriptable"
        );
        assert_eq!(
            extract_classification(&json!({"equityResponse": [{"secInfo": {"macro": 3}}]}))
                .unwrap_err(),
            "'int' object has no attribute 'strip'"
        );
    }

    fn classification(levels: [Option<&str>; 4], isin: Option<&str>) -> Classification {
        Classification {
            levels: levels.map(|l| l.map(str::to_string)),
            isin: isin.map(str::to_string),
            company_name: None,
        }
    }

    #[test]
    fn error_yields_api_error_with_error_text() {
        let (status, message) = decide_status("INE009A01021", &Err("HTTP 500".into()));
        assert_eq!(status, STATUS_API_ERROR);
        assert_eq!(message.as_deref(), Some("HTTP 500"));
    }

    #[test]
    fn isin_mismatch_names_both_isins() {
        let result = classification([Some("x"); 4], Some("INE999Z01099"));
        let (status, message) = decide_status("INE009A01021", &Ok(result));
        assert_eq!(status, STATUS_ISIN_MISMATCH);
        let message = message.unwrap();
        assert!(message.contains("INE009A01021") && message.contains("INE999Z01099"));
    }

    #[test]
    fn all_four_levels_yields_classified() {
        let result = classification(
            [
                Some("Information Technology"),
                Some("Information Technology"),
                Some("IT - Software"),
                Some("Computers - Software & Consulting"),
            ],
            Some("INE009A01021"),
        );
        assert_eq!(
            decide_status("INE009A01021", &Ok(result)),
            (STATUS_CLASSIFIED, None)
        );
    }

    #[test]
    fn no_levels_yields_unclassified() {
        let result = classification([None; 4], Some("INE009A01021"));
        assert_eq!(
            decide_status("INE009A01021", &Ok(result)).0,
            STATUS_UNCLASSIFIED
        );
    }

    #[test]
    fn missing_isin_is_not_a_mismatch() {
        let result = classification(
            [
                Some("Industrials"),
                Some("Capital Goods"),
                Some("Electrical Equipment"),
                Some("Heavy Electrical Equipment"),
            ],
            None,
        );
        assert_eq!(
            decide_status("INE009A01021", &Ok(result)).0,
            STATUS_CLASSIFIED
        );
    }

    fn parents() -> [HashMap<String, Levels>; 4] {
        let levels = |values: [Option<&str>; 4]| values.map(|v| v.map(str::to_string));
        let mut parents: [HashMap<String, Levels>; 4] = Default::default();
        parents[SECTOR].insert(
            "Metals & Mining".into(),
            levels([Some("Commodities"), None, None, None]),
        );
        parents[INDUSTRY].insert(
            "Diversified Metals".into(),
            levels([Some("Commodities"), Some("Metals & Mining"), None, None]),
        );
        parents[BASIC_INDUSTRY].insert(
            "Copper".into(),
            levels([
                Some("Commodities"),
                Some("Metals & Mining"),
                Some("Diversified Metals"),
                None,
            ]),
        );
        parents
    }

    #[test]
    fn cascade_fills_ancestors_and_leaves_descendants_unknown() {
        assert_eq!(
            cascade_levels(&parents(), INDUSTRY, "Diversified Metals"),
            [
                Some("Commodities".to_string()),
                Some("Metals & Mining".to_string()),
                Some("Diversified Metals".to_string()),
                None
            ]
        );
    }

    #[test]
    fn cascade_basic_industry_fills_all_four() {
        let out = cascade_levels(&parents(), BASIC_INDUSTRY, "Copper");
        assert!(out.iter().all(Option::is_some));
        assert_eq!(out[MACRO_SECTOR].as_deref(), Some("Commodities"));
    }

    #[test]
    fn cascade_macro_has_no_ancestors() {
        assert_eq!(
            cascade_levels(&parents(), MACRO_SECTOR, "Commodities"),
            [Some("Commodities".to_string()), None, None, None]
        );
    }

    #[test]
    fn cascade_unknown_value_still_sets_its_own_level() {
        let out = cascade_levels(&parents(), SECTOR, "Something NSE Never Told Us");
        assert_eq!(out[SECTOR].as_deref(), Some("Something NSE Never Told Us"));
        assert_eq!(out[MACRO_SECTOR], None);
    }

    /// `TestMergeSemantics`: folding cascades for one company, later non-blank values winning.
    fn merge(cascades: &[Levels]) -> Levels {
        let mut entry: Levels = Default::default();
        for cascade in cascades {
            for (slot, value) in entry.iter_mut().zip(cascade) {
                if value.as_deref().is_some_and(|v| !v.is_empty()) {
                    *slot = value.clone();
                }
            }
        }
        entry
    }

    #[test]
    fn two_saves_at_different_levels_both_survive() {
        let first = cascade_levels(&parents(), SECTOR, "Metals & Mining");
        let second = cascade_levels(&parents(), BASIC_INDUSTRY, "Copper");
        let merged = merge(&[first, second]);
        assert_eq!(merged[SECTOR].as_deref(), Some("Metals & Mining"));
        assert_eq!(merged[BASIC_INDUSTRY].as_deref(), Some("Copper"));
        assert_eq!(merged[INDUSTRY].as_deref(), Some("Diversified Metals"));
    }

    #[test]
    fn blank_value_is_skipped() {
        let merged = merge(&[[None, Some("Metals & Mining".to_string()), None, None]]);
        assert_eq!(merged[SECTOR].as_deref(), Some("Metals & Mining"));
        assert_eq!(merged[MACRO_SECTOR], None);
    }

    #[test]
    fn level_names_resolve_to_indices() {
        assert_eq!(level_index("macro_sector"), Some(MACRO_SECTOR));
        assert_eq!(level_index("basic_industry"), Some(BASIC_INDUSTRY));
        assert_eq!(level_index("nonsense"), None);
    }
}
