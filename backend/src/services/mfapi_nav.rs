//! `app/services/mfapi_nav.py`: NAV history from mfapi.in or finapi for every MF/ETF ever traded
//! or NAV-tracked (incremental after the first backfill), the MF holdings priced from the newest
//! stored NAV, and the NAV-tracked instrument list.
//!
//! Scheme codes come from AMFI's feed by ISIN. Fetches run concurrently (4 at a time for
//! mfapi.in, one at a time for finapi); the database is written afterwards, in one transaction.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use tokio::sync::Semaphore;

use crate::config::Config;
use crate::db::Session;
use crate::error::{AppError, AppResult};
use crate::models::instrument::Instrument;
use crate::num::{exact_decimal, py_float, to_f64};
use crate::progress::Progress;
use crate::schemas::mf::NavTrackedInstrument;
use crate::services::amfi_nav::{self, non_empty, price_holding};
use crate::services::kite_client::{py_float_value, raise_for_status, truthy, type_name};
use crate::time::{iso_date, now_ist, py_strptime_date, today};

/// The two history sources of the `mf_nav_history` job (`amfi` is `amfi_nav::sync_mf_navs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Mfapi,
    Finapi,
}

impl Source {
    /// The name in the job's params and in failure lines.
    pub fn name(self) -> &'static str {
        match self {
            Self::Mfapi => "mfapi",
            Self::Finapi => "finapi",
        }
    }

    /// `NAV_SOURCE_LABELS`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Mfapi => "mfapi.in",
            Self::Finapi => "FinAPI",
        }
    }

    /// mfapi.in is rate-limited; finapi's free tier allows 30 requests a minute per endpoint.
    fn concurrency(self) -> usize {
        match self {
            Self::Mfapi => 4,
            Self::Finapi => 1,
        }
    }
}

/// `resolve_scheme_codes`' result.
#[derive(Debug, Default)]
pub struct Resolved {
    pub resolved: usize,
    pub already_had: usize,
    pub unresolved: Vec<String>,
}

/// One fund of `sync_nav_history`'s `per_fund`.
#[derive(Debug, Serialize)]
pub struct FundSync {
    pub symbol: Option<String>,
    pub rows_added: u64,
    pub latest_nav_date: Option<String>,
    pub held: bool,
}

/// `sync_nav_history`'s result, keys in Python's order.
#[derive(Debug, Serialize)]
pub struct NavHistorySync {
    pub funds_synced: usize,
    pub rows_added: u64,
    pub latest_nav_date: Option<String>,
    pub resolved_scheme_codes: usize,
    pub unresolved: Vec<String>,
    pub failed: Vec<String>,
    pub per_fund: Vec<FundSync>,
}

/// One fetched NAV: date and value.
pub type NavRow = (NaiveDate, f64);

/// Why a fetch produced no rows. `Http` is any `httpx.HTTPError` (the fund is reported as failed
/// and the job goes on); `Fatal` is anything else Python lets escape `asyncio.gather` (the job
/// fails).
#[derive(Debug)]
pub enum FetchError {
    Http(String),
    Fatal(AppError),
}

impl From<AppError> for FetchError {
    fn from(error: AppError) -> Self {
        Self::Fatal(error)
    }
}

const FUND_COLUMNS: &str = "instruments.id, instruments.isin, instruments.tradingsymbol, \
     instruments.exchange, instruments.instrument_type, instruments.name, \
     instruments.amfi_scheme_code, instruments.kite_instrument_token, instruments.created_at, \
     instruments.updated_at";

/// Every MF/ETF the user has ever traded or NAV-tracks (no `ORDER BY`, like Python).
async fn traded_or_tracked_funds(conn: &mut PgConnection) -> AppResult<Vec<Instrument>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {FUND_COLUMNS} FROM instruments \
         WHERE (instruments.id IN (SELECT DISTINCT trades.instrument_id FROM trades) \
         OR instruments.id IN (SELECT nav_tracked_instruments.instrument_id \
         FROM nav_tracked_instruments)) AND instruments.instrument_type IN ('MF', 'ETF')"
    )))
    .fetch_all(conn)
    .await?)
}

