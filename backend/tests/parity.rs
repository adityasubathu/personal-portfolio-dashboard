//! TRANSITIONAL (stages 1–14): compares the Rust backend with the frozen Python backend.
//!
//! Live cases are `#[ignore]`d. Run them against the parity stack with
//! `PARITY_RUST_URL=http://localhost:18000 PARITY_PYTHON_URL=http://localhost:18001 cargo test --test parity -- --ignored`.
//! `read_parity` alone may also run against the live stack (:8000 vs :8001); `write_parity` refuses
//! to run unless the target is in demo mode.

use reqwest::Method;
use serde_json::Value;
use sqlx::PgPool;

const DEFAULT_TOL: f64 = 1e-9;
const MAX_REPORTED_DIFFS: usize = 50;

struct ReadCase {
    path: &'static str,
    rel_tol: f64,
}

#[allow(dead_code, reason = "None and Json are used by later stages' cases")]
enum CaseBody {
    None,
    Json(&'static str),
    Form(&'static [(&'static str, &'static str)]),
}

struct Table {
    name: &'static str,
    ignore_columns: &'static [&'static str],
}

struct WriteCase {
    name: &'static str,
    method: Method,
    path: &'static str,
    body: CaseBody,
    ignore_response_keys: &'static [&'static str],
    tables: &'static [Table],
    rel_tol: f64,
}

const READ_CASES: &[ReadCase] = &[ReadCase {
    path: "/api/v1/status",
    rel_tol: DEFAULT_TOL,
}];

fn write_cases() -> Vec<WriteCase> {
    vec![
        // Harness self-test: proxied to Python on both sides until stage 6 ports it.
        WriteCase {
            name: "manual-assets cash upsert (harness self-test)",
            method: Method::POST,
            path: "/api/v1/manual-assets/cash",
            body: CaseBody::Form(&[
                ("label", "Savings / Current"),
                ("current_value", "123456.78"),
            ]),
            ignore_response_keys: &["id"],
            tables: &[Table {
                name: "manual_assets",
                ignore_columns: &["id", "created_at", "updated_at"],
            }],
            rel_tol: DEFAULT_TOL,
        },
    ]
}

struct Target {
    rust: String,
    python: String,
    database: String,
}

