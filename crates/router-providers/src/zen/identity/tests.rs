use std::collections::BTreeMap;

use super::*;

#[test]
fn ua_and_rotation_env() {
    assert_eq!(open_code_ua(""), "opencode/latest/2.1.3/cli");
    assert_eq!(open_code_ua(" local/1/cli "), "opencode/local/1/cli");
    assert_eq!(
        zen_ua_for_count(4, "").expect("ua"),
        "opencode/latest/2.6.4/cli"
    );
    assert!(zen_ua_for_count(-1, "").is_err());
    assert!(zen_rotation_disabled(" OFF "));
    assert!(!zen_rotation_disabled("false"));
}

#[test]
fn id_layout() {
    let id = session_id_at(
        1_767_225_600_000,
        1,
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13],
    );
    assert_eq!(id, "ses_4892557ffffe0123456789ABCD");
    assert_eq!(time_hex_from(0), "000000000000");
}

#[test]
fn identity_file_round_trip() {
    let identity = Identity {
        session: "ses_a".to_string(),
        project: "proj_a".to_string(),
        parent: "ses_p".to_string(),
        rotated: true,
        supersedes: "ses_old".to_string(),
        egress_epoch: Some(42),
        rotation_count: 7,
        burned_set: vec![("ses_old".to_string(), 1_798_761_600_000)],
        variant: Some(2),
    };
    let text = identity.to_file_json();
    assert_eq!(Identity::from_file_json(&text), Some(identity));
    assert_eq!(
        Identity::from_file_json("{\"Session\":\"ses_x\",\"project\":\"p\"}").map(|i| i.session),
        Some("ses_x".to_string())
    );
}

