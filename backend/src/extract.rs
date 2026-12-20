//! `Path`, `Query` and `Form` extractors that reject with 422 `{"detail": ..}`, like FastAPI.

use axum::extract::Request;
use axum::extract::rejection::{FormRejection, PathRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts};

use crate::error::AppError;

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
