# Portfolio Manager — Architecture & Reference

> **License:** MIT — see [LICENSE](LICENSE) for details.
>
> This app is entirely vibe-coded and comes with no guarantees of correctness, accuracy, or fitness for any purpose. It was built as a personal replacement for an Excel sheet and is shared as-is. Do not rely on it for financial decisions.
>
> Issues and pull requests may not get attention. I may get around to addressing them if and when I have time.

## Planned Features

- Tax-loss harvesting opportunity detection
- Crypto portfolio support — spot, dated futures, perpetuals, and options
- Automated scraping of mutual fund factsheets and portfolio disclosures

## Overview

A self-hosted portfolio tracker for Indian investors. Imports trades from Zerodha Kite CSVs, syncs live prices from Kite and AMFI, tracks manual assets (FDs, PPF, NPS, cash), computes FIFO cost basis, XIRR, and portfolio NAV over time, and visualizes allocation by market-cap category.

The frontend is a responsive workspace that follows the operating system's light/dark preference with local system typography, a collapsible sidebar with a mobile sheet drawer below 768px, lazy-loaded routes, contained analytical tables, and privacy masking preserved across desktop and mobile views. Desktop routes use shared wide/narrow shells, page/card/content heading levels, compact page and row controls, and dense data tables.

**Stack:** FastAPI · SQLAlchemy (async) · PostgreSQL · Alembic · Rust (axum · sqlx, migration in progress — see "Backend migration status") · React 19 (Vite + TypeScript) · Tailwind CSS v4 · shadcn/ui · TanStack Query · lightweight-charts · recharts

---

## Running locally

```bash
docker compose up --build
```

| Service | URL |
|---|---|
| React SPA | http://localhost:5173 |
| API (Rust `api`; forwards routes not yet ported to Python) | http://localhost:8000 |
| Python backend, direct (`app`; transitional) | http://localhost:8001 |
| OpenAPI docs (Python, through the proxy) | http://localhost:8000/docs |
| pgAdmin | http://localhost:5050 |

**Environment variables** (`.env`):
```
DATABASE_URL=postgresql+asyncpg://portfolio:portfolio@db:5432/portfolio
FRONTEND_URL=http://localhost:5173
KITE_REDIRECT_URL=http://localhost:8000/api/v1/kite/auth/callback
```

### Demo mode

Launch with a fully pre-populated fictional portfolio (no Kite account needed):

```bash
DEMO_MODE=true docker compose up --build
```

On first start the app auto-seeds ~23 instruments, ~70 trades, 2 years of price/NAV history for 11 indices (Nifty 50, Nifty 500, Bank, IT, Pharma, Auto, FMCG + breadth indices), MF scheme breakdowns, manual assets, allocation targets, and USDINR rate. Kite integration is disabled. A **Reset Demo Data** button on the Settings page re-seeds from scratch without a restart.

The Rust backend seeds at startup when `DEMO_MODE=true` and the `demo_seeded` flag is missing, reading the fixtures under `data/demo/` relative to its working directory (`DEMO_DATA_DIR`).

To refresh the fixture data (e.g. to extend the date range), from the repository root:
```bash
cargo run --manifest-path backend/Cargo.toml --bin fetch_demo_data                 # rewrites data/demo/
cargo run --manifest-path backend/Cargo.toml --bin fetch_demo_data -- /tmp/demo    # or writes elsewhere
```
Stock and index candles come from Yahoo Finance's chart API (`YAHOO_CHART_URL`), adjusted for dividends and splits; a ticker Yahoo does not answer gets the seeded random walk instead (the same numbers `scripts/fetch_demo_data.py` produced). MF/ETF NAVs come from mfapi.in (`MFAPI_BASE_URL`). The six sector-index files (`NIFTY500`, `NIFTYBANK`, `NIFTYIT`, `NIFTYPHARMA`, `NIFTYAUTO`, `NIFTYFMCG`) are not written by it.

---

## Backend migration status

The backend is being rewritten from Python to Rust, one group of routes at a time (plan: `plans/backend-rust-rewrite/scope.md`, local only). Until it is finished, two backends run side by side:

- `api` (Rust, `backend/`) owns port 8000. Routes it implements are served natively; every other request goes through a streaming reverse proxy to `app`.
- `api` owns the schema: at startup it applies the sqlx migrations in `backend/migrations/`, then seeds demo data (`DEMO_MODE`), then serves. Its healthcheck passes once it listens.
- `app` (Python, `app/`) listens on host port 8001, starts after `api` is healthy, and no longer runs Alembic or seeds; it answers only `/docs` and `/openapi.json`.

| Served by Rust | Since stage |
|---|---|
| `GET /api/v1/status` | 1 |
| `GET /api/v1/settings/db-info`; `DELETE /api/v1/settings/{trades,price-history,nav-history,mf-breakdown,manual-assets}` | 2 |
| `GET /api/v1/charts/{instruments,nav-instruments,price/{id},nav/{id}}` | 2 |
| `GET /api/v1/trades`, `GET /api/v1/trades/imports`, `GET /api/v1/trades/template` | 2 |
| `GET /api/v1/market-sentiment/{summary,series,breadth,sector-trends}` | 3 |
| `GET /api/v1/capital-gains/years`, `GET /api/v1/capital-gains/{fy}`, `GET /api/v1/portfolio/nav-history` | 4 |
| `GET /api/v1/portfolio/{direct,summary-cards,instruments}`, `POST /api/v1/portfolio/upload-ohlc`; `POST /api/v1/trades/{import,split-credit}`, `GET /api/v1/trades/discrepancies`, `DELETE /api/v1/trades/import/{batch_id}` | 5 |
| `GET /api/v1/manual-assets`, `POST /api/v1/manual-assets/{fd,ppf,nps,cash,usd-cash,foreign-equity}`, `PUT /api/v1/manual-assets/fd/{id}/emergency-fund`, `PUT /api/v1/manual-assets/foreign-equity/{id}`, `DELETE /api/v1/manual-assets/{id}`; `POST /api/v1/usdinr/{refresh,manual}`; `PUT`/`DELETE /api/v1/kite/config`, `GET /api/v1/kite/{status,auth/callback}`, `POST /api/v1/kite/sync`; `POST /api/v1/portfolio/update-ltp` | 6 |
| `GET /api/v1/portfolio/fetch-ohlc/stream` (SSE) | 7 |
| `GET`/`POST`/`DELETE /api/v1/jobs`, `GET`/`DELETE /api/v1/jobs/{id}`, `POST /api/v1/jobs/{id}/{read,cancel}`; the `kite_price_history` and `kite_index_history` jobs run in Rust | 8 |
| `GET /api/v1/mf/nav-tracked`, `DELETE /api/v1/mf/nav-tracked/{instrument_id}`; the `mf_nav_history` job (AMFI, mfapi.in and finapi sources) runs in Rust | 9 |
| no route; the `mf_disclosures` job (AMFI workbook and `company_master.csv`, OpenFin disclosures, disclosure books, NSE classification) runs in Rust | 10 |
| `GET /api/v1/mf-breakdown/{chart-data,allocation-comparison,asset-class-comparison,rebalance-plan}`, `POST /api/v1/mf-breakdown/{allocation-targets,asset-class-targets}`; `GET /api/v1/policy-tracker`, `PUT /api/v1/policy-tracker/state/{key}` | 11 |
| `GET /api/v1/mf-breakdown/{unclassified-equities,sector-list,schemes,scheme/{scheme_isin},category-composition,sector-composition,sector-stock-breakdown,changes}`, `PATCH /api/v1/mf-breakdown/{classify-batch,sector-classify-batch}`. Python now answers only `POST /api/v1/demo/reset` and the OpenAPI docs | 12 |
| `POST /api/v1/demo/reset` and the `DEMO_MODE` seed at startup. Every route is Rust; Python answers only the OpenAPI docs (`/docs`, `/openapi.json`) | 13 |

Every background job kind runs in Rust since stage 10. `PYTHON_OWNED_KINDS` in `backend/src/jobs/mod.rs` is empty; the code that forwarded a Python-owned kind's `POST /api/v1/jobs` and `POST /api/v1/jobs/{id}/cancel` to `app` stays until Python is removed. Rust's startup sweep fails every active job row (tasks do not survive a restart); Python's (`PYTHON_OWNED_KINDS = ()`) fails none.

Rolling a route back to Python means removing it from `backend/src/routes/mod.rs`; the proxy picks it up again.

