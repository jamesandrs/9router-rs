//! Model view tests (moved verbatim from `models.rs`).

use super::*;
use router_core::config_store::Combo;
use router_core::pricing::{SyncedPricing, UserPricing};

use super::config::{DEFAULT_CONTEXT_WINDOW, DEFAULT_MAX_OUTPUT, REASONING_LEVELS};
use router_providers::zen_catalog::ModelDef;
use router_providers::zen_catalog::zen_seed_models;
use serde_json::{Map, Value, json};

fn kilo_model(id: &str) -> ModelDef {
    ModelDef {
        id: id.to_string(),
        name: id.to_string(),
        source: "kilo".to_string(),
        reasoning: true,
        context_window: 200_000,
        max_tokens: 8_192,
        input: vec!["text".to_string(), "image".to_string()],
        ..ModelDef::default()
    }
}

fn catalog() -> Vec<ModelDef> {
    let mut catalog = zen_seed_models();
    catalog.push(kilo_model("anthropic/claude-sonnet-4-20250514"));
    catalog.push(kilo_model("kilo-auto/free"));
    catalog
}

fn raw(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn combo(name: &str, models: &[&str]) -> Combo {
    Combo {
        name: name.to_string(),
        models: models.iter().map(|model| (*model).to_string()).collect(),
    }
}

#[test]
fn inventory_groups_zen_seed_and_kilo() {
    let view = inventory_view(
        &catalog(),
        &[combo("fast", &["iceman-free"])],
        &raw(json!({})),
    );
    let providers = view["providers"].as_array().expect("providers");
    assert_eq!(providers.len(), 3);
    assert_eq!(providers[0]["id"], "combos");
    assert_eq!(providers[0]["kind"], "combos");
    assert_eq!(providers[1]["provider"], "oc");
    assert_eq!(providers[1]["id"], "opencode");
    assert_eq!(providers[1]["label"], "OpenCode Free");
    assert_eq!(providers[1]["connected"], true);
    assert_eq!(providers[1]["active"], true);
    assert_eq!(providers[2]["provider"], "kc");
    assert_eq!(providers[2]["id"], "kilocode");
    let zen_models = providers[1]["models"].as_array().expect("zen models");
    assert_eq!(zen_models.len(), zen_seed_models().len() - 1);
    assert!(!zen_models.iter().any(|e| e["id"] == "jev-1.13-free"));
    assert!(zen_models.iter().all(|entry| entry["custom"] == false));
    let kilo_models = providers[2]["models"].as_array().expect("kilo models");
    assert_eq!(kilo_models.len(), 2);
    assert_eq!(kilo_models[0]["id"], "anthropic/claude-sonnet-4-20250514");
}

#[test]
fn inventory_marks_disabled_and_drops_dead_ids() {
    let config = raw(json!({
        "disabledModels": {
            "oc": ["iceman-free", "gone-model"],
            "combos": ["fast"],
        },
    }));
    let view = inventory_view(&catalog(), &[combo("fast", &["iceman-free"])], &config);
    let providers = view["providers"].as_array().expect("providers");
    assert_eq!(providers[0]["models"][0]["disabled"], true);
    let zen_models = providers[1]["models"].as_array().expect("zen models");
    let iceman = zen_models
        .iter()
        .find(|entry| entry["id"] == "iceman-free")
        .expect("iceman");
    assert_eq!(iceman["disabled"], true);
    assert!(
        !zen_models.iter().any(|entry| entry["id"] == "gone-model"),
        "disabled-but-absent dead id never listed as a model"
    );
}

#[test]
fn routable_includes_combos_and_excludes_disabled() {
    let config = raw(json!({
        "disabledModels": { "opencode": ["iceman-free"] },
    }));
    let view = routable_view(&catalog(), &[combo("fast", &["hy4-flash-free"])], &config);
    let models: Vec<&str> = view["models"]
        .as_array()
        .expect("models")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(models.first(), Some(&"combo/fast"));
    assert!(!models.contains(&"iceman-free"));
    assert!(models.contains(&"kilo-auto/free"));
    assert!(!models.contains(&"jev-1.13-free"));
}

#[test]
fn models_list_envelope_and_combo_limits() {
    let view = models_list_view(
        &catalog(),
        &[combo("fast", &["iceman-free", "kilo-auto/free"])],
        &raw(json!({})),
        &UserPricing::empty(),
        &SyncedPricing::empty(),
    );
    assert_eq!(view["object"], "list");
    assert_eq!(view["mode"], "all");
    assert_eq!(view["connections"], 2);
    assert_eq!(view["data"], view["models"]);
    let data = view["data"].as_array().expect("data");
    assert_eq!(data[0]["id"], "combo/fast");
    assert_eq!(data[0]["owned_by"], "combo");
    // Narrowest leaf: kilo 200k/8192 beats iceman 262k.
    assert_eq!(data[0]["context_length"], 200_000);
    assert_eq!(data[0]["max_completion_tokens"], 8_192);
    let kilo = data
        .iter()
        .find(|entry| entry["id"] == "kilo-auto/free")
        .expect("kilo entry");
    assert_eq!(kilo["owned_by"], "kilo");
    assert_eq!(kilo["capabilities"]["vision"], true);
    assert_eq!(kilo["capabilities"]["contextWindow"], 200_000);
    assert_eq!(kilo["thinking_levels"], json!(REASONING_LEVELS));
}

#[test]
fn models_list_synced_modalities_limits_overlay() {
    let synced = SyncedPricing::parse_models_dev(
        br#"{
          "opencode": {"models": {"zen-x": {
            "modalities": {"input": ["image", "pdf", "video"]},
            "limit": {"context": 333000, "output": 22222}}}},
          "kilo": {"models": {"kilo-x": {
            "modalities": {"input": ["audio"]},
            "limit": {"context": 444000, "output": 11111}}}}
        }"#,
        0,
    )
    .expect("synced");
    let catalog = vec![
        ModelDef {
            id: "zen-x".to_string(),
            name: "zen-x".to_string(),
            source: "zen".to_string(),
            ..ModelDef::default()
        },
        ModelDef {
            id: "kilo-x".to_string(),
            name: "kilo-x".to_string(),
            source: "kilo".to_string(),
            ..ModelDef::default()
        },
    ];
    let view = models_list_view(
        &catalog,
        &[combo("both", &["zen-x", "kilo-x"])],
        &raw(json!({})),
        &UserPricing::empty(),
        &synced,
    );
    let data = view["data"].as_array().expect("data");
    let zen = data.iter().find(|e| e["id"] == "zen-x").expect("zen");
    // Modalities turn on; unset limits fill from synced.
    assert_eq!(zen["capabilities"]["vision"], true);
    assert_eq!(zen["capabilities"]["pdf"], true);
    assert_eq!(zen["capabilities"]["videoInput"], true);
    assert_eq!(zen["capabilities"]["audioInput"], false);
    assert_eq!(zen["context_length"], 333_000);
    assert_eq!(zen["max_completion_tokens"], 22_222);
    let kilo = data.iter().find(|e| e["id"] == "kilo-x").expect("kilo");
    // Kilo keying gap: kilocode never reaches kilo rows,
    // so defaults stand and audio stays off.
    assert_eq!(kilo["capabilities"]["audioInput"], false);
    assert_eq!(kilo["context_length"], DEFAULT_CONTEXT_WINDOW);
    assert_eq!(kilo["max_completion_tokens"], DEFAULT_MAX_OUTPUT);
    // Combo folds per-leaf overlay, narrowest leaf wins.
    let combo = &data[0];
    assert_eq!(combo["id"], "combo/both");
    assert_eq!(combo["capabilities"]["pdf"], true);
    assert_eq!(combo["context_length"], DEFAULT_CONTEXT_WINDOW);
}

