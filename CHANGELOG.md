# Changelog

## 2026-12-27-14-43-17 — Fund NAV chart marker dates
- ETF trade markers on the Fund NAV chart sit on their real trade dates again; adding the close-price line had shifted them earlier, and off-screen for NIFTYBEES. (2026-12-27-14-43-17)
- Switching a chart to an instrument with no trades clears the previous instrument's trade markers instead of leaving them on the new chart. (2026-12-27-14-45-13)

## 2026-12-22-01-52-49 — Backend query speed-ups
- Fuzzy company-name matching skips candidates that cannot beat the best match, so `/mf-breakdown/changes` answers in ~80 ms instead of ~1 s with identical output. (2026-12-22-01-52-49)
- A migration drops six indexes that duplicated unique constraints on `price_history`, `nav_history`, `equity_sector_override` and `mf_disclosure_book`, so writes maintain fewer indexes. (2026-12-22-01-54-15)

## 2026-12-22-01-03-11 — Rust backend stage 15: Decommission Python
- The Rust backend no longer proxies unknown paths or forwards jobs to Python; unknown paths answer 404. (2026-12-22-01-03-11)
- A migration drops Alembic's leftover `alembic_version` table, and a smoke test checks every GET route on demo data. (2026-12-22-01-05-17)
- The Python backend, Alembic and the Rust-vs-Python parity stack are deleted; Docker Compose runs db, api, frontend and pgAdmin. (2026-12-22-01-05-46)
- README describes the Rust-only backend. (2026-12-22-01-06-14)

## 2026-12-22-00-02-15 — Rust backend stage 14: Schema ownership to sqlx
- The Rust backend applies a sqlx baseline migration at startup, identical to the Alembic schema, in place of waiting for Python to create it. (2026-12-22-00-02-15)
- The Python app no longer runs Alembic; the Rust api starts first and reports health, and the Python app waits for it. (2026-12-22-00-03-43)
- README describes sqlx schema ownership. (2026-12-22-00-19-47)

## 2026-12-21-23-24-04 — Rust backend stage 13: Demo seed and startup
- The Rust backend has the demo seed: every demo table, written exactly as Python writes it. (2026-12-21-23-24-04)
- Resetting demo data is served by the Rust backend; a parity test compares the whole database after a reset. (2026-12-21-23-25-01)
- The Rust backend seeds demo data at startup; the Python app no longer does. (2026-12-21-23-26-08)
- The demo fixtures are refreshed by a Rust binary (Yahoo Finance chart API and mfapi.in), with Python's random-walk fallback reproduced exactly. (2026-12-21-23-27-05)
- README describes the demo seed port; every route is served by Rust. (2026-12-21-23-36-49)

## 2026-12-21-19-44-17 — Rust backend stage 12: Composition and fund changes
- The fund list, per-fund breakdown, sector list and unclassified-equity list on the Breakdown page are served by the Rust backend. (2026-12-21-19-44-17)
- The category and sector rollups and the sector stock breakdown are served by the Rust backend; a parity runner compares them on edge-case data. (2026-12-21-19-45-31)
- Manual category and sector classification is saved by the Rust backend, writing exactly the rows Python writes. (2026-12-21-19-52-00)
- The Rust backend has the Fund Changes maths (positions, trade/drift split, rollup) with Python's tests. (2026-12-21-19-52-36)
- Fund Changes is served by the Rust backend; every Breakdown route is Rust. (2026-12-21-19-53-58)
- README describes the composition and Fund Changes port and the stage 12 parity checks. (2026-12-21-20-03-43)

## 2026-12-21-18-27-23 — Rust backend stage 11: Allocation and policy tracker
- The parity harness compares the Kite LTP update's quoted /quote symbols as a set: their order follows PostgreSQL's heap order in both backends. (2026-12-21-18-27-23)
- The Rust backend has Python's int-or-float arithmetic, Decimal == float, thousands-grouped formatting and Starlette's form items. (2026-12-21-18-27-54)
- The allocation donut on the Breakdown page is served by the Rust backend; a parity runner compares reads on edge-case data. (2026-12-21-18-28-50)
- Saving allocation and asset-class targets is served by the Rust backend, writing exactly the rows Python writes. (2026-12-21-18-34-32)
- The market-cap and asset-class comparisons are served by the Rust backend. (2026-12-21-18-35-21)
- The rebalance plan is served by the Rust backend; every allocation route is Rust. (2026-12-21-18-36-06)
- The Policy Tracker is served by the Rust backend. (2026-12-21-18-37-05)
- Saving Policy Tracker state is served by the Rust backend. (2026-12-21-18-43-04)
- README describes the allocation and Policy Tracker port and the stage 11 parity checks. (2026-12-21-18-52-03)

## 2026-12-21-14-06-06 — Rust backend stage 10: MF disclosure ingest
- The Rust backend has Python-compatible JSON helpers, difflib's SequenceMatcher ratio and a session that commits where Python does. (2026-12-21-14-06-06)
- The Rust backend can classify held stocks with NSE's four-level industry taxonomy, like the Python service; OpenFin, NSE and the breakdown directory can be overridden for tests. (2026-12-21-14-06-28)
- The Rust backend normalises company names, classifies fund holdings through the AMFI lookups and maps OpenFin disclosures exactly like Python, checked on AMFI's full company list. (2026-12-21-14-06-46)
- The Rust backend can load AMFI's market-cap workbook (keeping company_master.csv aliases) and ingest newer OpenFin disclosures into the fund breakdowns. (2026-12-21-14-07-18)
- The Disclosures job now runs in Rust; every background job is Rust and none is forwarded to Python. (2026-12-21-14-08-00)
- A parity test replays 11 recorded Python runs of the Disclosures job, including its company_master.csv; the parity stack has its own breakdown directories. (2026-12-21-14-14-13)
- README describes the MF disclosures port and the stage 10 parity checks. (2026-12-21-14-31-20)


## 2026-12-21-10-49-28 — Rust backend stage 9: MF NAV sync
- The Kite job replay no longer goes stale the day after its recording: it checks that XIRR was recomputed, not the day's value. (2026-12-21-10-49-28)
- The Rust backend parses AMFI's daily NAV feed and can price MF holdings and store ETF NAVs from it; the AMFI, mfapi.in and finapi URLs can be overridden for tests. (2026-12-21-10-49-49)
- The Rust backend fetches NAV history from mfapi.in and finapi with Python's rules for bad rows, bad payloads and HTTP errors. (2026-12-21-10-50-03)
- The Rust backend can sync NAV history for every traded or tracked fund, resolving AMFI scheme codes and fetching concurrently like Python. (2026-12-21-10-50-20)
- The NAV-tracked fund list and its remove button are served by the Rust backend. (2026-12-21-10-55-38)
- The MF NAV job (all three sources) now runs in Rust; only the Disclosures job is still forwarded to Python. (2026-12-21-11-01-42)
- README describes the MF NAV port, the remaining Python-owned job and the stage 9 parity checks. (2026-12-21-11-11-47)

## 2026-12-21-09-18-31 — Rust backend stage 8: Background jobs and Kite job kinds
- The parity harness compares the Kite price sync's per-instrument results as a set: their order follows PostgreSQL's heap order in Python too, which made a stage 7 replay fail now and then. (2026-12-21-09-18-31)
- The Rust backend now serves the job list, job detail, mark-read and delete routes from the shared jobs table. (2026-12-21-09-23-23)
- The Rust backend can run the Kite price and index history jobs as server-owned tasks, with Python's log, summary and cancel behaviour. (2026-12-21-09-23-44)
- Starting and cancelling jobs is now Rust: Kite jobs run in Rust, MF jobs are forwarded to the Python app, and each backend's startup sweep only touches its own job kinds. (2026-12-21-09-28-40)
- A parity test replays 11 Kite job scenarios (halts, login wait, failures) against results recorded from Python's job manager. (2026-12-21-09-31-24)
- README describes the Rust job manager, the job-kind split and the stage 8 parity checks. (2026-12-21-09-38-23)

## 2026-12-21-00-41-32 — Rust backend stage 7: Kite historical prices and SSE
- The Rust backend has Kite's corporate-action price restoration, the price-mismatch report and the 2-per-second instrument pacing, with the Python tests ported. (2026-12-21-00-41-32)
- The Rust backend ports the Kite price and index history syncs (token resolution, windowed candle fetch, upsert), ready for stage 8's jobs. (2026-12-21-00-41-57)
- A parity test replays 9 Kite price/index sync scenarios against a mocked Kite and compares them with results recorded from the Python backend. (2026-12-21-00-43-11)
- The Rust backend can stream a job's progress as server-sent events and refresh LTPs and XIRR after a price fetch. (2026-12-21-00-43-35)
- The Rust backend now serves the Fetch OHLC stream; the whole /api/v1/portfolio router is Rust. (2026-12-21-00-44-50)
- The parity harness compares the Fetch OHLC stream with Python on every path that does not reach Kite; README lists the stage. (2026-12-21-00-56-03)

## 2026-12-20-23-44-30 — Rust backend stage 6: Kite core, USD/INR, manual assets
- The Rust backend now serves the manual-assets summary (FD values, USD conversion at the stored USD/INR rate). (2026-12-20-23-44-30)
- The Rust backend now serves the manual-asset write routes and the manual USD/INR rate, reading forms the way FastAPI does. (2026-12-20-23-45-52)
- The Rust backend has a Kite Connect client (token exchange, holdings, positions, quotes, instruments dump, historical candles) with httpx-compatible error messages. (2026-12-20-23-46-24)
- The Kite client is tested against a wiremock Kite serving synthetic Kite Connect payloads. (2026-12-20-23-46-54)
- The Rust backend now serves the Kite config, status and login callback routes. (2026-12-20-23-47-52)
- The Rust backend now serves Kite holdings sync with reconciliation against local holdings. (2026-12-20-23-48-26)
- The Rust backend now serves the LTP update and the USD/INR refresh from Kite; all stage-6 routes are Rust. (2026-12-20-23-49-05)
- A parity test replays 15 Kite scenarios against a mocked Kite and compares them with results recorded from the Python backend. (2026-12-20-23-49-31)
- The parity harness covers every stage-6 route, including the login redirects; README lists the new routes and tests. (2026-12-20-23-53-57)

## 2026-12-20-22-33-08 — Rust backend stage 5: holdings and trade import
- The Rust backend has the FIFO holdings ledger and serves the quantity-discrepancy check. (2026-12-20-22-33-08)
- The Rust backend now serves the dashboard holdings table (every sort, sections and compare mode). (2026-12-20-22-34-11)
- The Rust backend now serves the summary cards and the traded-instruments list. (2026-12-20-22-34-37)
- The Rust backend rebuilds holdings and serves split credits and import rollbacks. (2026-12-20-22-45-58)
- The Rust backend has Python-compatible float parsing/repr, strptime, UTF-8 decoding errors and a CSV tokenizer (CPython csv and pandas dialects). (2026-12-20-22-46-15)
- The Rust backend now serves manual OHLC CSV uploads. (2026-12-20-22-46-44)
- The Rust backend parses Kite (legacy and current) and generic tradebooks exactly like the pandas-based Python importer, checked on 35 reference files. (2026-12-20-22-47-01)
- The Rust backend now serves trade CSV imports (instrument matching, row errors, import log, holdings and XIRR refresh). (2026-12-20-22-48-21)
- The parity harness covers every holdings and trade-import route, with file uploads and placeholders; README lists the new routes. (2026-12-20-22-52-21)

## 2026-12-20-19-18-15 — Rust backend stage 4: XIRR, NAV history, capital gains
- The Rust backend has a port of the XIRR service (solver, holding-cycle detection, cashflows, stored per-holding XIRR), checked against Python on 419 reference cashflow sets and on the parity database. (2026-12-20-19-18-15)
- The Rust backend now serves the portfolio NAV history (value, invested, unit NAV and rebased Nifty benchmarks). (2026-12-20-19-18-48)
- The Rust backend has the capital-gains tax classification (CII, fund orientation, FY helpers, tax buckets). (2026-12-20-19-19-11)
- The Rust backend now also ports capital-gains FIFO matching, grandfathering, indexation, set-off and the §112A exemption. (2026-12-20-19-19-25)
- The Rust backend now serves the Capital Gains page (available FYs and per-FY report). (2026-12-20-19-19-46)
- The parity harness covers capital gains for every listed FY, NAV history and 18 setup-data cases; README lists the new routes. (2026-12-20-19-21-51)

## 2026-12-20-18-33-24 — Rust backend stage 3: market sentiment
- The Rust backend has pandas-exact ports of the EWM and rolling-window kernels and the moving-average and momentum indicators, tested against pandas reference fixtures. (2026-12-20-18-33-24)
- The Rust backend now also ports the trend, volatility, drawdown, gap and return indicators. (2026-12-20-18-33-39)
- The Rust backend now serves the Market Sentiment summary. (2026-12-20-18-34-08)
- The Rust backend now serves the Market Sentiment price/indicator series and the market breadth panel. (2026-12-20-18-34-38)
- The Rust backend now serves the sector trends table; the whole Market Sentiment page is Rust. (2026-12-20-18-34-57)
- The parity harness covers every Market Sentiment variant, including trimmed-data branches; README lists the new routes. (2026-12-20-18-36-09)

## 2026-12-20-18-01-30 — Rust backend stage 2: data layer and simple routes
- Added Python-compatible number and time helpers and FastAPI-style 422 extractors to the Rust backend. (2026-12-20-18-01-30)
- The Rust backend now serves the Settings routes (database info and the five delete actions) and has row models for instruments, trades, price history, NAV history and import logs. (2026-12-20-18-02-19)
- The Rust backend now serves the four Charts routes (price and NAV instrument lists, price and NAV chart data with trade markers). (2026-12-20-18-02-50)
- The Rust backend now serves the read-only Trades routes (grouped trade list with search and paging, import history, CSV template download). (2026-12-20-18-03-13)
- The Rust-vs-Python parity harness now covers all 13 migrated routes, with id-expanded reads, raw (CSV) comparison and setup SQL for delete cases. (2026-12-20-18-03-41)
- README lists the 13 routes now served by Rust, the new backend modules and the parity command with its thread rule. (2026-12-20-18-04-37)

## 2026-12-20-17-32-35 — Rust backend foundation and strangler proxy
- The demo seed now works on a fresh database (dates parsed for asyncpg, MF breakdown rows inserted plainly), so a `DEMO_MODE` app starts and `/demo/reset` succeeds. (2026-12-20-17-32-35)
- Added the Rust `backend/` service: it serves `GET /api/v1/status` itself and forwards every other request to the Python app through a streaming proxy. (2026-12-20-17-34-00)
- Added integration tests for the proxy (streaming, uploads, redirects, CORS, 502). (2026-12-20-17-34-29)
- Docker Compose now runs the Rust `api` on port 8000 in front of the Python `app`, which moved to host port 8001 and gained a healthcheck. (2026-12-20-17-36-19)
- Added an isolated demo-mode parity stack and a Rust-vs-Python comparison harness (reads and writes) for checking each migrated route. (2026-12-20-17-37-28)
- README now documents the hybrid Rust/Python backend: service ports, migration status, host workflow, parity checks and the new `backend/` layout. (2026-12-20-17-38-03)

## 2026-12-20-16-06-57 — USD/INR rate from the monthly future
- The USD/INR rate now comes from the nearest monthly NSE future (e.g. `USDINR26DECFUT`) instead of the nearest weekly one, which rarely trades and could report a stale price (97.31 against a real 92.52). (2026-12-20-16-06-57 · 4a1c651)

## 2026-12-20-16-01-45 — Merge partly paid shares in disclosures
- Fund disclosures now drop a trailing "Partly Paid" (or "Partly Paid Up"), so `Ola Electric Mobility Ltd Partly Paid` merges into Ola Electric and takes its market cap and sector instead of showing as Unclassified Equity. (2026-12-20-16-01-45 · e80f2a9)

