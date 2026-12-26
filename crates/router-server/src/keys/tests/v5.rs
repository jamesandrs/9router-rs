//! Governance V5 (session caps) key write/read tests.

use super::super::*;
use super::{FIXED_MINT, temp_store};

#[test]
fn session_caps_create_update_clear_and_validation() {
    let (dir, mut store) = temp_store("session-caps");
    let now = "2026-12-26T12:00:00Z";
    let created = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"sess","maxBudgetPerSession":2500000,"maxIterations":200,"requireSessionID":true}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(created.status, 200, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_string();
    let list = apply_op(&mut store, "list", "", "", now, &FIXED_MINT);
    assert_eq!(list.body[0]["maxBudgetPerSession"], 2_500_000);
    assert_eq!(list.body[0]["maxIterations"], 200);
    assert_eq!(list.body[0]["requireSessionID"], true);
    // Identity carries the caps; omitted update keeps,
    // explicit zero/false clears.
    let secret = created.body["key"].as_str().unwrap().to_string();
    let now_ms = rfc3339_ms(now).unwrap();
    let AuthVerdict::Allowed(identity) = store.authenticate(Some(&secret), now_ms) else {
        panic!("expected allowed");
    };
    assert!(identity.governance.session_caps_armed());
    assert_eq!(identity.governance.max_iterations, 200);
    let cleared = apply_op(
        &mut store,
        "update",
        &id,
        r#"{"maxBudgetPerSession":0,"maxIterations":0,"requireSessionID":false}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(cleared.status, 200, "{}", cleared.body);
    assert_eq!(cleared.body["governance"]["maxIterations"], 0);
    assert_eq!(cleared.body["governance"]["requireSessionID"], false);
    // Negatives are Go's 400 messages verbatim; nothing stored.
    for (body, message) in [
        (
            r#"{"name":"s2","maxBudgetPerSession":-1}"#,
            "maxBudgetPerSession: must be zero or a positive amount",
        ),
        (
            r#"{"name":"s2","maxIterations":-1}"#,
            "maxIterations: must be zero or a positive count",
        ),
    ] {
        let out = apply_op(&mut store, "create", "", body, now, &FIXED_MINT);
        assert_eq!(out.status, 400);
        assert_eq!(out.body["error"]["message"], message);
    }
    assert_eq!(store.counts().unwrap(), (1, 1));
    let _ = std::fs::remove_dir_all(&dir);
}
