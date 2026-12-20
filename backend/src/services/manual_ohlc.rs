//! Manual OHLC CSV ingestion, ported from `app/services/manual_ohlc.py`: date + close rows for
//! instruments Kite's historical API cannot serve, upserted into `price_history`.

use chrono::NaiveDate;
use serde::Serialize;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::num::{exact_decimal, float_repr, py_float};
use crate::pycsv::{Dialect, decode_latin1, decode_utf8_sig, str_repr, tokenize};
use crate::time::{now_ist, py_strptime_date};

pub const DATE_FORMATS: [&str; 7] = [
    "%Y-%m-%d", "%d-%m-%Y", "%d/%m/%Y", "%Y/%m/%d", "%d-%b-%Y", "%d %b %Y", "%d-%B-%Y",
];
const DATE_HEADER_ALIASES: [&str; 4] = ["date", "trade_date", "timestamp", "day"];
const CLOSE_HEADER_ALIASES: [&str; 6] = [
    "close",
    "close price",
    "closing",
    "adj close",
    "adj_close",
    "adjusted close",
];
const MAX_REPORTED_ERRORS: usize = 20;

/// `_parse_date`: the first of `DATE_FORMATS` that parses the stripped text.
pub fn parse_date(text: &str) -> Option<NaiveDate> {
    let text = text.trim();
    DATE_FORMATS
        .iter()
        .find_map(|format| py_strptime_date(text, format))
}

/// `POST /api/v1/portfolio/upload-ohlc` response: always HTTP 200, like Python.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum IngestResult {
    Error {
        error: String,
    },
    Done {
        symbol: Option<String>,
        isin: Option<String>,
        rows_added: u64,
        rows_submitted: usize,
        rows_skipped: usize,
        errors: Vec<String>,
    },
}

fn tuple_repr(items: &[&str]) -> String {
    let inner: Vec<String> = items.iter().map(|s| str_repr(s)).collect();
    format!("({})", inner.join(", "))
}

/// The value DictReader would give for `key`: the last column with that header, or nothing when
/// the row is shorter than that column (`restval`).
fn dict_value<'a>(header: &[String], row: &'a [String], key: &str) -> Option<&'a str> {
    let column = header.iter().rposition(|h| h == key)?;
    row.get(column).map(String::as_str)
}

