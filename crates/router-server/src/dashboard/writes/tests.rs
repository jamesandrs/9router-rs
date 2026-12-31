use serde_json::{Map, Value, json};

use super::combos::{combo_create, combo_delete, combo_smart, combo_update};
use super::models::{
    alias_write, auto_disable_write, custom_model_write, disabled_write, health_write,
};
use super::settings::settings_write;
use super::system::{
    cache_delete, cache_entry_delete, console_level_write, playground_body, restart_validate,
};

fn raw(text: &str) -> Map<String, Value> {
    serde_json::from_str(text).expect("raw map")
}

#[test]
fn settings_merge_and_guards() {
    let base = raw(r#"{"theme":"dark","kiloApiKey":"synthetic"}"#);
    let out = settings_write(&base, r#"{"theme":"light","defaultRpm":60}"#);
    assert_eq!(out.status, 200);
    let next = out.raw.expect("persisted");
    assert_eq!(next["theme"], json!("light"));
    assert_eq!(next["kiloApiKey"], json!("synthetic"));
    assert_eq!(settings_write(&base, r#"{"password":"x"}"#).status, 400);
    assert_eq!(
        settings_write(&base, r#"{"defaultRpm":"fast"}"#).body["error"]["message"],
        json!("setting defaultRpm must be a number")
    );
    // RTK intensity deprecated (R6): write tolerated,
    // level heals to `full`, toggle sticks.
    let toggle = settings_write(&base, r#"{"rtkEnabled":true,"rtkIntensity":"aggressive"}"#);
    assert_eq!(
        toggle.raw.expect("persisted")["plugins"]["rtk"],
        json!({ "enabled": true, "level": "full" })
    );
    // R7 heal: legacy RTK fields map/drop on write,
    // sparse enable map + stats marker persist.
    let legacy = raw(
        r#"{"rtkMode":"advance","rtkMaxLines":50,"rtkFilters":{"git-status":false,"bogus":false},"rtkCategories":{"docker":false}}"#,
    );
    let out = settings_write(
        &legacy,
        r#"{"rtkFilterEnabled":{"cargo":false,"unknown-x":false}}"#,
    );
    let next = out.raw.expect("persisted");
    assert_eq!(
        next["rtkFilterEnabled"],
        json!({"cargo": false, "docker": false, "git": false, "kubectl": false, "aws": false, "oc": false})
    );
    assert_eq!(next["rtkStatsMarker"]["version"], json!(2));
    assert_eq!(next["rtkStatsMarker"]["estimator"], json!("bytes/4"));
    for key in ["rtkMode", "rtkMaxLines", "rtkFilters", "rtkCategories"] {
        assert!(next.get(key).is_none(), "{key}");
    }
    // Written fields drop their stale flat twins (else
    // persist's canonical-wins expansion shadows the new
    // nested value); untouched fields keep theirs.
    let stale =
        raw(r#"{"cavemanEnabled":true,"CavemanLevel":"wenyan-ultra","ponytailLevel":"lite"}"#);
    let out = settings_write(&stale, r#"{"cavemanLevel":"full"}"#);
    let next = out.raw.expect("persisted");
    assert_eq!(next["plugins"]["caveman"]["level"], json!("full"));
    assert!(next.get("CavemanLevel").is_none());
    assert_eq!(next["cavemanEnabled"], json!(true));
    assert_eq!(next["ponytailLevel"], json!("lite"));
}

#[test]
fn combo_crud_and_smart() {
    let base = raw("{}");
    let created = combo_create(
        &base,
        r#"{"name":"fast","models":["big-pickle","kilo-auto/free"],"strategy":"round-robin"}"#,
    );
    assert_eq!(created.body, json!({ "status": "ok", "id": "fast" }));
    let state = created.raw.expect("persisted");
    assert_eq!(
        state["comboStrategies"]["fast"]["strategy"],
        json!("round-robin")
    );
    let updated = combo_update(&state, "fast", r#"{"models":["big-pickle"]}"#);
    let state = updated.raw.expect("persisted");
    assert_eq!(state["combos"][0]["models"], json!(["big-pickle"]));
    let preview = combo_smart(
        &state,
        "fast",
        r#"{"matchRules":[{"pattern":"*free*"}]}"#,
        &["big-pickle".to_string(), "kilo-auto/free".to_string()],
        false,
    );
    assert_eq!(preview.body["added"], json!(["kilo-auto/free"]));
    let deleted = combo_delete(&state, "fast");
    assert_eq!(deleted.raw.expect("persisted")["combos"], json!([]));
    assert_eq!(combo_update(&state, "nope", "{}").status, 404);
}

#[test]
fn models_writes_round_trip() {
    let base = raw("{}");
    let custom = custom_model_write(
        &base,
        r#"{"providerAlias":"oc","id":"my-model","value":{"providerAlias":"oc","id":"my-model","name":"Mine"}}"#,
    );
    assert_eq!(custom.body["key"], json!("oc|my-model|llm"));
    let state = custom.raw.expect("persisted");
    let disabled = disabled_write(&state, "oc", r#"["a","b"]"#);
    let state = disabled.raw.expect("persisted");
    assert_eq!(state["disabledModels"]["oc"], json!(["a", "b"]));
    let auto = auto_disable_write(
        &state,
        r#"{"provider":"oc","models":["b","c"],"dryRun":false}"#,
    );
    assert_eq!(auto.body["disabled"], json!(["c"]));
    let alias = alias_write(&state, r#"{"model":"oc/big-pickle","alias":"bp"}"#);
    let state = alias.raw.expect("persisted");
    assert_eq!(state["modelAliases"]["bp"], json!("\"oc/big-pickle\""));
    let health = health_write(&state, r#"{"enabled":true,"threshold":500}"#);
    assert_eq!(health.body["config"]["threshold"], json!(100));
}

#[test]
fn misc_validation() {
    assert_eq!(cache_delete(None, None, Some("0")).status, 400);
    assert_eq!(cache_entry_delete(None, None).status, 400);
    assert_eq!(
        console_level_write(r#"{"level":"DEBUG"}"#).body["level"],
        json!("debug")
    );
    assert!(restart_validate(Some("application/json"), r#"{"confirm":"restart"}"#).is_none());
    assert_eq!(
        restart_validate(Some("text/plain"), "{}")
            .expect("415")
            .status,
        415
    );
    let chat = playground_body(
        r#"{"model":"big-pickle","messages":[{"role":"user","content":"hi"}],"maxTokens":8,"stream":true}"#,
    )
    .expect("chat body");
    assert_eq!(chat["max_tokens"], json!(8));
}

#[test]
fn settings_folded_secret_keys_cannot_bypass_guards() {
    let base = raw("{}");
    // Protected / auth / unsupported secrets, any case
    // the loader folds, refuse or drop like canonical.
    assert_eq!(settings_write(&base, r#"{"Password":"x"}"#).status, 400);
    assert_eq!(settings_write(&base, r#"{"TOKENVERSION":9}"#).status, 400);
    assert_eq!(
        settings_write(&base, r#"{"WebhookSecret":"s"}"#).status,
        501
    );
    assert_eq!(
        settings_write(&base, r#"{"OidcClientSecret":"s"}"#).status,
        501
    );
    let out = settings_write(
        &base,
        r#"{"RequireLogin":true,"NewPassword":"x","CurrentPassword":"y","theme":"dark"}"#,
    );
    let next = out.raw.expect("persisted");
    assert_eq!(next["theme"], json!("dark"));
    for key in [
        "RequireLogin",
        "requireLogin",
        "NewPassword",
        "CurrentPassword",
    ] {
        assert!(next.get(key).is_none(), "{key} stored");
    }
    // Legitimate slots canonicalize (nested too), so
    // seal/view see one shape and nothing echoes by
    // variant spelling.
    let out = settings_write(
        &base,
        r#"{"KiloApiKey":"synthetic-kilo","LocalUpstreams":[{"Name":"lab","BaseUrl":"http://127.0.0.1:9","ApiKey":"synthetic-local"}]}"#,
    );
    assert_eq!(out.status, 200);
    let next = out.raw.expect("persisted");
    assert_eq!(next["kiloApiKey"], json!("synthetic-kilo"));
    assert!(next.get("KiloApiKey").is_none());
    assert_eq!(
        next["localUpstreams"][0]["apiKey"],
        json!("synthetic-local")
    );
    assert_eq!(next["localUpstreams"][0]["name"], json!("lab"));
    assert!(next.get("LocalUpstreams").is_none());
    // Blank folded oidc is the routine no-op drop.
    let out = settings_write(&base, r#"{"OIDCCLIENTSECRET":"  "}"#);
    assert_eq!(out.status, 200);
    assert!(
        out.raw
            .expect("persisted")
            .get("oidcClientSecret")
            .is_none()
    );
}
