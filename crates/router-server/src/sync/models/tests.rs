use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::*;

fn raw(text: &str) -> Map<String, Value> {
    serde_json::from_str::<Value>(text)
        .expect("json")
        .as_object()
        .expect("object")
        .clone()
}

#[test]
fn settings_defaults_on_six_hours() {
    let settings = SyncSettings::from_raw(&Map::new());
    assert!(settings.auto);
    assert_eq!(settings.interval_minutes(), 360);
    assert!(settings.auto_for("opencode"));
    assert!(settings.auto_for("kilocode"));
}

#[test]
fn settings_parse_toggle_interval_per_lane_aliases() {
    let settings = SyncSettings::from_raw(&raw(
        r#"{"modelAutoSync":true,"modelSyncIntervalMinutes":30,
            "modelAutoSyncProviders":{"zen":false,"kilocode":true}}"#,
    ));
    assert_eq!(settings.interval_minutes(), 30);
    assert!(!settings.auto_for("opencode"));
    assert!(settings.auto_for("kilocode"));
    let off = SyncSettings::from_raw(&raw(r#"{"modelAutoSync":false}"#));
    assert!(!off.auto_for("opencode"), "global off wins");
    let clamped = SyncSettings::from_raw(&raw(r#"{"modelSyncIntervalMinutes":99999}"#));
    assert_eq!(clamped.interval_minutes(), MAX_INTERVAL_MINUTES);
    let malformed = SyncSettings::from_raw(&raw(
        r#"{"modelAutoSync":"yes","modelSyncIntervalMinutes":"6h"}"#,
    ));
    assert!(malformed.auto, "malformed falls back to default on");
    assert_eq!(malformed.interval_minutes(), 360);
}

#[test]
fn settings_write_validation_named() {
    assert!(validate_settings_write(&raw(r#"{"modelAutoSync":false}"#)).is_none());
    assert!(validate_settings_write(&raw(r#"{"modelAutoSync":"no"}"#)).is_some());
    assert!(validate_settings_write(&raw(r#"{"modelSyncIntervalMinutes":5}"#)).is_some());
    assert!(validate_settings_write(&raw(r#"{"modelSyncIntervalMinutes":360}"#)).is_none());
    assert!(
        validate_settings_write(&raw(r#"{"modelAutoSyncProviders":{"opencode":false}}"#)).is_none()
    );
    assert!(
        validate_settings_write(&raw(r#"{"modelAutoSyncProviders":{"nope":false}}"#)).is_some()
    );
    assert!(
        validate_settings_write(&raw(r#"{"modelAutoSyncProviders":{"opencode":"off"}}"#)).is_some()
    );
}

#[test]
fn cache_roundtrip_and_corrupt_fallback() {
    let dir = std::env::temp_dir().join(format!("9router-models-sync-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let mut store = Store::load(&dir);
    assert_eq!(store.lane("opencode").synced_at_ms, None);
    let models = router_providers::models_sync::parse_zen_listing(
        200,
        r#"{"data":[{"id":"new-free","type":"chat"}]}"#,
    )
    .expect("parse");
    store
        .providers
        .get_mut("opencode")
        .expect("lane")
        .apply_success(models, 1_700_000_000_000);
    store
        .providers
        .get_mut("kilocode")
        .expect("lane")
        .apply_failure(
            "kilo models listing HTTP 503".to_string(),
            1_700_000_000_000,
        );
    store.save(&dir).expect("save");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(cache_path(&dir))
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    let loaded = Store::load(&dir);
    let zen = loaded.lane("opencode");
    assert_eq!(zen.synced_at_ms, Some(1_700_000_000_000));
    assert_eq!(zen.models.len(), 1);
    assert_eq!(zen.models[0].id, "new-free");
    assert!(loaded.lane("kilocode").error.contains("503"));
    std::fs::write(cache_path(&dir), "not json").expect("corrupt");
    let loaded = Store::load(&dir);
    assert_eq!(loaded.lane("opencode").synced_at_ms, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn doctor_line_labels_static_stale_disabled() {
    let dir =
        std::env::temp_dir().join(format!("9router-models-sync-doctor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(
        dir.join("config.json"),
        r#"{"connectionState":{"kilocode":{"isActive":false}}}"#,
    )
    .expect("config");
    let line = doctor_line(&dir, 1_700_000_000_000);
    assert!(line.contains("auto on every 360m"), "{line}");
    assert!(line.contains("opencode:"), "{line}");
    assert!(line.contains("static"), "{line}");
    assert!(line.contains("never synced"), "{line}");
    assert!(line.contains("kilocode: 0 models (disabled"), "{line}");
    assert!(line.contains("provider disabled"), "{line}");
    let _ = std::fs::remove_dir_all(&dir);
}
fn supported(zen: Option<Vec<&str>>, kilo: Option<Vec<&str>>) -> SupportedModels {
    let mut lanes = BTreeMap::new();
    lanes.insert(
        "opencode".to_string(),
        zen.map(|ids| ids.into_iter().map(str::to_string).collect()),
    );
    lanes.insert(
        "kilocode".to_string(),
        kilo.map(|ids| ids.into_iter().map(str::to_string).collect()),
    );
    SupportedModels { lanes }
}

#[test]
fn prune_strips_dead_disabled_and_replaces_combo_members() {
    let mut raw = raw(r#"{
          "disabledModels": {
            "oc": ["iceman-free", "beam-free", "oc/gone-free"],
            "kilocode": ["kilo-auto/free", "kc/dead/model:free"],
            "combos": ["fast", "ghost"]
          },
          "combos": [
            {"name": "fast", "models": ["beam-free", "iceman-free", "oc/glm-4.7-free", "kc/dead/model:free", "combo/ghost"]},
            {"name": "slow", "models": ["kilo-auto/free"]}
          ],
          "modelAliases": {"old": "beam-free", "live": "big-pickle"},
          "modelDeprecations": {
            "opencode/beam-free": {"provider": "opencode", "model": "beam-free", "status": "deprecated"},
            "opencode/iceman-free": {"provider": "opencode", "model": "iceman-free", "status": "cooling"}
          }
        }"#);
    let sup = supported(
        Some(vec!["big-pickle", "iceman-free"]),
        Some(vec!["kilo-auto/free", "reflection/beam:free"]),
    );
    let counts = prune_raw(&mut raw, &sup);
    // Disabled: beam/gone (zen), dead kilo, ghost combo stripped;
    // live disabled iceman + kilo-auto kept, empty buckets gone.
    assert_eq!(counts.disabled_removed, 4, "{counts:?}");
    assert_eq!(raw["disabledModels"]["oc"], json!(["iceman-free"]));
    assert_eq!(raw["disabledModels"]["kilocode"], json!(["kilo-auto/free"]));
    assert_eq!(raw["disabledModels"]["combos"], json!(["fast"]));
    // Combo: beam-free -> big-pickle (first enabled zen; iceman
    // disabled), iceman kept, oc/glm -> oc/big-pickle deduped
    // against beam replacement? No: prefix differs, kept once;
    // kc/dead -> kc/reflection/beam:free (kilo-auto disabled);
    // combo/ghost -> big-pickle deduped away.
    let fast = raw["combos"][0]["models"].clone();
    assert_eq!(
        fast,
        json!([
            "big-pickle",
            "iceman-free",
            "oc/big-pickle",
            "kc/reflection/beam:free"
        ]),
        "{fast}"
    );
    assert_eq!(counts.combo_replaced, 4, "{counts:?}");
    assert_eq!(raw["combos"][1]["models"], json!(["kilo-auto/free"]));
    assert_eq!(counts.alias_removed, 1);
    assert!(raw["modelAliases"].get("old").is_none());
    assert_eq!(counts.deprecation_removed, 1);
    assert!(
        raw["modelDeprecations"]
            .get("opencode/iceman-free")
            .is_some()
    );
}

#[test]
fn prune_never_judges_unsynced_lane_or_bare_id() {
    let mut raw = raw(r#"{
          "disabledModels": {"kilocode": ["anything:free"], "oc": ["beam-free"]},
          "combos": [{"name": "fast", "models": ["kc/unknown:free", "mystery-model", "beam-free"]}]
        }"#);
    // Only Zen synced: kilo bucket/member and bare mystery
    // (could be Kilo's) stay; bare beam-free also stays
    // because Kilo never synced to rule it out. Zen bucket
    // dead id is stripped (lane-prefixed bucket is judged).
    let sup = supported(Some(vec!["big-pickle"]), None);
    let counts = prune_raw(&mut raw, &sup);
    assert_eq!(counts.disabled_removed, 1, "{counts:?}");
    assert_eq!(raw["disabledModels"]["kilocode"], json!(["anything:free"]));
    assert_eq!(
        raw["combos"][0]["models"],
        json!(["kc/unknown:free", "mystery-model", "beam-free"])
    );
    assert_eq!(counts.combo_replaced, 0);
}

#[test]
fn prune_allowlist_drops_dead_and_replaces_all_dead() {
    let sup = supported(
        Some(vec!["big-pickle", "iceman-free"]),
        Some(vec!["kilo-auto/free"]),
    );
    let names = vec!["fast".to_string()];
    let disabled = BTreeMap::new();
    // Some live: dead dropped, combo entry kept.
    assert_eq!(
        prune_allowlist(
            &[
                "beam-free".into(),
                "combo/fast".into(),
                "iceman-free".into()
            ],
            &sup,
            &names,
            &disabled
        ),
        Some(vec!["combo/fast".to_string(), "iceman-free".to_string()])
    );
    // All dead: replaced with first supported, never emptied
    // (empty allowlist would mean all models).
    assert_eq!(
        prune_allowlist(
            &["beam-free".into(), "glm-4.7-free".into()],
            &sup,
            &names,
            &disabled
        ),
        Some(vec!["big-pickle".to_string()])
    );
    // All live / empty: unchanged.
    assert_eq!(
        prune_allowlist(&["big-pickle".into()], &sup, &names, &disabled),
        None
    );
    assert_eq!(prune_allowlist(&[], &sup, &names, &disabled), None);
}

#[test]
fn prune_combo_empty_when_nothing_supported() {
    let mut raw = raw(r#"{"combos": [{"name": "fast", "models": ["beam-free", "kc/dead:free"]}]}"#);
    let sup = supported(Some(vec![]), Some(vec![]));
    let counts = prune_raw(&mut raw, &sup);
    assert_eq!(counts.combo_removed, 2, "{counts:?}");
    assert_eq!(raw["combos"][0]["models"], json!([]));
    assert_eq!(raw["combos"][0]["name"], json!("fast"));
}
