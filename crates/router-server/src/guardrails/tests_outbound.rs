//! Outbound scan and store-mode tests.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::{Map, Value, json};

use super::test_support::temp_store;
use super::*;

#[test]
#[allow(clippy::too_many_lines)] // one outbound pass
fn outbound_scan_resolution_audit_and_verdicts() {
    let (store, dir) = temp_store("outbound");
    let now = 1_767_225_600_000i64;
    let mut raw = Map::new();
    raw.insert("guardrailsEnabled".to_string(), json!(true));
    let body = r#"{"id":"chatcmpl-1","object":"chat.completion","model":"big-pickle","choices":[{"message":{"role":"assistant","content":"mail jane@example.com please"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":5}}"#;
    // No policy: pass, no audit.
    assert_eq!(
        outbound_scan(&store, &raw, "", "zen", "big-pickle", body, now),
        Verdict::Pass
    );
    // Global mask; model block replaces it for that model
    // only; apikey warn replaces both for that key.
    let seed = |scope: &str, scope_id: &str, action: &str| {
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
    };
    seed("global", "", "mask");
    seed("model", "big-pickle", "block");
    seed("apikey", "k1", "warn");
    // Disabled switch: no scan, no audit.
    assert_eq!(
        outbound_scan(&store, &Map::new(), "", "zen", "big-pickle", body, now),
        Verdict::Pass
    );
    assert_eq!(store.list_logs(10).expect("logs").len(), 0);
    // Model scope wins over global: block.
    assert_eq!(
        outbound_scan(&store, &raw, "", "zen", "big-pickle", body, now),
        Verdict::Block
    );
    // Other model falls back to global mask; usage and
    // structural fields survive, content redacted.
    let Verdict::Masked(masked) = outbound_scan(&store, &raw, "", "zen", "other", body, now) else {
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
        outbound_scan(&store, &raw, "k1", "zen", "big-pickle", body, now),
        Verdict::Pass
    );
    // Plain-text body under global mask (other model).
    assert_eq!(
        outbound_scan(
            &store,
            &raw,
            "",
            "zen",
            "other",
            "mail jane@example.com",
            now
        ),
        Verdict::Masked("mail [REDACTED]".to_string())
    );
    // Clean body: pass, no new audit.
    let before = store.list_logs(10).expect("logs").len();
    assert_eq!(
        outbound_scan(
            &store,
            &raw,
            "",
            "zen",
            "other",
            r#"{"choices":[{"message":{"content":"hi"}}]}"#,
            now
        ),
        Verdict::Pass
    );
    assert_eq!(store.list_logs(10).expect("logs").len(), before);
    // Oversize: fail-open pass, audited outbound.
    let oversize = "x".repeat(MAX_SCAN_BODY + 1);
    assert_eq!(
        outbound_scan(&store, &raw, "", "zen", "other", &oversize, now),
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
    // Provider view reports outbound:<action> (resolves
    // outbound by actual final provider, never inbound);
    // chain stays stored_not_resolved; model reports its
    // configured (outbound) action.
    let view = |scope: &str| {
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
    };
    assert_eq!(view("model"), json!("block"));
    assert_eq!(view("provider"), json!("outbound:block"));
    assert_eq!(view("chain"), json!("stored_not_resolved"));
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