/// `resolve_scheme_codes`: stores AMFI's scheme code on every traded or tracked MF/ETF that has
/// none and whose ISIN is in the feed. The feed is fetched only when some fund needs a code; the
/// session is committed only then, as Python's `db.commit()` is.
pub async fn resolve_scheme_codes(
    session: &mut Session,
    http: &reqwest::Client,
    amfi_url: &str,
) -> AppResult<Resolved> {
    let funds = traded_or_tracked_funds(session.conn()).await?;
    let needed: Vec<&Instrument> = funds
        .iter()
        .filter(|fund| non_empty(fund.amfi_scheme_code.as_deref()).is_none())
        .collect();
    let already_had = funds.len() - needed.len();
    if needed.is_empty() {
        return Ok(Resolved {
            already_had,
            ..Resolved::default()
        });
    }
    let navs = amfi_nav::fetch_navs(http, amfi_url).await?;
    let mut resolved = 0;
    let mut unresolved = Vec::new();
    for fund in needed {
        let code = non_empty(fund.isin.as_deref())
            .and_then(|isin| navs.get(isin))
            .map(|entry| entry.scheme_code.as_str())
            .filter(|code| !code.is_empty());
        let Some(code) = code else {
            unresolved.push(format!(
                "{} ({})",
                non_empty(fund.tradingsymbol.as_deref()).unwrap_or("?"),
                non_empty(fund.isin.as_deref()).unwrap_or("no ISIN")
            ));
            continue;
        };
        sqlx::query(
            "UPDATE instruments SET amfi_scheme_code = $2, updated_at = $3 \
             WHERE instruments.id = $1",
        )
        .bind(fund.id)
        .bind(code)
        .bind(now_ist())
        .execute(session.conn())
        .await?;
        resolved += 1;
    }
    session.commit().await?;
    Ok(Resolved {
        resolved,
        already_had,
        unresolved,
    })
}

async fn get_json(request: reqwest::RequestBuilder) -> Result<Value, FetchError> {
    let response = request
        .send()
        .await
        .map_err(|e| FetchError::Http(e.to_string()))?;
    let response = raise_for_status(response).map_err(FetchError::Http)?;
    let body = response
        .bytes()
        .await
        .map_err(|e| FetchError::Http(e.to_string()))?;
    serde_json::from_slice(&body).map_err(|e| FetchError::Fatal(AppError::Upstream(e.to_string())))
}

/// `fetch_history`: mfapi.in's NAVs for a scheme, from `start` when given.
pub async fn fetch_history(
    http: &reqwest::Client,
    base: &str,
    scheme_code: &str,
    start: Option<NaiveDate>,
) -> Result<Vec<NavRow>, FetchError> {
    let mut request = http.get(format!("{base}/{scheme_code}"));
    if let Some(start) = start {
        request = request.query(&[("startDate", iso_date(start))]);
    }
    Ok(mfapi_rows(&get_json(request).await?)?)
}

/// `fetch_history_finapi`: finapi's NAVs by ISIN when there is one, else by scheme code, from
/// `start` (default 2000-01-01) to today (finapi 500s without `endDate`).
pub async fn fetch_history_finapi(
    http: &reqwest::Client,
    base: &str,
    scheme_code: &str,
    isin: Option<&str>,
    start: Option<NaiveDate>,
) -> Result<Vec<NavRow>, FetchError> {
    let start = start.unwrap_or(NaiveDate::from_ymd_opt(2000, 1, 1).expect("valid date"));
    let url = match isin {
        Some(isin) => format!("{base}/isin/{isin}/nav"),
        None => format!("{base}/scheme-code/{scheme_code}/nav"),
    };
    let request = http.get(url).query(&[
        ("startDate", iso_date(start)),
        ("endDate", iso_date(today())),
    ]);
    Ok(finapi_rows(&get_json(request).await?)?)
}