**Working on the Rust backend on the host** (with the compose stack running):
```bash
cd backend
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
DATABASE_URL=postgresql://portfolio:portfolio@localhost:5432/portfolio \
PYTHON_BACKEND_URL=http://localhost:8001 BIND_ADDR=127.0.0.1:8002 cargo run
```

**Parity checks.** `docker-compose.parity.yml` starts an isolated demo-mode stack (own database on 15432, Python on 18001, Rust on 18000) that never touches the real data volume:
```bash
docker compose -f docker-compose.parity.yml up -d --build --wait
cd backend && PARITY_RUST_URL=http://localhost:18000 PARITY_PYTHON_URL=http://localhost:18001 cargo test --test parity -- --ignored --test-threads=1
```
`--test-threads=1` is required because `write_parity` resets the demo data the read cases use. `read_parity` and `raw_parity` may also be pointed at the live stack (`:8000` vs `:8001`) by adding `--skip write_parity`. `write_parity` resets demo data and refuses to run unless both targets are in demo mode. `write_parity_xirr` calls the Rust XIRR service in-process against the parity database (`PARITY_DATABASE_URL`, default port 15432) and compares it with Python's recorded results; `--skip write_parity` skips it too. Write cases can upload fixture files (`CaseBody::Multipart`, files under `backend/tests/fixtures/`) and use `{instrument:SYMBOL}` / `{batch:FILENAME}` / `{manual_asset:TYPE}` placeholders, resolved against the parity database after each reset. `write_parity_redirects` compares the status and `Location` of the Kite login callback. `write_parity_kite` covers the routes that call Kite: Python's Kite URL is fixed, so it replays `backend/tests/fixtures/kite/scenarios.json` against an in-process Rust app pointed (`KITE_BASE_URL`) at a wiremock Kite and compares with `expected.json`, which was recorded from the Python backend with the same mocked responses. `write_parity_kite_history` (the Kite price and index syncs, called in-process) and `write_parity_kite_fetch_ohlc` (the Fetch OHLC stream) replay `history_scenarios.json` / `fetch_ohlc_scenarios.json` the same way against `history_expected.json` / `fetch_ohlc_expected.json`, comparing progress lines, results, SSE events and tables; they need only the parity `db` and `app`, and `app` must mount this checkout's `data/demo` because the recordings depend on its demo seed. Regenerate the recordings with `gen_kite_history_expected.py` from the stage 7 subplan's fixtures, never by hand. The Kite price sync walks instruments in heap order (Python's query has no `ORDER BY`), so both replays compare each price sync's per-instrument log lines and its `failed` / `no_data` / `per_instrument` lists as sets (`canonical_sync_order`). `write_parity_kite_jobs` starts the two Kite jobs through `POST /api/v1/jobs` on the in-process Rust app, runs each scenario's timed cancel / SQL / repost actions, and compares the finished job (logs, result, summary, error) and tables with `jobs_expected.json`, recorded from Python's job manager by the stage 8 subplan's `gen_kite_jobs_expected.py` (its holdings snapshot records whether XIRR is set, not the value, which is computed as of today). `write_parity_mf_nav_jobs` does the same for the `mf_nav_history` job: one wiremock server plays AMFI's feed, mfapi.in and finapi (`AMFI_NAV_URL`, `MFAPI_BASE_URL`, `FINAPI_BASE_URL`), and the results are compared with `backend/tests/fixtures/mf_nav/expected.json`, recorded from Python by the stage 9 subplan's `gen_mf_nav_expected.py`; the funds' progress lines and result lists are compared as sets (`canonical_nav_order`), because the sync walks them in heap order and fetches them concurrently. `write_parity_mf_disclosure_jobs` replays the `mf_disclosures` job the same way: one wiremock server plays AMFI's feed, OpenFin and NSE (`OPENFIN_BASE_URL`, `NSE_EQUITY_MASTER_URL`, `NSE_QUOTE_URL`), each scenario gets a scratch breakdown directory (`MF_BREAKDOWN_DIR`) holding a trimmed AMFI workbook, and the job, eight table snapshots and the written `company_master.csv` are compared with `backend/tests/fixtures/mf_disclosures/expected.json`, recorded from Python by the stage 10 subplan's `gen_mf_disclosures_expected.py`; per-fund log lines and result lists are compared as sets (`canonical_disclosure_order`). The parity stack mounts a writable breakdown directory per backend (`data/parity/mf_breakdown_python` into `app`, `data/parity/mf_breakdown_rust` into `api`; gitignored, never the real `data/mf_portfolio_breakdown`): copy an AMFI workbook into both to run the Disclosures job there. Recordings must not depend on the date: snapshot whether a date-derived value is set, never the value. `write_parity_scenarios` resets the demo data once per entry of `SCENARIOS`, runs its setup SQL and compares every listed GET on both backends; it covers the allocation and Policy Tracker reads on data the demo seed does not have (no equity, stocks matched by name, missing targets, MON100 premiums, Nifty drawdowns, acknowledged triggers). Read cases and scenarios can drop keys that change on every request (`generated_at`). Scenarios also cover the composition reads (unclassified and blank-level breakdown rows, manual sector overrides, freshness records) and Fund Changes: a scenario's `books` insert `mf_disclosure_book` rows built from OpenFin payloads under `backend/tests/fixtures/` (`mf_disclosures/`, `mf_changes/`). Python orders Fund Changes buckets that tie on the sort key by set iteration, which changes with `PYTHONHASHSEED`, so both answers are re-sorted on the rounded key and the label before comparing (`canonical_bucket_ties`). The classification writes are write cases that record whether each breakdown and override row was rewritten (`updated_at` against a marker the setup writes). The target-save write cases also record whether the call rewrote each target row (its `xmin` against a control row the setup writes last), because Python skips the UPDATE of a target whose value does not change. `write_parity_kite` compares the `/quote?` symbols quoted in an error text as a set (`canonical_quote_order`): the LTP update lists them in heap order. `write_parity_sse` compares the Fetch OHLC stream with Python on the paths that never reach Kite, as parsed events (sse-starlette frames lines with CRLF, axum with LF). Run host binaries and host-side parity tests with `TZ=UTC` so the Rust `today()` matches the containers' date. A 422 or 500 from both sides is compared by status only. Tear the stack down with `docker compose -f docker-compose.parity.yml down -v`.

**Seed parity (stage 13).** `write_parity_seed` writes a row into every table, resets through each backend and compares the whole database: ids relative to each table's lowest id, instrument ids relative to the lowest instrument id, import batch ids by position, clock columns only as set or NULL, and the USD/INR `fetched_at` checked for Python's `isoformat()` shape. Every other write test still resets through Python. `write_parity_startup_seed` runs only with `PARITY_FRESH_STACK=1`, alone and first on a freshly created parity stack (`down -v`, `up`): it compares the database Rust's startup seeded with a Python reset. On a fresh database the seed keeps the six `free_float` allocation targets that the baseline migration inserts (as Alembic's `f6a1b2c3d4e5` did) and adds none of its own, exactly as Python's startup seed did, so that table is checked against the migration's rows instead.

---

## Directory Layout

