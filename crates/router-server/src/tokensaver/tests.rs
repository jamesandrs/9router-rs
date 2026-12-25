use router_translator::value::Value;
use serde_json::json;

use super::*;

fn parse(text: &str) -> Value {
    Value::parse(text).expect("parse")
}

#[test]
fn prompt_selection_matches_go_defaults() {
    // Original lite/full/ultra prompts verbatim: exact
    // asset hashes + preserve-dominant-language rule.
    for (prompt, hash) in [
        (
            CAVEMAN_LITE,
            "0a4dda56e27ea429b3fcfd7a45d9881bf3457b80f81f59bf982b068b0c7a4e8b",
        ),
        (
            CAVEMAN_FULL,
            "450df384cdbd6d083acd15be5ee215d66d47c8f839ef7ebb8d1e20a85171d3be",
        ),
        (
            CAVEMAN_ULTRA,
            "aebcba8943229228ffeaca8badad23c7b8833bafb36109c956119174f43900bb",
        ),
    ] {
        assert_eq!(router_core::sha256::sha256_hex(prompt.as_bytes()), hash);
        assert!(prompt.contains(
            "Preserve the user's dominant language: user wrote \
             Vietnamese, reply Vietnamese; user wrote English, \
             reply English."
        ));
        assert!(!prompt.contains("Always reply in English"));
    }
    assert_eq!(caveman_prompt(" LITE "), CAVEMAN_LITE);
    // Lite/full/ultra only: wenyan heals to the full prompt.
    assert_eq!(caveman_prompt("wenyan-full"), CAVEMAN_FULL);
    assert_eq!(caveman_prompt("wenyan-ultra"), CAVEMAN_FULL);
    assert_eq!(caveman_prompt("adhd"), ADHD_FULL);
    assert_eq!(caveman_prompt("nope"), CAVEMAN_FULL);
    assert_eq!(ponytail_prompt("Lite"), PONYTAIL_FULL);
    assert_eq!(adhd_prompt("lite"), ADHD_LITE);
    assert_eq!(adhd_prompt("ultra"), ADHD_FULL);
}

#[test]
fn injection_placement_and_idempotency() {
    let body = parse(r#"{"messages":[{"role":"user","content":"hi"}]}"#);
    let (next, did) = inject_system_prompt(&body, "P");
    assert!(did);
    assert_eq!(
        next.to_json_string(),
        r#"{"messages":[{"role":"system","content":"P"},{"role":"user","content":"hi"}]}"#
    );
    let (_, did) = inject_system_prompt(&next, "P");
    assert!(!did);
    // Substring is not the prompt.
    let body = parse(r#"{"messages":[{"role":"system","content":"xPx"}]}"#);
    let (next, did) = inject_system_prompt(&body, "P");
    assert!(did);
    assert!(next.to_json_string().contains(r#""xPx\n\nP""#));
    // Claude identity + cache breakpoint placement.
    let body = parse(concat!(
        r#"{"system":[{"type":"text","text":"You are Claude Code, x","cache"#,
        r#"_control":{"type":"ephemeral"}}],"messages":[]}"#,
    ));
    let (next, did) = inject_system_prompt_claude(&body, "P");
    assert!(did);
    let text = next.to_json_string();
    assert!(
        text.find("You are Claude Code") < text.find("\"P\""),
        "{text}"
    );
    // Responses typed item only.
    let body = parse(r#"{"input":[{"role":"system","content":"s"}]}"#);
    let (next, did) = inject_system_prompt(&body, "P");
    assert!(did);
    assert!(next.to_json_string().contains(r#""input_text","text":"P""#));
}

#[test]
fn compress_and_bypass() {
    assert_eq!(
        compress_input_prompt(
            "Hello, can you please help me to write quicksort? Thank you very much!",
            ""
        ),
        "write quicksort?"
    );
    assert_eq!(
        compress_input_prompt("Please help me debug this", "please"),
        "Please help me debug this"
    );
    let body = parse(r#"{"messages":[{"role":"user","content":"run rm -rf /tmp/x now"}]}"#);
    assert!(should_bypass_caveman(&body));
    let body = parse(r#"{"messages":[{"role":"user","content":"write a poem"}]}"#);
    assert!(!should_bypass_caveman(&body));
}

#[test]
fn scopes_and_apply_order() {
    let raw = json!({
        "key:k1": {"enabled": true, "level": "LITE"},
        "oc/*": {"level": "ultra"},
        "empty": {}
    });
    let scopes = resolve_caveman_scopes(Some(&raw));
    assert_eq!(scopes.len(), 2);
    assert_eq!(
        caveman_scoped(&scopes, false, "full", "k1", "oc/big"),
        (true, "ultra".to_string())
    );
    let cfg = StyleSavers {
        caveman_enabled: true,
        ponytail_enabled: true,
        ..StyleSavers::off()
    };
    let body = parse(r#"{"messages":[{"role":"user","content":"hi"}]}"#);
    let out = apply_style_savers(&body, &cfg, false).to_json_string();
    let caveman_at = out.find("Respond like terse caveman").expect("caveman");
    let ponytail_at = out.find("lazy senior developer").expect("ponytail");
    assert!(caveman_at < ponytail_at, "{out}");
    // Bypass header values.
    assert!(token_saver_bypass_value(" Off "));
    assert!(!token_saver_bypass_value("on"));
}

#[test]
fn caveman_test_endpoint_core() {
    for (level, prompt) in [
        ("lite", CAVEMAN_LITE),
        ("full", CAVEMAN_FULL),
        ("ultra", CAVEMAN_ULTRA),
    ] {
        let request = format!(r#"{{"mode":"preview","text":"","level":"{level}"}}"#);
        let (status, body) = caveman_test(&request);
        assert_eq!(status, 200);
        assert_eq!(body["text"], json!(prompt));
        assert!(prompt.contains("Preserve the user's dominant language"));
        assert_eq!(body["originalTokens"], json!(0));
    }
    let (status, body) = caveman_test(r#"{"text":"Hello, please help me to write code. Thanks!"}"#);
    assert_eq!(status, 200);
    assert_eq!(body["text"], json!("write code"));
    let (status, _) = caveman_test(r#"{"text":3}"#);
    assert_eq!(status, 400);
    let (status, _) = caveman_test("not json");
    assert_eq!(status, 400);
}