## 2026-12-03-17-39-25 — NAV history survives a price-history re-sync
- Kite prices for ADANIENT, ADANIPOWER, HDFCBANK, INDUSTOWER, ITC, LICI, MOTHERSON, RELIANCE, TATAMOTORS and VEDL are now stored as actually traded, undoing Kite's back-adjustment for later bonuses, splits and demergers, so a full re-sync no longer understates NAV history. (2026-12-03-17-39-25 · fb239a5)
- The Kite prices job now lists price mismatches, meaning symbols where one of your fills falls outside that day's stored low–high. The list appears in the job log, summary and dialog, so a corporate action Kite has rescaled no longer skews NAV history silently. (2026-12-03-17-40-38 · 64faf8c)

## 2026-12-03-11-51-53 — MF LTP no longer stuck behind NAV history
- The mfapi.in / FinAPI NAV sync no longer loses some funds' LTP updates: it still fetches in parallel but now writes to the database one fund at a time. Before, funds sharing one DB session could randomly keep an older LTP while their NAV history moved on. (2026-12-03-11-51-53 · 12db19b)
- MF LTP on the holdings table and summary cards is now the newer of the stored LTP and the latest NAV history row, so it can't fall behind the previous close. (2026-12-03-11-51-53 · d83bac2)

## 2026-12-01-08-26-50 — TATAMOTORS prices after the demerger
- TATAMOTORS now gets daily prices from Kite via TMPV's instrument token, with Kite's 0.6885 demerger scaling undone so they match traded prices; history stops at 2025-10-13. (2026-12-01-08-26-50 · 245e189)
- README now gives the correct start date for Kite price history, 2000-01-01 instead of 2015-01-01. (2026-12-01-08-27-54 · 502d596)

## 2026-11-30-19-52-29 — Mark FDs as emergency fund
- Fixed deposits can now be marked as emergency fund from the Dashboard: a switch on each FD row and in the Add FD form, backed by `PUT /api/v1/manual-assets/fd/{id}/emergency-fund`. (2026-11-30-19-52-29 · cb6f2b6)
- Sovereign Gold Bonds now get a live price and XIRR: Kite prices are fetched by instrument token when known, since SGB symbols differ between NSE and BSE. (2026-11-30-20-02-02 · 3e7aa95)
- Price and NAV chart axis labels are now white in dark mode and black in light mode (were grey in both), switching live with the OS setting. (2026-11-30-20-04-53 · dae91d4)

## 2026-11-30-19-36-52 — Merge stray share-class names in disclosures
- Fund disclosures now drop a stray letter after "Ltd" or "Limited", so `HEG Graphite Ltd. A` merges into `HEG Graphite Ltd`. (2026-11-30-19-36-52 · 85e94e0)

## 2026-11-30-19-26-00 — Faster Kite price sync
- The Kite prices job now starts up to 2 instruments per second (was about 1), spacing starts 0.5s apart instead of sleeping 0.5s on top of each fetch. (2026-11-30-19-26-00 · 951bdcc)
- Kite history for long-running instruments no longer fails to save: candles are written in batches of 2000 to stay under Postgres's bind-parameter limit. (2026-11-30-19-26-35 · 9b160a1)

## 2026-11-30-19-09-09 — Quantity discrepancies on the Import page
- Added `/api/v1/trades/discrepancies`: stocks and ETFs whose sells were not covered by earlier buys, recomputed from trades on each call. (2026-11-30-19-09-09 · 76d7d2b)
- The Import page now always lists stocks and ETFs with uncovered sells, with a Fix button that prefills the split/bonus credit form; it replaces the one-off holding violations alert. (2026-11-30-19-15-45 · 9bfc6ea)

## 2026-11-27-23-15-31 — Fund disclosure changes
- The Disclosures job now stores the last 3 months of raw portfolios for each held active equity fund, and classifies stocks that appear only in older ones. (2026-11-27-23-15-31 · f16ec3e)
- Added `/api/v1/mf-breakdown/changes`: how each active equity fund moved between its two latest disclosures, split into manager trades and price drift, with a value-weighted roll-up. (2026-11-27-23-16-30 · 6592b5e)
- Fund Detail now has a Holdings | Changes tab for active equity funds, showing asset class, market cap and industry moves with trade and price bars. (2026-11-27-23-18-03 · cec5bb6)
- Added the Fund Changes page (sidebar → Research): summary cards, a roll-up across your active equity funds weighted by holding value, and a panel per fund. (2026-11-27-23-19-47 · 965a44d)

