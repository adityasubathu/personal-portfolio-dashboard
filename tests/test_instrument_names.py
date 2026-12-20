"""Tests for disclosure holding-name cleanup — pure functions, no DB, no network."""
from app.services.mf_ingest import clean_instrument_name


def test_strips_stray_share_class_letter_after_suffix():
    assert clean_instrument_name("HEG Graphite Ltd. A") == "HEG Graphite Ltd"
    assert clean_instrument_name("HEG Graphite Ltd. A **") == "HEG Graphite Ltd"


def test_leaves_other_names_alone():
    assert clean_instrument_name("HEG Graphite Ltd") == "HEG Graphite Ltd"
    assert clean_instrument_name("HEG Advanced Materials Ltd.") == "HEG Advanced Materials Ltd."


def test_share_variants_normalize_to_parent_company():
    from app.services.mf_ingest import normalize_company_name

    parent = normalize_company_name("Ola Electric Mobility Ltd.")
    assert normalize_company_name("Ola Electric Mobility Ltd Partly Paid") == parent
    assert normalize_company_name("Ola Electric Mobility Ltd - Partly Paid Up") == parent
    assert normalize_company_name("Ola Electric Mobility Ltd - Rights") == parent
