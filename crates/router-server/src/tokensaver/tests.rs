use router_translator::value::Value;
use serde_json::json;

use super::*;

fn parse(text: &str) -> Value {
    Value::parse(text).expect("parse")
}

#[test]
fn prompt_selection_matches_caveman_v510() {
    // JuliusBrussee/caveman v5.1.0 skill texts verbatim.
    for (prompt, hash) in [
        (
            CAVEMAN,
            "415d43518f2b1a9498c15a445d4657117b129ee5e81b19454ce348439cc6672b",
        ),
        (
            ULTRACAVE,
            "a8da5b0b3501b853e1b98f2ae09fe8dc9c0edf481b1d3fa9529f8557011c1ef8",
        ),
        (
            MEGACAVE,
            "139105296c0686c1ee24610caca1db293ab84162beb0d94aa7a9ad7cbc3352bf",
        ),
    ] {
        assert_eq!(router_core::sha256::hex_digest(prompt.as_bytes()), hash);
    }
    assert_eq!(caveman_prompt("caveman"), CAVEMAN);
    assert_eq!(caveman_prompt(" ULTRACAVE "), ULTRACAVE);
    assert_eq!(caveman_prompt("megacave"), MEGACAVE);
    // Legacy values still resolve (upstream).
    assert_eq!(caveman_prompt("lite"), CAVEMAN);
    assert_eq!(caveman_prompt("full"), CAVEMAN);
    assert_eq!(caveman_prompt("ultra"), ULTRACAVE);
    assert_eq!(caveman_prompt("wenyan"), MEGACAVE);
    assert_eq!(caveman_prompt("wenyan-ultra"), MEGACAVE);
    assert_eq!(caveman_prompt("nope"), CAVEMAN);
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
        caveman_scoped(&scopes, false, "caveman", "k1", "oc/big"),
        (true, "ultracave".to_string())
    );
    let mut cfg = StyleSavers::off();
    cfg.caveman.enabled = true;
    cfg.ponytail.enabled = true;
    let body = parse(r#"{"messages":[{"role":"user","content":"hi"}]}"#);
    let out = apply_style_savers(&body, &cfg, false).to_json_string();
    let caveman_at = out.find("name: caveman").expect("caveman");
    let ponytail_at = out.find("lazy senior developer").expect("ponytail");
    assert!(caveman_at < ponytail_at, "{out}");
    // Bypass header values.
    assert!(token_saver_bypass_value(" Off "));
    assert!(!token_saver_bypass_value("on"));
}

#[test]
fn caveman_test_endpoint_core() {
    for (level, prompt) in [
        ("caveman", CAVEMAN),
        ("ultracave", ULTRACAVE),
        ("megacave", MEGACAVE),
        ("ultra", ULTRACAVE),
        ("wenyan-full", MEGACAVE),
    ] {
        let request = format!(r#"{{"mode":"preview","text":"","level":"{level}"}}"#);
        let (status, body) = caveman_test(&request);
        assert_eq!(status, 200);
        assert_eq!(body["text"], json!(prompt));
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

#[test]
fn mr_clean_coding_only_with_on_demand_refs() {
    // Non-coding turn: zero injection (upstream zero-hook).
    let chat = parse(r#"{"messages":[{"role":"user","content":"hi, how are you?"}]}"#);
    assert_eq!(mr_clean_prompt(&chat), None);
    // Coding ask: core only, no reference bulk.
    let code = parse(r#"{"messages":[{"role":"user","content":"refactor this Rust function"}]}"#);
    let prompt = mr_clean_prompt(&code).expect("coding");
    assert!(prompt.contains("Pattern Gate"));
    assert!(!prompt.contains("Abstract Factory"));
    // Explicit asks append only their reference.
    let review = parse(r#"{"messages":[{"role":"user","content":"code review this diff"}]}"#);
    assert!(
        mr_clean_prompt(&review)
            .expect("review")
            .contains("Must Fix")
    );
    let gof = parse(r#"{"messages":[{"role":"user","content":"which design pattern fits?"}]}"#);
    assert!(
        mr_clean_prompt(&gof)
            .expect("gof")
            .contains("Abstract Factory")
    );
    // Tool-bearing agent request counts as coding even
    // when the latest turn is terse; apply chain injects.
    let mut cfg = StyleSavers::off();
    cfg.mr_clean.enabled = true;
    let agent = parse(
        r#"{"tools":[{"type":"function","function":{"name":"read"}}],"messages":[{"role":"user","content":"continue"}]}"#,
    );
    let out = apply_style_savers(&agent, &cfg, false).to_json_string();
    assert!(out.contains("Mr.Clean"), "{out}");
    let out = apply_style_savers(&chat, &cfg, false).to_json_string();
    assert!(!out.contains("Mr.Clean"), "{out}");
}