## 2026-11-22-14-53-55 — Kite login tab closes itself
- The Kite login tab opened by Kite prices (or the job dialog's Login with Kite button) now closes itself after login and returns you to the tab that started it, which refreshes Kite status and shows the success toast. (2026-11-22-14-53-55 · d26eed9)

## 2026-11-11-11-37-34 — Header sync button tooltips
- Hovering the MF NAV, NAV source, Kite prices and Disclosures buttons in the header now shows a tooltip saying what the sync will do; the MF NAV tooltip follows the selected source. (2026-11-11-11-37-34 · ff5eab9)

## 2026-11-11-11-27-21 — Disclosures removed from the sidebar
- The Disclosures page is no longer in the sidebar; it opens from the header Disclosures button or from a disclosure sync notification. (2026-11-11-11-27-21 · aad8cbc)

## 2026-11-11-11-25-46 — NAV source picker fits its buttons
- The MF NAV source picker in the header now sizes to its mfapi.in / FinAPI / AMFI latest buttons instead of letting them overflow the box. (2026-11-11-11-25-46 · 3621349)

## 2026-11-11-11-23-35 — Job popups under the bell
- The Halt button's stop icon is now filled instead of an outline. (2026-11-11-11-23-35 · 0f3ee9c)
- Finished-job popups now appear under the notification bell with a tip pointing at it instead of bottom-right toasts; each stays until its close button marks the job read (or the job is viewed). (2026-11-11-11-23-35 · b93c9f1)

## 2026-11-11-11-16-48 — Fixed-height job dialog
- The background job dialog keeps a constant height: the log box is always 15 lines tall, the error and failed-item list scroll inside it, the summary line is reserved, and the Kite Halt button stays (disabled) after the job ends, so the close and Halt buttons never move. (2026-11-11-11-16-48 · 9f00820)

## 2026-11-11-09-51-31 — Background jobs and notification tray
- Added server-owned background jobs with a persisted log and result, starting with the MF NAV sync (mfapi.in, FinAPI or AMFI latest) via `/api/v1/jobs`. (2026-11-11-09-51-31 · 22c7859)
- Added Kite price and disclosure jobs; Kite price sync now waits up to 10 minutes for a login instead of failing, and MF NAV history logs per-fund progress. (2026-11-11-09-56-39 · adde4a5)
- Added a bell in the header that lists every background job with live status, unread dots, per-entry delete and Clear all. (2026-11-11-09-57-48 · e56a974)
- Clicking a notification opens a dialog with the live log and result; closing it marks the job read, and a toast with a View button appears whenever a job finishes. (2026-11-11-09-58-23 · 537098b)
- MF NAV (with a mfapi.in / FinAPI / AMFI-latest picker) and Kite prices now start from the header on every page, and the old sync sections and endpoints on NAV History are removed. (2026-11-11-09-59-43 · d750aa6)
- Market-cap tagging now applies to a stock in every fund at once, and the list of untagged stocks is read from the database instead of the last disclosure run. (2026-11-11-10-01-36 · 246192e)
- Added a Disclosures header button and page that run the AMFI, OpenFin and NSE disclosure refresh in the background with a live log, result and a market-cap tagging panel; Breakdown no longer has a refresh button. (2026-11-11-10-03-13 · 39631ce)
- Market Sentiment's Refresh now runs as a background job with a live log, completion toast and bell entry; it waits for Kite login and can be halted like Kite prices. (2026-11-11-10-38-21 · cb7b293)

## 2026-11-11-08-34-07 — Merge holding name variants, classify panel dismissals
- Look-through holdings now merge rights entitlements ("Ola Electric Mobility Ltd - Rights") and stray share-class letters ("HEG Graphite Ltd. A") into the parent company. (2026-11-11-08-34-07 · dcdce40)
- The unknown-sector classify panel remembers dismissed stocks per name instead of hiding the whole level forever, so new unknowns reappear; Refresh disclosures resets both the sector and market-cap panel dismissals. (2026-11-11-08-34-07 · f9b5344)

## 2026-10-19-14-26-19 — Nifty 50 / Nifty 500 on the Unit NAV chart
- NAV history points now include Nifty 50 and Nifty 500, rebased to the Unit NAV at its base date. (2026-10-19-14-26-19 · c9408cc)
- The Unit NAV chart overlays Nifty 50 and Nifty 500 lines, with header toggles that are remembered across reloads. (2026-10-19-14-26-39 · fb435e0)

## 2026-10-13-17-35-51 — Fix asset class targets save
- Saving Equity / Debt / Precious Metals / Foreign targets on the Breakdown page no longer fails with a 500: the foreign-equity target upsert now matches the (category, alloc_mode) unique key, and the whole save commits in one transaction. (2026-10-13-17-35-51 · db89d53)

## 2026-10-08-15-16-31 — Allocation targets cash exclusions
- Free Float invested Debt now follows the same rule as current Debt: the emergency fund is excluded and cash inside mutual funds is counted, so invested Debt and the invested pool/percentages are no longer inflated. (2026-10-08-15-16-31 · 7f71773)
- The Breakdown page now names exactly what the allocation targets exclude: emergency fund and savings & INDmoney cash. README describes the investable pool. (2026-10-08-15-16-49 · 869d054)

## 2026-09-24-17-42-16 — Per-holding XIRR restarts after a full exit
- Per-holding XIRR now only covers the current holding cycle: if a position went to zero and stayed flat for 5 trading days (weekdays) before being bought again, trades before the re-entry are ignored. Portfolio XIRR is unchanged and still uses every trade. (2026-09-24-17-42-16 · a9ec5cc)

## 2026-09-22-17-16-59 — Dashboard holdings table row font size
- Holdings table rows on the Dashboard now render at 13px instead of 12px, matching the rest of the table. (2026-09-22-17-16-59 · e0645a2)

## 2026-09-21-20-26-54 — Cap default chart zoom at 1 year
- Market Sentiment's price chart and oscillator/volatility charts (RSI, MACD, ADX, ATR, Realized Vol) now open zoomed to the last 1 year by default instead of showing full history. The range toggle and its underlying data are untouched — it still defaults to "All" and loads all history, so scrolling/zooming out still works. (2026-09-21-20-26-54 · 77eec2e)
- NAV History's Portfolio value chart (Value vs Invested) now opens zoomed to the last 1 year by default for the same reason. The Unit NAV chart is unchanged. (2026-09-21-20-26-54 · 77eec2e)

## 2026-09-21-20-01-08 — More vibrant Sector Trends CAGR heatmap
- The CAGR and excess-CAGR columns in the Market Sentiment page's Sector Trends table now use a more saturated heatmap gradient than the default table heatmap, making the strongest/weakest sectors easier to spot at a glance. (2026-09-21-20-01-08 · b1de8df)

## 2026-09-21-19-59-32 — Full-range charts, removed price-scale sync
- Market Sentiment charts in a side-by-side row (RSI/MACD, ATR/RV) now always show the full selected time range instead of only the bars that fit at the default bar spacing in a half-width column. (2026-09-21-19-59-32 · 3a9dcb8)
- Removed the cross-chart price-scale-width sync ("x-axis alignment") on the Market Sentiment page — it existed to keep every chart's x-axis pixel-aligned when they were all full-width and stacked, which no longer applies now that charts sit in independent side-by-side columns. (2026-09-21-19-59-32 · 3a9dcb8)

## 2026-09-21-19-53-53 — Market Sentiment volatility charts layout
- ATR % and Realized Volatility charts on the Market Sentiment page now sit side-by-side in one row (matching the Oscillators section above) instead of stacked. (2026-09-21-19-53-53 · 8b59fb8)

## 2026-09-21-19-51-58 — Chart jitter follow-up fix
- Market Sentiment charts were still jittering horizontally on navigation after the earlier fix: applying the synced price-scale width could still trigger the same chart to re-measure and re-report it, letting the shared width drift. Applying and measuring the width are now separate effects, so applying it never triggers a re-measure. (2026-09-21-19-51-58 · 55a5bc6)

## 2026-09-21-19-47-50 — Sidebar persistence and chart jitter fixes
- Fixed the left sidebar always reopening on refresh — it now reads the `sidebar_state` cookie on load instead of always defaulting to expanded. (2026-09-21-19-48-05 · e490f3f)
- Fixed Market Sentiment charts rapidly resizing horizontally — the shared price-scale-width sync no longer re-measures on every parent re-render, only when data actually changes. (2026-09-21-19-48-19 · 253cd49)

## 2026-09-21-12-40-25 — Desktop UI consistency pass
- Added shared desktop route, content-heading, and confirmation-action layout contracts. (2026-09-21-12-40-25 · 5131030)
- Aligned the portfolio overview and analysis routes to shared wide shells and consistent content states. (2026-09-21-12-44-20 · 977c475)
- Aligned chart and market-research routes with shared desktop shells and heading controls. (2026-09-21-12-47-07 · f606887)
- Unified operations and settings route shells, controls, and destructive triggers. (2026-09-21-12-50-21 · d78046b)
- Standardized dense table typography and spacing across portfolio pages and Kite. (2026-09-21-12-56-27 · dd3807d)
- Documented the desktop visual grammar and verified route-width constraints. (2026-09-21-12-58-07 · pending)

## 2026-09-20-17-58-57 — NAV History page load performance
- Scoped the NAV-history price/NAV queries to traded instruments and dates from the first trade onwards, and regrouped the price lookup by date. Cuts `GET /nav-history` from ~580ms to under 250ms with byte-identical output. (2026-09-20-17-58-57 · 282db07)
- Memoized the NAV History chart's derived data arrays so unrelated re-renders (typing in a form field, an SSE log line arriving) no longer tear down and rebuild the chart series. (2026-09-20-17-59-52 · 15441d9)
- The NAV History page now caches its series for 5 minutes between visits instead of refetching on every mount; the Kite price sync, OHLC fetch and OHLC upload all invalidate it so the chart still refreshes right after a sync. (2026-09-20-18-00-49 · 991f440)

## 2026-09-20-17-18-05 — Dead-code sweep and mobile-UI removal
- Deleted six unused shadcn primitives (`card`, `chart`, `dropdown-menu`, `pagination`, `scroll-area`, `sonner`) and the `next-themes` dependency that only `ui/sonner` pulled in. (2026-09-20-17-18-05 · e7caaac)
- Removed the mobile-only render paths: the Dashboard holdings accordion view, the Trades order cards, and the two "scroll horizontally" hints on Breakdown. The `useMediaQuery` and `useColorScheme` hooks went with them. (2026-09-20-17-18-05 · e7caaac)
- Collapsed `sm:`/`md:` responsive classes to their desktop values across Dashboard, Breakdown, CapitalGains, FundBreakdown, NavHistory and AppLayout. Desktop rendering is unchanged. (2026-09-20-17-18-05 · e7caaac)
- Hoisted the two duplicated `useDebouncedValue` copies into `hooks/useDebouncedValue.ts` and the two `InfoPopover` variants into `components/InfoPopover.tsx`. (2026-09-20-17-18-05 · e7caaac)
- Dropped the dead `--chart-1..5` theme tokens and the vestigial `mantine` CSS layer left over from the Mantine build. (2026-09-20-17-18-05 · e7caaac)

## 2026-09-20-17-07-12 — Larger text in the Allocation targets table
- The Allocation / Equity allocation targets table (Breakdown > Overview) now renders at 15px instead of 12px, 25% larger. (2026-09-20-17-07-12 · c2bca67)
- Dialed that back to 13.5px after a follow-up request to reduce it 10%. (2026-09-20-17-07-36 · 930458e)

## 2026-09-20-17-06-11 — Breakdown page padding and a targets-edit popup
- Portfolio Breakdown now has the same left/right page padding as Capital Gains and Fund Breakdown, across all three tabs. (2026-09-20-17-06-11 · b642eb8)
- The inline "New target" input column and its Save button are gone from both targets tables; an Edit targets button now opens a popup with the same inputs and its own Save button. (2026-09-20-17-06-11 · b642eb8)

## 2026-09-20-17-00-29 — Right-align the Type column
- The Type column header and its cells now right-align like every other non-Symbol column instead of sitting flush left. (2026-09-20-17-00-29 · cf82c24)

## 2026-09-20-16-59-01 — Holdings table column dividers and a wider Symbol column
- Vertical dividers now separate every column in the holdings table. Symbol widened to 300px to show longer instrument names; the other columns were given fixed, tighter widths to make room. (2026-09-20-16-59-01 · 45fe18b)

## 2026-09-20-16-57-09 — Day change gets the gain-chip treatment
- Day ₹ now shows a neutral number plus an arrow/% chip carrying the day's percentage change, matching how Gain ₹ works; the separate heat-tinted Day % column is gone, and `Day %` is dropped from the sort list. (2026-09-20-16-57-09 · 072ba8c)

## 2026-09-20-16-54-29 — Fix gain chip arrow disappearing on double-digit gains
- The chip's arrow icon could shrink to invisible when the gain percentage needed two digits before the decimal; the icon no longer shrinks and the pill is wide enough for three-digit percentages. (2026-09-20-16-54-29 · 18aa63e)

## 2026-09-20-16-52-48 — Gain chips align in a straight column
- Gain % chips in the holdings table now have a fixed width, so the pills line up vertically instead of shifting left or right based on how many digits the percentage has. (2026-09-20-16-52-48 · 39a04c6)

## 2026-09-20-16-50-44 — Holdings table section and totals rows made visually distinct
- Section headers now use the darker row-hover tone with bold uppercase text instead of a border alone; the totals row gets a light blue tint and a primary-coloured top border so both stand out clearly from the striped rows. (2026-09-20-16-50-44 · 602c3cd)

## 2026-09-20-16-49-27 — Holdings table section and totals borders
- Section group headers (Equity, Bonds, Mutual Funds, ...) and the totals row now carry a stronger border so they stand out from the striped rows around them. (2026-09-20-16-49-27 · c41ab86)

## 2026-09-20-16-48-14 — Holdings table row striping
- Holdings table rows now alternate a subtle background tint so row boundaries are easier to track across the wide table. (2026-09-20-16-48-14 · 76e975b)

## 2026-09-20-16-45-51 — Holdings table non-price font bump
- The holdings table's Symbol, Type, Qty, Day %, Day ₹, Gain ₹, XIRR and Updated columns now render 10% larger; Cost and Value keep their existing, larger size. (2026-09-20-16-45-51 · fdb3be9)

## 2026-09-20-16-42-55 — Holdings table density
- Avg, Prev Close and LTP moved out of the holdings table into an info popover; the new rightmost column shows just the date the LTP was last updated. (2026-09-20-16-42-55 · d5bedbb)
- Cost and Value now render 15% larger than the other numbers, and Gain % gave up its column for a green-up/red-down chip beside the gain amount. (2026-09-20-16-46-30 · 5a6be51)

## 2026-09-20-15-44-06 — Donut chart layout fix
- Fixed donut charts rendering at full column width with their legend pushed off screen, and started each donut at 12 o'clock going clockwise. (2026-09-20-15-44-06 · a5f7a50)
- Donut legends now stack under the chart when their card is narrow, so the Sector Allocation legend no longer spills over the sector table. (2026-09-20-15-45-57 · 8d36244)
- Widened the Sector Allocation card to 560px, narrowing the sector table beside it, so the donut and its legend fit side by side. (2026-09-20-15-46-38 · 8139c48)
- Donut legends now actually sit beside the chart once their card is wide enough, centred in their column; the sector legend is back on the right. (2026-09-20-15-48-07 · 5aac1cf)
- NAV History: the sync, fetch and upload sections below the charts now sit in a centred, narrower column instead of spanning the full page. (2026-09-20-15-50-06 · 7e94c9c)
- Capital Gains: the per-bucket tax estimate cards now centre themselves, so a short row sits in the middle instead of hugging the left edge. (2026-09-20-15-51-23 · 2838fd9)
- Market Sentiment: charts are one per row at every width, and each chart's name is centred above it in a larger font. (2026-09-20-15-52-51 · 5501d74)
- Market Sentiment: the period selector moved from the page header to the price chart's own control row, and that chart is now titled "Index Price and Trends". (2026-09-20-15-54-49 · 41d3fde)
- Market Sentiment: RSI and MACD now share a row on wide screens; every other chart stays one per row. (2026-09-20-15-55-47 · 343881d)
- Badges across the app use the Mantine build's light-variant palette again — saturated tints and deep text instead of the washed-out 10% overlays. (2026-09-20-15-58-31 · 0e6486e)
- The selected option in every segmented toggle (index, period, sector level, NAV source) is now blue with white text instead of a faint grey. (2026-09-20-16-00-21 · e15bf72)
- Capital Gains sits in from the window edges with its own horizontal padding. (2026-09-20-16-02-51 · c954c0e)
- Capital Gains' horizontal padding widened six-fold, to 48px on mobile and 192px on desktop. (2026-09-20-16-03-22 · 97b5f36)
- Fund Detail: a long fund name is now truncated inside the selector button instead of spilling out of it. (2026-09-20-16-04-37 · cba4d17)
- Fund Detail holdings table: new Industry column with NSE's macro → sector → industry → basic path, equity rows show "Equity" plus a Large/Mid/Small chip, and the header is bolder, larger and ruled off from the rows. (2026-09-20-16-08-56 · af30ad2)
- Fund Detail: the Industry column is blank for non-equity holdings instead of repeating a placeholder taxonomy. (2026-09-20-16-09-52 · a020191)
- Fund Detail holdings table: the Industry header spells out the Macro → Sector → Industry → Basic order, and the rows are 20% larger. (2026-09-20-16-11-32 · e40c586)
- Fund Detail holdings table: fonts trimmed 10% and alternating rows shaded. (2026-09-20-16-12-04 · f26a2f2)
- Fund Detail: the alternating row shading is now actually visible, with a matching darker hover. (2026-09-20-16-12-43 · 088dbaa)
- Fund Detail is inset horizontally to match Capital Gains. (2026-09-20-16-13-20 · cbba2b5)
- Page titles are twice the size on every route. (2026-09-20-16-13-55 · 86d62d9)
- Fund Detail holdings are grouped under Equity / Debt / Precious Metals / Cash headings, with empty groups omitted. (2026-09-20-16-15-17 · 807c745)
- Fund Detail group headings carry their % and value totals, and stand apart from the rows they head. (2026-09-20-16-16-11 · 54d49b8)
- Fund Detail: holdings rows are numbered within their group and the group name is centred over them. (2026-09-20-16-16-58 · 1cc2c38)
- Fund Detail: foreign equity holdings get an indigo "Foreign" chip matching their donut slice. (2026-09-20-16-17-34 · cb68e3c)
- Fund Detail: the catch-all holdings group is named "Others". (2026-09-20-16-19-15 · 97d152b)
- Fund Detail: REIT holdings moved out of Equity and into Others. (2026-09-20-16-20-16 · a9c04a8)

## 2026-09-18-23-50-57 — Tailwind CSS + shadcn/ui frontend rewrite
- Added the Tailwind v4 toolchain and `@/` path alias, with Mantine moved to its layered CSS build so both coexist during the migration. (2026-09-18-23-50-57 · a0ec1fb)
- Installed the shadcn/ui primitives and defined the flat white/bordered surface tokens; the colour scheme now follows the OS via a `dark` class. (2026-09-19-00-05-00 · 1fb334d)
- Rebuilt the app shell (navigation, top bar) on the shadcn sidebar block. (2026-09-19-00-10-00 · e5254d3)
- Rebuilt Section/PageHeader/MetricCard/EmptyState/MoneyText on Tailwind; Panel becomes a temporary compatibility shim. (2026-09-19-00-15-00 · a1c291a)
- Rebuilt ConfirmActionButton on Dialog and SsePanel on Section; added the notify() toast helper over sonner. (2026-09-19-00-20-00 · c3af86b)
- Rebuilt DataTable on plain Tailwind table markup, keeping its sort/section/heatmap contract unchanged. (2026-09-19-00-25-00 · 5bdbc3f)
- Rebuilt DonutChart on recharts; chart.js and react-chartjs-2 are gone. (2026-09-19-00-30-00 · a955deb)
- Dropped Mantine from the lightweight-charts wrapper markup. (2026-09-19-00-35-00 · 99680f8)
- Rebuilt Price Chart, Fund NAV Chart and Fund Detail on the shared layout grammar. (2026-09-19-00-40-00 · 22a98cf)
- Rebuilt Settings and Kite pages on Tailwind. (2026-09-19-00-45-00 · b7d07a2)
- Rebuilt the Import page on a two-column Tailwind grid. (2026-09-19-00-50-00 · 0b4a12f)
- Rebuilt the Trades page with a dense table, search/pagination and a mobile card list. (2026-09-19-00-55-00 · 7e286ed)
- Rebuilt the Policy Tracker on Section + Collapsible detail rows. (2026-09-19-01-00-00 · ddb8d6e)
- Rebuilt the NAV History page on Tailwind sections. (2026-09-19-01-05-00 · e76ecb5)
- Rebuilt the Capital Gains page on Tailwind. (2026-09-19-01-10-00 · 9ded8ea)
- Rebuilt the Dashboard summary cards and holdings table on Tailwind. (2026-09-19-01-15-00 · 913121e)
- Rebuilt Dashboard manual assets as four focused Sections; Dashboard.tsx is Mantine-free. (2026-09-19-01-20-00 · e0b887a)
- Rebuilt the Breakdown page shell and Overview tab on Tailwind. (2026-09-19-01-25-00 · f3dc2a4)
- Rebuilt the Breakdown Sector tab and classify panels on Tailwind. (2026-09-19-01-30-00 · 365bce0)
- Rebuilt the Breakdown Composition tab; Breakdown.tsx is Mantine-free. (2026-09-19-01-35-00 · 001e10f)
- Rebuilt the Market Sentiment header, summary and price chart on Tailwind. (2026-09-19-01-40-00 · c2b3703)
- Rebuilt the Market Sentiment oscillator, volatility and breadth panels on Tailwind. (2026-09-19-01-45-00 · 5fe2e6a)
- Rebuilt the Market Sentiment sector trends table; MarketSentiment.tsx is Mantine-free. (2026-09-19-01-50-00 · ed5fbea)

## 2026-09-18-23-37-05 — Neutral surfaces, blue navigation, system colour scheme

- Retuned the design tokens: every surface, border and text colour in both themes is now neutral grey, with the blue tinge confined to the left navigation (`--nav-bg`, `--nav-hover`, `--nav-active`) and the Mantine primary swapped from `portfolioTeal` to `portfolioBlue`.
- Replaced Mantine's grey NavLink hover, which was unreadable against the dark navigation panel, with a navigation-scoped blue hover.
- Moved the shell to `layout="alt"` so the navigation panel reaches the top of the page and the top bar spans only the content column; added an in-panel burger since the open mobile panel now covers the header.
- Cut the page gutters (`px` 32px → 10px) and dropped the 1600px content cap so tables use the full width.
- Removed the ambient green from the dashboard: positive heat fills are blue (losses stay red), fill intensity softened to 7–18%, and the metric card tone moved from a coloured top stripe onto the value text. Gain/loss figures stay green/red.
- The colour scheme now follows the operating system with no manual toggle; a pre-paint script in `index.html` sets the scheme attribute and a non-persisting colour scheme manager keeps `auto` from being overridden by a previously stored choice.

---

## 2026-09-18-22-25-37 — Professional portfolio tracker UI redesign

- Established the semantic light/dark design foundation and local system typography. (2026-09-18-22-38-36 · 3324d8f)
- Added reusable headers, panels, metric, empty, and confirmation action primitives. (2026-09-18-22-40-05 · 699ec06)
- Rebuilt navigation and deferred route code until each page is visited. (2026-09-18-22-45-37 · 3fe0cf9)
- Standardized shared table, currency, SSE, and heatmap presentation. (2026-09-18-22-48-39 · 06eee83)
- Improved responsive chart rendering and resolved shared chart lint issues. (2026-09-18-22-51-53 · fa2f72b)
- Redesigned the dashboard with responsive holdings, persisted sorting, and safer manual asset actions. (2026-09-18-22-57-51 · 36b5d8b)
- Redesigned allocation analysis with responsive panels, table scrolling, and lint-safe state handling. (2026-09-18-23-03-02 · 9b0ddab)
- Redesigned Market Sentiment surfaces for responsive chart and analysis presentation. (2026-09-18-23-05-28 · efd3544)
- Redesigned portfolio exploration routes with shared panels and selection empty states. (2026-09-18-23-08-24 · pending)
- Redesigned tax and policy views with shared decision surfaces. (2026-09-18-23-11-03 · pending)
- Redesigned trade and import workflows with safer operational actions. (2026-09-18-23-13-19 · pending)
- Redesigned Kite and Settings administration surfaces with shared confirmations. (2026-09-18-23-17-11 · pending)
- Documented the responsive frontend and completed final build/lint validation. (2026-09-18-23-20-00 · pending)

---

## 2026-09-18-18-37-35 — Dead-code audit: unreachable endpoints, dead metadata, duplicated logic

- **Unreachable endpoints removed**, each confirmed against every `fetch` call in `frontend/src`: `GET /api/v1/portfolio/summary` (48 lines that recomputed `/summary-cards`' LTP-resolution and totals verbatim), `POST /api/v1/portfolio/fetch-ohlc` (superseded by `/fetch-ohlc/stream`), and `GET /api/v1/usdinr` — the rate reaches the UI through the manual-assets summary, so the route and the `get_usdinr_info` it was the sole caller of are both gone. Every remaining route is now reachable from the frontend except the Kite OAuth browser redirect.
- **`market_sentiment._load_index_df` deleted** — a strict subset of `_load_ohlc_df` (close-only vs full OHLC), and all six call sites read nothing but `df['close']`. They call `_load_ohlc_df` directly now.
- **Dead metadata** — `BUCKET_META`'s `term`, `is_112a` and `indexed` keys were never read: `_STCG_KEYS`/`_LTCG_KEYS`/`_112A_KEYS` decide all of that, so the dict was a second source of truth free to drift. `THRESHOLDS["ltcg_exemption"]` was likewise unread (the ₹1.25L figure is written into the message string). Seven `_eval_*` policy triggers took a `states` argument they never touched.
- **`Holding.market_value`** — the `qty × last_price ?? total_cost` rule was inlined 11 times across `composition.py` and `allocation.py`; it is now one property on the model.
- **Duplicated queries collapsed** — `load_portfolio_holdings` (the same Holding×Instrument join written out 5 times), `_traded_equity_instruments` (twice in `kite_historical.py`), `_price_rows` and `_instrument_options` (twice each in `charts.py`), `_upsert_candles` (the `pg_insert(PriceHistory)` block written twice), and `_fetch_range` now carries an optional progress hook so `fetch_ohlc_for_ticker` no longer keeps its own copy of the windowed fetch loop. Error strings and progress messages are unchanged.
- **Other backend duplication** — `_refresh_ltp_and_xirr` (the shared tail of both price-sync streams), `_store_payload` in `usdinr.py`, `_comparison_row` for the three target-vs-actual row builders that each spelled out the same 13 keys, and `_adopt` for the ISIN backfill repeated three times in `instrument_registry.py`.
- **Frontend duplication** — `ClassifySelectPanel` behind the two ~75-line classify panels in `Breakdown.tsx`, `TargetsTableHead` for its two identical 11-line table heads, `InfoPopover` behind `ChartInfo`/`FlagChip`, `OscillatorChart` for the five oscillator panels that each repeated the same six chart props, `toJson` in `api/client.ts`, and one `invalidateTradesAndPortfolio` in place of three copies.
- Deleted the untracked build/cache junk — all `__pycache__` trees (several held `.pyc` files for modules removed long ago, e.g. `templating`, `get_current_portfolio_reports`), `.pytest_cache`, and six `.DS_Store` files. No tracked file was unused: every module has an importer, every `data/demo` JSON is referenced by `demo_seed.py`, and the Alembic chain is a single unbroken line.
- `README.md` — dropped `GET /` from the USDINR endpoint table and corrected the two `usdinr.py` tree comments. (2026-09-18-18-37-35 · f8f06ea)

---

## 2026-09-18-18-25-17 — Exclude derivative/futures legs from equity-only sector views
- `get_sector_composition` and `get_sector_stock_breakdown` now exclude `Derivatives - Leveraged` rows alongside `Equity - Arbitrage`, fixing a leak where a fund's futures/derivative leg (e.g. an unclassified-sector position with no real equity exposure) showed up as a stock holding in the Sector tab's `Unknown` bucket. (2026-09-18-18-25-17 · b5628c6)

---

## 2026-09-18-17-39-25 — Multi-level classification overrides and the Others bucket
- `equity_sector_override` now holds a manual fix at any of the four NSE levels instead of sector alone, and a new taxonomy parent map cascades a chosen value up its NSE hierarchy. (2026-09-18-17-39-25 · 0e345cc)
- `PATCH /sector-classify-batch` accepts `{name, level, value}` and cascades the save up the hierarchy; `GET /sector-list?level=` now offers NSE's full taxonomy at any of the four levels. (2026-09-18-17-41-01 · 005012f)
- Manual taxonomy overrides now apply at every level during ingest, are auto-pruned level by level once NSE resolves them, and reach directly held stocks (previously fund holdings only). (2026-09-18-17-43-35 · 7742324)
- The Sector tab's manual-classify panel now works on all four taxonomy levels (Macro/Sector/Industry/Basic), not sector alone, and dismissal is tracked per level. (2026-09-18-17-46-11 · 98197a5)
- The Basic Industry donut and table now club sub-1%-of-equity slices into a single grey `Others` bucket, which the table expands into per-industry rows and then into holdings; the other three levels are unaffected. (2026-09-18-17-47-38 · 1a323ae)

---

## 2026-09-18-15-49-24 — NSE industry classification
- Added `nse_industry_classification`, keyed by ISIN, and widened the sector columns on `amfi_market_cap` and `mf_scheme_breakdown` to hold all four NSE taxonomy levels; `mf_scheme_breakdown` now also carries each holding's own ISIN. (2026-09-18-15-49-24 · 79ea2ef)
- Added `app/services/nse_industry.py`, isolating every NSE HTTP detail: the equity-master ISIN→symbol index and the per-symbol four-level classification fetch. (2026-09-18-15-50-35 · e2392b7)
- `refresh_held_classifications` now collects every held ISIN, classifies the ones NSE hasn't told us about, and backfills all four taxonomy levels onto `amfi_market_cap` and `mf_scheme_breakdown` by ISIN. (2026-09-18-15-52-05 · 7627829)
- "Refresh disclosures" now runs the full chain end to end: AMFI market caps, OpenFin holdings, then NSE classification. Holding rows carry their own ISIN, sector data comes from NSE instead of the hand-downloaded `sector_master.csv` (now deleted), and matching is ISIN-only everywhere in this pipeline. (2026-09-18-16-08-41 · 072eebe)
- `sector-composition` and `sector-stock-breakdown` take a `?level=` parameter and group by macro sector, sector, industry or basic industry; direct-stock sector resolution now joins on ISIN instead of fuzzy company-name matching. (2026-09-18-16-13-55 · 9940ee7)
- The Breakdown page's Sector tab has a persisted Macro/Sector/Industry/Basic selector driving both the donut and the table, and the ingest result panel reports what NSE classified plus any held ISINs not on the NSE main board. (2026-09-18-17-16-55 · 07c7750)

---

## 2026-09-16 — Dead-code audit: unused files, orphaned endpoints, stale duplicates

- **Deleted files** — `app/schemas/capital_gains.py` (six models, never imported: the capital-gains router returns raw `JSONResponse`), `app/services/mf_breakdown.py` (a pure re-export shim over `mf_ingest`/`allocation`/`composition`; its two importers now import from those directly), `scripts/migrate_sqlite_to_pg.py` (one-time SQLite→PG migration, and its docstring still describes a `create_all` startup path that Alembic replaced), `run_local.sh` (an Ollama/qwen `claude --resume` helper unrelated to the app), and the Vite scaffold leftovers `frontend/src/index.css`, `frontend/src/App.css`, `frontend/src/assets/{react.svg,vite.svg,hero.png}`, `frontend/public/icons.svg`, `frontend/README.md` — none of which were imported or referenced anywhere.
- **Orphaned endpoints removed**, each reachable only through a React Query hook no page ever called: `GET /api/v1/mf-breakdown/stock-holdings`, `GET /direct-trades`, `GET /allocation-targets`, `GET /asset-class-targets` (the `POST` twins of the last two are still in use), `POST /api/v1/mf/fetch-nav-by-isin`, and `GET /api/v1/kite/config`. That also retired `get_stock_holdings_table` (85 lines, `allocation.py`), `get_direct_trade_breakdown` (117 lines, `composition.py`) and `fetch_nav_by_isin` (65 lines, `mfapi_nav.py`); the Breakdown page lost its Direct Trades tab a while back but the query behind it stayed.
- **`GET /api/v1/kite/auth/url` removed** — it recomputed `kite_client.login_url(...)`, which `GET /status` already returns as `login_url` and which nothing consumed. `Kite.tsx` now points the login button straight at `status.login_url` instead of `preventDefault`-ing and re-fetching the same string.
- **`Violation` corrected rather than deleted** — `app/schemas/trades.py` declared `{symbol, isin, kind, detail}` while `holdings_engine` emits `{instrument_id, tradingsymbol, isin, instrument_type, total_buy, total_sell, net}`, and `ImportResponse.violations` was typed `list[dict]`, so the model was never exercised. Given the real shape and wired into `ImportResponse`; `frontend/src/types/trades.ts` mirrors it and the Import page now renders the actual numbers — it had been printing `undefined: <isin> — undefined` for every violation.
- **`frontend` build unblocked** — `tsc -b` was failing on five unused locals plus `chart.unsubscribeCrosshairMove(sub)`, where `sub` held the `void` return of `subscribeCrosshairMove`. The crosshair callback is now a named `onCrosshairMove` handler passed to both subscribe and unsubscribe, so the cleanup actually detaches it.
- **Other dead code** — `PctText` and `gainColorRb` (frontend, no callers); `MfSyncResult`/`FetchNavResult` schemas and the `KiteConfig`, `StockHolding`, `DirectTradeBreakdown`, `FetchNavResult` TS types; `Settings.kite_api_key`/`kite_api_secret` (credentials live in the `kite_config` table) and their `.env.example` keys; `beautifulsoup4` and `@mantine/dates`, neither imported anywhere; ten unused imports across the backend. `allocation.py`'s three lazy `get_manual_assets_summary` imports (one of them unused) collapsed into one module-level import — there is no import cycle to dodge.
- `README.md` — dropped the removed endpoints from the API tables, fixed the `schemas/` and `services/` trees (both still listed files from the `mf_breakdown` split and a `fetch_nifty50_ohlc.py` that no longer exists), and added `usePrivacy.tsx`.

---

## 2026-09-15 — ETFs were being taxed at slab rate; capital gains tests realigned

- `app/services/capital_gains.py` — dropped the trailing `\b` from `_EQUITY_MF_RE`, `_GOLD_RE` and `_DEBT_MF_RE`. An ETF row carries its bare ticker as both `name` and `tradingsymbol`, and those tickers run words together (`NIFTYBEES`, `MIDCAPETF`, `GOLDBEES`), so a trailing word boundary meant *none* of the 14 ETFs matched any keyword: all of them fell through to `unknown_mf` → `debt_mf` → `debt_slab`, losing equity rates and the §112A ₹1.25L exemption. The `\b` on `_EQUITY_MF_RE` arrived with the keyword list in 5142b49 and also silently killed the `manufactur` keyword outright, which only exists as a prefix for "Manufacturing" — the tell that it was accidental. `NIFTYBEES`/`MIDCAPETF` now classify as equity and `GOLDBEES`/`GOLDCASE`/`SILVERIETF` as gold; all 28 MF names classify exactly as before.
- `tests/test_capital_gains.py` — 5142b49 rewrote `classify_lot` and renamed the buckets but never updated the tests, leaving 34 failures. Realigned them with the rules that commit intended: `debt_mf` and `bond` are slab-only at every holding period (the `bond_stcg_slab` / `bond_ltcg_10` / `bond_ltcg_125` buckets no longer exist), and the intl/gold/hybrid categories assert the `hybrid_*` buckets instead of the old `debt_*` ones. `TestSetoff` swapped its deleted `bond_ltcg_*` keys for `hybrid_ltcg_*` ones that are actually in `_LTCG_KEYS` — with the old keys the set-off silently skipped them. `TestDebtIndexation` became `TestHybridIndexation`, exercising indexation through `gold_mf` (same CII arithmetic) since `debt_mf` no longer reaches that path, plus a companion test that a `debt_slab` lot leaves cost untouched. Added regression tests for bare-ticker ETF classification and for thematic equity funds not falling through to `unknown_mf`.

**Known, unfixed:** `JUNIORBEES`, `AUTOBEES`, `SMALL250`, `SML100CASE` and `ICICIB22` (domestic equity) and `MON100` (should be `intl_etf`) still classify as `debt_mf` — their tickers contain no keyword at all, so they need new keywords rather than a boundary fix. Separately, the slab-only treatment of `debt_mf`/`bond` is broader than the statute: §50AA applies to Specified MF units *acquired on or after 1 Apr 2023* and does not cover plain listed bonds, which do get LTCG after 12 months.

---

## 2026-09-15 — Per-fund sector donut on the Fund Breakdown page

- `app/services/composition.py` — `get_scheme_breakdown` now also returns `sector_summary`, grouping a fund's equity holdings by SEBI sector (via the new pure `_summarize_sectors` helper) and merging debt, cash, commodities, arbitrage and derivative rows into a single `Non-Equity` bucket that always sorts last, regardless of size.
- `frontend/src/pages/FundBreakdown.tsx` — now renders two donuts side by side in a `SimpleGrid`: the existing market-cap/asset-class donut and a new sector donut using the same `colorMode="sector"` palette as the portfolio Sector tab.
- `frontend/src/lib/colors.ts` — `sectorColor()` pins the `Non-Equity` label to a light grey (`#bdbdbd`), distinct from the darker grey already used for `Unknown`.

---

## 2026-09-04 — Unit-NAV base date, OpenFin freshness diagnosis, Fund Breakdown staleness display

- `app/services/nav_history.py` — `unit_nav` in `compute_nav_series` now compounds from a base date of 2022-11-05 (`UNIT_NAV_BASE_DATE`) instead of the first trade date (2022-02-04); the first nine months were a handful of isolated trades and compounded noise off a near-zero base. `unit_nav` is `null` before the base date so the chart line starts there instead of drawing a flat 100 stub. Guarded with `max(UNIT_NAV_BASE_DATE, start)` so a portfolio that begins after the base date is unaffected. `value`/`invested` still start at the first trade.
- `frontend/src/types/portfolio.ts` / `frontend/src/pages/NavHistory.tsx` — `NavPoint.unit_nav` is `number | null`; the unit-NAV chart's data filters out nulls before handing points to `LwChart` (a raw `null` value throws inside `lightweight-charts`); caption now states the base date.
- Diagnosed the OpenFin sync reporting `already_current` for August 2026: verified live against `openfin.pocketedge.in` that the August monthly disclosure genuinely doesn't exist yet for any held fund (only 4 AMCs — none of them holding funds we own — have filed against SEBI's 10th-of-next-month deadline). Not a bug; nothing changed in classification or staleness logic.
- `app/services/mf_ingest.py` — `ingest_from_openfin` now also fetches `/filings` and reports the server's newest filing date + portfolio count alongside `already_current`, both in the SSE progress log and the result JSON, so "nothing to update" states *why* instead of looking silently stuck. Persisted as a `last_checked_at` / `server_latest_filing` row in `app_config` (key `mf_breakdown_last_check`) on every ingest run, including the early-return path — which previously never called `db.commit()` at all.
- `app/services/composition.py` — `get_scheme_breakdown` now returns `as_of`, `fetched_at`, `last_checked_at`, `server_latest_filing`, `server_latest_portfolio_count` alongside `holdings`/`category_summary`.
- `frontend/src/pages/FundBreakdown.tsx` — renders the freshness line (`Portfolio as of … · fetched … · last checked …`) plus an orange line when the server has a newer filing this fund hasn't received yet. New `shortDate`/`shortDateTime` formatters added to `frontend/src/lib/format.ts`.

---

## 2026-08-29 — Rebalance plan now sells over-target buckets instead of add-only

The Rebalance calculator only ever added cash to under-allocated buckets and left over-allocated ones alone ("over-allocated — no action"), so a real rebalance often needed a separate manual sell step and, in anchored mode, silently assumed you'd inject however much fresh cash was needed to grow Equity-Foreign up to its target — sometimes lakhs, with zero sells suggested.

- `app/services/allocation.py` — replaced `_zero_drift_plan` (cash-injection-only, clamped at 0, computed a "minimum cash to zero drift") with `_full_rebalance_plan`: every bucket's `invest` is `target_value - current_value`, so it comes out negative (sell) for over-target buckets and positive (buy) for under-target ones. Every bucket lands exactly on target with zero new cash by default — one trade per off-target bucket, the minimum possible. An optional `cash_amount` still adds fresh money on top, split by target weight.
- Anchored mode's foreign/domestic split is now solved as a single closed pool (domestic + foreign together) instead of foreign being bolted on afterwards assuming unlimited fresh cash — algebraically this reduces to the same `anchor_ratio` (foreign's share of Large Cap) as before, just funded by selling other equity categories rather than requiring new cash.
- Removed `cash_to_zero_drift`/`cash_applied`/`binding_note` (and the asset-class equivalents) from the API response; added `cash_amount`, `total_buy`, `total_sell` instead.
- `frontend/src/pages/Breakdown.tsx` — `RebalanceControls` now shows total buy/sell instead of a "cash to zero drift" shortcut button; `RebalanceRows` shows a Buy/Sell chip per bucket instead of dimming over-allocated rows as "no action".
- `frontend/src/types/mfBreakdown.ts` — `RebalancePlan` fields updated to match.

