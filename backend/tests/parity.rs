//! TRANSITIONAL (stages 1–14): compares the Rust backend with the frozen Python backend.
//!
//! Live cases are `#[ignore]`d. Run them against the parity stack with
//! `PARITY_RUST_URL=http://localhost:18000 PARITY_PYTHON_URL=http://localhost:18001 cargo test --test parity -- --ignored`.
//! Add `--test-threads=1`: `write_parity` resets the demo data that `read_parity` reads.
//! `read_parity` and `raw_parity` may also run against the live stack (:8000 vs :8001) with
//! `--skip write_parity`; `write_parity` refuses to run unless the target is in demo mode.
//! A 422 or 500 answered by both sides is compared by status only: those bodies come from
//! FastAPI/Starlette, not from the app, and are not part of the API contract.

mod common;

use reqwest::Method;
use serde_json::Value;
use sqlx::PgPool;

const DEFAULT_TOL: f64 = 1e-9;
const MAX_REPORTED_DIFFS: usize = 50;

struct ReadCase {
    path: &'static str,
    rel_tol: f64,
    /// Keys removed at every depth before comparing (values that change on every request).
    ignore_keys: &'static [&'static str],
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

/// Request body. Text in `path`, `Form` values and `Multipart` field values may contain
/// `{instrument:SYMBOL}` (the instrument's lowest id), `{batch:FILENAME}` (that import's
/// `batch_id`) and `{manual_asset:TYPE}` (the lowest manual asset id of that type), resolved
/// after the reset and setup SQL of each run.
enum CaseBody {
    None,
    Json(&'static str),
    Form(&'static [(&'static str, &'static str)]),
    /// Text fields, then file parts `(field name, path under tests/fixtures/)`.
    Multipart {
        fields: &'static [(&'static str, &'static str)],
        files: &'static [(&'static str, &'static str)],
    },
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
        ignore_keys: &[],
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
    // Stage 5 — holdings, summary cards, traded instruments, quantity discrepancies
    read("/api/v1/portfolio/direct"),
    read("/api/v1/portfolio/direct?sort=bogus"),
    read("/api/v1/portfolio/direct?sort=type&dir=desc&sections=off"),
    read("/api/v1/portfolio/direct?sort=as_of"),
    read("/api/v1/portfolio/direct?sort=ltp&dir=desc&compare=open"),
    read("/api/v1/portfolio/direct?dir=up"),
    read("/api/v1/portfolio/direct?sections=maybe"),
    read("/api/v1/portfolio/direct?compare=close"),
    read("/api/v1/portfolio/summary-cards"),
    read("/api/v1/portfolio/instruments"),
    read("/api/v1/trades/discrepancies"),
    // Stage 6 — manual assets, Kite status
    read("/api/v1/manual-assets"),
    read("/api/v1/kite/status"),
    // Stage 9 — NAV-tracked instruments
    read("/api/v1/mf/nav-tracked"),
    // Stage 11 — allocation (more data shapes in `write_parity_scenarios`)
    read("/api/v1/mf-breakdown/chart-data"),
    read("/api/v1/mf-breakdown/allocation-comparison"),
    read("/api/v1/mf-breakdown/allocation-comparison?mode=anchored"),
    read("/api/v1/mf-breakdown/allocation-comparison?mode=free_float"),
    read("/api/v1/mf-breakdown/allocation-comparison?mode=bogus"),
    read("/api/v1/mf-breakdown/allocation-comparison?mode="),
    read("/api/v1/mf-breakdown/asset-class-comparison"),
    read("/api/v1/mf-breakdown/rebalance-plan"),
    read("/api/v1/mf-breakdown/rebalance-plan?mode=anchored"),
    read("/api/v1/mf-breakdown/rebalance-plan?mode=free_float"),
    read("/api/v1/mf-breakdown/rebalance-plan?mode=anchored&cash=50000"),
    read("/api/v1/mf-breakdown/rebalance-plan?mode=free_float&cash=12345.67"),
    read("/api/v1/mf-breakdown/rebalance-plan?mode=anchored&cash=0"),
    read("/api/v1/mf-breakdown/rebalance-plan?mode=free_float&cash=-100000"),
    read("/api/v1/mf-breakdown/rebalance-plan?cash=1_000"),
    read("/api/v1/mf-breakdown/rebalance-plan?cash=abc"),
    read("/api/v1/mf-breakdown/rebalance-plan?cash=nan"),
    // Stage 11 — policy tracker (`generated_at` is the time of the request)
    ReadCase {
        ignore_keys: &["generated_at"],
        ..read("/api/v1/policy-tracker")
    },
    // Stage 12 — composition (more data shapes in `write_parity_scenarios`)
    read("/api/v1/mf-breakdown/unclassified-equities"),
    read("/api/v1/mf-breakdown/sector-list"),
    read("/api/v1/mf-breakdown/sector-list?level=macro_sector"),
    read("/api/v1/mf-breakdown/sector-list?level=sector"),
    read("/api/v1/mf-breakdown/sector-list?level=industry"),
    read("/api/v1/mf-breakdown/sector-list?level=basic_industry"),
    read("/api/v1/mf-breakdown/sector-list?level=bogus"),
    read("/api/v1/mf-breakdown/sector-list?level="),
    read("/api/v1/mf-breakdown/schemes"),
    read("/api/v1/mf-breakdown/scheme/INF789F01YN0"),
    read("/api/v1/mf-breakdown/scheme/INF174KA1CK2"),
    read("/api/v1/mf-breakdown/scheme/INF247L01AP3"),
    read("/api/v1/mf-breakdown/scheme/INE002A01018"),
    read("/api/v1/mf-breakdown/scheme/%20x"),
];

/// Stage 5: every holdings-table query the dashboard sends (`SORTABLE` in `Dashboard.tsx`).
fn holdings_paths() -> Vec<String> {
    let mut paths = Vec::new();
    for sort in ["symbol", "value", "pnl", "xirr", "day_chg_abs", "cost"] {
        for dir in ["asc", "desc"] {
            for sections in ["on", "off"] {
                for compare in ["prev_close", "open"] {
                    paths.push(format!(
                        "/api/v1/portfolio/direct?sort={sort}&dir={dir}&sections={sections}&compare={compare}"
                    ));
                }
            }
        }
    }
    paths
}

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

/// Stage 5: trades, holdings and prices keyed by instrument symbol (ids differ between runs).
const TRADES_WITH_SYMBOL: Table = Table {
    name: "(SELECT trades.*, instruments.tradingsymbol AS instrument_symbol FROM trades \
           LEFT JOIN instruments ON instruments.id = trades.instrument_id)",
    ignore_columns: &["id", "instrument_id", "import_batch_id", "created_at"],
};
const HOLDINGS_WITH_SYMBOL: Table = Table {
    name: "(SELECT holdings.*, instruments.tradingsymbol AS instrument_symbol FROM holdings \
           LEFT JOIN instruments ON instruments.id = holdings.instrument_id)",
    ignore_columns: &[
        "id",
        "instrument_id",
        "last_price_at",
        "kite_synced_at",
        "updated_at",
    ],
};
const PRICE_HISTORY_WITH_SYMBOL: Table = Table {
    name: "(SELECT price_history.*, instruments.tradingsymbol AS instrument_symbol \
           FROM price_history LEFT JOIN instruments ON instruments.id = price_history.instrument_id)",
    ignore_columns: &["id", "instrument_id", "created_at"],
};
const TRADE_WRITE_TABLES: &[Table] = &[
    TRADES_WITH_SYMBOL,
    HOLDINGS_WITH_SYMBOL,
    INSTRUMENTS,
    CSV_IMPORT_LOG,
];

/// `POST /api/v1/trades/import` with fixture files under `tests/fixtures/`.
fn import_case(
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    setup_sql: &'static [&'static str],
) -> WriteCase {
    WriteCase {
        name,
        method: Method::POST,
        path: "/api/v1/trades/import",
        body: CaseBody::Multipart { fields: &[], files },
        setup_sql,
        ignore_response_keys: &["batch_id", "instrument_id"],
        tables: TRADE_WRITE_TABLES,
        rel_tol: DEFAULT_TOL,
    }
}

/// `POST /api/v1/portfolio/upload-ohlc`.
fn upload_ohlc_case(
    name: &'static str,
    fields: &'static [(&'static str, &'static str)],
    files: &'static [(&'static str, &'static str)],
) -> WriteCase {
    WriteCase {
        name,
        method: Method::POST,
        path: "/api/v1/portfolio/upload-ohlc",
        body: CaseBody::Multipart { fields, files },
        setup_sql: &[],
        ignore_response_keys: &[],
        tables: &[PRICE_HISTORY_WITH_SYMBOL],
        rel_tol: DEFAULT_TOL,
    }
}

/// `POST /api/v1/trades/split-credit` (urlencoded, as the frontend sends it).
fn split_credit_case(
    name: &'static str,
    fields: &'static [(&'static str, &'static str)],
    setup_sql: &'static [&'static str],
) -> WriteCase {
    WriteCase {
        name,
        method: Method::POST,
        path: "/api/v1/trades/split-credit",
        body: CaseBody::Form(fields),
        setup_sql,
        ignore_response_keys: &["instrument_id"],
        tables: TRADE_WRITE_TABLES,
        rel_tol: DEFAULT_TOL,
    }
}

/// `DELETE /api/v1/trades/import/{batch_id}`.
fn rollback_case(
    name: &'static str,
    path: &'static str,
    setup_sql: &'static [&'static str],
) -> WriteCase {
    WriteCase {
        name,
        method: Method::DELETE,
        path,
        body: CaseBody::None,
        setup_sql,
        ignore_response_keys: &["batch_id"],
        tables: TRADE_WRITE_TABLES,
        rel_tol: DEFAULT_TOL,
    }
}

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

/// A GET compared after `setup_sql` has changed the demo data (no tables snapshotted). Each run
/// resets the demo data, so ids and reset-time timestamps differ between the two runs; list
/// such keys in `ignore_response_keys`.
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
/// crosses the unit-NAV base date with a Nifty 50 close on the Friday before it. The trades are
/// inserted in a fixed order: same-day trades (CDSL) are walked in id order, and without the
/// `ORDER BY` the join's output order follows planner statistics, which change between runs.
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
     AS v(sym, d, t, q, p, b) JOIN instruments i ON i.tradingsymbol = v.sym \
     ORDER BY v.d, v.sym, v.t",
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

/// Stage 5: holdings the demo seed lacks: an ETF with a NAV and its own last price, an ETF with
/// no price at all, an INDEX holding priced only by OHLC, a price older than the OHLC, a NULL
/// cost, a stored XIRR, a latest bar without an open, an MF with a single NAV.
const HOLDINGS_EDGE: &[&str] = &[
    "INSERT INTO holdings (instrument_id, quantity, average_price, total_cost, last_price, \
     last_price_at, kite_synced) SELECT id, 10, 40, 400, 52.5, '2020-01-01 10:00:00', false \
     FROM instruments WHERE tradingsymbol = 'GOLDBEES'",
    "INSERT INTO holdings (instrument_id, quantity, average_price, total_cost, kite_synced) \
     SELECT id, 3, 90, 270, false FROM instruments WHERE tradingsymbol = 'SILVERIETF'",
    "INSERT INTO holdings (instrument_id, quantity, average_price, total_cost, last_price, \
     kite_synced) SELECT id, 1, 0, 0, 0, false FROM instruments WHERE tradingsymbol = 'NIFTY 50'",
    "UPDATE holdings SET last_price_at = '2020-01-01 10:00:00' WHERE instrument_id = \
     (SELECT id FROM instruments WHERE tradingsymbol = 'INFY')",
    "UPDATE holdings SET total_cost = NULL, average_price = 0 WHERE instrument_id = \
     (SELECT id FROM instruments WHERE tradingsymbol = 'TATAELXSI')",
    "UPDATE holdings SET xirr = 0.123456 WHERE instrument_id = \
     (SELECT id FROM instruments WHERE tradingsymbol = 'PERSISTENT')",
    "UPDATE price_history SET open = NULL WHERE id = (SELECT p.id FROM price_history p \
     JOIN instruments i ON i.id = p.instrument_id WHERE i.tradingsymbol = 'RELIANCE' \
     ORDER BY p.price_date DESC LIMIT 1)",
    "DELETE FROM nav_history WHERE instrument_id = (SELECT id FROM instruments \
     WHERE tradingsymbol = 'INF247L01AP3') AND nav_date < (SELECT max(nav_date) FROM nav_history n \
     JOIN instruments i ON i.id = n.instrument_id WHERE i.tradingsymbol = 'INF247L01AP3')",
];

const NO_HOLDINGS: &[&str] = &["DELETE FROM holdings"];

/// Sells beyond the buys for two stocks, plus a SELL with no instrument.
const OVERSELL: &[&str] = &[
    "INSERT INTO trades (instrument_id, trade_date, trade_type, quantity, price, brokerage, source) \
     SELECT id, '2026-01-05', 'SELL', 100, 10, 0, 'TEST' FROM instruments \
     WHERE tradingsymbol IN ('INFY', 'RELIANCE')",
    "INSERT INTO trades (instrument_id, trade_date, trade_type, quantity, price, brokerage, source) \
     VALUES (NULL, '2026-01-05', 'SELL', 3, 10, 0, 'TEST')",
];

/// `OVERSELL` plus an oversold stock whose symbol is NULL: Python's response models reject it.
const OVERSELL_NAMELESS: &[&str] = &[
    "INSERT INTO trades (instrument_id, trade_date, trade_type, quantity, price, brokerage, source) \
     SELECT id, '2026-01-05', 'SELL', 100, 10, 0, 'TEST' FROM instruments \
     WHERE tradingsymbol IN ('INFY', 'RELIANCE')",
    "INSERT INTO instruments (tradingsymbol, exchange, instrument_type, name) \
     VALUES (NULL, 'NSE', 'STOCK', 'Nameless')",
    "INSERT INTO trades (instrument_id, trade_date, trade_type, quantity, price, brokerage, source) \
     SELECT id, '2026-01-06', 'SELL', 2, 10, 0, 'TEST' FROM instruments WHERE name = 'Nameless'",
];

/// Two instruments with the same symbol and exchange: `find_or_create` cannot pick one.
const DUPLICATE_INSTRUMENTS: &[&str] = &["INSERT INTO instruments \
     (tradingsymbol, exchange, instrument_type, name) VALUES \
     ('DUPCO', 'NSE', 'STOCK', 'Dup 1'), ('DUPCO', 'NSE', 'STOCK', 'Dup 2')"];

