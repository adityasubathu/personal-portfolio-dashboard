-- Alembic left indexes that duplicate a unique constraint or are its leading-column prefix.
-- The unique constraints stay: they back ON CONFLICT targets and serve the same lookups.
DROP INDEX IF EXISTS ix_price_history_instr_date;
DROP INDEX IF EXISTS ix_price_history_instrument_id;
DROP INDEX IF EXISTS ix_nav_history_instr_date;
DROP INDEX IF EXISTS ix_nav_history_instrument_id;
DROP INDEX IF EXISTS ix_equity_sector_override_name_normalized;
DROP INDEX IF EXISTS ix_mf_disclosure_book_scheme_isin;
