//! Governance V7 (key templates) CRUD/preview/apply.

use super::super::*;
use super::{FIXED_MINT, temp_store};

const NOW: &str = "2026-12-27T12:00:00Z";
const POLICY: &str = r#"{"schemaVersion":1,
  "rateLimit":{"rpm":10,"tpm":1000,"rph":100,"rpd":500,
    "concurrency":2},
  "tokenQuota":5000,"queueTimeoutMs":250,
  "budget":{"limitMicros":2000000,"limitTokens":9000,
    "period":"daily","alertPct":75,"hardCutoff":true},
  "contextLimit":4096,
  "expiry":{"mode":"relative","ttlSeconds":86400},
  "allowedModels":["tpl-model"]}"#;

fn op(store: &mut KeyStore, name: &str, body: &str) -> Outcome {
    apply_op(store, name, "", body, NOW, &FIXED_MINT)
}

#[test]
fn templates_crud_preview_apply() {
    let (dir, mut store) = temp_store("templates-v7");
    // Empty list shape (Go).
    let list = op(&mut store, "templates_list", "");
    assert_eq!(list.status, 200, "{}", list.body);
    assert_eq!(list.body["templates"].as_array().unwrap().len(), 0);
    assert_eq!(list.body["unreadable"].as_array().unwrap().len(), 0);
    // Preview normalizes + reports stale plan non-blocking.
    let preview = op(
        &mut store,
        "templates_preview",
        &format!(r#"{{"policy":{POLICY}}}"#),
    );
    assert_eq!(preview.status, 200, "{}", preview.body);
    assert_eq!(preview.body["policy"]["rateLimit"]["rpm"], 10);
    assert_eq!(preview.body["issues"].as_array().unwrap().len(), 0);
    // Blocking validation: Go issue shape/message.
    let bad = op(
        &mut store,
        "templates_preview",
        r#"{"policy":{"schemaVersion":2,"rateLimit":{"rpm":-1},
            "expiry":{"mode":"relative","ttlSeconds":0}}}"#,
    );
    assert_eq!(bad.status, 400, "{}", bad.body);
    assert_eq!(bad.body["code"], "VALIDATION_FAILED");
    assert_eq!(bad.body["error"], "The policy is invalid");
    let paths: Vec<&str> = bad.body["issues"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["path"].as_str())
        .collect();
    assert!(paths.contains(&"policy.schemaVersion"), "{paths:?}");
    assert!(paths.contains(&"policy.rateLimit.rpm"), "{paths:?}");
    assert!(paths.contains(&"policy.expiry.ttlSeconds"), "{paths:?}");
    // Create from policy 201, duplicate name 409 any case.
    let created = op(
        &mut store,
        "templates_create",
        &format!(
            r#"{{"name":"Reseller tier","description":"caps",
                "policy":{POLICY}}}"#
        ),
    );
    assert_eq!(created.status, 201, "{}", created.body);
    assert_eq!(created.body["template"]["name"], "Reseller tier");
    assert_eq!(
        created.body["template"]["policy"]["budget"]["period"],
        "daily"
    );
    let template_id = created.body["template"]["id"].as_str().unwrap().to_string();
    let dup = op(
        &mut store,
        "templates_create",
        &format!(r#"{{"name":"reseller TIER","policy":{POLICY}}}"#),
    );
    assert_eq!(dup.status, 409, "{}", dup.body);
    assert_eq!(dup.body["code"], "TEMPLATE_NAME_CONFLICT");
    // Exactly-one-source + name required (Go messages).
    let both = op(
        &mut store,
        "templates_create",
        &format!(r#"{{"name":"x","policy":{POLICY},"fromKeyId":"k"}}"#),
    );
    assert_eq!(both.status, 400);
    assert_eq!(
        both.body["error"],
        "Provide exactly one of policy or fromKeyId"
    );
    // Apply at key create: preset fills, explicit rpm wins,
    // relative expiry becomes now+ttl.
    let key = op(
        &mut store,
        "create",
        &format!(
            r#"{{"name":"from-tpl","templateId":"{template_id}",
                "rateLimitRpm":99}}"#
        ),
    );
    assert_eq!(key.status, 200, "{}", key.body);
    let list = op(&mut store, "list", "");
    let row = &list.body[0];
    assert_eq!(row["rateLimitRpm"], 99);
    assert_eq!(row["rateLimitTpm"], 1000);
    assert_eq!(row["rateLimitConcurrency"], 2);
    assert_eq!(row["tokenQuota"], 5000);
    assert_eq!(row["queueTimeoutMs"], 250);
    assert_eq!(row["contextLimit"], 4096);
    assert_eq!(row["limitMicros"], 2_000_000);
    assert_eq!(row["budgetPeriod"], "daily");
    assert_eq!(row["allowedModels"][0], "tpl-model");
    assert_eq!(row["expiresAt"], "2026-12-28T12:00:00Z");
    // Unknown template refused, nothing created.
    let bad_key = op(&mut store, "create", r#"{"name":"x","templateId":"nope"}"#);
    assert_eq!(bad_key.status, 400);
    assert_eq!(bad_key.body["error"]["message"], "unknown template: nope");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn templates_snapshot_from_key() {
    let (dir, mut store) = temp_store("templates-v7-snap");
    let key = op(
        &mut store,
        "create",
        r#"{"name":"src","rateLimitRpm":99,"expiresAt":"2026-12-28T12:00:00Z"}"#,
    );
    assert_eq!(key.status, 200, "{}", key.body);
    // Snapshot from key: expiry converts to relative with
    // warning; create needs no ack for that warning.
    let key_id = key.body["id"].as_str().unwrap().to_string();
    let snap = op(
        &mut store,
        "templates_preview",
        &format!(r#"{{"fromKeyId":"{key_id}"}}"#),
    );
    assert_eq!(snap.status, 200, "{}", snap.body);
    assert_eq!(snap.body["policy"]["rateLimit"]["rpm"], 99);
    assert_eq!(snap.body["policy"]["expiry"]["mode"], "relative");
    assert_eq!(snap.body["policy"]["expiry"]["ttlSeconds"], 86400);
    assert_eq!(
        snap.body["warnings"][0]["code"],
        "EXPIRY_CONVERTED_TO_RELATIVE"
    );
    let from_key = op(
        &mut store,
        "templates_create",
        &format!(r#"{{"name":"snapshot","fromKeyId":"{key_id}"}}"#),
    );
    assert_eq!(from_key.status, 201, "{}", from_key.body);
    assert_eq!(from_key.body["template"]["sourceKeyId"], key_id);
    // Unknown source key 404 Go shape.
    let missing = op(&mut store, "templates_preview", r#"{"fromKeyId":"nope"}"#);
    assert_eq!(missing.status, 404);
    assert_eq!(missing.body["code"], "KEY_NOT_FOUND");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn templates_expired_source_needs_ack() {
    let (dir, mut store) = temp_store("templates-v7-ack");
    let key = op(
        &mut store,
        "create",
        r#"{"name":"old","expiresAt":"2026-12-26T12:00:00Z"}"#,
    );
    assert_eq!(key.status, 200, "{}", key.body);
    let key_id = key.body["id"].as_str().unwrap().to_string();
    // Created at NOW, expiry before creation: KEY_EXPIRED
    // + not derivable, both acknowledgement-required.
    let refused = op(
        &mut store,
        "templates_create",
        &format!(r#"{{"name":"old-tpl","fromKeyId":"{key_id}"}}"#),
    );
    assert_eq!(refused.status, 409, "{}", refused.body);
    assert_eq!(refused.body["code"], "ACKNOWLEDGEMENT_REQUIRED");
    let accepted = op(
        &mut store,
        "templates_create",
        &format!(
            r#"{{"name":"old-tpl","fromKeyId":"{key_id}",
                "acknowledge":["KEY_EXPIRED",
                "EXPIRY_NOT_DERIVABLE"]}}"#
        ),
    );
    assert_eq!(accepted.status, 201, "{}", accepted.body);
    assert_eq!(
        accepted.body["template"]["policy"]["expiry"]["mode"],
        "none"
    );
    let _ = std::fs::remove_dir_all(dir);
}