#[test]
fn disabled_and_alias_from_config() {
    let config = raw(json!({
        "disabledModels": { "oc": ["iceman-free"] },
        "modelAliases": { "bp": "\"oc/iceman-free\"", "raw": "kc/kilo-auto/free" },
    }));
    assert_eq!(disabled_view(&config), json!({ "oc": ["iceman-free"] }));
    assert_eq!(
        alias_view(&config),
        json!({ "aliases": { "bp": "oc/iceman-free", "raw": "kc/kilo-auto/free" } })
    );
    assert_eq!(disabled_view(&raw(json!({}))), json!({}));
    assert_eq!(alias_view(&raw(json!({}))), json!({ "aliases": {} }));
    assert_eq!(custom_view(&raw(json!({}))), json!({ "models": [] }));
}

#[test]
fn deprecations_filter_and_drop_bad_rows() {
    let config = raw(json!({
        "modelDeprecations": {
            "opencode/gone": { "provider": "opencode", "model": "gone", "status": "gone" },
            "kilocode/old": { "provider": "kilocode", "model": "old", "status": "retired", "message": "410" },
            "bad": { "provider": "", "model": "", "status": "gone" },
        },
    }));
    let all = deprecations_view(&config, "");
    assert_eq!(all["provider"], "");
    assert_eq!(all["deprecations"].as_object().expect("rows").len(), 2);
    let filtered = deprecations_view(&config, " kilocode ");
    assert_eq!(filtered["provider"], "kilocode");
    assert_eq!(filtered["deprecations"].as_object().expect("rows").len(), 1);
    assert_eq!(filtered["deprecations"]["kilocode/old"]["message"], "410");
}

