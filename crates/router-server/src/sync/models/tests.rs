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
    // Version-1 cache (static 32,768 output-cap generation):
    // last-good models keep serving, attempt stamp cleared
    // so the lane is due a prompt resync on serve.
    let mut text: Value =
        serde_json::from_str(&std::fs::read_to_string(cache_path(&dir)).expect("read cache"))
            .expect("cache json");
    text["version"] = json!(1);
    std::fs::write(cache_path(&dir), text.to_string()).expect("downgrade cache");
    let loaded = Store::load(&dir);
    let zen = loaded.lane("opencode");
    assert_eq!(zen.models.len(), 1, "last-good list still serves");
    assert_eq!(zen.synced_at_ms, Some(1_700_000_000_000));
    assert_eq!(zen.last_attempt_ms, None);
    assert!(zen.due(1_700_000_000_000, 360 * 60_000, true, true));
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
    assert!(
        line.contains("smart router: default oc/jev-1.13-free resolved"),
        "{line}"
    );
    assert!(line.contains("device-pending"), "{line}");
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
    SupportedModels {
        lanes,
        custom: BTreeMap::new(),
    }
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

#[test]
fn settings_accept_node_id_keys_reject_junk() {
    let settings = SyncSettings::from_raw(&raw(
        r#"{"modelAutoSyncProviders":{"openai-compatible-chat-mine1":false,
            "anthropic-compatible-a1":true,"custom-embedding-voy1":false,"nope":false,
            "openai-compatible-chat-":false,"openai-compatible-chat-a/b":false}}"#,
    ));
    assert!(!settings.auto_for("openai-compatible-chat-mine1"));
    assert!(settings.auto_for("anthropic-compatible-a1"));
    assert!(!settings.auto_for("custom-embedding-voy1"));
    assert!(
        settings.auto_for("openai-compatible-chat-other"),
        "absent = on"
    );
    assert!(
        validate_settings_write(&raw(
            r#"{"modelAutoSyncProviders":{"openai-compatible-chat-mine1":false}}"#
        ))
        .is_none()
    );
    for junk in [
        "nope",
        "openai-compatible-chat-",
        "openai-compatible-chat-a/b",
        "openai-compatible-responses-x1",
        "anthropic-compatible--x",
    ] {
        let payload = format!(r#"{{"modelAutoSyncProviders":{{"{junk}":false}}}}"#);
        assert!(
            validate_settings_write(&raw(&payload)).is_some(),
            "junk key {junk} refused"
        );
    }
    // Overlay materializes stored per-node toggles.
    let mut out = Map::new();
    settings_overlay(
        &raw(r#"{"modelAutoSyncProviders":{"openai-compatible-chat-mine1":false}}"#),
        &mut out,
    );
    assert_eq!(
        out["modelAutoSyncProviders"]["openai-compatible-chat-mine1"],
        json!(false)
    );
    assert_eq!(out["modelAutoSyncProviders"]["opencode"], json!(true));
}

#[test]
fn cache_load_accepts_custom_node_keys_drops_junk() {
    let dir = std::env::temp_dir().join(format!("9router-models-custom-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(
        cache_path(&dir),
        r#"{"version":1,"providers":{
            "openai-compatible-chat-mine1":{"syncedAtMs":1700000000000,
                "models":[{"id":"model-a","name":"Model A","source":"mine","paid":true}],
                "error":"","lastAttemptMs":1700000000000,"consecutiveFailures":0},
            "junk-key":{"syncedAtMs":1,"models":[],"error":"x"}}}"#,
    )
    .expect("seed cache");
    let loaded = Store::load(&dir);
    let node = loaded.lane("openai-compatible-chat-mine1");
    assert_eq!(node.models.len(), 1);
    assert_eq!(node.models[0].id, "model-a", "bare upstream id cached");
    assert!(node.models[0].paid);
    assert!(!loaded.providers.contains_key("junk-key"));
    // Version-2 cache may carry whole-window ctx=out caps:
    // load heals output to unknown and clears the attempt
    // stamp so the lane resyncs promptly.
    std::fs::write(
        cache_path(&dir),
        r#"{"version":2,"providers":{
            "openai-compatible-chat-mine1":{"syncedAtMs":1700000000000,
                "models":[{"id":"glm-5.2","name":"GLM","source":"mine","paid":true,
                    "context_window":786432,"max_tokens":786432}],
                "error":"","lastAttemptMs":1700000000000,"consecutiveFailures":0}}}"#,
    )
    .expect("seed v2 cache");
    let loaded = Store::load(&dir);
    let node = loaded.lane("openai-compatible-chat-mine1");
    assert_eq!(node.models[0].context_window, 786_432);
    assert_eq!(node.models[0].max_tokens, 0);
    assert_eq!(node.last_attempt_ms, None);
    let _ = std::fs::remove_dir_all(&dir);
}

