//! Trade CSV import, ported from `app/services/csv_importer.py`. Python reads the file with
//! `pandas.read_csv` and normalises one of three layouts; this module reproduces the parts of
//! pandas 3.0 that the importer depends on (blank-line skipping, column type inference, `NaN`,
//! `fillna`, `astype(str)`, the `.str` accessor) on top of `pycsv::tokenize`:
//!   1. Kite tradebook, legacy layout: Title-Case columns (`Trade Date`, `Quantity Str`),
//!      DD/MM/YY dates, ₹-prefixed prices.
//!   2. Kite tradebook, current layout: lowercase columns (`trade_date`, `quantity`), ISO dates;
//!      EQ, EQX and MF exports share it.
//!   3. Generic CSV (`GET /api/v1/trades/template`), with tolerant column names.

use chrono::NaiveDate;
use sqlx::{PgConnection, PgPool};

use crate::error::{AppError, AppResult};
use crate::num::{exact_decimal, float_repr, py_float, py_round};
use crate::pycsv::{Dialect, TokenizeError, decode_utf8_sig, str_repr, tokenize};
use crate::schemas::trades::{ImportError, ImportFileResult};
use crate::services::instrument_registry::{find_or_create, infer_instrument_type};
use crate::time::{now_ist, py_strptime_date};

/// pandas' default `na_values`: a field equal to one of these (quoted or not) is `NaN`.
const NA_VALUES: [&str; 19] = [
    "", "#N/A", "#N/A N/A", "#NA", "-1.#IND", "-1.#QNAN", "-NaN", "-nan", "1.#IND", "1.#QNAN",
    "<NA>", "N/A", "NA", "NULL", "NaN", "None", "n/a", "nan", "null",
];

/// One pandas cell. `Int` keeps the canonical decimal digits, so ids wider than `i64` survive.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Na,
    Text(String),
    Int(String),
    Float(f64),
    Bool(bool),
}

impl Value {
    /// Python's `str(value)`.
    fn py_str(&self) -> String {
        match self {
            Value::Na => "nan".into(),
            Value::Text(s) | Value::Int(s) => s.clone(),
            Value::Float(x) => float_repr(*x),
            Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        }
    }
}

/// pandas column dtype after inference. `Object` holds mixed values (after `fillna` on a numeric
/// column, or booleans with blanks); `.str` works on `Str` and `Object` only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dtype {
    Str,
    Int,
    Float,
    Bool,
    Object,
}

#[derive(Debug, Clone, PartialEq)]
struct Column {
    dtype: Dtype,
    values: Vec<Value>,
}

/// pandas' integer conversion: optional surrounding spaces, an optional sign, digits.
fn canonical_int(raw: &str) -> Option<String> {
    let text = raw.trim_matches([' ', '\t']);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let trimmed = digits.trim_start_matches('0');
    Some(match (trimmed.is_empty(), negative) {
        (true, _) => "0".into(),
        (false, true) => format!("-{trimmed}"),
        (false, false) => trimmed.into(),
    })
}

/// pandas' float conversion: decimal literals and `inf`/`infinity` (signed, any case); no
/// underscores and no `nan` spellings (those not in `NA_VALUES` stay text).
fn pandas_float(raw: &str) -> Option<f64> {
    let text = raw.trim_matches([' ', '\t']);
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    if text.contains('_') || unsigned.eq_ignore_ascii_case("nan") {
        return None;
    }
    py_float(text)
}

