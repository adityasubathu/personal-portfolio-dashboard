//! Python semantics over decoded JSON (`serde_json::Value`) for code that walks upstream payloads
//! the way the Python services do: `d.get(key)`, `for x in value`, `(v or "").strip() or None`,
//! with the `AttributeError` / `TypeError` texts Python raises on a value of the wrong type.

use serde_json::Value;

use crate::num::float_repr;
use crate::pycsv::str_repr;
use crate::services::amfi_nav::py_strip;
use crate::services::kite_client::{truthy, type_name};

/// `value.get(key)`: `None` when the key is missing; an error unless `value` is a dict.
pub fn py_get<'a>(value: &'a Value, key: &str) -> Result<Option<&'a Value>, String> {
    match value {
        Value::Object(map) => Ok(map.get(key)),
        other => Err(no_attribute(other, "get")),
    }
}

/// `for item in value`: a list's items, a dict's keys, a string's characters.
pub fn py_iter(value: &Value) -> Result<Vec<Value>, String> {
    match value {
        Value::Array(items) => Ok(items.clone()),
        Value::Object(map) => Ok(map.keys().cloned().map(Value::String).collect()),
        Value::String(s) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        other => Err(format!("'{}' object is not iterable", type_name(other))),
    }
}

/// `(value or "").strip() or None` for a JSON value.
pub fn py_strip_or_none(value: Option<&Value>) -> Result<Option<String>, String> {
    match value {
        Some(v) if truthy(v) => match v {
            Value::String(s) => Ok(Some(py_strip(s))
                .filter(|s| !s.is_empty())
                .map(str::to_string)),
            other => Err(no_attribute(other, "strip")),
        },
        _ => Ok(None),
    }
}

/// `value or None` for a JSON value that must be a string when truthy (a non-string is rendered
/// as JSON text).
pub fn py_str_or_none(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(v) if truthy(v) => Some(v.to_string()),
        _ => None,
    }
}

/// Python's `str(value)` for a decoded JSON value (a list or dict is rendered as JSON text).
pub fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::String(s) => s.clone(),
        Value::Number(n) if n.is_f64() => float_repr(n.as_f64().unwrap_or(f64::NAN)),
        other => other.to_string(),
    }
}

/// Python's `repr(value)` for a decoded JSON value (a list or dict is rendered as JSON text).
pub fn py_repr(value: &Value) -> String {
    match value {
        Value::String(s) => str_repr(s),
        other => py_str(other),
    }
}

/// Python's `len(value)`: an error for a value without a length.
pub fn py_len(value: &Value) -> Result<usize, String> {
    match value {
        Value::Array(items) => Ok(items.len()),
        Value::Object(map) => Ok(map.len()),
        Value::String(s) => Ok(s.chars().count()),
        other => Err(format!(
            "object of type '{}' has no len()",
            type_name(other)
        )),
    }
}

/// Python's `json.dumps(value)` with default options: `", "` and `": "` separators, non-ASCII
/// characters escaped as `\uXXXX`, floats as `repr`.
pub fn dumps(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

fn write_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) if n.is_f64() => {
            let x = n.as_f64().unwrap_or(f64::NAN);
            out.push_str(&match x {
                x if x.is_nan() => "NaN".to_string(),
                x if x == f64::INFINITY => "Infinity".to_string(),
                x if x == f64::NEG_INFINITY => "-Infinity".to_string(),
                x => float_repr(x),
            });
        }
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => write_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (i, (key, item)) in map.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_string(key, out);
                out.push_str(": ");
                write_json(item, out);
            }
            out.push('}');
        }
    }
}

fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) >= 0x7f => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Python's `AttributeError` text: `'int' object has no attribute 'get'`.
pub fn no_attribute(value: &Value, attribute: &str) -> String {
    format!(
        "'{}' object has no attribute '{attribute}'",
        type_name(value)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn get_requires_a_dict() {
        assert_eq!(py_get(&json!({"a": 1}), "a").unwrap(), Some(&json!(1)));
        assert_eq!(py_get(&json!({"a": 1}), "b").unwrap(), None);
        assert_eq!(
            py_get(&json!([1]), "a").unwrap_err(),
            "'list' object has no attribute 'get'"
        );
        assert_eq!(
            py_get(&json!(null), "a").unwrap_err(),
            "'NoneType' object has no attribute 'get'"
        );
    }

    #[test]
    fn iterates_like_python() {
        assert_eq!(py_iter(&json!([1, 2])).unwrap(), vec![json!(1), json!(2)]);
        assert_eq!(py_iter(&json!({"k": 1})).unwrap(), vec![json!("k")]);
        assert_eq!(py_iter(&json!("ab")).unwrap(), vec![json!("a"), json!("b")]);
        assert_eq!(
            py_iter(&json!(5)).unwrap_err(),
            "'int' object is not iterable"
        );
        assert_eq!(
            py_iter(&json!(null)).unwrap_err(),
            "'NoneType' object is not iterable"
        );
    }

    #[test]
    fn strips_to_none() {
        assert_eq!(py_strip_or_none(None).unwrap(), None);
        assert_eq!(py_strip_or_none(Some(&json!(null))).unwrap(), None);
        assert_eq!(py_strip_or_none(Some(&json!("  "))).unwrap(), None);
        assert_eq!(py_strip_or_none(Some(&json!(0))).unwrap(), None);
        assert_eq!(
            py_strip_or_none(Some(&json!(" Banks "))).unwrap(),
            Some("Banks".to_string())
        );
        assert_eq!(
            py_strip_or_none(Some(&json!(7))).unwrap_err(),
            "'int' object has no attribute 'strip'"
        );
    }

    #[test]
    fn str_repr_len_like_python() {
        assert_eq!(py_str(&json!(null)), "None");
        assert_eq!(py_str(&json!(true)), "True");
        assert_eq!(py_str(&json!(114984)), "114984");
        assert_eq!(py_str(&json!(1.0)), "1.0");
        assert_eq!(py_repr(&json!("INR_X")), "'INR_X'");
        assert_eq!(py_repr(&json!(null)), "None");
        assert_eq!(py_len(&json!([1, 2])).unwrap(), 2);
        assert_eq!(py_len(&json!("ab")).unwrap(), 2);
        assert_eq!(
            py_len(&json!(5)).unwrap_err(),
            "object of type 'int' has no len()"
        );
    }

    #[test]
    fn dumps_like_python_json() {
        // Expected strings from CPython 3.14 `json.dumps(...)`.
        assert_eq!(
            dumps(
                &json!({"checked_at": "2026-12-21T13:05:01.123456", "server_latest_filing": "2026-12-15", "server_latest_portfolio_count": 494, "schemes_updated": 0})
            ),
            r#"{"checked_at": "2026-12-21T13:05:01.123456", "server_latest_filing": "2026-12-15", "server_latest_portfolio_count": 494, "schemes_updated": 0}"#
        );
        assert_eq!(
            dumps(&json!({"a": null, "b": [1.5, 1e20, true], "c": "₹ \"q\" \u{7f}😀"})),
            r#"{"a": null, "b": [1.5, 1e+20, true], "c": "\u20b9 \"q\" \u007f\ud83d\ude00"}"#
        );
    }
}