fn supported_custom(ids: Option<Vec<&str>>) -> SupportedModels {
    let mut sup = supported(Some(vec!["big-pickle"]), Some(vec!["kilo-auto/free"]));
    sup.custom.insert(
        "mine".to_string(),
        ids.map(|ids| ids.into_iter().map(str::to_string).collect()),
    );
    sup
}

#[test]
fn prune_custom_combo_disabled_deprecation() {
    let mut raw = raw(r#"{
          "disabledModels": {"mine": ["mine/model-b", "mine/dead", "gone"]},
          "combos": [{"name": "mix", "models": ["mine/dead", "mine/model-b", "big-pickle"]}],
          "modelAliases": {"old": "mine/dead", "live": "mine/model-a"},
          "modelDeprecations": {
            "mine/dead": {"provider": "mine", "model": "dead"},
            "mine/model-a": {"provider": "mine", "model": "model-a"}
          }
        }"#);
    let sup = supported_custom(Some(vec!["model-a", "model-b"]));
    let counts = prune_raw(&mut raw, &sup);
    // Disabled bucket judged: dead/gone stripped, live kept.
    assert_eq!(raw["disabledModels"]["mine"], json!(["mine/model-b"]));
    // Combo dead custom -> first supported same-node
    // (model-a; model-b disabled), prefix preserved.
    assert_eq!(
        raw["combos"][0]["models"],
        json!(["mine/model-a", "mine/model-b", "big-pickle"])
    );
    assert_eq!(counts.combo_replaced, 1);
    assert_eq!(counts.alias_removed, 1);
    assert_eq!(counts.deprecation_removed, 1);
}