#[test]
fn health_default_shape_and_clamps() {
    let view = health_view(&raw(json!({})));
    assert_eq!(
        view,
        json!({
            "config": {
                "enabled": false,
                "intervalMin": 60,
                "threshold": 3,
                "scope": "history",
                "autoEnable": false,
            },
            "audit": [],
            "failures": {},
        })
    );
    let clamped = health_view(&raw(json!({
        "modelHealth": {
            "enabled": true,
            "intervalMin": 9999,
            "threshold": 1,
            "scope": "bogus",
            "autoEnable": true,
        },
        "modelHealth.failures": {
            "oc/m1": { "count": -2, "lastError": "boom", "everProbed": true },
            "bad": "not-json",
        },
    })));
    assert_eq!(clamped["config"]["intervalMin"], 60);
    assert_eq!(clamped["config"]["threshold"], 3);
    assert_eq!(clamped["config"]["scope"], "history");
    assert_eq!(clamped["failures"]["oc/m1"]["count"], 0);
    assert_eq!(clamped["failures"]["oc/m1"]["lastError"], "boom");
    assert_eq!(clamped["failures"]["bad"]["count"], 0);
    assert_eq!(clamped["failures"]["bad"]["disabledByScheduler"], false);
}

#[test]
fn caps_opencode_kilocode_and_unknown() {
    let catalog = catalog();
    let (status, view) = caps_view(
        &catalog,
        &raw(json!({})),
        "opencode",
        &SyncedPricing::empty(),
    );
    assert_eq!(status, 200);
    assert_eq!(view["provider"], "opencode");
    let iceman = &view["caps"]["iceman-free"];
    assert_eq!(iceman["reasoning"], true);
    assert_eq!(iceman["contextWindow"], 262_144);
    assert_eq!(iceman["free"], true);
    assert_eq!(iceman["thinkingLevels"], json!(REASONING_LEVELS));

    let (status, view) = caps_view(&catalog, &raw(json!({})), "kc", &SyncedPricing::empty());
    assert_eq!(status, 200);
    assert_eq!(view["provider"], "kilocode");
    assert_eq!(view["caps"]["kilo-auto/free"]["vision"], true);

    let (status, view) = caps_view(&catalog, &raw(json!({})), "", &SyncedPricing::empty());
    assert_eq!(status, 400);
    assert_eq!(view["error"]["message"], "provider is required");

    let (status, view) = caps_view(
        &catalog,
        &raw(json!({})),
        "unknown-zz",
        &SyncedPricing::empty(),
    );
    assert_eq!(status, 404);
    assert_eq!(view["error"]["code"], "model_not_found");

    let (status, view) = caps_view(
        &catalog,
        &raw(json!({})),
        "openai-compatible-x",
        &SyncedPricing::empty(),
    );
    assert_eq!(status, 200);
    assert_eq!(view["caps"], json!({}));
}

#[test]
fn caps_oauth_and_builtin_providers() {
    // Harry device 2026-12-30: caps 404 for antigravity.
    let mut catalog = catalog();
    for (id, source, paid) in [
        ("kr/claude-opus-4.5", "kiro", true),
        ("agy/gemini-3-flash", "antigravity-cli", false),
        ("gemini/gemini-2.5-flash", "gemini", false),
        ("tokenharbor/model:free", "tokenharbor", false),
    ] {
        catalog.push(ModelDef {
            id: id.into(),
            source: source.into(),
            paid,
            ..ModelDef::default()
        });
    }
    for (spelling, canonical, model, free) in [
        ("kiro", "kiro", "kr/claude-opus-4.5", false),
        ("kr", "kiro", "kr/claude-opus-4.5", false),
        (
            "antigravity-cli",
            "antigravity-cli",
            "agy/gemini-3-flash",
            true,
        ),
        ("antigravity", "antigravity-cli", "agy/gemini-3-flash", true),
        ("ag", "antigravity-cli", "agy/gemini-3-flash", true),
        ("agy", "antigravity-cli", "agy/gemini-3-flash", true),
        ("google", "gemini", "gemini/gemini-2.5-flash", true),
        ("tokenharbor", "tokenharbor", "tokenharbor/model:free", true),
    ] {
        let (status, view) =
            caps_view(&catalog, &raw(json!({})), spelling, &SyncedPricing::empty());
        assert_eq!(status, 200, "{spelling}");
        assert_eq!(view["provider"], canonical, "{spelling}");
        assert_eq!(view["caps"][model]["free"], free, "{spelling}");
    }
}

