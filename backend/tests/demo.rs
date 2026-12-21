mod common;

use serde_json::{Value, json};

#[tokio::test]
async fn reset_outside_demo_mode_answers_without_touching_the_database() {
    // test_config: DEMO_MODE off and an unreachable database.
    let base = common::spawn_backend("http://127.0.0.1:1").await;
    let res = common::http_client()
        .post(format!("{base}/api/v1/demo/reset"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let body: Value = res.json().await.unwrap();
    assert_eq!(body, json!({"ok": false, "message": "Not in demo mode"}));
    assert_eq!(
        serde_json::to_string(&body).unwrap(),
        r#"{"ok":false,"message":"Not in demo mode"}"#
    );
}