impl Target {
    fn from_env() -> Self {
        let env = |key: &str, default: &str| std::env::var(key).unwrap_or_else(|_| default.into());
        Self {
            rust: env("PARITY_RUST_URL", "http://localhost:18000"),
            python: env("PARITY_PYTHON_URL", "http://localhost:18001"),
            database: env(
                "PARITY_DATABASE_URL",
                "postgres://portfolio:portfolio@localhost:15432/portfolio",
            ),
        }
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

async fn fetch(request: reqwest::RequestBuilder) -> (u16, Value) {
    let res = request.send().await.expect("request failed");
    let status = res.status().as_u16();
    let text = res.text().await.unwrap();
    let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
    (status, body)
}

fn build(client: &reqwest::Client, base: &str, case: &WriteCase) -> reqwest::RequestBuilder {
    let request = client.request(case.method.clone(), format!("{base}{}", case.path));
    match &case.body {
        CaseBody::None => request,
        CaseBody::Json(raw) => request
            .header("content-type", "application/json")
            .body(*raw),
        CaseBody::Form(fields) => request.form(fields),
    }
}

async fn reset_demo(client: &reqwest::Client, python: &str) {
    let (status, body) = fetch(client.post(format!("{python}/api/v1/demo/reset"))).await;
    assert!(
        status == 200 && body["ok"] == Value::Bool(true),
        "write parity needs a DEMO_MODE stack; demo reset answered {status} {body}"
    );
}

async fn snapshot(pool: &PgPool, table: &Table) -> Vec<Value> {
    let sql = format!("SELECT to_jsonb(t) - $1::text[] FROM {} t", table.name);
    let ignore: Vec<String> = table.ignore_columns.iter().map(|c| c.to_string()).collect();
    let rows: Vec<(Value,)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(ignore)
        .fetch_all(pool)
        .await
        .unwrap_or_else(|err| panic!("snapshot of {} failed: {err}", table.name));
    let mut rows: Vec<Value> = rows.into_iter().map(|(row,)| row).collect();
    rows.sort_by_cached_key(|row| row.to_string());
    rows
}

fn strip_keys(value: &mut Value, keys: &[&str]) {
    match value {
        Value::Object(map) => {
            map.retain(|key, _| !keys.contains(&key.as_str()));
            map.values_mut().for_each(|v| strip_keys(v, keys));
        }
        Value::Array(items) => items.iter_mut().for_each(|v| strip_keys(v, keys)),
        _ => {}
    }
}

fn numbers_match(a: f64, b: f64, rel_tol: f64) -> bool {
    a == b || (a - b).abs() <= rel_tol * a.abs().max(b.abs())
}

fn compare(path: &str, python: &Value, rust: &Value, rel_tol: f64, diffs: &mut Vec<String>) {
    match (python, rust) {
        (Value::Object(p), Value::Object(r)) => {
            let p_keys: Vec<&String> = p.keys().collect();
            let r_keys: Vec<&String> = r.keys().collect();
            if p_keys != r_keys {
                diffs.push(format!(
                    "{path}: keys differ\n  python: {p_keys:?}\n  rust:   {r_keys:?}"
                ));
                return;
            }
            for (key, p_value) in p {
                compare(&format!("{path}.{key}"), p_value, &r[key], rel_tol, diffs);
            }
        }
        (Value::Array(p), Value::Array(r)) => {
            if p.len() != r.len() {
                diffs.push(format!(
                    "{path}: length {} (python) vs {} (rust)",
                    p.len(),
                    r.len()
                ));
                return;
            }
            for (i, (p_item, r_item)) in p.iter().zip(r).enumerate() {
                compare(&format!("{path}[{i}]"), p_item, r_item, rel_tol, diffs);
            }
        }
        (Value::Number(p), Value::Number(r)) => {
            let (p, r) = (p.as_f64().unwrap(), r.as_f64().unwrap());
            if !numbers_match(p, r, rel_tol) {
                diffs.push(format!("{path}: {p} (python) vs {r} (rust)"));
            }
        }
        _ if python == rust => {}
        _ => diffs.push(format!("{path}: {python} (python) vs {rust} (rust)")),
    }
}

fn report(label: &str, diffs: &[String]) -> Option<String> {
    if diffs.is_empty() {
        return None;
    }
    let shown: Vec<&str> = diffs
        .iter()
        .take(MAX_REPORTED_DIFFS)
        .map(String::as_str)
        .collect();
    Some(format!(
        "{label}: {} difference(s)\n{}",
        diffs.len(),
        shown.join("\n")
    ))
}

#[tokio::test]
#[ignore]
async fn read_parity() {
    let target = Target::from_env();
    let client = client();
    let mut failures = Vec::new();
    for case in READ_CASES {
        let (p_status, p_body) = fetch(client.get(format!("{}{}", target.python, case.path))).await;
        let (r_status, r_body) = fetch(client.get(format!("{}{}", target.rust, case.path))).await;
        let mut diffs = Vec::new();
        if p_status != r_status {
            diffs.push(format!("status {p_status} (python) vs {r_status} (rust)"));
        }
        compare("$", &p_body, &r_body, case.rel_tol, &mut diffs);
        failures.extend(report(&format!("GET {}", case.path), &diffs));
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

#[tokio::test]
#[ignore]
async fn write_parity() {
    let target = Target::from_env();
    let client = client();
    for base in [&target.python, &target.rust] {
        let (_, status) = fetch(client.get(format!("{base}/api/v1/status"))).await;
        assert_eq!(
            status["demo_mode"],
            Value::Bool(true),
            "write parity runs only against a DEMO_MODE stack; {base} is not one"
        );
    }
    let pool = PgPool::connect(&target.database).await.unwrap();
    let mut failures = Vec::new();
    for case in write_cases() {
        let mut runs = Vec::new();
        for base in [&target.python, &target.rust] {
            reset_demo(&client, &target.python).await;
            let (status, mut body) = fetch(build(&client, base, &case)).await;
            strip_keys(&mut body, case.ignore_response_keys);
            let mut tables = Vec::new();
            for table in case.tables {
                tables.push(Value::Array(snapshot(&pool, table).await));
            }
            runs.push((status, body, tables));
        }
        let (python, rust) = (&runs[0], &runs[1]);
        let mut diffs = Vec::new();
        if python.0 != rust.0 {
            diffs.push(format!("status {} (python) vs {} (rust)", python.0, rust.0));
        }
        compare("$response", &python.1, &rust.1, case.rel_tol, &mut diffs);
        for (table, (p_rows, r_rows)) in case.tables.iter().zip(python.2.iter().zip(&rust.2)) {
            compare(
                &format!("${}", table.name),
                p_rows,
                r_rows,
                case.rel_tol,
                &mut diffs,
            );
        }
        failures.extend(report(case.name, &diffs));
    }
    reset_demo(&client, &target.python).await;
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

#[cfg(test)]
mod compare_tests {
    use super::*;
    use serde_json::json;

    fn diffs(python: Value, rust: Value, rel_tol: f64) -> Vec<String> {
        let mut out = Vec::new();
        compare("$", &python, &rust, rel_tol, &mut out);
        out
    }

    #[test]
    fn identical_values_match() {
        let v = json!({"a": [1, 2.5, null, "x"], "b": {"c": true}});
        assert!(diffs(v.clone(), v, DEFAULT_TOL).is_empty());
    }

    #[test]
    fn int_and_float_of_same_value_match() {
        assert!(diffs(json!({"x": 5}), json!({"x": 5.0}), DEFAULT_TOL).is_empty());
    }

    #[test]
    fn key_order_is_part_of_the_contract() {
        let found = diffs(
            json!({"a": 1, "b": 2}),
            json!({"b": 2, "a": 1}),
            DEFAULT_TOL,
        );
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with("$: keys differ"));
    }

    #[test]
    fn numbers_within_relative_tolerance_match() {
        assert!(diffs(json!(100.0), json!(100.0000000001), DEFAULT_TOL).is_empty());
        assert_eq!(diffs(json!(100.0), json!(100.01), DEFAULT_TOL).len(), 1);
        assert!(diffs(json!(100.0), json!(100.01), 1e-3).is_empty());
    }

    #[test]
    fn nested_differences_report_their_path() {
        let found = diffs(
            json!({"rows": [{"v": 1}, {"v": 2}]}),
            json!({"rows": [{"v": 1}, {"v": 3}]}),
            DEFAULT_TOL,
        );
        assert_eq!(
            found,
            vec!["$.rows[1].v: 2 (python) vs 3 (rust)".to_string()]
        );
    }

    #[test]
    fn array_length_and_type_mismatches_are_reported() {
        assert_eq!(
            diffs(json!([1, 2]), json!([1]), DEFAULT_TOL),
            vec!["$: length 2 (python) vs 1 (rust)".to_string()]
        );
        assert_eq!(
            diffs(json!({"x": null}), json!({"x": 0}), DEFAULT_TOL).len(),
            1
        );
    }

    #[test]
    fn strip_keys_removes_keys_at_every_depth() {
        let mut v = json!({"id": 1, "cash": {"id": 2, "label": "x"}, "fds": [{"id": 3, "v": 4}]});
        strip_keys(&mut v, &["id"]);
        assert_eq!(v, json!({"cash": {"label": "x"}, "fds": [{"v": 4}]}));
    }
}