#[test]
fn detected_caps_unified_with_caps_view() {
    // Model settings editor must read the same caps as the
    // provider page (TokenHarbor 128k/4k regression).
    let model = ModelDef {
        id: "tokenharbor/think-x".into(),
        source: "tokenharbor".into(),
        reasoning: true,
        context_window: 262_144,
        max_tokens: 32_768,
        input: vec!["text".into(), "image".into()],
        ..ModelDef::default()
    };
    let detected = super::detected_caps_value(Some(&model), &SyncedPricing::empty());
    assert_eq!(detected["contextWindow"], 262_144);
    assert_eq!(detected["maxOutput"], 32_768);
    assert_eq!(detected["reasoning"], true);
    assert_eq!(detected["vision"], true);
    let floor = super::detected_caps_value(None, &SyncedPricing::empty());
    assert_eq!(floor["contextWindow"], 128_000);
}

#[test]
fn caps_meta_synced_snapshot_fill_only() {
    let synced = SyncedPricing::parse_models_dev(
        br#"{
          "opencode": {"models": {
            "zen-x": {"modalities": {"input": ["image", "audio"]},
                      "limit": {"context": 333000, "output": 22222}},
            "own-x": {"modalities": {"input": ["image"]},
                      "limit": {"context": 999000, "output": 9999}},
            "out-x": {"limit": {"output": 200000}}}},
          "kilo": {"models": {"kilo-x": {
            "modalities": {"input": ["image", "audio"]},
            "limit": {"context": 444000, "output": 11111}}}}
        }"#,
        0,
    )
    .expect("synced");
    let row = |id: &str, source: &str, context: i64, output: i64| ModelDef {
        id: id.to_string(),
        name: id.to_string(),
        source: source.to_string(),
        context_window: context,
        max_tokens: output,
        ..ModelDef::default()
    };
    let catalog = vec![
        row("zen-x", "zen", 0, 0),
        row("own-x", "zen", 262_144, 8_192),
        row("out-x", "zen", 0, 0),
        row("kilo-x", "kilo", 0, 0),
    ];
    // Caps: synced fills unset, own wins, Kilo gap.
    let (status, view) = caps_view(&catalog, &raw(json!({})), "opencode", &synced);
    assert_eq!(status, 200);
    assert_eq!(view["caps"]["zen-x"]["vision"], true);
    assert_eq!(view["caps"]["zen-x"]["contextWindow"], 333_000);
    assert_eq!(view["caps"]["zen-x"]["maxOutput"], 22_222);
    assert_eq!(view["caps"]["own-x"]["contextWindow"], 262_144);
    assert_eq!(view["caps"]["own-x"]["maxOutput"], 8_192);
    // Distinct synced output vs unknown context stands
    // (whole-window judged vs known context, not default).
    assert_eq!(view["caps"]["out-x"]["maxOutput"], 200_000);
    let (_, view) = caps_view(&catalog, &raw(json!({})), "kc", &synced);
    assert_eq!(view["caps"]["kilo-x"]["vision"], false);
    assert_eq!(
        view["caps"]["kilo-x"]["contextWindow"],
        DEFAULT_CONTEXT_WINDOW
    );
    // Operator override still wins over synced.
    let config = raw(json!({
        "modelCapsOverrides": {"opencode": {"zen-x": {"contextWindow": 111_000}}},
    }));
    let (_, view) = caps_view(&catalog, &config, "opencode", &synced);
    assert_eq!(view["caps"]["zen-x"]["contextWindow"], 111_000);
    // Meta: vision/audio turn on, context fill-only,
    // no default when nothing declares a window.
    let view = meta_view(&catalog, &raw(json!({})), &synced);
    assert_eq!(view["meta"]["oc|zen-x"]["vision"], true);
    assert_eq!(view["meta"]["oc|zen-x"]["audioInput"], true);
    assert_eq!(view["meta"]["oc|zen-x"]["contextWindow"], 333_000);
    assert_eq!(view["meta"]["oc|own-x"]["contextWindow"], 262_144);
    assert_eq!(view["meta"]["kc|kilo-x"]["vision"], false);
    assert_eq!(view["meta"]["kc|kilo-x"]["contextWindow"], 0);
    // No cache: defaults unchanged.
    let empty = SyncedPricing::empty();
    let (_, view) = caps_view(&catalog, &raw(json!({})), "opencode", &empty);
    assert_eq!(view["caps"]["zen-x"]["vision"], false);
    assert_eq!(
        view["caps"]["zen-x"]["contextWindow"],
        DEFAULT_CONTEXT_WINDOW
    );
    let view = meta_view(&catalog, &raw(json!({})), &empty);
    assert_eq!(view["meta"]["oc|zen-x"]["contextWindow"], 0);
    // /v1/models helper agrees with the list overlay.
    let (caps, context, output) = model_capabilities_value(&catalog[0], &synced);
    assert_eq!(caps["vision"], true);
    assert_eq!(caps["audioInput"], true);
    assert_eq!(context, 333_000);
    assert_eq!(output, 22_222);
}