```
portfolio-mac-arm/
├── backend/                     # Rust API (axum + sqlx); serves migrated routes, proxies the rest to app/
│   ├── Cargo.toml / Cargo.lock  # exact version pins
│   ├── Dockerfile               # cargo-chef build → debian:bookworm-slim
│   ├── migrations/              # sqlx migrations, embedded at compile time and applied at startup; 0001_baseline.sql = the schema at Alembic head (idempotent)
│   ├── src/
│   │   ├── main.rs              # config → state → sqlx migrations → demo seed (DEMO_MODE) → job startup sweep → serve
│   │   ├── bin/fetch_demo_data.rs # refreshes data/demo/ (Yahoo chart API + mfapi.in; CPython-identical random-walk fallback)
│   │   ├── lib.rs               # app(): routes + CORS + trace + proxy fallback
│   │   ├── config.rs            # env → Config (DATABASE_URL, FRONTEND_URL, KITE_REDIRECT_URL, DEMO_MODE, KITE_BASE_URL, AMFI_NAV_URL, MFAPI_BASE_URL, FINAPI_BASE_URL, OPENFIN_BASE_URL, NSE_EQUITY_MASTER_URL, NSE_QUOTE_URL, MF_BREAKDOWN_DIR, DEMO_DATA_DIR, PYTHON_BACKEND_URL, BIND_ADDR)
│   │   ├── state.rs / db.rs     # AppState (pool, config, proxy client, Kite client, Kite sync cancel flag, job manager); lazy PgPool; MIGRATOR / migrate (sqlx::migrate! over migrations/); Session (one transaction across several commits, like a SQLAlchemy AsyncSession)
│   │   ├── error.rs             # AppError → {"detail": ...} ({"error": ...} for the 400s Python answers that way)
│   │   ├── extract.rs           # Path/Query/Form/Multipart extractors that reject with 422 like FastAPI; FormFields (FastAPI Form() semantics); FormItems (`request.form().items()`); pydantic-style int/float/bool/date parsing
│   │   ├── jobs/                # background jobs: manager.rs (one tokio task per kind, background_job SQL, cancel, startup sweep), runners.rs (MF NAV, MF disclosures and Kite job bodies and summary lines); PYTHON_OWNED_KINDS (TRANSITIONAL, empty)
│   │   ├── num.rs / time.rs     # Python-compatible float() parsing and repr, round(), sum() (incl. the int 0 of an empty sum), numpy round() and Decimal(float), Decimal == float, int-or-float arithmetic (PyNumber) and `{:,.Nf}` formatting; IST clock, isoformat() and strptime()
│   │   ├── models/              # sqlx row structs (nullability follows the live schema)
│   │   ├── progress.rs          # Progress: the on_progress sink (an mpsc channel) for SSE streams and job logs
│   │   ├── proxy.rs             # TRANSITIONAL: streaming fallback proxy to the Python app
│   │   ├── pyjson.rs            # Python semantics over decoded JSON (d.get, iteration, str/repr/len, json.dumps) with Python's error texts
│   │   ├── pycsv.rs             # utf-8-sig decoding with CPython's errors, repr(str), CSV tokenizer (CPython csv and pandas dialects)
│   │   ├── sse.rs               # sse_stream: a job's progress as `log` events, then one `done` event
│   │   ├── routes/              # one file per router (demo, settings, charts, trades, market_sentiment, portfolio, capital_gains, manual_assets, usdinr, kite, jobs, mf, mf_breakdown, policy_tracker)
│   │   ├── services/            # business logic and SQL, one file per Python service/router
│   │   └── schemas/             # serde DTOs mirroring frontend/src/types/
│   └── tests/                   # proxy.rs (fake upstream), parity.rs (TRANSITIONAL Rust-vs-Python harness), market_indicators.rs + fixtures/indicators/ (pandas reference values), xirr.rs + fixtures/xirr/ (Python reference rates), tradebooks.rs + fixtures/tradebooks/ (pandas importer reference output), fixtures/ohlc/ (OHLC upload cases), kite_client.rs + fixtures/kite/ (wiremock Kite with synthetic Kite Connect payloads; scenarios.json + expected.json for write_parity_kite; history_* / fetch_ohlc_* scenarios + expected, hist_*.json candles and instruments_history.csv for the stage-7 replays; jobs_scenarios.json + jobs_expected.json for write_parity_kite_jobs), mf_nav.rs + fixtures/mf_nav/ (wiremock AMFI feed, mfapi.in and finapi with payloads captured from the real services; scenarios.json + expected.json for write_parity_mf_nav_jobs), mf_disclosures.rs + fixtures/mf_disclosures/ (wiremock OpenFin and NSE with payloads captured from the real services, a trimmed AMFI workbook; scenarios.json + expected.json for write_parity_mf_disclosure_jobs), fixtures/mf_ingest/ and fixtures/seqmatch/ (CPython reference company names, holdings mappings and SequenceMatcher ratios), demo.rs (reset outside demo mode), fixtures/demo_data/ (CPython random-walk output and captured Yahoo chart / mfapi.in payloads for fetch_demo_data's tests)
├── app/
│   ├── main.py                  # FastAPI app, CORSMiddleware, lifespan (job sweep only; migrations and demo seeding moved to Rust), router registration
│   ├── config.py                # Pydantic settings (.env): DATABASE_URL, FRONTEND_URL, Kite keys, DEMO_MODE
│   ├── demo_seed.py             # Demo data seed: instruments, trades, holdings, price/NAV history, MF breakdown, manual assets
│   ├── database.py              # AsyncEngine + AsyncSession (postgresql+asyncpg)
│   ├── time_util.py             # IST timezone helper (now_ist)
│   ├── schemas/                 # Pydantic response models (mirrored as TS types in frontend/src/types/)
│   │   ├── portfolio.py
│   │   ├── trades.py
│   │   ├── kite.py
│   │   ├── manual_assets.py
│   │   ├── mf.py
│   │   ├── mf_changes.py        # FundChanges response (latest vs previous disclosure)
│   │   ├── jobs.py              # JobStartRequest, JobSummary, JobDetail
│   │   └── settings.py
│   ├── models/
│   │   ├── __init__.py          # Re-exports all models (for Alembic / metadata)
│   │   ├── instrument.py        # Instrument — master security record
│   │   ├── trade.py             # Trade — immutable buy/sell ledger
│   │   ├── holding.py           # Holding — current FIFO position per instrument
│   │   ├── price_history.py     # PriceHistory — daily OHLC from Kite
│   │   ├── nav_history.py       # NavHistory — daily NAV from mfapi.in / AMFI
│   │   ├── kite.py              # KiteConfig (singleton) + KiteSyncLog
│   │   ├── import_log.py        # CSVImportLog — per-batch import metadata
│   │   ├── manual_asset.py      # ManualAsset — FD / PPF / NPS / Cash / USD_CASH / FOREIGN_EQ
│   │   ├── mf_breakdown.py      # AmfiMarketCap + MfSchemeBreakdown + MfDisclosureBook + EquityCategoryOverride + EquitySectorOverride + NseIndustryClassification
│   │   ├── allocation_target.py # AllocationTarget — equity cap allocation targets
│   │   ├── app_config.py        # AppConfig — KV store for cached config (USDINR rate)
│   │   ├── background_job.py    # BackgroundJob — one run of a header job; doubles as the notification record
│   │   └── nav_tracked_instrument.py
│   ├── routers/                 # All return JSON, SSE stream, file download, or redirect
│   │   ├── portfolio.py         # Holdings table, summary cards, NAV history, OHLC upload, Fetch OHLC SSE
│   │   ├── trades.py            # CSV import, split-credit, import history, trade list
│   │   ├── kite.py              # Kite OAuth, config CRUD, holdings sync
│   │   ├── mf.py                # Manually tracked NAV funds (list, remove)
│   │   ├── mf_breakdown.py      # Ingest OpenFin disclosures, batch classify, chart data
│   │   ├── jobs.py              # Background jobs: start, list, detail, read, cancel, delete
│   │   ├── manual_assets.py     # FD / PPF / NPS / Cash / Foreign equity CRUD
│   │   ├── usdinr.py            # USDINR rate: Kite refresh, manual set
│   │   ├── charts.py            # Price and NAV chart data endpoints
│   │   ├── settings.py          # Danger-zone bulk deletes, DB info
│   │   ├── market_sentiment.py  # GET /api/v1/market-sentiment/summary, /series, /breadth, /sector-trends
│   │   ├── capital_gains.py     # GET /api/v1/capital-gains/years, /api/v1/capital-gains/{fy}
│   │   └── demo.py              # GET /api/v1/status, POST /api/v1/demo/reset
│   └── services/
│       ├── csv_importer.py      # Multi-format CSV parser (Kite legacy/current, generic)
│       ├── holdings_engine.py   # FIFO recompute from trades
│       ├── instrument_registry.py # Smart dedup: ISIN → symbol+exchange → fuzzy bond match, symbol aliases
│       ├── kite_client.py       # Async Kite API wrapper (OAuth, holdings, OHLC)
│       ├── kite_sync.py         # Kite holdings/positions ingest + reconciliation
│       ├── kite_historical.py   # Equity OHLC history fetch (windowed, incremental, SSE progress)
│       ├── kite_reconcile.py    # Local ↔ Kite quantity validation
│       ├── amfi_nav.py          # AMFI daily NAV feed → MF last_price
│       ├── mfapi_nav.py         # mfapi.in historical NAV per scheme → nav_history table
│       ├── mf_ingest.py         # AMFI xlsx parse + OpenFin disclosure ingest, company-name normalisation
│       ├── disclosure_books.py  # Raw OpenFin book history for held active equity funds (3-month window)
│       ├── disclosure_changes.py # Latest-vs-previous bucket changes per fund + roll-up, split into trades and prices
│       ├── background_jobs.py   # Server-owned asyncio job tasks (one per kind), DB persistence, read/delete/purge rules; startup sweep limited to PYTHON_OWNED_KINDS (transitional)
│       ├── job_runners.py       # Body and summary line of each job kind
│       ├── allocation.py        # Category/asset-class totals, targets, comparison, rebalance plan
│       ├── composition.py       # Per-category/sector composition, per-scheme breakdown, manual taxonomy overrides (any of the four NSE levels, cascading up the hierarchy)
│       ├── manual_assets.py     # FD FV calc, manual assets summary (incl. FOREIGN_EQ → INR conversion)
│       ├── usdinr.py            # USDINR rate: fetch from Kite CDS near-month monthly FUT (weeklies skipped), persist, read stored rate
│       ├── manual_ohlc.py       # Manual OHLC CSV upload for delisted stocks
│       ├── nav_history.py       # Day-by-day portfolio value reconstruction
│       ├── policy_tracker.py    # 15 trigger evaluators across 7 sections; returns section/trigger tree
│       ├── market_indicators.py  # Pure indicator functions: EMA/SMA, RSI (Wilder's), MACD, ADX, ATR, Bollinger, drawdown, vol
│       ├── market_sentiment.py   # Composite trend/vol/divergence + get_sentiment_summary/get_sentiment_series/get_market_breadth/get_sector_trends; one shared 3-signal trend model (_trend_short/_trend_mid/_trend_long) used by both the summary card and the sector table
│       ├── capital_gains.py      # FIFO matching, Indian tax rules (FY 2020-21+), CII indexation, §112A grandfathering + exemption
│       └── xirr.py              # Newton-Raphson XIRR (per-holding + portfolio)
├── frontend/
│   ├── Dockerfile               # node:20-alpine, Vite dev server
│   ├── package.json
│   ├── vite.config.ts
│   ├── tsconfig.json
│   ├── components.json          # shadcn CLI config (style new-york, base colour neutral)
│   └── src/
│       ├── main.tsx             # QueryClientProvider, PrivacyProvider, BrowserRouter, sonner Toaster
│       ├── App.tsx              # Routes (15 pages under AppLayout)
│       ├── api/                 # Typed fetch client + per-domain React Query hooks
│       │   ├── client.ts        # request<T>() wrapper; VITE_API_BASE_URL
│       │   ├── portfolio.ts
│       │   ├── trades.ts
│       │   ├── kite.ts
│       │   ├── mf.ts
│       │   ├── mfBreakdown.ts
│       │   ├── manualAssets.ts
│       │   ├── charts.ts
│       │   ├── settings.ts
│   │   ├── marketSentiment.ts # useSentimentSummary(index), useSentimentSeries(days, index), useMarketBreadth(), useSectorTrends()
│       │   ├── capitalGains.ts  # useCapitalGainsYears(), useCapitalGains(fy)
│       │   ├── status.ts        # useAppStatus(), useResetDemoMutation()
│       │   └── jobs.ts          # useJobs()/useJob(id) (poll 1s only while a job is active), start/read/cancel/delete/clear mutations
│       ├── types/               # TS interfaces mirroring app/schemas/ 1:1 (jobs.ts: job kinds, statuses, result shapes)
│       ├── components/
│       │   ├── ui/              # shadcn/ui primitives — CLI-managed, never hand-edited
│       │   ├── AppLayout.tsx    # shadcn Sidebar shell + top bar (15 routes)
│       │   ├── AppSidebar.tsx   # Nav groups/links; badge on Policy when actions pending
│       │   ├── PageShell.tsx    # Shared wide/narrow desktop route canvas
│       │   ├── ContentHeader.tsx # Unboxed subsection heading and actions
│       │   ├── PageHeader.tsx   # Shared route title, metadata, and action layout
│       │   ├── Section.tsx      # Semantic content surface (border + card background)
│       │   ├── MetricCard.tsx   # Dashboard and summary metric surface
│       │   ├── EmptyState.tsx   # Selector-driven route empty state
│       │   ├── ConfirmActionButton.tsx # Confirmed action control with destructive final confirmation
│       │   ├── ChangeBar.tsx    # Zero-centred diverging bar (solid trades, hatched prices) + ChangeLegend
│       │   ├── ChangeTable.tsx  # Before/after/Δ/trades/prices table on DataTable, hides unchanged rows
│       │   ├── FundChangePanels.tsx # Asset class, market cap and NSE-level (toggle) change tables
│       │   ├── DonutChart.tsx   # recharts Pie/Cell, category/sector color maps, custom legend
│       │   ├── LwChart.tsx      # lightweight-charts wrapper — area/candle/line, drag-resize, persisted height
│       │   ├── DataTable.tsx    # Sortable table with optional section headers and heatmap cells
│       │   ├── SsePanel.tsx     # Spinner + scrolling log + result area; driven by useSse
│       │   ├── HeaderJobActions.tsx # Header buttons: MF NAV (split button + provider picker mfapi.in / FinAPI / AMFI latest, stored in localStorage `navSource`), Kite prices (hidden in demo mode) and Disclosures
│       │   ├── ClassifySelectPanel.tsx # Collapsible "pick a value for each unclassified stock" table (select or searchable combobox); shared by Breakdown's Sector tab and the Disclosures page
│       │   ├── IngestResult.tsx # Renders a disclosure run's AMFI / OpenFin / per-fund table / NSE result
│       │   ├── JobPanel.tsx     # Status line + scrolling log + error box for a job; result passed as children
│       │   ├── JobDialog.tsx    # Opens on any page when the URL has ?job=<id>; live log, Halt/Login for Kite; closing marks the job read
│       │   ├── NotificationTray.tsx # Header bell: popover listing every background job (live status, unread dot, × delete, Clear all)
│       │   ├── InfoPopover.tsx  # Click-to-open explainer popover; default info-icon trigger
│       │   ├── MoneyText.tsx    # ₹ formatted text with colorize/compact/showSign props
│       │   └── QuantityDiscrepancies.tsx # Import page table of uncovered sells with a Fix action that prefills the split/bonus credit form
│       ├── pages/
│       │   ├── Dashboard.tsx    # Summary cards + holdings table + manual assets CRUD
│       │   ├── NavHistory.tsx   # Portfolio value + Unit NAV charts, OHLC fetch SSE, manual OHLC upload, manually tracked NAV funds (no sync sections — those are header jobs)
│       │   ├── Breakdown.tsx    # MF breakdown tabs: Overview (asset class + equity allocation), Sector (Macro/Sector/Industry/Basic level selector, manual-classify panel at every level (dismissed names remembered per level, reset when the header Disclosures button runs), sub-1% Others clubbing on Basic), Composition
│       │   ├── Disclosures.tsx  # Latest or given disclosure run (live log, result) + DB-driven market-cap tagging panel; not in the sidebar — opened by the header Disclosures button or its notification
│       │   ├── FundBreakdown.tsx # Per-fund breakdown: autocomplete search, market-cap/asset-class + sector donuts, holdings table; Holdings | Changes tabs for active equity funds
│       │   ├── FundChanges.tsx  # Latest-vs-previous disclosure changes: summary cards, value-weighted roll-up, per-fund accordion
│       │   ├── PolicyTracker.tsx # Policy trigger evaluation: sections, per-trigger rows, detail tables, manual ack
│       │   ├── PriceChart.tsx   # Candlestick chart with trade markers
│       │   ├── NavChart.tsx     # Fund NAV area chart + compare mode (normalised % change)
│       │   ├── Trades.tsx       # Debounced search + paginated trade list
│       │   ├── Import.tsx       # CSV upload, quantity discrepancies, import history, rollback, split-credit
│       │   ├── Kite.tsx         # Config form, OAuth login, token status, one-click sync
│   │   ├── MarketSentiment.tsx # Nifty 50 / Nifty 500 sentiment (persisted toggle): 3-horizon table, flags banner, breadth table + ratio chart, sector trends table (CAGR + vs-benchmark, clickable trend chips), candlestick + overlays, oscillator + volatility panels; Refresh starts the `kite_index_history` job
│       │   ├── CapitalGains.tsx # Realized gains by FY: FIFO lots grouped by tax bucket, set-off, §112A exemption, attention items
│       │   └── Settings.tsx     # Danger-zone deletes with confirmation modals
│       ├── hooks/
│       │   ├── useSse.ts        # EventSource wrapper: {logs, status, result, start()}
│       │   ├── useJobWatcher.ts # Query invalidation + unread jobs finished this session (shown as popups under the bell)
│       │   ├── useStartJob.ts   # Start a job and open its dialog; Kite jobs open the login page when the token is invalid
│       │   ├── useOpenKiteLogin.ts # Open Kite login in a self-closing tab; refresh Kite status when it reports back
│       │   ├── usePersistentState.ts # localStorage-backed state (chart heights, compare mode)
│       │   ├── useDebouncedValue.ts # Debounced mirror of a value (search boxes, cash inputs)
│       │   ├── usePrivacy.ts    # Privacy hook/context — masks ₹ amounts across the app
│       │   └── PrivacyProvider.tsx # Privacy-mode provider
│       └── lib/
│           ├── format.ts        # inrCompact, inr, pct, heatmapBg, gainColor, signedPp, dayMonth, relativeTime
│           ├── constants.ts     # LEVEL_OPTIONS — the four NSE level choices
│           ├── jobs.ts          # JOB_LABELS, JOB_INVALIDATES, isJobActive, jobHref
│           ├── kiteLogin.ts     # openKiteLogin/handBackKiteLogin — BroadcastChannel handoff that closes the Kite login tab
│           ├── colors.ts        # CATEGORY_COLORS, sectorColor(), categoryColor(), CHIP_CLASS/chipClass()
│           ├── utils.ts         # cn() — clsx + tailwind-merge, used by every component
│           └── notify.ts        # notify.success/error/info/warning — thin wrapper over sonner's toast
├── alembic/                     # Historical Alembic revisions, no longer run (the schema is backend/migrations/); removed with Python
│   ├── env.py                   # Sync psycopg2 driver, imports app models
│   ├── script.py.mako
│   └── versions/
│       └── 0001_baseline.py     # Full schema + data migrations
├── alembic.ini                  # DB URL set programmatically from app.config
├── data/
│   ├── mf_portfolio_breakdown/  # Drop AMFI xlsx here; scheme holdings come from OpenFin, sector data from NSE — no CSV drop needed
│   └── demo/                    # Committed fixture files for demo seed
│       ├── ohlc/                # <SYMBOL>.json — daily OHLC rows (synthetic)
│       └── nav/                 # <ISIN>.json — daily NAV rows (real, from mfapi.in)
├── scripts/
│   └── fetch_demo_data.py       # Python demo fixture refresher, superseded by backend/src/bin/fetch_demo_data.rs (removed with Python)
├── docker-compose.yml           # db (postgres:19) + api (Rust :8000) + app (uvicorn, host :8001) + frontend (Vite :5173) + pgAdmin (5050)
├── docker-compose.parity.yml    # TRANSITIONAL: isolated demo stack for Rust-vs-Python parity (15432 / 18001 / 18000)
├── Dockerfile                   # Python backend image
├── requirements.txt
└── .env
```

