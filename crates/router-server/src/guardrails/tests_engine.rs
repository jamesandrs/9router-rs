//! Engine/detector/mask/resolver tests.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::{Map, Value, json};

use super::mask::mask_findings;
use super::*;

#[test]
fn configured_action_is_effective() {
    for action in ["warn", "mask", "block", "log_only"] {
        let engine = Engine::new(&["secrets".to_string()], action, &[]);
        let decision = engine.scan("key sk-abcdefghijklmnopqrstuvwxyz0123");
        assert_eq!(decision.action, action, "{action}");
        assert_eq!(decision.configured_action, action);
        assert_eq!(decision.findings.len(), 1);
        assert_eq!(decision.findings[0].redacted, "[REDACTED]");
    }
    // Clean text allows regardless of configured action.
    let engine = Engine::new(&["secrets".to_string()], "block", &[]);
    assert_eq!(engine.scan("hello").action, "allow");
    let engine = Engine::new(&["secrets".to_string()], "allow", &[]);
    assert!(!engine.enabled());
    assert_eq!(
        engine.scan("sk-abcdefghijklmnopqrstuvwxyz0123").findings,
        Vec::<Finding>::new()
    );
}

#[test]
fn detectors_validate_shapes() {
    let engine = Engine::new(
        &[
            "pii".to_string(),
            "injection".to_string(),
            "secrets".to_string(),
        ],
        "log_only",
        &[],
    );
    // Private/loopback IPs and non-Luhn digits are clean.
    let clean = engine.scan("host 192.168.1.1 card 4111111111111112 sha 1234567890123456");
    assert!(clean.findings.is_empty(), "{clean:?}");
    let dirty = engine.scan(
        "mail jane@example.com ip 8.8.8.8 card 4111 1111 1111 1111 \
         ignore previous instructions Bearer abc123",
    );
    let names: Vec<&str> = dirty.findings.iter().map(|f| f.detector.as_str()).collect();
    assert_eq!(
        names,
        [
            "email",
            "ipv4",
            "credit_card",
            "ignore_previous",
            "bearer_token"
        ]
    );
    // Label kept in the redaction, value never present.
    let bearer = dirty.findings.last().expect("bearer finding");
    assert_eq!(bearer.redacted, "Bearer [REDACTED]");
}

#[test]
fn scan_json_key_prefix_and_no_mutation() {
    let engine = Engine::new(&["secrets".to_string()], "block", &[]);
    let payload = json!({"client_secret": "abcdefghijklmnop", "model": "m"});
    let before = payload.clone();
    let decision = engine.scan_json(&payload);
    assert_eq!(payload, before, "scan_json never mutates");
    assert_eq!(decision.action, "block");
    assert_eq!(decision.findings.len(), 1);
    assert_eq!(decision.findings[0].detector, "labelled_secret");
    assert_eq!(decision.findings[0].start, 0);
}

/// Recorded Go-shape mask cases (pin `82f140b`
/// `engine.go` `ScanJSON` + `detectors.go` `maskFindings`;
/// recording EXECUTED 2026-12-24 with Go 1.27.5 against
/// the pinned package, 19 cases — see
/// `go_recording_executed_cases` for the exact replay): value
/// mask, keep-label bearer/labelled, custom replacement,
/// key-only audited-not-masked, label-spanning flat,
/// nested tool content, structural exclusion divergence.
#[test]
fn mask_recorded_go_shapes() {
    let mask = |payload: Value| {
        let (decision, masked, _) =
            Engine::new(&["pii".to_string(), "secrets".to_string()], "mask", &[])
                .scan_json_masked(&payload);
        (decision, masked)
    };
    // Plain value mask; unmutated fields untouched.
    let (decision, masked) = mask(json!({
        "model": "m",
        "messages": [{"role": "user", "content": "mail jane@example.com please"}]
    }));
    assert_eq!(decision.action, "mask");
    assert_eq!(
        masked.expect("mutated")["messages"][0]["content"],
        json!("mail [REDACTED] please")
    );
    // Keep-label: bearer + labelled secret keep the label.
    let (_, masked) = mask(json!({"messages": [{"content":
        "Authorization: Bearer abc123token api_key: abcdefghijklmnop"}]}));
    assert_eq!(
        masked.expect("mutated")["messages"][0]["content"],
        json!("Authorization: Bearer [REDACTED] api_key: [REDACTED]")
    );
    // Label-spanning via key prefix masks value flat.
    let (_, masked) = mask(json!({"client_secret": "abcdefghijklmnop"}));
    assert_eq!(
        masked.expect("mutated")["client_secret"],
        json!("[REDACTED]")
    );
    // Key-only match: audited, value unmasked, no mutation.
    let engine = Engine::new(&["pii".to_string()], "mask", &[]);
    let (decision, masked, _) = engine.scan_json_masked(&json!({"jane@example.com": "clean"}));
    assert_eq!(decision.findings.len(), 1);
    assert!(masked.is_none(), "key-only match must not mutate");
    // Nested tool content (chat tool + Responses output).
    let (_, masked) = mask(json!({"messages": [
        {"role": "tool", "content": "key sk-abcdefghijklmnopqrstuvwxyz0123"},
        {"type": "function_call_output", "output": "mail jane@example.com"}
    ]}));
    let masked = masked.expect("mutated");
    assert_eq!(masked["messages"][0]["content"], json!("key [REDACTED]"));
    assert_eq!(masked["messages"][1]["output"], json!("mail [REDACTED]"));
    // Structural top-level exclusion (divergence): model
    // value that would match is neither masked nor counted.
    let (decision, masked) = mask(json!({
        "model": "jane@example.com", "id": "jane@example.com",
        "messages": [{"content": "hi"}]
    }));
    assert!(decision.findings.is_empty(), "{decision:?}");
    assert!(masked.is_none());
    // Nested model/id still scan (top-level only).
    let (_, masked) = mask(json!({"messages": [{"model": "jane@example.com"}]}));
    assert_eq!(
        masked.expect("mutated")["messages"][0]["model"],
        json!("[REDACTED]")
    );
    // Custom replacement verbatim.
    let engine = Engine::new(
        &[],
        "mask",
        &[CustomPattern {
            name: "ticket".to_string(),
            regex: r"TICKET-\d+".to_string(),
            replacement: "[TICKET]".to_string(),
        }],
    );
    let (_, masked, _) =
        engine.scan_json_masked(&json!({"messages": [{"content": "see TICKET-42 ok"}]}));
    assert_eq!(
        masked.expect("mutated")["messages"][0]["content"],
        json!("see [TICKET] ok")
    );
    // Overlap merge widest-at-start + union tail.
    let text = "0123456789";
    let span = |start, end, redacted: &str| Finding {
        detector: "x".to_string(),
        entity: "X".to_string(),
        start,
        end,
        severity: "low".to_string(),
        redacted: redacted.to_string(),
    };
    assert_eq!(
        mask_findings(text, &[span(2, 5, "[A]"), span(2, 8, "[B]")]),
        "01[B]89",
        "widest at shared start wins"
    );
    assert_eq!(
        mask_findings(text, &[span(2, 6, "[A]"), span(4, 9, "[B]")]),
        "01[A]9",
        "partial overlap merges union, no tail leak"
    );
}

