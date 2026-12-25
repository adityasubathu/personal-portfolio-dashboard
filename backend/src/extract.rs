//! `Path`, `Query` and `Form` extractors that reject with 422 `{"detail": ..}`, like FastAPI.

use axum::extract::Request;
use axum::extract::rejection::{FormRejection, PathRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts};
use chrono::NaiveDate;
use indexmap::IndexMap;

use crate::error::{AppError, AppResult};
use crate::num::py_float;

#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(AppError))]
pub struct Path<T>(pub T);

#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(AppError))]
pub struct Query<T>(pub T);

/// An urlencoded form body.
#[derive(FromRequest)]
#[from_request(via(axum::Form), rejection(AppError))]
pub struct Form<T>(pub T);

/// A multipart body; a non-multipart request is a 422 like FastAPI's missing-field error.
pub struct Multipart(pub axum::extract::Multipart);

impl<S: Send + Sync> FromRequest<S> for Multipart {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        axum::extract::Multipart::from_request(req, state)
            .await
            .map(Self)
            .map_err(|rejection| AppError::Unprocessable(rejection.body_text()))
    }
}

/// An urlencoded body read the way FastAPI reads `Form()` parameters: the last value of a
/// repeated field wins, and an empty value counts as missing (so it takes the default, or is a
/// 422 for a required field).
pub struct FormFields(Vec<(String, String)>);

impl<S: Send + Sync> FromRequest<S> for FormFields {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let axum::Form(pairs) =
            axum::Form::<Vec<(String, String)>>::from_request(req, state).await?;
        Ok(Self(pairs))
    }
}

/// An urlencoded body read the way a handler iterates `(await request.form()).items()`: each name
/// once, at the position of its first occurrence, with its last value (Starlette's
/// `ImmutableMultiDict`). Empty values are kept.
pub struct FormItems(pub IndexMap<String, String>);

impl<S: Send + Sync> FromRequest<S> for FormItems {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let axum::Form(pairs) =
            axum::Form::<Vec<(String, String)>>::from_request(req, state).await?;
        Ok(Self(form_items(pairs)))
    }
}

fn form_items(pairs: Vec<(String, String)>) -> IndexMap<String, String> {
    let mut items = IndexMap::new();
    for (key, value) in pairs {
        items.insert(key, value);
    }
    items
}

impl FormFields {
    fn value(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .filter(|value| !value.is_empty())
    }

    fn required(&self, name: &str) -> AppResult<&str> {
        self.value(name)
            .ok_or_else(|| AppError::Unprocessable(format!("{name}: Field required")))
    }

    /// A required `str` field.
    pub fn text(&self, name: &str) -> AppResult<String> {
        self.required(name).map(str::to_string)
    }

    /// A `str` field with a default.
    pub fn text_or(&self, name: &str, default: &str) -> String {
        self.value(name).unwrap_or(default).to_string()
    }

    /// A required `float` field.
    pub fn float(&self, name: &str) -> AppResult<f64> {
        parse_float(name, self.required(name)?)
    }

    /// A `float` field with a default.
    pub fn float_or(&self, name: &str, default: f64) -> AppResult<f64> {
        self.value(name)
            .map_or(Ok(default), |raw| parse_float(name, raw))
    }

    /// A required `bool` field.
    pub fn bool(&self, name: &str) -> AppResult<bool> {
        parse_bool(name, self.required(name)?)
    }

    /// A `bool` field with a default.
    pub fn bool_or(&self, name: &str, default: bool) -> AppResult<bool> {
        self.value(name)
            .map_or(Ok(default), |raw| parse_bool(name, raw))
    }

    /// A required `date` field.
    pub fn date(&self, name: &str) -> AppResult<NaiveDate> {
        parse_date(name, self.required(name)?)
    }
}

/// pydantic's `float` from text (Python's `float()` syntax). Infinities and NaN, which pydantic
/// also accepts, are rejected: Python would store them and then fail on every later read.
fn parse_float(name: &str, raw: &str) -> AppResult<f64> {
    py_float(raw)
        .filter(|x| x.is_finite())
        .ok_or_else(|| AppError::Unprocessable(format!("{name}: Input should be a valid number")))
}

/// pydantic's `bool` from text: `1/0`, `true/false`, `yes/no`, `on/off`, `t/f`, `y/n`, any case.
pub fn parse_bool(name: &str, raw: &str) -> AppResult<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "t" | "y" => Ok(true),
        "0" | "false" | "no" | "off" | "f" | "n" => Ok(false),
        _ => Err(AppError::Unprocessable(format!(
            "{name}: Input should be a valid boolean"
        ))),
    }
}

