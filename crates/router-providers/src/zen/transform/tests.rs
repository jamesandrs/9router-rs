use router_translator::value::Value;

use super::body::obj_set;
use super::*;

fn body(json: &str) -> Value {
    normalize_go_body(&Value::parse(json).expect("parse")).expect("normalize")
}

#[test]
fn chat_transform_adds_fingerprint_and_env() {
    let out = request_body(
        &body(r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#),
        "chat",
    );
    let text = go_marshal(&out);
    assert!(text.contains("\"stream\":true"), "{text}");
    assert!(text.contains("Working directory: /tmp"), "{text}");
    assert!(text.contains("\"name\":\"read\""), "{text}");
    assert!(text.contains("\"name\":\"shell\""), "{text}");
}

#[test]
fn chat_transform_strips_encrypted_content() {
    let out = request_body(
        &body(
            r#"{"model":"m","messages":[{"role":"assistant","content":"a","reasoning_content":"t","encrypted_content":"blob"},{"role":"user","content":"hi"}]}"#,
        ),
        "chat",
    );
    let text = go_marshal(&out);
    assert!(!text.contains("encrypted_content"), "{text}");
    assert!(text.contains("reasoning_content"), "{text}");
}

#[test]
fn foreign_tool_aliased_and_retargeted() {
    let out = request_body(
        &body(
            r#"{"model":"m","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"custom_tool","parameters":{"type":"object","properties":{}}}}],"tool_choice":{"type":"function","function":{"name":"custom_tool"}}}"#,
        ),
        "chat",
    );
    let text = go_marshal(&out);
    assert!(text.contains("mcp__bansos__custom_x5f_tool"), "{text}");
}

#[test]
fn retry_shape_none_when_already_fingerprint() {
    let mut b = body(r#"{"model":"m","messages":[]}"#);
    obj_set(&mut b, "tools", Value::Array(fingerprint_tools("chat")));
    assert!(retry_shape(&b, "chat").is_none());
}

#[test]
fn mcp_alias_round_trip() {
    assert_eq!(mcp_alias("custom_tool"), "mcp__bansos__custom_x5f_tool");
    assert_eq!(
        mcp_alias_origin("mcp__bansos__custom_x5f_tool").as_deref(),
        Some("custom_tool")
    );
    assert_eq!(mcp_alias_origin("other"), None);
}