#[test]
fn headers_burned_passthrough_discarded() {
    let dir = std::env::temp_dir().join(format!("zenid-test-{}", std::process::id()));
    let mut store = ZenIdentityStore::new(dir.clone());
    store.ua_env = String::new();
    store.rotation_env = String::new();
    store.random = RandomSource::Deterministic(7);
    store.cached = Some(Identity {
        session: "ses_rot".to_string(),
        project: "proj_rot".to_string(),
        parent: "ses_par".to_string(),
        rotated: true,
        supersedes: "ses_burned".to_string(),
        egress_epoch: None,
        rotation_count: 1,
        burned_set: Vec::new(),
        variant: None,
    });
    store.last_check_ms = 1_000_000;
    store.burned = "ses_burned".to_string();
    store.rotation_count = 1;
    let mut caller = BTreeMap::new();
    caller.insert(
        "X-Opencode-Session".to_string(),
        vec!["ses_burned".to_string()],
    );
    caller.insert(
        "X-Opencode-Project".to_string(),
        vec!["proj_burned".to_string()],
    );
    let headers = store.opencode_headers(Some(&caller), false, 1_001_000);
    assert_eq!(headers["x-opencode-session"], "ses_rot");
    assert_eq!(headers["x-opencode-project"], "proj_rot");
    // Epoch-only variant hash (count dropped): ses_rot@epoch0
    // derives variant 0, UA pool index 0.
    assert_eq!(headers["User-Agent"], "opencode/latest/2.1.3/cli");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn egress_epoch_bind_mints_per_epoch() {
    let dir = std::env::temp_dir().join(format!("zenid-epoch-{}", std::process::id()));
    let mut store = ZenIdentityStore::new(dir.clone());
    store.ua_env = String::new();
    store.rotation_env = String::new();
    store.random = RandomSource::Deterministic(11);
    // First warp epoch: unbound identity burns, fresh mint.
    assert!(store.bind_egress_epoch(100, 2_000_000, None));
    let first = store.load(2_000_000);
    assert_eq!(first.egress_epoch, Some(100));
    // Same epoch: continuity, no churn.
    assert!(!store.bind_egress_epoch(100, 2_000_100, None));
    assert_eq!(store.load(2_000_100).session, first.session);
    // Rotated egress: session/project/parent all change.
    assert!(store.bind_egress_epoch(101, 2_000_200, None));
    let second = store.load(2_000_200);
    assert_ne!(second.session, first.session);
    assert_ne!(second.project, first.project);
    assert_ne!(second.parent, first.parent);
    assert_eq!(second.supersedes, first.session);
    assert_eq!(second.egress_epoch, Some(101));
    // Hop mint always fresh, burns prev header session.
    let mut prev = BTreeMap::new();
    prev.insert(
        "x-opencode-session".to_string(),
        vec![second.session.clone()],
    );
    let (headers, _variant, _gen) = store
        .rotate_for_egress(&prev, 102, 2_000_300)
        .expect("hop mint");
    let hop_session = &headers["x-opencode-session"][0];
    assert_ne!(hop_session, &second.session);
    assert_eq!(store.load(2_000_300).egress_epoch, Some(102));
    assert_eq!(store.burned, second.session);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn manual_rotation_burns_caller_session() {
    // Real OpenCode clients always send a session: a
    // manual/proactive epoch change must burn it, or the
    // quota-burnt session rides every fresh egress.
    let dir = std::env::temp_dir().join(format!("zenid-caller-{}", std::process::id()));
    let mut store = ZenIdentityStore::new(dir.clone());
    store.ua_env = String::new();
    store.rotation_env = String::new();
    store.random = RandomSource::Deterministic(23);
    assert!(store.bind_egress_epoch(200, 3_000_000, Some("ses_caller")));
    let minted = store.load(3_000_000);
    assert_ne!(minted.session, "ses_caller");
    assert_eq!(store.burned, "ses_caller");
    // Same epoch, caller resends the burnt session: the
    // settle pass strips it, minted identity rides.
    assert!(!store.bind_egress_epoch(200, 3_000_100, Some("ses_caller")));
    let mut caller = BTreeMap::new();
    caller.insert(
        "x-opencode-session".to_string(),
        vec!["ses_caller".to_string()],
    );
    caller.insert(
        "x-opencode-project".to_string(),
        vec!["proj_caller".to_string()],
    );
    let headers = store.opencode_headers(Some(&caller), false, 3_000_100);
    assert_eq!(headers["x-opencode-session"], minted.session);
    assert_eq!(headers["x-opencode-project"], minted.project);
    assert_eq!(headers["x-opencode-parent-session-id"], minted.parent);
    // Next manual rotation: fresh session/project/parent.
    assert!(store.bind_egress_epoch(201, 3_000_200, Some("ses_caller")));
    let next = store.load(3_000_200);
    assert_ne!(next.session, minted.session);
    assert_ne!(next.project, minted.project);
    assert_ne!(next.parent, minted.parent);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn rotation_count_survives_restart_for_ua_and_variant() {
    // Mint twice, then a fresh store over the same dir
    // (daemon restart) must keep UA pool index + TLS
    // variant instead of resetting both to slot 0.
    let dir = std::env::temp_dir().join(format!("zenid-restart-{}", std::process::id()));
    let mut store = ZenIdentityStore::new(dir.clone());
    store.ua_env = String::new();
    store.rotation_env = String::new();
    store.random = RandomSource::Deterministic(31);
    assert!(store.bind_egress_epoch(300, 4_000_000, None));
    assert!(store.bind_egress_epoch(301, 4_000_100, None));
    assert_eq!(store.rotation_count, 2);
    let variant_before = store.fingerprint_variant();

    let mut restarted = ZenIdentityStore::new(dir.clone());
    restarted.ua_env = String::new();
    restarted.rotation_env = String::new();
    restarted.random = RandomSource::Deterministic(37);
    let headers = restarted.opencode_headers(None, false, 4_000_200);
    assert_eq!(restarted.rotation_count, 2);
    // Variant is identity-bound: same identity file after
    // restart reproduces it (not a count slot reset).
    assert_eq!(restarted.fingerprint_variant(), variant_before);
    // UA derives from the persisted variant (one profile).
    assert_eq!(
        headers["User-Agent"],
        zen_ua_for_variant(variant_before, "")
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn burned_set_remembers_parallel_burns() {
    // DeepSeek audit P0: two parallel conversations burn
    // different sessions; the first must not be forgotten
    // when the second burn lands.
    let dir = std::env::temp_dir().join(format!("zenid-burned-set-{}", std::process::id()));
    let mut store = ZenIdentityStore::new(dir.clone());
    store.mark_burned("ses_first", 1_000);
    store.mark_burned("ses_second", 2_000);
    assert!(store.is_burned("ses_first", 3_000));
    assert!(store.is_burned("ses_second", 3_000));
    assert!(!store.is_burned("ses_other", 3_000));
    // TTL: a day-old burn expires.
    assert!(!store.is_burned("ses_first", 1_000 + 24 * 60 * 60 * 1_000 + 1));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn identity_pool_health_cooldown_inflight() {
    let mut pool = IdentityPool::new(2);
    let a = pool.insert(Identity::default()).unwrap();
    let b = pool.insert(Identity::default()).unwrap();
    assert_eq!(pool.checkout(0), Some(a));
    // a busy, b idle wins next.
    assert_eq!(pool.checkout(0), Some(b));
    pool.checkin(a, false, 0);
    pool.checkin(b, true, 0);
    // a cooling + unhealthy, b healthy idle.
    assert_eq!(pool.checkout(1_000), Some(b));
    pool.checkin(b, true, 1_000);
    // After cooldown a is eligible again but b healthier.
    assert_eq!(pool.checkout(61_000), Some(b));
}

#[test]
fn variant_epoch_only_count_does_not_churn() {
    let dir = std::env::temp_dir().join(format!("zenid-variant-{}", std::process::id()));
    let mut store = ZenIdentityStore::new(dir.clone());
    store.random = RandomSource::Deterministic(41);
    assert!(store.bind_egress_epoch(400, 5_000_000, None));
    let variant = store.fingerprint_variant();
    store.rotation_count += 7;
    assert_eq!(store.fingerprint_variant(), variant);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn root_affinity_harness_stable_across_rotation() {
    // A/B harness: same root, quota session rotates;
    // affinity must stay root, session must change.
    // Live gate-key proof still device-owed.
    let dir = std::env::temp_dir().join(format!("zenid-root-{}", std::process::id()));
    let mut store = ZenIdentityStore::new(dir.clone());
    store.random = RandomSource::Deterministic(43);
    assert!(store.bind_egress_epoch(500, 6_000_000, None));
    let mut prev = BTreeMap::new();
    prev.insert(
        "x-session-affinity".to_string(),
        vec!["ses_root".to_string()],
    );
    prev.insert(
        "x-opencode-session".to_string(),
        vec![store.load(6_000_000).session],
    );
    let (headers, _, _) = store
        .rotate_for_egress(&prev, 501, 6_000_100)
        .expect("rotate");
    assert_eq!(headers["x-session-affinity"][0], "ses_root");
    assert_eq!(headers["x-session-id"][0], "ses_root");
    assert_ne!(
        headers["x-opencode-session"][0],
        prev["x-opencode-session"][0]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn identity_pool_root_affinity_stable() {
    let mut pool = IdentityPool::new(2);
    let a = pool.insert(Identity::default()).unwrap();
    let _b = pool.insert(Identity::default()).unwrap();
    assert_eq!(pool.checkout_root("root-1", 0), Some(a));
    pool.checkin(a, true, 0);
    // Same conversation root reuses its identity even
    // though another idle entry exists; other root differs.
    assert_eq!(pool.checkout_root("root-1", 1), Some(a));
    pool.checkin(a, true, 1);
    assert_ne!(pool.checkout_root("root-2", 2), Some(a));
}

#[test]
fn identity_pool_mints_up_to_cap_on_new_root() {
    let mut pool = IdentityPool::new(2);
    let n = std::cell::Cell::new(0);
    let mut mint = || {
        n.set(n.get() + 1);
        Identity {
            session: format!("ses_{}", n.get()),
            ..Default::default()
        }
    };
    let a = pool.checkout_root_minting("root-1", 0, &mut mint).unwrap();
    pool.checkin(a, true, 0);
    let b = pool.checkout_root_minting("root-2", 1, &mut mint).unwrap();
    pool.checkin(b, true, 1);
    assert_ne!(a, b);
    assert_eq!(pool.entries.len(), 2);
    assert_ne!(
        pool.entries[a].identity.session,
        pool.entries[b].identity.session
    );
    // At cap: third root shares, no mint.
    let c = pool.checkout_root_minting("root-3", 2, &mut mint).unwrap();
    assert_eq!(pool.entries.len(), 2);
    assert_eq!(n.get(), 2);
    pool.checkin(c, true, 2);
    // Same root stable.
    assert_eq!(pool.checkout_root_minting("root-1", 3, &mut mint), Some(a));
}