fn write_cases() -> Vec<WriteCase> {
    vec![
        // Stage 5 — holdings reads on data the demo seed does not have.
        WriteCase {
            ignore_response_keys: &["instrument_id"],
            ..get_after_setup(
                "holdings, edge holdings, sections",
                "/api/v1/portfolio/direct?sort=symbol&dir=asc&sections=on&compare=prev_close",
                HOLDINGS_EDGE,
            )
        },
        WriteCase {
            ignore_response_keys: &["instrument_id"],
            ..get_after_setup(
                "holdings, edge holdings, flat by value vs open",
                "/api/v1/portfolio/direct?sort=value&dir=desc&sections=off&compare=open",
                HOLDINGS_EDGE,
            )
        },
        WriteCase {
            ignore_response_keys: &["instrument_id"],
            ..get_after_setup(
                "holdings, edge holdings, flat by xirr",
                "/api/v1/portfolio/direct?sort=xirr&dir=asc&sections=off&compare=prev_close",
                HOLDINGS_EDGE,
            )
        },
        WriteCase {
            ignore_response_keys: &["last_ltp_update"],
            ..get_after_setup(
                "summary cards, edge holdings",
                "/api/v1/portfolio/summary-cards",
                HOLDINGS_EDGE,
            )
        },
        get_after_setup(
            "holdings, no holdings",
            "/api/v1/portfolio/direct",
            NO_HOLDINGS,
        ),
        get_after_setup(
            "summary cards, no holdings",
            "/api/v1/portfolio/summary-cards",
            NO_HOLDINGS,
        ),
        WriteCase {
            ignore_response_keys: &["id"],
            ..get_after_setup(
                "traded instruments, history",
                "/api/v1/portfolio/instruments",
                CG_HISTORY,
            )
        },
        WriteCase {
            ignore_response_keys: &["instrument_id"],
            ..get_after_setup(
                "discrepancies, oversold",
                "/api/v1/trades/discrepancies",
                OVERSELL,
            )
        },
        get_after_setup(
            "discrepancies, oversold instrument without symbol (500)",
            "/api/v1/trades/discrepancies",
            OVERSELL_NAMELESS,
        ),
        // Stage 5 — trade import, one file per layout and failure kind.
        import_case(
            "import kite current EQ",
            &[("files", "tradebooks/kite_current_eq.csv")],
            &[],
        ),
        import_case(
            "import kite current EQX (IPO rows, bond dedup)",
            &[("files", "tradebooks/kite_current_eqx.csv")],
            &[],
        ),
        import_case(
            "import kite current MF",
            &[("files", "tradebooks/kite_current_mf.csv")],
            &[],
        ),
        import_case(
            "import kite legacy (BOM, CRLF, alias)",
            &[("files", "tradebooks/kite_legacy.csv")],
            &[],
        ),
        import_case(
            "import generic template",
            &[("files", "tradebooks/generic_template.csv")],
            &[],
        ),
        import_case(
            "import generic variants (bonds, T-bill)",
            &[("files", "tradebooks/generic_variants.csv")],
            &[],
        ),
        import_case(
            "import generic row errors",
            &[("files", "tradebooks/generic_row_errors.csv")],
            &[],
        ),
        import_case(
            "import generic numeric columns",
            &[("files", "tradebooks/generic_numeric_columns.csv")],
            &[],
        ),
        import_case(
            "import with ambiguous instrument",
            &[("files", "tradebooks/generic_multiple_rows.csv")],
            DUPLICATE_INSTRUMENTS,
        ),
        import_case(
            "import oversell (violations)",
            &[("files", "tradebooks/oversell.csv")],
            &[],
        ),
        import_case(
            "import empty file",
            &[("files", "tradebooks/err_empty.csv")],
            &[],
        ),
        import_case(
            "import blank lines only",
            &[("files", "tradebooks/err_blank_lines.csv")],
            &[],
        ),
        import_case(
            "import too many fields",
            &[("files", "tradebooks/err_too_many_fields.csv")],
            &[],
        ),
        import_case(
            "import open quote at end",
            &[("files", "tradebooks/err_eof_in_quote.csv")],
            &[],
        ),
        import_case(
            "import invalid UTF-8",
            &[("files", "tradebooks/err_bad_utf8.csv")],
            &[],
        ),
        import_case(
            "import bad date (500)",
            &[("files", "tradebooks/n500_bad_date.csv")],
            &[],
        ),
        import_case(
            "import generic missing columns (500)",
            &[("files", "tradebooks/n500_generic_missing_columns.csv")],
            &[],
        ),
        import_case(
            "import legacy blank ISIN column (500)",
            &[("files", "tradebooks/n500_legacy_blank_isin.csv")],
            &[],
        ),
        import_case(
            "import implicit index (500)",
            &[("files", "tradebooks/n500_implicit_index.csv")],
            &[],
        ),
        import_case(
            "import infinite quantity (500)",
            &[("files", "tradebooks/db500_inf_quantity.csv")],
            &[],
        ),
        import_case(
            "import blank exchange (500)",
            &[("files", "tradebooks/db500_blank_exchange.csv")],
            &[],
        ),
        import_case(
            "import three files",
            &[
                ("files", "tradebooks/kite_current_eq.csv"),
                ("files", "tradebooks/kite_legacy.csv"),
                ("files", "tradebooks/generic_row_errors.csv"),
            ],
            &[],
        ),
        import_case(
            "import good file then failing file (500, first kept)",
            &[
                ("files", "tradebooks/kite_current_mf.csv"),
                ("files", "tradebooks/n500_bad_date.csv"),
                ("files", "tradebooks/oversell.csv"),
            ],
            &[],
        ),
        import_case(
            "import same file twice",
            &[
                ("files", "tradebooks/kite_current_eq.csv"),
                ("files", "tradebooks/kite_current_eqx.csv"),
                ("files", "tradebooks/kite_current_eq.csv"),
            ],
            &[],
        ),
        import_case(
            "import with an oversold nameless instrument (500)",
            &[("files", "tradebooks/generic_template.csv")],
            OVERSELL_NAMELESS,
        ),
        WriteCase {
            body: CaseBody::Multipart {
                fields: &[("other", "x")],
                files: &[],
            },
            ..import_case("import without files (422)", &[], &[])
        },
        WriteCase {
            body: CaseBody::Multipart {
                fields: &[("files", "not a file")],
                files: &[],
            },
            ..import_case("import with a text part (422)", &[], &[])
        },
        // Stage 5 — split credit and import rollback.
        split_credit_case(
            "split credit",
            &[
                ("instrument_id", "{instrument:INFY}"),
                ("trade_date", "2025-06-01"),
                ("quantity", "20.123457"),
            ],
            &[],
        ),
        split_credit_case(
            "split credit with violations",
            &[
                ("instrument_id", "{instrument:INFY}"),
                ("trade_date", "2025-06-01"),
                ("quantity", "5"),
            ],
            OVERSELL_NAMELESS,
        ),
        split_credit_case(
            "split credit zero quantity (400)",
            &[
                ("instrument_id", "{instrument:INFY}"),
                ("trade_date", "2025-06-01"),
                ("quantity", "0"),
            ],
            &[],
        ),
        split_credit_case(
            "split credit unknown instrument (404)",
            &[
                ("instrument_id", "999999"),
                ("trade_date", "2025-06-01"),
                ("quantity", "3"),
            ],
            &[],
        ),
        split_credit_case(
            "split credit bad instrument id (422)",
            &[
                ("instrument_id", "abc"),
                ("trade_date", "2025-06-01"),
                ("quantity", "3"),
            ],
            &[],
        ),
        split_credit_case(
            "split credit bad date (422)",
            &[
                ("instrument_id", "{instrument:INFY}"),
                ("trade_date", "2025-13-01"),
                ("quantity", "3"),
            ],
            &[],
        ),
        rollback_case(
            "rollback demo import",
            "/api/v1/trades/import/{batch:kite_tradebook_2024_2025.csv}",
            &[],
        ),
        rollback_case(
            "rollback import without trades, oversold",
            "/api/v1/trades/import/{batch:kite_tradebook_2023_2024.csv}",
            OVERSELL,
        ),
        rollback_case(
            "rollback unknown batch",
            "/api/v1/trades/import/no-such-batch",
            &[],
        ),
        // Stage 5 — manual OHLC upload.
        upload_ohlc_case(
            "upload ohlc mixed rows",
            &[("instrument_id", "{instrument:SGBAUG29}")],
            &[("file", "ohlc/mixed_rows.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc adj close, CRLF",
            &[("instrument_id", "{instrument:SGBAUG29}")],
            &[("file", "ohlc/adj_close_crlf.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc latin-1, missing columns",
            &[("instrument_id", "{instrument:SGBAUG29}")],
            &[("file", "ohlc/latin1_missing_columns.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc empty file",
            &[("instrument_id", "{instrument:SGBAUG29}")],
            &[("file", "ohlc/empty.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc blank first line",
            &[("instrument_id", "{instrument:SGBAUG29}")],
            &[("file", "ohlc/blank_first_line.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc duplicate headers",
            &[("instrument_id", "{instrument:SGBAUG29}")],
            &[("file", "ohlc/duplicate_headers.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc NaN and inf closes (500)",
            &[("instrument_id", "{instrument:SGBAUG29}")],
            &[("file", "ohlc/nan_and_inf_closes.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc many errors",
            &[("instrument_id", "{instrument:SGBAUG29}")],
            &[("file", "ohlc/many_errors.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc unprintable header",
            &[("instrument_id", "{instrument:SGBAUG29}")],
            &[("file", "ohlc/unprintable_header.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc over existing closes",
            &[("instrument_id", "{instrument:RELIANCE}")],
            &[("file", "ohlc/overlap_existing.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc unknown instrument",
            &[("instrument_id", " 0999999 ")],
            &[("file", "ohlc/mixed_rows.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc bad instrument id (422)",
            &[("instrument_id", "abc")],
            &[("file", "ohlc/mixed_rows.csv")],
        ),
        upload_ohlc_case(
            "upload ohlc without file (422)",
            &[("instrument_id", "{instrument:SGBAUG29}")],
            &[],
        ),
        upload_ohlc_case(
            "upload ohlc file as text (422)",
            &[
                ("instrument_id", "{instrument:SGBAUG29}"),
                ("file", "hello"),
            ],
            &[],
        ),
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
    .into_iter()
    .chain(stage6_write_cases())
    .chain(stage8_write_cases())
    .chain(stage9_write_cases())
    .chain(stage11_write_cases())
    .chain(stage12_write_cases())
    .collect()
}

const MANUAL_ASSETS: Table = Table {
    name: "manual_assets",
    ignore_columns: &["id", "created_at", "updated_at"],
};
/// Stage 6: the stored USD/INR payload with its timestamp masked (the text format is compared).
const USDINR_RATE: Table = Table {
    name: "(SELECT key, regexp_replace(value_json, '\"fetched_at\": \"[^\"]*\"', \
           '\"fetched_at\": \"?\"') AS value_json FROM app_config WHERE key = 'usdinr_rate')",
    ignore_columns: &[],
};
const KITE_CONFIG: Table = Table {
    name: "kite_config",
    ignore_columns: &["updated_at"],
};
const KITE_SYNC_LOG: Table = Table {
    name: "kite_sync_log",
    ignore_columns: &["id", "synced_at"],
};
const KITE_TABLES: &[Table] = &[KITE_CONFIG, KITE_SYNC_LOG];

/// Stage 6 Kite states. No case gives Python a usable token while it would call Kite: Python's
/// Kite URL is fixed, so a call would leave the parity stack.
const KITE_CONFIGURED: &str = "INSERT INTO kite_config (id, api_key, api_secret, access_token, \
     access_token_expiry, redirect_url, updated_at) VALUES (1, 'demo-key', 'demo-secret', \
     'tok-abcdef123456', '2099-01-01 06:00:00', 'http://x/cb', '2026-01-01')";
const KITE_EXPIRED: &str = "INSERT INTO kite_config (id, api_key, api_secret, access_token, \
     access_token_expiry) VALUES (1, 'demo-key', 'demo-secret', 'tok', '2020-01-01 06:00:00')";
const KITE_NO_TOKEN: &str =
    "INSERT INTO kite_config (id, api_key, api_secret) VALUES (1, 'demo-key', 'demo-secret')";
const KITE_SYNC_LOGS: &str = "INSERT INTO kite_sync_log (synced_at, status, holdings_count, \
     positions_count, error_message, access_token_hint) VALUES \
     ('2026-12-01 10:00:00', 'SUCCESS', 7, 1, NULL, '123456'), \
     ('2026-12-02 10:00:00.5', 'MISMATCH', 6, 0, 'Out of sync: 1 new on Kite', '123456')";
const KITE_SYNC_LOG_NULL: &str =
    "INSERT INTO kite_sync_log (synced_at, status) VALUES (NULL, 'FAILED')";
const NO_MARKET_HOLDINGS: &str = "DELETE FROM holdings WHERE instrument_id IN \
     (SELECT id FROM instruments WHERE instrument_type <> 'MF')";

/// A manual-asset route (urlencoded, as the frontend sends it); asset ids differ between runs.
fn manual_asset_case(
    name: &'static str,
    method: Method,
    path: &'static str,
    fields: &'static [(&'static str, &'static str)],
    setup_sql: &'static [&'static str],
) -> WriteCase {
    WriteCase {
        name,
        method,
        path,
        body: CaseBody::Form(fields),
        setup_sql,
        ignore_response_keys: &["id"],
        tables: &[MANUAL_ASSETS],
        rel_tol: DEFAULT_TOL,
    }
}

/// A Kite or USD/INR route with no Kite call; volatile timestamps are ignored.
fn kite_case(
    name: &'static str,
    method: Method,
    path: &'static str,
    fields: &'static [(&'static str, &'static str)],
    setup_sql: &'static [&'static str],
    tables: &'static [Table],
) -> WriteCase {
    WriteCase {
        name,
        method,
        path,
        body: CaseBody::Form(fields),
        setup_sql,
        ignore_response_keys: &["synced_at", "timestamp", "fetched_at"],
        tables,
        rel_tol: DEFAULT_TOL,
    }
}

fn stage6_write_cases() -> Vec<WriteCase> {
    use Method as M;
    let fd = "/api/v1/manual-assets/fd";
    vec![
        manual_asset_case(
            "manual assets add fd",
            M::POST,
            fd,
            &[
                ("label", "New FD"),
                ("principal", "250000"),
                ("interest_rate", "7.25"),
                ("start_date", "2024-03-31"),
                ("maturity_date", "2029-03-31"),
                ("is_emergency_fund", "true"),
            ],
            &[],
        ),
        manual_asset_case(
            "manual assets add fd, matured, no flag",
            M::POST,
            fd,
            &[
                ("label", "FD2"),
                ("principal", "1000.5"),
                ("interest_rate", "6.1234"),
                ("start_date", "2027-01-01"),
                ("maturity_date", "2026-01-01"),
            ],
            &[],
        ),
        manual_asset_case(
            "manual assets add fd, zero principal",
            M::POST,
            fd,
            &[
                ("label", "Z"),
                ("principal", "0"),
                ("interest_rate", "7"),
                ("start_date", "2025-01-01"),
                ("maturity_date", "2026-01-01"),
                ("is_emergency_fund", "false"),
            ],
            &[],
        ),
        manual_asset_case(
            "manual assets add fd, bad date",
            M::POST,
            fd,
            &[
                ("label", "FD3"),
                ("principal", "1000"),
                ("interest_rate", "7"),
                ("start_date", "2025/01/01"),
                ("maturity_date", "2026-01-01"),
            ],
            &[],
        ),
        manual_asset_case(
            "manual assets add fd, empty label",
            M::POST,
            fd,
            &[
                ("label", ""),
                ("principal", "1000"),
                ("interest_rate", "7"),
                ("start_date", "2025-01-01"),
                ("maturity_date", "2026-01-01"),
            ],
            &[],
        ),
        manual_asset_case(
            "manual assets fd emergency flag",
            M::PUT,
            "/api/v1/manual-assets/fd/{manual_asset:FD}/emergency-fund",
            &[("is_emergency_fund", "true")],
            &[],
        ),
        manual_asset_case(
            "manual assets emergency flag on a non-FD",
            M::PUT,
            "/api/v1/manual-assets/fd/{manual_asset:PPF}/emergency-fund",
            &[("is_emergency_fund", "true")],
            &[],
        ),
        manual_asset_case(
            "manual assets emergency flag missing",
            M::PUT,
            "/api/v1/manual-assets/fd/{manual_asset:FD}/emergency-fund",
            &[],
            &[],
        ),
        manual_asset_case(
            "manual assets emergency flag not a bool",
            M::PUT,
            "/api/v1/manual-assets/fd/{manual_asset:FD}/emergency-fund",
            &[("is_emergency_fund", "maybe")],
            &[],
        ),
        manual_asset_case(
            "manual assets ppf update",
            M::POST,
            "/api/v1/manual-assets/ppf",
            &[("label", "PPF"), ("current_value", "812345.67")],
            &[],
        ),
        manual_asset_case(
            "manual assets ppf create, default label",
            M::POST,
            "/api/v1/manual-assets/ppf",
            &[("current_value", "5")],
            &["DELETE FROM manual_assets WHERE asset_type = 'PPF'"],
        ),
        manual_asset_case(
            "manual assets ppf with two rows",
            M::POST,
            "/api/v1/manual-assets/ppf",
            &[("current_value", "5")],
            &[
                "INSERT INTO manual_assets (asset_type, label, current_value) \
               VALUES ('PPF', 'PPF 2', 1)",
            ],
        ),
        manual_asset_case(
            "manual assets nps update",
            M::POST,
            "/api/v1/manual-assets/nps",
            &[("label", "NPS Tier 1"), ("current_value", "310000")],
            &[],
        ),
        manual_asset_case(
            "manual assets cash, empty label",
            M::POST,
            "/api/v1/manual-assets/cash",
            &[("label", ""), ("current_value", "99.99")],
            &[],
        ),
        manual_asset_case(
            "manual assets usd cash create",
            M::POST,
            "/api/v1/manual-assets/usd-cash",
            &[("label", "INDMoney Wallet"), ("current_value", "1234.56")],
            &[],
        ),
        manual_asset_case(
            "manual assets usd cash, bad number",
            M::POST,
            "/api/v1/manual-assets/usd-cash",
            &[("current_value", "abc")],
            &[],
        ),
        manual_asset_case(
            "manual assets foreign equity add",
            M::POST,
            "/api/v1/manual-assets/foreign-equity",
            &[
                ("label", "VOO"),
                ("current_value", "5000"),
                ("invested_value", "4200.5"),
            ],
            &[],
        ),
        manual_asset_case(
            "manual assets foreign equity add, no invested value",
            M::POST,
            "/api/v1/manual-assets/foreign-equity",
            &[("label", "QQQ"), ("current_value", "100")],
            &[],
        ),
        manual_asset_case(
            "manual assets foreign equity update",
            M::PUT,
            "/api/v1/manual-assets/foreign-equity/{manual_asset:FOREIGN_EQ}",
            &[
                ("label", "US Tech"),
                ("current_value", "1300"),
                ("invested_value", "0"),
            ],
            &[],
        ),
        manual_asset_case(
            "manual assets foreign equity update on an FD",
            M::PUT,
            "/api/v1/manual-assets/foreign-equity/{manual_asset:FD}",
            &[
                ("label", "US Tech"),
                ("current_value", "1300"),
                ("invested_value", "10"),
            ],
            &[],
        ),
        manual_asset_case(
            "manual assets delete",
            M::DELETE,
            "/api/v1/manual-assets/{manual_asset:FD}",
            &[],
            &[],
        ),
        manual_asset_case(
            "manual assets delete unknown id",
            M::DELETE,
            "/api/v1/manual-assets/999999",
            &[],
            &[],
        ),
        manual_asset_case(
            "manual assets list, usd cash, no stored rate",
            M::GET,
            "/api/v1/manual-assets",
            &[],
            &[
                "DELETE FROM app_config WHERE key = 'usdinr_rate'",
                "INSERT INTO manual_assets (asset_type, label, current_value) \
                 VALUES ('USD_CASH', 'W', 100.5)",
            ],
        ),
        manual_asset_case(
            "manual assets list, rate stored as text",
            M::GET,
            "/api/v1/manual-assets",
            &[],
            &["UPDATE app_config SET value_json = '{\"rate\": \"86.5\"}' \
               WHERE key = 'usdinr_rate'"],
        ),
        manual_asset_case(
            "manual assets list, unreadable rate",
            M::GET,
            "/api/v1/manual-assets",
            &[],
            &["UPDATE app_config SET value_json = 'garbage' WHERE key = 'usdinr_rate'"],
        ),
        manual_asset_case(
            "manual assets list, none",
            M::GET,
            "/api/v1/manual-assets",
            &[],
            &["DELETE FROM manual_assets"],
        ),
        manual_asset_case(
            "manual assets list, NULL emergency flag",
            M::GET,
            "/api/v1/manual-assets",
            &[],
            &["UPDATE manual_assets SET is_emergency_fund = NULL WHERE asset_type = 'FD'"],
        ),
        kite_case(
            "usdinr manual",
            M::POST,
            "/api/v1/usdinr/manual",
            &[("rate", "91.25")],
            &[],
            &[USDINR_RATE],
        ),
        kite_case(
            "usdinr manual, whole number",
            M::POST,
            "/api/v1/usdinr/manual",
            &[("rate", "88")],
            &[],
            &[USDINR_RATE],
        ),
        kite_case(
            "usdinr manual, empty rate",
            M::POST,
            "/api/v1/usdinr/manual",
            &[("rate", "")],
            &[],
            &[USDINR_RATE],
        ),
        kite_case(
            "kite status, configured with logs",
            M::GET,
            "/api/v1/kite/status",
            &[],
            &[KITE_CONFIGURED, KITE_SYNC_LOGS],
            &[],
        ),
        kite_case(
            "kite status, expired token",
            M::GET,
            "/api/v1/kite/status",
            &[],
            &[KITE_EXPIRED, KITE_SYNC_LOGS],
            &[],
        ),
        kite_case(
            "kite status, no token",
            M::GET,
            "/api/v1/kite/status",
            &[],
            &[KITE_NO_TOKEN],
            &[],
        ),
        kite_case(
            "kite status, logs without config",
            M::GET,
            "/api/v1/kite/status",
            &[],
            &[KITE_SYNC_LOGS],
            &[],
        ),
        kite_case(
            "kite status, log without time",
            M::GET,
            "/api/v1/kite/status",
            &[],
            &[KITE_CONFIGURED, KITE_SYNC_LOGS, KITE_SYNC_LOG_NULL],
            &[],
        ),
        kite_case(
            "kite config create",
            M::PUT,
            "/api/v1/kite/config",
            &[("api_key", "new-key"), ("api_secret", "new-secret")],
            &[],
            KITE_TABLES,
        ),
        kite_case(
            "kite config replace",
            M::PUT,
            "/api/v1/kite/config",
            &[("api_key", "k&y=1 é"), ("api_secret", "new-secret")],
            &[KITE_CONFIGURED, KITE_SYNC_LOGS],
            KITE_TABLES,
        ),
        kite_case(
            "kite config, missing secret",
            M::PUT,
            "/api/v1/kite/config",
            &[("api_key", "new-key")],
            &[],
            KITE_TABLES,
        ),
        kite_case(
            "kite config, empty key",
            M::PUT,
            "/api/v1/kite/config",
            &[("api_key", ""), ("api_secret", "s")],
            &[],
            KITE_TABLES,
        ),
        kite_case(
            "kite config delete",
            M::DELETE,
            "/api/v1/kite/config",
            &[],
            &[KITE_CONFIGURED, KITE_SYNC_LOGS],
            KITE_TABLES,
        ),
        kite_case(
            "kite config delete, none",
            M::DELETE,
            "/api/v1/kite/config",
            &[],
            &[],
            KITE_TABLES,
        ),
        kite_case(
            "kite sync, not configured",
            M::POST,
            "/api/v1/kite/sync",
            &[],
            &[],
            KITE_TABLES,
        ),
        kite_case(
            "kite sync, no token",
            M::POST,
            "/api/v1/kite/sync",
            &[],
            &[KITE_NO_TOKEN],
            KITE_TABLES,
        ),
        kite_case(
            "kite sync, expired token",
            M::POST,
            "/api/v1/kite/sync",
            &[],
            &[KITE_EXPIRED],
            KITE_TABLES,
        ),
        kite_case(
            "update ltp, not configured",
            M::POST,
            "/api/v1/portfolio/update-ltp",
            &[],
            &[],
            &[HOLDINGS],
        ),
        kite_case(
            "update ltp, no token",
            M::POST,
            "/api/v1/portfolio/update-ltp",
            &[],
            &[KITE_NO_TOKEN],
            &[HOLDINGS],
        ),
        kite_case(
            "update ltp, expired token",
            M::POST,
            "/api/v1/portfolio/update-ltp",
            &[],
            &[KITE_EXPIRED],
            &[HOLDINGS],
        ),
        kite_case(
            "update ltp, nothing to quote",
            M::POST,
            "/api/v1/portfolio/update-ltp",
            &[],
            &[KITE_CONFIGURED, NO_MARKET_HOLDINGS],
            &[HOLDINGS],
        ),
        kite_case(
            "usdinr refresh, not configured",
            M::POST,
            "/api/v1/usdinr/refresh",
            &[],
            &[],
            &[USDINR_RATE],
        ),
        kite_case(
            "usdinr refresh, no token",
            M::POST,
            "/api/v1/usdinr/refresh",
            &[],
            &[KITE_NO_TOKEN],
            &[USDINR_RATE],
        ),
        kite_case(
            "usdinr refresh, expired token",
            M::POST,
            "/api/v1/usdinr/refresh",
            &[],
            &[KITE_EXPIRED],
            &[USDINR_RATE],
        ),
    ]
}

const BACKGROUND_JOB: Table = Table {
    name: "background_job",
    ignore_columns: &[],
};
/// `read_at` is stamped with the time of the call, so only whether it is set is compared.
const BACKGROUND_JOB_READ: Table = Table {
    name: "(SELECT id, status, read_at IS NOT NULL AS is_read FROM background_job)",
    ignore_columns: &[],
};

/// Stage 8: one job row per status and kind, at fixed ids. None of them is running in either
/// process, so a cancel is a 409 on both sides. 900005 was read an hour ago (kept); 900006 was
/// read in 2020 (purged by `GET /jobs`).
const JOB_ROWS: &[&str] = &[
    "INSERT INTO background_job (id, kind, status, params, logs, summary, result, error, started_at, finished_at, read_at) VALUES \
     (900001, 'kite_price_history', 'done', '{}', '[\"Resolving instrument tokens…\", \"Syncing 2 instrument(s)…\", \"[1/2] RELIANCE — +4 row(s) (latest: 2026-07-06)\", \"Recomputing XIRR…\"]', \
      '2 instruments · 4 rows · latest 2026-07-06 · 1 failed', \
      '{\"result\": {\"instruments_synced\": 2, \"rows_added\": 4, \"latest_price_date\": \"2026-07-06\", \"failed\": [\"HDFCBANK: kite: x\"], \"no_data\": [], \"price_mismatches\": []}, \"index\": null, \"ltp\": {\"updated\": 3, \"timestamp\": \"2026-12-20T10:05:00.5\", \"errors\": []}}', \
      NULL, '2026-12-20 10:00:00.123456', '2026-12-20 10:05:00', NULL), \
     (900002, 'kite_index_history', 'failed', '{}', '[]', 'Kite not configured. Add API key and secret first.', NULL, 'Kite not configured. Add API key and secret first.', '2026-12-20 11:00:00', '2026-12-20 11:00:00.000001', NULL), \
     (900003, 'kite_price_history', 'running', '{}', '[\"Resolving instrument tokens…\"]', NULL, NULL, NULL, '2026-12-20 12:00:00', NULL, NULL), \
     (900004, 'mf_nav_history', 'running', '{\"source\": \"mfapi\"}', '[\"Syncing NAV history from mfapi.in…\"]', NULL, NULL, NULL, '2026-12-20 12:30:00', NULL, NULL), \
     (900007, 'kite_index_history', 'waiting_login', '{}', '[\"Kite token expired — waiting up to 10 min for login…\"]', NULL, NULL, NULL, '2026-12-20 13:00:00', NULL, NULL), \
     (900006, 'mf_nav_history', 'done', '{\"source\": \"amfi\"}', '[\"Fetching latest NAVs from the AMFI daily feed…\"]', 'AMFI: 9 updated · latest 2026-11-10', '{\"source\": \"amfi\", \"updated\": 9, \"missing\": [], \"latest_nav_date\": \"2026-11-10\"}', NULL, '2019-12-31 10:00:00', '2019-12-31 10:01:00', '2020-01-01 10:00:00')",
    "INSERT INTO background_job (id, kind, status, params, logs, summary, result, error, started_at, finished_at, read_at) VALUES \
     (900005, 'mf_disclosures', 'done', '{}', '[\"Loading AMFI classification…\", \"Done ✓\"]', 'All schemes up to date', '{\"amfi\": {}, \"ingest\": {\"already_current\": true, \"unmatched_equities\": []}, \"books\": {}, \"nse\": {\"note\": \"é ₹ \\\\u00e9\"}}', NULL, \
      '2026-12-19 09:00:00', '2026-12-19 09:10:00', date_trunc('hour', now() AT TIME ZONE 'Asia/Kolkata') - interval '1 hour')",
];

fn job_case(name: &'static str, method: Method, path: &'static str) -> WriteCase {
    WriteCase {
        name,
        method,
        path,
        body: CaseBody::None,
        setup_sql: JOB_ROWS,
        ignore_response_keys: &[],
        tables: &[BACKGROUND_JOB],
        rel_tol: DEFAULT_TOL,
    }
}

fn job_start_case(name: &'static str, body: CaseBody) -> WriteCase {
    WriteCase {
        body,
        ..job_case(name, Method::POST, "/api/v1/jobs")
    }
}

/// Stage 8: the jobs routes on rows that no process is running. Starting a Kite job is replayed
/// against a mocked Kite in `write_parity_kite_jobs`; here only the rejected starts.
fn stage8_write_cases() -> Vec<WriteCase> {
    use Method as M;
    vec![
        job_case("jobs list purges old read jobs", M::GET, "/api/v1/jobs"),
        WriteCase {
            setup_sql: &[],
            ..job_case("jobs list, empty", M::GET, "/api/v1/jobs")
        },
        job_case("job detail, done", M::GET, "/api/v1/jobs/900001"),
        job_case("job detail, failed", M::GET, "/api/v1/jobs/900002"),
        job_case("job detail, running", M::GET, "/api/v1/jobs/900003"),
        job_case("job detail, read", M::GET, "/api/v1/jobs/900005"),
        job_case("job detail, missing", M::GET, "/api/v1/jobs/999999"),
        job_case("job detail, bad id", M::GET, "/api/v1/jobs/abc"),
        WriteCase {
            ignore_response_keys: &["read_at"],
            tables: &[BACKGROUND_JOB_READ],
            ..job_case("job read", M::POST, "/api/v1/jobs/900001/read")
        },
        job_case("job read, running", M::POST, "/api/v1/jobs/900003/read"),
        job_case(
            "job read, already read",
            M::POST,
            "/api/v1/jobs/900005/read",
        ),
        job_case("job read, missing", M::POST, "/api/v1/jobs/999999/read"),
        job_case("job delete", M::DELETE, "/api/v1/jobs/900002"),
        job_case("job delete, waiting", M::DELETE, "/api/v1/jobs/900007"),
        job_case("job delete, missing", M::DELETE, "/api/v1/jobs/999999"),
        job_case("jobs clear", M::DELETE, "/api/v1/jobs"),
        job_case(
            "job cancel, Kite job not running",
            M::POST,
            "/api/v1/jobs/900003/cancel",
        ),
        job_case(
            "job cancel, Kite job finished",
            M::POST,
            "/api/v1/jobs/900001/cancel",
        ),
        job_case(
            "job cancel, MF NAV job not running",
            M::POST,
            "/api/v1/jobs/900004/cancel",
        ),
        job_case(
            "job cancel, MF disclosures job finished",
            M::POST,
            "/api/v1/jobs/900005/cancel",
        ),
        job_case("job cancel, missing", M::POST, "/api/v1/jobs/999999/cancel"),
        job_start_case("job start, empty object", CaseBody::Json("{}")),
        job_start_case(
            "job start, unknown kind",
            CaseBody::Json(r#"{"kind": "bogus"}"#),
        ),
        job_start_case(
            "job start, params not an object",
            CaseBody::Json(r#"{"kind": "kite_index_history", "params": 5}"#),
        ),
        job_start_case("job start, not JSON", CaseBody::Json("notjson")),
        job_start_case(
            "job start, form body",
            CaseBody::Form(&[("kind", "kite_index_history")]),
        ),
    ]
}

const NAV_TRACKED: Table = Table {
    name: "(SELECT instruments.tradingsymbol, instruments.isin FROM nav_tracked_instruments \
           JOIN instruments ON instruments.id = nav_tracked_instruments.instrument_id)",
    ignore_columns: &[],
};
const NAV_HISTORY_COUNTS: Table = Table {
    name: "(SELECT instruments.tradingsymbol, count(*) AS n, max(nav_history.nav_date) AS last_date \
           FROM nav_history LEFT JOIN instruments ON instruments.id = nav_history.instrument_id \
           GROUP BY instruments.tradingsymbol)",
    ignore_columns: &[],
};
const NAV_TRACKED_TABLES: &[Table] = &[NAV_TRACKED, INSTRUMENTS, NAV_HISTORY_COUNTS];

/// Stage 9: tracked-only instruments (never traded): one with NAV history and a name, one with
/// only a symbol, one with only an ISIN; plus an untracked, never-traded stock.
const TRACKED_ONLY: &[&str] = &[
    "INSERT INTO instruments (isin, tradingsymbol, exchange, instrument_type, name, created_at, updated_at) VALUES \
     ('INF000TRACK1', 'TRACKONLY', 'BSE', 'MF', 'Aardvark Tracked Fund', now(), now()), \
     (NULL, 'SYMBOLONLY', 'BSE', 'MF', NULL, now(), now()), \
     ('INF000TRACK3', NULL, 'BSE', 'ETF', '', now(), now()), \
     ('INE000UNTRK1', 'UNTRACKED', 'NSE', 'STOCK', 'Untracked Stock', now(), now())",
    "INSERT INTO nav_tracked_instruments (instrument_id, created_at) SELECT id, now() FROM instruments \
     WHERE isin IN ('INF000TRACK1', 'INF000TRACK3') OR tradingsymbol = 'SYMBOLONLY' ORDER BY id",
    "INSERT INTO nav_history (instrument_id, nav_date, nav, created_at) SELECT id, d::date, 10.5, now() \
     FROM instruments, generate_series('2026-07-01'::date, '2026-07-05'::date, '1 day') AS d \
     WHERE tradingsymbol = 'TRACKONLY'",
];
/// Stage 9: a never-traded instrument that still has a holding (the instrument delete fails).
const UNTRADED_HOLDING: &[&str] = &["DELETE FROM trades WHERE instrument_id = \
     (SELECT id FROM instruments WHERE tradingsymbol = 'INF789F01YN0')"];

fn nav_tracked_delete_case(
    name: &'static str,
    path: &'static str,
    setup_sql: &'static [&'static str],
) -> WriteCase {
    WriteCase {
        setup_sql,
        ignore_response_keys: &["instrument_id"],
        ..delete_case(name, path, NAV_TRACKED_TABLES)
    }
}

/// Stage 9: the NAV-tracked routes. The MF NAV job itself is replayed against mocked upstreams
/// in `write_parity_mf_nav_jobs`.
fn stage9_write_cases() -> Vec<WriteCase> {
    vec![
        WriteCase {
            ignore_response_keys: &["instrument_id"],
            ..get_after_setup(
                "nav-tracked, name fallbacks and order",
                "/api/v1/mf/nav-tracked",
                TRACKED_ONLY,
            )
        },
        nav_tracked_delete_case(
            "nav-tracked delete, traded fund",
            "/api/v1/mf/nav-tracked/{instrument:INF789F01YN0}",
            &[],
        ),
        nav_tracked_delete_case(
            "nav-tracked delete, tracked only",
            "/api/v1/mf/nav-tracked/{instrument:TRACKONLY}",
            TRACKED_ONLY,
        ),
        nav_tracked_delete_case(
            "nav-tracked delete, untracked and never traded",
            "/api/v1/mf/nav-tracked/{instrument:UNTRACKED}",
            TRACKED_ONLY,
        ),
        nav_tracked_delete_case(
            "nav-tracked delete, never traded but held",
            "/api/v1/mf/nav-tracked/{instrument:INF789F01YN0}",
            UNTRADED_HOLDING,
        ),
        nav_tracked_delete_case(
            "nav-tracked delete, missing",
            "/api/v1/mf/nav-tracked/999999",
            &[],
        ),
        nav_tracked_delete_case(
            "nav-tracked delete, bad id",
            "/api/v1/mf/nav-tracked/abc",
            &[],
        ),
    ]
}

/// Stage 11: read-only routes compared after `setup_sql` has changed the demo data. Each scenario
/// resets once; both backends then read the same rows.
struct Scenario {
    name: &'static str,
    setup_sql: &'static [&'static str],
    /// Disclosure books inserted after `setup_sql` (stage 12).
    books: &'static [Book],
    paths: &'static [&'static str],
    ignore_keys: &'static [&'static str],
}

/// Stage 12: one `mf_disclosure_book` row built from an OpenFin holdings payload under
/// `tests/fixtures/`: its `amfi_code` (`"0"` if absent), `scheme.category`, `meta.as_of`, `meta`
/// and `holdings`. `meta` and `holdings` replace the payload's with raw JSON text.
struct Book {
    scheme_isin: &'static str,
    fixture: &'static str,
    meta: Option<&'static str>,
    holdings: Option<&'static str>,
}

const fn book(scheme_isin: &'static str, fixture: &'static str) -> Book {
    Book {
        scheme_isin,
        fixture,
        meta: None,
        holdings: None,
    }
}

async fn insert_book(pool: &PgPool, book: &Book) {
    let path = format!(
        "{}/tests/fixtures/{}",
        env!("CARGO_MANIFEST_DIR"),
        book.fixture
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{path}: {err}"));
    let payload: Value = serde_json::from_str(&text).unwrap();
    let meta = book
        .meta
        .map_or_else(|| payload["meta"].to_string(), str::to_string);
    let holdings = book
        .holdings
        .map_or_else(|| payload["holdings"].to_string(), str::to_string);
    sqlx::query(
        "INSERT INTO mf_disclosure_book (scheme_isin, amfi_code, amfi_category, as_of, meta, \
         holdings, fetched_at) VALUES ($1, $2, $3, $4::date, $5::jsonb, $6::jsonb, now())",
    )
    .bind(book.scheme_isin)
    .bind(payload["amfi_code"].as_str().unwrap_or("0"))
    .bind(payload["scheme"]["category"].as_str())
    .bind(payload["meta"]["as_of"].as_str())
    .bind(meta)
    .bind(holdings)
    .execute(pool)
    .await
    .unwrap_or_else(|err| panic!("book {} failed: {err}", book.fixture));
}

/// Every allocation read the Breakdown page sends.
const ALLOCATION_PATHS: &[&str] = &[
    "/api/v1/mf-breakdown/chart-data",
    "/api/v1/mf-breakdown/allocation-comparison?mode=anchored",
    "/api/v1/mf-breakdown/allocation-comparison?mode=free_float",
    "/api/v1/mf-breakdown/asset-class-comparison",
    "/api/v1/mf-breakdown/rebalance-plan?mode=anchored",
    "/api/v1/mf-breakdown/rebalance-plan?mode=free_float&cash=25000",
];

const fn allocation_scenario(name: &'static str, setup_sql: &'static [&'static str]) -> Scenario {
    Scenario {
        name,
        setup_sql,
        books: &[],
        paths: ALLOCATION_PATHS,
        ignore_keys: &[],
    }
}

const fn policy_scenario(name: &'static str, setup_sql: &'static [&'static str]) -> Scenario {
    Scenario {
        name,
        setup_sql,
        books: &[],
        paths: &["/api/v1/policy-tracker"],
        ignore_keys: &["generated_at"],
    }
}

/// Stocks that AMFI knows by name only (ISINs changed), two of them misspelt (fuzzy match), one
/// nameless (matched by tradingsymbol).
const STOCKS_OFF_AMFI: &[&str] = &[
    "UPDATE instruments SET isin = 'INX' || substr(isin, 4) WHERE instrument_type = 'STOCK'",
    "UPDATE instruments SET name = name || 'x' WHERE tradingsymbol IN ('INFY', 'CDSL')",
    "UPDATE instruments SET name = NULL WHERE tradingsymbol = 'RELIANCE'",
];
/// An AMFI row without a normalised name reached by the fuzzy match: 500 in both backends.
const NULL_AMFI_NAME: &[&str] = &[
    "UPDATE amfi_market_cap SET name_normalized = NULL \
     WHERE id = (SELECT min(id) FROM amfi_market_cap)",
    "UPDATE instruments SET isin = 'INX' || substr(isin, 4), name = name || 'qq' \
     WHERE instrument_type = 'STOCK'",
];
const NO_HOLDINGS_OR_MANUAL: &[&str] = &["DELETE FROM holdings", "DELETE FROM manual_assets"];
/// Only the SGB holding is left: no equity at all, so Python's int `0`s reach the JSON.
const NO_EQUITY_OR_MANUAL: &[&str] = &[
    "DELETE FROM manual_assets",
    "DELETE FROM holdings WHERE instrument_id IN \
     (SELECT id FROM instruments WHERE instrument_type IN ('STOCK', 'MF'))",
];
const TARGET_DEFAULTS: &[&str] = &[
    "DELETE FROM allocation_targets WHERE category IN ('Large Cap', 'Equity - Foreign')",
    "DELETE FROM asset_class_targets",
];
const LARGE_CAP_ZERO: &[&str] =
    &["UPDATE allocation_targets SET target_pct = 0 WHERE category = 'Large Cap'"];
const FOREIGN_ALL: &[&str] =
    &["UPDATE allocation_targets SET target_pct = 100 WHERE category = 'Equity - Foreign'"];
const FREE_FLOAT_SAVED: &[&str] = &["INSERT INTO allocation_targets \
     (category, alloc_mode, target_pct) VALUES ('Debt', 'free_float', 30), \
     ('Mid Cap', 'free_float', 20.5), ('Large Cap', 'free_float', 40), \
     ('Precious Metals', 'free_float', 9.5)"];
/// A holding priced at 0 (valued at cost) and one with no cost.
const PRICELESS_HOLDINGS: &[&str] = &[
    "UPDATE holdings SET last_price = 0 WHERE id = (SELECT min(id) FROM holdings)",
    "UPDATE holdings SET total_cost = NULL WHERE id = (SELECT max(id) FROM holdings)",
];
const EMERGENCY_FD_ONLY: &[&str] =
    &["DELETE FROM manual_assets WHERE asset_type <> 'FD' OR is_emergency_fund = false"];
const NO_EMERGENCY_FD: &[&str] = &["UPDATE manual_assets SET is_emergency_fund = false"];
/// A government bond, a nameless bond, the demo's gold and silver ETFs, an ISIN-less ETF and an
/// ETF with no stored breakdown, all held.
const BONDS_AND_ETFS: &[&str] = &[
    "INSERT INTO instruments (isin, tradingsymbol, exchange, instrument_type, name) VALUES \
     ('INE000BOND01', 'GOI2064', 'NSE', 'BOND', 'GOI 2064'), \
     (NULL, 'NOISIN', 'NSE', 'ETF', 'No isin ETF'), \
     ('INF000ETF001', 'OTHERETF', 'NSE', 'ETF', 'Other ETF'), \
     ('INE000BOND02', NULL, 'NSE', 'BOND', 'Nameless bond')",
    "INSERT INTO holdings (instrument_id, quantity, average_price, total_cost, last_price) \
     SELECT id, 10, 100, 1000, 110 FROM instruments WHERE isin IN ('INE000BOND01', \
     'INF000ETF001', 'INE000BOND02', 'INF204KB17I5', 'INF109KC1Y56') OR tradingsymbol = 'NOISIN'",
];

/// MON100's exchange close on its newest NAV date, at `factor` × NAV.
macro_rules! mon100_close {
    ($factor:literal) => {
        concat!(
            "INSERT INTO price_history (instrument_id, price_date, open, high, low, close) ",
            "SELECT instrument_id, nav_date, nav, nav, nav, nav * ",
            $factor,
            " FROM nav_history WHERE instrument_id = ",
            "(SELECT id FROM instruments WHERE isin = 'INF247L01AP3') ",
            "ORDER BY nav_date DESC LIMIT 1"
        )
    };
}
/// The acknowledgements of every manual trigger: this FY (with and without a fraction), last FY,
/// flags with no date, an empty audit note.
const POLICY_STATES: &[&str] = &["INSERT INTO policy_trigger_state \
     (key, value_bool, value_text, acknowledged_at, updated_at) VALUES \
     ('sp500_inflows_open', true, NULL, now(), now()), \
     ('ltcg_harvest_fy', true, NULL, date_trunc('second', now()) + interval '0.5 second', now()), \
     ('regime_review', true, NULL, date_trunc('day', now()), now()), \
     ('kotak_midcap_audit', true, 'Beat index by 2%', date_trunc('day', now()), now()), \
     ('bandhan_smallcap_audit', true, '', date_trunc('day', now()), now()), \
     ('nippon_sc_consolidation', true, NULL, NULL, now()), \
     ('goi2064_exit', false, NULL, now(), now()), \
     ('house_trigger', true, NULL, NULL, now())"];
const POLICY_STATES_LAST_FY: &[&str] = &["INSERT INTO policy_trigger_state \
     (key, value_bool, value_text, acknowledged_at, updated_at) VALUES \
     ('ltcg_harvest_fy', true, NULL, '2000-03-31 23:59:59', now()), \
     ('kotak_midcap_audit', true, 'old', '2000-06-01 09:30:00', now())"];

/// Stage 12: every composition read the Breakdown page sends, plus the other levels.
const COMPOSITION_PATHS: &[&str] = &[
    "/api/v1/mf-breakdown/unclassified-equities",
    "/api/v1/mf-breakdown/sector-list?level=sector",
    "/api/v1/mf-breakdown/sector-list?level=industry",
    "/api/v1/mf-breakdown/schemes",
    "/api/v1/mf-breakdown/scheme/INF789F01YN0",
    "/api/v1/mf-breakdown/scheme/INF174KA1CK2",
    "/api/v1/mf-breakdown/scheme/INF000ONE001",
    "/api/v1/mf-breakdown/category-composition",
    "/api/v1/mf-breakdown/sector-composition?level=sector",
    "/api/v1/mf-breakdown/sector-composition?level=basic_industry",
    "/api/v1/mf-breakdown/sector-stock-breakdown?level=sector",
    "/api/v1/mf-breakdown/sector-stock-breakdown?level=macro_sector",
];

const fn composition_scenario(name: &'static str, setup_sql: &'static [&'static str]) -> Scenario {
    Scenario {
        name,
        setup_sql,
        books: &[],
        paths: COMPOSITION_PATHS,
        ignore_keys: &[],
    }
}

/// Breakdown rows the demo seed does not have: unclassified equities (two spellings of one
/// company), blank and "Unknown" levels, a Debt row and a Cash row in the equity rollups, an
/// arbitrage pair, a category outside `_CAT_ORDER`, a negative weight, a gold row, and a fund with
/// one row and no instrument.
const BREAKDOWN_EDGE: &[&str] = &["INSERT INTO mf_scheme_breakdown (scheme_isin, name, \
     holding_type, holdings_pct, category, isin, macro_sector, sector, industry, basic_industry, \
     as_of, updated_at) VALUES \
     ('INF174KA1CK2', 'Zeta Widgets Ltd', 'Equity', 1.25, 'Unclassified Equity', NULL, NULL, \
      NULL, NULL, NULL, '2026-11-30', '2026-12-01 10:00:00'), \
     ('INF174KA1CK2', 'Alpha Gears Limited', 'Equity', 0.75, 'Unclassified Equity', \
      'INE999A01011', NULL, 'Unknown', NULL, NULL, '2026-11-30', '2026-12-01 10:00:00'), \
     ('INF789F01YN0', 'alpha gears ltd.', 'Equity', 0.5, 'Unclassified Equity', NULL, NULL, \
      NULL, NULL, NULL, NULL, '2026-12-02 11:30:00.123456'), \
     ('INF789F01YN0', 'Govt Securities', 'Debt', 4.0, 'Debt', NULL, NULL, NULL, NULL, NULL, \
      NULL, '2026-12-01 10:00:00'), \
     ('INF789F01YN0', 'HDFC Bank Ltd', 'Equity', 2.5, 'Equity - Arbitrage', 'INE040A01034', \
      'Financial Services', 'Financial Services', 'Banks', 'Private Sector Bank', NULL, \
      '2026-12-01 10:00:00'), \
     ('INF789F01YN0', 'Nifty Fut', 'Derivative', -2.5, 'Derivatives - Leveraged', NULL, NULL, \
      NULL, NULL, NULL, NULL, '2026-12-01 10:00:00'), \
     ('INF789F01YN0', 'Mystery Asset', 'Other', 0.3, 'Weird', NULL, NULL, 'Mystery', NULL, \
      NULL, NULL, '2026-12-01 10:00:00'), \
     ('INF174KA1CK2', 'Short Ltd', 'Equity', -0.4, 'Small Cap', NULL, NULL, 'Textiles', NULL, \
      NULL, NULL, '2026-12-01 10:00:00'), \
     ('INF174KA1CK2', 'Gold Bees', 'Equity', 0.6, 'Gold', NULL, NULL, 'Gold', NULL, NULL, NULL, \
      '2026-12-01 10:00:00'), \
     ('INF174KA1CK2', 'Treps', 'Cash', 0.9, 'Cash', NULL, 'Liquid / Money Market', \
      'Liquid / Money Market', '', NULL, NULL, '2026-12-01 10:00:00'), \
     ('INF000ONE001', 'Lonely Ltd', 'Equity', 100, 'Large Cap', NULL, NULL, '', NULL, NULL, \
      '2026-10-31', NULL)"];
/// The disclosure freshness record of the last check.
const FRESHNESS: &[&str] = &["INSERT INTO app_config (key, value_json) VALUES \
     ('mf_breakdown_last_check', '{\"checked_at\": \"2026-12-20T10:00:00.250000\", \
     \"server_latest_filing\": \"2026-11-30\", \"server_latest_portfolio_count\": 42, \
     \"extra\": [1]}')"];
/// Direct stocks classified by manual override (NSE has no row, or a blank level).
const STOCK_OVERRIDES: &[&str] = &[
    "DELETE FROM nse_industry_classification WHERE isin IN ('INE009A01021', 'INE918I01026')",
    "UPDATE nse_industry_classification SET sector = '', basic_industry = NULL \
     WHERE isin = 'INE002A01018'",
    "INSERT INTO equity_sector_override (name_normalized, raw_name, macro_sector, sector, \
     industry, basic_industry, updated_at) VALUES \
     ('infosys', 'Infosys Ltd', 'Information Technology', 'Software Services', NULL, NULL, \
      now()), \
     ('reliance industries', 'Reliance', NULL, 'Energy', NULL, 'Refineries', now()), \
     ('central depository services', 'CDSL', '', '', NULL, NULL, now())",
];
/// Fund instruments without a tradingsymbol, without any name, and a third fund that holds only
/// commodities.
const SCHEME_NAMES: &[&str] = &[
    "UPDATE instruments SET tradingsymbol = NULL WHERE isin = 'INF174KA1CK2'",
    "UPDATE instruments SET tradingsymbol = '', name = NULL WHERE isin = 'INF247L01AP3'",
];

/// Stage 12: `GET /mf-breakdown/changes` on stored disclosure books.
const fn changes_scenario(
    name: &'static str,
    setup_sql: &'static [&'static str],
    books: &'static [Book],
) -> Scenario {
    Scenario {
        name,
        setup_sql,
        books,
        paths: &["/api/v1/mf-breakdown/changes"],
        ignore_keys: &[],
    }
}

const PPFAS: &str = "INF879O01027";
/// The Parag Parikh Flexi Cap fund held, and HDFC Bank's NSE sector blank.
const PPFAS_HELD: &[&str] = &[
    "INSERT INTO instruments (isin, tradingsymbol, exchange, instrument_type, name) VALUES \
     ('INF879O01027', 'INF879O01027', 'MF', 'MF', 'Parag Parikh Flexi Cap Fund - Direct Growth')",
    "INSERT INTO holdings (instrument_id, quantity, average_price, total_cost, last_price) \
     SELECT id, 1250.5, 80, 100040, 92.0527 FROM instruments WHERE isin = 'INF879O01027'",
    "UPDATE nse_industry_classification SET sector = '' WHERE isin = 'INE040A01034'",
];
const PPFAS_SEP: Book = book(PPFAS, "mf_disclosures/h_122639_2026-09-30.json");
const PPFAS_OCT: Book = book(PPFAS, "mf_disclosures/h_122639_2026-10-31.json");
const PPFAS_NOV: Book = book(PPFAS, "mf_disclosures/h_122639_2026-11-30.json");
const PPFAS_BOOKS: &[Book] = &[PPFAS_SEP, PPFAS_OCT, PPFAS_NOV];
/// Five funds: PPFAS (three books), Kotak (two derived books), MON100 (one book, not an equity
/// fund), an unheld fund (two books) and UTI (latest book in an unknown unit).
const SEVERAL_FUNDS: &[Book] = &[
    PPFAS_SEP,
    PPFAS_OCT,
    PPFAS_NOV,
    book("INF174KA1CK2", "mf_disclosures/h_900005_2026-09-30.json"),
    book("INF174KA1CK2", "mf_disclosures/h_900005_2026-10-31.json"),
    book("INF247L01AP3", "mf_disclosures/h_114984_2026-11-30.json"),
    book("INF000UNHELD", "mf_disclosures/h_900005_2026-09-15.json"),
    book("INF000UNHELD", "mf_disclosures/h_900005_2026-11-15.json"),
    book("INF789F01YN0", "mf_disclosures/h_900002_served.json"),
    book("INF789F01YN0", "mf_disclosures/h_900003_usd.json"),
];
/// Kotak's books: a hand-made previous book (string, boolean, missing and zero quantities, one
/// ISIN twice, a futures leg, TREPS) against the stage 10 edge-shape book.
const EDGE_BOOKS: &[Book] = &[
    book("INF174KA1CK2", "mf_changes/edge_previous.json"),
    book("INF174KA1CK2", "mf_disclosures/h_edge.json"),
];
/// Books whose `meta` is null, an empty list, or in crores.
const META_SHAPES: &[Book] = &[
    PPFAS_OCT,
    Book {
        meta: Some("null"),
        ..PPFAS_NOV
    },
    book("INF174KA1CK2", "mf_disclosures/h_900005_2026-09-30.json"),
    Book {
        meta: Some("[]"),
        ..book("INF174KA1CK2", "mf_disclosures/h_900005_2026-10-31.json")
    },
    Book {
        meta: Some(r#"{"market_value_unit": "INR_CRORE"}"#),
        ..book("INF789F01YN0", "mf_disclosures/h_900005_2026-09-15.json")
    },
    Book {
        meta: Some(r#"{"market_value_unit": "INR_CRORE"}"#),
        ..book("INF789F01YN0", "mf_disclosures/h_900005_2026-11-15.json")
    },
];

const SCENARIOS: &[Scenario] = &[
    allocation_scenario("stocks matched by name", STOCKS_OFF_AMFI),
    allocation_scenario("null AMFI name", NULL_AMFI_NAME),
    allocation_scenario("no holdings or manual assets", NO_HOLDINGS_OR_MANUAL),
    allocation_scenario("no equity or manual assets", NO_EQUITY_OR_MANUAL),
    allocation_scenario("default targets", TARGET_DEFAULTS),
    allocation_scenario("large cap target zero", LARGE_CAP_ZERO),
    allocation_scenario("foreign target 100", FOREIGN_ALL),
    allocation_scenario("free float targets saved", FREE_FLOAT_SAVED),
    allocation_scenario("priceless holdings", PRICELESS_HOLDINGS),
    allocation_scenario("emergency FD only", EMERGENCY_FD_ONLY),
    allocation_scenario("no emergency FD", NO_EMERGENCY_FD),
    allocation_scenario("bonds and ETFs", BONDS_AND_ETFS),
    policy_scenario("MON100 premium low", &[mon100_close!("1.02")]),
    policy_scenario("MON100 premium elevated", &[mon100_close!("1.05")]),
    policy_scenario("MON100 premium high", &[mon100_close!("1.1")]),
    policy_scenario(
        "MON100 NAV zero",
        &[
            "UPDATE nav_history SET nav = 0 WHERE instrument_id = \
             (SELECT id FROM instruments WHERE isin = 'INF247L01AP3')",
            mon100_close!("1"),
        ],
    ),
    policy_scenario(
        "MON100 without NAV",
        &["DELETE FROM nav_history WHERE instrument_id = \
           (SELECT id FROM instruments WHERE isin = 'INF247L01AP3')"],
    ),
    policy_scenario(
        "Nifty 22% below peak",
        &[
            "UPDATE price_history SET close = close * 0.78 WHERE instrument_id = \
           (SELECT id FROM instruments WHERE tradingsymbol = 'NIFTY 50' AND instrument_type = 'INDEX') \
           AND price_date = (SELECT max(price_date) FROM price_history WHERE instrument_id = \
           (SELECT id FROM instruments WHERE tradingsymbol = 'NIFTY 50' AND instrument_type = 'INDEX'))",
        ],
    ),
    policy_scenario(
        "Nifty without prices",
        &["DELETE FROM price_history WHERE instrument_id = \
           (SELECT id FROM instruments WHERE tradingsymbol = 'NIFTY 50' AND instrument_type = 'INDEX')"],
    ),
    policy_scenario("acknowledged this FY", POLICY_STATES),
    policy_scenario("acknowledged last FY", POLICY_STATES_LAST_FY),
    policy_scenario("no holdings or manual assets", NO_HOLDINGS_OR_MANUAL),
    policy_scenario(
        "emergency fund intact",
        &["UPDATE manual_assets SET principal = 2000000 WHERE is_emergency_fund"],
    ),
    composition_scenario("breakdown edge rows", BREAKDOWN_EDGE),
    composition_scenario("freshness record", FRESHNESS),
    composition_scenario(
        "freshness record not a dict",
        &["INSERT INTO app_config (key, value_json) VALUES ('mf_breakdown_last_check', '[1]')"],
    ),
    composition_scenario(
        "freshness record empty",
        &["INSERT INTO app_config (key, value_json) VALUES ('mf_breakdown_last_check', '')"],
    ),
    composition_scenario(
        "breakdown row without updated_at",
        &[
            "UPDATE mf_scheme_breakdown SET updated_at = NULL WHERE id = \
           (SELECT min(id) FROM mf_scheme_breakdown WHERE scheme_isin = 'INF789F01YN0')",
        ],
    ),
    composition_scenario("stocks classified by override", STOCK_OVERRIDES),
    composition_scenario("stocks matched by name", STOCKS_OFF_AMFI),
    composition_scenario("null AMFI name", NULL_AMFI_NAME),
    composition_scenario("scheme names", SCHEME_NAMES),
    composition_scenario("no holdings or manual assets", NO_HOLDINGS_OR_MANUAL),
    composition_scenario("no equity or manual assets", NO_EQUITY_OR_MANUAL),
    composition_scenario("priceless holdings", PRICELESS_HOLDINGS),
    composition_scenario("bonds and ETFs", BONDS_AND_ETFS),
    composition_scenario(
        "no breakdown",
        &[
            "DELETE FROM mf_scheme_breakdown",
            "DELETE FROM nse_industry_classification",
        ],
    ),
    changes_scenario("one fund, three books", PPFAS_HELD, PPFAS_BOOKS),
    changes_scenario("one book only", PPFAS_HELD, &[PPFAS_SEP]),
    changes_scenario("several funds", PPFAS_HELD, SEVERAL_FUNDS),
    changes_scenario(
        "several funds, none held",
        &["DELETE FROM holdings"],
        SEVERAL_FUNDS,
    ),
    changes_scenario("edge-shape books", STOCK_OVERRIDES, EDGE_BOOKS),
    changes_scenario("book meta shapes", PPFAS_HELD, META_SHAPES),
    changes_scenario(
        "book meta a list",
        PPFAS_HELD,
        &[
            PPFAS_OCT,
            Book {
                meta: Some("[1]"),
                ..PPFAS_NOV
            },
        ],
    ),
    changes_scenario(
        "book unit unhashable",
        PPFAS_HELD,
        &[
            PPFAS_OCT,
            Book {
                meta: Some(r#"{"market_value_unit": ["INR"]}"#),
                ..PPFAS_NOV
            },
        ],
    ),
    changes_scenario(
        "book holdings null",
        PPFAS_HELD,
        &[
            PPFAS_OCT,
            Book {
                holdings: Some("null"),
                ..PPFAS_NOV
            },
        ],
    ),
    changes_scenario(
        "book quantity unparseable",
        PPFAS_HELD,
        &[
            PPFAS_OCT,
            Book {
                holdings: Some(
                    r#"[{"holding_type": "equity", "instrument": "ITC Limited",
                        "isin": "INE154A01025", "section": "Listed", "market_value": 10,
                        "quantity": "ten"}]"#,
                ),
                ..PPFAS_NOV
            },
        ],
    ),
];

/// Stage 11: target saves. A control row in another mode is inserted, then every target row is
/// rewritten in a later transaction, so `rewritten` tells which rows the call itself wrote (Python
/// skips the UPDATE of a target whose value does not change).
const TARGETS_TRACKED: &[&str] = &[
    "INSERT INTO allocation_targets (category, alloc_mode, target_pct) \
     VALUES ('Control', 'control', 1)",
    "UPDATE asset_class_targets SET target_pct = target_pct",
    "UPDATE allocation_targets SET target_pct = target_pct",
];
const FOREIGN_TARGET_MISSING: &[&str] = &[
    TARGETS_TRACKED[0],
    TARGETS_TRACKED[1],
    TARGETS_TRACKED[2],
    "DELETE FROM allocation_targets WHERE category = 'Equity - Foreign'",
];
const ALLOCATION_TARGETS: Table = Table {
    name: "(SELECT category, alloc_mode, target_pct, xmin::text::bigint > \
           (SELECT xmin::text::bigint FROM allocation_targets WHERE alloc_mode = 'control') \
           AS rewritten FROM allocation_targets)",
    ignore_columns: &[],
};
const ASSET_CLASS_TARGETS: Table = Table {
    name: "(SELECT asset_class, target_pct, xmin::text::bigint > \
           (SELECT xmin::text::bigint FROM allocation_targets WHERE alloc_mode = 'control') \
           AS rewritten FROM asset_class_targets)",
    ignore_columns: &[],
};

/// `POST /mf-breakdown/allocation-targets` or `/asset-class-targets` (urlencoded, as sent).
fn targets_case(
    name: &'static str,
    path: &'static str,
    fields: &'static [(&'static str, &'static str)],
    setup_sql: &'static [&'static str],
) -> WriteCase {
    WriteCase {
        name,
        method: Method::POST,
        path,
        body: CaseBody::Form(fields),
        setup_sql,
        ignore_response_keys: &[],
        tables: &[ALLOCATION_TARGETS, ASSET_CLASS_TARGETS],
        rel_tol: DEFAULT_TOL,
    }
}

/// Stage 11: policy trigger state and the event log; acknowledgement times are volatile.
const POLICY_STATE: Table = Table {
    name: "(SELECT key, value_bool, value_text, value_num, \
           acknowledged_at IS NOT NULL AS acknowledged FROM policy_trigger_state)",
    ignore_columns: &[],
};
const POLICY_EVENTS: Table = Table {
    name: "(SELECT trigger_key, status, detail #- '{detail,acknowledged_at}' AS detail \
           FROM policy_trigger_events)",
    ignore_columns: &[],
};
const AUDIT_STATE: &[&str] = &["INSERT INTO policy_trigger_state \
     (key, value_bool, value_text, value_num, acknowledged_at, updated_at) VALUES \
     ('kotak_midcap_audit', false, 'kept', 1.5, '2025-01-01', '2025-01-01')"];

/// `PUT /policy-tracker/state/{key}` with a JSON body.
fn policy_case(
    name: &'static str,
    path: &'static str,
    body: &'static str,
    setup_sql: &'static [&'static str],
) -> WriteCase {
    WriteCase {
        name,
        method: Method::PUT,
        path,
        body: CaseBody::Json(body),
        setup_sql,
        ignore_response_keys: &["acknowledged_at"],
        tables: &[POLICY_STATE, POLICY_EVENTS],
        rel_tol: DEFAULT_TOL,
    }
}

fn stage11_write_cases() -> Vec<WriteCase> {
    let alloc = "/api/v1/mf-breakdown/allocation-targets";
    let asset = "/api/v1/mf-breakdown/asset-class-targets";
    vec![
        targets_case(
            "allocation targets, some unchanged",
            alloc,
            &[
                ("mode", "anchored"),
                ("target_Large Cap", "50"),
                ("target_Mid Cap", "18.2"),
                ("target_Small Cap", "20.25"),
                ("target_Equity - Foreign", "0"),
            ],
            TARGETS_TRACKED,
        ),
        targets_case(
            "allocation targets, all changed",
            alloc,
            &[
                ("mode", "anchored"),
                ("target_Large Cap", "45"),
                ("target_Mid Cap", "30"),
                ("target_Small Cap", "25"),
                ("target_Equity - Foreign", "20"),
            ],
            TARGETS_TRACKED,
        ),
        targets_case(
            "allocation targets, first free float save",
            alloc,
            &[
                ("mode", "free_float"),
                ("target_Large Cap", "26"),
                ("target_Mid Cap", "18.2"),
                ("target_Small Cap", "7.8"),
                ("target_Equity - Foreign", "13"),
                ("target_Debt", "25"),
                ("target_Precious Metals", "10"),
            ],
            TARGETS_TRACKED,
        ),
        targets_case(
            "allocation targets, odd form",
            alloc,
            &[
                ("mode", "x"),
                ("target_A", "1.005"),
                ("target_B", "0.125"),
                ("target_C", "2.675"),
                ("target_D", "1e2"),
                ("target_E", " 1_0 "),
                ("target_F", ""),
                ("target_G", "abc"),
                ("target_A", "1.015"),
                ("other", "5"),
            ],
            TARGETS_TRACKED,
        ),
        targets_case(
            "allocation targets, mode only",
            alloc,
            &[("mode", "anchored")],
            TARGETS_TRACKED,
        ),
        targets_case(
            "allocation targets, empty form",
            alloc,
            &[],
            TARGETS_TRACKED,
        ),
        targets_case(
            "allocation targets, empty mode",
            alloc,
            &[("mode", ""), ("target_Large Cap", "10")],
            TARGETS_TRACKED,
        ),
        targets_case(
            "allocation targets, overflow",
            alloc,
            &[("mode", "anchored"), ("target_Large Cap", "10000")],
            TARGETS_TRACKED,
        ),
        targets_case(
            "allocation targets, infinity",
            alloc,
            &[("mode", "anchored"), ("target_Large Cap", "inf")],
            TARGETS_TRACKED,
        ),
        targets_case(
            "asset class targets, unchanged",
            asset,
            &[
                ("target_Equity", "65"),
                ("target_Debt", "30"),
                ("target_Precious_Metals", "5"),
                ("target_Equity_-_Foreign", "20"),
            ],
            TARGETS_TRACKED,
        ),
        targets_case(
            "asset class targets, changed",
            asset,
            &[
                ("target_Equity", "60"),
                ("target_Debt", "30.5"),
                ("target_Precious_Metals", "9.5"),
                ("target_Equity_-_Foreign", "25"),
            ],
            TARGETS_TRACKED,
        ),
        targets_case(
            "asset class targets, no foreign",
            asset,
            &[("target_Equity", "70"), ("target_Debt", "30")],
            TARGETS_TRACKED,
        ),
        targets_case(
            "asset class targets, foreign only",
            asset,
            &[("target_Equity_-_Foreign", "12.5")],
            TARGETS_TRACKED,
        ),
        targets_case(
            "asset class targets, foreign target inserted",
            asset,
            &[("target_Equity_-_Foreign", "12.5")],
            FOREIGN_TARGET_MISSING,
        ),
        targets_case(
            "asset class targets, empty form",
            asset,
            &[],
            TARGETS_TRACKED,
        ),
        targets_case(
            "asset class targets, odd form",
            asset,
            &[
                ("target_Gold_ETF", "3"),
                ("target_Gold ETF", "4"),
                ("target_Equity", "x"),
            ],
            TARGETS_TRACKED,
        ),
        policy_case(
            "policy state, house trigger on",
            "/api/v1/policy-tracker/state/house_trigger",
            r#"{"value_bool": true}"#,
            &[],
        ),
        policy_case(
            "policy state, house trigger off",
            "/api/v1/policy-tracker/state/house_trigger",
            r#"{"value_bool": false}"#,
            &[],
        ),
        policy_case(
            "policy state, LTCG acknowledged",
            "/api/v1/policy-tracker/state/ltcg_harvest_fy",
            r#"{"value_bool": true}"#,
            &[],
        ),
        policy_case(
            "policy state, audit with note",
            "/api/v1/policy-tracker/state/kotak_midcap_audit",
            r#"{"value_bool": true, "value_text": "Beat index by 2%"}"#,
            &[],
        ),
        policy_case(
            "policy state, existing row keeps other fields",
            "/api/v1/policy-tracker/state/kotak_midcap_audit",
            r#"{"value_bool": true}"#,
            AUDIT_STATE,
        ),
        policy_case(
            "policy state, coerced values",
            "/api/v1/policy-tracker/state/sp500_inflows_open",
            r#"{"value_bool": "yes", "value_num": "12.34567"}"#,
            &[],
        ),
        policy_case(
            "policy state, unknown key",
            "/api/v1/policy-tracker/state/unknown_key",
            r#"{"value_text": "x"}"#,
            &[],
        ),
        policy_case(
            "policy state, empty body object",
            "/api/v1/policy-tracker/state/goi2064_exit",
            "{}",
            &[],
        ),
        policy_case(
            "policy state, invalid boolean",
            "/api/v1/policy-tracker/state/house_trigger",
            r#"{"value_bool": 2}"#,
            &[],
        ),
        policy_case(
            "policy state, not an object",
            "/api/v1/policy-tracker/state/house_trigger",
            "[]",
            &[],
        ),
        policy_case(
            "policy state, key too long",
            "/api/v1/policy-tracker/state/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            r#"{"value_bool": true}"#,
            &[],
        ),
        policy_case(
            "policy state, number overflow",
            "/api/v1/policy-tracker/state/sp500_inflows_open",
            r#"{"value_num": 1e15}"#,
            &[],
        ),
    ]
}

/// Stage 12: unclassified equities to classify, every breakdown row's `updated_at` moved to a
/// marker so the snapshots show which rows a call rewrote, and existing overrides for one name.
const CLASSIFY_SETUP: &[&str] = &[
    BREAKDOWN_EDGE[0],
    "UPDATE mf_scheme_breakdown SET updated_at = '2000-01-01'",
    "INSERT INTO equity_category_override (name_normalized, raw_name, category, updated_at) \
     VALUES ('zeta widgets', 'Zeta (old)', 'Small Cap', '2000-01-01')",
    "INSERT INTO equity_sector_override (name_normalized, raw_name, macro_sector, sector, \
     industry, basic_industry, updated_at) VALUES ('zeta widgets', 'Zeta (old)', NULL, NULL, \
     NULL, 'Kept Basic', '2000-01-01')",
];
const BREAKDOWN_TRACKED: Table = Table {
    name: "(SELECT scheme_isin, name, holding_type, holdings_pct, category, isin, macro_sector, \
           sector, industry, basic_industry, as_of, updated_at > '2001-01-01' AS rewritten \
           FROM mf_scheme_breakdown)",
    ignore_columns: &[],
};
const CATEGORY_OVERRIDES: Table = Table {
    name: "(SELECT name_normalized, raw_name, category, updated_at > '2001-01-01' AS rewritten \
           FROM equity_category_override)",
    ignore_columns: &[],
};
const SECTOR_OVERRIDES: Table = Table {
    name: "(SELECT name_normalized, raw_name, macro_sector, sector, industry, basic_industry, \
           updated_at > '2001-01-01' AS rewritten FROM equity_sector_override)",
    ignore_columns: &[],
};
const CLASSIFY_TABLES: &[Table] = &[BREAKDOWN_TRACKED, CATEGORY_OVERRIDES, SECTOR_OVERRIDES];

/// `PATCH /mf-breakdown/classify-batch` (urlencoded `name` / `category` pairs, as sent).
fn classify_case(name: &'static str, fields: &'static [(&'static str, &'static str)]) -> WriteCase {
    WriteCase {
        name,
        method: Method::PATCH,
        path: "/api/v1/mf-breakdown/classify-batch",
        body: CaseBody::Form(fields),
        setup_sql: CLASSIFY_SETUP,
        ignore_response_keys: &[],
        tables: CLASSIFY_TABLES,
        rel_tol: DEFAULT_TOL,
    }
}

/// `PATCH /mf-breakdown/sector-classify-batch` (a JSON body, as sent).
fn sector_classify_case(name: &'static str, body: &'static str) -> WriteCase {
    WriteCase {
        name,
        method: Method::PATCH,
        path: "/api/v1/mf-breakdown/sector-classify-batch",
        body: CaseBody::Json(body),
        setup_sql: CLASSIFY_SETUP,
        ignore_response_keys: &[],
        tables: CLASSIFY_TABLES,
        rel_tol: DEFAULT_TOL,
    }
}

fn stage12_write_cases() -> Vec<WriteCase> {
    vec![
        classify_case(
            "classify, mixed batch",
            &[
                ("name", "Zeta Widgets Ltd"),
                ("category", "Mid Cap"),
                ("name", "alpha gears ltd."),
                ("category", "Large Cap"),
                ("name", "Alpha Gears Limited"),
                ("category", "Bogus Cap"),
                ("name", "Nobody Holds This"),
                ("category", "Equity - Foreign"),
                ("name", "Persistent Systems"),
                ("category", "Small Cap"),
            ],
        ),
        classify_case(
            "classify, same company twice",
            &[
                ("name", "Alpha Gears Limited"),
                ("category", "Mid Cap"),
                ("name", "alpha gears ltd."),
                ("category", "Mid Cap"),
            ],
        ),
        classify_case(
            "classify, more names than categories",
            &[
                ("name", "Zeta Widgets Ltd"),
                ("category", "Unclassified Equity"),
                ("name", "alpha gears ltd."),
            ],
        ),
        classify_case(
            "classify, nothing valid",
            &[("name", "Zeta Widgets Ltd"), ("category", "")],
        ),
        classify_case("classify, empty form", &[]),
        sector_classify_case(
            "sector classify, cascaded levels",
            r#"[{"name": "Zeta Widgets Ltd", "level": "industry", "value": " IT - Software "},
                {"name": "alpha gears ltd.", "level": "basic_industry", "value": "Heavy Electrical Equipment"},
                {"name": "Alpha Gears Limited", "level": "macro_sector", "value": "Industrials"},
                {"name": "Treps", "level": "sector", "value": "Cash Like"}]"#,
        ),
        sector_classify_case(
            "sector classify, values outside NSE's tree",
            r#"[{"name": "Short Ltd", "level": "bogus", "value": "Made Up"},
                {"name": "Zeta Widgets Ltd", "value": "Unknown"},
                {"name": "Lonely Ltd", "level": 5, "value": "Somewhere"},
                {"name": "Nobody Holds This", "level": null, "value": "Elsewhere"}]"#,
        ),
        sector_classify_case(
            "sector classify, blank values skipped",
            r#"[{"name": "Zeta Widgets Ltd", "level": "sector", "value": "   "},
                {"level": "sector", "value": ""}, {"value": null}, {"value": 0}]"#,
        ),
        sector_classify_case("sector classify, empty list", "[]"),
        sector_classify_case("sector classify, empty object", "{}"),
        sector_classify_case("sector classify, a string", r#""abc""#),
        sector_classify_case("sector classify, null", "null"),
        sector_classify_case("sector classify, invalid JSON", "[{"),
        sector_classify_case("sector classify, missing name", r#"[{"value": "Power"}]"#),
        sector_classify_case(
            "sector classify, value not a string",
            r#"[{"name": "Zeta Widgets Ltd", "value": 5}]"#,
        ),
        sector_classify_case(
            "sector classify, name not a string",
            r#"[{"name": 5, "value": "Power"}]"#,
        ),
    ]
}

/// Stage 6: `GET /kite/auth/callback` answers with a redirect; status and `Location` must match.
/// None of these reaches Kite (see `write_parity_kite` for the token exchange).
const REDIRECT_CASES: &[(&str, &[&str])] = &[
    (
        "/api/v1/kite/auth/callback?action=login&type=login&status=error",
        &[KITE_CONFIGURED],
    ),
    (
        "/api/v1/kite/auth/callback?status=success",
        &[KITE_CONFIGURED],
    ),
    (
        "/api/v1/kite/auth/callback?status=success&request_token=abc",
        &[],
    ),
    ("/api/v1/kite/auth/callback", &[]),
];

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

/// No connection reuse: uvicorn closes idle keep-alive connections after 5 s, and a request sent
/// on one it is closing fails with `IncompleteMessage`.
fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .pool_max_idle_per_host(0)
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

/// Replaces `{instrument:SYMBOL}` and `{batch:FILENAME}` with values from the parity database.
async fn resolve(pool: &PgPool, text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('{') {
        let Some(len) = rest[start..].find('}') else {
            break;
        };
        let token = &rest[start + 1..start + len];
        let lookup = if let Some(symbol) = token.strip_prefix("instrument:") {
            Some((
                "SELECT min(id)::text FROM instruments WHERE tradingsymbol = $1",
                symbol,
            ))
        } else if let Some(asset_type) = token.strip_prefix("manual_asset:") {
            Some((
                "SELECT min(id)::text FROM manual_assets WHERE asset_type = $1",
                asset_type,
            ))
        } else {
            token.strip_prefix("batch:").map(|file| {
                (
                    "SELECT batch_id FROM csv_import_log WHERE filename = $1",
                    file,
                )
            })
        };
        out.push_str(&rest[..start]);
        match lookup {
            Some((sql, key)) => {
                let value: Option<String> = sqlx::query_scalar(sql)
                    .bind(key)
                    .fetch_one(pool)
                    .await
                    .unwrap_or_else(|err| panic!("placeholder {token} failed: {err}"));
                out.push_str(
                    &value.unwrap_or_else(|| panic!("placeholder {token} matched nothing")),
                );
            }
            None => out.push_str(&rest[start..start + len + 1]),
        }
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    out
}

async fn build(
    client: &reqwest::Client,
    pool: &PgPool,
    base: &str,
    case: &WriteCase,
) -> reqwest::RequestBuilder {
    let path = resolve(pool, case.path).await;
    let request = client.request(case.method.clone(), format!("{base}{path}"));
    match &case.body {
        CaseBody::None => request,
        CaseBody::Json(raw) => request
            .header("content-type", "application/json")
            .body(*raw),
        CaseBody::Form(fields) => {
            let mut resolved = Vec::new();
            for (key, value) in *fields {
                resolved.push((*key, resolve(pool, value).await));
            }
            request.form(&resolved)
        }
        CaseBody::Multipart { fields, files } => {
            let mut form = reqwest::multipart::Form::new();
            for (key, value) in *fields {
                form = form.text(*key, resolve(pool, value).await);
            }
            for (key, file) in *files {
                let path = format!("{}/tests/fixtures/{file}", env!("CARGO_MANIFEST_DIR"));
                let bytes = std::fs::read(&path).unwrap_or_else(|err| panic!("{path}: {err}"));
                let name = file.rsplit('/').next().unwrap_or(file).to_string();
                form = form.part(*key, reqwest::multipart::Part::bytes(bytes).file_name(name));
            }
            request.multipart(form)
        }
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
    ignore_keys: &[&str],
) -> Option<String> {
    let (p_status, mut p_body) = fetch(client.get(format!("{}{path}", target.python))).await;
    let (r_status, mut r_body) = fetch(client.get(format!("{}{path}", target.rust))).await;
    strip_keys(&mut p_body, ignore_keys);
    strip_keys(&mut r_body, ignore_keys);
    if path.starts_with("/api/v1/mf-breakdown/changes") {
        canonical_bucket_ties(&mut p_body);
        canonical_bucket_ties(&mut r_body);
    }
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

/// Stage 12: `bucket_changes` (`app/services/disclosure_changes.py`) walks a Python set of
/// position keys, so buckets that tie on the sort key (Non-Equity last, then |trade_pp|, then
/// |delta_pp|) come out in an order that changes with `PYTHONHASHSEED`. Re-sorts every bucket list
/// by that key on the rounded values, then by label; a real ordering difference still shows.
fn canonical_bucket_ties(value: &mut Value) {
    match value {
        Value::Array(items) => {
            items.iter_mut().for_each(canonical_bucket_ties);
            if items.iter().all(|b| b.get("trade_pp").is_some()) {
                let key = |b: &Value| {
                    let abs = |k: &str| b[k].as_f64().unwrap_or(f64::NAN).abs();
                    (b["label"] == NON_EQUITY, abs("trade_pp"), abs("delta_pp"))
                };
                items.sort_by(|a, b| {
                    let (ka, kb) = (key(a), key(b));
                    ka.0.cmp(&kb.0)
                        .then(kb.1.total_cmp(&ka.1))
                        .then(kb.2.total_cmp(&ka.2))
                        .then_with(|| a["label"].as_str().cmp(&b["label"].as_str()))
                });
            }
        }
        Value::Object(map) => map.values_mut().for_each(canonical_bucket_ties),
        _ => {}
    }
}
const NON_EQUITY: &str = "Non-Equity";

#[tokio::test]
#[ignore]
async fn read_parity() {
    let target = Target::from_env();
    let client = client();
    let mut failures = Vec::new();
    for case in READ_CASES {
        failures
            .extend(read_case(&target, &client, case.path, case.rel_tol, case.ignore_keys).await);
    }
    for path in holdings_paths() {
        failures.extend(read_case(&target, &client, &path, DEFAULT_TOL, &[]).await);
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
            failures.extend(read_case(&target, &client, &path, case.rel_tol, &[]).await);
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
            let (status, mut body) = fetch(build(&client, &pool, base, &case).await).await;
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

/// Stage 11: every `SCENARIOS` path on both backends after the scenario's setup. Named
/// `write_parity_*` because it resets the demo data (`--skip write_parity` skips it on the live
/// stack).
#[tokio::test]
#[ignore]
async fn write_parity_scenarios() {
    let target = Target::from_env();
    let client = client();
    for base in [&target.python, &target.rust] {
        let (_, status) = fetch(client.get(format!("{base}/api/v1/status"))).await;
        assert_eq!(
            status["demo_mode"],
            Value::Bool(true),
            "scenarios run only against a DEMO_MODE stack; {base} is not one"
        );
    }
    let pool = PgPool::connect(&target.database).await.unwrap();
    let mut failures = Vec::new();
    for scenario in SCENARIOS {
        reset_demo(&client, &target.python).await;
        for sql in scenario.setup_sql {
            sqlx::query(sqlx::AssertSqlSafe(*sql))
                .execute(&pool)
                .await
                .unwrap_or_else(|err| panic!("{}: setup SQL {sql:?} failed: {err}", scenario.name));
        }
        for book in scenario.books {
            insert_book(&pool, book).await;
        }
        for path in scenario.paths {
            let failure =
                read_case(&target, &client, path, DEFAULT_TOL, scenario.ignore_keys).await;
            failures.extend(failure.map(|f| format!("[{}] {f}", scenario.name)));
        }
    }
    reset_demo(&client, &target.python).await;
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

/// Named `write_parity_*` so that `--skip write_parity` also skips it on the live stack.
#[tokio::test]
#[ignore]
async fn write_parity_redirects() {
    let target = Target::from_env();
    let client = client();
    let pool = PgPool::connect(&target.database).await.unwrap();
    let mut failures = Vec::new();
    for (path, setup_sql) in REDIRECT_CASES {
        let mut runs = Vec::new();
        for base in [&target.python, &target.rust] {
            reset_demo(&client, &target.python).await;
            for sql in *setup_sql {
                sqlx::query(sqlx::AssertSqlSafe(*sql))
                    .execute(&pool)
                    .await
                    .unwrap_or_else(|err| panic!("setup SQL {sql:?} failed: {err}"));
            }
            let res = client
                .get(format!("{base}{path}"))
                .send()
                .await
                .expect("request failed");
            let location = res
                .headers()
                .get("location")
                .map(|v| v.to_str().unwrap().to_string());
            runs.push((res.status().as_u16(), location));
        }
        if runs[0] != runs[1] {
            failures.push(format!(
                "GET {path}: {:?} (python) vs {:?} (rust)",
                runs[0], runs[1]
            ));
        }
    }
    reset_demo(&client, &target.python).await;
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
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

/// Stage 6: the Kite routes that call Kite, against `tests/fixtures/kite/expected.json`, which
/// `gen_kite_expected.py` (stage 6 subplan fixtures) recorded from the Python backend with the
/// same scenarios and a mocked Kite. Python's Kite base URL is fixed, so it cannot be pointed at
/// a mock from outside: the Rust app runs in-process against the parity database, with
/// `KITE_BASE_URL` at a wiremock server serving each scenario's `upstream` responses. The mock's
/// base URL is written as `{KITE}` on both sides; both are `http://127.0.0.1:` + five digits, so
/// the 80-character cut of the callback error falls in the same place.
#[tokio::test]
#[ignore]
async fn write_parity_kite() {
    let replay = KiteReplay::load("").await;
    let mut failures = Vec::new();
    for scenario in replay.scenarios() {
        let name = scenario["name"].as_str().unwrap();
        let server = replay.start(&scenario).await;
        let base = server.uri();
        let rust = replay.spawn_rust(&base).await;
        let request = &scenario["request"];
        let res = replay
            .client
            .request(
                request["method"].as_str().unwrap().parse().unwrap(),
                format!("{rust}{}", request["path"].as_str().unwrap()),
            )
            .send()
            .await
            .expect("request failed");
        let status = res.status().as_u16();
        let location = res
            .headers()
            .get("location")
            .map(|v| v.to_str().unwrap().replace(&base, "{KITE}"));
        let text = res.text().await.unwrap().replace(&base, "{KITE}");
        let mut body = serde_json::from_str(&text).unwrap_or(Value::String(text));
        let ignore: Vec<&str> = scenario["ignore_response_keys"]
            .as_array()
            .unwrap()
            .iter()
            .map(|k| k.as_str().unwrap())
            .collect();
        strip_keys(&mut body, &ignore);

        let want = &replay.expected[name];
        let mut diffs = Vec::new();
        if want["status"] != status {
            diffs.push(format!(
                "status {} (python) vs {status} (rust)",
                want["status"]
            ));
        }
        if want["location"].as_str() != location.as_deref() {
            diffs.push(format!(
                "location {} (python) vs {location:?} (rust)",
                want["location"]
            ));
        }
        let mut want_body = want["body"].clone();
        canonical_quote_order(&mut want_body);
        canonical_quote_order(&mut body);
        compare("$response", &want_body, &body, DEFAULT_TOL, &mut diffs);
        replay.compare_tables(&scenario, &base, &mut diffs).await;
        failures.extend(report(name, &diffs));
    }
    replay.finish(failures).await;
}

/// The Kite LTP update reads its holdings with no `ORDER BY`
/// (`app/services/kite_sync.py:33`), so the `i=` symbols of its `/quote` request follow heap order
/// and an error text that quotes that URL (`update ltp quote 429`) can list them in another order
/// in each backend. Sorts the query parameters of every `/quote?` URL in every string.
fn canonical_quote_order(value: &mut Value) {
    static QUOTE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"/quote\?([^'\s]+)").unwrap());
    match value {
        Value::String(s) => {
            let sorted = QUOTE.replace_all(s, |caps: &regex::Captures| {
                let mut params: Vec<&str> = caps[1].split('&').collect();
                params.sort_unstable();
                format!("/quote?{}", params.join("&"))
            });
            *s = sorted.into_owned();
        }
        Value::Array(items) => items.iter_mut().for_each(canonical_quote_order),
        Value::Object(map) => map.values_mut().for_each(canonical_quote_order),
        _ => {}
    }
}

/// A recorded-upstream scenario file: `tests/fixtures/{dir}/{prefix}scenarios.json` and the
/// Python results in `{prefix}expected.json`, replayed against the parity database with the
/// upstreams (Kite, or AMFI / mfapi.in / finapi) mocked by one wiremock server.
struct KiteReplay {
    fixtures: String,
    spec: Value,
    expected: Value,
    target: Target,
    client: reqwest::Client,
    pool: PgPool,
}

impl KiteReplay {
    async fn load(prefix: &str) -> Self {
        Self::load_dir("kite", prefix).await
    }

    async fn load_dir(dir: &str, prefix: &str) -> Self {
        let fixtures = format!("{}/tests/fixtures/{dir}", env!("CARGO_MANIFEST_DIR"));
        let read_json = |name: String| -> Value {
            let text = std::fs::read_to_string(format!("{fixtures}/{name}"))
                .unwrap_or_else(|err| panic!("{name}: {err}"));
            serde_json::from_str(&text).unwrap()
        };
        let spec = read_json(format!("{prefix}scenarios.json"));
        let expected = read_json(format!("{prefix}expected.json"));
        let target = Target::from_env();
        let client = client();
        let (_, status) = fetch(client.get(format!("{}/api/v1/status", target.python))).await;
        assert_eq!(
            status["demo_mode"],
            Value::Bool(true),
            "Kite replays run only against a DEMO_MODE stack"
        );
        let pool = PgPool::connect(&target.database).await.unwrap();
        Self {
            fixtures,
            spec,
            expected,
            target,
            client,
            pool,
        }
    }

    fn scenarios(&self) -> Vec<Value> {
        self.spec["scenarios"].as_array().unwrap().clone()
    }

    /// Starts a wiremock server serving the scenario's `upstream` responses (first listed wins;
    /// optional `query_i` / `query_from` / `query_start_date` matchers, `query` (every pair must
    /// match), `no_query` (a query key that must be absent), optional `delay_ms` before
    /// answering, optional `location` header), resets the demo data, runs `setup_sql` and fills
    /// the breakdown directory with the scenario's `breakdown` files (target name -> fixture).
    async fn start(&self, scenario: &Value) -> wiremock::MockServer {
        use wiremock::matchers::{method, path, query_param, query_param_is_missing};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let name = scenario["name"].as_str().unwrap();
        let server = MockServer::start().await;
        let base = server.uri();
        assert_eq!(
            base.len(),
            "http://127.0.0.1:18555".len(),
            "mock URL {base}"
        );
        for (i, up) in scenario["upstream"].as_array().unwrap().iter().enumerate() {
            let file = up["file"].as_str();
            let body = file
                .map(|f| {
                    std::fs::read_to_string(format!("{}/{f}", self.fixtures))
                        .unwrap_or_else(|err| panic!("{f}: {err}"))
                })
                .unwrap_or_default();
            let content_type = match file {
                Some(f) if f.ends_with(".csv") => "text/csv",
                Some(f) if f.ends_with(".txt") => "text/plain",
                _ => "application/json",
            };
            let mut response = ResponseTemplate::new(up["status"].as_u64().unwrap() as u16)
                .set_body_raw(body, content_type);
            if let Some(ms) = up["delay_ms"].as_u64() {
                response = response.set_delay(std::time::Duration::from_millis(ms));
            }
            if let Some(location) = up["location"].as_str() {
                response = response.insert_header("location", location);
            }
            let mut mock = Mock::given(method(up["method"].as_str().unwrap()))
                .and(path(up["path"].as_str().unwrap()));
            if let Some(value) = up["query_i"].as_str() {
                mock = mock.and(query_param("i", value));
            }
            if let Some(value) = up["query_from"].as_str() {
                mock = mock.and(query_param("from", value));
            }
            if let Some(value) = up["query_start_date"].as_str() {
                mock = mock.and(query_param("startDate", value));
            }
            if let Some(key) = up["no_query"].as_str() {
                mock = mock.and(query_param_is_missing(key));
            }
            if let Some(pairs) = up["query"].as_object() {
                for (key, value) in pairs {
                    mock = mock.and(query_param(key.as_str(), value.as_str().unwrap()));
                }
            }
            mock.respond_with(response)
                .with_priority(i as u8 + 1)
                .mount(&server)
                .await;
        }

        reset_demo(&self.client, &self.target.python).await;
        for sql in scenario["setup_sql"].as_array().unwrap() {
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str().unwrap().to_string()))
                .execute(&self.pool)
                .await
                .unwrap_or_else(|err| panic!("{name}: setup SQL failed: {err}"));
        }
        if let Some(files) = scenario["breakdown"].as_object() {
            let dir = breakdown_dir();
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (target, source) in files {
                let source = format!("{}/{}", self.fixtures, source.as_str().unwrap());
                std::fs::copy(&source, dir.join(target))
                    .unwrap_or_else(|err| panic!("{name}: {source}: {err}"));
            }
        }
        server
    }

    /// The Rust app in-process, on the parity database, with every upstream at `base`.
    async fn spawn_rust(&self, base: &str) -> String {
        let mut config = common::test_config(&self.target.python);
        config.database_url = self.target.database.clone();
        config.kite_base_url = base.to_string();
        config.amfi_nav_url = format!("{base}/spages/NAVAll.txt");
        config.mfapi_base_url = format!("{base}/mf");
        config.finapi_base_url = format!("{base}/api/mf");
        config.openfin_base_url = format!("{base}/api/v1");
        config.nse_equity_master_url = format!("{base}/content/equities/EQUITY_L.csv");
        config.nse_quote_url = format!("{base}/api/NextApi/apiClient/GetQuoteApi");
        config.mf_breakdown_dir = breakdown_dir().to_string_lossy().into_owned();
        let state = backend::state::AppState::new(config).unwrap();
        format!("http://{}", common::spawn(backend::app(state)).await)
    }

    /// Compares each of the scenario's tables with the recorded rows (both sorted).
    async fn compare_tables(&self, scenario: &Value, base: &str, diffs: &mut Vec<String>) {
        let name = scenario["name"].as_str().unwrap();
        let want = &self.expected[name];
        for table in scenario["tables"].as_array().unwrap() {
            let table = table.as_str().unwrap();
            let table_spec = &self.spec["tables"][table];
            let sql = table_spec["sql"].as_str().unwrap().to_string();
            let ignore_columns: Vec<String> = table_spec["ignore"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c.as_str().unwrap().to_string())
                .collect();
            let rows: Vec<(Value,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT to_jsonb(t) - $1::text[] FROM {sql} t"
            )))
            .bind(ignore_columns)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_else(|err| panic!("{name}: snapshot of {table} failed: {err}"));
            let sorted = |mut rows: Vec<Value>| {
                rows.sort_by_cached_key(|row| row.to_string());
                Value::Array(rows)
            };
            let got = sorted(
                rows.into_iter()
                    .map(|(row,)| {
                        serde_json::from_str(&row.to_string().replace(base, "{KITE}")).unwrap()
                    })
                    .collect(),
            );
            let want_rows = sorted(want["tables"][table].as_array().unwrap().clone());
            compare(&format!("${table}"), &want_rows, &got, DEFAULT_TOL, diffs);
        }
    }

    async fn finish(self, failures: Vec<String>) {
        reset_demo(&self.client, &self.target.python).await;
        assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
    }
}

/// The breakdown directory (`MF_BREAKDOWN_DIR`) of the in-process Rust app in the replays.
fn breakdown_dir() -> std::path::PathBuf {
    std::env::temp_dir().join("parity-mf-breakdown")
}

/// The normalisation `gen_kite_history_expected.py` applies: the mock's base URL (if any)
/// becomes `{KITE}`, today's ISO date `{TODAY}` and `(id=N)` `(id=?)` in every string.
/// Instrument ids change on every demo reset.
fn normalize_recorded(value: &mut Value, base: Option<&str>) {
    static ID: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\(id=\d+\)").unwrap());
    match value {
        Value::String(s) => {
            let mut replaced =
                s.replace(&backend::time::iso_date(backend::time::today()), "{TODAY}");
            if let Some(base) = base {
                replaced = replaced.replace(base, "{KITE}");
            }
            *s = ID.replace_all(&replaced, "(id=?)").into_owned();
        }
        Value::Array(items) => items.iter_mut().for_each(|v| normalize_recorded(v, base)),
        Value::Object(map) => map.values_mut().for_each(|v| normalize_recorded(v, base)),
        _ => {}
    }
}

fn ignore_keys(scenario: &Value) -> Vec<&str> {
    scenario["ignore_keys"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| k.as_str().unwrap())
        .collect()
}

/// The traded-instrument query of the Kite price sync has no `ORDER BY`
/// (`app/services/kite_historical.py:169`), so it returns rows in heap order, and that depends on
/// where the demo reset's inserts and the sync's own token UPDATEs put each row version (free
/// space, page pruning, autovacuum). Neither backend walks the instruments in a fixed order; this
/// was stage 7's one-off `write_parity_kite_history` failure. Compares each price sync as a set:
/// the `[i/n] …` lines after `Syncing N instrument(s)…` lose their `i` and are sorted, and the
/// `failed`, `no_data` and `per_instrument` lists of a `PriceHistorySync` at `/result` or
/// `/result/result` are sorted.
fn canonical_sync_order(record: &mut Value) {
    static LINE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^\[\d+/(\d+)\] ").unwrap());
    let is_sync_start = |line: &Value| {
        line.as_str()
            .is_some_and(|l| l.starts_with("Syncing ") && l.ends_with(" instrument(s)…"))
    };
    if let Some(logs) = record.get_mut("logs").and_then(Value::as_array_mut) {
        let mut i = 0;
        while i < logs.len() {
            let starts = is_sync_start(&logs[i]);
            i += 1;
            if !starts {
                continue;
            }
            let first = i;
            while let Some(line) = logs.get(i).and_then(Value::as_str) {
                if !LINE.is_match(line) {
                    break;
                }
                logs[i] = Value::String(LINE.replace(line, "[?/$1] ").into_owned());
                i += 1;
            }
            logs[first..i].sort_by_cached_key(Value::to_string);
        }
    }
    for pointer in ["/result", "/result/result"] {
        if let Some(Value::Object(sync)) = record.pointer_mut(pointer)
            && sync.contains_key("per_instrument")
        {
            for key in ["failed", "no_data", "per_instrument"] {
                if let Some(Value::Array(items)) = sync.get_mut(key) {
                    items.sort_by_cached_key(Value::to_string);
                }
            }
        }
    }
}

/// Stage 7: the Kite price and index syncs (no route until stage 8's jobs), called in-process
/// against a wiremock Kite, compared with `tests/fixtures/kite/history_expected.json`, which
/// `gen_kite_history_expected.py` (stage 7 subplan fixtures) recorded from Python: progress
/// lines, result or error text, and tables.
#[tokio::test]
#[ignore]
async fn write_parity_kite_history() {
    use backend::progress::Progress;
    use backend::services::kite_client::KiteClient;
    use backend::services::kite_historical::{self, CancelFlag};

    let replay = KiteReplay::load("history_").await;
    let mut failures = Vec::new();
    for scenario in replay.scenarios() {
        let name = scenario["name"].as_str().unwrap();
        let server = replay.start(&scenario).await;
        let base = server.uri();
        let kite = KiteClient::new(&base).unwrap();
        let cancel = CancelFlag::default();
        let (progress, mut lines) = Progress::channel();
        let outcome = match scenario["call"].as_str().unwrap() {
            "sync_price_history" => {
                kite_historical::sync_price_history(&replay.pool, &kite, &cancel, &progress)
                    .await
                    .map(|r| serde_json::to_value(r).unwrap())
            }
            "sync_index_history" => {
                kite_historical::sync_index_history(&replay.pool, &kite, &cancel, &progress)
                    .await
                    .map(|r| serde_json::to_value(r).unwrap())
            }
            "cancelled_sync_index_history" => {
                cancel.cancel();
                kite_historical::sync_index_history(&replay.pool, &kite, &cancel, &progress)
                    .await
                    .map(|r| serde_json::to_value(r).unwrap())
            }
            other => panic!("{name}: unknown call {other}"),
        };
        drop(progress);
        let mut logs = Vec::new();
        while let Some(line) = lines.recv().await {
            logs.push(Value::String(line));
        }
        let (result, error) = match outcome {
            Ok(result) => (result, Value::Null),
            Err(err) => (Value::Null, Value::String(err.to_string())),
        };
        let mut got = serde_json::json!({"logs": logs, "result": result, "error": error});
        strip_keys(&mut got, &ignore_keys(&scenario));
        normalize_recorded(&mut got, Some(&base));

        let mut diffs = Vec::new();
        let mut want = replay.expected[name].clone();
        want.as_object_mut().unwrap().remove("tables");
        canonical_sync_order(&mut want);
        canonical_sync_order(&mut got);
        compare("$", &want, &got, DEFAULT_TOL, &mut diffs);
        replay.compare_tables(&scenario, &base, &mut diffs).await;
        failures.extend(report(name, &diffs));
    }
    replay.finish(failures).await;
}

/// Stage 8: the two Kite job kinds, started with `POST /jobs` on the in-process Rust app against
/// a wiremock Kite, with the scenario's timed actions (`cancel`, `sql`, `repost`), compared with
/// `tests/fixtures/kite/jobs_expected.json`, which `gen_kite_jobs_expected.py` (stage 8 subplan
/// fixtures) recorded from Python's job manager: the start response, the repost answers, the
/// final job detail (logs, result, summary, error) and tables.
#[tokio::test]
#[ignore]
async fn write_parity_kite_jobs() {
    replay_jobs(KiteReplay::load("jobs_").await, canonical_sync_order).await;
}

/// Stage 9: the `mf_nav_history` job (AMFI, mfapi.in and finapi sources) replayed like the Kite
/// jobs against `tests/fixtures/mf_nav/expected.json`, which `gen_mf_nav_expected.py` (stage 9
/// subplan fixtures) recorded from Python's job manager with the three upstreams mocked.
#[tokio::test]
#[ignore]
async fn write_parity_mf_nav_jobs() {
    replay_jobs(
        KiteReplay::load_dir("mf_nav", "").await,
        canonical_nav_order,
    )
    .await;
}

/// Starts each scenario's job (`kind`, `params` default `{}`) with `POST /jobs` on the
/// in-process Rust app, runs the timed actions, waits for the job to finish and compares the
/// start response, reposts, final job detail and tables with the recording. `canonical` makes
/// orders that neither backend fixes comparable; it runs on both job details.
async fn replay_jobs(replay: KiteReplay, canonical: fn(&mut Value)) {
    use std::time::Duration;
    use tokio::time::Instant;

    let mut failures = Vec::new();
    for scenario in replay.scenarios() {
        let name = scenario["name"].as_str().unwrap();
        let server = replay.start(&scenario).await;
        let base = server.uri();
        let rust = replay.spawn_rust(&base).await;
        let params = scenario
            .get("params")
            .cloned()
            .unwrap_or(serde_json::json!({}));
        let start = serde_json::json!({"kind": scenario["kind"], "params": params});
        let post_job = || {
            replay
                .client
                .post(format!("{rust}/api/v1/jobs"))
                .json(&start)
        };

        let (status, mut post) = fetch(post_job()).await;
        assert_eq!(status, 200, "{name}: POST /jobs answered {status} {post}");
        let id = post["id"].as_i64().unwrap();
        let started = Instant::now();
        let mut reposts = Vec::new();
        for action in scenario["actions"].as_array().unwrap() {
            let at = Duration::from_secs_f64(action["at"].as_f64().unwrap());
            tokio::time::sleep_until(started + at).await;
            if action["cancel"] == true {
                let url = format!("{rust}/api/v1/jobs/{id}/cancel");
                let (status, body) = fetch(replay.client.post(url)).await;
                assert_eq!(status, 200, "{name}: cancel answered {status} {body}");
            }
            if let Some(sql) = action["sql"].as_str() {
                sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
                    .execute(&replay.pool)
                    .await
                    .unwrap_or_else(|err| panic!("{name}: action SQL failed: {err}"));
            }
            if action["repost"] == true {
                let (status, body) = fetch(post_job()).await;
                let same_job = body["id"].as_i64() == Some(id);
                reposts.push(serde_json::json!({"status": status, "same_job": same_job}));
            }
        }
        let deadline = started + Duration::from_secs(120);
        let mut job = loop {
            let url = format!("{rust}/api/v1/jobs/{id}");
            let (_, detail) = fetch(replay.client.get(url)).await;
            if !matches!(detail["status"].as_str(), Some("running" | "waiting_login")) {
                break detail;
            }
            assert!(
                Instant::now() < deadline,
                "{name}: job still {}",
                detail["status"]
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        };

        let keys = ignore_keys(&scenario);
        let post_keys: Vec<&str> = keys
            .iter()
            .copied()
            .chain(["status", "summary", "last_log", "error"])
            .collect();
        strip_keys(&mut post, &post_keys);
        strip_keys(&mut job, &keys);
        let mut got = serde_json::json!({"post": post, "reposts": reposts, "job": job});
        if scenario.get("breakdown").is_some() {
            let master = std::fs::read_to_string(breakdown_dir().join("company_master.csv")).ok();
            got["master_csv"] = serde_json::json!(master);
        }
        normalize_recorded(&mut got, Some(&base));
        canonical(&mut got["job"]);

        let mut diffs = Vec::new();
        let mut want = replay.expected[name].clone();
        want.as_object_mut().unwrap().remove("tables");
        canonical(&mut want["job"]);
        compare("$", &want, &got, DEFAULT_TOL, &mut diffs);
        replay.compare_tables(&scenario, &base, &mut diffs).await;
        failures.extend(report(name, &diffs));
    }
    replay.finish(failures).await;
}

/// Stage 10: the `mf_disclosures` job (AMFI workbook, OpenFin ingest, disclosure books, NSE
/// classification) replayed like the Kite jobs against
/// `tests/fixtures/mf_disclosures/expected.json`, which `gen_mf_disclosures_expected.py` (stage 10
/// subplan fixtures) recorded from Python's job manager with AMFI, OpenFin and NSE mocked. Each
/// scenario's breakdown directory and the `company_master.csv` it ends with are compared too.
#[tokio::test]
#[ignore]
async fn write_parity_mf_disclosure_jobs() {
    replay_jobs(
        KiteReplay::load_dir("mf_disclosures", "").await,
        canonical_disclosure_order,
    )
    .await;
}

/// The ingest walks the held funds in heap order (no `ORDER BY` in `ingest_from_openfin` and
/// `sync_disclosure_books`), so neither backend fixes the order of its per-fund lines or of the
/// lists built from them. Compares them as sets: each `[i/n] fund (as of …)` line loses its `i`
/// and, with the `  → N rows…` line that follows it, is sorted as one block; each run of
/// `Disclosure history: …` lines is sorted; `unmatched_equities`, `errors` and `funds` of the
/// ingest and `errors` of the books are sorted. A stale workbook's age (`is N days old`) changes
/// daily and becomes `is ? days old`. The NSE step names an unresolved ISIN after the first row
/// `SELECT DISTINCT isin, name FROM mf_scheme_breakdown` returns, and that order follows the
/// table's physical row order (Python inserts an arbitrage fund's rows in set order), so
/// `unresolved_isins` is compared by ISIN only.
fn canonical_disclosure_order(record: &mut Value) {
    static FUND: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^\[\d+/(\d+)\] ").unwrap());
    static AGE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"is \d+ days old").unwrap());
    fn age(value: &mut Value) {
        match value {
            Value::String(s) => *s = AGE.replace_all(s, "is ? days old").into_owned(),
            Value::Array(items) => items.iter_mut().for_each(age),
            Value::Object(map) => map.values_mut().for_each(age),
            _ => {}
        }
    }
    age(record);
    if let Some(logs) = record.get_mut("logs").and_then(Value::as_array_mut) {
        let lines: Vec<String> = logs
            .iter()
            .map(|l| l.as_str().unwrap_or_default().to_string())
            .collect();
        let mut out: Vec<Value> = Vec::new();
        let mut i = 0;
        while i < lines.len() {
            if FUND.is_match(&lines[i]) {
                let mut blocks: Vec<String> = Vec::new();
                while i < lines.len() && FUND.is_match(&lines[i]) {
                    let mut block = FUND.replace(&lines[i], "[?/$1] ").into_owned();
                    i += 1;
                    if i < lines.len()
                        && lines[i].starts_with("  → ")
                        && !lines[i].contains(": synthesized ")
                    {
                        block.push('\n');
                        block.push_str(&lines[i]);
                        i += 1;
                    }
                    blocks.push(block);
                }
                blocks.sort();
                out.extend(blocks.into_iter().map(Value::String));
            } else if lines[i].starts_with("Disclosure history: ") {
                let mut run = Vec::new();
                while i < lines.len() && lines[i].starts_with("Disclosure history: ") {
                    run.push(lines[i].clone());
                    i += 1;
                }
                run.sort();
                out.extend(run.into_iter().map(Value::String));
            } else {
                out.push(Value::String(lines[i].clone()));
                i += 1;
            }
        }
        *logs = out;
    }
    if let Some(Value::Array(items)) = record.pointer_mut("/result/nse/unresolved_isins") {
        for item in items {
            if let Some(map) = item.as_object_mut() {
                map.remove("name");
            }
        }
    }
    for pointer in [
        "/result/ingest/unmatched_equities",
        "/result/ingest/errors",
        "/result/ingest/funds",
        "/result/books/errors",
    ] {
        if let Some(Value::Array(items)) = record.pointer_mut(pointer) {
            items.sort_by_cached_key(Value::to_string);
        }
    }
}

/// The MF NAV sync walks its funds in heap order (`app/services/mfapi_nav.py` queries the
/// instruments with no `ORDER BY`) and fetches them concurrently, so neither backend fixes the
/// order of its `[i/n] …` lines or of the lists built from them. Compares them as sets: the lines
/// after `Syncing NAV history from …` lose their `i` and are sorted, and `failed`, `per_fund`,
/// `unresolved`, `missing` and `etf_missing` in the result are sorted.
fn canonical_nav_order(record: &mut Value) {
    static LINE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^\[\d+/(\d+)\] ").unwrap());
    if let Some(logs) = record.get_mut("logs").and_then(Value::as_array_mut) {
        let first = logs
            .iter()
            .position(|line| {
                line.as_str()
                    .is_some_and(|l| l.starts_with("Syncing NAV history from "))
            })
            .map_or(logs.len(), |i| i + 1);
        let mut end = first;
        while let Some(line) = logs.get(end).and_then(Value::as_str) {
            if !LINE.is_match(line) {
                break;
            }
            logs[end] = Value::String(LINE.replace(line, "[?/$1] ").into_owned());
            end += 1;
        }
        logs[first..end].sort_by_cached_key(Value::to_string);
    }
    if let Some(Value::Object(result)) = record.get_mut("result") {
        for key in ["failed", "per_fund", "unresolved", "missing", "etf_missing"] {
            if let Some(Value::Array(items)) = result.get_mut(key) {
                items.sort_by_cached_key(Value::to_string);
            }
        }
    }
}

/// Parses an SSE body into `[{event, data}]`, the `done` data as JSON (comments and pings are
/// dropped), like `parse_sse` in `gen_kite_history_expected.py`.
fn parse_sse(body: &str) -> Vec<Value> {
    let mut events = Vec::new();
    for block in body.replace("\r\n", "\n").split("\n\n") {
        let mut name = "message";
        let mut data = Vec::new();
        for line in block.split('\n') {
            if let Some(value) = line.strip_prefix("event: ") {
                name = value;
            } else if let Some(value) = line.strip_prefix("data: ") {
                data.push(value);
            }
        }
        if data.is_empty() {
            continue;
        }
        let payload = data.join("\n");
        let data = if name == "done" {
            serde_json::from_str(&payload)
                .unwrap_or_else(|err| panic!("done data {payload}: {err}"))
        } else {
            Value::String(payload)
        };
        events.push(serde_json::json!({"event": name, "data": data}));
    }
    events
}

/// Stage 7: `GET /portfolio/fetch-ohlc/stream` with Kite mocked, compared with
/// `tests/fixtures/kite/fetch_ohlc_expected.json` (recorded from Python by
/// `gen_kite_history_expected.py`): status, every SSE event in order, and tables.
#[tokio::test]
#[ignore]
async fn write_parity_kite_fetch_ohlc() {
    let replay = KiteReplay::load("fetch_ohlc_").await;
    let mut failures = Vec::new();
    for scenario in replay.scenarios() {
        let name = scenario["name"].as_str().unwrap();
        let server = replay.start(&scenario).await;
        let base = server.uri();
        let rust = replay.spawn_rust(&base).await;
        let res = replay
            .client
            .get(format!("{rust}{}", scenario["path"].as_str().unwrap()))
            .send()
            .await
            .expect("request failed");
        let status = res.status().as_u16();
        let events = parse_sse(&res.text().await.unwrap());
        let mut got = serde_json::json!({"status": status, "events": events});
        strip_keys(&mut got, &ignore_keys(&scenario));
        normalize_recorded(&mut got, Some(&base));

        let mut diffs = Vec::new();
        let mut want = replay.expected[name].clone();
        want.as_object_mut().unwrap().remove("tables");
        compare("$", &want, &got, DEFAULT_TOL, &mut diffs);
        replay.compare_tables(&scenario, &base, &mut diffs).await;
        failures.extend(report(name, &diffs));
    }
    replay.finish(failures).await;
}

/// Stage 7 — `GET /portfolio/fetch-ohlc/stream` on paths that never reach Kite (no usable Kite
/// config): (name, path, setup SQL). Never give a case a usable token: Python would call the
/// real Kite. `write_parity_kite_fetch_ohlc` covers the paths that do.
const SSE_CASES: &[(&str, &str, &[&str])] = &[
    (
        "fetch ohlc bad start date",
        "/api/v1/portfolio/fetch-ohlc/stream?ticker=RELIANCE&start_date=garbage&end_date=",
        &[],
    ),
    (
        "fetch ohlc bad end date",
        "/api/v1/portfolio/fetch-ohlc/stream?ticker=RELIANCE&start_date=2024-01-01&end_date=31/13/2024",
        &[],
    ),
    (
        "fetch ohlc blank ticker",
        "/api/v1/portfolio/fetch-ohlc/stream?ticker=&start_date=2024-01-01&end_date=",
        &[],
    ),
    (
        "fetch ohlc whitespace ticker, flexible date, skip flag",
        "/api/v1/portfolio/fetch-ohlc/stream?ticker=%20%20&start_date=%2001-Jan-2024%20&end_date=&skip_token_check=yes",
        &[],
    ),
    (
        "fetch ohlc end before start",
        "/api/v1/portfolio/fetch-ohlc/stream?ticker=INFY&start_date=2024-06-01&end_date=01/01/2024",
        &[],
    ),
    (
        "fetch ohlc untraded ticker",
        "/api/v1/portfolio/fetch-ohlc/stream?ticker=nifty%2050&start_date=2024-01-01&end_date=2024-02-01",
        &[],
    ),
    (
        "fetch ohlc not configured",
        "/api/v1/portfolio/fetch-ohlc/stream?ticker=%20infy%20&start_date=2024-01-01&end_date=2024-02-01",
        &[],
    ),
    (
        "fetch ohlc mutual fund ticker, no token",
        "/api/v1/portfolio/fetch-ohlc/stream?ticker=inf174ka1ck2&start_date=2024-01-01&end_date=",
        &[KITE_NO_TOKEN],
    ),
    (
        "fetch ohlc expired token, cached instrument token",
        "/api/v1/portfolio/fetch-ohlc/stream?ticker=RELIANCE&start_date=2024-01-01&end_date=&skip_token_check=true",
        &[
            KITE_EXPIRED,
            "UPDATE instruments SET kite_instrument_token = 738561 WHERE tradingsymbol = 'RELIANCE'",
        ],
    ),
    (
        "fetch ohlc missing ticker",
        "/api/v1/portfolio/fetch-ohlc/stream?start_date=2024-01-01",
        &[],
    ),
    (
        "fetch ohlc missing start date",
        "/api/v1/portfolio/fetch-ohlc/stream?ticker=INFY",
        &[],
    ),
    (
        "fetch ohlc bad skip flag",
        "/api/v1/portfolio/fetch-ohlc/stream?ticker=INFY&start_date=2024-01-01&skip_token_check=maybe",
        &[],
    ),
];

/// Stage 7: `SSE_CASES` on both backends. A 200 is compared as its parsed events (the framing
/// differs: sse-starlette ends lines with CRLF, axum with LF); `holdings` is compared because
/// the stream ends with an XIRR refresh.
#[tokio::test]
#[ignore]
async fn write_parity_sse() {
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
    for (name, path, setup_sql) in SSE_CASES {
        let mut runs = Vec::new();
        for base in [&target.python, &target.rust] {
            reset_demo(&client, &target.python).await;
            for sql in *setup_sql {
                sqlx::query(sqlx::AssertSqlSafe(*sql))
                    .execute(&pool)
                    .await
                    .unwrap_or_else(|err| panic!("setup SQL {sql:?} failed: {err}"));
            }
            let res = client
                .get(format!("{base}{path}"))
                .send()
                .await
                .expect("request failed");
            let status = res.status().as_u16();
            let content_type = res
                .headers()
                .get("content-type")
                .map(|v| v.to_str().unwrap().to_string())
                .unwrap_or_default();
            let text = res.text().await.unwrap();
            let mut body = if status == 200 {
                assert!(
                    content_type.starts_with("text/event-stream"),
                    "{name}: {base} answered {content_type}"
                );
                Value::Array(parse_sse(&text))
            } else {
                serde_json::from_str(&text).unwrap_or(Value::String(text))
            };
            normalize_recorded(&mut body, None);
            let holdings = Value::Array(snapshot(&pool, &HOLDINGS).await);
            runs.push((status, body, holdings));
        }
        let (python, rust) = (&runs[0], &runs[1]);
        let mut diffs = Vec::new();
        compare_responses(
            (python.0, &python.1),
            (rust.0, &rust.1),
            "$events",
            DEFAULT_TOL,
            &mut diffs,
        );
        compare("$holdings", &python.2, &rust.2, DEFAULT_TOL, &mut diffs);
        failures.extend(report(name, &diffs));
    }
    reset_demo(&client, &target.python).await;
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

/// Stage 13: one table of the seed snapshot. `volatile` columns (clock values) are compared as
/// set or NULL only.
struct SeedTable {
    name: &'static str,
    volatile: &'static [&'static str],
}

/// Every table of the reset (`demo_seed::RESET_TABLES`) and `app_config`.
const SEED_TABLES: &[SeedTable] = &[
    SeedTable {
        name: "trades",
        volatile: &["created_at"],
    },
    SeedTable {
        name: "price_history",
        volatile: &["created_at"],
    },
    SeedTable {
        name: "nav_tracked_instruments",
        volatile: &["created_at"],
    },
    SeedTable {
        name: "nav_history",
        volatile: &["created_at"],
    },
    SeedTable {
        name: "holdings",
        volatile: &["last_price_at", "kite_synced_at", "updated_at"],
    },
    SeedTable {
        name: "policy_trigger_state",
        volatile: &["acknowledged_at", "updated_at"],
    },
    SeedTable {
        name: "policy_trigger_events",
        volatile: &["created_at"],
    },
    SeedTable {
        name: "nse_industry_classification",
        volatile: &["first_seen_at", "updated_at"],
    },
    SeedTable {
        name: "mf_scheme_breakdown",
        volatile: &["updated_at"],
    },
    SeedTable {
        name: "mf_disclosure_book",
        volatile: &["fetched_at"],
    },
    SeedTable {
        name: "manual_assets",
        volatile: &["created_at", "updated_at"],
    },
    SeedTable {
        name: "kite_sync_log",
        volatile: &["synced_at"],
    },
    SeedTable {
        name: "kite_config",
        volatile: &["updated_at"],
    },
    SeedTable {
        name: "instruments",
        volatile: &["created_at", "updated_at"],
    },
    SeedTable {
        name: "equity_sector_override",
        volatile: &["updated_at"],
    },
    SeedTable {
        name: "equity_category_override",
        volatile: &["updated_at"],
    },
    SeedTable {
        name: "csv_import_log",
        volatile: &["imported_at"],
    },
    SeedTable {
        name: "background_job",
        volatile: &["started_at", "finished_at", "read_at"],
    },
    SeedTable {
        name: "asset_class_targets",
        volatile: &[],
    },
    SeedTable {
        name: "app_config",
        volatile: &[],
    },
    SeedTable {
        name: "amfi_market_cap",
        volatile: &["updated_at"],
    },
    SeedTable {
        name: "allocation_targets",
        volatile: &[],
    },
];

/// A row in every table the reset empties, and an `app_config` row it keeps (`kite_config`).
const SEED_JUNK: &[&str] = &[
    "INSERT INTO app_config (key, value_json) VALUES ('kite_config', '{\"kept\": true}'), \
     ('stale_key', '1') ON CONFLICT (key) DO UPDATE SET value_json = excluded.value_json",
    KITE_CONFIGURED,
    KITE_SYNC_LOGS,
    "INSERT INTO background_job (kind, status, started_at) \
     VALUES ('kite_price_history', 'done', '2026-01-01')",
    "INSERT INTO equity_category_override (name_normalized, raw_name, category, updated_at) \
     VALUES ('junk co', 'Junk Co', 'Mid Cap', '2026-01-01')",
    "INSERT INTO equity_sector_override (name_normalized, raw_name, sector, updated_at) \
     VALUES ('junk co', 'Junk Co', 'Energy', '2026-01-01')",
    "INSERT INTO policy_trigger_events (trigger_key, status, detail, created_at) \
     VALUES ('junk', 'manual', '{}', '2026-01-01')",
    "INSERT INTO mf_disclosure_book (scheme_isin, amfi_code, as_of, meta, holdings, fetched_at) \
     VALUES ('INF000000000', '1', '2026-01-01', '{}', '[]', '2026-01-01')",
    "INSERT INTO instruments (tradingsymbol, instrument_type, created_at, updated_at) \
     VALUES ('JUNK', 'STOCK', '2026-01-01', '2026-01-01')",
];

static FETCHED_AT_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#""fetched_at": "\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{6})?\+00:00""#)
        .unwrap()
});

/// The whole database after a seed, with run-dependent values canonicalised: ids relative to the
/// table's lowest id (and `instrument_id` to the lowest instrument id), import batch ids as their
/// position in `csv_import_log`, clock columns as whether they are set, and the USD/INR
/// `fetched_at` checked for Python's `isoformat()` shape.
async fn seed_snapshot(pool: &PgPool) -> Value {
    let instruments_base: Option<i64> =
        sqlx::query_scalar("SELECT min(id)::bigint FROM instruments")
            .fetch_one(pool)
            .await
            .unwrap();
    let batches: Vec<String> =
        sqlx::query_scalar("SELECT batch_id FROM csv_import_log ORDER BY id")
            .fetch_all(pool)
            .await
            .unwrap();
    let mut out = serde_json::Map::new();
    for table in SEED_TABLES {
        let rows: Vec<(Value,)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT to_jsonb(t) FROM {} t",
            table.name
        )))
        .fetch_all(pool)
        .await
        .unwrap_or_else(|err| panic!("snapshot of {} failed: {err}", table.name));
        let base = rows.iter().filter_map(|(row,)| row["id"].as_i64()).min();
        let mut canonical: Vec<Value> = rows
            .into_iter()
            .map(|(mut row,)| {
                let map = row.as_object_mut().unwrap();
                for (key, value) in map.iter_mut() {
                    let key = key.as_str();
                    if table.volatile.contains(&key) {
                        *value = Value::Bool(!value.is_null());
                    } else if key == "id"
                        && let (Some(id), Some(base)) = (value.as_i64(), base)
                    {
                        *value = Value::from(id - base);
                    } else if key == "instrument_id"
                        && let (Some(id), Some(base)) = (value.as_i64(), instruments_base)
                    {
                        *value = Value::from(id - base);
                    } else if (key == "batch_id" || key == "import_batch_id")
                        && let Some(batch) = value.as_str()
                    {
                        *value = batches
                            .iter()
                            .position(|b| b == batch)
                            .map_or(Value::from("unknown"), Value::from);
                    }
                }
                if map.get("key") == Some(&Value::from("usdinr_rate"))
                    && let Some(text) = map.get("value_json").and_then(Value::as_str)
                {
                    let replaced =
                        FETCHED_AT_RE.replace(text, r#""fetched_at": "<utc isoformat>""#);
                    map.insert("value_json".into(), Value::from(replaced.into_owned()));
                }
                row
            })
            .collect();
        canonical.sort_by_cached_key(|row| row.to_string());
        out.insert(table.name.into(), Value::Array(canonical));
    }
    Value::Object(out)
}

/// Stage 13: `POST /api/v1/demo/reset` on each backend after a row was written to every table,
/// compared as whole-database snapshots (`seed_snapshot`) and responses.
#[tokio::test]
#[ignore]
async fn write_parity_seed() {
    let target = Target::from_env();
    let client = client();
    let pool = PgPool::connect(&target.database).await.unwrap();
    let mut runs = Vec::new();
    for base in [&target.python, &target.rust] {
        reset_demo(&client, &target.python).await;
        for sql in SEED_JUNK {
            sqlx::query(sqlx::AssertSqlSafe(*sql))
                .execute(&pool)
                .await
                .unwrap_or_else(|err| panic!("setup SQL {sql:?} failed: {err}"));
        }
        let response = fetch(client.post(format!("{base}/api/v1/demo/reset"))).await;
        runs.push((response, seed_snapshot(&pool).await));
    }
    let ((python_response, python), (rust_response, rust)) = (&runs[0], &runs[1]);
    let mut diffs = Vec::new();
    compare_responses(
        (python_response.0, &python_response.1),
        (rust_response.0, &rust_response.1),
        "$response",
        0.0,
        &mut diffs,
    );
    compare("$", python, rust, 0.0, &mut diffs);
    reset_demo(&client, &target.python).await;
    if let Some(failure) = report("demo reset", &diffs) {
        panic!("\n{failure}");
    }
}

/// The baseline migration's `free_float` targets on a new database (Alembic's `f6a1b2c3d4e5`
/// inserted the same rows): `(category, target_pct)`.
const MIGRATION_TARGETS: &[(&str, f64)] = &[
    ("Debt", 25.0),
    ("Equity - Foreign", 13.0),
    ("Large Cap", 26.0),
    ("Mid Cap", 18.2),
    ("Precious Metals", 10.0),
    ("Small Cap", 7.8),
];

/// Stage 13: the database as Rust's startup seeded it, against a Python reset. Runs only with
/// `PARITY_FRESH_STACK=1`, as the first call on a fresh parity stack (`down -v`, `up`); otherwise
/// it returns at once. On a fresh database the seed finds the migration's `free_float` targets by
/// category and adds none of its own (Python does the same), so `allocation_targets` must hold
/// exactly `MIGRATION_TARGETS`; every other table must match.
#[tokio::test]
#[ignore]
async fn write_parity_startup_seed() {
    if std::env::var("PARITY_FRESH_STACK").as_deref() != Ok("1") {
        eprintln!("write_parity_startup_seed: skipped (set PARITY_FRESH_STACK=1 on a fresh stack)");
        return;
    }
    let target = Target::from_env();
    let client = client();
    let pool = PgPool::connect(&target.database).await.unwrap();
    let mut rust = seed_snapshot(&pool).await;
    reset_demo(&client, &target.python).await;
    let mut python = seed_snapshot(&pool).await;
    let mut targets: Vec<(String, f64)> = Vec::new();
    for row in rust["allocation_targets"].as_array().unwrap() {
        assert_eq!(row["alloc_mode"], "free_float", "startup seed added {row}");
        targets.push((
            row["category"].as_str().unwrap().to_string(),
            row["target_pct"].as_f64().unwrap(),
        ));
    }
    targets.sort_by(|a, b| a.0.cmp(&b.0));
    let want: Vec<(String, f64)> = MIGRATION_TARGETS
        .iter()
        .map(|(category, pct)| (category.to_string(), *pct))
        .collect();
    assert_eq!(targets, want, "allocation_targets after the startup seed");
    for snapshot in [&mut rust, &mut python] {
        snapshot
            .as_object_mut()
            .unwrap()
            .remove("allocation_targets");
    }
    let mut diffs = Vec::new();
    compare("$", &python, &rust, 0.0, &mut diffs);
    if let Some(failure) = report("startup seed", &diffs) {
        panic!("\n{failure}");
    }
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
    fn price_sync_lines_compare_as_a_set() {
        let mut python = json!({"logs": [
            "Resolving instrument tokens…", "Syncing 3 instrument(s)…",
            "[1/3] TATAELXSI — skipped (no token)", "[2/3] RELIANCE — +4 row(s)", "[3/3] INFY — +0 row(s)",
            "⚠ INFY: mismatch", "Syncing index price history…",
            "[1/2] NIFTY 50 — +3 row(s)", "[2/2] NIFTY 100 — skipped (no token)",
        ], "result": {"result": {
            "failed": ["TATAELXSI: no token", "HDFCBANK: x"], "no_data": [],
            "per_instrument": [{"symbol": "RELIANCE"}, {"symbol": "INFY"}],
        }}});
        let mut rust = json!({"logs": [
            "Resolving instrument tokens…", "Syncing 3 instrument(s)…",
            "[1/3] RELIANCE — +4 row(s)", "[2/3] INFY — +0 row(s)", "[3/3] TATAELXSI — skipped (no token)",
            "⚠ INFY: mismatch", "Syncing index price history…",
            "[1/2] NIFTY 50 — +3 row(s)", "[2/2] NIFTY 100 — skipped (no token)",
        ], "result": {"result": {
            "failed": ["HDFCBANK: x", "TATAELXSI: no token"], "no_data": [],
            "per_instrument": [{"symbol": "INFY"}, {"symbol": "RELIANCE"}],
        }}});
        assert_eq!(diffs(python.clone(), rust.clone(), DEFAULT_TOL).len(), 7);
        canonical_sync_order(&mut python);
        canonical_sync_order(&mut rust);
        assert!(diffs(python.clone(), rust, DEFAULT_TOL).is_empty());
        assert_eq!(python["logs"][2], "[?/3] INFY — +0 row(s)");
        assert_eq!(python["logs"][7], "[1/2] NIFTY 50 — +3 row(s)");
    }

    #[test]
    fn price_sync_outcomes_still_differ_when_the_sets_differ() {
        let mut python =
            json!({"logs": ["Syncing 1 instrument(s)…", "[1/1] RELIANCE — +4 row(s)"]});
        let mut rust = json!({"logs": ["Syncing 1 instrument(s)…", "[1/1] RELIANCE — +3 row(s)"]});
        canonical_sync_order(&mut python);
        canonical_sync_order(&mut rust);
        assert_eq!(diffs(python, rust, DEFAULT_TOL).len(), 1);
    }

    #[test]
    fn nav_sync_lines_and_lists_compare_as_sets() {
        let mut python = json!({"logs": ["Syncing NAV history from mfapi.in…", "[1/3] A — failed", "[2/3] C — fetched 2 row(s)", "[3/3] B — fetched 0 row(s)", "Recomputing XIRR…"],
            "result": {"source": "mfapi", "failed": ["A: x", "B: y"], "per_fund": [{"symbol": "C"}, {"symbol": "B"}], "unresolved": ["A (1)", "B (2)"]}});
        let mut rust = json!({"logs": ["Syncing NAV history from mfapi.in…", "[1/3] B — fetched 0 row(s)", "[2/3] A — failed", "[3/3] C — fetched 2 row(s)", "Recomputing XIRR…"],
            "result": {"source": "mfapi", "failed": ["B: y", "A: x"], "per_fund": [{"symbol": "B"}, {"symbol": "C"}], "unresolved": ["B (2)", "A (1)"]}});
        canonical_nav_order(&mut python);
        canonical_nav_order(&mut rust);
        assert_eq!(python, rust);
        assert_eq!(python["logs"][1], "[?/3] A — failed");
        assert_eq!(python["logs"][4], "Recomputing XIRR…");
    }

    #[test]
    fn nav_sync_outcomes_still_differ_when_the_sets_differ() {
        let mut python = json!({"logs": ["Syncing NAV history from FinAPI…", "[1/1] A — failed"], "result": null});
        let mut rust = json!({"logs": ["Syncing NAV history from FinAPI…", "[1/1] A — fetched 1 row(s)"], "result": null});
        canonical_nav_order(&mut python);
        canonical_nav_order(&mut rust);
        assert_ne!(python, rust);
    }

    #[test]
    fn quote_symbols_compare_as_a_set() {
        let error = |symbols: &str| {
            json!({"updated": 0, "errors": [format!(
                "Client error '429 Too Many Requests' for url '{{KITE}}/quote?{symbols}'\nFor more information check: https://developer.mozilla.org/en-US/docs/Web/HTTP/Status/429"
            )]})
        };
        let mut python = error("i=NSE%3ARELIANCE&i=NSE%3AINFY&i=NSE%3ACDSL");
        let mut rust = error("i=NSE%3ACDSL&i=NSE%3ARELIANCE&i=NSE%3AINFY");
        assert_eq!(diffs(python.clone(), rust.clone(), DEFAULT_TOL).len(), 1);
        canonical_quote_order(&mut python);
        canonical_quote_order(&mut rust);
        assert!(diffs(python.clone(), rust, DEFAULT_TOL).is_empty());
        assert!(
            python["errors"][0]
                .as_str()
                .unwrap()
                .contains("/quote?i=NSE%3ACDSL&i=NSE%3AINFY&i=NSE%3ARELIANCE'\n")
        );

        let mut missing = error("i=NSE%3ARELIANCE&i=NSE%3AINFY");
        canonical_quote_order(&mut missing);
        assert_eq!(diffs(python, missing, DEFAULT_TOL).len(), 1);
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