/// Python's `TypeError` / `AttributeError` texts for a payload of the wrong shape.
fn shape_error(message: String) -> AppError {
    AppError::Upstream(message)
}

fn no_get(value: &Value) -> AppError {
    shape_error(format!(
        "'{}' object has no attribute 'get'",
        type_name(value)
    ))
}

/// `for item in value`: the items of a list; Python iterates a dict's keys and a string's
/// characters, which the caller then indexes with a string key (a `TypeError`).
fn items(value: &Value) -> AppResult<&[Value]> {
    match value {
        Value::Array(items) => Ok(items),
        Value::Object(map) if map.is_empty() => Ok(&[]),
        Value::String(s) if s.is_empty() => Ok(&[]),
        Value::Object(_) | Value::String(_) => Err(shape_error(
            "string indices must be integers, not 'str'".into(),
        )),
        other => Err(shape_error(format!(
            "'{}' object is not iterable",
            type_name(other)
        ))),
    }
}

/// `item[key]` on a list item: `None` for a missing key (Python's `KeyError`, skipped).
fn field<'a>(item: &'a Value, key: &str) -> AppResult<Option<&'a Value>> {
    match item {
        Value::Object(map) => Ok(map.get(key)),
        Value::Array(_) => Err(shape_error(
            "list indices must be integers or slices, not str".into(),
        )),
        Value::String(_) => Err(shape_error(
            "string indices must be integers, not 'str'".into(),
        )),
        other => Err(shape_error(format!(
            "'{}' object is not subscriptable",
            type_name(other)
        ))),
    }
}

/// `float(value)`: `None` for an unparseable string (Python's `ValueError`, skipped); a value of
/// another type that `float()` rejects is a `TypeError`.
fn nav_value(value: &Value) -> AppResult<Option<f64>> {
    match value {
        Value::String(s) => Ok(py_float(s)),
        other => py_float_value(other).map(Some).map_err(shape_error),
    }
}

/// The row loop of `fetch_history`.
fn mfapi_rows(payload: &Value) -> AppResult<Vec<NavRow>> {
    let Value::Object(map) = payload else {
        return Err(no_get(payload));
    };
    if map.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        return Ok(Vec::new());
    }
    let data = match map.get("data") {
        Some(data) if truthy(data) => items(data)?,
        _ => &[],
    };
    let mut rows = Vec::new();
    for item in data {
        let Some(date) = field(item, "date")? else {
            continue;
        };
        let Value::String(date) = date else {
            return Err(shape_error(format!(
                "strptime() argument 1 must be str, not {}",
                type_name(date)
            )));
        };
        let Some(date) = py_strptime_date(date, "%d-%m-%Y") else {
            continue;
        };
        let Some(nav) = field(item, "nav")? else {
            continue;
        };
        if let Some(nav) = nav_value(nav)? {
            rows.push((date, nav));
        }
    }
    Ok(rows)
}

/// The row loop of `fetch_history_finapi`.
fn finapi_rows(payload: &Value) -> AppResult<Vec<NavRow>> {
    let Value::Object(map) = payload else {
        return Err(no_get(payload));
    };
    if map.get("status").and_then(Value::as_str) != Some("success") {
        return Ok(Vec::new());
    }
    let history = match map.get("data") {
        None => return Ok(Vec::new()),
        Some(Value::Object(data)) => match data.get("navHistory") {
            None => return Ok(Vec::new()),
            Some(history) => items(history)?,
        },
        Some(other) => return Err(no_get(other)),
    };
    let mut rows = Vec::new();
    for item in history {
        let Some(date) = field(item, "navDate")? else {
            continue;
        };
        let Value::String(date) = date else {
            return Err(shape_error("fromisoformat: argument must be str".into()));
        };
        let Some(date) = py_date_fromisoformat(date) else {
            continue;
        };
        let Some(nav) = field(item, "nav")? else {
            continue;
        };
        if let Some(nav) = nav_value(nav)? {
            rows.push((date, nav));
        }
    }
    Ok(rows)
}

