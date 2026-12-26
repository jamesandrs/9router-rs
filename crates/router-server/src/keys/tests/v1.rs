//! Governance V1 (TPM/RPH/RPD) key write/read tests.

use super::super::auth::rfc3339_ms;
use super::super::*;
use super::{FIXED_MINT, temp_store};

#[test]
fn governance_v1_tpm_rph_rpd_save_echo() {
    let (dir, mut store) = temp_store("govv1");
    let now = "2026-12-26T12:00:00Z";
    let created = apply_op(
        &mut store,
        "create",
        "",
        r#"{"name":"V1","rateLimitTpm":6000,"rateLimitRph":120,"rateLimitRpd":2000}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(created.status, 200, "{}", created.body);
    let id = created.body["id"].as_str().unwrap().to_string();
    let secret = created.body["key"].as_str().unwrap().to_string();
    let list = apply_op(&mut store, "list", "", "", now, &FIXED_MINT);
    assert_eq!(list.body[0]["rateLimitTpm"], 6000);
    assert_eq!(list.body[0]["rateLimitRph"], 120);
    assert_eq!(list.body[0]["rateLimitRpd"], 2000);
    let now_ms = rfc3339_ms(now).unwrap();
    let AuthVerdict::Allowed(identity) = store.authenticate(Some(&secret), now_ms) else {
        panic!("expected allowed");
    };
    assert_eq!(identity.governance.rate_limit_tpm, 6000);
    assert_eq!(identity.governance.rate_limit_rph, 120);
    assert_eq!(identity.governance.rate_limit_rpd, 2000);
    // Governance V1: TPM/RPH/RPD save, echo in limits and
    // list, and ride the identity; negative refused 400.
    let v1 = apply_op(
        &mut store,
        "update",
        &id,
        r#"{"rateLimitTpm":6000,"rateLimitRph":120,"rateLimitRpd":2000}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(v1.status, 200, "{}", v1.body);
    assert_eq!(v1.body["limits"]["tpm"], 6000);
    assert_eq!(v1.body["limits"]["rph"], 120);
    assert_eq!(v1.body["limits"]["rpd"], 2000);
    let neg = apply_op(
        &mut store,
        "update",
        &id,
        r#"{"rateLimitTpm":-1}"#,
        now,
        &FIXED_MINT,
    );
    assert_eq!(neg.status, 400);
    let _ = std::fs::remove_dir_all(&dir);
}