/// pydantic's `date` from text, `YYYY-MM-DD` form only.
fn parse_date(name: &str, raw: &str) -> AppResult<NaiveDate> {
    let shaped = raw.len() == 10
        && raw.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        });
    shaped
        .then(|| NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok())
        .flatten()
        .ok_or_else(|| AppError::Unprocessable(format!("{name}: Input should be a valid date")))
}

/// A form field parsed as pydantic parses an `int`: surrounding whitespace, a sign, `_` between
/// digits and a zero fraction (`12.0`) are accepted.
pub fn form_int(field: &str, raw: &str) -> Result<i64, AppError> {
    let invalid = || AppError::Unprocessable(format!("{field}: Input should be a valid integer"));
    let text = raw.trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if !fraction.chars().all(|c| c == '0') {
        return Err(invalid());
    }
    let digits = whole.strip_prefix(['+', '-']).unwrap_or(whole);
    let bytes = digits.as_bytes();
    let underscores_ok = bytes.iter().enumerate().all(|(i, &b)| {
        b != b'_'
            || (i > 0
                && bytes[i - 1].is_ascii_digit()
                && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
    });
    if digits.is_empty()
        || !underscores_ok
        || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'_')
    {
        return Err(invalid());
    }
    whole.replace('_', "").parse().map_err(|_| invalid())
}

impl From<PathRejection> for AppError {
    fn from(rejection: PathRejection) -> Self {
        Self::Unprocessable(rejection.body_text())
    }
}

impl From<QueryRejection> for AppError {
    fn from(rejection: QueryRejection) -> Self {
        Self::Unprocessable(rejection.body_text())
    }
}

impl From<FormRejection> for AppError {
    fn from(rejection: FormRejection) -> Self {
        Self::Unprocessable(rejection.body_text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(pairs: &[(&str, &str)]) -> FormFields {
        FormFields(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        )
    }

    #[test]
    fn form_fields_follow_fastapi() {
        let form = fields(&[("a", "1"), ("a", "2"), ("label", ""), ("x", " 12 ")]);
        assert_eq!(form.float("a").unwrap(), 2.0);
        assert_eq!(form.text_or("label", "PPF"), "PPF");
        assert!(form.text("label").is_err());
        assert!(form.float("missing").is_err());
        assert_eq!(form.float_or("missing", 0.0).unwrap(), 0.0);
        assert_eq!(form.float("x").unwrap(), 12.0);
        assert!(!form.bool_or("label", false).unwrap());
    }

    #[test]
    fn form_items_follow_starlette() {
        let pairs = [
            ("mode", "a"),
            ("target_X", "1"),
            ("target_Y", ""),
            ("target_X", "2"),
        ];
        let items = form_items(
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        );
        let got: Vec<(&str, &str)> = items
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(got, [("mode", "a"), ("target_X", "2"), ("target_Y", "")]);
    }

    #[test]
    fn form_values_parse_like_pydantic() {
        // Expected values from pydantic 2.13 `TypeAdapter(float | bool | date)`; infinities and
        // NaN are the one intended difference (pydantic accepts them).
        for (raw, expected) in [
            ("12", Some(12.0)),
            ("1e3", Some(1000.0)),
            ("1_000", Some(1000.0)),
            ("+5", Some(5.0)),
            (".5", Some(0.5)),
            ("5.", Some(5.0)),
            ("0x10", None),
            ("1,000", None),
            ("12 3", None),
            ("inf", None),
            ("nan", None),
        ] {
            assert_eq!(parse_float("f", raw).ok(), expected, "{raw:?}");
        }
        for (raw, expected) in [
            ("true", Some(true)),
            ("FALSE", Some(false)),
            ("tRuE", Some(true)),
            ("1", Some(true)),
            ("off", Some(false)),
            ("y", Some(true)),
            (" true", None),
            ("2", None),
        ] {
            assert_eq!(parse_bool("b", raw).ok(), expected, "{raw:?}");
        }
        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day);
        for (raw, expected) in [
            ("2024-01-15", d(2024, 1, 15)),
            ("2024-1-15", None),
            ("2024-02-30", None),
            (" 2024-01-15", None),
            ("2024-01-15 ", None),
            ("20240115", None),
        ] {
            assert_eq!(parse_date("d", raw).ok(), expected, "{raw:?}");
        }
    }

    #[test]
    fn form_int_accepts_what_pydantic_accepts() {
        // Expected values from pydantic 2.13 `TypeAdapter(int).validate_python(s)`.
        for (raw, expected) in [
            ("12", Some(12)),
            (" 12 ", Some(12)),
            ("+5", Some(5)),
            ("1_000", Some(1000)),
            ("12.0", Some(12)),
            ("-0", Some(0)),
            ("12.5", None),
            ("0x1f", None),
            ("", None),
            ("abc", None),
            ("1__0", None),
        ] {
            assert_eq!(form_int("id", raw).ok(), expected, "{raw:?}");
        }
    }
}