/// `date.fromisoformat` for its calendar forms `YYYY-MM-DD` and `YYYYMMDD` (the ISO week forms
/// it also accepts are not parsed).
pub(crate) fn py_date_fromisoformat(text: &str) -> Option<NaiveDate> {
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let (year, month, day) = match text.len() {
        10 if text.as_bytes()[4] == b'-' && text.as_bytes()[7] == b'-' => {
            (text.get(0..4)?, text.get(5..7)?, text.get(8..10)?)
        }
        8 => (text.get(0..4)?, text.get(4..6)?, text.get(6..8)?),
        _ => return None,
    };
    if !(digits(year) && digits(month) && digits(day)) {
        return None;
    }
    NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
}

/// The shared state of the concurrent fetches: Python's `done` counter and `failed` list.
struct Tally<'a> {
    total: usize,
    done: AtomicUsize,
    failed: Mutex<Vec<String>>,
    progress: &'a Progress,
}

impl Tally<'_> {
    /// `_report`.
    fn report(&self, message: String) {
        let done = self.done.fetch_add(1, Ordering::SeqCst) + 1;
        self.progress
            .log(format!("[{done}/{}] {message}", self.total));
    }

    fn fail(&self, line: String) {
        self.failed.lock().expect("failed list poisoned").push(line);
    }
}

/// `_fetch`: one fund's rows, `None` when it has no scheme code or the fetch failed over HTTP.
async fn fetch_fund(
    http: &reqwest::Client,
    config: &Config,
    source: Source,
    fund: &Instrument,
    latest: Option<NaiveDate>,
    semaphore: &Semaphore,
    tally: &Tally<'_>,
) -> AppResult<Option<Vec<NavRow>>> {
    let code = non_empty(fund.amfi_scheme_code.as_deref());
    let label = non_empty(fund.tradingsymbol.as_deref())
        .or(code)
        .unwrap_or("?");
    let Some(code) = code else {
        tally.fail(format!(
            "{label}: no AMFI scheme_code (ISIN not in AMFI feed)"
        ));
        tally.report(format!("{label} — failed"));
        return Ok(None);
    };
    // startDate is inclusive on both sources: ask from the day after the newest stored NAV.
    let start = latest.and_then(|date| date.succ_opt());
    let permit = semaphore
        .acquire()
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?;
    let fetched = match source {
        Source::Finapi => {
            let isin = non_empty(fund.isin.as_deref());
            fetch_history_finapi(http, &config.finapi_base_url, code, isin, start).await
        }
        Source::Mfapi => fetch_history(http, &config.mfapi_base_url, code, start).await,
    };
    drop(permit);
    match fetched {
        Ok(rows) => {
            tally.report(format!("{label} — fetched {} row(s)", rows.len()));
            Ok(Some(rows))
        }
        Err(FetchError::Http(error)) => {
            tally.fail(format!("{label}: {}: {error}", source.name()));
            tally.report(format!("{label} — failed"));
            Ok(None)
        }
        Err(FetchError::Fatal(error)) => Err(error),
    }
}

#[derive(sqlx::FromRow)]
struct FundHolding {
    id: i32,
    instrument_id: i32,
    quantity: Decimal,
    total_cost: Option<Decimal>,
}

#[derive(sqlx::FromRow)]
struct LatestNav {
    nav_date: NaiveDate,
    nav: Decimal,
}