---

## Designing with v0

The frontend's design tokens in `frontend/src/index.css` are the stock shadcn/ui set, and `components.json` uses the CLI's default aliases — so components generated by [v0 by Vercel](https://v0.dev) drop in with minimal changes:

- Paste generated components into `frontend/src/components/`, never into `frontend/src/components/ui/` — that directory is CLI-managed and gets overwritten by `npx shadcn add`.
- Next.js → Vite substitutions:
  - Delete `"use client"` directives.
  - `next/link` → `import { Link } from 'react-router-dom'`, and swap `href=` for `to=`.
  - `next/image` → plain `<img>`.
  - `next/font` → nothing; the app uses a local system font stack.
  - `@/components/ui/*` imports already resolve via the `@` path alias.
- If a generated component needs a primitive that isn't installed yet, add it with `npx shadcn@latest add <name> --yes` — never hand-write one.
- A v0 theme (a `:root` / `.dark` CSS variable block) can be pasted directly over the corresponding blocks in `frontend/src/index.css`, since the token names match.

---

## Models

### Instrument
Master record for every security (stock, ETF, MF, bond). Key fields: `isin`, `tradingsymbol`, `exchange`, `instrument_type`, `name`, `amfi_scheme_code`, `kite_instrument_token`.

### Trade
Immutable buy/sell ledger entry. Fields: `trade_date`, `trade_type` (BUY/SELL), `quantity`, `price`, `amount`, `brokerage`, `segment`, `source` (CSV_IMPORT / SPLIT_CREDIT / MANUAL), `import_batch_id`. Used for FIFO cost-basis and XIRR.

### Holding
Current position per instrument, derived from trades via FIFO. Fields: `quantity`, `average_price`, `total_cost`, `last_price`, `unrealised_pnl`, `kite_synced`. One-to-one with Instrument.

### PriceHistory
Daily OHLC from Kite historical API. Covers stocks, ETFs, and bonds. Fields: `instrument_id`, `price_date`, `open`, `high`, `low`, `close`. Unique on `(instrument_id, price_date)`.

### NavHistory
Daily NAV from mfapi.in / AMFI. Separate from PriceHistory so ETF market prices and fund NAVs don't collide. Fields: `instrument_id`, `nav_date`, `nav`. Unique on `(instrument_id, nav_date)`.

### KiteConfig
Singleton (id=1). Stores Kite OAuth credentials: `api_key`, `api_secret`, `access_token`, expiry. Managed via the Kite settings page.

### KiteSyncLog
Audit trail for every Kite sync: status (SUCCESS/FAILED/MISMATCH), counts, error message.

### CSVImportLog
Per-batch import metadata: filename, row counts, `errors_json`. `batch_id` enables rollback.

### ManualAsset
Non-traded assets. `asset_type`: FD, PPF, NPS, CASH, USD_CASH, FOREIGN_EQ. FDs have `principal` (cost), `interest_rate`, `start_date`, `maturity_date`, `is_emergency_fund`. PPF/NPS/Cash store `current_value` in INR. USD_CASH stores `current_value` in USD (e.g. INDMoney wallet); the INR equivalent is computed at query time and folded into the cash total. FOREIGN_EQ stores `current_value` (USD market value) and `principal` (USD cost basis); the INR equivalent is computed at query time using the stored USDINR rate.

### AmfiMarketCap
AMFI's semi-annual company → market-cap classification (Large / Mid / Small Cap). Loaded from local xlsx in `data/mf_portfolio_breakdown/`. Fields: `isin`, `company_name`, `name_normalized`, `nse_symbol`, `bse_symbol`, `msei_symbol`, `primary_ticker`, `exchanges`, `categorization`, `sector`, `macro_sector`, `industry`, `basic_industry`, `aliases`. The four sector/industry fields are backfilled by ISIN from `NseIndustryClassification` after every ingest.

### MfSchemeBreakdown
Per-holding breakdown of each MF/ETF scheme. Fetched from the OpenFin disclosure API. Fields: `scheme_isin`, `name`, `holding_type`, `holdings_pct`, `market_value` (INR, fund-level), `category`, `isin` (the holding's own ISIN, from OpenFin), `sector`, `macro_sector`, `industry`, `basic_industry`, `as_of` (disclosure date, shared by all rows for a scheme — compared against the catalog's `latest_as_of` to decide which schemes need refetching; a stale scheme's rows are fully deleted and reinserted, never merged).

### MfDisclosureBook
Raw OpenFin holdings books, one row per fund and disclosure date, stored exactly as the API returned them. Fields: `scheme_isin`, `amfi_code`, `amfi_category`, `as_of`, `meta` (JSONB), `holdings` (JSONB), `fetched_at`. Unique on `(scheme_isin, as_of)`. Kept only for held active equity funds (OpenFin category containing `Equity Scheme`) and only for the last 3 calendar months counted from each fund's newest disclosure.

### NseIndustryClassification
NSE's four-level industry taxonomy (Macro-Economic Sector → Sector → Industry → Basic Industry), one row per ISIN, fetched from NSE's live quote API. **ISIN is the only identifier used to join classifications to holdings anywhere in this pipeline** — no company-name or ticker matching. Fields: `isin` (PK), `symbol`, `company_name`, `series`, `macro_sector`, `sector`, `industry`, `basic_industry`, `status` (`CLASSIFIED` / `UNCLASSIFIED` / `API_ERROR` / `ISIN_MISMATCH`), `error_message`, `first_seen_at`, `updated_at`. Rows are never deleted — a company's classification is permanent reference data. A `CLASSIFIED` row is never re-fetched; only the other three statuses are retried on the next ingest.

### EquityCategoryOverride
Persists manual market-cap classifications for equity holdings not found in the AMFI list. Keyed by `name_normalized`. Applied automatically on subsequent ingests.

### AllocationTarget
Per-category equity allocation targets. Stores the domestic market-cap targets (Large Cap, Mid Cap, Small Cap — as % of domestic equity) and the `Equity - Foreign` target (as % of total equity).

### AssetClassTarget
Top-level asset class targets: Equity, Debt, Precious Metals — stored as % of invested portfolio. `Equity - Foreign` (% of total equity) is configured here but stored in `AllocationTarget`.

### PolicyTriggerState
Key/value store for Policy Tracker trigger states. Supports `value_bool` (toggle switches), `value_text` (audit notes), `value_num`. `acknowledged_at` is set when a manual-ack trigger is marked done. `key` is unique.

### PolicyTriggerEvent
Audit log of Policy Tracker state changes. Each PUT to the state endpoint appends a row: `trigger_key`, `status`, JSONB `detail` (previous + new values), `created_at`.

### NavTrackedInstrument
Marks MF/ETF instruments imported by ISIN without a corresponding trade. Ensures `sync_nav_history` keeps their NAV up to date.

### AppConfig
Simple key-value table (`key` TEXT PK, `value_json` TEXT) for caching configuration that needs to survive restarts. Currently used to store the USDINR exchange rate fetched from Kite's CDS USDINR futures market, including source and timestamp metadata.

### BackgroundJob
One run of a long operation (`kind`: `mf_nav_history`, `kite_price_history`, `kite_index_history`, `mf_disclosures`). Fields: `status` (`running`, `waiting_login`, `done`, `failed`), `params`, `logs` (JSONB array of lines), `summary`, `result`, `error`, `started_at`, `finished_at`, `read_at`. The table is also the notification store: finished jobs stay until deleted, and read jobs are purged 24h after `read_at`. Active rows are marked `failed` ("Interrupted — the server restarted") on startup, by whichever backend runs that kind (see "Backend migration status").

---

## API Endpoints

### Jobs (`/api/v1/jobs`)
| Endpoint | Description |
|---|---|
| `GET /` | All jobs, newest first (purges read jobs older than 24h first) |
| `POST /` | Body `{kind, params}` — starts a job, or returns the running one of that kind; 422 for an unknown kind |
| `GET /{id}` | Job with full log and result; 404 if missing |
| `POST /{id}/read` | Marks a finished, unread job as read |
| `POST /{id}/cancel` | Halts a running job; 409 if not running |
| `DELETE /{id}` | Deletes a finished job; 404 if missing or still running |
| `DELETE /` | Deletes every finished job, returns `{deleted}` |

### Portfolio (`/api/v1/portfolio`)
| Endpoint | Description |
|---|---|
| `GET /direct` | Holdings table (sortable, grouped by type, day change columns) |
| `GET /summary-cards` | Total cost, value, PnL, XIRR, last sync |
| `GET /nav-history` | Portfolio timeseries `{date, value, invested, unit_nav, nifty50, nifty500}` |
| `GET /instruments` | All traded instruments with price row count |
| `POST /upload-ohlc` | Manual OHLC CSV upload |
| `GET /fetch-ohlc/stream` | SSE: fetch Kite OHLC for a specific ticker |

### Charts (`/api/v1/charts`)
| Endpoint | Description |
|---|---|
| `GET /instruments` | Instruments with OHLC price data |
| `GET /nav-instruments` | Instruments with NAV data |
| `GET /price/{instrument_id}` | OHLC candles + aggregated trade markers |
| `GET /nav/{instrument_id}` | NAV timeseries + trade markers; ETFs also return `price_history` |

### Trades (`/api/v1/trades`)
| Endpoint | Description |
|---|---|
| `GET /template` | Download CSV template |
| `POST /import` | Upload & process CSVs |
| `POST /split-credit` | Add synthetic BUY for splits/bonus |
| `GET /imports` | Last 20 imports |
| `DELETE /import/{batch_id}` | Rollback import + recompute |
| `GET /discrepancies` | Stocks/ETFs with sells not covered by earlier buys (FIFO), recomputed on each call |
| `GET /` | Paginated trades with search |
| `GET /instruments` | Instruments that have trades |

### Kite (`/api/v1/kite`)
| Endpoint | Description |
|---|---|
| `PUT /config` | Save API key + secret |
| `DELETE /config` | Clear credentials |
| `GET /auth/callback` | OAuth callback → redirect to `${FRONTEND_URL}/kite?login=success` |
| `POST /sync` | Sync holdings + positions |
| `GET /status` | Config + token status, last sync, and the Kite login URL |

### Mutual Funds (`/api/v1/mf`)
| Endpoint | Description |
|---|---|
| `GET /nav-tracked` | List manually tracked funds |
| `DELETE /nav-tracked/{instrument_id}` | Remove tracking entry |

### MF Breakdown (`/api/v1/mf-breakdown`)
| Endpoint | Description |
|---|---|
| `GET /unclassified-equities` | Sorted distinct names whose category is still `Unclassified Equity` (drives the market-cap tagging panel) |
| `PATCH /classify-batch` | Manual market-cap tag, form fields `name`, `category`; applies to every scheme's still-unclassified rows with that name and writes the global name override |
| `GET /chart-data` | Allocation doughnut data |
| `GET /allocation-comparison` | Current vs target allocation with deltas (`?mode=anchored\|free_float`) |
| `POST /allocation-targets` | Save per-category equity targets |
| `GET /asset-class-comparison` | Asset class (Equity/Debt/PM) current vs target |
| `GET /rebalance-plan` | Cash injection needed to zero out allocation drift (`?mode=anchored\|free_float&cash=`) |
| `POST /asset-class-targets` | Save asset class targets (also saves `Equity - Foreign` to `allocation_targets`) |
| `GET /category-composition` | Per-category breakdown by contributing scheme |
| `GET /sector-composition` | Per-sector breakdown (`?level=macro_sector\|sector\|industry\|basic_industry`, defaults to `sector`) |
| `GET /sector-stock-breakdown` | Per-sector individual stock holdings (`?level=` as above) |
| `GET /sector-list` | Selectable values at a taxonomy level (`?level=` as above), unioning what's currently held with NSE's full classified taxonomy |
| `PATCH /sector-classify-batch` | Manual taxonomy fix, `[{name, level, value}]` → `{updated, rows_updated}`; the chosen value cascades up NSE's hierarchy and merges into `equity_sector_override` |
| `GET /schemes` | Schemes with breakdown data |
| `GET /changes` | Per active equity fund and value-weighted roll-up: asset class, market cap and NSE-level weight changes between the two latest stored books, each split into trades and prices |
| `GET /scheme/{scheme_isin}` | Per-fund holding list (with each holding’s NSE macro/sector/industry/basic levels) + market-cap/asset-class and sector summaries |

The per-fund sector view collapses debt, cash, commodities and arbitrage/derivative holdings into a single `Non-Equity` slice, which is why an arbitrage fund's sector donut renders as almost entirely grey.

### Policy Tracker (`/api/v1/policy-tracker`)
| Endpoint | Description |
|---|---|
| `GET /` | Evaluate all triggers; returns section → trigger tree with status, detail, action |
| `PUT /state/{key}` | Update a trigger's persisted state (toggle, ack, text note) |

### Manual Assets (`/api/v1/manual-assets`)
| Endpoint | Description |
|---|---|
| `POST /fd` | Add fixed deposit |
| `PUT /fd/{asset_id}/emergency-fund` | Mark or unmark an FD as emergency fund |
| `POST /ppf` | Upsert PPF |
| `POST /nps` | Upsert NPS |
| `POST /cash` | Upsert cash balance (INR) |
| `POST /usd-cash` | Upsert USD wallet balance (e.g. INDMoney); converted to INR at USDINR rate |
| `POST /foreign-equity` | Add foreign equity holding (USD values) |
| `PUT /foreign-equity/{asset_id}` | Update label, current value, invested value |
| `DELETE /{asset_id}` | Remove asset |
| `GET /` | All manual assets summary |

### USDINR (`/api/v1/usdinr`)
| Endpoint | Description |
|---|---|
| `POST /refresh` | Fetch live rate from the nearest monthly Kite CDS USDINR future (weekly contracts skipped) |
| `POST /manual` | Override rate manually |

### Status / Demo (`/api/v1`)
| Endpoint | Description |
|---|---|
| `GET /status` | `{demo_mode: bool}` — whether the app is running in demo mode |
| `POST /demo/reset` | Wipe all data and re-seed demo portfolio (only active when `DEMO_MODE=true`) |

### Capital Gains (`/api/v1/capital-gains`)
| Endpoint | Description |
|---|---|
| `GET /years` | Indian FYs (2020-21+) with at least one sell trade |
| `GET /{fy}` | Full FIFO-matched gains for that FY: buckets, lots, set-off, §112A exemption, attention items, intraday footnote |

### Settings (`/api/v1/settings`)
| Endpoint | Description |
|---|---|
| `DELETE /trades` | Clear trades, holdings, import logs |
| `DELETE /price-history` | Clear Kite OHLC price history |
| `DELETE /nav-history` | Clear MF/ETF NAV history |
| `DELETE /mf-breakdown` | Clear breakdown, AMFI classification and disclosure history books |
| `DELETE /manual-assets` | Clear manual assets |
| `GET /db-info` | DB host, port, name |

---

## Key Workflows

### Trade Import
Upload CSV → detect format (Kite legacy/current, generic) → normalize columns → validate rows → find/create instruments (by ISIN/symbol, with alias resolution for renamed tickers) → insert trades → recompute FIFO holdings → commit. Rollback via `DELETE /import/{batch_id}`. The Import page always shows stocks/ETFs whose sells aren't covered by earlier buys (`GET /trades/discrepancies`); Fix prefills the split/bonus credit form, and the credit must be dated before the first uncovered sell.

### Kite Sync
OAuth login → exchange token (expires 06:00 IST next day) → fetch holdings + positions → find/create instruments → reconcile quantities (block on mismatch) → upsert holdings → log sync.

### MF NAV Update
AMFI daily feed → match MF holdings by ISIN → update `last_price`. Separately: mfapi.in → resolve scheme codes → fetch historical per fund → store in `nav_history`. Fetches run concurrently, but the stored rows and holding `last_price` updates are written one fund at a time, since one DB session can't be shared across concurrent tasks. Both run as the `mf_nav_history` job (`params.source`: `mfapi`, `finapi` or `amfi`), logging `[k/N] SYMBOL — fetched n row(s)` per fund, then recomputing XIRR. The holdings table and summary cards show an MF's LTP as the newer of its `last_price` and its latest `nav_history` row. Started from the **MF NAV** button in the header, whose dropdown picks the provider (mfapi.in default, FinAPI, or AMFI latest-only).

### Kite Price Sync (background job)
Runs as the `kite_price_history` job. If the Kite token is invalid, the job enters `waiting_login`, polls every 2s for up to 10 minutes for a valid token, then runs; on timeout it fails. Not configured → fails immediately. Then, for each stock/ETF/bond: resolve `kite_instrument_token` → fetch full OHLC in 1800-day windows from 2000-01-01 (`HISTORY_START`) → upsert → log progress. Symbols that no longer trade but whose history Kite serves under a successor's token are listed in `LEGACY_SERIES` (`app/services/kite_historical.py`). Their token is fixed and candles after the symbol's last trading day are dropped. Currently only `TATAMOTORS` (via TMPV's token after the 2025 demerger, last day 2025-10-13). Kite back-adjusts history for bonuses, splits, demergers and large dividends, but trades are stored at real quantities, so `KITE_ADJUSTMENTS` (same file) lists each corporate action after the user's first trade in a symbol as `(ex_date, kite_factor)`. Candles before an ex-date are divided by the product of the later factors so stored prices are as-traded and the NAV-history page doesn't change after a delete and re-sync. When a held stock has a new action: add its entry, delete that instrument's `price_history` rows, and re-run Kite prices. After syncing, the job checks every stock/ETF/bond fill against that day's stored low–high (±1%). Any symbol with a fill outside that range is listed under **price mismatches** in the job log, summary and dialog. This usually means Kite has rescaled history for a corporate action that needs a `KITE_ADJUSTMENTS` entry. Backward gap-fill runs automatically if stored history doesn't reach the floor date. Halt (`POST /jobs/{id}/cancel`) stops mid-run and the job finishes `done`; cancelling while waiting for login fails it with "Cancelled". After equity sync, also syncs index instruments (Nifty 50, Nifty Next 50, Nifty 100, Nifty Midcap 150, Nifty Smlcap 250, India VIX) using segment `"INDICES"` — these are created as synthetic instruments in `price_history` without a holding. Finally refreshes LTPs and recomputes XIRR. It is started from the **Kite prices** button in the header (hidden in demo mode); when the cached Kite status says the token is invalid, the click also opens the Kite login page in a new tab, and the job dialog shows a "Login with Kite" button while waiting. When that login tab lands back on `/kite?login=success`, it tells the tab that opened it over a `BroadcastChannel` (`src/lib/kiteLogin.ts`), which refreshes Kite status while the login tab closes itself; if no opener answers within 500ms, or the browser refuses to close the tab, it stays on the Kite page with a success toast.

### MF Breakdown
The header **Disclosures** button runs four steps in order as the `mf_disclosures` background job (first run classifies ~750 ISINs, ~6 min; later runs only query ISINs new to the portfolio):

1. **AMFI sync.** Load the local xlsx → enrich each company's `sector`/`macro_sector`/`industry`/`basic_industry` by ISIN from `nse_industry_classification` → write `company_master.csv`.
2. **OpenFin disclosures.** Fetch the OpenFin catalog (`GET /api/v1/catalog`) → for each held MF/ETF, compare the catalog's `latest_as_of` against the locally stored `as_of`; only funds with a newer disclosure are re-fetched (`GET /api/v1/holdings/{amfi_code}?as_of=...`). A stale scheme's local rows are deleted and reinserted from the fresh disclosure — a full per-scheme replace, never a row-level upsert. Each holding's `market_value` (unit-converted to INR via `meta.market_value_unit`) drives a two-pass re-normalization: total the fund's holdings, then set `holdings_pct = market_value / total × 100`. Each row also records the holding's own `isin`, straight from OpenFin.
3. **Disclosure history.** For each held active equity fund, fetch every disclosure date in the catalog's `available_as_of` that falls within 3 calendar months of the newest one and isn't stored yet → insert the raw book into `mf_disclosure_book` (never updated afterwards) → prune older books, and all books of funds no longer held or no longer active equity. A book served with a different `as_of` than requested is not stored and is retried next run; if the catalog fetch fails, nothing is pruned.
4. **NSE classification.** Collect every ISIN held directly or inside a fund, plus equity ISINs in the stored books → skip any already `CLASSIFIED` → resolve the rest to an NSE symbol via the equity master and fetch the four-level taxonomy → verify the response's ISIN matches the one queried (mismatches are recorded, never applied) → write results to `nse_industry_classification` → backfill the four levels onto `amfi_market_cap` and `mf_scheme_breakdown` by ISIN. The backfill never writes a blank level over one already stored, so a `CLASSIFIED` row with gaps can't erase a manual fix. A `CLASSIFIED` row is permanent and never re-fetched; `UNCLASSIFIED` / `API_ERROR` / `ISIN_MISMATCH` rows are retried on every subsequent refresh, since a company that NSE currently has no data for could get classified later — a handful of names can stay in this retry state indefinitely if NSE genuinely never returns taxonomy data for them. This step also runs the manual-override auto-prune: any level of `equity_sector_override` that the automatic pipeline can now resolve on its own is cleared, and a row left with nothing set is deleted.

Steps 1 and 2 must complete before step 4, since step 4's backfill needs both a populated `amfi_market_cap` and `isin` values on `mf_scheme_breakdown`. First run classifies roughly 750 ISINs (~6 minutes); later runs only query ISINs new to the portfolio, typically seconds.

Classification is per-holding, driven by the API's `holding_type`/`section`, not per-fund: funds in `FOREIGN_FUND_ISINS` (e.g. MON100/Nasdaq 100) classify all their equity as `Equity - Foreign`, bypassing AMFI lookup; holdings matching names in `FOREIGN_COMPANY_SUBSTRINGS` (Alphabet, Amazon, Apple, Meta, Microsoft) are always `Equity - Foreign` regardless of fund; a non-`IN` ISIN prefix is also treated as foreign; other funds use alias → ISIN → name match → fuzzy → `EquityCategoryOverride`. Unmatched holdings shown in post-ingest form. Holdings are grouped across disclosures by `normalize_company_name`, which also folds rights entitlements ("… Ltd - Rights") and a stray share-class letter after the suffix ("… Ltd. A") into the parent company.

**Arbitrage funds** (name matches `arbitrage`): equity and offsetting short-futures legs are grouped by ISIN and summed across contract expiries; the matched (lower) notional becomes `Equity - Arbitrage`, any leftover becomes extra `Equity` (long side bigger) or `Derivatives - Leveraged` (short side bigger, stored as a negative market value). OpenFin sometimes mislabels money-market paper (CDs) as `holding_type: "equity"` — a populated `instrument_yield` (never set on real equity) is used to catch and reclassify these as `Debt`.

**Equity categories:** `Large Cap`, `Mid Cap`, `Small Cap`, `Unclassified Equity` (domestic), `Equity - Foreign`, `Equity - Arbitrage`.  
**Allocation comparison:** two modes selectable per session:
- **Anchored (default):** Mid Cap and Small Cap ideal values are anchored to Large Cap (e.g. Mid = 70% of LC). Foreign ideal = `cur_large × anchor_ratio` where `anchor_ratio = foreign_target / (large_target × domestic_share)`. Large Cap shows no diff; it is the anchor.
- **Free Float:** every row (Large/Mid/Small/Foreign/Debt/Precious Metals) is a % of the investable pool, and ideal = pool × target %.

**Investable pool** (asset class targets and Free Float): Equity + Debt + Precious Metals. Debt = Debt + Equity - Arbitrage + cash held inside mutual funds − emergency-fund FDs, applied the same way to current and invested values. Only savings-account cash, INDmoney wallet cash and the emergency fund are excluded; Real Estate Trust and Derivatives - Leveraged are also left out of the pool.

`Equity - Foreign` target is configured in the asset class targets section and stored in `AllocationTarget`.

**Disclosures page** (`/portfolio/disclosures/:jobId?`): shows the given run, or the newest `mf_disclosures` run when no id is in the URL, with its live log and result. Viewing a finished run marks it read. Above it, a tagging panel lists every stock still `Unclassified Equity`, read from `GET /unclassified-equities` (so it appears even when the run says "All schemes up to date"); tagging a stock applies to every fund that holds it. Clicking Disclosures also clears the Sector tab's remembered dismissals.

### Fund Changes
`GET /api/v1/mf-breakdown/changes` compares, for each active equity fund, its latest stored disclosure book with the one before it. Weight changes are aggregated by asset class, market cap and the four NSE levels, all as percentage points of total fund NAV (cash included), so every dimension reconciles.

- **Re-classification on read.** Books are stored raw. Both sides are mapped with today's AMFI categories, manual overrides and NSE levels, so a re-categorisation or a manual tag saved between disclosures never shows up as a change.
- **Trades vs prices.** The do-nothing portfolio values the previous share counts at the latest prices (exits, cash and other quantity-less rows are held at their previous value). `trade = latest weight − do-nothing weight` is what the manager did; `drift = do-nothing weight − previous weight` is what prices did. Each sums to zero across a dimension, and a proportional inflow counts as no trade. A position is identified by holding type plus ISIN (normalised name when there is no ISIN).
- **Roll-up.** Compared funds are weighted by your current holding value on both sides, so your own buys and sells never appear. `trade_value` is `trade_pp / 100 × holding value`. A fund with only one stored book has no dimensions and is left out of the roll-up.

**Fund Detail Changes tab.** Selecting an active equity fund with a stored book adds **Holdings | Changes** tabs (remembered under `fund-detail-tab`). Changes shows asset class, market cap and an NSE-level table (Macro | Sector | Industry | Basic, remembered under `fund-changes-level`). Each row has a zero-centred bar — trades solid green or red, prices hatched grey — and rows where both `|trade|` and `|Δ|` are under 0.05pp are hidden behind a "Show N unchanged" footer. Other funds show the page without tabs.

**Fund Changes page** (`/portfolio/fund-changes`, sidebar → Research). Four summary cards (funds compared, biggest sector add and cut by trades, equity trades with cash), the roll-up panels, then one collapsible panel per fund ordered by holding value; a fund with no previous disclosure is listed but can't be expanded. The NSE-level choice is shared by every panel and with Fund Detail. When funds don't all share the same two dates, the roll-up columns read `Before %` / `After %`. With no stored books (including demo mode) the page shows an empty state.

### Background jobs & notifications
Three header buttons start long operations as server-owned jobs (`mf_nav_history`, `kite_price_history`, `mf_disclosures`), and the **Refresh** button on Market Sentiment starts `kite_index_history` (index candles only); a job keeps running if you navigate away, reload or close the tab, and only one job of each kind runs at a time (clicking again re-opens the running one).
- **MF NAV** (provider picker: mfapi.in, FinAPI, AMFI latest), **Kite prices** and Market Sentiment's **Refresh** open a dialog with the live log and result (both Kite jobs wait for login and can be halted, like Kite prices); **Disclosures** opens its page.
- The **bell** lists every job: running ones with a spinner and last log line, finished ones with ✓/✗ and a summary. Clicking an entry reopens it (`?job=<id>` on any page opens the dialog); × deletes a finished entry and "Clear all" deletes every finished one.
- Finished jobs are notifications: unread ones stay until deleted, and read ones (dialog closed, or Disclosures run viewed) are purged 24h after being read. When a job finishes while the app is open, a popup with a View button appears under the bell, pointing at it; its close button marks the job read.
- Job state is polled every second only while a job is active.

### NAV History Chart
Walk trades first-to-today → track qty + cost per instrument → look up daily
close from `price_history` (stocks/bonds/ETFs) and `nav_history` (MFs) →
forward-fill gaps → output `{date, value, invested, unit_nav, nifty50, nifty500}` timeseries.

`nifty50` / `nifty500` are the Nifty 50 and Nifty 500 closes from `price_history` (instruments with `instrument_type = 'INDEX'`), forward-filled across non-trading days and rebased so that on the first day `unit_nav` exists they equal it (100 on the base date). They are null where `unit_nav` is null or no index close is known yet. The rebasing is the pure `add_benchmark_series()`.

The Unit NAV chart overlays Nifty 50 (blue) and Nifty 500 (red); a toggle in its header shows/hides each, remembered in localStorage under `navBenchmarks` (both on by default). A toggle is disabled when that index has no price history.

Only rows that the walk can use are loaded: instruments that were actually
traded, on dates from the first trade onwards, grouped as
`{date -> [(instrument_id, close)]}` so each day touches only the rows that
exist. NAV rows are applied after price rows, so an MF holding both on the
same day marks at its NAV. The day walk itself is the pure
`build_nav_series()`; `compute_nav_series()` is the thin DB wrapper around it.
The frontend caches the result for 5 minutes (`staleTime` in
`src/api/portfolio.ts`); every sync that writes price or NAV rows invalidates
the `['portfolio']` query key.

---

## Database Migrations

Managed by **sqlx**. Migration files live in `backend/migrations/` as `<NNNN>_<description>.sql`. `sqlx::migrate!` embeds them in the binary at compile time, and the Rust `api` applies any pending ones at startup, before the demo seed, recording each in `_sqlx_migrations`.

- `0001_baseline.sql` is the schema as Alembic left it (head `d1e2f3a4b5c6`), written idempotently (`CREATE TABLE IF NOT EXISTS`, `CREATE INDEX IF NOT EXISTS`). On an existing database it changes nothing but adds its `_sqlx_migrations` row; on an empty one it builds the full schema plus the six default `free_float` allocation targets.
- Never edit a migration that any database has applied: sqlx checks each file's checksum at startup and refuses to start if one changed. Add a new numbered file instead.
- There are no down-migrations. To undo a migration, add a new migration.
- `alembic/` and the `alembic_version` table are kept until the Python app is removed; nothing runs Alembic any more.

---

## External Data Sources

| Source | What | How |
|---|---|---|
| Zerodha Kite API | Live prices, holdings, OHLC | OAuth + REST (`kite_client.py`) |
| AMFI NAVAll.txt | Daily MF NAVs | HTTP fetch (`amfi_nav.py`; Rust `backend/src/services/amfi_nav.rs`) |
| mfapi.in / finapi.upvaly.com | Historical MF NAVs (user-toggled source) | REST per scheme (`mfapi_nav.py`; Rust `backend/src/services/mfapi_nav.rs`) |
| AMFI xlsx (local) | Company → market-cap classification | Manual download into `data/mf_portfolio_breakdown/` (Rust: `MF_BREAKDOWN_DIR`; read by `backend/src/services/mf_ingest.rs`) |
| openfin.pocketedge.in | Per-fund MF holding disclosures (catalog + holdings) | REST, no auth (`mf_ingest.py`, `disclosure_books.py`; Rust `backend/src/services/mf_ingest.rs`, `disclosure_books.rs`) |
| NSE equity master (`EQUITY_L.csv`) | ISIN → NSE symbol index | HTTP fetch each refresh, not stored (`nse_industry.py`; Rust `backend/src/services/nse_industry.rs`) |
| NSE quote API | Four-level industry taxonomy per held ISIN | HTTP fetch, cached permanently in `nse_industry_classification` (`nse_industry.py`; Rust `backend/src/services/nse_industry.rs`) |
| company_master.csv (auto) | ISIN master with tickers, exchanges, sector, aliases | Auto-generated on each AMFI sync; edit only the `aliases` column |
