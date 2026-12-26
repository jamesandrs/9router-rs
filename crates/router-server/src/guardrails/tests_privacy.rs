//! G4 privacy placeholder tests.

use serde_json::{Map, json};

use super::privacy::{PrivacyMasker, privacy_masking_enabled};

#[test]
fn privacy_setting_defaults_off() {
    assert!(!privacy_masking_enabled(&Map::new()));
    let mut raw = Map::new();
    raw.insert("privacyMaskingEnabled".to_string(), json!(true));
    assert!(privacy_masking_enabled(&raw));
    raw.insert("privacyMaskingEnabled".to_string(), json!("0"));
    assert!(!privacy_masking_enabled(&raw));
}

#[test]
fn placeholders_stable_restore_roundtrip() {
    let body = r#"{"model":"m","messages":[{"role":"user","content":"mail jayden@example.com key sk-1234567890abcdefghij again jayden@example.com"}]}"#;
    let (masked, privacy) = PrivacyMasker::mask_body(body).expect("mask");
    assert!(!masked.contains("jayden@example.com"), "{masked}");
    assert!(!masked.contains("sk-1234567890abcdefghij"), "{masked}");
    assert!(masked.contains("{{EMAIL_ADDRESS_"), "{masked}");
    assert!(masked.contains("{{OPENAI_API_KEY_"), "{masked}");
    // Same value, same placeholder (twice in body).
    assert_eq!(masked.matches("{{EMAIL_ADDRESS_").count(), 2);
    assert_eq!(privacy.len(), 2);
    // Debug never carries values.
    assert!(!format!("{privacy:?}").contains("jayden"));
    // Reply restore round-trips; forged placeholder (not in
    // this request's table) passes through untouched.
    let reply = format!(
        r#"{{"choices":[{{"message":{{"content":"echo {} and {{{{EMAIL_ADDRESS_deadbeef}}}}"}}}}]}}"#,
        masked
            .split("{{EMAIL_ADDRESS_")
            .nth(1)
            .map(|rest| format!("{{{{EMAIL_ADDRESS_{}", &rest[..10]))
            .expect("placeholder")
    );
    let restored = String::from_utf8(privacy.restore_body(reply.as_bytes())).expect("utf8");
    assert!(restored.contains("echo jayden@example.com"), "{restored}");
    assert!(
        restored.contains("{{EMAIL_ADDRESS_deadbeef}}"),
        "{restored}"
    );
    // Stability across requests: fresh masker, same placeholder.
    let (masked2, _) = PrivacyMasker::mask_body(body).expect("mask2");
    assert_eq!(masked, masked2);
}

#[test]
fn structural_fields_and_clean_body_untouched() {
    let body = r#"{"model":"jayden@example.com","messages":[{"role":"user","content":"hello"}]}"#;
    let (masked, privacy) = PrivacyMasker::mask_body(body).expect("mask");
    assert!(privacy.is_empty());
    assert_eq!(masked, body, "clean body forwards byte-identical");
}

#[test]
fn fail_closed_on_non_object() {
    assert!(PrivacyMasker::mask_body("[1,2]").is_none());
    assert!(PrivacyMasker::mask_body("not json").is_none());
}

#[test]
fn stream_split_placeholder_restores() {
    let body = r#"{"model":"m","messages":[{"role":"user","content":"mail jayden@example.com"}]}"#;
    let (masked, privacy) = PrivacyMasker::mask_body(body).expect("mask");
    let placeholder = masked
        .split('"')
        .find(|part| part.contains("{{EMAIL_ADDRESS_"))
        .and_then(|part| part.split_whitespace().last())
        .expect("placeholder")
        .to_string();
    let (head, tail) = placeholder.split_at(12);
    let sse = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{head}\"}}}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"{tail} done\"}}}}]}}\n\ndata: [DONE]\n"
    );
    let restored = String::from_utf8(privacy.restore_body(sse.as_bytes())).expect("utf8");
    assert!(restored.contains("jayden@example.com done"), "{restored}");
    assert!(!restored.contains("{{EMAIL"), "{restored}");
}