impl Column {
    /// `read_csv` type inference over one column of raw fields (`None` = missing field).
    fn infer(raw: Vec<Option<String>>) -> Column {
        let cells: Vec<Option<String>> = raw
            .into_iter()
            .map(|f| f.filter(|s| !NA_VALUES.contains(&s.as_str())))
            .collect();
        if cells.is_empty() {
            return Column {
                dtype: Dtype::Object,
                values: Vec::new(),
            };
        }
        let has_na = cells.iter().any(Option::is_none);
        let present = || cells.iter().flatten();
        if present().all(|s| canonical_int(s).is_some()) {
            let values = cells
                .iter()
                .map(|c| match c {
                    None => Value::Na,
                    Some(s) if has_na => Value::Float(
                        canonical_int(s)
                            .and_then(|i| i.parse().ok())
                            .unwrap_or(f64::NAN),
                    ),
                    Some(s) => Value::Int(canonical_int(s).unwrap_or_default()),
                })
                .collect();
            let dtype = if has_na { Dtype::Float } else { Dtype::Int };
            return Column { dtype, values };
        }
        if present().all(|s| pandas_float(s).is_some()) {
            let values = cells
                .iter()
                .map(|c| {
                    c.as_deref()
                        .and_then(pandas_float)
                        .map_or(Value::Na, Value::Float)
                })
                .collect();
            return Column {
                dtype: Dtype::Float,
                values,
            };
        }
        let as_bool = |s: &str| match s {
            "True" | "TRUE" | "true" => Some(true),
            "False" | "FALSE" | "false" => Some(false),
            _ => None,
        };
        if present().all(|s| as_bool(s).is_some()) {
            let values = cells
                .iter()
                .map(|c| {
                    c.as_deref()
                        .and_then(as_bool)
                        .map_or(Value::Na, Value::Bool)
                })
                .collect();
            let dtype = if has_na { Dtype::Object } else { Dtype::Bool };
            return Column { dtype, values };
        }
        Column {
            dtype: Dtype::Str,
            values: cells
                .into_iter()
                .map(|c| c.map_or(Value::Na, Value::Text))
                .collect(),
        }
    }

    fn constant(value: Value, len: usize) -> Column {
        let dtype = match value {
            Value::Text(_) => Dtype::Str,
            Value::Float(_) => Dtype::Float,
            _ => Dtype::Object,
        };
        Column {
            dtype,
            values: vec![value; len],
        }
    }

    /// `.str.<method>()`: text is transformed, anything else becomes `NaN`. Raises on a column
    /// that is neither text nor object, like pandas' `AttributeError`.
    fn str_map(&self, f: impl Fn(&str) -> String) -> Result<Column, String> {
        if !matches!(self.dtype, Dtype::Str | Dtype::Object) {
            return Err("Can only use .str accessor with string values".into());
        }
        let values = self
            .values
            .iter()
            .map(|v| match v {
                Value::Text(s) => Value::Text(f(s)),
                _ => Value::Na,
            })
            .collect();
        Ok(Column {
            dtype: Dtype::Str,
            values,
        })
    }

    fn str_strip(&self) -> Result<Column, String> {
        self.str_map(|s| s.trim().to_string())
    }

    fn str_upper(&self) -> Result<Column, String> {
        self.str_map(str::to_uppercase)
    }

    /// `.fillna(fill)`: a numeric column only changes dtype when something was filled.
    fn fillna(&self, fill: Value) -> Column {
        if !self.values.contains(&Value::Na) {
            return self.clone();
        }
        let dtype = match (self.dtype, &fill) {
            (Dtype::Str, Value::Text(_)) => Dtype::Str,
            (Dtype::Float, Value::Float(_)) => Dtype::Float,
            _ => Dtype::Object,
        };
        let values = self
            .values
            .iter()
            .map(|v| {
                if *v == Value::Na {
                    fill.clone()
                } else {
                    v.clone()
                }
            })
            .collect();
        Column { dtype, values }
    }

    /// `.astype(str)` in pandas 3: values become their `str()`, missing values stay `NaN`.
    fn astype_str(&self) -> Column {
        let values = self
            .values
            .iter()
            .map(|v| match v {
                Value::Na => Value::Na,
                other => Value::Text(other.py_str()),
            })
            .collect();
        Column {
            dtype: Dtype::Str,
            values,
        }
    }
}

/// A parsed CSV: stripped column names and their columns.
struct Frame {
    names: Vec<String>,
    columns: Vec<Column>,
    len: usize,
}

/// Why a file produced no rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseFailure {
    /// Decoding or tokenizing failed: Python reports it as the file's only error, row 0.
    Load(String),
    /// Normalisation raised: Python lets the exception escape, so the request is a 500.
    Normalize(String),
}

