//! `csv_importer::parse_tradebook` against `app/services/csv_importer.py` (pandas 3.0.2): every
//! file in `fixtures/tradebooks/` must load, fail or normalise exactly as Python did. The
//! expected output was produced by `gen_tradebook_cases.py` (stage 5 subplan fixtures).

use backend::num::float_repr;
use backend::services::csv_importer::{NormRow, ParseFailure, Value, parse_tradebook};
use serde_json::{Value as Json, json};

fn encode(row: &NormRow) -> Json {
    let brokerage = match &row.brokerage {
        Value::Text(s) => format!("s:{s}"),
        Value::Float(x) => format!("f:{}", float_repr(*x)),
        Value::Int(s) => format!("i:{s}"),
        Value::Bool(b) => format!("b:{}", if *b { "True" } else { "False" }),
        Value::Na => "na".into(),
    };
    json!([
        row.trade_date.format("%Y-%m-%d").to_string(),
        row.trade_type,
        row.symbol,
        row.isin,
        row.exchange,
        row.segment,
        row.series,
        float_repr(row.quantity),
        float_repr(row.price),
        brokerage,
        row.notes,
        row.order_id,
    ])
}

#[test]
fn tradebooks_parse_like_python() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let expected: serde_json::Map<String, Json> = serde_json::from_str(
        &std::fs::read_to_string(format!("{dir}/tradebooks_expected.json")).unwrap(),
    )
    .unwrap();
    assert!(expected.len() >= 35);
    let mut failures = Vec::new();
    for (name, want) in &expected {
        let content = std::fs::read(format!("{dir}/tradebooks/{name}")).unwrap();
        let got = match parse_tradebook(&content) {
            Ok(rows) => json!({ "rows": rows.iter().map(encode).collect::<Vec<_>>() }),
            Err(ParseFailure::Load(message)) => json!({ "load_error": message }),
            Err(ParseFailure::Normalize(_)) => json!({ "normalize_error": true }),
        };
        if &got != want {
            failures.push(format!("{name}\n  python: {want}\n  rust:   {got}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
