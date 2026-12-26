//! Vault seal/migrate tests.
//! Split from `config_store.rs` (slice C); moves only.

use serde_json::{Map as JsonMap, Value as JsonValue};

use crate::vault::Vault;

use super::super::load::load_from_bytes;
use super::super::migrate::{
    KILO_CIPHERTEXT, KILO_WRAPPED_DEK, apply_vault, rewrap_raw_secrets, seal_raw_secrets,
    sealed_pair, vault_counts, vault_doctor_line,
};
use super::super::types::VaultState;

#[test]
fn vault_migrate_open_wrong_absent_malformed() {
    let dir = std::env::temp_dir().join(format!("vault-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let seed = br#"{"kiloApiKey":"synthetic-kilo","localUpstreams":[{"name":"lab","baseUrl":"http://127.0.0.1:9","apiKey":"synthetic-local"}]}"#;
    std::fs::write(dir.join("config.json"), seed).expect("seed");
    let vault = Vault::new([7u8; 32]);
    let (mut stored, _) = load_from_bytes(Some(seed));
    let logs = apply_vault(&dir, &mut stored, &vault);
    assert_eq!(stored.vault.migrated, 2, "{logs:?}");
    assert_eq!((stored.vault.sealed, stored.vault.plaintext), (2, 0));
    assert_eq!(stored.kilo_api_key, "synthetic-kilo");
    assert_eq!(stored.local_upstreams[0].api_key, "synthetic-local");
    let persisted = std::fs::read_to_string(dir.join("config.json")).expect("file");
    assert!(!persisted.contains("synthetic-kilo"), "{persisted}");
    assert!(!persisted.contains("synthetic-local"), "{persisted}");
    assert!(persisted.contains("kiloApiKeyCiphertext"));
    // Sealed restart opens.
    let (mut stored, _) = load_from_bytes(Some(persisted.as_bytes()));
    apply_vault(&dir, &mut stored, &vault);
    assert_eq!(stored.kilo_api_key, "synthetic-kilo");
    assert_eq!(stored.vault.errors.len(), 0);
    // Wrong key: named error, typed empty, file untouched.
    let (mut stored, _) = load_from_bytes(Some(persisted.as_bytes()));
    apply_vault(&dir, &mut stored, &Vault::new([9u8; 32]));
    assert_eq!(stored.kilo_api_key, "");
    assert!(stored.vault.errors[0].contains("kiloApiKey is sealed"));
    assert_eq!(
        std::fs::read_to_string(dir.join("config.json")).expect("file"),
        persisted
    );
    // Absent key: same preservation.
    let (mut stored, _) = load_from_bytes(Some(persisted.as_bytes()));
    apply_vault(&dir, &mut stored, &Vault::disabled());
    assert_eq!(stored.vault.sealed, 2);
    assert!(vault_doctor_line(&stored.vault).contains("ERROR"));
    assert_eq!(
        std::fs::read_to_string(dir.join("config.json")).expect("file"),
        persisted
    );
    // Malformed: refuse seal, plaintext stays, doctor ERROR.
    std::fs::write(dir.join("config.json"), seed).expect("reseed");
    let malformed = Vault::from_values(Some("bogus!!"), None);
    let (mut stored, _) = load_from_bytes(Some(seed));
    apply_vault(&dir, &mut stored, &malformed);
    assert_eq!(stored.vault.plaintext, 2);
    assert!(vault_doctor_line(&stored.vault).contains("ERROR"));
    assert_eq!(std::fs::read(dir.join("config.json")).expect("file"), seed);
    // Absent + plaintext: warn line, unchanged.
    let (mut stored, _) = load_from_bytes(Some(seed));
    apply_vault(&dir, &mut stored, &Vault::disabled());
    assert!(vault_doctor_line(&stored.vault).contains("plaintext"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn vault_seal_raw_blank_preserve_and_refusals() {
    let vault = Vault::new([7u8; 32]);
    let mut raw: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
        "kiloApiKey": "synthetic-kilo",
        "localUpstreams": [{"name": "lab", "apiKey": "synthetic-local"}]
    }))
    .expect("raw");
    let existing = JsonMap::new();
    assert_eq!(seal_raw_secrets(&mut raw, &existing, &vault), Ok(2));
    assert_eq!(vault_counts(&raw), (2, 0));
    // Blank preserves sealed.
    let sealed = raw.clone();
    let mut blank: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
        "kiloApiKey": "",
        "localUpstreams": [{"name": "lab", "apiKey": "  "}]
    }))
    .expect("blank");
    assert_eq!(seal_raw_secrets(&mut blank, &sealed, &vault), Ok(0));
    assert_eq!(vault_counts(&blank), (2, 0));
    // New plaintext over sealed without master: refuse.
    let mut overwrite: JsonMap<String, JsonValue> =
        serde_json::from_value(serde_json::json!({"kiloApiKey": "new-secret"})).expect("overwrite");
    assert!(seal_raw_secrets(&mut overwrite, &sealed, &Vault::disabled()).is_err());
    // Malformed refuses new plaintext; unchanged stays.
    let malformed = Vault::from_values(Some("bogus!!"), None);
    let mut fresh: JsonMap<String, JsonValue> =
        serde_json::from_value(serde_json::json!({"kiloApiKey": "new-secret"})).expect("fresh");
    assert!(seal_raw_secrets(&mut fresh, &JsonMap::new(), &malformed).is_err());
    let mut same = fresh.clone();
    assert_eq!(seal_raw_secrets(&mut same, &fresh, &malformed), Ok(0));
    // Rewrap: ciphertext identical, new key opens, failure named.
    let ciphertext_before = sealed[KILO_CIPHERTEXT].clone();
    let mut rotated = sealed.clone();
    let (rewrapped, failures) = rewrap_raw_secrets(&mut rotated, &vault, &[8u8; 32]);
    assert_eq!((rewrapped, failures.len()), (2, 0));
    assert_eq!(rotated[KILO_CIPHERTEXT], ciphertext_before);
    let new_vault = Vault::new([8u8; 32]);
    let (wrapped, ciphertext) =
        sealed_pair(&rotated, KILO_WRAPPED_DEK, KILO_CIPHERTEXT).expect("pair");
    assert_eq!(
        new_vault.open(wrapped, ciphertext).expect("open"),
        "synthetic-kilo"
    );
    let mut wrong = sealed;
    let (rewrapped, failures) = rewrap_raw_secrets(&mut wrong, &Vault::new([9u8; 32]), &[8u8; 32]);
    assert_eq!(rewrapped, 0);
    assert_eq!(failures.len(), 2);
}
#[test]
fn vault_unopenable_sealed_refuses_any_change() {
    let vault = Vault::new([7u8; 32]);
    let wrong = Vault::new([9u8; 32]);
    let mut sealed: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
        "kiloApiKey": "synthetic-kilo",
        "localUpstreams": [{"name": "lab", "apiKey": "synthetic-local"}]
    }))
    .expect("raw");
    assert_eq!(
        seal_raw_secrets(&mut sealed, &JsonMap::new(), &vault),
        Ok(2)
    );
    let pair_before = (
        sealed[KILO_WRAPPED_DEK].clone(),
        sealed[KILO_CIPHERTEXT].clone(),
    );
    wrong_master_legs(&sealed, &pair_before, &wrong);
    planted_and_identical_legs(&sealed, &pair_before, &vault, &wrong);
    // Correct master + new plaintext reseals and opens.
    let mut rotate_plain: JsonMap<String, JsonValue> =
        serde_json::from_value(serde_json::json!({"kiloApiKey": "new-kilo"})).expect("rotate");
    assert_eq!(seal_raw_secrets(&mut rotate_plain, &sealed, &vault), Ok(1));
    let (wrapped, ciphertext) =
        sealed_pair(&rotate_plain, KILO_WRAPPED_DEK, KILO_CIPHERTEXT).expect("pair");
    assert_eq!(vault.open(wrapped, ciphertext).expect("open"), "new-kilo");
    // Previous-only opens but cannot seal a change.
    let previous_only = Vault::from_values(None, Some(&crate::vault::b64_encode(&[7u8; 32])));
    assert!(previous_only.previous_only());
    let mut put: JsonMap<String, JsonValue> =
        serde_json::from_value(serde_json::json!({"kiloApiKey": "new-kilo"})).expect("put");
    let err = seal_raw_secrets(&mut put, &sealed, &previous_only).expect_err("prev refuse");
    assert!(err.contains("previous-only"), "{err}");
    let state = VaultState {
        previous_only: true,
        sealed: 2,
        ..VaultState::default()
    };
    assert!(vault_doctor_line(&state).contains("PREVIOUS only"));
    both_shape_legs(&sealed, &vault, &wrong);
}