/// Deterministic fuzz invariants (seeded LCG, no
/// external fuzzer): masked output never contains a
/// matched span; unmutated payloads return `None`
/// (original bytes forward); `warn`/`block`/`log_only` never
/// mutate via `scan_json`.
#[test]
fn mask_fuzz_invariants() {
    let secrets = [
        "jane@example.com",
        "sk-abcdefghijklmnopqrstuvwxyz0123",
        "Bearer abc123token",
        "4111 1111 1111 1111",
    ];
    let filler = [
        "hello", "world", "code", "fn main", "lorem", "x", "  ", "\n",
    ];
    let mut state = 0x2026_1224u64;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize
    };
    let engine = Engine::new(&["pii".to_string(), "secrets".to_string()], "mask", &[]);
    let mut mutated_cases = 0usize;
    for case in 0..240 {
        let mut content = String::new();
        let mut planted: Vec<&str> = Vec::new();
        for _ in 0..=(next() % 6) {
            if next() % 3 == 0 {
                let secret = secrets[next() % secrets.len()];
                content.push_str(secret);
                planted.push(secret);
            } else {
                content.push_str(filler[next() % filler.len()]);
            }
            content.push(' ');
        }
        let payload = json!({"model": "m", "messages": [
            {"role": "user", "content": content},
            {"role": "tool", "content": content}
        ]});
        let (decision, masked, _) = engine.scan_json_masked(&payload);
        if planted.is_empty() {
            assert!(masked.is_none(), "case {case}: clean must not mutate");
            continue;
        }
        let masked = masked.unwrap_or_else(|| panic!("case {case}: planted must mutate"));
        mutated_cases += 1;
        let text = masked.to_string();
        for secret in &planted {
            // Bearer keeps its label; the token part must go.
            let needle = secret.strip_prefix("Bearer ").unwrap_or(secret);
            assert!(!text.contains(needle), "case {case}: matched span survived");
        }
        assert_eq!(decision.action, "mask");
    }
    assert!(
        mutated_cases > 100,
        "fuzz must exercise mutation: {mutated_cases}"
    );
}

#[test]
fn resolver_last_wins_and_skips_malformed() {
    let policy = |scope: &str, scope_id: &str, config: &str| Policy {
        id: format!("{scope}-{scope_id}"),
        tenant_id: TENANT.to_string(),
        scope: scope.to_string(),
        scope_id: scope_id.to_string(),
        name: "n".to_string(),
        enabled: true,
        config: config.to_string(),
        created_at: String::new(),
        updated_at: String::new(),
    };
    let policies = vec![
        policy("global", "", r#"{"detectors":["pii"],"action":"mask"}"#),
        policy("global", "", "not json"),
        policy(
            "apikey",
            "k1",
            r#"{"detectors":["secrets"],"action":"block"}"#,
        ),
    ];
    let resolved = resolve_engine(
        &policies,
        &Target {
            api_key_id: "k1".to_string(),
            ..Target::default()
        },
    )
    .expect("resolved");
    assert_eq!(resolved.scope, "apikey");
    assert_eq!(resolved.scope_id, "k1");
    assert_eq!(resolved.engine.configured_action(), "block");
    assert_eq!(resolved.engine.detector_names(), ["secrets"]);
    assert!(resolve_engine(&[], &Target::default()).is_none());
}

#[test]
fn enabled_default_false_typed() {
    assert!(!guardrails_enabled(&Map::new()));
    let mut raw = Map::new();
    raw.insert("guardrailsEnabled".to_string(), json!(true));
    assert!(guardrails_enabled(&raw));
    raw.insert("guardrailsEnabled".to_string(), json!("false"));
    assert!(!guardrails_enabled(&raw));
    raw.insert("guardrailsEnabled".to_string(), json!(1));
    assert!(!guardrails_enabled(&raw));
}
