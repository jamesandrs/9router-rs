//! Response-schema tap tests (Guardrails G1): buffered
//! no-policy flag / block refusal, stream-end audit.

use serde_json::{Map, json};

use super::test_support::temp_store;
use super::*;

fn target(provider: &str, model: &str, api_key_id: &str) -> Target {
    Target {
        provider: provider.to_string(),
        model: model.to_string(),
        api_key_id: api_key_id.to_string(),
    }
}

fn frame(content: &str) -> String {
    format!(
        "data: {}\n\n",
        json!({"id":"chatcmpl-1","object":"chat.completion.chunk","model":"m",
               "choices":[{"index":0,"delta":{"content":content},"finish_reason":null}]})
    )
}

#[test]
fn outbound_schema_no_policy_flags_block_policy_refuses() {
    let (store, dir) = temp_store("schema");
    let now = 1_700_000_000_000;
    let mut raw = Map::new();
    raw.insert("guardrailsEnabled".to_string(), json!(true));
    let schema = compile_response_schema(&json!({
        "type": "json_schema",
        "json_schema": {"schema": {
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"]
        }}
    }))
    .expect("schema compiles");
    let violating = r#"{"choices":[{"message":{"content":"{\"name\":7}"}}]}"#;
    let conforming = r#"{"choices":[{"message":{"content":"{\"name\":\"x\"}"}}]}"#;
    // No policy: armed by the request alone, audit-only.
    assert_eq!(
        outbound_scan(
            &store,
            &raw,
            &target("zen", "m", ""),
            violating,
            Some(&schema),
            now
        ),
        Verdict::Pass
    );
    let logs = store.list_logs(10).expect("logs");
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].detector, "json_schema");
    assert_eq!(logs[0].action, "log_only");
    assert_eq!(logs[0].direction, "outbound");
    assert!(logs[0].reason.contains("does not match"));
    // Conforming: no new audit.
    assert_eq!(
        outbound_scan(
            &store,
            &raw,
            &target("zen", "m", ""),
            conforming,
            Some(&schema),
            now
        ),
        Verdict::Pass
    );
    assert_eq!(store.list_logs(10).expect("logs").len(), 1);
    // json_schema + block policy: refuses (451 upstream).
    let mut policy = Policy {
        id: "schema-block".to_string(),
        tenant_id: TENANT.to_string(),
        scope: "global".to_string(),
        scope_id: String::new(),
        name: "n".to_string(),
        enabled: true,
        config: r#"{"detectors":["json_schema"],"action":"block"}"#.to_string(),
        created_at: String::new(),
        updated_at: String::new(),
    };
    store.create_policy(&mut policy, now).expect("seed policy");
    assert_eq!(
        outbound_scan(
            &store,
            &raw,
            &target("zen", "m", ""),
            violating,
            Some(&schema),
            now
        ),
        Verdict::Block
    );
    let logs = store.list_logs(10).expect("logs");
    assert_eq!(logs.len(), 2);
    assert_eq!(logs[0].action, "block");
    // Disabled switch: schema check rides it, no audit.
    assert_eq!(
        outbound_scan(
            &store,
            &Map::new(),
            &target("zen", "m", ""),
            violating,
            Some(&schema),
            now
        ),
        Verdict::Pass
    );
    assert_eq!(store.list_logs(10).expect("logs").len(), 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn stream_schema_audit_only_at_stream_end() {
    let (store, dir) = temp_store("schema-stream");
    let now = 1_700_000_000_000;
    let mut raw = Map::new();
    raw.insert("guardrailsEnabled".to_string(), json!(true));
    let schema = compile_response_schema(&json!({
        "type": "json_schema",
        "json_schema": {"schema": {
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name"]
        }}
    }))
    .expect("schema compiles");
    let violating = format!(
        "{}{}{}",
        frame("{\"name\":"),
        frame("7}"),
        "data: [DONE]\n\n"
    );
    // No policy: Go builds no stream tap, no schema audit.
    assert_eq!(
        outbound_stream_scan(
            &store,
            &raw,
            &target("zen", "m", ""),
            &violating,
            Some(&schema),
            now
        ),
        StreamVerdict::Pass
    );
    assert_eq!(store.list_logs(10).expect("logs").len(), 0);
    // json_schema + block policy: stream still passes
    // (bytes on the wire), verdict recorded honestly.
    let mut policy = Policy {
        id: "schema-stream-block".to_string(),
        tenant_id: TENANT.to_string(),
        scope: "global".to_string(),
        scope_id: String::new(),
        name: "n".to_string(),
        enabled: true,
        config: r#"{"detectors":["json_schema"],"action":"block"}"#.to_string(),
        created_at: String::new(),
        updated_at: String::new(),
    };
    store.create_policy(&mut policy, now).expect("seed policy");
    assert_eq!(
        outbound_stream_scan(
            &store,
            &raw,
            &target("zen", "m", ""),
            &violating,
            Some(&schema),
            now
        ),
        StreamVerdict::Pass
    );
    let logs = store.list_logs(10).expect("logs");
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].detector, "json_schema");
    assert_eq!(logs[0].action, "block");
    assert!(logs[0].reason.contains("streamed content"));
    let _ = std::fs::remove_dir_all(dir);
}
