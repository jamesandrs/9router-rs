use std::path::PathBuf;

use super::auth::rfc3339_ms;
use super::*;

mod v1;

pub(super) fn temp_store(tag: &str) -> (PathBuf, KeyStore) {
    let dir = std::env::temp_dir().join(format!("9router-keys-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = KeyStore::open(&dir).unwrap();
    (dir, store)
}

// Mint seam shape (`mint` is fallible in production);
// a fn-pointer closure, not a fn, so no wrap to remove.
pub(super) const FIXED_MINT: fn() -> std::io::Result<(String, String)> = || {
    Ok((
        "11111111-2222-4333-8444-555555555555".to_string(),
        format!("sk-{}", "ab".repeat(32)),
    ))
};

#[test]
fn mask_matches_go() {
    assert_eq!(mask_secret("short"), "***");
    assert_eq!(mask_secret("sk-123456789"), "***");
    let secret = format!("sk-{}", "ab".repeat(32));
    let masked = mask_secret(&secret);
    assert_eq!(masked.chars().count(), secret.chars().count());
    assert!(masked.starts_with("sk-a"));
    assert!(masked.ends_with("abab"));
}

#[test]
fn rfc3339_known_instants() {
    assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(rfc3339_utc(1_767_225_600_000), "2026-01-01T00:00:00Z");
    assert_eq!(rfc3339_utc(951_782_400_000), "2000-02-29T00:00:00Z");
}

#[test]
fn create_list_rotate_revoke_cycle() {
    let (dir, mut store) = temp_store("cycle");
    let now = "2026-12-23T00:00:00Z";
    let created = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"  Prod  "}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(created.status, 200);
    let secret = created.body["key"].as_str().unwrap().to_string();
    let id = created.body["id"].as_str().unwrap().to_string();
    assert_eq!(
        store.lookup_active(&secret, now).as_deref(),
        Some(id.as_str())
    );

    let list = apply_op(&mut store, "list", "", "", now, &FIXED_MINT);
    let row = &list.body[0];
    assert_eq!(row["key"], "");
    assert_eq!(row["name"], "Prod");
    assert_eq!(row["isActive"], 1);
    assert!(!list.body.to_string().contains(&secret));

    // Toggle off: lookup dies immediately; toggle on revives.
    let off = apply_op(&mut store, "toggle", &id, "", now, &FIXED_MINT);
    assert_eq!(off.body["isActive"], false);
    assert_eq!(store.lookup_active(&secret, now), None);
    apply_op(
        &mut store,
        "toggle",
        &id,
        r#"{"isActive":true}"#,
        now,
        &FIXED_MINT,
    );
    assert!(store.lookup_active(&secret, now).is_some());

    // Rotate: old secret dead next lookup, new one live.
    let rotated = apply_op(&mut store, "rotate", &id, "", now, &|| {
        Ok((id.clone(), format!("sk-{}", "cd".repeat(32))))
    });
    let new_secret = rotated.body["key"].as_str().unwrap().to_string();
    assert_eq!(store.lookup_active(&secret, now), None);
    assert_eq!(
        store.lookup_active(&new_secret, now).as_deref(),
        Some(id.as_str())
    );

    // Bulk delete partial failure shape.
    let bulk = apply_op(
        &mut store,
        "bulk_delete",
        "",
        &format!(r#"{{"ids":["{id}","missing"]}}"#),
        now,
        &FIXED_MINT,
    );
    assert_eq!(bulk.body["deleted"], json!([id]));
    assert_eq!(bulk.body["failed"][0]["error"], "Key not found");
    assert_eq!(store.lookup_active(&new_secret, now), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn auth_state_transition_warnings() {
    let (dir, mut store) = temp_store("warn");
    let now = "2026-12-23T00:00:00Z";
    let mint2 = || {
        Ok((
            "22222222-3333-4444-8555-666666666666".to_string(),
            format!("sk-{}", "ef".repeat(32)),
        ))
    };
    let a = apply_op(&mut store, "create", "", "{}", now, &FIXED_MINT);
    let id_a = a.body["id"].as_str().unwrap().to_string();
    let b = apply_op(&mut store, "create", "", "{}", now, &mint2);
    let id_b = b.body["id"].as_str().unwrap().to_string();

    // Toggling one of two active keys off: no warning.
    let off_a = apply_op(&mut store, "toggle", &id_a, "", now, &FIXED_MINT);
    assert!(off_a.body.get("warning").is_none());
    // Toggling the last active key off warns + doctor mirrors.
    let off_b = apply_op(&mut store, "toggle", &id_b, "", now, &FIXED_MINT);
    assert_eq!(off_b.body["warning"], WARN_NO_ACTIVE_KEY);
    assert!(doctor_line(&dir).contains("WARNING enforcement on but no active key"));
    // Toggling back on: no warning, doctor normal again.
    let on_b = apply_op(
        &mut store,
        "toggle",
        &id_b,
        r#"{"isActive":true}"#,
        now,
        &FIXED_MINT,
    );
    assert!(on_b.body.get("warning").is_none());
    assert!(doctor_line(&dir).contains("2 stored, 1 active"));

    // Non-last delete: shape unchanged, no warning.
    let del_a = apply_op(&mut store, "delete", &id_a, "", now, &FIXED_MINT);
    assert!(del_a.body.get("warning").is_none());
    // Bulk-deleting the last key warns auth reopened.
    let bulk = apply_op(
        &mut store,
        "bulk_delete",
        "",
        &format!(r#"{{"ids":["{id_b}"]}}"#),
        now,
        &FIXED_MINT,
    );
    assert_eq!(bulk.body["warning"], WARN_AUTH_REOPENED);
    assert!(doctor_line(&dir).contains("none (auth off"));

    // Single delete of the last key warns too; deleting a
    // missing id on an empty store does not.
    let c = apply_op(&mut store, "create", "", "{}", now, &FIXED_MINT);
    let id_c = c.body["id"].as_str().unwrap().to_string();
    let del_c = apply_op(&mut store, "delete", &id_c, "", now, &FIXED_MINT);
    assert_eq!(del_c.body["warning"], WARN_AUTH_REOPENED);
    let del_missing = apply_op(&mut store, "delete", "missing", "", now, &FIXED_MINT);
    assert!(del_missing.body.get("warning").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn validation_and_governance_gap() {
    let (dir, mut store) = temp_store("valid");
    let now = "2026-12-23T00:00:00Z";
    let bad = apply_op(&mut store, "create", "", "{nope", now, &FIXED_MINT);
    assert_eq!(bad.status, 400);
    let supplied = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"x","key":"sk-caller"}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(supplied.status, 400);
    // Unsupported governance stays a named 501.
    let out = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"x","planId":"p1"}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(out.status, 501);
    let negative = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"x","tokenQuota":-1}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(negative.status, 400);
    assert_eq!(
        negative.body["error"]["message"],
        "tokenQuota: must be zero (unlimited) or a positive count"
    );
    // Nothing was created by the refused writes.
    assert_eq!(store.counts().unwrap(), (0, 0));
    // V2: contextLimit is stored and echoed, not 501.
    let created = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"ctx","contextLimit":20000}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(created.status, 200, "{}", created.body);
    let list = apply_op(&mut store, "list", "", "", now, &FIXED_MINT);
    assert_eq!(list.body[0]["contextLimit"], 20000);
    let negative_ctx = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"ctx2","contextLimit":-5}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(negative_ctx.status, 400);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn governance_create_update_models_budget_reset() {
    let (dir, mut store) = temp_store("gov");
    let now = "2026-12-24T12:00:00Z";
    let created = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"Gov","tokenQuota":1000,"rateLimitRpm":2,
            "rateLimitConcurrency":1,"allowedModels":["big-pickle","combo/fast"],
            "budgetUsd":1.5,"budgetPeriod":"daily","alertPct":80,
            "expiresAt":"2027-01-01T00:00:00Z","metadata":"{\"team\":\"a\"}"}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(created.status, 200, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_string();
    let secret = created.body["key"].as_str().unwrap().to_string();
    // Identity carries governance; allowlist spellings.
    let now_ms = rfc3339_ms(now).unwrap();
    let AuthVerdict::Allowed(identity) = store.authenticate(Some(&secret), now_ms) else {
        panic!("expected allowed");
    };
    assert_eq!(identity.governance.token_quota, 1000);
    assert_eq!(identity.governance.limit_micros, 1_500_000);
    assert!(identity.governance.model_allowed("big-pickle"));
    assert!(identity.governance.model_allowed("fast"));
    assert!(identity.governance.model_allowed("combo/fast"));
    assert!(!identity.governance.model_allowed("other"));
    // List view computed usage via the usage seam.
    let usage = |_: &str, since: i64, _: i64, _: i64| {
        if since == 0 { (400, 0) } else { (300, 900_000) }
    };
    let seams = UsageSeams {
        usage: &usage,
        activity_head: &|| 0,
    };
    let at = OpNow {
        rfc3339: now,
        ms: now_ms,
    };
    let list = apply_op_with_usage(&mut store, "list", "", "", at, &FIXED_MINT, &seams);
    let row = &list.body[0];
    assert_eq!(row["tokenQuota"], 1000);
    assert_eq!(row["usedTokens"], 400);
    assert_eq!(row["remainingTokens"], 600);
    assert_eq!(row["spentMicros"], 900_000);
    assert_eq!(row["remainingMicros"], 600_000);
    assert_eq!(row["budgetUsd"], 1.5);
    assert_eq!(row["access"]["restricted"], true);
    assert_eq!(row["expiresAt"], "2027-01-01T00:00:00Z");
    // Budget view: 900k/1.5M = 60% < alert 80 -> ok.
    let budget = apply_op_with_usage(&mut store, "budget", &id, "", at, &FIXED_MINT, &seams);
    assert_eq!(budget.body["status"], "ok");
    assert_eq!(budget.body["armed"], true);
    assert_eq!(budget.body["resetAt"], "2026-12-25T00:00:00Z");
    // Models get/put round-trip; empty = unrestricted.
    let models = apply_op(&mut store, "models_get", &id, "", now, &FIXED_MINT);
    assert_eq!(models.body["models"], json!(["big-pickle", "combo/fast"]));
    let put = apply_op(
        &mut store,
        "models_put",
        &id,
        r#"{"models":["only-this"]}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(put.body["models"], json!(["only-this"]));
    // Partial update keeps omitted governance.
    let upd = apply_op(
        &mut store,
        "update",
        &id,
        r#"{"rateLimitRpm":5,"hardCutoff":false}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(upd.status, 200, "{}", upd.body);
    assert_eq!(upd.body["limits"]["rpm"], 5);
    assert_eq!(upd.body["limits"]["tokenQuota"], 1000);
    assert_eq!(upd.body["governance"]["hardCutoff"], false);
    // V3: queueTimeoutMs stored + echoed on update/list.
    let queued = apply_op(
        &mut store,
        "update",
        &id,
        r#"{"queueTimeoutMs":1500}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(queued.status, 200, "{}", queued.body);
    assert_eq!(queued.body["limits"]["queueTimeoutMs"], 1500);
    // Reset quota stamps the marker + bumps the reset id
    // (head/precise-ms halves: dedicated test below).
    let reset = apply_op(&mut store, "reset_quota", &id, "", now, &FIXED_MINT);
    assert_eq!(reset.body["usedTokens"], 0);
    assert_eq!(reset.body["quotaResetId"], 1);
    let AuthVerdict::Allowed(identity) = store.authenticate(Some(&secret), now_ms) else {
        panic!("expected allowed");
    };
    assert_eq!(identity.governance.quota_reset_at_ms, now_ms);
    assert_eq!(identity.governance.rate_limit_rpm, 5);
    // Doctor counts governed + expiring.
    let line = doctor_line(&dir);
    assert!(line.contains("governance: 1 governed"), "{line}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn governance_reset_marker_head_and_precise_ms() {
    // Device race regression: precise ms must survive
    // even though the RFC3339 string is second-precision,
    // and the activity head id is stamped alongside.
    let (dir, mut store) = temp_store("gov-reset");
    let now = "2026-12-24T12:00:00Z";
    let now_ms = rfc3339_ms(now).unwrap();
    let created = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"Gov","tokenQuota":1}"#,
        now,
        &FIXED_MINT,
    );
    let id = created.body["id"].as_str().unwrap().to_string();
    let secret = created.body["key"].as_str().unwrap().to_string();
    let usage = |_: &str, _: i64, _: i64, _: i64| (0, 0);
    for (ms, head, want_id) in [(456, 41, 1), (789, 42, 2)] {
        let seams = UsageSeams {
            usage: &usage,
            activity_head: &|| head,
        };
        let reset = apply_op_with_usage(
            &mut store,
            "reset_quota",
            &id,
            "",
            OpNow {
                rfc3339: now,
                ms: now_ms + ms,
            },
            &FIXED_MINT,
            &seams,
        );
        assert_eq!(reset.body["quotaResetId"], want_id);
        let AuthVerdict::Allowed(identity) = store.authenticate(Some(&secret), now_ms) else {
            panic!("expected allowed");
        };
        assert_eq!(identity.governance.quota_reset_at_ms, now_ms + ms);
        assert_eq!(identity.governance.quota_reset_after_id, head);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn guard_loopback_only_pre_login() {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    let lo4 = Some(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let lo8 = Some(IpAddr::V4(Ipv4Addr::new(127, 5, 6, 7)));
    let lo6 = Some(IpAddr::V6(Ipv6Addr::LOCALHOST));
    let mapped = Some("::ffff:127.0.0.1".parse().unwrap());
    let lan = Some(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 9)));
    let host = Some("127.0.0.1:20128");
    // Allowed: loopback peer + loopback Host, no origin
    // headers (curl probe), same-origin dashboard fetch.
    assert!(guard(lo4, host, None, None, None).is_ok());
    assert!(guard(lo8, Some("localhost:20128"), None, None, None).is_ok());
    assert!(guard(lo6, Some("[::1]:20128"), None, None, None).is_ok());
    assert!(guard(mapped, host, None, None, None).is_ok());
    assert!(
        guard(
            lo4,
            host,
            Some("http://127.0.0.1:20128"),
            Some("http://127.0.0.1:20128/dashboard"),
            Some("same-origin"),
        )
        .is_ok()
    );
    assert!(guard(lo4, host, None, None, Some("none")).is_ok());
    // Refused: non-loopback / unknown peer (GET list too —
    // the guard is method-agnostic at the edge).
    for peer in [lan, None] {
        let err = guard(peer, host, None, None, None).unwrap_err();
        assert_eq!(err.status, 403);
        assert_eq!(err.body["error"]["type"], "permission_error");
    }
    // Refused: DNS-rebinding Host, missing Host, userinfo.
    for bad in [
        Some("evil.example:20128"),
        Some("127.0.0.1.evil.example"),
        Some("user@127.0.0.1:20128"),
        None,
        Some(""),
    ] {
        assert_eq!(guard(lo4, bad, None, None, None).unwrap_err().status, 403);
    }
    // Refused: cross-origin mutation evidence.
    for (origin, referer, site) in [
        (Some("http://evil.example"), None, None),
        (Some("http://127.0.0.1:9999"), None, None),
        (Some("null"), None, None),
        (None, Some("http://evil.example/x"), None),
        (None, None, Some("cross-site")),
        (None, None, Some("same-site")),
    ] {
        assert_eq!(
            guard(lo4, host, origin, referer, site).unwrap_err().status,
            403
        );
    }
}

#[test]
fn backup_burst_coalesces_and_doctor_corrupt_is_loud() {
    let (dir, mut store) = temp_store("coalesce");
    let now = "2026-12-23T00:00:00Z";
    let counter = std::cell::Cell::new(0u8);
    let mint = || {
        let n = counter.get() + 1;
        counter.set(n);
        Ok((
            format!("11111111-2222-4333-8444-55555555555{n}"),
            format!("sk-{}", format!("{n:02x}").repeat(32)),
        ))
    };
    for name in ["a", "b", "c", "d"] {
        let out = apply_op(
            &mut store,
            "create",
            "",
            &format!(r#"{{"name":"{name}"}}"#),
            now,
            &mint,
        );
        assert_eq!(out.status, 200);
    }
    // 4 rapid mutations, one snapshot: retention was not
    // rotated away by the burst.
    assert!(dir.join("keys.sqlite3.bak.1").exists());
    assert!(!dir.join("keys.sqlite3.bak.2").exists());
    assert_eq!(store.counts().unwrap(), (4, 4));
    drop(store);
    // Corrupt DB: doctor must say ERROR, never "none".
    std::fs::write(KeyStore::db_path(&dir), b"not a database").unwrap();
    let line = doctor_line(&dir);
    assert!(line.contains("ERROR"), "doctor line: {line}");
    assert!(!line.contains("none"), "doctor line: {line}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn db_file_is_0600_and_persists() {
    let (dir, mut store) = temp_store("persist");
    let now = "2026-12-23T00:00:00Z";
    apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"a"}"#,
        now,
        &FIXED_MINT,
    );
    drop(store);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(KeyStore::db_path(&dir))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let bak_mode = std::fs::metadata(dir.join("keys.sqlite3.bak.1"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(bak_mode, 0o600);
    }
    let reopened = KeyStore::open(&dir).unwrap();
    assert_eq!(reopened.counts().unwrap(), (1, 1));
    assert!(doctor_line(&dir).contains("1 stored, 1 active"));
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn extract_presented_go_matrix() {
    let q = Some("key=sk-query&apiKey=sk-query2");
    // Header precedence: Bearer > X-API-Key > query.
    assert_eq!(
        extract_presented(Some("Bearer sk-a"), Some("sk-b"), q, true).as_deref(),
        Some("sk-a")
    );
    assert_eq!(
        extract_presented(Some("bearer  sk-a "), None, None, false).as_deref(),
        Some("sk-a")
    );
    assert_eq!(
        extract_presented(None, Some("sk-b"), q, true).as_deref(),
        Some("sk-b")
    );
    // Non-Bearer Authorization falls through (Go).
    assert_eq!(
        extract_presented(Some("Basic xyz"), Some("sk-b"), None, false).as_deref(),
        Some("sk-b")
    );
    assert_eq!(
        extract_presented(Some("Bearer"), Some("sk-b"), None, false).as_deref(),
        Some("sk-b")
    );
    // Empty Bearer token does NOT fall through (Go).
    assert_eq!(
        extract_presented(Some("Bearer "), Some("sk-b"), q, true),
        None
    );
    // Query only on stream requests; key before apiKey.
    assert_eq!(extract_presented(None, None, q, false), None);
    assert_eq!(
        extract_presented(None, None, q, true).as_deref(),
        Some("sk-query")
    );
    assert_eq!(
        extract_presented(None, None, Some("apiKey=sk-q2"), true).as_deref(),
        Some("sk-q2")
    );
    assert_eq!(
        extract_presented(None, None, Some("key=sk%2Dx"), true).as_deref(),
        Some("sk-x")
    );
    // x-goog-api-key is never consulted: extract has no
    // parameter for it, so a goog-only request is missing.
    assert_eq!(extract_presented(None, None, None, true), None);
}

#[test]
fn authenticate_verdicts_and_stored_count_gate() {
    let (dir, mut store) = temp_store("authz");
    let now_ms = 1_767_225_600_000; // 2026-01-01T00:00:00Z
    let now = "2026-01-01T00:00:00Z";
    // Zero stored: auth off even with a presented secret.
    assert_eq!(store.authenticate(None, now_ms), AuthVerdict::Off);
    assert_eq!(
        store.authenticate(Some("sk-whatever"), now_ms),
        AuthVerdict::Off
    );

    let created = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"Prod"}"#,
        now,
        &FIXED_MINT,
    );
    let secret = created.body["key"].as_str().unwrap().to_string();
    let id = created.body["id"].as_str().unwrap().to_string();
    assert_eq!(store.authenticate(None, now_ms), AuthVerdict::Missing);
    assert_eq!(store.authenticate(Some(""), now_ms), AuthVerdict::Missing);
    assert_eq!(
        store.authenticate(Some("sk-unknown"), now_ms),
        AuthVerdict::Invalid
    );
    match store.authenticate(Some(&secret), now_ms) {
        AuthVerdict::Allowed(identity) => {
            assert_eq!(identity.id, id);
            assert_eq!(identity.name, "Prod");
            assert!(identity.display.starts_with("sk-a"));
        }
        other => panic!("expected Allowed, got {other:?}"),
    }
    // Toggle off: stored > 0 still enforces, key inactive.
    apply_op(&mut store, "toggle", &id, "", now, &FIXED_MINT);
    assert_eq!(
        store.authenticate(Some(&secret), now_ms),
        AuthVerdict::Inactive
    );
    assert_eq!(store.authenticate(None, now_ms), AuthVerdict::Missing);
    apply_op(
        &mut store,
        "toggle",
        &id,
        r#"{"isActive":true}"#,
        now,
        &FIXED_MINT,
    );
    // Expired + unparseable expiry fail closed (Go).
    for expiry in ["2025-12-31T23:59:59Z", "not-a-date", "2026-13-01T00:00:00Z"] {
        store
            .conn
            .execute("UPDATE apiKeys SET expiresAt = ?1", [expiry])
            .unwrap();
        assert_eq!(
            store.authenticate(Some(&secret), now_ms),
            AuthVerdict::Expired,
            "{expiry}"
        );
    }
    // Equal-to-now expiry is still valid (Go After check);
    // offset spelling parses.
    store
        .conn
        .execute(
            "UPDATE apiKeys SET expiresAt = '2026-01-01T07:00:00+07:00'",
            [],
        )
        .unwrap();
    assert!(matches!(
        store.authenticate(Some(&secret), now_ms),
        AuthVerdict::Allowed(_)
    ));
    store
        .conn
        .execute("UPDATE apiKeys SET expiresAt = ''", [])
        .unwrap();
    // Rotate: old secret indistinguishable from unknown.
    apply_op(&mut store, "rotate", &id, now, now, &|| {
        Ok((id.clone(), format!("sk-{}", "cd".repeat(32))))
    });
    assert_eq!(
        store.authenticate(Some(&secret), now_ms),
        AuthVerdict::Invalid
    );
    // Delete last key: auth off again, no lockout.
    apply_op(&mut store, "delete", &id, "", now, &FIXED_MINT);
    assert_eq!(store.authenticate(None, now_ms), AuthVerdict::Off);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn usage_coalesces_flushes_without_backup() {
    let (dir, mut store) = temp_store("usage");
    let now = "2026-01-01T00:00:00Z";
    let created = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"P"}"#,
        now,
        &FIXED_MINT,
    );
    let secret = created.body["key"].as_str().unwrap().to_string();
    let bak_mtime = std::fs::metadata(dir.join("keys.sqlite3.bak.1"))
        .unwrap()
        .modified()
        .unwrap();
    // Three authentications inside the flush interval:
    // count is pending, row not yet written, no backup.
    for offset in [0, 1000, 2000] {
        assert!(matches!(
            store.authenticate(Some(&secret), 1_767_225_600_000 + offset),
            AuthVerdict::Allowed(_)
        ));
    }
    let row = &store.rows().unwrap()[0];
    assert_eq!(row.used_count, 0);
    // List read flushes (dashboard never stale).
    let list = apply_op(&mut store, "list", "", "", now, &FIXED_MINT);
    assert_eq!(list.body[0]["usedCount"], 3);
    assert_eq!(list.body[0]["lastUsedAt"], "2026-01-01T00:00:02Z");
    // Usage writes never rotated the credential backup.
    assert_eq!(
        std::fs::metadata(dir.join("keys.sqlite3.bak.1"))
            .unwrap()
            .modified()
            .unwrap(),
        bak_mtime
    );
    assert!(!dir.join("keys.sqlite3.bak.2").exists());
    // Interval flush: a request 5s after the pending
    // window opened writes the delta itself.
    assert!(matches!(
        store.authenticate(Some(&secret), 1_767_225_600_000 + 3000),
        AuthVerdict::Allowed(_)
    ));
    assert!(matches!(
        store.authenticate(Some(&secret), 1_767_225_600_000 + 9000),
        AuthVerdict::Allowed(_)
    ));
    assert_eq!(store.rows().unwrap()[0].used_count, 5);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn backoff_bounds_and_no_lockout() {
    use std::net::{IpAddr, Ipv4Addr};
    let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
    let mut backoff = AuthBackoff::new();
    // First 10 failures: 401 territory (None).
    for i in 0..BACKOFF_THRESHOLD {
        assert_eq!(
            backoff.record_failure(ip, i64::try_from(i).unwrap() * 1000),
            None
        );
    }
    // 11th failed attempt: 429 with Retry-After to window end.
    let retry = backoff.record_failure(ip, 10_000).expect("429");
    assert!((50..=60).contains(&retry), "retry {retry}");
    // Correct key clears: next failure is a plain 401 again.
    backoff.record_success(ip);
    assert_eq!(backoff.record_failure(ip, 11_000), None);
    // Window expiry prunes.
    assert_eq!(backoff.record_failure(ip, 11_000 + BACKOFF_WINDOW_MS), None);
    assert_eq!(backoff.tracked(), 1);
    // Memory bound: 2000 distinct IPs, cap holds.
    for n in 0..2000_u32 {
        let addr = IpAddr::V4(Ipv4Addr::from(0x0a00_0000 + n));
        backoff.record_failure(addr, 200_000);
    }
    assert!(
        backoff.tracked() <= BACKOFF_MAX_IPS,
        "{}",
        backoff.tracked()
    );
}

#[test]
fn absent_vs_corrupt_vs_unreadable_db() {
    // Absent: doctor says none (auth off), open creates empty.
    let dir = std::env::temp_dir().join(format!("9router-keys-test-absent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    assert!(doctor_line(&dir).contains("none"));
    let store = KeyStore::open(&dir).unwrap();
    assert_eq!(store.counts().unwrap(), (0, 0));
    drop(store);
    // Corrupt: open fails (fail-closed upstream), doctor ERROR.
    std::fs::write(KeyStore::db_path(&dir), b"not a database").unwrap();
    assert!(KeyStore::open(&dir).is_err());
    assert!(doctor_line(&dir).contains("ERROR"));
    // Present but owner-unreadable: open fails, not repaired.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let dir2 = std::env::temp_dir().join(format!(
            "9router-keys-test-unreadable-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir2);
        std::fs::create_dir_all(&dir2).unwrap();
        let store = KeyStore::open(&dir2).unwrap();
        drop(store);
        std::fs::set_permissions(
            KeyStore::db_path(&dir2),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        let err = KeyStore::open(&dir2).err().expect("must fail closed");
        assert!(err.contains("not owner-readable"), "{err}");
        assert!(doctor_line(&dir2).contains("ERROR"));
        std::fs::set_permissions(
            KeyStore::db_path(&dir2),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir2);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn queue_timeout_create_list_negative() {
    let (dir, mut store) = temp_store("queue");
    let now = "2026-12-26T12:00:00Z";
    let created = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"q","queueTimeoutMs":1500,"rateLimitConcurrency":1}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(created.status, 200, "{}", created.body);
    let list = apply_op(&mut store, "list", "", "", now, &FIXED_MINT);
    assert_eq!(list.body[0]["queueTimeoutMs"], 1500);
    let negative = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"q2","queueTimeoutMs":-1}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(negative.status, 400);
    let _ = std::fs::remove_dir_all(&dir);
}