/// pandas' `dedup_names`: a repeated name becomes `name.1`, `name.2`, ...
fn dedup_names(names: Vec<String>) -> Vec<String> {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let mut col = name;
        let mut cur = counts.get(&col).copied().unwrap_or(0);
        while cur > 0 {
            counts.insert(col.clone(), cur + 1);
            col = format!("{col}.{cur}");
            cur = counts.get(&col).copied().unwrap_or(0);
        }
        counts.insert(col.clone(), cur + 1);
        out.push(col);
    }
    out
}

impl Frame {
    /// `_load_dataframe`: decode `utf-8-sig`, normalise line endings, `pd.read_csv`, strip names.
    fn load(content: &[u8]) -> Result<Frame, ParseFailure> {
        let text = decode_utf8_sig(content).map_err(ParseFailure::Load)?;
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let (records, error) = tokenize(text, Dialect::Pandas);
        let mut records = records.into_iter();
        let Some(header) = records.next() else {
            return Err(match error {
                Some(TokenizeError::EofInString { row }) => ParseFailure::Load(format!(
                    "Error tokenizing data. C error: EOF inside string starting at row {row}"
                )),
                _ => ParseFailure::Load("No columns to parse from file".into()),
            });
        };
        let width = header.fields.len();
        let names: Vec<String> = header
            .fields
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                if name.is_empty() {
                    format!("Unnamed: {i}")
                } else {
                    name
                }
            })
            .collect();
        let names: Vec<String> = dedup_names(names)
            .iter()
            .map(|n| n.trim().to_string())
            .collect();

        let mut rows: Vec<Vec<String>> = Vec::new();
        for record in records {
            if record.fields.len() > width {
                if rows.is_empty() && record.fields.len() == width + 1 {
                    return Err(ParseFailure::Normalize(
                        "an implicit index column (one more field than the header) is not supported".into(),
                    ));
                }
                return Err(ParseFailure::Load(format!(
                    "Error tokenizing data. C error: Expected {width} fields in line {}, saw {}\n",
                    record.line + 1,
                    record.fields.len()
                )));
            }
            rows.push(record.fields);
        }
        if let Some(TokenizeError::EofInString { row }) = error {
            return Err(ParseFailure::Load(format!(
                "Error tokenizing data. C error: EOF inside string starting at row {row}"
            )));
        }

        let len = rows.len();
        let columns = (0..width)
            .map(|j| Column::infer(rows.iter().map(|r| r.get(j).cloned()).collect()))
            .collect();
        Ok(Frame {
            names,
            columns,
            len,
        })
    }

    fn has(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }

    /// `df[name]`; a missing or duplicated name raises.
    fn col(&self, name: &str) -> Result<&Column, String> {
        let mut matches = self.names.iter().enumerate().filter(|(_, n)| *n == name);
        match (matches.next(), matches.next()) {
            (Some((i, _)), None) => Ok(&self.columns[i]),
            (Some(_), Some(_)) => Err(format!("duplicate column {name:?}")),
            (None, _) => Err(format!("missing column {name:?}")),
        }
    }

    /// `df.get(name, pd.Series([default] * len(df)))`.
    fn get_or(&self, name: &str, default: &str) -> Result<Column, String> {
        if self.has(name) {
            self.col(name).cloned()
        } else {
            Ok(Column::constant(Value::Text(default.into()), self.len))
        }
    }

    /// `_col_map(df)(*names)`: the column whose lower-cased, space→underscore name matches the
    /// first of `names` that exists (later columns win a tie, like the dict Python builds).
    fn find(&self, names: &[&str]) -> Option<&str> {
        let keys: Vec<String> = self
            .names
            .iter()
            .map(|n| n.to_lowercase().replace(' ', "_"))
            .collect();
        names.iter().find_map(|wanted| {
            keys.iter()
                .rposition(|k| k == &wanted.to_lowercase())
                .map(|i| self.names[i].as_str())
        })
    }

    fn find_required(&self, names: &[&str]) -> Result<&str, String> {
        self.find(names)
            .ok_or_else(|| format!("None of {names:?} found in CSV columns"))
    }
}

