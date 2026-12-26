//! Governance V4 (temp budget raise) key write/read tests.

use super::super::*;
use super::{FIXED_MINT, temp_store};

#[test]
fn temp_raise_create_update_replace_clear_and_validation() {
    let (dir, mut store) = temp_store("temp-raise");
    let now = "2026-12-26T12:00:00Z";
    let created = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"t","limitMicros":1000000,"tempBudgetIncreaseMicros":4000000,"tempBudgetExpiry":"2027-01-01T00:00:00Z"}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(created.status, 200, "{}", created.body);
    let id = created.body["id"].as_str().expect("id").to_string();
    let list = apply_op(&mut store, "list", "", "", now, &FIXED_MINT);
    assert_eq!(list.body[0]["tempBudgetIncreaseMicros"], 4_000_000);
    assert_eq!(list.body[0]["tempBudgetExpiry"], "2027-01-01T00:00:00Z");
    assert_eq!(list.body[0]["limitMicros"], 1_000_000);
    // Budget view: effective ceiling base+raise while live.
    let budget = apply_op(&mut store, "budget", &id, "", now, &FIXED_MINT);
    assert_eq!(budget.body["limitMicros"], 5_000_000, "{}", budget.body);
    assert_eq!(budget.body["armed"], true);
    // Re-send replaces, never stacks; omitted expiry keeps.
    let updated = apply_op(
        &mut store,
        "update",
        &id,
        r#"{"tempBudgetIncreaseMicros":2000000}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(updated.status, 200, "{}", updated.body);
    assert_eq!(
        updated.body["governance"]["tempBudgetIncreaseMicros"],
        2_000_000
    );
    assert_eq!(
        updated.body["governance"]["tempBudgetExpiry"],
        "2027-01-01T00:00:00Z"
    );
    // Expired raise: budget view reverts to base at read time.
    let later = "2027-01-02T00:00:00Z";
    let budget = apply_op(&mut store, "budget", &id, "", later, &FIXED_MINT);
    assert_eq!(budget.body["limitMicros"], 1_000_000, "{}", budget.body);
    // Clear wholesale.
    let cleared = apply_op(
        &mut store,
        "update",
        &id,
        r#"{"tempBudgetIncreaseMicros":0,"tempBudgetExpiry":""}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    let list = apply_op(&mut store, "list", "", "", now, &FIXED_MINT);
    assert_eq!(list.body[0]["tempBudgetIncreaseMicros"], 0);
    assert_eq!(list.body[0]["tempBudgetExpiry"], "");
    // Go validation: negative 400, bare duration 422.
    let negative = apply_op(
        &mut store,
        "update",
        &id,
        r#"{"tempBudgetIncreaseMicros":-1}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(negative.status, 400);
    let duration = apply_op(
        &mut store,
        "update",
        &id,
        r#"{"tempBudgetExpiry":"30d"}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(duration.status, 422, "{}", duration.body);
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
