-- Schema at Alembic head d1e2f3a4b5c6, written so that it is a no-op on a database Alembic
-- already built and a full build on an empty one. Column order, constraint names and index
-- names match what Alembic created, so `pg_dump --schema-only` of both is identical.

CREATE TABLE IF NOT EXISTS instruments (
    id serial,
    isin character varying(12),
    tradingsymbol character varying(100),
    exchange character varying(10),
    instrument_type character varying(10) NOT NULL,
    name character varying(255),
    amfi_scheme_code character varying(20),
    kite_instrument_token integer,
    created_at timestamp without time zone,
    updated_at timestamp without time zone,
    CONSTRAINT instruments_pkey PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS ix_instruments_amfi_scheme_code ON instruments USING btree (amfi_scheme_code);
CREATE UNIQUE INDEX IF NOT EXISTS ix_instruments_isin ON instruments USING btree (isin);
CREATE INDEX IF NOT EXISTS ix_instruments_kite_instrument_token ON instruments USING btree (kite_instrument_token);
CREATE INDEX IF NOT EXISTS ix_instruments_tradingsymbol ON instruments USING btree (tradingsymbol);

CREATE TABLE IF NOT EXISTS holdings (
    id serial,
    instrument_id integer,
    quantity numeric(18,6) NOT NULL,
    average_price numeric(18,6),
    total_cost numeric(18,6),
    last_price numeric(18,6),
    last_price_at timestamp without time zone,
    unrealised_pnl numeric(18,6),
    kite_synced boolean DEFAULT false,
    kite_synced_at timestamp without time zone,
    updated_at timestamp without time zone,
    xirr numeric(10,6),
    xirr_as_of date,
    CONSTRAINT holdings_pkey PRIMARY KEY (id),
    CONSTRAINT holdings_instrument_id_fkey FOREIGN KEY (instrument_id) REFERENCES instruments(id)
);
CREATE UNIQUE INDEX IF NOT EXISTS ix_holdings_instrument_id ON holdings USING btree (instrument_id);

CREATE TABLE IF NOT EXISTS trades (
    id serial,
    instrument_id integer,
    trade_date date NOT NULL,
    trade_type character varying(4) NOT NULL,
    quantity numeric(18,6) NOT NULL,
    price numeric(18,6) NOT NULL,
    amount numeric(18,6),
    brokerage numeric(18,6) DEFAULT '0'::numeric,
    exchange character varying(10),
    segment character varying(10),
    notes character varying(500),
    source character varying(20) NOT NULL,
    import_batch_id character varying(36),
    created_at timestamp without time zone,
    order_id character varying(50),
    CONSTRAINT trades_pkey PRIMARY KEY (id),
    CONSTRAINT trades_instrument_id_fkey FOREIGN KEY (instrument_id) REFERENCES instruments(id)
);
CREATE INDEX IF NOT EXISTS ix_trades_import_batch_id ON trades USING btree (import_batch_id);
CREATE INDEX IF NOT EXISTS ix_trades_instrument_id ON trades USING btree (instrument_id);
CREATE INDEX IF NOT EXISTS ix_trades_order_id ON trades USING btree (order_id);
CREATE INDEX IF NOT EXISTS ix_trades_trade_date ON trades USING btree (trade_date);

CREATE TABLE IF NOT EXISTS price_history (
    id serial,
    instrument_id integer,
    price_date date NOT NULL,
    open numeric(18,6),
    high numeric(18,6),
    low numeric(18,6),
    close numeric(18,6) NOT NULL,
    created_at timestamp without time zone,
    CONSTRAINT price_history_pkey PRIMARY KEY (id),
    CONSTRAINT uq_price_history_instr_date UNIQUE (instrument_id, price_date),
    CONSTRAINT price_history_instrument_id_fkey FOREIGN KEY (instrument_id) REFERENCES instruments(id)
);
CREATE INDEX IF NOT EXISTS ix_price_history_instr_date ON price_history USING btree (instrument_id, price_date);
CREATE INDEX IF NOT EXISTS ix_price_history_instrument_id ON price_history USING btree (instrument_id);

CREATE TABLE IF NOT EXISTS nav_history (
    id serial,
    instrument_id integer,
    nav_date date NOT NULL,
    nav numeric(18,6) NOT NULL,
    created_at timestamp without time zone,
    CONSTRAINT nav_history_pkey PRIMARY KEY (id),
    CONSTRAINT uq_nav_history_instr_date UNIQUE (instrument_id, nav_date),
    CONSTRAINT nav_history_instrument_id_fkey FOREIGN KEY (instrument_id) REFERENCES instruments(id)
);
CREATE INDEX IF NOT EXISTS ix_nav_history_instr_date ON nav_history USING btree (instrument_id, nav_date);
CREATE INDEX IF NOT EXISTS ix_nav_history_instrument_id ON nav_history USING btree (instrument_id);

CREATE TABLE IF NOT EXISTS nav_tracked_instruments (
    id serial,
    instrument_id integer NOT NULL,
    created_at timestamp without time zone NOT NULL,
    CONSTRAINT nav_tracked_instruments_pkey PRIMARY KEY (id),
    CONSTRAINT nav_tracked_instruments_instrument_id_fkey FOREIGN KEY (instrument_id) REFERENCES instruments(id)
);
CREATE UNIQUE INDEX IF NOT EXISTS ix_nav_tracked_instruments_instrument_id ON nav_tracked_instruments USING btree (instrument_id);

CREATE TABLE IF NOT EXISTS kite_config (
    id integer NOT NULL,
    api_key character varying(50) NOT NULL,
    api_secret character varying(100) NOT NULL,
    access_token character varying(200),
    access_token_expiry timestamp without time zone,
    redirect_url character varying(300),
    updated_at timestamp without time zone,
    CONSTRAINT kite_config_pkey PRIMARY KEY (id),
    CONSTRAINT ck_kite_config_singleton CHECK ((id = 1))
);

CREATE TABLE IF NOT EXISTS kite_sync_log (
    id serial,
    synced_at timestamp without time zone,
    status character varying(10) NOT NULL,
    holdings_count integer,
    positions_count integer,
    mf_holdings_count integer,
    error_message text,
    access_token_hint character varying(10),
    CONSTRAINT kite_sync_log_pkey PRIMARY KEY (id)
);

CREATE TABLE IF NOT EXISTS csv_import_log (
    id serial,
    batch_id character varying(36),
    filename character varying(255),
    imported_at timestamp without time zone,
    row_count integer,
    success_count integer,
    error_count integer,
    errors_json text,
    CONSTRAINT csv_import_log_pkey PRIMARY KEY (id)
);
CREATE UNIQUE INDEX IF NOT EXISTS ix_csv_import_log_batch_id ON csv_import_log USING btree (batch_id);

CREATE TABLE IF NOT EXISTS amfi_market_cap (
    id serial,
    company_name character varying(255) NOT NULL,
    isin character varying(12),
    bse_symbol character varying(20),
    nse_symbol character varying(20),
    categorization character varying(20) NOT NULL,
    name_normalized character varying(255),
    updated_at timestamp without time zone,
    sector character varying(100),
    msei_symbol character varying(20),
    primary_ticker character varying(20),
    exchanges character varying(50),
    aliases text,
    macro_sector character varying(100),
    industry character varying(100),
    basic_industry character varying(100),
    CONSTRAINT amfi_market_cap_pkey PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS ix_amfi_market_cap_isin ON amfi_market_cap USING btree (isin);
CREATE INDEX IF NOT EXISTS ix_amfi_market_cap_name_normalized ON amfi_market_cap USING btree (name_normalized);
CREATE INDEX IF NOT EXISTS ix_amfi_market_cap_primary_ticker ON amfi_market_cap USING btree (primary_ticker);

CREATE TABLE IF NOT EXISTS mf_scheme_breakdown (
    id serial,
    scheme_isin character varying(12) NOT NULL,
    name character varying(255) NOT NULL,
    holding_type character varying(50) NOT NULL,
    holdings_pct numeric(14,8) NOT NULL,
    category character varying(30) NOT NULL,
    updated_at timestamp without time zone,
    sector character varying(100),
    as_of date,
    market_value numeric(18,2),
    macro_sector character varying(100),
    industry character varying(100),
    basic_industry character varying(100),
    isin character varying(12),
    CONSTRAINT mf_scheme_breakdown_pkey PRIMARY KEY (id)
);
CREATE INDEX IF NOT EXISTS ix_mf_breakdown_isin ON mf_scheme_breakdown USING btree (isin);
CREATE INDEX IF NOT EXISTS ix_mf_breakdown_scheme_isin ON mf_scheme_breakdown USING btree (scheme_isin);

CREATE TABLE IF NOT EXISTS manual_assets (
    id serial,
    asset_type character varying(10) NOT NULL,
    label character varying(100) NOT NULL,
    principal numeric(18,2),
    interest_rate numeric(6,4),
    start_date date,
    maturity_date date,
    current_value numeric(18,2),
    is_emergency_fund boolean DEFAULT false,
    created_at timestamp without time zone,
    updated_at timestamp without time zone,
    CONSTRAINT manual_assets_pkey PRIMARY KEY (id)
);

-- Alembic f6a1b2c3d4e5 seeded six free_float targets when it created the alloc_mode column.
-- They are inserted only when this migration creates the table, so an existing database
-- keeps exactly the targets it has.
DO $$
BEGIN
    IF to_regclass('allocation_targets') IS NULL THEN
        CREATE TABLE allocation_targets (
            id serial,
            category character varying(30) NOT NULL,
            target_pct numeric(6,2) NOT NULL,
            alloc_mode character varying(20) DEFAULT 'anchored'::character varying NOT NULL,
            CONSTRAINT allocation_targets_pkey PRIMARY KEY (id),
            CONSTRAINT uq_allocation_target_category_mode UNIQUE (category, alloc_mode)
        );
        INSERT INTO allocation_targets (category, target_pct, alloc_mode) VALUES
            ('Large Cap',        26.0, 'free_float'),
            ('Mid Cap',          18.2, 'free_float'),
            ('Small Cap',         7.8, 'free_float'),
            ('Equity - Foreign', 13.0, 'free_float'),
            ('Debt',             25.0, 'free_float'),
            ('Precious Metals',  10.0, 'free_float');
    END IF;
END
$$;

CREATE TABLE IF NOT EXISTS asset_class_targets (
    id serial,
    asset_class character varying(30) NOT NULL,
    target_pct numeric(6,2) NOT NULL,
    CONSTRAINT asset_class_targets_pkey PRIMARY KEY (id),
    CONSTRAINT asset_class_targets_asset_class_key UNIQUE (asset_class)
);

CREATE TABLE IF NOT EXISTS policy_trigger_state (
    id serial,
    key character varying(80) NOT NULL,
    value_bool boolean,
    value_num numeric(18,4),
    value_text text,
    acknowledged_at timestamp without time zone,
    updated_at timestamp without time zone NOT NULL,
    CONSTRAINT policy_trigger_state_pkey PRIMARY KEY (id),
    CONSTRAINT policy_trigger_state_key_key UNIQUE (key)
);

CREATE TABLE IF NOT EXISTS policy_trigger_events (
    id serial,
    trigger_key character varying(80) NOT NULL,
    status character varying(10) NOT NULL,
    detail jsonb,
    created_at timestamp without time zone NOT NULL,
    CONSTRAINT policy_trigger_events_pkey PRIMARY KEY (id)
);

CREATE TABLE IF NOT EXISTS app_config (
    key character varying(80) NOT NULL,
    value_json text,
    CONSTRAINT app_config_pkey PRIMARY KEY (key)
);

CREATE TABLE IF NOT EXISTS equity_sector_override (
    id serial,
    name_normalized character varying(255) NOT NULL,
    raw_name character varying(255) NOT NULL,
    sector character varying(100),
    updated_at timestamp without time zone NOT NULL,
    macro_sector character varying(100),
    industry character varying(100),
    basic_industry character varying(100),
    CONSTRAINT equity_sector_override_pkey PRIMARY KEY (id),
    CONSTRAINT equity_sector_override_name_normalized_key UNIQUE (name_normalized)
);
CREATE INDEX IF NOT EXISTS ix_equity_sector_override_name_normalized ON equity_sector_override USING btree (name_normalized);

CREATE TABLE IF NOT EXISTS equity_category_override (
    id serial,
    name_normalized character varying(255) NOT NULL,
    raw_name character varying(255) NOT NULL,
    category character varying(30) NOT NULL,
    updated_at timestamp without time zone NOT NULL,
    CONSTRAINT equity_category_override_pkey PRIMARY KEY (id)
);
CREATE UNIQUE INDEX IF NOT EXISTS ix_equity_category_override_name_normalized ON equity_category_override USING btree (name_normalized);

CREATE TABLE IF NOT EXISTS nse_industry_classification (
    isin character varying(12) NOT NULL,
    symbol character varying(20),
    company_name character varying(255),
    series character varying(5),
    macro_sector character varying(100),
    sector character varying(100),
    industry character varying(100),
    basic_industry character varying(100),
    status character varying(16) NOT NULL,
    error_message text,
    first_seen_at timestamp without time zone,
    updated_at timestamp without time zone,
    CONSTRAINT nse_industry_classification_pkey PRIMARY KEY (isin)
);
CREATE INDEX IF NOT EXISTS ix_nse_industry_symbol ON nse_industry_classification USING btree (symbol);

CREATE TABLE IF NOT EXISTS background_job (
    id serial,
    kind character varying(40) NOT NULL,
    status character varying(20) NOT NULL,
    params jsonb DEFAULT '{}'::jsonb NOT NULL,
    logs jsonb DEFAULT '[]'::jsonb NOT NULL,
    summary text,
    result jsonb,
    error text,
    started_at timestamp without time zone NOT NULL,
    finished_at timestamp without time zone,
    read_at timestamp without time zone,
    CONSTRAINT background_job_pkey PRIMARY KEY (id)
);

CREATE TABLE IF NOT EXISTS mf_disclosure_book (
    id serial,
    scheme_isin character varying(12) NOT NULL,
    amfi_code character varying(20) NOT NULL,
    amfi_category character varying(255),
    as_of date NOT NULL,
    meta jsonb NOT NULL,
    holdings jsonb NOT NULL,
    fetched_at timestamp without time zone NOT NULL,
    CONSTRAINT mf_disclosure_book_pkey PRIMARY KEY (id),
    CONSTRAINT uq_mf_disclosure_book_scheme_as_of UNIQUE (scheme_isin, as_of)
);
CREATE INDEX IF NOT EXISTS ix_mf_disclosure_book_scheme_isin ON mf_disclosure_book USING btree (scheme_isin);
