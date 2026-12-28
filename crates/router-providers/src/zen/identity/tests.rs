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
    let headers = store
        .opencode_headers(Some(&caller), false, 1_001_000)
        .expect("headers");
    assert_eq!(headers["x-opencode-session"], "ses_rot");
    assert_eq!(headers["x-opencode-project"], "proj_rot");
    assert_eq!(headers["User-Agent"], "opencode/latest/2.6.4/cli");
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
    let headers = store
        .opencode_headers(Some(&caller), false, 3_000_100)
        .expect("headers");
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
