//! TRANSITIONAL (stages 1–14): compares the Rust backend with the frozen Python backend.
//!
//! Live cases are `#[ignore]`d. Run them against the parity stack with
//! `PARITY_RUST_URL=http://localhost:18000 PARITY_PYTHON_URL=http://localhost:18001 cargo test --test parity -- --ignored`.
//! Add `--test-threads=1`: `write_parity` resets the demo data that `read_parity` reads.
//! `read_parity` and `raw_parity` may also run against the live stack (:8000 vs :8001) with
//! `--skip write_parity`; `write_parity` refuses to run unless the target is in demo mode.
//! A 422 or 500 answered by both sides is compared by status only: those bodies come from
//! FastAPI/Starlette, not from the app, and are not part of the API contract.

use reqwest::Method;
use serde_json::Value;
use sqlx::PgPool;

const DEFAULT_TOL: f64 = 1e-9;
const MAX_REPORTED_DIFFS: usize = 50;

struct ReadCase {
    path: &'static str,
    rel_tol: f64,
}

/// One read case per item of `list_path` (fetched from Python): `{id}` in `path` is replaced by
/// the item's `id`. Instrument ids change on every demo reset, so they cannot be hard-coded.
/// With `items_key`, the items are the array under that key and are strings used as they are.
struct ExpandCase {
    list_path: &'static str,
    items_key: Option<&'static str>,
    path: &'static str,
    rel_tol: f64,
}

/// Non-JSON response: status, exact body bytes and the listed headers must match.
struct RawCase {
    path: &'static str,
    headers: &'static [&'static str],
}

#[allow(dead_code, reason = "Json is used by later stages' cases")]
enum CaseBody {
    None,
    Json(&'static str),
    Form(&'static [(&'static str, &'static str)]),
}

struct Table {
    name: &'static str,
    ignore_columns: &'static [&'static str],
}

struct WriteCase {
    name: &'static str,
    method: Method,
    path: &'static str,
    body: CaseBody,
    /// SQL run against the parity database after the demo reset and before the call.
    setup_sql: &'static [&'static str],
    ignore_response_keys: &'static [&'static str],
    tables: &'static [Table],
    rel_tol: f64,
}

const fn read(path: &'static str) -> ReadCase {
    ReadCase {
        path,
        rel_tol: DEFAULT_TOL,
    }
}