---

## 2026-08-29 — Market Sentiment charts default to full history

- `frontend/src/pages/MarketSentiment.tsx` — range selector default `'1Y'` → `'All'`.
- `frontend/src/components/LwChart.tsx` — lightweight-charts doesn't auto-fit its view on `setData`; without an explicit `fitContent()` call it silently showed only the trailing ~150-200 bars regardless of how much data was actually loaded, even with the full 2015-2026 dataset in hand and "All" selected. Now calls `timeScale().fitContent()` after every data update — fixes the price chart, overlays, and every oscillator/volatility chart on the page.

---

## 2026-08-29 — Chart height persists per page, not per symbol

- `frontend/src/pages/PriceChart.tsx`, `frontend/src/pages/NavChart.tsx` — `persistKey` no longer interpolates the selected instrument's id, so a manually-dragged chart height is shared across every symbol viewed on that page instead of being remembered separately per symbol (old per-symbol `localStorage` entries are simply orphaned, not migrated).

---

## 2026-08-29 — Darker chart grid lines

- `frontend/src/components/LwChart.tsx` — grid line color `#e5e7eb` → `#b0b6bf` (shared by every lightweight-charts instance in the app).

---

## 2026-08-29 — Capital gains: debt/bonds never get LTCG, hybrid MFs get their own bucket