/// `ingest_csv`: parses a date + close CSV and inserts the rows into `price_history`, keeping
/// rows that already exist. Bad rows are reported (first 20), blank ones counted as skipped.
pub async fn ingest_csv(
    pool: &PgPool,
    instrument_id: i64,
    csv_bytes: &[u8],
) -> AppResult<IngestResult> {
    let Ok(id) = i32::try_from(instrument_id) else {
        return Err(AppError::Internal(format!(
            "instrument id {instrument_id} is out of range"
        )));
    };
    let instrument: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT tradingsymbol, isin FROM instruments WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    let Some((symbol, isin)) = instrument else {
        return Ok(IngestResult::Error {
            error: format!("Instrument id {instrument_id} not found"),
        });
    };

    let text = decode_utf8_sig(csv_bytes).unwrap_or_else(|_| decode_latin1(csv_bytes));
    let (records, error) = tokenize(&text, Dialect::PythonCsv);
    if error.is_some() {
        return Err(AppError::Internal(
            "new-line character seen in unquoted field".into(),
        ));
    }
    let mut records = records.into_iter().map(|r| r.fields);
    let header = records.next().unwrap_or_default();
    if header.is_empty() {
        return Ok(IngestResult::Error {
            error: "CSV appears empty or missing a header row".into(),
        });
    }

    let normalized: Vec<String> = header
        .iter()
        .map(|h| h.to_lowercase().trim().to_string())
        .collect();
    let find = |aliases: &[&str]| {
        aliases.iter().find_map(|alias| {
            normalized
                .iter()
                .rposition(|n| n == alias)
                .map(|i| header[i].clone())
        })
    };
    let (Some(date_col), Some(close_col)) =
        (find(&DATE_HEADER_ALIASES), find(&CLOSE_HEADER_ALIASES))
    else {
        let found: Vec<String> = header.iter().map(|h| str_repr(h)).collect();
        return Ok(IngestResult::Error {
            error: format!(
                "CSV must have a date column (one of {}) and a close column (one of {}). Found: [{}]",
                tuple_repr(&DATE_HEADER_ALIASES),
                tuple_repr(&CLOSE_HEADER_ALIASES),
                found.join(", ")
            ),
        });
    };

    let mut dates: Vec<NaiveDate> = Vec::new();
    let mut closes: Vec<String> = Vec::new();
    let mut skipped = 0;
    let mut errors: Vec<String> = Vec::new();
    for (i, row) in records.filter(|r| !r.is_empty()).enumerate() {
        let row_number = i + 2;
        let d_raw = dict_value(&header, &row, &date_col).unwrap_or("").trim();
        let c_raw = dict_value(&header, &row, &close_col)
            .unwrap_or("")
            .trim()
            .replace(',', "");
        if d_raw.is_empty() || c_raw.is_empty() {
            skipped += 1;
            continue;
        }
        let Some(date) = parse_date(d_raw) else {
            errors.push(format!("row {row_number}: unrecognised date '{d_raw}'"));
            continue;
        };
        let Some(close) = py_float(&c_raw) else {
            errors.push(format!("row {row_number}: invalid close '{c_raw}'"));
            continue;
        };
        if close <= 0.0 {
            errors.push(format!(
                "row {row_number}: non-positive close {}",
                float_repr(close)
            ));
            continue;
        }
        dates.push(date);
        closes.push(exact_decimal(close));
    }

    let mut rows_added = 0;
    if !dates.is_empty() {
        rows_added = sqlx::query(
            "INSERT INTO price_history (instrument_id, price_date, close, created_at) \
             SELECT $1, d, c, $4 FROM UNNEST($2::date[], $3::numeric[]) AS v(d, c) \
             ON CONFLICT (instrument_id, price_date) DO NOTHING",
        )
        .bind(id)
        .bind(&dates)
        .bind(&closes)
        .bind(now_ist())
        .execute(pool)
        .await?
        .rows_affected();
    }

    Ok(IngestResult::Done {
        symbol,
        isin,
        rows_added,
        rows_submitted: dates.len(),
        rows_skipped: skipped,
        errors: errors.into_iter().take(MAX_REPORTED_ERRORS).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_date_tries_formats_in_python_order() {
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day);
        for (text, expected) in [
            ("2024-03-21", d(2024, 3, 21)),
            (" 21-03-2024 ", d(2024, 3, 21)),
            ("21/03/2024", d(2024, 3, 21)),
            ("2024/03/21", d(2024, 3, 21)),
            ("21-Mar-2024", d(2024, 3, 21)),
            ("21 Mar 2024", d(2024, 3, 21)),
            ("21-March-2024", d(2024, 3, 21)),
            ("03/21/2024", None),
            ("21/03/24", None),
            ("", None),
        ] {
            assert_eq!(parse_date(text), expected, "{text:?}");
        }
    }

    #[test]
    fn dict_value_follows_dictreader() {
        let header: Vec<String> = ["date", "close", "date"].map(String::from).to_vec();
        let full: Vec<String> = ["d1", "c1", "d2"].map(String::from).to_vec();
        let short: Vec<String> = ["d1", "c1"].map(String::from).to_vec();
        assert_eq!(dict_value(&header, &full, "date"), Some("d2"));
        assert_eq!(dict_value(&header, &short, "date"), None);
        assert_eq!(dict_value(&header, &short, "close"), Some("c1"));
        assert_eq!(dict_value(&header, &short, "open"), None);
    }

    #[test]
    fn missing_column_message_uses_python_tuple_repr() {
        assert_eq!(
            tuple_repr(&DATE_HEADER_ALIASES),
            "('date', 'trade_date', 'timestamp', 'day')"
        );
    }
}
