//! Custom provider CRUD (C1) over the actix app: node +
//! connection create/list/update/delete, masked key, combo
//! prune on delete, SSRF validate refusal. No network: the
//! validate leg targets a metadata address (refused before
//! any dial).

use crate::tests::support::{TestCall, call_state};
use crate::*;

const LO: &str = "127.0.0.1:12345";

fn parse(text: &str) -> Value {
    serde_json::from_str::<Value>(text).expect("json")
}

#[tokio::test]
async fn custom_node_connection_crud_and_prune() {
    let dir = std::env::temp_dir().join(format!("custom-c1-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(
        dir.join("config.json"),
        r#"{"combos":[{"name":"mix","models":["mine/model-a","big-pickle"]}]}"#,
    )
    .expect("seed config");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    let call = |method: &'static str, uri: &'static str, body: Option<&'static str>| {
        let state = state.clone();
        async move { call_state(&state, TestCall::new(method, uri, body, None, &[], LO)).await }
    };
    let (status, text, _) = call(
        "POST",
        "/api/provider-nodes",
        Some(
            r#"{"name":"Mine","prefix":"mine","baseUrl":"https://example.com/v1","urlSuffix":"mine1"}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let node_id = parse(&text)["node"]["id"]
        .as_str()
        .expect("node id")
        .to_string();
    assert_eq!(node_id, "openai-compatible-chat-mine1");
    let (status, text, _) = call("GET", "/api/provider-nodes", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["nodes"].as_array().map(Vec::len), Some(1));
    // Availability now consults the store.
    let (status, text, _) = call(
        "POST",
        "/api/provider-nodes/availability",
        Some(r#"{"prefix":"mine","urlSuffix":"mine1"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["prefix"]["status"], "taken");
    assert_eq!(parse(&text)["urlSuffix"]["status"], "taken");
    let body =
        format!(r#"{{"provider":"{node_id}","name":"main","apiKey":"sk-route-secret-123456"}}"#);
    let (status, text, _) = call_state(
        &state,
        TestCall::new("POST", "/api/connections", Some(&body), None, &[], LO),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("route-secret"), "{text}");
    let conn_id = parse(&text)["id"].as_str().expect("conn id").to_string();
    let (status, text, _) = call("GET", "/api/connections", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("route-secret"), "key leaked: {text}");
    let rows = parse(&text);
    let custom = rows
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["id"] == conn_id)
        .expect("custom row")
        .clone();
    assert_eq!(custom["provider"], node_id);
    assert!(
        custom["apiKeyMasked"]
            .as_str()
            .is_some_and(|m| m.contains('•'))
    );
    // Validate against metadata is refused pre-dial.
    let (status, text, _) = call(
        "POST",
        "/api/provider-nodes/validate",
        Some(r#"{"baseUrl":"http://169.254.169.254/","apiKey":"k","allowPrivateNetworking":true}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["valid"], false);
    // Delete connection (last) prunes combo members.
    let uri = format!("/api/connections/{conn_id}");
    let (status, text, _) =
        call_state(&state, TestCall::new("DELETE", &uri, None, None, &[], LO)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text, _) = call("GET", "/api/combos", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("mine/model-a"), "combo not pruned: {text}");
    assert!(text.contains("big-pickle"), "{text}");
    let uri = format!("/api/provider-nodes/{node_id}");
    let (status, text, _) =
        call_state(&state, TestCall::new("DELETE", &uri, None, None, &[], LO)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text, _) = call("GET", "/api/provider-nodes", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["nodes"].as_array().map(Vec::len), Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}