fn wrong_master_legs(
    sealed: &JsonMap<String, JsonValue>,
    pair_before: &(JsonValue, JsonValue),
    wrong: &Vault,
) {
    // Wrong master + new plaintext (both slots): refuse
    // named, pair byte-identical.
    for bad_vault in [wrong, &Vault::disabled()] {
        let mut put: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
            "kiloApiKey": "attacker-kilo",
            "localUpstreams": [{"name": "lab", "apiKey": "attacker-local"}]
        }))
        .expect("put");
        let err = seal_raw_secrets(&mut put, sealed, bad_vault).expect_err("refuse");
        assert!(
            err.contains("kiloApiKey is sealed but cannot open"),
            "{err}"
        );
        // Local slot alone also refuses by name.
        let mut put_local: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
            "localUpstreams": [{"name": "lab", "apiKey": "attacker-local"}]
        }))
        .expect("put local");
        let err = seal_raw_secrets(&mut put_local, sealed, bad_vault).expect_err("refuse");
        assert!(
            err.contains("localUpstreams[lab] apiKey is sealed"),
            "{err}"
        );
        // Blank preserves byte-identical.
        let mut blank: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
            "kiloApiKey": "",
            "localUpstreams": [{"name": "lab", "apiKey": ""}]
        }))
        .expect("blank");
        assert_eq!(seal_raw_secrets(&mut blank, sealed, bad_vault), Ok(0));
        assert_eq!(blank[KILO_WRAPPED_DEK], pair_before.0);
        assert_eq!(blank[KILO_CIPHERTEXT], pair_before.1);
        // Deleting the upstream refuses.
        let mut delete: JsonMap<String, JsonValue> =
            serde_json::from_value(serde_json::json!({"localUpstreams": []})).expect("del");
        let err = seal_raw_secrets(&mut delete, sealed, bad_vault).expect_err("refuse del");
        assert!(err.contains("refusing to delete"), "{err}");
    }
}

