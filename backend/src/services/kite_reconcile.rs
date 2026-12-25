//! Kite ↔ local reconciliation, ported from `app/services/kite_reconcile.py`. Quantities are
//! compared by ISIN: local non-MF holdings with a positive quantity against Kite's holdings.

use serde_json::Value;
use sqlx::PgConnection;

use crate::error::{AppError, AppResult};
use crate::num::to_f64;
use crate::schemas::kite::KiteDiscrepancy;
use crate::services::kite_client::{py_float_or_zero, truthy};
use crate::services::kite_sync::{HoldingRow, holding_rows};

pub const QTY_TOLERANCE: f64 = 0.0001;

/// `_fmt_qty`: four decimals with trailing zeros and point removed.
pub fn fmt_qty(q: f64) -> String {
    let text = format!("{q:.4}");
    let trimmed = text.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() { "0" } else { trimmed }.to_string()
}

/// `compute_discrepancies`: Kite-side rows first, in Kite's order (`new_on_kite` or
/// `quantity_mismatch`), then local holdings Kite does not report (`missing_from_kite`). A
/// repeated ISIN keeps its first position and its last row, like a Python dict.
pub async fn compute_discrepancies(
    conn: &mut PgConnection,
    kite_equity: &[Value],
) -> AppResult<Vec<KiteDiscrepancy>> {
    let mut local: Vec<(String, HoldingRow)> = Vec::new();
    for row in holding_rows(conn).await? {
        let positive = to_f64(row.quantity) > 0.0;
        match row.isin.clone().filter(|i| !i.is_empty()) {
            Some(isin) if positive && row.instrument_type != "MF" => insert(&mut local, isin, row),
            _ => {}
        }
    }

    let mut kite: Vec<(String, &Value)> = Vec::new();
    for r in kite_equity {
        if py_float_or_zero(r.get("quantity")).map_err(AppError::Invalid)? <= 0.0 {
            continue;
        }
        let isin = match r.get("isin") {
            Some(Value::String(s)) => s.trim().to_string(),
            Some(v) if truthy(v) => {
                return Err(AppError::Invalid(
                    "Kite holding isin is not a string".into(),
                ));
            }
            _ => String::new(),
        };
        if !isin.is_empty() {
            insert(&mut kite, isin, r);
        }
    }

    let mut out = Vec::new();
    for (isin, kite_row) in &kite {
        let kite_qty = py_float_or_zero(kite_row.get("quantity")).map_err(AppError::Invalid)?;
        let Some((_, local_row)) = local.iter().find(|(i, _)| i == isin) else {
            let symbol = kite_row
                .get("tradingsymbol")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(isin);
            out.push(KiteDiscrepancy {
                kind: "new_on_kite",
                symbol: symbol.to_string(),
                isin: isin.clone(),
                kite_qty: Some(fmt_qty(kite_qty)),
                local_qty: None,
            });
            continue;
        };
        let local_qty = to_f64(local_row.quantity);
        if (kite_qty - local_qty).abs() > QTY_TOLERANCE {
            out.push(KiteDiscrepancy {
                kind: "quantity_mismatch",
                symbol: local_symbol(local_row, isin),
                isin: isin.clone(),
                kite_qty: Some(fmt_qty(kite_qty)),
                local_qty: Some(fmt_qty(local_qty)),
            });
        }
    }
    for (isin, local_row) in &local {
        if !kite.iter().any(|(i, _)| i == isin) {
            out.push(KiteDiscrepancy {
                kind: "missing_from_kite",
                symbol: local_symbol(local_row, isin),
                isin: isin.clone(),
                kite_qty: None,
                local_qty: Some(fmt_qty(to_f64(local_row.quantity))),
            });
        }
    }
    Ok(out)
}

fn local_symbol(row: &HoldingRow, isin: &str) -> String {
    row.tradingsymbol
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| isin.to_string())
}

/// Python's `d[key] = value`: a new key goes last, an existing key keeps its place.
fn insert<T>(entries: &mut Vec<(String, T)>, key: String, value: T) {
    match entries.iter_mut().find(|(k, _)| *k == key) {
        Some(entry) => entry.1 = value,
        None => entries.push((key, value)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_qty_matches_python() {
        // Expected strings from `app.services.kite_reconcile._fmt_qty`.
        for (q, expected) in [
            (25.0, "25"),
            (24.5, "24.5"),
            (0.0, "0"),
            (1.23456, "1.2346"),
            (10.00005, "10"),
            (0.00015, "0.0001"),
            (100.1, "100.1"),
        ] {
            assert_eq!(fmt_qty(q), expected, "{q}");
        }
    }
}