Fixed the tax logic to match actual rules: genuine debt instruments (debt funds, bonds) have no LTCG concession at all under §50AA — every rupee is taxed at slab rate, regardless of holding period. That had leaked through for pre-Apr-2023 debt-fund purchases and for bonds.

- `app/services/capital_gains.py` — `debt_mf` and `bond` asset categories now always classify to `debt_slab`; removed the LTCG branches (`debt_ltcg_20_indexed`/`debt_ltcg_125` on the debt-fund side, `bond_stcg_slab`/`bond_ltcg_10`/`bond_ltcg_125` on the bond side) that previously gave them 20%-indexed or 12.5% flat LTCG treatment for pre-2023 purchases/listed bonds.
- Renamed the surviving 24-month/no-indexation LTCG bucket (`intl_fund`, `gold_mf`, and their listed-ETF equivalents) from `debt_slab`/`debt_ltcg_20_indexed`/`debt_ltcg_125` to `hybrid_stcg_slab`/`hybrid_ltcg_20_indexed`/`hybrid_ltcg_125`, labeled "Hybrid/Specified MF" — this is the actual Hybrid & Specified Mutual Fund (35–65% equity) tax treatment: STCG below 24 months at slab, LTCG at a flat 12.5% with no indexation and no ₹1.25L exemption.
- Fixed the equity-fund name classifier (`_EQUITY_MF_RE`) to recognise sectoral/thematic fund names (infrastructure, pharma/healthcare, technology, natural resources, opportunities, quant, value, contra, etc.) that were previously falling through to `unknown_mf` and silently being taxed at slab — this had zero visible signal in the UI since unclassified funds looked identical to genuine debt funds.
- Added a `hybrid_mf` category (`_HYBRID_MF_RE`, matches "multi asset") for funds like multi-asset-allocation funds that are SEBI-categorized as Hybrid, routed into the same 24-month bucket as `intl_fund`/`gold_mf`.
- `frontend/src/pages/CapitalGains.tsx` — added an `AssetCategoryBadge` (Equity / Debt-Non-Equity / Hybrid) next to each symbol in the per-symbol breakdown table, driven by `asset_category`; updated `LT_BUCKETS` for the renamed/removed buckets.

---

## 2026-08-29 — Breadth ratio chart: large-cap leg is now Nifty 100

- `app/services/kite_historical.py` — added `NIFTY 100` to `INDEX_INSTRUMENTS`. Backfilled from Kite: 2,888 rows from 2015-01-01, complete OHLC.
- `app/services/market_sentiment.py` — the Mid/Small vs Large ratio chart now divides by Nifty 100 (the full large-cap universe: Nifty 50 + Next 50) instead of Nifty 50 (its top half only). Falls back to Nifty 50 where Nifty 100 isn't synced yet (demo mode, fresh install), and reports which was used via a new `ratios.benchmark` field so the chart labels itself honestly.
- Breadth Regime, Relative Strength, and segment drawdowns deliberately keep Nifty 50 — there it is one rung of a size ladder (50 → Next 50 → Mid 150 → Small 250) that Nifty 100 would overlap.
- Response keys `ratios.mid150_nifty50`/`small250_nifty50` → `ratios.mid150`/`small250` (denominator is no longer baked into the key name), plus `ratios.benchmark`.
- `frontend/src/types/marketSentiment.ts`, `frontend/src/pages/MarketSentiment.tsx` — chart title, both series labels, and the explanation text are driven by the reported benchmark.

---

## 2026-08-28 — Unify trend scoring across the summary card and sector table

The summary card and the sector-trends table scored the same index with different indicators, so they could disagree about Nifty 50 / Nifty 500. Both now use one shared model.

- `app/services/market_sentiment.py` — replaced `_short_trend`/`_mid_trend`/`_long_trend` (summary, returned bare strings) and `_sector_short`/`_sector_mid`/`_sector_long` (sector table) with a single `_trend_short`/`_trend_mid`/`_trend_long`, each returning `{label, signals, fading}`. Every horizon now asks the same three questions — MA position, trend direction, fixed-window return — windowed to its timescale (20/50/200-day MA; MACD / ±DI / SMA200 slope; 1M/3M/1Y return).
- Dropped redundant signals: **RSI > 50** (agrees with Close > EMA20 ~96% of the time — binarising at 50 discards what makes RSI useful; it remains as the oscillator chart and a raw value) and **SMA100** (agrees with the 3-month return ~92%). Dropped the **golden cross** from the long-term score — it latches the last 50/200 crossover and can be months stale; it stays as its own badge.
- Labels unified to `Bullish` / `Mostly Bullish` / `Mostly Bearish` / `Bearish` at every horizon (previously the same score read as "Leaning Bearish", "Mixed", or "Uptrend Bias" depending on the column).
- New `fading` flag ("losing steam"): set when the score is 2 and the direction signal is the one failing — i.e. price is up and has risen, but the trend has stopped strengthening. This is 97% of long-horizon 2-of-3 days, so it was worth surfacing rather than leaving behind a generic label. Rendered as a `↘` on the badge.
- `get_sector_trends` now loads OHLC (`_load_ohlc_df`) rather than close-only, since ±DI needs high/low. Verified all 20 index instruments have complete OHLC; endpoint still responds in ~0.5s.
- `frontend/src/types/marketSentiment.ts` — new shared `TrendCell` (`{label, signals, fading}`); replaces `SectorTrendHorizon` and the summary horizons' `trend: string`.
- `frontend/src/pages/MarketSentiment.tsx` — `TrendChip` gains the `↘` marker, an explanatory line, and an optional `info` block; the summary card now uses it instead of `FlagChip`, so it gains the click-for-signals popover the sector table already had. `trendColor` rewritten as a four-step gradient over the new labels. Trend explanations rewritten in plain language.

---

## 2026-08-28 — Market Sentiment: Nifty 50 / Nifty 500 toggle

- `app/services/market_sentiment.py` — generalised `_load_nifty_df` → `_load_ohlc_df(db, tradingsymbol)`; `get_sentiment_summary`/`get_sentiment_series` take a `symbol` param (default `"NIFTY 50"`); added `SENTIMENT_INDICES` allowlist (`nifty50`/`nifty500`)
- `app/routers/market_sentiment.py` — `/summary` and `/series` accept an `index` query param, resolved through the allowlist (400 on unknown value); `/breadth`, `/sector-trends`, `/refresh-indices` unchanged
- `frontend/src/types/marketSentiment.ts` — new `SentimentIndex` union type
- `frontend/src/api/marketSentiment.ts` — `sentimentKeys.summary`/`.series` now take the index as part of the cache key; `useRefreshIndicesMutation` invalidates by key-prefix so both indices refresh together
- `frontend/src/pages/MarketSentiment.tsx` — `SegmentedControl` toggle (persisted via `usePersistentState`) next to the Refresh button; title, no-data alert, and all summary/flags/chart/oscillator/volatility panels follow the selected index. Market Breadth and Sector Trends stay Nifty-50-based by design (see plan for rationale).

---

## 2026-08-25 — Classify OpenFin holdings by ISIN directly, not just by name

- `app/services/mf_ingest.py` (`_AmfiLookups.classify_equity`/`resolve_sector`) — each OpenFin holding carries its own ISIN, but classification only reached AMFI's market-cap/sector data indirectly, through a name→ISIN resolution chain keyed by AMFI's own name wording — so it missed whenever the two disclosures spelled a company differently (e.g. "The Jammu & Kashmir Bank Ltd." vs "...Limited"). Now tries `isin_to_mcap`/`isin_to_sector` directly against the holding's own ISIN first.
- Verified: unmatched-equities count dropped from 16 to 11 on a full re-ingest (EID Parry, Jindal Steel & Power, both Jammu & Kashmir Bank spellings, Ecos India Mobility now resolve via direct ISIN match); MCX's sector went from "Unknown" to "Financial Services" for the same reason. Remaining unmatched names appear to be genuinely absent from AMFI's own classification file (small/micro-caps), not a resolution bug.

---

## 2026-08-25 — Fix duplicate stock rows from inconsistent disclosure naming

- `app/services/allocation.py` (`get_stock_holdings_table`), `app/services/composition.py` (`get_sector_stock_breakdown`) — these grouped fund holdings by the raw `MfSchemeBreakdown.name` string, so the same company disclosed with different wording across funds ("Ltd." vs "Limited") showed up as separate rows. Now grouped by `normalize_company_name()`, with AMFI's canonical `company_name` preferred as the display name.
- Verified: Multi Commodity Exchange of India previously appeared as separate rows (one per spelling variant); now merges into a single row with combined value.

---

## 2026-08-25 — MF breakdown: fix has_holdings flakiness; confirm per-scheme replace

- `app/services/mf_ingest.py` — fixed a bug where OpenFin's catalog response inconsistently omits the `has_holdings` field (present in one fetch, absent in the next); treating a missing key as `False` caused every held fund to be wrongly reported as "not found in OpenFin". Now defaults to `True` when the key is absent.
- The catalog-based staleness check (only re-fetch schemes with a newer `latest_as_of`) is unchanged and stays. Confirmed a stale scheme's local rows are fully deleted and reinserted from the fresh disclosure (`delete().where(scheme_isin == isin)` then insert) rather than merged row-by-row — this was already correct, not an upsert.
- One-time cleanup: cleared `mf_scheme_breakdown` to purge rows from before the CD-mislabeling fix in the previous entry, since those schemes' `as_of` hadn't changed and the staleness check would otherwise have kept skipping them.

---

## 2026-08-25 — OpenFin portfolio disclosure sync

