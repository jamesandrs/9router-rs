//! Governance V6 (plans) CRUD + resolution tests.

use super::super::*;
use super::{FIXED_MINT, temp_store};

fn setup(tag: &str) -> (std::path::PathBuf, KeyStore, String, String, String) {
    let (dir, mut store) = temp_store(tag);
    let now = "2026-12-26T12:00:00Z";
    let op = |store: &mut KeyStore, name: &str, id: &str, body: &str| {
        apply_op(store, name, id, body, now, &FIXED_MINT)
    };
    // Default plan seeded (Go shape).
    let list = op(&mut store, "plans_list", "", "");
    assert_eq!(list.status, 200, "{}", list.body);
    assert_eq!(list.body["plans"][0]["id"], "default");
    assert_eq!(list.body["plans"][0]["alertPct"], 80);
    // Create + validation (Go messages).
    let bad = apply_op(
        &mut store,
        "plans_create",
        "",
        r#"{"name":"x","rpmLimit":-1}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(bad.status, 400);
    assert_eq!(
        bad.body["error"]["message"],
        "rate limits must be zero (unlimited) or positive"
    );
    let plan = apply_op(
        &mut store,
        "plans_create",
        "",
        r#"{"name":"tier","rpmLimit":10,"tpmLimit":1000,"concurrencyLimit":2,"limitMicros":5000000,"period":"daily","allowedModels":["plan-model"]}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(plan.status, 200, "{}", plan.body);
    let plan_id = plan.body["id"].as_str().unwrap().to_string();
    // Partial update keeps omitted fields.
    let upd = apply_op(
        &mut store,
        "plans_update",
        &plan_id,
        r#"{"rpmLimit":20}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(upd.body["rpmLimit"], 20);
    assert_eq!(upd.body["tpmLimit"], 1000);
    // Unknown plan on key write refused, nothing stored.
    let bad_key = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"k","planId":"nope"}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(bad_key.status, 400);
    assert_eq!(bad_key.body["error"]["message"], "unknown plan: nope");
    // Key on plan, own rpm wins, plan fills rest, allowlist unions.
    let created = apply_op(
        &mut store,
        "create",
        "",
        &format!(
            r#"{{"name":"k","planId":"{plan_id}","rateLimitRpm":99,"allowedModels":["own-model"],"tempBudgetIncreaseMicros":1000000,"tempBudgetExpiry":"2027-01-01T00:00:00Z","maxIterations":7}}"#
        ),
        now,
        &FIXED_MINT,
    );
    assert_eq!(created.status, 200, "{}", created.body);
    let key_id = created.body["id"].as_str().unwrap().to_string();
    let secret = created.body["key"].as_str().unwrap().to_string();
    (dir, store, plan_id, key_id, secret)
}

#[test]
fn plans_crud_resolution_and_delete_null_out() {
    let (dir, mut store, plan_id, key_id, secret) = setup("plans-v6");
    let now = "2026-12-26T12:00:00Z";
    let op = |store: &mut KeyStore, name: &str, id: &str, body: &str| {
        apply_op(store, name, id, body, now, &FIXED_MINT)
    };
    let keys = op(&mut store, "plans_keys", &plan_id, "");
    assert_eq!(keys.body["keys"], 1);
    let list = op(&mut store, "list", "", "");
    assert_eq!(list.body[0]["planId"], plan_id);
    let now_ms = rfc3339_ms(now).unwrap();
    let AuthVerdict::Allowed(identity) = store.authenticate(Some(&secret), now_ms) else {
        panic!("expected allowed");
    };
    let g = &identity.governance;
    assert_eq!(g.rate_limit_rpm, 99, "key wins");
    assert_eq!(g.rate_limit_tpm, 1000, "plan fills");
    assert_eq!(g.rate_limit_concurrency, 2);
    assert_eq!(g.effective_queue_timeout_ms(), 60_000, "plan cap queues");
    assert_eq!(g.limit_micros, 5_000_000);
    assert_eq!(
        g.effective_limit_micros(now_ms),
        6_000_000,
        "temp raise folds onto plan base"
    );
    assert_eq!(g.budget_period, "daily");
    assert_eq!(g.max_iterations, 7, "session caps stay key-side");
    assert!(g.model_allowed("plan-model") && g.model_allowed("own-model"));
    assert!(!g.model_allowed("other"));
    // Global tier fills only still-zero axes, no 60s queue.
    let global = g.resolved_with_global(crate::governance::GlobalDefaults {
        rpm: 5,
        tpm: 5,
        concurrency: 9,
    });
    assert_eq!(global.rate_limit_rpm, 99);
    assert_eq!(global.rate_limit_concurrency, 2);
    // Budget view resolves plan ceiling + raise.
    let budget = op(&mut store, "budget", &key_id, "");
    assert_eq!(budget.body["limitMicros"], 6_000_000);
    assert_eq!(budget.body["period"], "daily");
    // Delete nulls keys out; key falls back to own columns.
    let deleted = op(&mut store, "plans_delete", &plan_id, "");
    assert_eq!(deleted.status, 200, "{}", deleted.body);
    assert_eq!(deleted.body["keysCleared"], 1);
    let gone = op(&mut store, "plans_get", &plan_id, "");
    assert_eq!(gone.status, 404);
    let AuthVerdict::Allowed(identity) = store.authenticate(Some(&secret), now_ms) else {
        panic!("expected allowed after delete");
    };
    assert_eq!(identity.governance.plan_id, "");
    assert_eq!(identity.governance.rate_limit_tpm, 0);
    assert_eq!(identity.governance.rate_limit_rpm, 99);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_plan_allowlist_and_dangling_plan_fail_closed() {
    let (dir, mut store, plan_id, key_id, secret) = setup("plans-v6-corrupt");
    let now = "2026-12-26T12:00:00Z";
    let now_ms = rfc3339_ms(now).unwrap();
    // Corrupt plan allowlist: never allow-all. Auth is
    // StoreDown, plan/list/budget reads are 500.
    store
        .conn
        .execute(
            "UPDATE plans SET allowedModels = 'not-json' WHERE id = ?1",
            [&plan_id],
        )
        .expect("corrupt plan");
    assert_eq!(
        store.authenticate(Some(&secret), now_ms),
        AuthVerdict::StoreDown
    );
    assert!(store.identity_by_id(&key_id, now_ms).is_err());
    for (op_name, id) in [
        ("plans_get", plan_id.as_str()),
        ("plans_list", ""),
        ("list", ""),
        ("budget", key_id.as_str()),
    ] {
        let outcome = apply_op(&mut store, op_name, id, "", now, &FIXED_MINT);
        assert_eq!(outcome.status, 500, "{op_name}: {}", outcome.body);
    }
    // Repair the allowlist, then dangle the plan id:
    // same fail-closed shape, never unplanned.
    store
        .conn
        .execute(
            "UPDATE plans SET allowedModels = '[\"plan-model\"]' WHERE id = ?1",
            [&plan_id],
        )
        .expect("repair plan");
    store
        .conn
        .execute(
            "UPDATE apiKeys SET planId = 'ghost-plan' WHERE id = ?1",
            [&key_id],
        )
        .expect("dangle plan");
    assert_eq!(
        store.authenticate(Some(&secret), now_ms),
        AuthVerdict::StoreDown
    );
    assert!(store.identity_by_id(&key_id, now_ms).is_err());
    let outcome = apply_op(&mut store, "list", "", "", now, &FIXED_MINT);
    assert_eq!(outcome.status, 500, "{}", outcome.body);
    // Corrupt key allowlist: rows/auth fail closed too.
    store
        .conn
        .execute(
            "UPDATE apiKeys SET planId = '', allowedModels = '[1,2]' WHERE id = ?1",
            [&key_id],
        )
        .expect("corrupt key allowlist");
    assert_eq!(
        store.authenticate(Some(&secret), now_ms),
        AuthVerdict::StoreDown
    );
    assert!(store.rows().is_err());
    let _ = std::fs::remove_dir_all(dir);
}
