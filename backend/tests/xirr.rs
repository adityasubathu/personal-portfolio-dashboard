//! `services::xirr::xirr` against `app/services/xirr.py` reference results.
//!
//! `tests/fixtures/xirr/cases.json` holds 19 hand-written cashflow sets (too few flows, one sign,
//! same-day flows, the clamp and bisection branches, overflow) and 400 seeded random ones, each
//! with the rate Python returned (`null` = None). They were produced in the Python container
//! (glibc `pow`). macOS's `pow` differs from glibc's in the last bit for some inputs, so on the
//! host the rates agree to a relative 1e-12 rather than bit for bit; inside the Debian image the
//! two backends share glibc and agree exactly.

use backend::services::xirr::{Cashflow, xirr};
use chrono::NaiveDate;
use serde_json::Value;

#[test]
fn xirr_matches_python_on_reference_cases() {
    let path = format!(
        "{}/tests/fixtures/xirr/cases.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(cases.len(), 419);
    let mut failures = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        let flows: Vec<Cashflow> = case["flows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                (
                    NaiveDate::parse_from_str(f[0].as_str().unwrap(), "%Y-%m-%d").unwrap(),
                    f[1].as_f64().unwrap(),
                )
            })
            .collect();
        let expected = case["expected"].as_f64();
        let got = xirr(&flows);
        let ok = match (expected, got) {
            (None, None) => true,
            (Some(e), Some(g)) => (e - g).abs() <= 1e-12 * e.abs().max(1.0),
            _ => false,
        };
        if !ok {
            failures.push(format!("case {i}: python {expected:?}, rust {got:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
