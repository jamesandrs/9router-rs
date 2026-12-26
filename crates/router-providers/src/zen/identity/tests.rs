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