/// `_store_rows`: inserts the fetched rows (existing dates are kept), then prices the holding
/// from the newest stored NAV (not for ETFs, whose price is the exchange LTP; not for sold-out
/// funds, which have no holding). Returns `(rows_added, latest_nav_date)`.
async fn store_rows(
    conn: &mut PgConnection,
    fund: &Instrument,
    holding: Option<&FundHolding>,
    rows: &[NavRow],
) -> AppResult<(u64, Option<NaiveDate>)> {
    let mut rows_added = 0;
    if !rows.is_empty() {
        let dates: Vec<NaiveDate> = rows.iter().map(|(date, _)| *date).collect();
        let navs: Vec<String> = rows.iter().map(|(_, nav)| exact_decimal(*nav)).collect();
        rows_added = sqlx::query(
            "INSERT INTO nav_history (instrument_id, nav_date, nav, created_at) \
             SELECT $1, t.nav_date, t.nav::numeric, $4 \
             FROM unnest($2::date[], $3::text[]) WITH ORDINALITY AS t(nav_date, nav, n) \
             ORDER BY t.n \
             ON CONFLICT (instrument_id, nav_date) DO NOTHING",
        )
        .bind(fund.id)
        .bind(dates)
        .bind(navs)
        .bind(now_ist())
        .execute(&mut *conn)
        .await?
        .rows_affected();
    }
    let latest: Option<LatestNav> = sqlx::query_as(
        "SELECT nav_history.nav_date, nav_history.nav FROM nav_history \
         WHERE nav_history.instrument_id = $1 ORDER BY nav_history.nav_date DESC LIMIT 1",
    )
    .bind(fund.id)
    .fetch_optional(&mut *conn)
    .await?;
    let Some(latest) = latest else {
        return Ok((rows_added, None));
    };
    if let Some(holding) = holding
        && fund.instrument_type != "ETF"
    {
        price_holding(
            conn,
            holding.id,
            holding.quantity,
            holding.total_cost,
            to_f64(latest.nav),
            latest.nav_date,
        )
        .await?;
    }
    Ok((rows_added, Some(latest.nav_date)))
}

/// `sync_nav_history`: resolves scheme codes, fetches every traded or tracked fund's NAVs since
/// its newest stored date, stores them and prices the MF holdings. A fund without a scheme code
/// or whose fetch fails over HTTP is listed in `failed`; any other fetch problem fails the sync.
pub async fn sync_nav_history(
    pool: &PgPool,
    config: &Config,
    source: Source,
    progress: &Progress,
) -> AppResult<NavHistorySync> {
    let http = amfi_nav::http_client()?;
    let resolved = {
        let mut session = Session::begin(pool).await?;
        resolve_scheme_codes(&mut session, &http, &config.amfi_nav_url).await?
    };
    let funds = traded_or_tracked_funds(&mut *pool.acquire().await?).await?;
    let holdings: HashMap<i32, FundHolding> = sqlx::query_as::<_, FundHolding>(
        "SELECT holdings.id, holdings.instrument_id, holdings.quantity, holdings.total_cost \
         FROM holdings WHERE holdings.instrument_id IS NOT NULL",
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|holding| (holding.instrument_id, holding))
    .collect();
    let ids: Vec<i32> = funds.iter().map(|fund| fund.id).collect();
    let latest: HashMap<i32, NaiveDate> = sqlx::query_as::<_, (i32, NaiveDate)>(
        "SELECT nav_history.instrument_id, max(nav_history.nav_date) FROM nav_history \
         WHERE nav_history.instrument_id = ANY($1) GROUP BY nav_history.instrument_id",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();

    let tally = Tally {
        total: funds.len(),
        done: AtomicUsize::new(0),
        failed: Mutex::new(Vec::new()),
        progress,
    };
    let semaphore = Semaphore::new(source.concurrency());
    let fetched = futures::future::try_join_all(funds.iter().map(|fund| {
        let latest = latest.get(&fund.id).copied();
        fetch_fund(&http, config, source, fund, latest, &semaphore, &tally)
    }))
    .await?;
    let failed = tally.failed.into_inner().expect("failed list poisoned");

    let mut per_fund = Vec::new();
    let mut rows_added = 0;
    let mut latest_nav_date: Option<NaiveDate> = None;
    let mut tx = pool.begin().await?;
    for (fund, rows) in funds.iter().zip(fetched) {
        let Some(rows) = rows else {
            continue;
        };
        let holding = holdings.get(&fund.id);
        let (added, latest) = store_rows(&mut tx, fund, holding, &rows).await?;
        rows_added += added;
        per_fund.push(FundSync {
            symbol: non_empty(fund.tradingsymbol.as_deref())
                .map(str::to_string)
                .or_else(|| fund.amfi_scheme_code.clone()),
            rows_added: added,
            latest_nav_date: latest.map(iso_date),
            held: holding.is_some(),
        });
        if let Some(date) = latest
            && latest_nav_date.is_none_or(|current| date > current)
        {
            latest_nav_date = Some(date);
        }
    }
    tx.commit().await?;

    Ok(NavHistorySync {
        funds_synced: per_fund.len(),
        rows_added,
        latest_nav_date: latest_nav_date.map(iso_date),
        resolved_scheme_codes: resolved.resolved,
        unresolved: resolved.unresolved,
        failed,
        per_fund,
    })
}

/// `get_nav_tracked_instruments`: the NAV-tracked instruments by name; `name` falls back to the
/// symbol, then the ISIN.
pub async fn get_nav_tracked_instruments(pool: &PgPool) -> AppResult<Vec<NavTrackedInstrument>> {
    let rows: Vec<Instrument> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {FUND_COLUMNS} FROM nav_tracked_instruments \
         JOIN instruments ON nav_tracked_instruments.instrument_id = instruments.id \
         ORDER BY instruments.name"
    )))
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|i| NavTrackedInstrument {
            instrument_id: i.id,
            name: non_empty(i.name.as_deref())
                .or(non_empty(i.tradingsymbol.as_deref()))
                .map(str::to_string)
                .or(i.isin.clone()),
            isin: i.isin,
            instrument_type: i.instrument_type,
        })
        .collect())
}

