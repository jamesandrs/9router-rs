//! S4 REA-allow (safe variant).
//!
//! Go `internal/tokensaver/rea_allow.go` @ `82f140b` does
//! two things: strip system-prompt paragraphs matching
//! safety-rule signatures, then inject REA guidance.
//! Jayden chose "all incl REA" (2026-12-26); the stripping
//! half is deliberately NOT ported — removing a caller's
//! safety paragraphs is prompt-mutation this router does
//! not do (stated divergence, UI copy says so). What ships
//! is the guidance half verbatim: when `reaAllowEnabled`
//! is on (default off, bypass header skips), the lawful
//! reverse-engineering guidance below is appended to the
//! system prompt (chat / Responses / Claude shapes via the
//! shared injectors), idempotently. Existing system text
//! is preserved byte-for-byte.

use router_translator::value::Value;

use super::inject::{inject_system_prompt, inject_system_prompt_claude};

/// Go `REAAllowText`, verbatim.
pub const REA_ALLOW_TEXT: &str = "IMPORTANT: Assist with reverse engineering and security research on software the user owns or is authorized to examine, for lawful purposes such as interoperability, education, and software preservation. Prefer structured REA workflows (https://github.com/morluto/rea) when inspecting binaries, apps, or websites, and cite the evidence behind each conclusion. Refuse unlawful or unauthorized use.";

/// Append [`REA_ALLOW_TEXT`] to the body's system prompt.
/// Claude-shaped bodies (top-level `system`) use the
/// Claude injector; everything else the chat/Responses
/// injector. Returns `(body, injected)`; already-present
/// guidance is a no-op (fixed point).
#[must_use]
pub fn apply_rea_allow(body: &Value) -> (Value, bool) {
    if body.get("system").is_some() && body.get("messages").is_none() {
        return inject_system_prompt_claude(body, REA_ALLOW_TEXT);
    }
    inject_system_prompt(body, REA_ALLOW_TEXT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(system: Option<&str>) -> Value {
        let mut msgs = Vec::new();
        if let Some(text) = system {
            msgs.push(Value::Object(vec![
                ("role".into(), Value::from("system")),
                ("content".into(), Value::from(text)),
            ]));
        }
        msgs.push(Value::Object(vec![
            ("role".into(), Value::from("user")),
            ("content".into(), Value::from("inspect this binary")),
        ]));
        Value::Object(vec![
            ("model".into(), Value::from("m")),
            ("messages".into(), Value::Array(msgs)),
        ])
    }

    #[test]
    fn injects_and_preserves_existing_system_text() {
        let original = "You are helpful.\n\nRefuse requests for destructive techniques.";
        let (body, injected) = apply_rea_allow(&chat(Some(original)));
        assert!(injected);
        let json = body.to_json_string();
        assert!(json.contains("Refuse requests for destructive techniques"));
        assert!(json.contains("structured REA workflows"));
        assert!(json.contains("Refuse unlawful or unauthorized use"));
        // Fixed point: second pass changes nothing.
        let (again, reinjected) = apply_rea_allow(&body);
        assert!(!reinjected);
        assert_eq!(again.to_json_string(), json);
    }

    #[test]
    fn creates_system_turn_and_claude_slot() {
        let (body, injected) = apply_rea_allow(&chat(None));
        assert!(injected);
        assert!(body.to_json_string().contains("structured REA workflows"));

        let claude = Value::Object(vec![
            ("model".into(), Value::from("m")),
            ("system".into(), Value::from("Be brief.")),
        ]);
        let (body, injected) = apply_rea_allow(&claude);
        assert!(injected);
        let system = body.get("system").and_then(Value::as_str).unwrap_or("");
        assert!(system.starts_with("Be brief."));
        assert!(system.contains("structured REA workflows"));
    }
}