- `app/services/mf_ingest.py` — replaced `ingest_scheme_csvs()` (manual CSVs in `data/mf_portfolio_breakdown/`) with `ingest_from_openfin()`: fetches the OpenFin catalog, compares `latest_as_of` against locally stored `as_of` per scheme, and only re-fetches funds with a newer disclosure. Classification is now per-holding (driven by the API's `holding_type`/`section`) instead of per-fund/per-CSV-row.
- Arbitrage funds: equity + offsetting short-futures legs matched by ISIN (summed across contract expiries) — matched notional → `Equity - Arbitrage`, leftover → extra `Equity` or a new `Derivatives - Leveraged` category (negative market value for a naked short).
- Worked around an OpenFin data quirk: money-market CDs are mislabeled `holding_type: "equity"` — detected via a populated `instrument_yield` (never set on real equity) and reclassified as `Debt`.
- `app/models/mf_breakdown.py` + migration `58d3324ee86b` — `MfSchemeBreakdown` gains `as_of` (disclosure date) and `market_value` (INR); `holdings_pct` precision widened to `Numeric(14,8)`; dropped the `(scheme_isin, name, holding_type)` unique constraint since the API can return duplicate name+type rows (e.g. two Cash lines).
- `app/services/allocation.py`, `app/services/composition.py` — added `Derivatives - Leveraged` to the category display-order lists.
- `app/routers/mf_breakdown.py` — SSE endpoint calls `ingest_from_openfin`; response now includes `already_current`/`schemes_skipped`.
- `frontend/src/pages/Breakdown.tsx` — button renamed "Ingest portfolios" → "Refresh disclosures"; result panel shows "All schemes are up to date" when nothing was stale, and reports skipped-vs-updated scheme counts; "Missing CSVs" messaging → "Not found in OpenFin".
- Verified end-to-end against the live OpenFin API for all 12 currently-held funds (arbitrage, commodity ETFs, plain equity/debt funds) — category totals reconcile to ~100% per scheme.

---

## 2026-08-21 — NAV source switch: mfapi.in ↔ finapi fallback

- `app/services/mfapi_nav.py` — new `fetch_history_finapi()` (finapi.upvaly.com, ISIN-first with scheme-code fallback); `_sync_one`/`sync_nav_history` take a `source` param; finapi sync runs sequential (semaphore=1) to stay within its 30 req/min free-tier limit
- `app/routers/mf.py` — `/sync-nav-history` accepts a `source` query param (`mfapi` default)
- `frontend/src/api/mf.ts` — `useSyncNavHistoryMutation` passes `source` through
- `frontend/src/pages/NavHistory.tsx` — `SegmentedControl` toggle (mfapi.in / FinAPI), persisted via `usePersistentState('navSource', ...)`

---

## 2026-08-06 — Trades page: group by order, expand to see individual fills

- `app/models/trade.py` — new indexed `order_id` column
- migration `330edc09963d` — adds `trades.order_id`; backfilled existing rows by matching against the original Kite tradebook CSVs in `data/trades_data/`
- `app/services/csv_importer.py` — captures `Order ID`/`order_id` from Kite legacy, current, and generic CSV formats; fixed a latent bug where optional generic-CSV columns (e.g. `isin`, `notes`) raised `KeyError` instead of falling back when absent
- `app/services/trades.py` (new) — groups trades by `order_id` and paginates over the groups (trade volume is small enough that grouping in Python is simpler than a grouped SQL query)
- `app/schemas/trades.py`, `app/routers/trades.py` — `list_trades` now returns one `TradeOrderRow` per order (with summed quantity/amount and a volume-weighted price) carrying a nested `trades` list; a large multi-fill order (e.g. a big sell sliced into dozens of exchange fills) used to show as dozens of separate rows
- `frontend/src/pages/Trades.tsx` — one row per order; orders with more than one fill show a trade count and expand on click to reveal the individual fills
- `frontend/src/types/trades.ts` — added `TradeOrderRow`, updated `TradeRow`/`TradesListResponse` to match

---

## 2026-08-05 — Privacy mode: fix Capital Gains leak, mask quantity/foreign-equity, unmask market-data charts

- `frontend/src/pages/CapitalGains.tsx` — bucket cards, opening-position/lot detail rows, per-symbol STCG/LTCG/total, attention items, and the intraday footnote all rendered raw `inr()` regardless of privacy mode; now mask behind `₹•••` like the rest of the app when `usePrivacy().privacyMode` is on
- `frontend/src/pages/Dashboard.tsx` — holdings table `NumQty` now masks quantity in privacy mode (avg price / prev close / LTP stay visible — a bare per-unit price doesn't reveal position size, but qty × price does); Foreign Equity summary card and per-row table (invested/current/change $) now mask in privacy mode, change % stays visible
- `frontend/src/components/LwChart.tsx` — new `maskInPrivacy` prop (default `true`, preserves masking on `NavHistory`'s portfolio value/invested chart)
- `frontend/src/pages/PriceChart.tsx`, `NavChart.tsx`, `MarketSentiment.tsx` — pass `maskInPrivacy={false}`, since these charts show public market/instrument prices, not the user's holding value

---

## 2026-08-01 — Dashboard holdings table: independent heatmap gradients

- `app/services/holdings_engine.py` — computes `day_chg_pct_min`/`max` from actual data via `_range()`, same as every other heatmap column
- `app/schemas/portfolio.py` — `day_chg_pct_min`, `day_chg_pct_max` on `DirectHoldingsResponse`
- `frontend/src/types/portfolio.ts` — mirrored fields
- `frontend/src/pages/Dashboard.tsx` — Day % heatmap now uses the data-driven range instead of a hardcoded ±5% scale, so its gradient no longer looks tied to the Total gain % column's very different range

---

## 2026-08-01 — Rebalance calculator: explain the driving bucket

- `app/services/allocation.py` — `_zero_drift_plan` now identifies the "binding" bucket (the one whose `value/target%` ratio sets `cash_to_zero_drift`) and returns a `binding_note` explaining it; a modest overweight in a low-target-% bucket (e.g. Small Cap 2.6pp over a 7.8% target) can otherwise inflate the headline cash figure with no visible explanation, since diluting a small-target bucket back down requires growing the whole pool. Anchored mode's `get_rebalance_plan` picks whichever of domestic-dilution or foreign-catch-up is the larger driver for its note; asset-class plan gets its own `asset_class_binding_note`
- `frontend/src/types/mfBreakdown.ts` — `binding_note`, `asset_class_binding_note` on `RebalancePlan`
- `frontend/src/pages/Breakdown.tsx` — `RebalanceControls` shows the binding note under the cash input on both the asset-class and category rebalance tables

---

## 2026-08-01 — Rebalance calculator

- `app/services/allocation.py` — `_zero_drift_plan` (core cash-injection formula) and `get_rebalance_plan(db, mode, cash_amount)`: computes how much to invest per category/asset-class to bring every allocation drift to 0%, clamped so over-allocated buckets get 0; supports a custom cash amount (proportional distribution below the zero-drift amount, pro-rata excess distribution above it); anchored mode layers domestic-pool rebalance with a foreign-equity top-up derived from the post-rebalance Large Cap anchor value; adds a `conflict_note` when the asset-class plan calls for Debt/PM that an equity-only plan can't fix
- `app/routers/mf_breakdown.py` — `GET /rebalance-plan?mode=&cash=`
- `app/services/mf_breakdown.py` — re-exports `get_rebalance_plan`
- `frontend/src/types/mfBreakdown.ts` — `RebalanceBucket`, `RebalancePlan`
- `frontend/src/api/mfBreakdown.ts` — `useRebalancePlan(mode, cash?)`
- `frontend/src/pages/Breakdown.tsx` — "Shortfall / Surplus" vs "Rebalance" toggle (shared, persisted) on the asset-class targets table and the category targets table; rebalance view swaps in an Invest/New %/Remaining drift table, a debounced custom cash input, and a "zero all drifts" shortcut

---

## 2026-07-28 — Fix session

- `frontend/src/pages/Breakdown.tsx` — Asset Allocation donut: merged Equity - Foreign into Equity, merged Equity - Arbitrage into Debt, split Emergency Fund out of Debt as its own segment; Category Breakdown donut: Emergency Fund carved out of Debt and shown as a separate segment; both charts use `excluded.emergency_fund` from `useAssetClassComparison`
- `frontend/src/lib/colors.ts` — added Emergency Fund color #DEA9D5
- `frontend/src/pages/Breakdown.tsx` — Asset Allocation donut order: Equity, Debt, Precious Metals, Emergency Fund, Cash, Real Estate Trust, Others; Category Breakdown donut order: Large, Mid, Small, Foreign, Debt, Equity Arbitrage, Gold, Silver, Emergency Fund, Cash, Real Estate Trust, Others
- `frontend/src/pages/Breakdown.tsx` — fixed Others bucket inflating by 21L: added Unclassified Equity to CAT_ORDER, fixed fallback index bug (was using filtered-array index against original chart.values)

---

## 2026-07-28 — Free float allocation overhaul

- `alembic/versions/f6a1b2c3d4e5_allocation_target_mode.py` (new) — migration adds `alloc_mode` column to `allocation_targets`, changes unique constraint to `(category, alloc_mode)`, seeds free_float defaults (Large 26%, Mid 18.2%, Small 7.8%, Foreign 13%, Debt 25%, PM 10%)
- `app/models/allocation_target.py` — added `alloc_mode` field; unique constraint now covers `(category, alloc_mode)`; renamed from `mode` to avoid PostgreSQL reserved-word conflict
- `app/services/allocation.py` — `DEFAULT_TARGETS` split into anchored/free_float dicts; `get_allocation_targets` and `save_allocation_targets` accept `mode`; free_float comparison uses `investable_total` (pool) as denominator and returns Debt + Precious Metals rows in fixed order; fixed `get_asset_class_comparison` to filter `AllocationTarget` by `alloc_mode='anchored'` to avoid MultipleResultsFound after seeding
- `app/routers/mf_breakdown.py` — `/allocation-targets` GET/POST now accept `mode` param
- `frontend/src/types/mfBreakdown.ts` — added optional `pool` field to `AllocationComparison`
- `frontend/src/api/mfBreakdown.ts` — `useSaveAllocationTargetsMutation` now takes `{ targets, mode }` and posts `mode` in form
- `frontend/src/pages/Breakdown.tsx` — free float mode shows single unified table (Large, Mid, Small, Foreign, Debt, PM all as % of pool); hides separate `AssetClassTargetsSection`; mode toggle clears local target edits

---

## 2026-07-25 — Fix session

- `frontend/src/pages/MarketSentiment.tsx` — Momentum column width increased from 220→260px; Volatility (implied) column reduced from 260→220px to prevent long-term row momentum text wrapping

---

## 2026-07-25 — Fix session

- `frontend/src/components/LwChart.tsx` — added `priceScaleWidth` prop (sets `rightPriceScale.minimumWidth`) and `onPriceScaleWidth` callback (measures actual rendered right price scale `<td>` width via DOM after each data load)
- `frontend/src/pages/MarketSentiment.tsx` — all 7 charts report their natural price scale width; parent tracks the max and feeds it back as `priceScaleWidth`, forcing all scales to the same width so x-axes align exactly

---

## 2026-07-24 21:00 — Sector trends table polish

- `frontend/src/pages/MarketSentiment.tsx` — Nifty Bank, Midcap 150, Smallcap 250 pinned below benchmarks in that order; remaining sectors follow
- `frontend/src/pages/MarketSentiment.tsx` — black 2px dividers separate the three column groups (Trends | CAGR | Excess CAGR vs benchmark) across header and all body rows
- `frontend/src/pages/MarketSentiment.tsx` — comparison column group header renamed to "Excess CAGR vs … (pp)" for clarity

---

## 2026-07-24 20:30 — Sector trends table polish

- `frontend/src/pages/MarketSentiment.tsx` — Nifty Bank, Midcap 150, Smallcap 250 pinned below benchmarks in that order; remaining sectors follow sorted below
- `frontend/src/pages/MarketSentiment.tsx` — column group header renamed from "Excess vs … (pp)" to "Excess CAGR vs … (pp)" for clarity

---

## 2026-07-24 20:00 — Sector trends table: dual performance columns

- `frontend/src/pages/MarketSentiment.tsx` — table now shows 6 performance columns: CAGR 2Y/5Y/10Y (always) + Excess vs benchmark 2Y/5Y/10Y (always); selector switches the benchmark between Nifty 50 and Nifty 500 instead of toggling between CAGR and comparison modes; sort keys updated to distinguish the two column groups; heatmap computed separately per group

---

## 2026-07-24 19:30 — Trend chip popovers

- `app/services/market_sentiment.py` — `_sector_short/mid/long` now return `{label, signals}` dicts instead of bare strings; `signals` carries per-condition booleans (e.g. `ema20`, `rsi50`, `sma200_slope`)
- `frontend/src/types/marketSentiment.ts` — added `SectorTrendHorizon` interface; updated `SectorTrendRow.trend` to use it instead of plain strings
- `frontend/src/pages/MarketSentiment.tsx` — added `SIGNAL_LABELS` map and `TrendChip` component; clicking a Short/Mid/Long badge opens a Mantine `Popover` showing each signal with ✓/✗ pass/fail

---

## 2026-07-24 18:00 — Sector Indices Trends

- `app/services/kite_historical.py` — added 15 sectoral indices (Auto, Bank, Fin Services, FMCG, Healthcare, IT, Media, Metal, Pharma, Pvt Bank, PSU Bank, Realty, Consumer Durables, Oil & Gas) and NIFTY 500 to `INDEX_INSTRUMENTS`
- `app/services/market_sentiment.py` — added `SECTOR_INDICES`, `BENCHMARKS`, close-only `_sector_short/mid/long` trend scorers, `_cagr` helper, and `get_sector_trends` service function
- `app/routers/market_sentiment.py` — added `GET /api/v1/market-sentiment/sector-trends`
- `frontend/src/types/marketSentiment.ts` — added `SectorTrendPerf`, `SectorTrendRow`, `SectorTrends`
- `frontend/src/api/marketSentiment.ts` — added `sentimentKeys.sectorTrends`, `useSectorTrends()`; Refresh invalidates sector-trends cache
- `frontend/src/pages/MarketSentiment.tsx` — added `SectorTrendsTable`: mode toggle (CAGR / vs Nifty 50 / vs Nifty 500), sortable horizon columns, per-column heatmap, benchmark rows pinned at top, trend badges, info popover; wired below Volatility section
- `app/demo_seed.py` — added NIFTY 500 + Bank, IT, Pharma, Auto, FMCG to `_INDICES`
- `data/demo/ohlc/` — generated synthetic OHLC for NIFTY500, NIFTYBANK, NIFTYIT, NIFTYPHARMA, NIFTYAUTO, NIFTYFMCG

---

## 2026-07-24 17:30 — Fix session

- `app/services/capital_gains.py` — added `intl_fund`, `gold_etf`, `gold_mf` asset categories with correct post-Budget 2024 tax rules: international MFs and gold MFs (FoF/unlisted) use 24m LTCG threshold at 12.5% with no §112A exemption; gold ETFs (listed) use 12m LTCG threshold at 12.5%; all three fall back to pre-Budget 2024 §50AA / indexed debt rules when sold before 23 Jul 2024
- `app/services/capital_gains.py` — added `_GOLD_RE` regex (gold/silver/commodity/precious metal); `_classify_mf_orientation` now returns `"gold"` for gold/silver instruments; gold check runs before international check so "DSP World Gold Fund" is correctly identified as gold not international
- `app/services/capital_gains.py` — ETF classification now passes `"gold_etf"` and `"intl_fund"` through instead of collapsing all non-equity ETFs to `"debt_mf"`; MF classification converts orientation `"gold"` → `"gold_mf"`
- `tests/test_capital_gains.py` — added 17 new tests covering intl_fund / gold_etf / gold_mf classify_lot branches and gold/international orientation detection; 67 tests total, all passing
- `frontend/src/pages/CapitalGains.tsx` — bucket card label font size increased by 10% (`calc(var(--mantine-font-size-xs) * 1.1)`); color changed from dimmed to default (black)
- `app/services/capital_gains.py` — renamed `debt_ltcg_125` label from "Debt LTCG (12.5%)" to "Debt/Non-Equity LTCG (12.5%)"
- `frontend/src/pages/CapitalGains.tsx` — added persistent slab rate input (NumberInput, 0–42%, default 30%, saved to localStorage via `usePersistentState`); slab-rate bucket cards now show "Est. tax @ X%: ₹Y" instead of a generic "Slab rate" badge when a rate is set; totals card est. tax now includes slab-rate gains computed with the user's rate; footnote text adapts based on whether a slab rate is set

---

## 2026-07-24 — Fix session

- `frontend/src/pages/CapitalGains.tsx` — replaced bucket-grouped lots table with a symbol-grouped expandable table; each row shows total STCG, LTCG, and total P&L for that symbol; clicking a row expands to show the opening position (lots bought before the FY start, aggregated as qty/avg cost/total cost) and individual realized lots sorted by sell date, each with an ST/LT badge and buy→sell dates + days held; FY totals card now breaks out short-term and long-term gains as separate labelled rows above the total

- `app/services/capital_gains.py` — ETFs (instrument_type=ETF) now run `_classify_mf_orientation` instead of unconditionally mapping to `"equity"`; non-domestic-equity ETFs (MON100, international funds, gold ETFs etc.) resolve to `"debt_mf"` and are no longer eligible for the §112A LTCG exemption or §111A flat rate; domestic index ETFs (NIFTYBEES, SENSEXBEES etc.) still map to `"equity"` via the existing name regex
- `tests/test_capital_gains.py` — added `test_international_etf_not_equity` asserting MON100 / FANG+ ETF names do not classify as equity

- `frontend/src/pages/CapitalGains.tsx` — expanded detail rows: font size increased from `xs` to `sm` (~20% larger) across all text, headers, and the inner table's `fz` prop; date cell changed from stacked multi-line layout to a single `nowrap` line (`buy_date → sell_date · Nd`) to prevent wrapping

- `frontend/src/pages/CapitalGains.tsx` — `TermBadge`: added `fz="calc(var(--mantine-font-size-xs) * 1.1)"` to increase ST/LT chip text by 10%

## 2026-07-24 — Capital Gains page

- `app/services/capital_gains.py` (new) — FIFO matcher, Indian tax rule table (Budget 2024/2023/pre), CII indexation, §112A grandfathering, set-off and exemption engine; pure computation over existing `trades` + `price_history` tables, no new DB schema
- `app/schemas/capital_gains.py` (new) — Pydantic response models: `GainBucket`, `RealizedLot`, `AttentionItem`, `CapitalGainsResponse`, `AvailableFYsResponse`
- `app/routers/capital_gains.py` (new) — `GET /api/v1/capital-gains/years` and `GET /api/v1/capital-gains/{fy}`
- `app/main.py` — registered `capital_gains` router
- `tests/test_capital_gains.py` (new) — 49 tests covering FIFO matching, all tax classification boundaries (22 Jul vs 23 Jul 2024, 31 Mar vs 1 Apr 2023, 12/24/36m thresholds), grandfathering higher-of/lower-of logic, CII indexation arithmetic, set-off ordering, §112A exemption cap
- `frontend/src/types/capitalGains.ts` (new) — TS interfaces mirroring the Python schemas 1:1
- `frontend/src/api/capitalGains.ts` (new) — `useCapitalGainsYears()`, `useCapitalGains(fy)` React Query hooks
- `frontend/src/pages/CapitalGains.tsx` (new) — FY selector (persisted), per-bucket summary cards, lots table grouped by bucket with section headers, attention section for missing basis / FMV flags, intraday footnote, help popover; route `/portfolio/capital-gains`
- `frontend/src/App.tsx` — added `/portfolio/capital-gains` route
- `frontend/src/components/AppLayout.tsx` — added "Capital Gains" nav link (`IconReceipt2`)

## 2026-07-23 — Fix session

- `app/routers/market_sentiment.py` — added `POST /api/v1/market-sentiment/refresh-indices` endpoint; calls `sync_index_history` to fetch the latest candle for all 5 index instruments; before market open Kite returns no new candle (0 rows added), handled gracefully
- `frontend/src/api/marketSentiment.ts` — added `useRefreshIndicesMutation`; invalidates summary, series, and breadth queries on settle
- `frontend/src/pages/MarketSentiment.tsx` — wired Refresh button to call the mutation instead of only invalidating the client cache; button shows loading spinner while pending; shows a notification on error or when 0 rows were added (market not yet open)

---

## 2026-07-23 — Expanded FlagsBanner with 8 new indicator chips

- `app/services/market_sentiment.py` — added `_detect_ema_cross()` helper; extended `get_sentiment_summary` to compute Bollinger bands, EMA 9/20, and surface 8 new flags: `rsi14`, `above_200dma`, `adx`, `bb_squeeze`, `bb_pct_b`, `ema_cross`, `underwater_days`, `vix_day_chg`
- `frontend/src/types/marketSentiment.ts` — added 8 new fields to `SentimentFlags`
- `frontend/src/pages/MarketSentiment.tsx` — added `FlagChip` component (Badge + Popover); replaced `FlagsBanner` items with full 13-chip set grouped by Regime / Cross / Momentum / Volatility / Context; every chip is clickable and opens an explanation popover; removed standalone gap `ChartInfo` icon (gap chip's own popover replaces it)

---

## 2026-07-23 — Code review: readability & maintainability

- `app/routers/portfolio.py` — XIRR recompute now runs unconditionally after each sync/fetch-OHLC flow, not only when the LTP update fails
- `app/sse.py` (new) — extracted shared SSE queue/runner/generator scaffold into `sse_stream()` helper; removes ~100 lines of boilerplate
- `app/routers/portfolio.py` — `sync_price_history_stream` and `fetch_ohlc_stream` now delegate to `sse_stream()`
- `app/routers/mf_breakdown.py` — `ingest_stream` now delegates to `sse_stream()`; removed `json as jsonlib` and `EventSourceResponse` imports
- `app/services/holdings_engine.py` — moved all `direct_holdings` business logic out of the router; added `get_direct_holdings()`, `SORT_FIELDS`, `SECTION_ORDER`, `_sort_key`, `_isodate`, `_range`
- `app/routers/portfolio.py` — `direct_holdings` handler is now a one-line delegate to `get_direct_holdings()`
- `app/services/mf_breakdown.py` (1674 lines) — split into `mf_ingest.py` (AMFI sync + scheme CSV ingestion), `allocation.py` (allocation targets/comparison), `composition.py` (category/sector/scheme composition + direct-trade breakdown); `mf_breakdown.py` is now a re-export shim
- `app/main.py` — renamed `settings` router import to `settings_router` to fix name shadowing with config `settings`
- `app/services/holdings_engine.py` — moved `datetime` import to module level (was inline inside `_isodate`)
- `app/routers/demo.py` — demo reset now derives table list from `Base.metadata.sorted_tables` instead of a hardcoded list
- `app/services/kite_sync.py` — renamed `_get_config` → `get_config` and `_assert_token_valid` → `assert_token_valid` (cross-module API, not private)
- `app/services/kite_historical.py` — updated to use renamed public functions from `kite_sync`
- `frontend/src/hooks/useSse.ts` — added `useEffect` cleanup to close the `EventSource` on component unmount

---

## 2026-07-23 — Fix session

- `LwChart.tsx` — added `label?: string` prop; main series price tag now shows the label when provided (previously always blank)
- `MarketSentiment.tsx` — added `label` to RSI chart ("1D RSI"), realized volatility chart ("RV 20"), and breadth ratio chart ("Mid150 / Nifty50") so both lines in each multi-line chart show their name on the crosshair tag
- `NavChart.tsx` — added `label` to ETF area chart when `etfCompareLines` are present so the NAV line is identified alongside the close-price compare line

---

## 2026-07-23 — Market Breadth (Phases 1 & 2)

- `app/services/market_sentiment.py` — added `_breadth_regime`, `_relative_strength_order`, `_segment_drawdown` composite helpers and `get_market_breadth` API function
- `app/routers/market_sentiment.py` — added `GET /api/v1/market-sentiment/breadth` endpoint
- `frontend/src/types/marketSentiment.ts` — added `MarketBreadth`, `BreadthDrawdowns` interfaces
- `frontend/src/api/marketSentiment.ts` — added `useMarketBreadth` hook and `sentimentKeys.breadth`
- `frontend/src/pages/MarketSentiment.tsx` — added `MarketBreadthCard` (3-row table: regime/relative-strength/drawdown), ratio chart (Mid150 vs Nifty50 and Small250 vs Nifty50, rebased 1Y), breadth EXPLANATIONS entries; Refresh button now invalidates breadth key

---

## 2026-07-23 — Market Sentiment table info buttons, MACD histogram, explanation additions

- `frontend/src/components/LwChart.tsx` — added `histogram` series type (lightweight-charts `HistogramSeries`); data path reuses `line` prop
- `frontend/src/pages/MarketSentiment.tsx`:
  - MACD chart changed from `seriesType="line"` to `seriesType="histogram"`
  - Summary table wrapped in `Box px={128}` to match chart side padding; table `fz` raised from `sm` to `md` (+20%)
  - Per-row info icon added in Momentum column (short/mid/long each have tailored explanations)
  - Info icon added to Volatility column header explaining vol_regime
  - Info icon added to FlagsBanner when a gap badge is present (gap analysis explanation)
  - Added `EXPLANATIONS` keys: `tableShort`, `tableMid`, `tableLong`, `tableVol`, `gap`; updated `price` to include Bollinger Band %B detail

---

## 2026-07-23 — Market Sentiment info popovers

- `frontend/src/pages/MarketSentiment.tsx` — added `ChartInfo` component (Mantine `Popover` + `ActionIcon` with `IconInfoCircle`) and `EXPLANATIONS` map with plain-language descriptions for all six charts (price/overlays, RSI, MACD, ADX, ATR%, Realized Volatility); info button appears to the right of each chart name and to the top-right of the candlestick chart

---

## 2026-07-22 — Include PPF in debt bucket for allocation targets

- `app/services/mf_breakdown.py` — `get_asset_class_comparison`: removed `- ppf` from debt calculation so PPF (already present in `category_totals["Debt"]` via `_build_category_totals_full`) is counted in investable debt; removed PPF from `grand_total` add-back and `excluded` dict
- `frontend/src/types/mfBreakdown.ts` — removed `ppf` field from `AssetClassComparison.excluded`
- `frontend/src/pages/Breakdown.tsx` — removed PPF line from "Excludes:" footnote under asset class targets table

---

## 2026-07-22 — Market Sentiment auto-refresh on Kite sync

- `frontend/src/pages/NavHistory.tsx` — after price-history SSE completes, invalidate `['market-sentiment']` query keys so the Market Sentiment page refreshes automatically without a manual page reload

---

## 2026-07-22 — Market Sentiment page polish

- `app/services/market_sentiment.py` — add `rsi14_weekly` to `get_sentiment_series` oscillators
- `frontend/src/types/marketSentiment.ts` — add `rsi14_weekly` field to `SentimentOscillators`
- `frontend/src/components/LwChart.tsx` — add `showOhlcInfo` prop (OHLC + open→close % overlay at top-left on hover for candlestick charts); add `hideControls` prop (suppresses Reset Size button, used on mini oscillator panels so label sits flush above chart); add `hideMainTag` prop (excludes main series from crosshair tag loop, keeping tags only for compare lines); tooltip tags now use `priceFormatter` when set, removing ₹ symbol and K/L/Cr shortening on non-INR charts; tooltip tags now display series label prefix (e.g. "SMA 200: 24935")
- `frontend/src/pages/MarketSentiment.tsx` — 1W RSI plotted alongside 1D RSI on same chart as amber compare line; section headings ("Oscillators", "Volatility") changed to `Title order={2}` centered on `Divider`, font color black; chart names increased to `fz="1.75rem"`, centered, with ↓ suffix to clarify which chart they label; `hideControls` applied to all oscillator/volatility panels; `hideMainTag` on Nifty price chart; `showOhlcInfo` on Nifty price chart; overlay toggles rewritten as custom `Group` + coloured box to fix inner-vs-outer gap ambiguity; `toggleOverlay` fixed to pass a computed value (not a functional updater) to `usePersistentState` so selections persist across refreshes; section padding `px={128}`

---

## 2026-07-22 — Market Sentiment page

- `app/services/market_indicators.py` (new) — pure pandas/numpy indicator functions: EMA, SMA, RSI (Wilder's), MACD, ADX, ATR, Bollinger bands, gap analysis, streaks, golden/death cross, drawdown, rolling volatility, volatility percentile, rolling return
- `app/services/market_sentiment.py` (new) — composites (`_short_trend`, `_mid_trend`, `_long_trend`, `_vol_regime`, `_momentum_divergence`) and API functions `get_sentiment_summary` + `get_sentiment_series` over Nifty 50 `price_history` rows; returns `{"no_data": true}` when no INDEX rows exist
- `app/routers/market_sentiment.py` (new) — `GET /api/v1/market-sentiment/summary` and `GET /api/v1/market-sentiment/series?days=N`
- `app/main.py` — register `market_sentiment` router
- `frontend/src/types/marketSentiment.ts` (new) — `SentimentSummary`, `SentimentSeries`, `IndicatorPoint` interfaces
- `frontend/src/api/marketSentiment.ts` (new) — `useSentimentSummary`, `useSentimentSeries` React Query hooks (1h staleTime)
- `frontend/src/pages/MarketSentiment.tsx` (new) — page with `SentimentSummaryCard` (3-horizon table), `FlagsBanner` (badges), price candlestick chart with toggleable EMA/SMA/Bollinger overlays, oscillator panels (RSI, MACD hist, ADX), and volatility panels (ATR%, realized vol); range selector 1M/3M/6M/1Y/3Y/All; overlay and range states persisted
- `frontend/src/components/LwChart.tsx` — tooltip tags now include series label when set (e.g. "SMA 200: 24935"), benefiting compare lines on all chart pages
- `frontend/src/App.tsx` — add `/market/sentiment` route
- `frontend/src/components/AppLayout.tsx` — add "Market Sentiment" nav entry (IconGauge) between Breakdown and Fund Detail

---

## 2026-07-20 — Manual sector override + holding name cleanup

- `app/models/mf_breakdown.py` — add `EquitySectorOverride` model (mirrors `EquityCategoryOverride` pattern)
- `alembic/versions/e5f6a1b2c3d4_add_equity_sector_override.py` — migration to create `equity_sector_override` table
- `app/services/mf_breakdown.py` — strip trailing `**`/`^^` from holding names during ingestion (`name.rstrip("*^")`)
- `app/services/mf_breakdown.py` — load manual sector overrides at ingest start; auto-prune stale overrides when AMFI data covers them; apply as fallback when `_resolve_equity_sector` returns None
- `app/services/mf_breakdown.py` — add `save_sector_overrides` and `get_sector_list` service functions
- `app/routers/mf_breakdown.py` — add `PATCH /api/v1/mf-breakdown/sector-classify-batch` and `GET /api/v1/mf-breakdown/sector-list` endpoints
- `frontend/src/types/mfBreakdown.ts` — add `SectorClassifyResult` interface
- `frontend/src/api/mfBreakdown.ts` — add `useSectorList`, `useSectorClassifyBatchMutation` hooks; add `sectorList` query key
- `frontend/src/pages/Breakdown.tsx` — add `SectorClassifyPanel` component; wire into `SectorTab` to show when "Unknown"-sector stocks exist

---

## 2026-07-16 — Fix session

- `frontend/src/components/LwChart.tsx` — tooltip root div now has `z-index:10` so value/date tooltips render above the chart canvas
- `frontend/src/components/LwChart.tsx` — `formatTooltipDate` slices time string to first 10 chars before parsing, removing spurious ` HH:MM:SS` suffix from date tooltip when `timeVisible: true`

---

## 2026-07-09 — USD wallet cash (INDMoney), equal-height asset cards

### USD wallet cash
- `app/models/manual_asset.py` — new `asset_type = "USD_CASH"`; stores balance in USD (same `current_value` column used by CASH/FOREIGN_EQ)
- `app/services/manual_assets.py` — converts USD balance to INR at query time using stored USDINR rate; INR equivalent is folded into `total_cash` so it flows into breakdown composition automatically
- `app/schemas/manual_assets.py` — added `usd_cash: Optional[SimpleAsset]` (INR value) and `usd_cash_value_usd: float` to `ManualAssetsSummary`
- `app/routers/manual_assets.py` — added `POST /api/v1/manual-assets/usd-cash` (upsert, like PPF/NPS/Cash)
- `frontend/src/types/manualAssets.ts` — added `usd_cash` and `usd_cash_value_usd` fields
- `frontend/src/api/manualAssets.ts` — added `useUpsertUsdCashMutation()`
- `frontend/src/pages/Dashboard.tsx` — added INDMoney summary card (INR value + USD sub-text); added "INDMoney Wallet (USD)" input in the edit panel

### UI
- `frontend/src/pages/Dashboard.tsx` — manual asset summary cards now use `align="stretch"` so all cards are the same height regardless of content

---

## 2026-07-07 (3) — Demo mode

### Demo mode (Phase 1–3)
- `scripts/fetch_demo_data.py` (new) — one-time developer tool to fetch real MF/ETF NAVs from mfapi.in and generate synthetic stock/index OHLC fixtures; saves to `data/demo/ohlc/` and `data/demo/nav/`
- `data/demo/ohlc/*.json` (committed) — 504-row synthetic OHLC fixtures for 6 stocks + 5 indices
- `data/demo/nav/*.json` (committed) — real NAV fixtures for 3 MFs + 2 ETFs from mfapi.in
- `app/demo_seed.py` (new) — async `seed_demo_data(db)` that populates all tables: 17 instruments, ~70 trades, holdings, price history, NAV history, MF scheme breakdown, AMFI market cap, allocation/asset class targets, manual assets, USDINR rate, CSV import log, nav tracked instruments, policy trigger state
- `app/config.py` — added `demo_mode: bool = False` setting (reads `DEMO_MODE` env var)
- `app/main.py` — lifespan checks `demo_seeded` flag in `app_config`; seeds on first start in demo mode; skips if already seeded
- `app/routers/demo.py` (new) — `GET /api/v1/status` returns `{demo_mode}` flag; `POST /api/v1/demo/reset` wipes all tables and re-seeds without restart
- `frontend/src/types/status.ts` (new) — `AppStatus` interface
- `frontend/src/api/status.ts` (new) — `useAppStatus()` and `useResetDemoMutation()` hooks
- `frontend/src/components/AppLayout.tsx` — violet demo banner shown on all pages when `demo_mode=true`
- `frontend/src/pages/Kite.tsx` — short-circuits to a demo info alert instead of the login form when in demo mode
- `frontend/src/pages/Settings.tsx` — "Reset Demo Data" button shown only in demo mode; calls `POST /api/v1/demo/reset`

---

## 2026-07-07 (2) — pgAdmin, foreign company classification, composition breakdown

### pgAdmin
- `docker-compose.yml` — added `pgadmin` service (`dpage/pgadmin4`, port 5050); desktop mode (`SERVER_MODE=False`, `MASTER_PASSWORD_REQUIRED=False`) so no login prompt; connects to `db` service on the Docker network

### Foreign company classification in MF breakdown
- `app/services/mf_breakdown.py` — added `FOREIGN_COMPANY_SUBSTRINGS` set; any fund holding whose name contains "alphabet", "amazon", "apple", "meta platforms", or "microsoft" is now classified as `Equity - Foreign` regardless of which fund holds it
- `app/services/mf_breakdown.py` — `get_category_composition` now includes each manual `FOREIGN_EQ` asset as an individual row under `Equity - Foreign` (converted to INR at stored USDINR rate)

---

## 2026-07-07 — Foreign equity USD tracking, USDINR rate, commodity ETF CSV fallback, LTP date fix

### Foreign equity USD tracking
- `app/models/app_config.py` (new) — `AppConfig` KV table (`key`, `value_json`) for app-level cached config
- `alembic/versions/d4e5f6a1b2c3_add_app_config.py` (new) — migration for `app_config` table
- `app/services/usdinr.py` (new) — resolves near-month USDINR futures symbol from Kite instruments dump (CDS segment); `refresh_usdinr_rate(db)` fetches via `/quote` and persists to `app_config`; `get_usdinr_rate(db)` reads stored value (default 85.0 if not set); `set_usdinr_rate_manual(db, rate)` for manual override
- `app/routers/usdinr.py` (new) — `GET /api/v1/usdinr` (stored rate), `POST /api/v1/usdinr/refresh` (live fetch from Kite), `POST /api/v1/usdinr/manual` (manual set)
- `app/main.py` — registered `usdinr` router
- `app/routers/manual_assets.py` — added `POST /api/v1/manual-assets/foreign-equity` (label + value in USD)
- `app/schemas/manual_assets.py` — added `ForeignEquityAsset`; `ManualAssetsSummary` extended with `foreign_equities`, `total_foreign_equity_usd`, `total_foreign_equity_inr`, `usdinr_rate`
- `app/services/manual_assets.py` — `FOREIGN_EQ` rows collected; each converted to INR at stored rate; totals included in summary
- `app/services/mf_breakdown.py` — `_build_category_totals_full` adds `total_foreign_equity_inr` to `"Equity - Foreign"` so manual USD holdings flow into the donut chart and allocation tables
- `app/services/kite_sync.py` — `update_ltp()` calls `refresh_usdinr_rate(db)` best-effort after updating stock prices
- `app/services/kite_historical.py` — `sync_price_history()` calls `refresh_usdinr_rate(db)` best-effort after completing the sync
- `frontend/src/types/manualAssets.ts` — added `ForeignEquityAsset`, `UsdinrInfo`; `ManualAssetsSummary` extended
- `frontend/src/api/manualAssets.ts` — added `useAddForeignEquityMutation`, `useRefreshUsdinrMutation`, `useSetManualUsdinrMutation`
- `frontend/src/pages/Dashboard.tsx` — `ManualAssets`: foreign equity summary card (USD + INR), always-visible table with delete; edit panel has Add form (label + USD value), USDINR rate display with "Refresh from Kite" button and manual override input

### Commodity ETF CSV fallback (GOLDCASE, SILVERIETF)
- `app/services/mf_breakdown.py` — after CSV loop, funds in `COMMODITY_ETF_CATEGORY` that are held but have no CSV file now get a synthetic 100% row inserted automatically; they are excluded from `missing_funds` warning

### LTP date fix
- `app/services/kite_client.py` — `get_ltp` now calls `/quote` instead of `/quote/ltp`; extracts `last_trade_time` (falls back to `timestamp`) and returns it alongside `last_price` as `dict[str, tuple[float, datetime | None]]`
- `app/services/kite_sync.py` — `update_ltp` stores `last_trade_time` as `last_price_at` (falls back to `now_ist()` if absent), so the LTP date reflects the actual last trade rather than the fetch time

---

## 2026-06-26 — Allocation modes, Policy Tracker, index OHLC, and UI fixes

### Allocation modes (anchored vs free float)
- `app/services/mf_breakdown.py` — `get_allocation_comparison` now accepts `mode` parameter; anchored mode (default) anchors mid/small/foreign ideal values to large cap value; free float mode uses total equity × target %; `FOREIGN_ANCHOR_RATIO` replaced with `_foreign_anchor_ratio()` computed dynamically from `foreign_target` and `large_target` (formula: `foreign_frac / (large_frac × domestic_frac)`)
- `app/services/mf_breakdown.py` — `Equity - Foreign` merged into `rows` list (was a separate response block); `anchor_note` field shows computed ratio (e.g. "50.0% of LC") instead of hardcoded string
- `app/routers/mf_breakdown.py` — `GET /allocation-comparison` accepts `?mode=anchored|free_float` query param
- `frontend/src/api/mfBreakdown.ts` — `useAllocationComparison(mode)` accepts mode and includes it in the query key
- `frontend/src/pages/Breakdown.tsx` — replaced two separate tables (domestic/foreign split + market-cap targets) with a single unified equity allocation table; `SegmentedControl` toggle between modes, persisted via `usePersistentState`; anchored mode shows "X% of LC" note for foreign row and "—" diff for large cap

### Equity – Foreign target in asset class section
- `app/services/mf_breakdown.py` — `get_asset_class_comparison` loads `Equity - Foreign` target from `allocation_targets` and includes it as `foreign_equity_target` in the response
- `app/routers/mf_breakdown.py` — `POST /asset-class-targets` intercepts `Equity - Foreign` and saves it to `allocation_targets` table (not `asset_class_targets`)
- `frontend/src/pages/Breakdown.tsx` — `AssetClassTargetsSection` shows a configurable "Equity - Foreign (% of total equity)" row; saving it updates `allocation_targets`, which drives the anchor ratio calculation
- `frontend/src/types/mfBreakdown.ts` — `AssetClassComparison` gains `foreign_equity_target`; `AllocationRow` gains `anchor_note`; `AllocationComparison` gains `mode`

### Asset class targets (Equity / Debt / Precious Metals)
- `app/models/allocation_target.py` — added `AssetClassTarget` model
- `app/services/mf_breakdown.py` — added `DEFAULT_ASSET_CLASS_TARGETS`, `get_asset_class_targets()`, `save_asset_class_targets()`, `get_asset_class_comparison()`
- `app/routers/mf_breakdown.py` — added `GET /asset-class-targets`, `POST /asset-class-targets`, `GET /asset-class-comparison`
- `frontend` — added `useAssetClassComparison`, `useSaveAssetClassTargetsMutation`; `AssetClassTargetsSection` component in Overview tab

### Policy Tracker page
- `app/models/policy_trigger.py` — new file: `PolicyTriggerState` (key/value store for trigger state) and `PolicyTriggerEvent` (audit log of state changes with JSONB detail)
- `app/services/policy_tracker.py` — new file: 15 trigger evaluators across 7 sections (Foreign Sleeve, Allocation Drift, Tax, Annual Fund Audit, Cleanup, Emergency Fund, Drawdown Ladder, House Protocol); `evaluate_all(db)` returns structured section/trigger tree
- `app/routers/policy_tracker.py` — `GET /api/v1/policy-tracker`, `PUT /api/v1/policy-tracker/state/{key}`
- `frontend/src/pages/PolicyTracker.tsx` — full page: section headings, per-trigger rows with expand/detail, Switch for manual_input triggers, Mark done + audit note for manual_ack triggers; detail rendered as tables (nested-record shape for drift, single-row for MON100 premium and Nifty drawdown)
- `frontend/src/components/AppLayout.tsx` — Policy nav item with orange indicator dot when `action_count > 0`
- MON100 premium: queries `Instrument` by ISIN directly (not through `Holding`) so it works when ETF is sold out; uses `PriceHistory` close for the same date as NAV for fair comparison; flags stale data on Tue–Sat

### Index OHLC sync
- `app/services/kite_historical.py` — `INDEX_INSTRUMENTS` constant (Nifty 50, Nifty Next 50, Nifty Midcap 150, Nifty Smlcap 250, India VIX); `ensure_index_instruments()`, `resolve_index_tokens()` (segment filter: `"INDICES"`), `sync_index_history()`; `_sync_one` accepts `backfill_start` param with fallback to earliest trade date
- `app/routers/portfolio.py` — `_run_sync()` calls `sync_index_history` after equity price sync with SSE progress

### UI / style
- `frontend/src/overrides.css` — new file: overrides `--mantine-color-dimmed` to `#444` globally (readable on white); imported in `main.tsx` after Mantine styles
- `frontend/src/components/DonutChart.tsx` — replaced chart.js tooltip (overlapped center label) with hover-driven center display; center shows hovered slice name / value / %; falls back to Total when nothing hovered
- Allocation diff cells coloured red only when deviation ≥ 3% (both % and absolute shortfall/surplus); within tolerance renders without colour

---

## 2026-06-10 — Equity – Foreign category with domestic/foreign split

- `app/services/mf_breakdown.py` — added `FOREIGN_FUND_ISINS` constant; moved MON100 (INF247L01AP3) from `ETF_CAP_OVERRIDE` into it so its equity holdings classify as `Equity - Foreign`
- `app/services/mf_breakdown.py` — added `DOMESTIC_EQUITY_CATS`, `FOREIGN_CAT` constants; `EQUITY_CATS` now includes `Equity - Foreign`
- `app/services/mf_breakdown.py` — `_CAT_ORDER` and both `order` lists updated to include `Equity - Foreign` after `Unclassified Equity`
- `app/services/mf_breakdown.py` — `DEFAULT_TARGETS` seeded with `Equity - Foreign: 0.0`
- `app/services/mf_breakdown.py` — `get_allocation_comparison` reworked: cap row % are now relative to domestic equity; response extended with `foreign`, `domestic`, `domestic_equity` fields
- `app/routers/mf_breakdown.py` — `VALID_CATEGORIES` accepts `Equity - Foreign` for classify-batch
- `frontend/src/lib/colors.ts` — added indigo color for `Equity - Foreign`
- `frontend/src/types/mfBreakdown.ts` — added `AllocationSplitSummary`; extended `AllocationComparison` with `foreign`, `domestic`, `domestic_equity`
- `frontend/src/pages/Breakdown.tsx` — Overview tab: domestic/foreign split mini-table above cap table; cap table labelled as % of domestic equity; foreign target editable via NumberInput; `CAP_CATEGORIES` includes `Equity - Foreign`
- `README.md` — updated AllocationTarget model description and MF Breakdown section to document new category, foreign fund list, and split allocation behaviour

---

## 2026-06-06b — Fix session

- `app/services/mf_breakdown.py` — `ingest_scheme_csvs`: now ingests all CSVs whose stem starts with `"IN"` instead of only held-fund ISINs; removed per-file skip gate; computes `missing_funds` (held ISINs with no CSV) and returns them with ISIN + name
- `frontend/src/types/mfBreakdown.ts` — replaced `skipped_isins` with `missing_funds: Array<{isin, name}>` on the ingest result type
- `frontend/src/pages/Breakdown.tsx` — `IngestResultRenderer` now shows a red warning listing each missing fund by ISIN and name when `missing_funds` is non-empty

## 2026-06-06 — Fix session

- `frontend/src/pages/Breakdown.tsx` — Added `ClassifyPanel` component: shown after ingest when unmatched equities are returned; table with per-stock `Select` dropdowns (Large/Mid/Small Cap); submits via `useClassifyBatchMutation` (PATCH `/api/v1/mf-breakdown/classify-batch`) which persists overrides in `equity_category_override` and invalidates all breakdown queries
- Captures `unmatched_equities` from SSE result into local state so the panel stays visible after the SsePanel is dismissed

---

## 2026-06-04 23:30 — Fix session

- `app/schemas/kite.py` — added `KiteDiscrepancy` model and `discrepancies` field to `KiteSyncResult`; Pydantic was stripping the field from sync responses, so the frontend never received discrepancy details

---

## 2026-06-05 23:25 — Dashboard console errors, totals row, manual assets

- `Dashboard.tsx` — fixed React warning: `Collapse in={open}` → `Collapse opened={open}` (Mantine v9 API); this also restores the broken Edit button
- `Dashboard.tsx` — fixed missing `key` prop on fragment in `groups.map`; replaced bare `<>` with `React.Fragment key={...}`
- `Dashboard.tsx` — totals row: added top border + gray background for visual separation from data rows
- `Dashboard.tsx` — totals row: changed `inrCompact` → `inr` so full values with Indian digit grouping are shown
- `Dashboard.tsx` — manual assets summary cards: changed `inrCompact` → `inr` (FDs, PPF, NPS, Cash totals)
- `DataTable.tsx` — fixed missing `key` prop on fragment in sections `map`; replaced bare `<>` with `React.Fragment key={...}`

## 2026-06-04 23:20 — Dashboard edit/format fixes, rb color, composition filter

- `frontend/src/lib/format.ts` — added `gainColorRb` (blue-8 for positive, red-8 for negative) for red-blue gradient cells
- `frontend/src/pages/Dashboard.tsx` — `ManualAssets`: fixed stale state by replacing eager `useState` initializers with `useEffect` sync on data load (edit button now shows correct PPF/NPS/Cash values); summary card values changed from `inrCompact` to `inr`; Day ₹, Gain ₹, XIRR cells now use `gainColorRb` instead of `colorize` so text matches the blue gradient
- `frontend/src/pages/Breakdown.tsx` — `FundStockRows`: added `filterCategory` prop; only stocks matching the parent category are shown (e.g. Large Cap funds show only Large Cap holdings); expanded fund row gets gray-2 background + bold weight for visual distinction; stock sub-rows get blue-0 background

---

## 2026-06-04 22:45 — Dashboard formatting, breakdown font sizes, composition values, ETF chart, resize fix

- `app/services/mf_breakdown.py` — `get_scheme_breakdown` now joins Holding/Instrument to compute absolute rupee `value` per stock (fund_value × pct/100); category_summary also gains `value` field
- `frontend/src/types/mfBreakdown.ts` — `SchemeHolding` corrected: replaced `scheme_isin` with `type`, confirmed `value: number` present
- `frontend/src/components/LwChart.tsx` — Fixed stale height in ResizeObserver via `heightRef.current = height` (sync on every render); eliminates resize glitch and ensures drag-resize reflects immediately without a page refresh
- `frontend/src/pages/Dashboard.tsx` — Holdings table: removed `compact` from all `MoneyText`, replaced `inrCompact` with `inr` for prev_close/ltp cells, table font size upgraded from `fz="xs"` to `fz="sm"`, section headers font size increased, `Badge` size upgraded to `sm`
- `frontend/src/pages/Breakdown.tsx` — All three breakdown tables changed from `fz="xs"` to `fz="sm"`; explicit `size="xs"` removed from sub-row Text components; `FundStockRows` now uses backend-supplied `h.value` directly
- `frontend/src/pages/NavChart.tsx` — ETF single-select (non-compare) mode: close price from Kite OHLC plotted as an orange line alongside the blue NAV area series

---

## 2026-06-04 22:00 — UI contrast, NAV chart formatter, composition drill-down

- `frontend/src/lib/format.ts` — `gainColor` darkened from green-5/red-5 to green-8/red-8 for legible text on heatmap cell backgrounds
- `frontend/src/components/LwChart.tsx` — added optional `priceFormatter` prop; passed to `createChart` localization options
- `frontend/src/pages/NavHistory.tsx` — NAV chart uses compact INR formatter (₹X.XXL / ₹X.XXK) on the price axis; Kite sync panel `maw` widened from 420 to 560
- `frontend/src/pages/Breakdown.tsx` — Sector sub-row stock names: removed `c="dimmed"` for legibility; CompositionTab fund rows: removed `c="dimmed"`, made expandable (shows per-stock table sorted desc by value) via new `FundStockRows` component calling `useSchemeBreakdown`

---

## 2026-06-04 21:30 — Dashboard & Breakdown UI fixes

- `frontend/src/lib/format.ts` — Increased heatmap alpha range from `0.12–0.42` to `0.20–0.65` for stronger cell contrast in both `rg` and `rb` modes
- `frontend/src/pages/NavHistory.tsx` — Removed `c="dimmed"` from NAV-sync success result text (History and AMFI lines) so they read on white backgrounds
- `frontend/src/components/SsePanel.tsx` — Added optional `doneHeading`, `errorHeading`, and `maw` props; heading now resolves dynamically based on SSE status
- `frontend/src/pages/NavHistory.tsx` — Wired Kite price-sync `SsePanel` with `doneHeading="Synced"`, `errorHeading="Sync failed"`, and `maw={420}`
- `frontend/src/components/DonutChart.tsx` — Tooltip now shows rupee value via `inr()` (e.g. `₹1,23,456.00`) instead of raw percentage
- `frontend/src/types/mfBreakdown.ts` — Added `SectorStockHolding` and `SectorStockBreakdownItem` interfaces matching the actual API response; removed mismatched `stocks?` field from `SectorCompositionItem`
- `frontend/src/api/mfBreakdown.ts` — `useSectorStockBreakdown` now returns `SectorStockBreakdownItem[]` (was incorrectly typed as `SectorCompositionItem[]`)
- `frontend/src/pages/Breakdown.tsx` — Restored expandable sector rows in SectorTab: click to expand shows per-stock sub-table with % in sector, % of equity, and ₹ value