/// `remove_nav_tracked_instrument`: stops tracking the instrument; one that was never traded is
/// deleted with its NAV history (whether or not it was tracked). A foreign key that still points
/// at it fails the whole call.
pub async fn remove_nav_tracked_instrument(pool: &PgPool, instrument_id: i32) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    let has_trades: Option<i32> =
        sqlx::query_scalar("SELECT trades.id FROM trades WHERE trades.instrument_id = $1 LIMIT 1")
            .bind(instrument_id)
            .fetch_optional(&mut *tx)
            .await?;
    sqlx::query(
        "DELETE FROM nav_tracked_instruments WHERE nav_tracked_instruments.instrument_id = $1",
    )
    .bind(instrument_id)
    .execute(&mut *tx)
    .await?;
    if has_trades.is_none() {
        sqlx::query("DELETE FROM nav_history WHERE nav_history.instrument_id = $1")
            .bind(instrument_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM instruments WHERE instruments.id = $1")
            .bind(instrument_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn fixture(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/mf_nav/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn message(result: AppResult<Vec<NavRow>>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn mfapi_real_response() {
        let rows = mfapi_rows(&fixture("mfapi_114984.json")).unwrap();
        assert_eq!(rows.len(), 114);
        assert_eq!(rows[0], (date(2026, 12, 18), 251.2424));
        assert_eq!(rows[113], (date(2026, 7, 7), 270.7119));
    }

    #[test]
    fn mfapi_edge_rows_match_python() {
        // fetch_history() on mfapi_edge.json, served by a mock
        assert_eq!(
            mfapi_rows(&fixture("mfapi_edge.json")).unwrap(),
            [
                (date(2026, 12, 19), 103.1),
                (date(2026, 12, 18), 102.4703),
                (date(2026, 12, 18), 999.0),
                (date(2026, 12, 14), 100.25),
                (date(2026, 7, 6), 44.5),
            ]
        );
        assert!(mfapi_rows(&fixture("mfapi_fail.json")).unwrap().is_empty());
        assert!(
            mfapi_rows(&fixture("mfapi_unknown_code.json"))
                .unwrap()
                .is_empty()
        );
        assert!(
            mfapi_rows(&json!({"status": "SUCCESS", "data": null}))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn mfapi_shape_errors_match_python() {
        assert_eq!(
            message(mfapi_rows(&fixture("mfapi_null_nav.json"))),
            "float() argument must be a string or a real number, not 'NoneType'"
        );
        assert_eq!(
            message(mfapi_rows(&json!([1]))),
            "'list' object has no attribute 'get'"
        );
        assert_eq!(
            message(mfapi_rows(&json!({"status": "SUCCESS", "data": 5}))),
            "'int' object is not iterable"
        );
        assert_eq!(
            message(mfapi_rows(&json!({"status": "SUCCESS", "data": {"a": 1}}))),
            "string indices must be integers, not 'str'"
        );
        assert_eq!(
            message(mfapi_rows(&json!({"status": "SUCCESS", "data": [null]}))),
            "'NoneType' object is not subscriptable"
        );
        assert_eq!(
            message(mfapi_rows(
                &json!({"status": "SUCCESS", "data": [{"date": 5}]})
            )),
            "strptime() argument 1 must be str, not int"
        );
    }

    #[test]
    fn finapi_edge_rows_match_python() {
        // fetch_history_finapi() on finapi_edge.json, served by a mock
        assert_eq!(
            finapi_rows(&fixture("finapi_edge.json")).unwrap(),
            [
                (date(2026, 12, 19), 252.5),
                (date(2026, 12, 18), 251.2424),
                (date(2026, 12, 15), 240.0),
                (date(2026, 7, 6), 179.5),
            ]
        );
        assert_eq!(
            finapi_rows(&fixture("finapi_INF204KB17I5.json"))
                .unwrap()
                .len(),
            114
        );
        assert!(
            finapi_rows(&fixture("finapi_error_status.json"))
                .unwrap()
                .is_empty()
        );
        assert!(
            finapi_rows(&fixture("finapi_not_found.json"))
                .unwrap()
                .is_empty()
        );
        assert!(
            finapi_rows(&json!({"status": "success"}))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn finapi_shape_errors_match_python() {
        assert_eq!(
            message(finapi_rows(&json!({"status": "success", "data": null}))),
            "'NoneType' object has no attribute 'get'"
        );
        assert_eq!(
            message(finapi_rows(
                &json!({"status": "success", "data": {"navHistory": null}})
            )),
            "'NoneType' object is not iterable"
        );
        assert_eq!(
            message(finapi_rows(
                &json!({"status": "success", "data": {"navHistory": [{"navDate": 5}]}})
            )),
            "fromisoformat: argument must be str"
        );
        assert_eq!(
            message(finapi_rows(
                &json!({"status": "success", "data": {"navHistory": [{"navDate": "2026-12-19", "nav": [1]}]}})
            )),
            "float() argument must be a string or a real number, not 'list'"
        );
    }

    #[test]
    fn date_fromisoformat_calendar_forms() {
        assert_eq!(
            py_date_fromisoformat("2026-12-15"),
            Some(date(2026, 12, 15))
        );
        assert_eq!(py_date_fromisoformat("20261215"), Some(date(2026, 12, 15)));
        for bad in [
            "2026-1-15",
            "2026-12-15T00:00",
            "",
            "18-12-2026",
            "2026-02-30",
            "2026+12+15",
        ] {
            assert_eq!(py_date_fromisoformat(bad), None, "{bad}");
        }
    }

    #[test]
    fn source_names_and_labels() {
        assert_eq!(
            (Source::Mfapi.name(), Source::Mfapi.label()),
            ("mfapi", "mfapi.in")
        );
        assert_eq!(
            (Source::Finapi.name(), Source::Finapi.label()),
            ("finapi", "FinAPI")
        );
        assert_eq!(
            (Source::Mfapi.concurrency(), Source::Finapi.concurrency()),
            (4, 1)
        );
    }
}
