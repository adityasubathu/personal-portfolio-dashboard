use serde::Serialize;
use serde_json::Value;

use crate::error::{AppError, AppResult};
use crate::extract::parse_bool;
use crate::num::py_float;

/// One evaluated trigger (`_t` in `app/services/policy_tracker.py`); also stored as the `detail` of
/// its `policy_trigger_events` row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trigger {
    pub key: &'static str,
    pub label: &'static str,
    pub section: &'static str,
    pub mode: &'static str,
    pub status: &'static str,
    pub summary: String,
    pub detail: Value,
    pub cta: Option<String>,
    pub threshold: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TriggerSection {
    pub section: &'static str,
    pub triggers: Vec<Trigger>,
}

/// `GET /api/v1/policy-tracker`.
#[derive(Debug, Clone, Serialize)]
pub struct PolicyTracker {
    pub generated_at: String,
    pub sections: Vec<TriggerSection>,
    pub action_count: usize,
}

/// The body of `PUT /api/v1/policy-tracker/state/{key}` (`TriggerStateUpdate`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TriggerStateUpdate {
    pub value_bool: Option<bool>,
    pub value_text: Option<String>,
    pub value_num: Option<f64>,
}

fn invalid(field: &str, expected: &str) -> AppError {
    AppError::Unprocessable(format!("{field}: Input should be a valid {expected}"))
}

impl TriggerStateUpdate {
    /// FastAPI's reading of a pydantic body: JSON only for a missing or `application/json` /
    /// `application/*+json` content type, 422 for an empty, `null` or non-object body, and
    /// pydantic's lax coercions per field (`1`, `1.0` and `"yes"` are booleans; numbers, booleans
    /// and numeric strings are floats; only strings are text).
    pub fn parse(content_type: Option<&str>, body: &[u8]) -> AppResult<Self> {
        if let Some(content_type) = content_type {
            let mime = content_type
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let json = mime
                .strip_prefix("application/")
                .is_some_and(|subtype| subtype == "json" || subtype.ends_with("+json"));
            if !json {
                return Err(invalid("body", "dictionary"));
            }
        }
        if body.is_empty() {
            return Err(AppError::Unprocessable("body: Field required".into()));
        }
        let value: Value = serde_json::from_slice(body)
            .map_err(|err| AppError::Unprocessable(format!("body: JSON decode error: {err}")))?;
        let fields = match value {
            Value::Null => return Err(AppError::Unprocessable("body: Field required".into())),
            Value::Object(fields) => fields,
            _ => return Err(invalid("body", "dictionary")),
        };
        let field = |name: &str| fields.get(name).filter(|v| !v.is_null());

        let value_bool = match field("value_bool") {
            None => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(Value::Number(n)) => {
                let x = n.as_f64().unwrap_or(f64::NAN);
                if x == 0.0 || x == 1.0 {
                    Some(x == 1.0)
                } else {
                    return Err(invalid("value_bool", "boolean"));
                }
            }
            Some(Value::String(s)) => Some(parse_bool("value_bool", s)?),
            Some(_) => return Err(invalid("value_bool", "boolean")),
        };
        let value_text = match field("value_text") {
            None => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return Err(invalid("value_text", "string")),
        };
        let value_num = match field("value_num") {
            None => None,
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
            Some(Value::String(s)) => {
                Some(py_float(s).ok_or_else(|| invalid("value_num", "number"))?)
            }
            Some(_) => return Err(invalid("value_num", "number")),
        };
        Ok(Self {
            value_bool,
            value_text,
            value_num,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: Option<&str> = Some("application/json");

    fn parse(body: &str) -> Option<TriggerStateUpdate> {
        TriggerStateUpdate::parse(JSON, body.as_bytes()).ok()
    }

    #[test]
    fn body_coerces_like_pydantic() {
        // Expected outcomes from the Python route on the parity stack (FastAPI + pydantic 2.13).
        let bool_of = |body: &str| parse(body).map(|u| u.value_bool);
        assert_eq!(bool_of(r#"{"value_bool": true}"#), Some(Some(true)));
        assert_eq!(bool_of(r#"{"value_bool": 1}"#), Some(Some(true)));
        assert_eq!(bool_of(r#"{"value_bool": 1.0}"#), Some(Some(true)));
        assert_eq!(bool_of(r#"{"value_bool": "yes"}"#), Some(Some(true)));
        assert_eq!(bool_of(r#"{"value_bool": "TRUE"}"#), Some(Some(true)));
        assert_eq!(bool_of(r#"{"value_bool": null}"#), Some(None));
        assert_eq!(bool_of("{}"), Some(None));
        assert_eq!(bool_of(r#"{"value_bool": 2}"#), None);
        assert_eq!(bool_of(r#"{"value_bool": 0.5}"#), None);
        assert_eq!(bool_of(r#"{"value_bool": "abc"}"#), None);
        assert_eq!(parse(r#"{"value_text": 5}"#), None);
        assert_eq!(
            parse(r#"{"value_text": "", "value_bool": false}"#),
            Some(TriggerStateUpdate {
                value_bool: Some(false),
                value_text: Some(String::new()),
                value_num: None,
            })
        );
        let num_of = |body: &str| parse(body).map(|u| u.value_num);
        assert_eq!(num_of(r#"{"value_num": "1.5"}"#), Some(Some(1.5)));
        assert_eq!(num_of(r#"{"value_num": " 2 "}"#), Some(Some(2.0)));
        assert_eq!(num_of(r#"{"value_num": "1_0"}"#), Some(Some(10.0)));
        assert_eq!(num_of(r#"{"value_num": true}"#), Some(Some(1.0)));
        assert_eq!(num_of(r#"{"value_num": 7}"#), Some(Some(7.0)));
        assert_eq!(num_of(r#"{"value_num": "x"}"#), None);
    }

    #[test]
    fn body_must_be_a_json_object() {
        assert_eq!(parse("[]"), None);
        assert_eq!(parse("null"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse("{"), None);
        let body = br#"{"value_bool": true}"#;
        assert!(TriggerStateUpdate::parse(None, body).is_ok());
        assert!(TriggerStateUpdate::parse(Some("application/json; charset=utf-8"), body).is_ok());
        assert!(TriggerStateUpdate::parse(Some("application/merge-patch+json"), body).is_ok());
        assert!(
            TriggerStateUpdate::parse(Some("application/x-www-form-urlencoded"), body).is_err()
        );
        assert!(TriggerStateUpdate::parse(Some("text/plain"), body).is_err());
    }
}
