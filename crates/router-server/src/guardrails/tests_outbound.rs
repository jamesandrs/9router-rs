//! Outbound scan and store-mode tests.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::{Map, Value, json};

use super::stream::stream_transform_allow;
use super::test_support::temp_store;
use super::*;

fn target(provider: &str, model: &str, api_key_id: &str) -> Target {
    Target {
        provider: provider.to_string(),
        model: model.to_string(),
        api_key_id: api_key_id.to_string(),
    }
}

fn zen() -> Target {
    target("zen", "big-pickle", "")
}

fn zen_key() -> Target {
    target("zen", "big-pickle", "k1")
}

fn zen_other() -> Target {
    target("zen", "other", "")
}

fn seed_policy(store: &Store, now: i64, scope: &str, scope_id: &str, action: &str) {
    let mut policy = Policy {
        id: format!("{scope}-{scope_id}-{action}"),
        tenant_id: TENANT.to_string(),
        scope: scope.to_string(),
        scope_id: scope_id.to_string(),
        name: "n".to_string(),
        enabled: true,
        config: format!(r#"{{"detectors":["pii"],"action":"{action}"}}"#),
        created_at: String::new(),
        updated_at: String::new(),
    };
    store.create_policy(&mut policy, now).expect("seed policy");
}

fn policy_effective_action(scope: &str) -> Value {
    Policy {
        id: "x".to_string(),
        tenant_id: TENANT.to_string(),
        scope: scope.to_string(),
        scope_id: "s".to_string(),
        name: "n".to_string(),
        enabled: true,
        config: r#"{"detectors":["pii"],"action":"block"}"#.to_string(),
        created_at: String::new(),
        updated_at: String::new(),
    }
    .view()["effectiveAction"]
        .clone()
}

fn outbound_resolution_phase(store: &Store, raw: &Map<String, Value>, body: &str, now: i64) {
    // No policy: pass, no audit.
    assert_eq!(
        outbound_scan(store, raw, &zen(), body, None, now),
        Verdict::Pass
    );
    // Global mask; model block replaces it for that model
    // only; apikey warn replaces both for that key.
    seed_policy(store, now, "global", "", "mask");
    seed_policy(store, now, "model", "big-pickle", "block");
    seed_policy(store, now, "apikey", "k1", "warn");
    // Disabled switch: no scan, no audit.
    assert_eq!(
        outbound_scan(store, &Map::new(), &zen(), body, None, now),
        Verdict::Pass
    );
    assert_eq!(store.list_logs(10).expect("logs").len(), 0);
    // Model scope wins over global: block.
    assert_eq!(
        outbound_scan(store, raw, &zen(), body, None, now),
        Verdict::Block
    );
    // Other model falls back to global mask; usage and
    // structural fields survive, content redacted.
    let Verdict::Masked(masked) = outbound_scan(
        store,
        raw,
        &Target {
            provider: "zen".into(),
            model: "other".into(),
            api_key_id: String::new(),
        },
        body,
        None,
        now,
    ) else {
        panic!("global mask must mask");
    };
    let masked: Value = serde_json::from_str(&masked).expect("masked json");
    assert_eq!(
        masked["choices"][0]["message"]["content"],
        json!("mail [REDACTED] please")
    );
    assert_eq!(masked["model"], json!("big-pickle"));
    assert_eq!(masked["usage"]["completion_tokens"], json!(5));
    // Apikey scope wins over model: warn passes original.
    assert_eq!(
        outbound_scan(store, raw, &zen_key(), body, None, now),
        Verdict::Pass
    );
    // Plain-text body under global mask (other model).
    assert_eq!(
        outbound_scan(store, raw, &zen_other(), "mail jane@example.com", None, now),
        Verdict::Masked("mail [REDACTED]".to_string())
    );
}

fn outbound_audit_phase(store: &Store, raw: &Map<String, Value>, now: i64) {
    // Clean body: pass, no new audit.
    let before = store.list_logs(10).expect("logs").len();
    assert_eq!(
        outbound_scan(
            store,
            raw,
            &zen_other(),
            r#"{"choices":[{"message":{"content":"hi"}}]}"#,
            None,
            now
        ),
        Verdict::Pass
    );
    assert_eq!(store.list_logs(10).expect("logs").len(), before);
    // Oversize: fail-open pass, audited outbound.
    let oversize = "x".repeat(MAX_SCAN_BODY + 1);
    assert_eq!(
        outbound_scan(store, raw, &zen_other(), &oversize, None, now),
        Verdict::Pass
    );
    let logs = store.list_logs(20).expect("logs");
    let outbound: Vec<&LogRow> = logs
        .iter()
        .filter(|row| row.direction == "outbound")
        .collect();
    assert_eq!(outbound.len(), 5, "{logs:?}");
    let actions: Vec<&str> = outbound.iter().map(|row| row.action.as_str()).collect();
    for want in ["block", "mask", "warn", "fail_open"] {
        assert!(actions.contains(&want), "{actions:?} lacks {want}");
    }
    assert!(
        outbound
            .iter()
            .all(|row| row.model == "big-pickle" || row.model == "other"),
        "audit carries requested model"
    );
    assert!(
        !serde_json::to_string(&logs)
            .expect("logs json")
            .contains("jane@example.com"),
        "matched text never logged outbound"
    );
}

fn policy_view_phase() {
    // Provider view reports outbound:<action> (resolves
    // outbound by actual final provider, never inbound);
    // chain stays stored_not_resolved; model reports its
    // configured (outbound) action.
    assert_eq!(policy_effective_action("model"), json!("block"));
    assert_eq!(policy_effective_action("provider"), json!("outbound:block"));
    assert_eq!(
        policy_effective_action("chain"),
        json!("stored_not_resolved")
    );
}

#[test]
fn outbound_scan_resolution_audit_and_verdicts() {
    let (store, dir) = temp_store("outbound");
    let now = 1_767_225_600_000i64;
    let mut raw = Map::new();
    raw.insert("guardrailsEnabled".to_string(), json!(true));
    let body = r#"{"id":"chatcmpl-1","object":"chat.completion","model":"big-pickle","choices":[{"message":{"role":"assistant","content":"mail jane@example.com please"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":5}}"#;
    outbound_resolution_phase(&store, &raw, body, now);
    outbound_audit_phase(&store, &raw, now);
    policy_view_phase();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn store_file_is_0600() {
    let (store, dir) = temp_store("mode");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(store.path())
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// G3 mask-allow: inbound-masked value echoed outbound
/// passes under mask; unrelated value still masks; block
/// never restores; originals never enter audit rows.
#[test]
fn mask_allow_restores_echo_only_under_mask() {
    let (store, dir) = temp_store("mask-allow");
    let now = 1_767_225_600_000i64;
    let mut raw = Map::new();
    raw.insert("guardrailsEnabled".to_string(), json!(true));
    seed_policy(&store, now, "global", "", "mask");
    let (verdict, allow) = inbound_scan(
        &store,
        &raw,
        "",
        r#"{"model":"m","messages":[{"content":"mail jane@example.com"}]}"#,
        now,
    );
    assert!(matches!(verdict, Verdict::Masked(_)));
    assert_eq!(allow.len(), 1);
    assert!(format!("{allow:?}").contains("1 values"));
    // Echo of the inbound-masked value: restored (Pass).
    assert_eq!(
        outbound_scan_allow(
            &store,
            &raw,
            &zen(),
            "you sent jane@example.com earlier",
            None,
            &allow,
            now,
        ),
        Verdict::Pass
    );
    // Unrelated provider-produced value still masks, and
    // the restored echo beside it survives.
    assert_eq!(
        outbound_scan_allow(
            &store,
            &raw,
            &zen(),
            "jane@example.com and bob@example.org",
            None,
            &allow,
            now,
        ),
        Verdict::Masked("jane@example.com and [REDACTED]".to_string())
    );
    // JSON body echo passes byte-identical.
    let body = r#"{"choices":[{"message":{"content":"echo jane@example.com"}}]}"#;
    assert_eq!(
        outbound_scan_allow(&store, &raw, &zen(), body, None, &allow, now),
        Verdict::Pass
    );
    // Block policy never restores.
    seed_policy(&store, now, "model", "big-pickle", "block");
    assert_eq!(
        outbound_scan_allow(
            &store,
            &raw,
            &zen(),
            "echo jane@example.com",
            None,
            &allow,
            now,
        ),
        Verdict::Block
    );
    // Audit rows never carry the original value.
    let logs = store.list_logs(50).expect("logs");
    assert!(
        !format!("{logs:?}").contains("jane@example.com"),
        "original must never be audited"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// G3 stream: split echo restores under mask; unrelated masks.
#[test]
fn stream_mask_allow_restores_split_echo() {
    let engine = Engine::new(&["pii".to_string()], "mask", &[]);
    let payload = json!({"messages": [{"content": "mail jane@example.com"}]});
    let (_, _, allow) = engine.scan_json_masked(&payload);
    let frame = |text: &str| {
        format!(
            "data: {}\n\n",
            json!({"choices": [{"delta": {"content": text}}]})
        )
    };
    let body = format!(
        "{}{}data: [DONE]\n\n",
        frame("echo jane@exa"),
        frame("mple.com and bob@example.org")
    );
    let outcome = stream_transform_allow(&engine, &body, &allow);
    let StreamVerdict::Masked(masked) = &outcome.verdict else {
        panic!("want Masked, got {:?}", outcome.verdict)
    };
    assert!(
        masked.contains("jane@exa") && masked.contains("mple.com"),
        "{masked}"
    );
    assert!(!masked.contains("bob@example.org"), "{masked}");
    for audit in &outcome.audits {
        let findings = serde_json::to_string(&audit.decision.findings).unwrap_or_default();
        assert!(!findings.contains("jane@example.com"), "never audited");
    }
}
