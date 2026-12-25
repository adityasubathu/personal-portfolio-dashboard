use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

#[derive(Debug, Serialize)]
pub struct TradeRow {
    pub id: i32,
    pub instrument_id: i32,
    pub symbol: Option<String>,
    pub isin: Option<String>,
    pub trade_date: String,
    pub trade_type: String,
    pub quantity: f64,
    pub price: f64,
    pub amount: Option<f64>,
    pub brokerage: f64,
    pub exchange: Option<String>,
    pub segment: Option<String>,
    pub notes: Option<String>,
    pub source: String,
    pub import_batch_id: Option<String>,
    pub order_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TradeOrderRow {
    pub order_id: String,
    pub instrument_id: i32,
    pub symbol: Option<String>,
    pub isin: Option<String>,
    pub trade_date: String,
    pub trade_type: String,
    pub quantity: f64,
    pub price: f64,
    pub amount: f64,
    pub exchange: Option<String>,
    pub segment: Option<String>,
    pub source: String,
    pub trades: Vec<TradeRow>,
}

#[derive(Debug, Serialize)]
pub struct TradesListResponse {
    pub rows: Vec<TradeOrderRow>,
    pub page: i64,
    pub per_page: i64,
    pub total: i64,
    pub total_pages: i64,
    pub q: String,
}

#[derive(Debug, Serialize)]
pub struct ImportBatch {
    pub id: i32,
    pub batch_id: String,
    pub filename: Option<String>,
    pub imported_at: String,
    pub row_count: Option<i32>,
    pub success_count: Option<i32>,
    pub error_count: Option<i32>,
}

/// One failed row of an imported file; row 0 is a file that could not be read.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ImportError {
    pub row: i64,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct ImportFileResult {
    pub filename: String,
    pub batch_id: String,
    pub row_count: i64,
    pub success_count: i64,
    pub errors: Vec<ImportError>,
}

/// An import's violation as the `Violation` response model validates it: Python's model rejects
/// a NULL instrument id or symbol (500).
#[derive(Debug, Serialize)]
pub struct ImportViolation {
    pub instrument_id: i32,
    pub tradingsymbol: String,
    pub isin: Option<String>,
    pub instrument_type: String,
    pub total_buy: f64,
    pub total_sell: f64,
    pub net: f64,
}

/// `POST /api/v1/trades/import` response (`ImportResponse`).
#[derive(Debug, Serialize)]
pub struct ImportResponse {
    pub results: Vec<ImportFileResult>,
    pub holdings_count: i64,
    pub violations: Vec<ImportViolation>,
}

/// One row of `GET /api/v1/trades/discrepancies`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuantityDiscrepancy {
    pub instrument_id: i32,
    pub tradingsymbol: String,
    pub isin: Option<String>,
    pub instrument_type: String,
    pub total_buy: f64,
    pub total_sell: f64,
    pub net: f64,
    pub unmatched_sell: f64,
    pub first_unmatched_sell_date: String,
}

/// An instrument whose total SELL quantity exceeds its BUY quantity. `instrument_id` is NULL for
/// trades without an instrument; `tradingsymbol` is `#<id>` when the instrument is missing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Violation {
    pub instrument_id: Option<i32>,
    pub tradingsymbol: Option<String>,
    pub isin: Option<String>,
    pub instrument_type: String,
    pub total_buy: f64,
    pub total_sell: f64,
    pub net: f64,
}

/// `POST /api/v1/trades/split-credit` response.
#[derive(Debug, Serialize)]
pub struct SplitCreditResponse {
    pub violations: Vec<Violation>,
}

/// `DELETE /api/v1/trades/import/{batch_id}` response.
#[derive(Debug, Serialize)]
pub struct RollbackResponse {
    pub ok: bool,
    pub batch_id: String,
}

/// Form body of `POST /api/v1/trades/split-credit` (urlencoded, as the frontend sends it).
#[derive(Debug, Deserialize)]
pub struct SplitCreditForm {
    pub instrument_id: i32,
    pub trade_date: NaiveDate,
    pub quantity: f64,
}

/// Query string of `GET /api/v1/trades`, validated like the FastAPI `Query(..)` bounds.
#[derive(Debug, Deserialize)]
pub struct TradesQuery {
    #[serde(default = "default_page")]
    pub page: i64,
    #[serde(default = "default_per_page")]
    pub per_page: i64,
    #[serde(default)]
    pub q: String,
}

fn default_page() -> i64 {
    1
}

fn default_per_page() -> i64 {
    50
}

impl TradesQuery {
    pub fn validate(&self) -> AppResult<()> {
        if self.page < 1 {
            return Err(AppError::Unprocessable(
                "page: Input should be greater than or equal to 1".into(),
            ));
        }
        if !(1..=200).contains(&self.per_page) {
            return Err(AppError::Unprocessable(
                "per_page: Input should be between 1 and 200".into(),
            ));
        }
        if self.q.chars().count() > 50 {
            return Err(AppError::Unprocessable(
                "q: String should have at most 50 characters".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(page: i64, per_page: i64, q: &str) -> TradesQuery {
        TradesQuery {
            page,
            per_page,
            q: q.into(),
        }
    }

    #[test]
    fn accepts_values_inside_fastapi_bounds() {
        assert!(query(1, 1, "").validate().is_ok());
        assert!(query(999, 200, &"a".repeat(50)).validate().is_ok());
        assert!(query(1, 50, &"é".repeat(50)).validate().is_ok());
    }

    #[test]
    fn rejects_values_outside_fastapi_bounds() {
        for bad in [
            query(0, 50, ""),
            query(1, 0, ""),
            query(1, 201, ""),
            query(1, 50, &"a".repeat(51)),
        ] {
            assert!(
                matches!(bad.validate(), Err(AppError::Unprocessable(_))),
                "{bad:?}"
            );
        }
    }
}