#[test]
fn route_check_verdicts() {
    let catalog = catalog();
    let combos = [combo("fast", &["kc/kilo-auto/free"]), combo("empty", &[])];
    let config = raw(json!({
        "modelAliases": { "bp": "\"oc/iceman-free\"" },
    }));
    let check = |id: &str| route_check_view(&catalog, &combos, &config, id);
    assert_eq!(check("").0, 400);
    assert_eq!(
        check("oc/iceman-free").1,
        json!({ "routable": true, "provider": "opencode" })
    );
    assert_eq!(
        check("iceman-free").1,
        json!({ "routable": true, "provider": "opencode" })
    );
    assert_eq!(
        check("bp").1,
        json!({ "routable": true, "provider": "opencode" })
    );
    assert_eq!(
        check("combo/fast").1,
        json!({ "routable": true, "provider": "kilocode" })
    );
    assert_eq!(
        check("fast").1,
        json!({ "routable": true, "provider": "kilocode" })
    );
    assert_eq!(
        check("claude/sonnet").1,
        json!({
            "routable": false,
            "provider": "claude",
            "reason": "no_active_connection",
        })
    );
    assert_eq!(
        check("unknown/model").1,
        json!({ "routable": false, "provider": "unknown", "reason": "unresolved" })
    );
    assert_eq!(
        check("oc/no-such-model").1,
        json!({ "routable": false, "provider": "opencode", "reason": "unresolved" })
    );
    assert_eq!(
        check("empty").1,
        json!({ "routable": false, "reason": "unresolved" })
    );
}

#[test]
fn meta_keys_both_spellings() {
    let view = meta_view(&catalog(), &raw(json!({})), &SyncedPricing::empty());
    let meta = view["meta"].as_object().expect("meta");
    assert!(meta.contains_key("opencode|iceman-free"));
    assert!(meta.contains_key("oc|iceman-free"));
    assert!(meta.contains_key("kilocode|kilo-auto/free"));
    assert!(meta.contains_key("kc|kilo-auto/free"));
    assert_eq!(meta["oc|iceman-free"]["provider"], "opencode");
    assert_eq!(meta["oc|iceman-free"]["samples"], 0);
    assert_eq!(meta["kc|kilo-auto/free"]["vision"], true);
}