#[test]
fn prune_custom_never_synced_unknown_and_empty_removes() {
    // Never synced: nothing judged.
    let mut never_raw = raw(r#"{"disabledModels": {"mine": ["mine/anything"]},
            "combos": [{"name": "mix", "models": ["mine/anything"]}]}"#);
    let counts = prune_raw(&mut never_raw, &supported_custom(None));
    assert_eq!(counts.disabled_removed, 0);
    assert_eq!(never_raw["combos"][0]["models"], json!(["mine/anything"]));
    // Synced empty: dead member removed, never lane-swapped.
    let mut empty_raw = raw(r#"{"combos": [{"name": "mix", "models": ["mine/dead"]}]}"#);
    let counts = prune_raw(&mut empty_raw, &supported_custom(Some(vec![])));
    assert_eq!(counts.combo_removed, 1);
    assert_eq!(empty_raw["combos"][0]["models"], json!([]));
}

#[test]
fn prune_allowlist_custom_sentinel_never_emptied() {
    let sup = supported_custom(Some(vec!["model-a"]));
    let names: Vec<String> = Vec::new();
    let disabled = BTreeMap::new();
    // All-dead custom: fail-closed sentinel, not a lane model
    // and never empty (= allow-all).
    assert_eq!(
        prune_allowlist(&["mine/dead".into()], &sup, &names, &disabled),
        Some(vec!["mine/__deleted__".to_string()])
    );
    // Mixed dead custom + dead lane, nothing kept: sentinel.
    assert_eq!(
        prune_allowlist(
            &["beam-free".into(), "mine/dead".into()],
            &sup,
            &names,
            &disabled
        ),
        Some(vec!["mine/__deleted__".to_string()])
    );
    // Dead custom beside a live entry: just pruned.
    assert_eq!(
        prune_allowlist(
            &["mine/dead".into(), "mine/model-a".into()],
            &sup,
            &names,
            &disabled
        ),
        Some(vec!["mine/model-a".to_string()])
    );
    // Lane-only all-dead keeps the existing replacement.
    assert_eq!(
        prune_allowlist(&["beam-free".into()], &sup, &names, &disabled),
        Some(vec!["big-pickle".to_string()])
    );
    // Never-synced custom is unknown: kept verbatim.
    let sup = supported_custom(None);
    assert_eq!(
        prune_allowlist(&["mine/anything".into()], &sup, &names, &disabled),
        None
    );
}

#[test]
fn oauth_union_paid_free_and_owner_pick() {
    // Harry 2026-12-30: 2 Kiro keys, 1 paid 1 free — the
    // free listing must not force the catalog free-only,
    // and a paid-only model routes to the paid connection.
    let model = |id: &str, paid: bool| router_providers::zen_catalog::ModelDef {
        id: id.into(),
        source: "kiro".into(),
        paid,
        ..Default::default()
    };
    let free = vec![model("auto", false), model("claude-sonnet-4.5", false)];
    let paid = vec![
        model("auto", false),
        model("claude-opus-4.5", true),
        model("claude-sonnet-4.5", true),
    ];
    let union = union_models([free.clone(), paid.clone()]);
    assert_eq!(union.len(), 3);
    assert!(union.iter().any(|m| m.id == "claude-opus-4.5" && m.paid));
    // Paid row wins on collision.
    assert!(
        union
            .iter()
            .find(|m| m.id == "claude-sonnet-4.5")
            .is_some_and(|m| m.paid)
    );

    let mut store = Store::default();
    store
        .providers
        .entry(connection_key("kiro", "kiro-free"))
        .or_default()
        .apply_success_mode(free, 1_000, false);
    store
        .providers
        .entry(connection_key("kiro", "kiro-paid"))
        .or_default()
        .apply_success_mode(paid, 1_000, false);
    let ids = vec!["kiro-free".to_string(), "kiro-paid".to_string()];
    assert_eq!(
        store.connection_for_model("kiro", &ids, "claude-opus-4.5"),
        Some("kiro-paid".to_string())
    );
    assert_eq!(
        store.connection_for_model("kiro", &ids, "auto"),
        Some("kiro-free".to_string())
    );
    assert_eq!(store.connection_for_model("kiro", &ids, "nope"), None);
    // Auth failover walks every owner, routing order.
    assert_eq!(
        store.connections_for_model("kiro", &ids, "auto"),
        vec!["kiro-free".to_string(), "kiro-paid".to_string()]
    );
    assert_eq!(
        store.connections_for_model("kiro", &ids, "nope"),
        Vec::<String>::new()
    );
    assert!(is_connection_key("kiro:kiro-paid"));
    assert!(!is_connection_key("kiro:bad/key"));
    assert!(!is_connection_key("opencode:x"));
}

#[test]
fn prune_never_judges_kr_dead_and_allowlist_never_empties() {
    let sup = supported(Some(vec!["big-pickle"]), Some(vec!["kilo-auto/free"]));
    let names = Vec::new();
    let disabled = BTreeMap::new();
    // OAuth/builtin prefixes are Unknown to this store:
    // never replaced with a Kilo model. Removed-lane
    // entries drop (dead), survivors keep order.
    assert_eq!(
        prune_allowlist(
            &["kr/claude-opus-4.5".into(), "ag/gemini-3-pro".into()],
            &sup,
            &names,
            &disabled
        ),
        Some(vec!["kr/claude-opus-4.5".to_string()])
    );
    // All dead + no replacement candidate: fail-closed
    // sentinel, never empty (= allow-all).
    let empty = supported(Some(vec![]), Some(vec![]));
    assert_eq!(
        prune_allowlist(&["beam-free".into()], &empty, &names, &disabled),
        Some(vec!["__deleted__".to_string()])
    );
    assert!(is_connection_key("openai-compatible-chat-cf:conn-1"));
}

#[test]
fn removed_codebuddy_refs_heal_like_dead_models() {
    // No lane synced yet: removed-provider refs are still
    // dead on load (never dial, never break routing).
    let sup = supported(None, None);
    let mut raw = raw(r#"{
          "disabledModels": {"codebuddy-cn": ["glm-5.2"], "cbcn": ["cbai/glm-5.2"],
                             "workbuddy": ["glm-5.2"], "combos": ["mix"]},
          "combos": [{"name": "mix", "models": ["cbcn/glm-5.2", "cbai/glm-5.2",
                     "codebuddy-intl/glm-5.2", "wb/glm-5.2"]}],
          "modelAliases": {"cbcn": "wb/glm-5.2", "old": "codebuddy-cn/glm-5.2",
                           "live": "wb/glm-5.2"},
          "modelDeprecations": {
            "codebuddy-cn/glm-5.2": {"provider": "codebuddy-cn", "model": "glm-5.2"},
            "workbuddy/glm-5.2": {"provider": "workbuddy", "model": "glm-5.2"}}
        }"#);
    let counts = prune_raw(&mut raw, &sup);
    assert!(
        raw["disabledModels"].get("codebuddy-cn").is_none(),
        "{raw:?}"
    );
    assert!(raw["disabledModels"].get("cbcn").is_none(), "{raw:?}");
    assert_eq!(raw["disabledModels"]["workbuddy"], json!(["glm-5.2"]));
    assert_eq!(raw["combos"][0]["models"], json!(["wb/glm-5.2"]));
    assert_eq!(counts.combo_removed, 3, "{counts:?}");
    assert!(raw["modelAliases"].get("cbcn").is_none(), "{raw:?}");
    assert!(raw["modelAliases"].get("old").is_none(), "{raw:?}");
    assert_eq!(raw["modelAliases"]["live"], json!("wb/glm-5.2"));
    assert_eq!(counts.deprecation_removed, 1, "{counts:?}");
    // Allowlist: codebuddy-only fails closed (never emptied
    // into allow-all, never widened onto a free lane).
    let names = vec!["mix".to_string()];
    assert_eq!(
        prune_allowlist(&["cbcn/glm-5.2".into()], &sup, &names, &BTreeMap::new()),
        Some(vec!["__deleted__".to_string()])
    );
    assert_eq!(
        prune_allowlist(
            &["cbai/glm-5.2".into(), "wb/glm-5.2".into()],
            &sup,
            &names,
            &BTreeMap::new()
        ),
        Some(vec!["wb/glm-5.2".to_string()])
    );
}

#[test]
fn cache_load_keeps_workbuddy_aggregate_drops_codebuddy() {
    let dir = std::env::temp_dir().join(format!("9router-wb-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(
        cache_path(&dir),
        r#"{"version":3,"providers":{
            "workbuddy":{"syncedAtMs":1700000000000,
                "models":[{"id":"wb/glm-5.2","name":"GLM","source":"workbuddy","paid":true}],
                "error":"","lastAttemptMs":1700000000000,"consecutiveFailures":0},
            "workbuddy:workbuddy-abc":{"syncedAtMs":1700000000000,
                "models":[{"id":"wb/glm-5.2","name":"GLM","source":"workbuddy","paid":true}],
                "error":"","lastAttemptMs":1700000000000,"consecutiveFailures":0},
            "qoder":{"syncedAtMs":1700000000000,"models":[],"error":""},
            "minimax-code":{"syncedAtMs":1700000000000,"models":[],"error":""},
            "codebuddy-cn":{"syncedAtMs":1700000000000,
                "models":[{"id":"cbcn/glm-5.2","name":"GLM","source":"codebuddy-cn","paid":true}],
                "error":""},
            "codebuddy-intl:codebuddy-intl-abc":{"syncedAtMs":1700000000000,
                "models":[],"error":""}}}"#,
    )
    .expect("seed cache");
    let loaded = Store::load(&dir);
    assert_eq!(
        loaded.lane("workbuddy").models.len(),
        1,
        "aggregate survives restart"
    );
    assert!(loaded.providers.contains_key("workbuddy:workbuddy-abc"));
    assert!(loaded.providers.contains_key("qoder"));
    assert!(loaded.providers.contains_key("minimax-code"));
    assert!(!loaded.providers.contains_key("codebuddy-cn"));
    assert!(
        !loaded
            .providers
            .contains_key("codebuddy-intl:codebuddy-intl-abc")
    );
    assert!(!is_connection_key("codebuddy-cn:codebuddy-cn-abc"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn removed_antigravity_refs_heal_like_dead_models() {
    // Removed lane (Jayden 2027-01-02): stored agy/ag/
    // antigravity/antigravity-cli refs are dead on load —
    // pruned, never replaced onto a free lane, other
    // providers untouched.
    let sup = supported(None, None);
    let mut raw = raw(r#"{
          "disabledModels": {"antigravity-cli": ["gemini-x"], "agy": ["agy/gemini-x"],
                             "ag": ["gemini-y"], "antigravity": ["gemini-z"],
                             "workbuddy": ["glm-5.2"], "combos": ["mix"]},
          "combos": [{"name": "mix", "models": ["agy/gemini-x", "ag/gemini-x",
                     "antigravity/gemini-x", "antigravity-cli/gemini-x",
                     "wb/glm-5.2"]}],
          "modelAliases": {"agy": "wb/glm-5.2", "old": "agy/gemini-x",
                           "live": "wb/glm-5.2"},
          "modelDeprecations": {
            "antigravity-cli/gemini-x": {"provider": "antigravity-cli", "model": "gemini-x"},
            "workbuddy/glm-5.2": {"provider": "workbuddy", "model": "glm-5.2"}},
          "warp": {"enabled": true,
                   "lanes": ["zen", "antigravity-cli", "agy", "ag", "antigravity", "kiro"]}
        }"#);
    let counts = prune_raw(&mut raw, &sup);
    for bucket in ["antigravity-cli", "agy", "ag", "antigravity"] {
        assert!(
            raw["disabledModels"].get(bucket).is_none(),
            "{bucket} bucket survived: {raw:?}"
        );
    }
    assert_eq!(raw["disabledModels"]["workbuddy"], json!(["glm-5.2"]));
    assert_eq!(raw["combos"][0]["models"], json!(["wb/glm-5.2"]));
    assert_eq!(counts.combo_removed, 4, "{counts:?}");
    assert!(raw["modelAliases"].get("agy").is_none(), "{raw:?}");
    assert!(raw["modelAliases"].get("old").is_none(), "{raw:?}");
    assert_eq!(raw["modelAliases"]["live"], json!("wb/glm-5.2"));
    assert_eq!(counts.deprecation_removed, 1, "{counts:?}");
    // Warp lanes prune persisted, not only in memory.
    assert_eq!(raw["warp"]["lanes"], json!(["zen", "kiro"]), "{raw:?}");
    assert_eq!(counts.warp_lane_removed, 4, "{counts:?}");
    assert!(counts.raw_changed());
    let names = vec!["mix".to_string()];
    assert_eq!(
        prune_allowlist(&["agy/gemini-x".into()], &sup, &names, &BTreeMap::new()),
        Some(vec!["__deleted__".to_string()])
    );
    assert_eq!(
        prune_allowlist(
            &["ag/gemini-x".into(), "wb/glm-5.2".into()],
            &sup,
            &names,
            &BTreeMap::new()
        ),
        Some(vec!["wb/glm-5.2".to_string()])
    );
}

#[test]
fn cache_load_drops_antigravity_keeps_others() {
    let dir = std::env::temp_dir().join(format!("9router-agy-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    std::fs::write(
        cache_path(&dir),
        r#"{"version":3,"providers":{
            "kiro":{"syncedAtMs":1700000000000,
                "models":[{"id":"kr/claude-x","name":"Claude","source":"kiro","paid":true}],
                "error":"","lastAttemptMs":1700000000000,"consecutiveFailures":0},
            "antigravity-cli":{"syncedAtMs":1700000000000,
                "models":[{"id":"agy/gemini-x","name":"Gemini","source":"antigravity-cli","paid":true}],
                "error":""},
            "antigravity:antigravity-abc":{"syncedAtMs":1700000000000,
                "models":[],"error":""},
            "antigravity-cli:antigravity-def":{"syncedAtMs":1700000000000,
                "models":[],"error":""}}}"#,
    )
    .expect("seed cache");
    let loaded = Store::load(&dir);
    assert_eq!(loaded.lane("kiro").models.len(), 1, "kiro survives");
    assert!(!loaded.providers.contains_key("antigravity-cli"));
    assert!(!loaded.providers.contains_key("antigravity"));
    assert!(!loaded.providers.contains_key("antigravity:antigravity-abc"));
    assert!(
        !loaded
            .providers
            .contains_key("antigravity-cli:antigravity-def")
    );
    assert!(!is_connection_key("antigravity-cli:antigravity-abc"));
    let _ = std::fs::remove_dir_all(&dir);
}