fn planted_and_identical_legs(
    sealed: &JsonMap<String, JsonValue>,
    pair_before: &(JsonValue, JsonValue),
    vault: &Vault,
    wrong: &Vault,
) {
    // Planted pair with no existing slot: refuse garbage.
    let mut planted: JsonMap<String, JsonValue> = serde_json::from_value(serde_json::json!({
        "kiloApiKeyWrappedDek": "garbage",
        "kiloApiKeyCiphertext": "garbage",
        "localUpstreams": [{"name": "lab", "apiKeyWrappedDek": "g", "apiKeyCiphertext": "g"}]
    }))
    .expect("planted");
    let err = seal_raw_secrets(&mut planted, &JsonMap::new(), &Vault::disabled())
        .expect_err("planted refuse");
    assert!(err.contains("cannot be planted"), "{err}");
    // Changed pair over existing: refuse even correct master.
    let mut changed = sealed.clone();
    changed.insert(KILO_CIPHERTEXT.into(), JsonValue::String("garbage".into()));
    assert!(seal_raw_secrets(&mut changed, sealed, vault).is_err());
    // Byte-identical pair preserves; identical plaintext
    // under correct master preserves pair bytes.
    let mut identical = sealed.clone();
    assert_eq!(seal_raw_secrets(&mut identical, sealed, wrong), Ok(0));
    assert_eq!(identical[KILO_CIPHERTEXT], pair_before.1);
    let mut same_plain: JsonMap<String, JsonValue> =
        serde_json::from_value(serde_json::json!({"kiloApiKey": "synthetic-kilo"})).expect("same");
    assert_eq!(seal_raw_secrets(&mut same_plain, sealed, vault), Ok(0));
    assert_eq!(same_plain[KILO_WRAPPED_DEK], pair_before.0);
    assert_eq!(same_plain[KILO_CIPHERTEXT], pair_before.1);
}

fn both_shape_legs(sealed: &JsonMap<String, JsonValue>, vault: &Vault, wrong: &Vault) {
    // Both-shape: truthful counts, wrong master preserves
    // both, correct master migrates plaintext.
    let mut both = sealed.clone();
    both.insert(
        "kiloApiKey".into(),
        JsonValue::String("synthetic-kilo".into()),
    );
    assert_eq!(vault_counts(&both), (2, 1));
    let mut both_wrong = both.clone();
    assert_eq!(seal_raw_secrets(&mut both_wrong, &both, wrong), Ok(0));
    assert_eq!(vault_counts(&both_wrong), (2, 1));
    let mut both_migrate = both.clone();
    both_migrate.insert("kiloApiKey".into(), JsonValue::String("new-kilo".into()));
    assert_eq!(seal_raw_secrets(&mut both_migrate, &both, vault), Ok(1));
    assert_eq!(vault_counts(&both_migrate), (2, 0));
}