#[test]
fn console_tail_seeded_and_missing_file() {
    let dir = std::env::temp_dir().join(format!("9router-rs-console-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("9router-rs.log");
    std::fs::write(
        &path,
        "2026-12-22T13:57:23.123Z  INFO router: listening\n\
         2026-12-22T13:57:24.123Z  WARN router: slow upstream\n\
         plain line\n",
    )
    .expect("seed log");
    let view = console_logs_view(&path, 200, 0);
    assert_eq!(view["success"], true);
    let logs = view["logs"].as_array().expect("logs");
    assert_eq!(logs.len(), 3);
    assert_eq!(logs[0]["level"], "info");
    assert_eq!(logs[0]["time"], "2026-12-22T13:57:23.123Z");
    assert_eq!(logs[0]["line"], "router: listening");
    assert_eq!(logs[1]["level"], "warn");
    assert_eq!(logs[2]["level"], "info");
    assert_eq!(logs[2]["line"], "plain line");

    let missing = console_logs_view(&dir.join("absent.log"), 200, 0);
    assert_eq!(missing, json!({ "success": true, "logs": [] }));
    assert_eq!(
        console_level_view(" WARN "),
        json!({ "success": true, "level": "warn" })
    );
    assert_eq!(console_level_view("bogus")["level"], "info");
    assert!(console_stream_init_frame(&[]).is_none());
    let frame = console_stream_init_frame(logs).expect("init frame");
    assert!(frame.starts_with("data: {"));
    assert!(frame.contains("\"type\":\"init\""));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn breakers_empty_and_active_cooldown() {
    let catalog = catalog();
    assert_eq!(
        model_breakers_view(&[], &catalog, 1_000),
        json!({ "models": [] })
    );
    let view = model_breakers_view(
        &[
            ("iceman-free".to_string(), 61_000),
            ("kilo-auto/free".to_string(), 500),
        ],
        &catalog,
        1_000,
    );
    let models = view["models"].as_array().expect("models");
    assert_eq!(models.len(), 1, "expired cooldown filtered");
    assert_eq!(models[0]["provider"], "opencode");
    assert_eq!(models[0]["model"], "iceman-free");
    assert_eq!(models[0]["state"], "cooling");
    assert_eq!(models[0]["retryAfterMs"], 60_000);
}

#[test]
fn resolver_manual_wins_override_wins_all() {
    let model = ModelDef {
        id: "mine/model-x".into(),
        source: "mine".into(),
        context_window: 128_000,
        max_tokens: 4_000,
        input: vec!["text".into()],
        ..ModelDef::default()
    };
    let raw = raw(json!({
        "providerNodes": [{"id": "openai-compatible-chat-abc", "prefix": "mine"}],
        "customModels": [{"providerAlias": "openai-compatible-chat-abc", "id": "model-x",
            "contextWindow": 500_000, "maxOutput": 64_000,
            "caps": {"vision": true, "reasoning": true, "tools": false,
                     "thinkingLevels": ["low", "max"]}}],
        "modelCapsOverrides": {"mine": {"model-x": {"contextWindow": 900_000}}}
    }));
    let resolved = super::resolve_caps(&model, &raw, &SyncedPricing::empty());
    assert_eq!(resolved.context, 900_000);
    assert_eq!(resolved.output, 64_000);
    assert!(resolved.vision() && resolved.reasoning() && !resolved.tools());
    assert_eq!(resolved.efforts, ["low", "max"]);
}

#[test]
fn contradictory_manual_snapshot_heals_to_synced_listing() {
    // Device screenshot 2027-01-01: Adaption rows rendered
    // 128k ctx · 786k out, vision missing, generic effort.
    // Root: import baked the resolved envelope (128k default
    // context, listing output, caps snapshot) as a manual
    // declaration that outranked the synced listing forever.
    let model = ModelDef {
        id: "adaptionlabs-ai/glm-5.2".into(),
        source: "adaptionlabs-ai".into(),
        context_window: 786_432,
        max_tokens: 32_768,
        reasoning: true,
        efforts: vec!["high".into(), "max".into()],
        input: vec!["text".into()],
        ..ModelDef::default()
    };
    let raw1 = raw(json!({
        "providerNodes": [{"id": "openai-compatible-chat-adaptionlabs-ai",
                           "prefix": "adaptionlabs-ai"}],
        "customModels": [{"providerAlias": "openai-compatible-chat-adaptionlabs-ai",
            "id": "glm-5.2", "contextWindow": 128_000, "maxOutput": 786_432,
            "caps": {"vision": false, "reasoning": true,
                     "thinkingLevels": ["none", "low", "medium", "high", "xhigh", "max"]}}]
    }));
    let resolved = super::resolve_caps(&model, &raw1, &SyncedPricing::empty());
    assert_eq!(resolved.context, 786_432);
    assert_eq!(resolved.output, 32_768);
    assert_eq!(resolved.efforts, ["high", "max"]);
    // A valid manual declaration still wins.
    let raw2 = raw(json!({
        "providerNodes": [{"id": "openai-compatible-chat-adaptionlabs-ai",
                           "prefix": "adaptionlabs-ai"}],
        "customModels": [{"providerAlias": "openai-compatible-chat-adaptionlabs-ai",
            "id": "glm-5.2", "contextWindow": 500_000, "maxOutput": 64_000,
            "caps": {"vision": true}}]
    }));
    let resolved = super::resolve_caps(&model, &raw2, &SyncedPricing::empty());
    assert_eq!((resolved.context, resolved.output), (500_000, 64_000));
    assert!(resolved.vision());
    // Baked equal pair (ctx=out=listing context, device
    // e12ec35 still ctx=out) heals to the listing too.
    let raw3 = raw(json!({
        "providerNodes": [{"id": "openai-compatible-chat-adaptionlabs-ai",
                           "prefix": "adaptionlabs-ai"}],
        "customModels": [{"providerAlias": "openai-compatible-chat-adaptionlabs-ai",
            "id": "glm-5.2", "contextWindow": 786_432, "maxOutput": 786_432,
            "caps": {"vision": true}}]
    }));
    let resolved = super::resolve_caps(&model, &raw3, &SyncedPricing::empty());
    assert_eq!((resolved.context, resolved.output), (786_432, 32_768));
    assert!(resolved.vision());
    // Static-cap generation: listing declares context only
    // (Adaption docs), import baked the parser's invented
    // 32,768 beside the listing context. That snapshot
    // heals — output falls back to the unknown-cap floor,
    // never the static 33k. Baked ctx=out heals likewise.
    let unknown = ModelDef {
        max_tokens: 0,
        ..model.clone()
    };
    let raw4 = raw(json!({
        "providerNodes": [{"id": "openai-compatible-chat-adaptionlabs-ai",
                           "prefix": "adaptionlabs-ai"}],
        "customModels": [{"providerAlias": "openai-compatible-chat-adaptionlabs-ai",
            "id": "glm-5.2", "contextWindow": 786_432, "maxOutput": 32_768}]
    }));
    let resolved = super::resolve_caps(&unknown, &raw4, &SyncedPricing::empty());
    assert_eq!(resolved.context, 786_432);
    // Unknown output stays unknown (0): display is ctx-only,
    // never an invented 4k floor beside a known context.
    assert_eq!(resolved.output, 0);
    let resolved = super::resolve_caps(&unknown, &raw3, &SyncedPricing::empty());
    assert_eq!(resolved.context, 786_432);
    assert_eq!(resolved.output, 0);
    // Whole-window listing (ctx=out in the catalog/cache)
    // plus baked equal manual row: output unknown, ctx-only
    // (device screenshot 1M/1M, 256k/256k, 786k/786k).
    let whole = ModelDef {
        max_tokens: 786_432,
        ..unknown.clone()
    };
    let resolved = super::resolve_caps(&whole, &raw3, &SyncedPricing::empty());
    assert_eq!((resolved.context, resolved.output), (786_432, 0));
    // Stale baked equal context never outranks listing.
    let stale = raw(json!({
        "providerNodes": [{"id": "openai-compatible-chat-adaptionlabs-ai",
                           "prefix": "adaptionlabs-ai"}],
        "customModels": [{"providerAlias": "openai-compatible-chat-adaptionlabs-ai",
            "id": "glm-5.2", "contextWindow": 128_000, "maxOutput": 128_000}]
    }));
    let resolved = super::resolve_caps(&unknown, &stale, &SyncedPricing::empty());
    assert_eq!((resolved.context, resolved.output), (786_432, 0));
    // Single-sided manual maxOutput = listing context heals.
    let single = raw(json!({
        "providerNodes": [{"id": "openai-compatible-chat-adaptionlabs-ai",
                           "prefix": "adaptionlabs-ai"}],
        "customModels": [{"providerAlias": "openai-compatible-chat-adaptionlabs-ai",
            "id": "glm-5.2", "maxOutput": 786_432}]
    }));
    let resolved = super::resolve_caps(&unknown, &single, &SyncedPricing::empty());
    assert_eq!((resolved.context, resolved.output), (786_432, 0));
    // Manual-only lane row via caps_view heals equal pair.
    let lane_raw = raw(json!({
        "customModels": [{"providerAlias": "opencode", "id": "manual-eq",
            "contextWindow": 262_144, "maxOutput": 262_144,
            "caps": {"vision": true}}]
    }));
    let (status, view) = caps_view(&[], &lane_raw, "opencode", &SyncedPricing::empty());
    assert_eq!(status, 200);
    assert_eq!(view["caps"]["manual-eq"]["contextWindow"], 262_144);
    assert_eq!(view["caps"]["manual-eq"]["maxOutput"], 0);
    assert_eq!(view["caps"]["manual-eq"]["vision"], true);
    // A 32,768 beside a listing that declares its own cap
    // is indistinguishable from an operator pin: it stands.
    let declared = ModelDef {
        max_tokens: 65_536,
        ..model
    };
    let resolved = super::resolve_caps(&declared, &raw4, &SyncedPricing::empty());
    assert_eq!((resolved.context, resolved.output), (786_432, 32_768));
}

#[test]
fn custom_node_caps_includes_manual_only_rows() {
    let manual_raw = raw(json!({
        "providerNodes": [{"id": "openai-compatible-chat-abc", "prefix": "abc"}],
        "customModels": [{"providerAlias": "openai-compatible-chat-abc",
            "id": "manual-only", "contextWindow": 262_144, "maxOutput": 32_768,
            "caps": {"vision": true, "reasoning": true}}]
    }));
    let caps = super::custom_node_caps(
        &[],
        &manual_raw,
        "openai-compatible-chat-abc",
        "abc",
        &SyncedPricing::empty(),
    );
    let entry = &caps["manual-only"];
    assert_eq!(entry["contextWindow"], 262_144);
    assert_eq!(entry["maxOutput"], 32_768);
    assert_eq!(entry["vision"], true);
    // Manual-only baked equal pair heals output to unknown,
    // context stands (ctx-only chip, never 262k · 262k).
    let equal_raw = raw(json!({
        "providerNodes": [{"id": "openai-compatible-chat-abc", "prefix": "abc"}],
        "customModels": [{"providerAlias": "openai-compatible-chat-abc",
            "id": "manual-only", "contextWindow": 262_144, "maxOutput": 262_144}]
    }));
    let caps = super::custom_node_caps(
        &[],
        &equal_raw,
        "openai-compatible-chat-abc",
        "abc",
        &SyncedPricing::empty(),
    );
    assert_eq!(caps["manual-only"]["contextWindow"], 262_144);
    assert_eq!(caps["manual-only"]["maxOutput"], 0);
    assert_eq!(entry["reasoning"], true);
    assert!(caps.contains_key("abc/manual-only"));
}

#[test]
fn custom_whole_window_guard_all_caps_surfaces() {
    // Baked ctx=out catalog row: every caps surface reads
    // ctx-only, never ctx=out (detected/model/combo/caps).
    let whole = ModelDef {
        id: "mine/model-x".into(),
        source: "mine".into(),
        context_window: 262_144,
        max_tokens: 262_144,
        ..ModelDef::default()
    };
    let synced = SyncedPricing::empty();
    let detected = detected_caps_value(Some(&whole), &synced);
    assert_eq!(detected["contextWindow"], 262_144);
    assert!(detected.get("maxOutput").is_none(), "{detected}");
    let (_, context, output) = model_capabilities_value(&whole, &synced);
    assert_eq!((context, output), (262_144, 0));
    let entry = caps_entry_for(&whole, &synced);
    assert_eq!(entry["contextWindow"], 262_144);
    assert_eq!(entry["maxOutput"], 0);
    let combo = combo("c1", &["mine/model-x"]);
    let (_, context, output) = combo_capabilities_value(
        std::slice::from_ref(&whole),
        std::slice::from_ref(&combo),
        &combo,
        &synced,
    )
    .expect("combo caps");
    assert_eq!((context, output), (262_144, 0));
    // Output-only row: context unknown, not invented equal.
    let out_only = ModelDef {
        context_window: 0,
        ..whole.clone()
    };
    let (_, context, output) = model_capabilities_value(&out_only, &synced);
    assert_eq!((context, output), (0, 262_144));
    let entry = caps_entry_for(&out_only, &synced);
    assert_eq!(entry["contextWindow"], 0);
    assert_eq!(entry["maxOutput"], 262_144);
    // Baked ctx=out override cannot reinstate equality;
    // a real pin below the window still wins.
    let raw_eq = raw(json!({
        "providerNodes": [{"id": "node-1", "prefix": "mine"}],
        "modelCapsOverrides": {"mine": {"model-x":
            {"contextWindow": 262_144, "maxOutput": 262_144}}}
    }));
    let resolved = super::resolve_caps(&whole, &raw_eq, &synced);
    assert_eq!((resolved.context, resolved.output), (262_144, 0));
    let raw_pin = raw(json!({
        "providerNodes": [{"id": "node-1", "prefix": "mine"}],
        "modelCapsOverrides": {"mine": {"model-x":
            {"contextWindow": 262_144, "maxOutput": 32_768}}}
    }));
    let resolved = super::resolve_caps(&whole, &raw_pin, &synced);
    assert_eq!((resolved.context, resolved.output), (262_144, 32_768));
}