/// One canonical row after normalisation. Text fields are `None` where pandas holds `NaN`.
#[derive(Debug, Clone, PartialEq)]
pub struct NormRow {
    pub trade_date: NaiveDate,
    pub trade_type: Option<String>,
    pub symbol: Option<String>,
    pub isin: Option<String>,
    pub exchange: Option<String>,
    pub segment: Option<String>,
    pub series: Option<String>,
    pub quantity: f64,
    pub price: f64,
    /// The cell `float(row["brokerage"] or 0)` reads: text, a number or a bool.
    pub brokerage: Value,
    /// `str(row["notes"])`.
    pub notes: String,
    /// `str(row["order_id"])`.
    pub order_id: String,
}

fn text_values(column: &Column) -> Vec<Option<String>> {
    column
        .values
        .iter()
        .map(|v| match v {
            Value::Text(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

fn parse_each<T>(
    column: &Column,
    parse: impl Fn(&str) -> Option<T>,
    what: &str,
) -> Result<Vec<T>, String> {
    column
        .values
        .iter()
        .map(|v| {
            let raw = v.py_str();
            parse(raw.trim()).ok_or_else(|| format!("Cannot parse {what}: {raw:?}"))
        })
        .collect()
}

/// `_parse_date_dmy`.
fn parse_date_dmy(text: &str) -> Option<NaiveDate> {
    ["%d/%m/%y", "%d/%m/%Y"]
        .iter()
        .find_map(|format| py_strptime_date(text, format))
}

/// `_parse_date_flexible`.
fn parse_date_flexible(text: &str) -> Option<NaiveDate> {
    ["%Y-%m-%d", "%d/%m/%Y", "%d/%m/%y", "%d-%m-%Y", "%d-%m-%y"]
        .iter()
        .find_map(|format| py_strptime_date(text, format))
}

/// `_parse_price`: drop `₹`, commas and whitespace, then `float()`.
fn parse_price(text: &str) -> Option<f64> {
    let cleaned: String = text
        .chars()
        .filter(|c| *c != '₹' && *c != ',' && !c.is_whitespace())
        .collect();
    py_float(&cleaned)
}

/// `_parse_quantity`: drop commas, then `float()`.
fn parse_quantity(text: &str) -> Option<f64> {
    py_float(&text.replace(',', ""))
}

/// Assembles the canonical rows from normalised columns (all of length `len`).
#[allow(clippy::too_many_arguments)]
fn assemble(
    len: usize,
    dates: Vec<NaiveDate>,
    trade_type: Column,
    symbol: Column,
    isin: Column,
    exchange: Column,
    segment: Column,
    series: Column,
    quantity: Vec<f64>,
    price: Vec<f64>,
    brokerage: Column,
    notes: Column,
    order_id: Column,
) -> Vec<NormRow> {
    let (tt, sym, isin, exch, seg, ser) = (
        text_values(&trade_type),
        text_values(&symbol),
        text_values(&isin),
        text_values(&exchange),
        text_values(&segment),
        text_values(&series),
    );
    (0..len)
        .map(|i| NormRow {
            trade_date: dates[i],
            trade_type: tt[i].clone(),
            symbol: sym[i].clone(),
            isin: isin[i].clone(),
            exchange: exch[i].clone(),
            segment: seg[i].clone(),
            series: ser[i].clone(),
            quantity: quantity[i],
            price: price[i],
            brokerage: brokerage.values[i].clone(),
            notes: notes.values[i].py_str(),
            order_id: order_id.values[i].py_str(),
        })
        .collect()
}

/// `_normalize_kite_legacy`.
fn normalize_kite_legacy(df: &Frame) -> Result<Vec<NormRow>, String> {
    let n = df.len;
    let dates = parse_each(df.col("Trade Date")?, parse_date_dmy, "date")?;
    let trade_type = df.col("Trade Type")?.str_upper()?.str_strip()?;
    let symbol = df.col("Symbol")?.str_strip()?;
    let isin = df
        .col("ISIN")?
        .str_strip()?
        .fillna(Value::Text(String::new()));
    let exchange = df.col("Exchange")?.str_strip()?;
    let segment = df.col("Segment")?.str_strip()?;
    let series = df
        .col("Series")?
        .fillna(Value::Text(String::new()))
        .str_strip()?;
    let quantity = parse_each(df.col("Quantity Str")?, parse_quantity, "quantity")?;
    let price = parse_each(df.col("Price")?, parse_price, "price")?;
    let order_id = df
        .get_or("Order ID", "")?
        .fillna(Value::Text(String::new()))
        .astype_str()
        .str_strip()?;
    Ok(assemble(
        n,
        dates,
        trade_type,
        symbol,
        isin,
        exchange,
        segment,
        series,
        quantity,
        price,
        Column::constant(Value::Float(0.0), n),
        Column::constant(Value::Text(String::new()), n),
        order_id,
    ))
}

/// `_normalize_kite_current`.
fn normalize_kite_current(df: &Frame) -> Result<Vec<NormRow>, String> {
    let n = df.len;
    let filled = |name: &str, default: &str| -> Result<Column, String> {
        df.get_or(name, default)?
            .fillna(Value::Text(default.into()))
            .astype_str()
            .str_strip()
    };
    let dates = parse_each(df.col("trade_date")?, parse_date_flexible, "date")?;
    let trade_type = df
        .col("trade_type")?
        .astype_str()
        .str_upper()?
        .str_strip()?;
    let symbol = df.col("symbol")?.astype_str().str_strip()?;
    let isin = filled("isin", "")?;
    let mut exchange = filled("exchange", "NSE")?;
    for v in &mut exchange.values {
        if *v == Value::Text("UNKNOWN".into()) {
            *v = Value::Text(String::new());
        }
    }
    let segment = filled("segment", "EQ")?;
    let series = filled("series", "")?;
    let quantity = parse_each(df.col("quantity")?, parse_quantity, "quantity")?;
    let price = parse_each(df.col("price")?, parse_price, "price")?;
    let order_id = filled("order_id", "")?;
    Ok(assemble(
        n,
        dates,
        trade_type,
        symbol,
        isin,
        exchange,
        segment,
        series,
        quantity,
        price,
        Column::constant(Value::Float(0.0), n),
        Column::constant(Value::Text(String::new()), n),
        order_id,
    ))
}

/// `_normalize_generic`: every template column is required except `order_id`.
fn normalize_generic(df: &Frame) -> Result<Vec<NormRow>, String> {
    let n = df.len;
    let dates = parse_each(
        df.col(df.find_required(&["date", "trade_date"])?)?,
        parse_date_flexible,
        "date",
    )?;
    let trade_type = df
        .col(df.find_required(&["type", "trade_type"])?)?
        .str_upper()?
        .str_strip()?;
    let symbol = df.col(df.find_required(&["symbol"])?)?.str_strip()?;
    let isin = df
        .col(df.find_required(&["isin"])?)?
        .fillna(Value::Text(String::new()))
        .str_strip()?;
    let exchange = df
        .col(df.find_required(&["exchange"])?)?
        .fillna(Value::Text("NSE".into()))
        .str_strip()?;
    let segment = df
        .col(df.find_required(&["segment"])?)?
        .fillna(Value::Text("EQ".into()))
        .str_strip()?;
    let quantity = parse_each(
        df.col(df.find_required(&["quantity", "qty"])?)?,
        parse_quantity,
        "quantity",
    )?;
    let price = parse_each(
        df.col(df.find_required(&["price", "nav"])?)?,
        parse_price,
        "price",
    )?;
    let brokerage = df
        .col(df.find_required(&["brokerage"])?)?
        .fillna(Value::Float(0.0));
    let notes = df
        .col(df.find_required(&["notes"])?)?
        .fillna(Value::Text(String::new()));
    let order_id = match df.find(&["order_id"]) {
        Some(name) => df
            .col(name)?
            .fillna(Value::Text(String::new()))
            .astype_str()
            .str_strip()?,
        None => Column::constant(Value::Text(String::new()), n),
    };
    Ok(assemble(
        n,
        dates,
        trade_type,
        symbol,
        isin,
        exchange,
        segment,
        Column::constant(Value::Text(String::new()), n),
        quantity,
        price,
        brokerage,
        notes,
        order_id,
    ))
}

/// Reads a tradebook file into canonical rows (`_load_dataframe` + format detection +
/// normalisation).
pub fn parse_tradebook(content: &[u8]) -> Result<Vec<NormRow>, ParseFailure> {
    let df = Frame::load(content)?;
    let rows = if df.has("Trade Date") || df.has("Quantity Str") {
        normalize_kite_legacy(&df)
    } else if ["trade_date", "trade_type", "symbol", "quantity"]
        .iter()
        .all(|c| df.has(c))
    {
        normalize_kite_current(&df)
    } else {
        normalize_generic(&df)
    };
    rows.map_err(ParseFailure::Normalize)
}

/// Why one row was not imported.
enum RowFailure {
    /// Python raised inside the row's `try`: recorded in `errors`, the import goes on.
    Row(String),
    /// A database statement failed (or would, in Python): the file is rolled back and the
    /// request fails, as Python's failed flush/commit does.
    Fatal(AppError),
}

impl From<AppError> for RowFailure {
    fn from(err: AppError) -> Self {
        RowFailure::Fatal(err)
    }
}

impl From<sqlx::Error> for RowFailure {
    fn from(err: sqlx::Error) -> Self {
        RowFailure::Fatal(err.into())
    }
}

fn fatal(message: &str) -> RowFailure {
    RowFailure::Fatal(AppError::Internal(message.into()))
}

const NAN_UPPER: &str = "'float' object has no attribute 'upper'";
const NAN_STARTSWITH: &str = "'float' object has no attribute 'startswith'";

/// `float(row["brokerage"] or 0)`.
fn brokerage_value(value: &Value) -> Result<f64, String> {
    match value {
        Value::Text(s) if s.is_empty() => Ok(0.0),
        Value::Text(s) => {
            py_float(s).ok_or_else(|| format!("could not convert string to float: {}", str_repr(s)))
        }
        Value::Float(x) => Ok(*x),
        Value::Int(s) => Ok(s.parse().unwrap_or(f64::NAN)),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Na => Ok(f64::NAN),
    }
}

/// `_insert_row`, with Python's failure points in Python's order: `infer_instrument_type` and
/// `find_or_create` raise on a `NaN` symbol or ISIN (row errors), a `NaN` that reaches SQL fails
/// the statement (fatal), `float()` on the brokerage raises (row error, after the instrument was
/// created), and a `NaN` trade type or segment fails the trade's insert (fatal).
async fn insert_row(
    conn: &mut PgConnection,
    row: &NormRow,
    batch_id: &str,
) -> Result<(), RowFailure> {
    let segment = row.segment.as_deref();
    let series = row.series.as_deref();
    let isin_is_nan = row.isin.is_none();
    let isin = row.isin.as_deref().filter(|i| !i.is_empty());
    let returns_before_isin = segment == Some("MF")
        || matches!(series, Some("BE" | "GB" | "GS"))
        || segment == Some("BOND");
    if !returns_before_isin {
        if isin_is_nan {
            return Err(RowFailure::Row(NAN_STARTSWITH.into()));
        }
        let etf = isin.is_some_and(|i| i.starts_with("INF")) && segment == Some("EQ");
        if !etf && row.symbol.is_none() {
            return Err(RowFailure::Row(NAN_UPPER.into()));
        }
    }
    let Some(symbol) = row.symbol.as_deref() else {
        return Err(RowFailure::Row(NAN_UPPER.into()));
    };
    if isin_is_nan {
        return Err(fatal("NaN ISIN bound to a query"));
    }
    let exchange = match row.exchange.as_deref() {
        Some("") => None,
        Some(e) => Some(e),
        None => return Err(fatal("NaN exchange bound to a query")),
    };
    let instrument_type = infer_instrument_type(segment, series, isin, Some(symbol));
    let instrument_id = match find_or_create(
        conn,
        isin,
        Some(symbol),
        exchange,
        instrument_type,
        Some(symbol),
    )
    .await?
    {
        Ok(id) => id,
        Err(multiple) => return Err(RowFailure::Row(multiple.to_string())),
    };

    let brokerage = brokerage_value(&row.brokerage).map_err(RowFailure::Row)?;
    let (Some(trade_type), Some(segment)) = (row.trade_type.as_deref(), segment) else {
        return Err(fatal("NaN trade type or segment in a trade"));
    };
    if !(row.quantity.is_finite() && row.price.is_finite() && brokerage.is_finite()) {
        return Err(fatal("non-finite quantity, price or brokerage"));
    }
    sqlx::query(
        "INSERT INTO trades (instrument_id, trade_date, trade_type, quantity, price, amount, \
         brokerage, exchange, segment, notes, source, import_batch_id, order_id, created_at) \
         VALUES ($1, $2, $3, $4::numeric, $5::numeric, $6::numeric, $7::numeric, $8, $9, $10, \
         'CSV_IMPORT', $11, $12, $13)",
    )
    .bind(instrument_id)
    .bind(row.trade_date)
    .bind(trade_type)
    .bind(exact_decimal(row.quantity))
    .bind(exact_decimal(row.price))
    .bind(exact_decimal(py_round(row.quantity * row.price, 6)))
    .bind(exact_decimal(brokerage))
    .bind(exchange)
    .bind(segment)
    .bind(Some(row.notes.as_str()).filter(|n| !n.is_empty()))
    .bind(batch_id)
    .bind(Some(row.order_id.as_str()).filter(|o| !o.is_empty()))
    .bind(now_ist())
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Python's `json.dumps(errors)`: `", "` and `": "` separators, non-ASCII escaped.
fn errors_json(errors: &[ImportError]) -> String {
    fn string(s: &str) -> String {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                c if (c as u32) < 0x20 || (c as u32) >= 0x80 => {
                    let mut buf = [0u16; 2];
                    for unit in c.encode_utf16(&mut buf) {
                        out.push_str(&format!("\\u{unit:04x}"));
                    }
                }
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }
    let items: Vec<String> = errors
        .iter()
        .map(|e| {
            format!(
                "{{\"row\": {}, \"message\": {}}}",
                e.row,
                string(&e.message)
            )
        })
        .collect();
    format!("[{}]", items.join(", "))
}

/// `import_csv`: one file in one transaction. A file that cannot be read returns its row-0
/// error without touching the database; rows that fail are listed in `errors`; the import is
/// logged in `csv_import_log`.
pub async fn import_csv(
    pool: &PgPool,
    content: &[u8],
    filename: &str,
) -> AppResult<ImportFileResult> {
    let batch_id = uuid::Uuid::new_v4().to_string();
    let rows = match parse_tradebook(content) {
        Ok(rows) => rows,
        Err(ParseFailure::Load(message)) => {
            return Ok(ImportFileResult {
                filename: filename.to_string(),
                batch_id,
                row_count: 0,
                success_count: 0,
                errors: vec![ImportError { row: 0, message }],
            });
        }
        Err(ParseFailure::Normalize(message)) => return Err(AppError::Internal(message)),
    };

    let mut tx = pool.begin().await?;
    let mut success_count = 0;
    let mut errors = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        match insert_row(&mut tx, row, &batch_id).await {
            Ok(()) => success_count += 1,
            Err(RowFailure::Row(message)) => errors.push(ImportError {
                row: i as i64 + 2,
                message,
            }),
            Err(RowFailure::Fatal(err)) => return Err(err),
        }
    }
    let row_count = rows.len() as i64;
    sqlx::query(
        "INSERT INTO csv_import_log (batch_id, filename, imported_at, row_count, success_count, \
         error_count, errors_json) VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&batch_id)
    .bind(filename)
    .bind(now_ist())
    .bind(row_count as i32)
    .bind(success_count as i32)
    .bind(errors.len() as i32)
    .bind((!errors.is_empty()).then(|| errors_json(&errors)))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(ImportFileResult {
        filename: filename.to_string(),
        batch_id,
        row_count,
        success_count,
        errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_inference_matches_pandas() {
        for (raw, expected) in [
            (" 5 ", Some("5")),
            ("+5", Some("5")),
            ("-0", Some("0")),
            ("00123", Some("123")),
            ("-007", Some("-7")),
            ("99999999999999999999", Some("99999999999999999999")),
            ("1.0", None),
            ("1_000", None),
            ("", None),
        ] {
            assert_eq!(canonical_int(raw).as_deref(), expected, "{raw:?}");
        }
    }

    #[test]
    fn float_inference_rejects_nan_spellings_and_underscores() {
        assert_eq!(pandas_float("+inf"), Some(f64::INFINITY));
        assert_eq!(pandas_float("-Infinity"), Some(f64::NEG_INFINITY));
        assert_eq!(pandas_float(" 1e2 "), Some(100.0));
        assert_eq!(pandas_float("NAN"), None);
        assert_eq!(pandas_float("+nan"), None);
        assert_eq!(pandas_float("1_0"), None);
    }

    #[test]
    fn columns_infer_like_read_csv() {
        let col =
            |raw: &[Option<&str>]| Column::infer(raw.iter().map(|c| c.map(String::from)).collect());
        assert_eq!(col(&[Some("1"), Some("2")]).dtype, Dtype::Int);
        assert_eq!(
            col(&[Some("1"), None]).values,
            vec![Value::Float(1.0), Value::Na]
        );
        assert_eq!(col(&[Some("NA"), Some("")]).dtype, Dtype::Float);
        assert_eq!(col(&[Some("TRUE"), Some("false")]).dtype, Dtype::Bool);
        assert_eq!(col(&[Some("True"), None]).dtype, Dtype::Object);
        assert_eq!(col(&[Some(" true"), None]).dtype, Dtype::Str);
        assert_eq!(col(&[Some("1.5"), Some("inf")]).dtype, Dtype::Float);
        assert_eq!(col(&[]).dtype, Dtype::Object);
    }

    #[test]
    fn dedup_names_matches_pandas() {
        let names = |raw: &[&str]| dedup_names(raw.iter().map(|s| s.to_string()).collect());
        assert_eq!(names(&["x", "y", "x", "x"]), vec!["x", "y", "x.1", "x.2"]);
    }

    #[test]
    fn fillna_then_astype_str_matches_pandas() {
        let ids = Column::infer(vec![Some("676421186".into()), None]);
        let out = ids.fillna(Value::Text(String::new())).astype_str();
        assert_eq!(
            out.values,
            vec![
                Value::Text("676421186.0".into()),
                Value::Text(String::new())
            ]
        );
        let blank = Column::infer(vec![None, None]);
        assert!(blank.str_strip().is_err());
        assert_eq!(blank.astype_str().values, vec![Value::Na, Value::Na]);
    }

    #[test]
    fn errors_json_matches_python_json_dumps() {
        // Expected value from CPython 3.14 `json.dumps(errors)`.
        let errors = vec![
            ImportError {
                row: 2,
                message: "'float' object has no attribute 'upper'".into(),
            },
            ImportError {
                row: 4,
                message: "could not convert string to float: '₹5' \"x\"\\\n\t😀".into(),
            },
        ];
        assert_eq!(
            errors_json(&errors),
            r#"[{"row": 2, "message": "'float' object has no attribute 'upper'"}, {"row": 4, "message": "could not convert string to float: '\u20b95' \"x\"\\\n\t\ud83d\ude00"}]"#
        );
    }

    #[test]
    fn brokerage_follows_python_float_of_or_zero() {
        assert_eq!(brokerage_value(&Value::Text("20.00".into())), Ok(20.0));
        assert_eq!(brokerage_value(&Value::Text(" 7.5 ".into())), Ok(7.5));
        assert_eq!(brokerage_value(&Value::Int("15".into())), Ok(15.0));
        assert_eq!(brokerage_value(&Value::Bool(true)), Ok(1.0));
        assert_eq!(brokerage_value(&Value::Float(0.0)), Ok(0.0));
        assert_eq!(
            brokerage_value(&Value::Text("abc".into())),
            Err("could not convert string to float: 'abc'".into())
        );
    }
}
