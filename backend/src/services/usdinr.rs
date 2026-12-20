//! USD/INR rate, ported from `app/services/usdinr.py`.

use serde_json::Value;
use sqlx::PgPool;

use crate::error::AppResult;
use crate::num::py_float;

const APP_CONFIG_KEY: &str = "usdinr_rate";
const DEFAULT_RATE: f64 = 85.0;

/// `get_usdinr_rate`: the stored rate, or 85.0 when none is stored or it cannot be read.
pub async fn get_usdinr_rate(pool: &PgPool) -> AppResult<f64> {
    let value: Option<Option<String>> =
        sqlx::query_scalar("SELECT value_json FROM app_config WHERE key = $1")
            .bind(APP_CONFIG_KEY)
            .fetch_optional(pool)
            .await?;
    Ok(value
        .flatten()
        .filter(|raw| !raw.is_empty())
        .and_then(|raw| stored_rate(&raw))
        .unwrap_or(DEFAULT_RATE))
}

/// Python's `float(json.loads(raw)["rate"])`, or `None` where that raises.
fn stored_rate(raw: &str) -> Option<f64> {
    let value: Value = serde_json::from_str(raw).ok()?;
    match value.get("rate")? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => py_float(s),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_rate_reads_what_python_float_reads() {
        for (raw, expected) in [
            (r#"{"rate": 92.52, "source": "manual"}"#, Some(92.52)),
            (r#"{"rate": 85}"#, Some(85.0)),
            (r#"{"rate": "84.5"}"#, Some(84.5)),
            (r#"{"rate": true}"#, Some(1.0)),
            (r#"{"rate": null}"#, None),
            (r#"{"rate": "abc"}"#, None),
            (r#"{"source": "manual"}"#, None),
            (r#"[1, 2]"#, None),
            (r#""true""#, None),
            ("not json", None),
        ] {
            assert_eq!(stored_rate(raw), expected, "{raw}");
        }
    }
}