const READ_CASES: &[ReadCase] = &[
    read("/api/v1/status"),
    // Stage 2 — settings
    read("/api/v1/settings/db-info"),
    // Stage 2 — charts
    read("/api/v1/charts/instruments"),
    read("/api/v1/charts/nav-instruments"),
    read("/api/v1/charts/price/0"),
    read("/api/v1/charts/nav/0"),
    read("/api/v1/charts/price/abc"),
    read("/api/v1/charts/nav/abc"),
    // Stage 2 — trades
    read("/api/v1/trades"),
    read("/api/v1/trades?page=1&q="),
    read("/api/v1/trades?page=2&q="),
    read("/api/v1/trades?page=999&q="),
    read("/api/v1/trades?page=1&q=reli"),
    read("/api/v1/trades?page=1&q=INE0"),
    read("/api/v1/trades?page=1&q=%20infy%20"),
    read("/api/v1/trades?page=1&q=zzzz"),
    read("/api/v1/trades?page=1&q=%25"),
    read("/api/v1/trades?page=3&per_page=5&q="),
    read("/api/v1/trades?per_page=1"),
    read("/api/v1/trades?per_page=200"),
    read("/api/v1/trades?q=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
    read("/api/v1/trades?page=0"),
    read("/api/v1/trades?page=abc"),
    read("/api/v1/trades?per_page=0"),
    read("/api/v1/trades?per_page=201"),
    read("/api/v1/trades?q=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
    read("/api/v1/trades/imports"),
    // Stage 3 — market sentiment
    read("/api/v1/market-sentiment/summary"),
    read("/api/v1/market-sentiment/summary?index=nifty50"),
    read("/api/v1/market-sentiment/summary?index=nifty500"),
    read("/api/v1/market-sentiment/summary?index=bogus"),
    read("/api/v1/market-sentiment/summary?index="),
    read("/api/v1/market-sentiment/series"),
    read("/api/v1/market-sentiment/series?days=0&index=nifty50"),
    read("/api/v1/market-sentiment/series?days=0&index=nifty500"),
    read("/api/v1/market-sentiment/series?days=30&index=nifty50"),
    read("/api/v1/market-sentiment/series?days=252&index=nifty500"),
    read("/api/v1/market-sentiment/series?days=-5"),
    read("/api/v1/market-sentiment/series?days=abc"),
    read("/api/v1/market-sentiment/series?days=0&index=bogus"),
    read("/api/v1/market-sentiment/breadth"),
    read("/api/v1/market-sentiment/sector-trends"),
    // Stage 4 — capital gains and NAV history
    read("/api/v1/capital-gains/years"),
    read("/api/v1/capital-gains/2019-20"),
    read("/api/v1/capital-gains/2024"),
    read("/api/v1/capital-gains/%202025-26"),
    read("/api/v1/capital-gains/+2025-26"),
    read("/api/v1/capital-gains/abcd"),
    read("/api/v1/capital-gains/0000-01"),
    read("/api/v1/capital-gains/9999-00"),
    read("/api/v1/portfolio/nav-history"),
];

const EXPAND_CASES: &[ExpandCase] = &[
    ExpandCase {
        list_path: "/api/v1/charts/instruments",
        items_key: None,
        path: "/api/v1/charts/price/{id}",
        rel_tol: DEFAULT_TOL,
    },
    ExpandCase {
        list_path: "/api/v1/charts/instruments",
        items_key: None,
        path: "/api/v1/charts/nav/{id}",
        rel_tol: DEFAULT_TOL,
    },
    ExpandCase {
        list_path: "/api/v1/charts/nav-instruments",
        items_key: None,
        path: "/api/v1/charts/nav/{id}",
        rel_tol: DEFAULT_TOL,
    },
    // Stage 4 — every FY that /years lists
    ExpandCase {
        list_path: "/api/v1/capital-gains/years",
        items_key: Some("fys"),
        path: "/api/v1/capital-gains/{id}",
        rel_tol: DEFAULT_TOL,
    },
];

const RAW_CASES: &[RawCase] = &[RawCase {
    path: "/api/v1/trades/template",
    headers: &["content-type", "content-disposition"],
}];

const INSTRUMENTS: Table = Table {
    name: "instruments",
    ignore_columns: &["id", "created_at", "updated_at"],
};
const TRADES: Table = Table {
    name: "trades",
    ignore_columns: &["id", "instrument_id", "import_batch_id", "created_at"],
};
const HOLDINGS: Table = Table {
    name: "holdings",
    ignore_columns: &[
        "id",
        "instrument_id",
        "last_price_at",
        "kite_synced_at",
        "updated_at",
    ],
};
const CSV_IMPORT_LOG: Table = Table {
    name: "csv_import_log",
    ignore_columns: &["id", "batch_id", "imported_at"],
};

fn delete_case(name: &'static str, path: &'static str, tables: &'static [Table]) -> WriteCase {
    WriteCase {
        name,
        method: Method::DELETE,
        path,
        body: CaseBody::None,
        setup_sql: &[],
        ignore_response_keys: &[],
        tables,
        rel_tol: DEFAULT_TOL,
    }
}

/// A GET compared after `setup_sql` has trimmed the demo data (no tables snapshotted).
fn get_after_setup(
    name: &'static str,
    path: &'static str,
    setup_sql: &'static [&'static str],
) -> WriteCase {
    WriteCase {
        name,
        method: Method::GET,
        path,
        body: CaseBody::None,
        setup_sql,
        ignore_response_keys: &[],
        tables: &[],
        rel_tol: DEFAULT_TOL,
    }
}

/// Keeps only the newest `n` price rows of one INDEX instrument.
macro_rules! keep_last_rows {
    ($symbol:literal, $n:literal) => {
        concat!(
            "DELETE FROM price_history WHERE instrument_id = ",
            "(SELECT id FROM instruments WHERE tradingsymbol = '",
            $symbol,
            "' AND instrument_type = 'INDEX') AND price_date < ",
            "(SELECT price_date FROM price_history WHERE instrument_id = ",
            "(SELECT id FROM instruments WHERE tradingsymbol = '",
            $symbol,
            "' AND instrument_type = 'INDEX') ORDER BY price_date DESC OFFSET ",
            stringify!($n),
            " - 1 LIMIT 1)"
        )
    };
}

const NO_INDEX_HISTORY: &[&str] = &["DELETE FROM price_history WHERE instrument_id IN \
     (SELECT id FROM instruments WHERE instrument_type = 'INDEX')"];

/// Stage 4: trades, instruments and closes that reach every capital-gains branch the demo seed
/// does not: grandfathering with and without a 31 Jan 2018 close, indexation, the §112A cap,
/// set-off, a missing cost basis, intraday netting, a sell before FY 2020-21, every asset
/// category, and an instrument whose symbol is empty. The NAV walk then starts in 2016 and
/// crosses the unit-NAV base date with a Nifty 50 close on the Friday before it.
const CG_HISTORY: &[&str] = &[
    "INSERT INTO instruments (tradingsymbol, exchange, instrument_type, name) VALUES \
     ('LIQUIDBEES', 'NSE', 'ETF', 'Nippon India ETF Liquid BeES'), \
     ('MULTIASSETX', 'BSE', 'MF', 'ICICI Prudential Multi Asset Fund'), \
     ('MAGNUMX', 'BSE', 'MF', 'SBI Magnum Fund'), \
     ('HDFCGOLDX', 'BSE', 'MF', 'HDFC Gold Fund'), \
     ('', 'NSE', 'STOCK', 'Empty Symbol Ltd')",
    "INSERT INTO price_history (instrument_id, price_date, close) \
     SELECT i.id, v.d::date, v.c FROM (VALUES \
     ('RELIANCE', 'STOCK', '2018-01-31', 950), ('NIFTY 50', 'INDEX', '2022-10-20', 17500), \
     ('NIFTY 50', 'INDEX', '2022-11-04', 18100), ('NIFTY 50', 'INDEX', '2022-11-07', 18200), \
     ('NIFTY 50', 'INDEX', '2023-06-01', 18600)) AS v(sym, typ, d, c) \
     JOIN instruments i ON i.tradingsymbol = v.sym AND i.instrument_type = v.typ",
    "INSERT INTO trades (instrument_id, trade_date, trade_type, quantity, price, brokerage, source) \
     SELECT i.id, v.d::date, v.t, v.q, v.p, v.b, 'TEST' FROM (VALUES \
     ('RELIANCE', '2017-06-01', 'BUY', 10, 900, 15), ('RELIANCE', '2019-05-10', 'SELL', 2, 1300, 0), \
     ('RELIANCE', '2024-03-15', 'SELL', 3, 2900, 12), ('RELIANCE', '2025-02-03', 'SELL', 5, 800, 0), \
     ('RELIANCE', '2025-11-03', 'SELL', 10, 15000, 20), ('INFY', '2016-03-01', 'BUY', 4, 1100, 0), \
     ('INFY', '2023-11-20', 'SELL', 4, 1450, 0), ('INFY', '2025-02-20', 'SELL', 3, 1550, 2.5), \
     ('HDFCBANK', '2026-01-10', 'SELL', 40, 1900, 0), ('CDSL', '2025-03-10', 'BUY', 5, 1700, 0), \
     ('CDSL', '2025-03-10', 'SELL', 8, 1750, 4), ('GOLDBEES', '2020-05-01', 'BUY', 10, 400, 5), \
     ('GOLDBEES', '2024-06-01', 'SELL', 4, 600, 0), ('GOLDBEES', '2026-03-01', 'SELL', 9, 700, 3), \
     ('SILVERIETF', '2025-08-01', 'SELL', 12, 95, 0), \
     ('INF247L01AP3', '2026-04-15', 'SELL', 200, 90, 0), \
     ('INF174KA1CK2', '2025-09-01', 'SELL', 100, 180, 0), \
     ('INF789F01YN0', '2025-12-15', 'SELL', 300, 260, 0), \
     ('SGBAUG29', '2025-10-01', 'SELL', 1, 7300, 0), \
     ('LIQUIDBEES', '2021-06-01', 'BUY', 100, 1000, 0), \
     ('LIQUIDBEES', '2023-01-10', 'SELL', 50, 1000.5, 0), \
     ('LIQUIDBEES', '2025-07-01', 'SELL', 50, 999, 0), \
     ('MULTIASSETX', '2021-01-04', 'BUY', 200, 50, 0), \
     ('MULTIASSETX', '2024-05-02', 'SELL', 100, 70, 0), \
     ('MULTIASSETX', '2023-06-01', 'BUY', 100, 60, 0), \
     ('MULTIASSETX', '2024-07-01', 'SELL', 100, 72, 0), \
     ('MULTIASSETX', '2025-09-15', 'SELL', 100, 75, 0), \
     ('MAGNUMX', '2022-02-01', 'BUY', 10, 100, 0), ('MAGNUMX', '2022-12-01', 'SELL', 10, 90, 0), \
     ('HDFCGOLDX', '2022-03-01', 'BUY', 20, 50, 0), ('HDFCGOLDX', '2024-07-23', 'SELL', 20, 65, 0), \
     ('', '2020-06-01', 'BUY', 1, 10, 0), ('', '2020-12-01', 'SELL', 1, 12, 0)) \
     AS v(sym, d, t, q, p, b) JOIN instruments i ON i.tradingsymbol = v.sym",
];

/// Trades with no instrument: `/years` and the NAV walk count them, the capital-gains join drops
/// them. The NULL brokerage is therefore harmless here.
const NULL_INSTRUMENT_TRADES: &[&str] = &["INSERT INTO trades \
     (instrument_id, trade_date, trade_type, quantity, price, brokerage, source) VALUES \
     (NULL, '2023-05-02', 'BUY', 3, 100, NULL, 'TEST'), \
     (NULL, '2023-08-01', 'SELL', 1, 120, 0, 'TEST'), \
     (NULL, '2023-09-01', 'SELL', 5, 130, 0, 'TEST')"];

/// A NULL brokerage on an instrument's trade: Python's `float(None)` fails, so both sides 500.
const NULL_BROKERAGE: &[&str] =
    &["UPDATE trades SET brokerage = NULL WHERE id = (SELECT min(id) FROM trades)"];

const NO_TRADES: &[&str] = &["DELETE FROM trades"];

fn write_cases() -> Vec<WriteCase> {
    vec![
        // Stage 4 — capital gains and NAV history on data the demo seed does not have.
        get_after_setup(
            "capital gains years, history",
            "/api/v1/capital-gains/years",
            CG_HISTORY,
        ),
        get_after_setup(
            "capital gains 2019-20, history",
            "/api/v1/capital-gains/2019-20",
            CG_HISTORY,
        ),
        get_after_setup(
            "capital gains 2020-21, history",
            "/api/v1/capital-gains/2020-21",
            CG_HISTORY,
        ),
        get_after_setup(
            "capital gains 2021-22, history",
            "/api/v1/capital-gains/2021-22",
            CG_HISTORY,
        ),
        get_after_setup(
            "capital gains 2022-23, history",
            "/api/v1/capital-gains/2022-23",
            CG_HISTORY,
        ),
        get_after_setup(
            "capital gains 2023-24, history",
            "/api/v1/capital-gains/2023-24",
            CG_HISTORY,
        ),
        get_after_setup(
            "capital gains 2024-25, history",
            "/api/v1/capital-gains/2024-25",
            CG_HISTORY,
        ),
        get_after_setup(
            "capital gains 2025-26, history",
            "/api/v1/capital-gains/2025-26",
            CG_HISTORY,
        ),
        get_after_setup(
            "capital gains 2026-27, history",
            "/api/v1/capital-gains/2026-27",
            CG_HISTORY,
        ),
        get_after_setup(
            "nav history, history",
            "/api/v1/portfolio/nav-history",
            CG_HISTORY,
        ),
        get_after_setup(
            "capital gains years, trades without instrument",
            "/api/v1/capital-gains/years",
            NULL_INSTRUMENT_TRADES,
        ),
        get_after_setup(
            "capital gains 2023-24, trades without instrument",
            "/api/v1/capital-gains/2023-24",
            NULL_INSTRUMENT_TRADES,
        ),
        get_after_setup(
            "nav history, trades without instrument",
            "/api/v1/portfolio/nav-history",
            NULL_INSTRUMENT_TRADES,
        ),
        get_after_setup(
            "capital gains 2025-26, NULL brokerage (500)",
            "/api/v1/capital-gains/2025-26",
            NULL_BROKERAGE,
        ),
        get_after_setup(
            "nav history, NULL brokerage",
            "/api/v1/portfolio/nav-history",
            NULL_BROKERAGE,
        ),
        get_after_setup(
            "capital gains years, no trades",
            "/api/v1/capital-gains/years",
            NO_TRADES,
        ),
        get_after_setup(
            "capital gains 2025-26, no trades",
            "/api/v1/capital-gains/2025-26",
            NO_TRADES,
        ),
        get_after_setup(
            "nav history, no trades",
            "/api/v1/portfolio/nav-history",
            NO_TRADES,
        ),
        // Stage 3 — market sentiment branches the demo data does not reach.
        get_after_setup(
            "sentiment summary without India VIX history",
            "/api/v1/market-sentiment/summary",
            &["DELETE FROM price_history WHERE instrument_id = \
               (SELECT id FROM instruments WHERE tradingsymbol = 'INDIA VIX')"],
        ),
        get_after_setup(
            "sentiment summary with 10 VIX rows and 100 Nifty 50 rows",
            "/api/v1/market-sentiment/summary",
            &[
                keep_last_rows!("INDIA VIX", 10),
                keep_last_rows!("NIFTY 50", 100),
            ],
        ),
        get_after_setup(
            "sentiment summary with 19 Nifty 50 rows (no data)",
            "/api/v1/market-sentiment/summary",
            &[keep_last_rows!("NIFTY 50", 19)],
        ),
        get_after_setup(
            "sentiment series with 100 Nifty 50 rows",
            "/api/v1/market-sentiment/series?days=0&index=nifty50",
            &[keep_last_rows!("NIFTY 50", 100)],
        ),
        get_after_setup(
            "breadth with 21 Next 50 rows (no data)",
            "/api/v1/market-sentiment/breadth",
            &[keep_last_rows!("NIFTY NEXT 50", 21)],
        ),
        get_after_setup(
            "sector trends with short and missing histories",
            "/api/v1/market-sentiment/sector-trends",
            &[
                keep_last_rows!("NIFTY AUTO", 10),
                keep_last_rows!("NIFTY BANK", 4),
                keep_last_rows!("NIFTY 500", 300),
            ],
        ),
        get_after_setup(
            "sentiment summary without index history",
            "/api/v1/market-sentiment/summary",
            NO_INDEX_HISTORY,
        ),
        get_after_setup(
            "sentiment series without index history",
            "/api/v1/market-sentiment/series?days=0&index=nifty500",
            NO_INDEX_HISTORY,
        ),
        get_after_setup(
            "breadth without index history",
            "/api/v1/market-sentiment/breadth",
            NO_INDEX_HISTORY,
        ),
        get_after_setup(
            "sector trends without index history",
            "/api/v1/market-sentiment/sector-trends",
            NO_INDEX_HISTORY,
        ),
        // Harness self-test: proxied to Python on both sides until stage 6 ports it.
        WriteCase {
            name: "manual-assets cash upsert (harness self-test)",
            method: Method::POST,
            path: "/api/v1/manual-assets/cash",
            body: CaseBody::Form(&[
                ("label", "Savings / Current"),
                ("current_value", "123456.78"),
            ]),
            setup_sql: &[],
            ignore_response_keys: &["id"],
            tables: &[Table {
                name: "manual_assets",
                ignore_columns: &["id", "created_at", "updated_at"],
            }],
            rel_tol: DEFAULT_TOL,
        },
        // Stage 2 — settings deletes.
        // On demo data the orphan-instrument delete hits price_history's foreign key: 500, rolled back.
        delete_case(
            "settings delete trades (FK failure, rolled back)",
            "/api/v1/settings/trades",
            &[TRADES, HOLDINGS, CSV_IMPORT_LOG, INSTRUMENTS],
        ),
        WriteCase {
            setup_sql: &[
                "DELETE FROM nav_tracked_instruments",
                "DELETE FROM price_history",
                "DELETE FROM nav_history",
            ],
            ..delete_case(
                "settings delete trades (no history left)",
                "/api/v1/settings/trades",
                &[TRADES, HOLDINGS, CSV_IMPORT_LOG, INSTRUMENTS],
            )
        },
        delete_case(
            "settings delete price history",
            "/api/v1/settings/price-history",
            &[Table {
                name: "price_history",
                ignore_columns: &["id", "instrument_id", "created_at"],
            }],
        ),
        delete_case(
            "settings delete nav history",
            "/api/v1/settings/nav-history",
            &[Table {
                name: "nav_history",
                ignore_columns: &["id", "instrument_id", "created_at"],
            }],
        ),
        delete_case(
            "settings delete mf breakdown",
            "/api/v1/settings/mf-breakdown",
            &[
                Table {
                    name: "mf_scheme_breakdown",
                    ignore_columns: &["id", "updated_at"],
                },
                Table {
                    name: "amfi_market_cap",
                    ignore_columns: &["id", "updated_at"],
                },
                Table {
                    name: "mf_disclosure_book",
                    ignore_columns: &["id", "fetched_at"],
                },
            ],
        ),
        delete_case(
            "settings delete manual assets",
            "/api/v1/settings/manual-assets",
            &[Table {
                name: "manual_assets",
                ignore_columns: &["id", "created_at", "updated_at"],
            }],
        ),
    ]
}

struct Target {
    rust: String,
    python: String,
    database: String,
}

impl Target {
    fn from_env() -> Self {
        let env = |key: &str, default: &str| std::env::var(key).unwrap_or_else(|_| default.into());
        Self {
            rust: env("PARITY_RUST_URL", "http://localhost:18000"),
            python: env("PARITY_PYTHON_URL", "http://localhost:18001"),
            database: env(
                "PARITY_DATABASE_URL",
                "postgres://portfolio:portfolio@localhost:15432/portfolio",
            ),
        }
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

async fn fetch(request: reqwest::RequestBuilder) -> (u16, Value) {
    let res = request.send().await.expect("request failed");
    let status = res.status().as_u16();
    let text = res.text().await.unwrap();
    let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
    (status, body)
}

fn build(client: &reqwest::Client, base: &str, case: &WriteCase) -> reqwest::RequestBuilder {
    let request = client.request(case.method.clone(), format!("{base}{}", case.path));
    match &case.body {
        CaseBody::None => request,
        CaseBody::Json(raw) => request
            .header("content-type", "application/json")
            .body(*raw),
        CaseBody::Form(fields) => request.form(fields),
    }
}

async fn reset_demo(client: &reqwest::Client, python: &str) {
    let (status, body) = fetch(client.post(format!("{python}/api/v1/demo/reset"))).await;
    assert!(
        status == 200 && body["ok"] == Value::Bool(true),
        "write parity needs a DEMO_MODE stack; demo reset answered {status} {body}"
    );
}

async fn snapshot(pool: &PgPool, table: &Table) -> Vec<Value> {
    let sql = format!("SELECT to_jsonb(t) - $1::text[] FROM {} t", table.name);
    let ignore: Vec<String> = table.ignore_columns.iter().map(|c| c.to_string()).collect();
    let rows: Vec<(Value,)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(ignore)
        .fetch_all(pool)
        .await
        .unwrap_or_else(|err| panic!("snapshot of {} failed: {err}", table.name));
    let mut rows: Vec<Value> = rows.into_iter().map(|(row,)| row).collect();
    rows.sort_by_cached_key(|row| row.to_string());
    rows
}

fn strip_keys(value: &mut Value, keys: &[&str]) {
    match value {
        Value::Object(map) => {
            map.retain(|key, _| !keys.contains(&key.as_str()));
            map.values_mut().for_each(|v| strip_keys(v, keys));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| strip_keys(v, keys)),
        _ => {}
    }
}

fn numbers_match(a: f64, b: f64, rel_tol: f64) -> bool {
    a == b || (a - b).abs() <= rel_tol * a.abs().max(b.abs())
}

fn compare(path: &str, python: &Value, rust: &Value, rel_tol: f64, diffs: &mut Vec<String>) {
    match (python, rust) {
        (Value::Object(p), Value::Object(r)) => {
            let p_keys: Vec<&String> = p.keys().collect();
            let r_keys: Vec<&String> = r.keys().collect();
            if p_keys != r_keys {
                diffs.push(format!(
                    "{path}: keys differ\n  python: {p_keys:?}\n  rust:   {r_keys:?}"
                ));
                return;
            }
            for (key, p_value) in p {
                compare(&format!("{path}.{key}"), p_value, &r[key], rel_tol, diffs);
            }
        }
        (Value::Array(p), Value::Array(r)) => {
            if p.len() != r.len() {
                diffs.push(format!(
                    "{path}: length {} (python) vs {} (rust)",
                    p.len(),
                    r.len()
                ));
                return;
            }
            for (i, (p_item, r_item)) in p.iter().zip(r).enumerate() {
                compare(&format!("{path}[{i}]"), p_item, r_item, rel_tol, diffs);
            }
        }
        (Value::Number(p), Value::Number(r)) => {
            let (p, r) = (p.as_f64().unwrap(), r.as_f64().unwrap());
            if !numbers_match(p, r, rel_tol) {
                diffs.push(format!("{path}: {p} (python) vs {r} (rust)"));
            }
        }
        _ if python == rust => {}
        _ => diffs.push(format!("{path}: {python} (python) vs {rust} (rust)")),
    }
}

fn report(label: &str, diffs: &[String]) -> Option<String> {
    if diffs.is_empty() {
        return None;
    }
    let shown: Vec<&str> = diffs
        .iter()
        .take(MAX_REPORTED_DIFFS)
        .map(String::as_str)
        .collect();
    Some(format!(
        "{label}: {} difference(s)\n{}",
        diffs.len(),
        shown.join("\n")
    ))
}

/// 422 and 500 bodies are generated by FastAPI/Starlette and are not part of the API contract.
fn body_is_contract(status: u16) -> bool {
    !matches!(status, 422 | 500)
}

fn compare_responses(
    python: (u16, &Value),
    rust: (u16, &Value),
    label: &str,
    rel_tol: f64,
    diffs: &mut Vec<String>,
) {
    if python.0 != rust.0 {
        diffs.push(format!("status {} (python) vs {} (rust)", python.0, rust.0));
    } else if !body_is_contract(python.0) {
        return;
    }
    compare(label, python.1, rust.1, rel_tol, diffs);
}

async fn read_case(
    target: &Target,
    client: &reqwest::Client,
    path: &str,
    rel_tol: f64,
) -> Option<String> {
    let (p_status, p_body) = fetch(client.get(format!("{}{path}", target.python))).await;
    let (r_status, r_body) = fetch(client.get(format!("{}{path}", target.rust))).await;
    let mut diffs = Vec::new();
    compare_responses(
        (p_status, &p_body),
        (r_status, &r_body),
        "$",
        rel_tol,
        &mut diffs,
    );
    report(&format!("GET {path}"), &diffs)
}

#[tokio::test]
#[ignore]
async fn read_parity() {
    let target = Target::from_env();
    let client = client();
    let mut failures = Vec::new();
    for case in READ_CASES {
        failures.extend(read_case(&target, &client, case.path, case.rel_tol).await);
    }
    for case in EXPAND_CASES {
        let (status, list) =
            fetch(client.get(format!("{}{}", target.python, case.list_path))).await;
        assert_eq!(status, 200, "GET {} answered {status}", case.list_path);
        let items = match case.items_key {
            Some(key) => &list[key],
            None => &list,
        };
        let items = items.as_array().expect("expand list must be a JSON array");
        assert!(
            !items.is_empty(),
            "GET {} returned no items to expand",
            case.list_path
        );
        for item in items {
            let id = match item {
                Value::String(raw) => raw.clone(),
                _ => item["id"].to_string(),
            };
            let path = case.path.replace("{id}", &id);
            failures.extend(read_case(&target, &client, &path, case.rel_tol).await);
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

#[tokio::test]
#[ignore]
async fn raw_parity() {
    let target = Target::from_env();
    let client = client();
    let mut failures = Vec::new();
    for case in RAW_CASES {
        let mut responses = Vec::new();
        for base in [&target.python, &target.rust] {
            let res = client
                .get(format!("{base}{}", case.path))
                .send()
                .await
                .expect("request failed");
            let status = res.status().as_u16();
            let headers: Vec<Option<String>> = case
                .headers
                .iter()
                .map(|name| {
                    res.headers()
                        .get(*name)
                        .map(|v| v.to_str().unwrap().to_string())
                })
                .collect();
            let body = res.bytes().await.unwrap();
            responses.push((status, headers, body));
        }
        let (python, rust) = (&responses[0], &responses[1]);
        let mut diffs = Vec::new();
        if python.0 != rust.0 {
            diffs.push(format!("status {} (python) vs {} (rust)", python.0, rust.0));
        }
        for (name, (p, r)) in case.headers.iter().zip(python.1.iter().zip(&rust.1)) {
            if p != r {
                diffs.push(format!("header {name}: {p:?} (python) vs {r:?} (rust)"));
            }
        }
        if python.2 != rust.2 {
            diffs.push(format!(
                "body differs\n  python: {:?}\n  rust:   {:?}",
                String::from_utf8_lossy(&python.2),
                String::from_utf8_lossy(&rust.2)
            ));
        }
        failures.extend(report(&format!("GET {}", case.path), &diffs));
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

#[tokio::test]
#[ignore]
async fn write_parity() {
    let target = Target::from_env();
    let client = client();
    for base in [&target.python, &target.rust] {
        let (_, status) = fetch(client.get(format!("{base}/api/v1/status"))).await;
        assert_eq!(
            status["demo_mode"],
            Value::Bool(true),
            "write parity runs only against a DEMO_MODE stack; {base} is not one"
        );
    }
    let pool = PgPool::connect(&target.database).await.unwrap();
    let mut failures = Vec::new();
    for case in write_cases() {
        let mut runs = Vec::new();
        for base in [&target.python, &target.rust] {
            reset_demo(&client, &target.python).await;
            for sql in case.setup_sql {
                sqlx::query(sqlx::AssertSqlSafe(*sql))
                    .execute(&pool)
                    .await
                    .unwrap_or_else(|err| panic!("setup SQL {sql:?} failed: {err}"));
            }
            let (status, mut body) = fetch(build(&client, base, &case)).await;
            strip_keys(&mut body, case.ignore_response_keys);
            let mut tables = Vec::new();
            for table in case.tables {
                tables.push(Value::Array(snapshot(&pool, table).await));
            }
            runs.push((status, body, tables));
        }
        let (python, rust) = (&runs[0], &runs[1]);
        let mut diffs = Vec::new();
        compare_responses(
            (python.0, &python.1),
            (rust.0, &rust.1),
            "$response",
            case.rel_tol,
            &mut diffs,
        );
        for (table, (p_rows, r_rows)) in case.tables.iter().zip(python.2.iter().zip(&rust.2)) {
            compare(
                &format!("${}", table.name),
                p_rows,
                r_rows,
                case.rel_tol,
                &mut diffs,
            );
        }
        failures.extend(report(case.name, &diffs));
    }
    reset_demo(&client, &target.python).await;
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

/// `app/services/xirr.py` on freshly reset demo data, as of 2026-12-20: `portfolio_xirr`,
/// `compute_holdings_xirr` (nothing stored yet), then the values `recompute_and_store_xirr` left
/// in `holdings.xirr`. Produced in the parity `app` container during stage 4 planning.
const XIRR_AS_OF: &str = "2026-12-20";
const PY_PORTFOLIO_XIRR: f64 = 0.04606879012803264;
const PY_HOLDINGS_XIRR: &[(&str, f64, &str)] = &[
    ("CDSL", 0.10708613328400625, "0.107086"),
    ("HDFCBANK", 0.06846163783456174, "0.068462"),
    ("INF174KA1CK2", 0.05917131172689352, "0.059171"),
    ("INF247L01AP3", 0.034412633604729084, "0.034413"),
    ("INF789F01YN0", -0.0544056037940758, "-0.054406"),
    ("INFY", 0.07949312738700644, "0.079493"),
    ("PERSISTENT", 0.0755653615763946, "0.075565"),
    ("RELIANCE", 0.20576420659832917, "0.205764"),
    ("SGBAUG29", 0.07841680282448826, "0.078417"),
    ("TATAELXSI", 0.027306759991177286, "0.027307"),
];

/// Stage 4: `recompute_and_store_xirr` has no route until stage 5, so the Rust functions are
/// called in-process against the parity database and compared with Python's recorded results.
/// The name contains `write_parity`, so `--skip write_parity` also skips it on the live stack.
#[tokio::test]
#[ignore]
async fn write_parity_xirr() {
    use backend::services::xirr;

    let target = Target::from_env();
    let client = client();
    let (_, status) = fetch(client.get(format!("{}/api/v1/status", target.python))).await;
    assert_eq!(
        status["demo_mode"],
        Value::Bool(true),
        "write_parity_xirr runs only against a DEMO_MODE stack"
    );
    let pool = PgPool::connect(&target.database).await.unwrap();
    let as_of = chrono::NaiveDate::parse_from_str(XIRR_AS_OF, "%Y-%m-%d").unwrap();
    let close = |a: f64, b: f64| (a - b).abs() <= 1e-12 * a.abs().max(1.0);
    reset_demo(&client, &target.python).await;

    let mut diffs = Vec::new();
    let portfolio = xirr::portfolio_xirr(&pool, as_of).await.unwrap();
    if !portfolio.is_some_and(|r| close(r, PY_PORTFOLIO_XIRR)) {
        diffs.push(format!(
            "portfolio_xirr: {portfolio:?} (rust) vs {PY_PORTFOLIO_XIRR} (python)"
        ));
    }

    let symbols: Vec<(i32, String)> =
        sqlx::query_as("SELECT id, tradingsymbol FROM instruments WHERE tradingsymbol IS NOT NULL")
            .fetch_all(&pool)
            .await
            .unwrap();
    let symbol_of = |id: Option<i32>| {
        symbols
            .iter()
            .find(|(i, _)| Some(*i) == id)
            .map(|(_, s)| s.clone())
            .unwrap_or_default()
    };
    let computed = xirr::compute_holdings_xirr(&pool, as_of).await.unwrap();
    let mut got: Vec<(String, f64)> = computed
        .iter()
        .map(|(id, rate)| (symbol_of(*id), *rate))
        .collect();
    got.sort_by(|a, b| a.0.cmp(&b.0));
    let matches = got.len() == PY_HOLDINGS_XIRR.len()
        && got
            .iter()
            .zip(PY_HOLDINGS_XIRR)
            .all(|((s, r), (ps, pr, _))| s == ps && close(*r, *pr));
    if !matches {
        diffs.push(format!("compute_holdings_xirr: {got:?}"));
    }

    xirr::recompute_and_store_xirr_as_of(&pool, as_of)
        .await
        .unwrap();
    let stored: Vec<(String, Option<String>, Option<chrono::NaiveDate>)> = sqlx::query_as(
        "SELECT i.tradingsymbol, h.xirr::text, h.xirr_as_of FROM holdings h \
         JOIN instruments i ON i.id = h.instrument_id ORDER BY i.tradingsymbol",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    let expected: Vec<(String, Option<String>, Option<chrono::NaiveDate>)> = PY_HOLDINGS_XIRR
        .iter()
        .map(|(s, _, text)| (s.to_string(), Some(text.to_string()), Some(as_of)))
        .collect();
    if stored != expected {
        diffs.push(format!("stored holdings.xirr: {stored:?}"));
    }

    reset_demo(&client, &target.python).await;
    assert!(diffs.is_empty(), "\n{}", diffs.join("\n"));
}

#[cfg(test)]
mod compare_tests {
    use super::*;
    use serde_json::json;

    fn diffs(python: Value, rust: Value, rel_tol: f64) -> Vec<String> {
        let mut out = Vec::new();
        compare("$", &python, &rust, rel_tol, &mut out);
        out
    }

    #[test]
    fn identical_values_match() {
        let v = json!({"a": [1, 2.5, null, "x"], "b": {"c": true}});
        assert!(diffs(v.clone(), v, DEFAULT_TOL).is_empty());
    }

    #[test]
    fn int_and_float_of_same_value_match() {
        assert!(diffs(json!({"x": 5}), json!({"x": 5.0}), DEFAULT_TOL).is_empty());
    }

    #[test]
    fn key_order_is_part_of_the_contract() {
        let found = diffs(
            json!({"a": 1, "b": 2}),
            json!({"b": 2, "a": 1}),
            DEFAULT_TOL,
        );
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with("$: keys differ"));
    }

    #[test]
    fn numbers_within_relative_tolerance_match() {
        assert!(diffs(json!(100.0), json!(100.0000000001), DEFAULT_TOL).is_empty());
        assert_eq!(diffs(json!(100.0), json!(100.01), DEFAULT_TOL).len(), 1);
        assert!(diffs(json!(100.0), json!(100.01), 1e-3).is_empty());
    }

    #[test]
    fn nested_differences_report_their_path() {
        let found = diffs(
            json!({"rows": [{"v": 1}, {"v": 2}]}),
            json!({"rows": [{"v": 1}, {"v": 3}]}),
            DEFAULT_TOL,
        );
        assert_eq!(
            found,
            vec!["$.rows[1].v: 2 (python) vs 3 (rust)".to_string()]
        );
    }

    #[test]
    fn array_length_and_type_mismatches_are_reported() {
        assert_eq!(
            diffs(json!([1, 2]), json!([1]), DEFAULT_TOL),
            vec!["$: length 2 (python) vs 1 (rust)".to_string()]
        );
        assert_eq!(
            diffs(json!({"x": null}), json!({"x": 0}), DEFAULT_TOL).len(),
            1
        );
    }

    #[test]
    fn strip_keys_removes_keys_at_every_depth() {
        let mut v = json!({"id": 1, "cash": {"id": 2, "label": "x"}, "fds": [{"id": 3, "v": 4}]});
        strip_keys(&mut v, &["id"]);
        assert_eq!(v, json!({"cash": {"label": "x"}, "fds": [{"v": 4}]}));
    }
}
