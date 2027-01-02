use serde_json::{Map, Value, json};

use super::*;

fn raw(text: &str) -> Map<String, Value> {
    serde_json::from_str(text).expect("raw map")
}

#[test]
fn connection_toggle_reorder_and_gaps() {
    let base = raw("{}");
    let out = connection_update(&base, "kilocode", r#"{"isActive":false}"#);
    assert_eq!(
        out.body,
        json!({ "status": "ok", "id": "kilocode", "isActive": false })
    );
    let state = out.raw.expect("persisted");
    assert_eq!(connection_flags(&state, "kilocode"), (false, 2));
    // Device probe 2026-12-22: the UI toggles numeric
    // 1/0 (list emits isActive as 1/0); 0 must land.
    let off = connection_update(&base, "kilocode", r#"{"isActive":0}"#);
    assert_eq!(
        off.body,
        json!({ "status": "ok", "id": "kilocode", "isActive": false })
    );
    let off_state = off.raw.expect("persisted");
    assert_eq!(connection_flags(&off_state, "kilocode"), (false, 2));
    let on = connection_update(&off_state, "kilocode", r#"{"isActive":1}"#);
    assert_eq!(on.body["isActive"], json!(true));
    assert_eq!(
        connection_flags(&on.raw.expect("persisted"), "kilocode"),
        (true, 2)
    );
    // String spellings + media flags, same falsy class.
    let media = connection_update(
        &base,
        "opencode",
        r#"{"isActive":"0","mediaEnabled":0,"isMediaActive":"false"}"#,
    );
    assert_eq!(media.body["isActive"], json!(false));
    assert_eq!(media.body["mediaEnabled"], json!(false));
    let media_state = media.raw.expect("persisted");
    assert!(!connection_flags(&media_state, "opencode").0);
    assert!(!connection_media_active(&media_state, "opencode"));
    let renamed = connection_update(
        &state,
        "opencode",
        r#"{"name":"Zen","priority":5,"note":" hi "}"#,
    );
    assert_eq!(renamed.body["mediaEnabled"], json!(true));
    let state = renamed.raw.expect("persisted");
    assert_eq!(connection_flags(&state, "opencode"), (true, 5));
    assert_eq!(connection_update(&base, "openai", "{}").status, 501);
    assert_eq!(
        connection_update(&base, "opencode", r#"{"apiKey":"x"}"#).status,
        400
    );
    assert_eq!(
        connection_update(&base, "opencode", r#"{"proxyPoolId":"p1"}"#).body["error"]["message"],
        json!("Proxy pool not found")
    );
    let reordered = connection_reorder(&base, "kilocode", r#"{"direction":"up"}"#);
    assert_eq!(
        reordered.body["connections"],
        json!(["kilocode", "opencode"])
    );
    let state = reordered.raw.expect("persisted");
    assert_eq!(connection_flags(&state, "kilocode").1, 1);
    assert_eq!(
        connection_reorder(&base, "opencode", r#"{"direction":"sideways"}"#).status,
        400
    );
}

#[test]
fn node_validate_guards_and_availability() {
    let verdict = |body: &str| match node_validate(body) {
        NodeValidate::Done(outcome) => outcome.body,
        NodeValidate::Probe { .. } => json!({ "probe": true }),
    };
    assert_eq!(
        verdict("{}")["error"],
        json!("Base URL and API key required")
    );
    assert_eq!(
        verdict(r#"{"baseUrl":"ftp://x","apiKey":"k"}"#)["error"],
        json!("Invalid URL format")
    );
    for url in [
        "http://169.254.169.254/latest",
        "http://127.0.0.1:11434/v1",
        "http://10.0.0.5/v1",
        "https://metadata.google.internal/",
        "http://[::ffff:127.0.0.1]/v1",
        "http://localhost:8080/v1",
    ] {
        let body = format!(r#"{{"baseUrl":"{url}","apiKey":"k"}}"#);
        assert_eq!(verdict(&body)["error"], json!("URL not allowed"), "{url}");
    }
    assert_eq!(
        verdict(r#"{"baseUrl":"https://api.example.com/v1","apiKey":"k"}"#),
        json!({ "probe": true })
    );
    assert_eq!(node_validate_verdict(200, ""), json!({ "valid": true }));
    assert_eq!(
        node_validate_verdict(401, "")["error"],
        json!("API key unauthorized")
    );
    // OVHcloud fresh-key 403 (device): the upstream
    // message names the remedy (generate a new key /
    // authorize URL); a bare "unauthorized" hides it.
    let ovh_403 = r#"{"message":"Forbidden: authentication failed.  Please generate a new one at https://kepler.ai.cloud.ovh.net/v1/oauth/ovh/authorize?iam_action=publicCloudProject:ai:endpoints/call"}"#;
    let verdict = node_validate_verdict(403, ovh_403);
    assert_eq!(verdict["valid"], json!(false));
    let error = verdict["error"].as_str().expect("error");
    assert!(error.contains("authentication failed"), "{error}");
    assert!(error.contains("generate a new one"), "{error}");
    // OpenAI-shaped error envelope surfaces too.
    let verdict =
        node_validate_verdict(401, r#"{"error":{"message":"Incorrect API key provided"}}"#);
    assert!(
        verdict["error"]
            .as_str()
            .expect("error")
            .contains("Incorrect API key"),
        "{verdict}"
    );
    let availability = node_availability(r#"{"prefix":"oc","urlSuffix":"my-node"}"#);
    assert_eq!(availability.body["prefix"]["status"], json!("taken"));
    assert_eq!(
        availability.body["urlSuffix"]["providerId"],
        json!("openai-compatible-chat-my-node")
    );
    let empty = node_availability("{}");
    assert_eq!(empty.body["prefix"]["status"], json!("automatic"));
    assert_eq!(empty.body["urlSuffix"]["status"], json!("random"));
}

#[test]
fn overrides_validation_and_clear() {
    let base = raw("{}");
    let out = overrides_put(&base, "kc", r#"{"headers":{"x-custom":"1","X-Other":"2"}}"#);
    assert_eq!(out.body["provider"], json!("kilocode"));
    assert_eq!(out.body["headers"]["X-Custom"], json!("1"));
    let state = out.raw.expect("persisted");
    let view = overrides_get(&state, "kilocode");
    assert_eq!(view.body["headers"]["X-Other"], json!("2"));
    assert_eq!(view.body["blockedHeaders"][0], json!("authorization"));
    for (body, needle) in [
        (
            r#"{"headers":{"authorization":"Bearer x"}}"#,
            "cannot be overridden",
        ),
        (r#"{"headers":{"bad name":"x"}}"#, "invalid header name"),
        (
            r#"{"headers":{"X-A":"1","x-a":"2"}}"#,
            "conflicting case-variant",
        ),
    ] {
        let out = overrides_put(&base, "kilocode", body);
        assert_eq!(out.status, 400, "{body}");
        assert!(
            out.body["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains(needle)),
            "{body}"
        );
    }
    let many = (0..21)
        .map(|i| format!(r#""X-{i}":"v""#))
        .collect::<Vec<_>>()
        .join(",");
    assert_eq!(
        overrides_put(&base, "kilocode", &format!(r#"{{"headers":{{{many}}}}}"#)).status,
        400
    );
    let cleared = overrides_put(&state, "kilocode", r#"{"headers":{}}"#);
    assert!(
        cleared
            .raw
            .expect("persisted")
            .get("providerOverrides")
            .is_none()
    );
}

#[test]
fn caps_sparse_normalize_and_round_trip() {
    let base = raw("{}");
    let out = caps_put(
        &base,
        "oc",
        "big-pickle",
        r#"{"capsOverride":{"vision":true,"contextWindow":"262144","maxOutput":0,"bogus":1,"tools":"yes"}}"#,
        &detected_caps(None),
    );
    assert_eq!(
        out.body["capsOverride"],
        json!({ "vision": true, "contextWindow": 262_144 })
    );
    let state = out.raw.expect("persisted");
    let view = caps_get(&state, "opencode", "big-pickle", &detected_caps(None));
    assert_eq!(view.body["capsOverride"]["vision"], json!(true));
    assert_eq!(view.body["maxTokens"], json!(10_000_000));
    assert_eq!(view.body["detected"]["contextWindow"], json!(128_000));
    let cleared = caps_put(
        &state,
        "opencode",
        "big-pickle",
        r#"{"capsOverride":{}}"#,
        &detected_caps(None),
    );
    assert!(
        cleared
            .raw
            .expect("persisted")
            .get("modelCapsOverrides")
            .is_none()
    );
}

#[test]
fn notifications_lifecycle() {
    let base = raw("{}");
    assert_eq!(
        notifications_view(&base, false),
        json!({ "events": [], "unread": 0 })
    );
    let created = notifications_action(
        &base,
        r#"{"action":"event","kind":"job","subject":"sync","title":"Done"}"#,
        1_700_000_000_000,
    );
    assert_eq!(created.body, json!({ "ok": true, "id": 1 }));
    let state = created.raw.expect("persisted");
    // Dedupe while unread.
    let again = notifications_action(
        &state,
        r#"{"action":"event","kind":"job","subject":"sync","title":"Done again"}"#,
        1_700_000_001_000,
    );
    assert_eq!(again.body["id"], json!(1));
    assert!(again.raw.is_none());
    let view = notifications_view(&state, true);
    assert_eq!(view["unread"], json!(1));
    assert_eq!(view["events"][0]["detail"], Value::Null);
    assert_eq!(
        notifications_action(&state, r#"{"action":"read","id":99}"#, 0).status,
        404
    );
    let cleared = notifications_action(
        &state,
        r#"{"action":"clear-subject","kind":"job","subject":"sync"}"#,
        0,
    );
    assert_eq!(cleared.body["cleared"], json!(1));
    let state = cleared.raw.expect("persisted");
    assert_eq!(notifications_view(&state, false)["unread"], json!(0));
    assert_eq!(
        notifications_action(&state, r#"{"action":"bogus"}"#, 0).body["error"],
        json!("Unknown action")
    );
}

#[test]
fn model_test_and_combo_validation() {
    assert_eq!(
        model_test_validate(r#"{"model":"oc/big-pickle"}"#).expect("model"),
        "oc/big-pickle"
    );
    let media = model_test_validate(r#"{"model":"x","kind":"image"}"#).expect_err("media gap");
    assert_eq!(media.status, 200);
    assert_eq!(media.body["ok"], json!(false));
    assert_eq!(
        model_test_validate(r#"{"model":"x","kind":"bogus"}"#)
            .expect_err("unknown kind")
            .status,
        400
    );
    assert_eq!(strip_lane_prefix("kc/kilo-auto/free"), "kilo-auto/free");
    let base = raw(r#"{"combos":[{"name":"fast","models":["big-pickle"]}]}"#);
    assert_eq!(
        combo_test_models(&base, "fast", "").expect("persisted"),
        vec!["big-pickle".to_string()]
    );
    assert_eq!(
        combo_test_models(&base, "draft", r#"{"models":["a"," b "]}"#).expect("draft"),
        vec!["a".to_string(), "b".to_string()]
    );
    assert_eq!(
        combo_test_models(&base, "nope", "")
            .expect_err("404")
            .status,
        404
    );
}

#[test]
fn sync_lanes_and_deprecation_clear() {
    assert_eq!(sync_lanes(""), Some(vec!["opencode", "kilocode"]));
    assert_eq!(sync_lanes("kc"), Some(vec!["kilocode"]));
    assert_eq!(sync_lanes("openai"), None);
    let base = raw(
        r#"{"modelDeprecations":{"opencode/big-pickle":{"provider":"opencode","model":"big-pickle"},"kilocode/x":{"provider":"kilocode","model":"x"}}}"#,
    );
    let (next, revived) = clear_live_deprecations(&base, "opencode", &["big-pickle".to_string()]);
    assert_eq!(revived, 1);
    let next = next.expect("changed");
    assert!(
        next["modelDeprecations"]
            .get("opencode/big-pickle")
            .is_none()
    );
    assert!(next["modelDeprecations"].get("kilocode/x").is_some());
}

#[test]
fn currency_validate_and_apply() {
    assert!(currency_refresh_validate(r#"{"code":"idr","codes":["IDR","usd","IDR"]}"#).is_ok());
    assert_eq!(
        currency_refresh_validate(r#"{"code":"ID","codes":["IDR"]}"#)
            .expect_err("bad code")
            .status,
        400
    );
    let base = raw(r#"{"displayCurrency":{"code":"IDR","rates":{"VND":25000},"showBoth":true}}"#);
    let fetched: Map<String, Value> = serde_json::from_str(r#"{"IDR":16400}"#).expect("fetched");
    let out = currency_refresh_apply(
        &base,
        "IDR",
        &["IDR".to_string(), "VND".to_string()],
        None,
        &fetched,
        CURRENCY_SOURCES[0],
        1_700_000_000_000,
    );
    assert_eq!(out.body["ratesStored"], json!(1));
    assert_eq!(out.body["ratesMissing"], json!(["VND"]));
    assert_eq!(out.body["displayCurrency"]["rates"]["VND"], json!(25000.0));
    assert_eq!(out.body["displayCurrency"]["showBoth"], json!(true));
}

#[test]
fn export_strips_secrets_import_ignores_key_sections() {
    let base = raw(
        r#"{"theme":"dark","kiloApiKey":"synthetic-secret","combos":[{"name":"fast","models":["big-pickle"]}],"connectionState":{"opencode":{"isActive":false}}}"#,
    );
    let exported = database_export(&base);
    assert!(!exported.to_string().contains("synthetic-secret"));
    assert_eq!(exported["settings"]["theme"], json!("dark"));
    assert_eq!(exported["combos"][0]["name"], json!("fast"));
    let imported = database_import(
        &raw("{}"),
        r#"{"settings":{"theme":"light","kiloApiKey":"imported-secret"},"apiKeys":[{"key":"k"}],"proxyPools":[{"id":"p"}],"combos":[{"name":"slow","models":["x"]}]}"#,
        false,
    );
    assert_eq!(imported.body["ignored"], json!(["apiKeys", "proxyPools"]));
    let state = imported.raw.expect("persisted");
    assert_eq!(state["theme"], json!("light"));
    assert!(state.get("kiloApiKey").is_none());
    assert!(!imported.body.to_string().contains("imported-secret"));
    let dry = database_import(&base, r#"{"settings":{"theme":"light"}}"#, true);
    assert_eq!(dry.body["dryRun"], json!(true));
    assert!(dry.raw.is_none());
    assert_eq!(database_import(&base, "not json", false).status, 400);
    // Folded variants strip/ignore like canonical.
    let folded = raw(r#"{"theme":"dark","KiloApiKey":"folded-secret","Password":"folded-hash"}"#);
    assert!(!database_export(&folded).to_string().contains("folded-"));
    let imported = database_import(
        &raw("{}"),
        r#"{"settings":{"theme":"light","KiloApiKey":"folded-import","RequireLogin":true},"ApiKeys":[{"key":"k"}]}"#,
        false,
    );
    assert_eq!(imported.body["ignored"], json!(["apiKeys"]));
    let state = imported.raw.expect("persisted");
    assert!(state.get("KiloApiKey").is_none());
    assert!(state.get("RequireLogin").is_none());
}

#[test]
fn mitm_and_override_secret_plants_strip_everywhere() {
    // Pre-existing mitmSudoEncrypted + token plants +
    // x-api-key override: settings/export strip, import
    // plant drops, override read/persist strip.
    let base = raw(
        r#"{"theme":"dark","mitmSudoEncrypted":"synthetic-mitm","authToken":"synthetic-auth","nested":{"apiKey":"synthetic-nested","keep":1},"providerOverrides":{"kilocode":{"headers":{"x-api-key":"synthetic-override","X-Custom":"1"}}}}"#,
    );
    let exported = database_export(&base).to_string();
    for marker in [
        "synthetic-mitm",
        "synthetic-auth",
        "synthetic-nested",
        "synthetic-override",
    ] {
        assert!(!exported.contains(marker), "{marker} in {exported}");
    }
    assert!(exported.contains("X-Custom"));
    let headers = override_headers(&base, "kilocode");
    assert!(!headers.contains_key("x-api-key"));
    assert_eq!(headers["X-Custom"], json!("1"));
    let mut persisted = base.clone();
    strip_blocked_overrides(&mut persisted);
    assert!(
        !Value::Object(persisted)
            .to_string()
            .contains("synthetic-override")
    );
    let imported = database_import(
        &raw("{}"),
        r#"{"settings":{"theme":"light","mitmSudoEncrypted":"planted-mitm","accessToken":"planted-access","nested":{"refreshToken":"planted-refresh","keep":2}},"providerOverrides":{"kilocode":{"headers":{"x-api-key":"planted-override"}}}}"#,
        false,
    );
    // Blocked override header in an import refuses named.
    assert_eq!(imported.status, 400);
    let imported = database_import(
        &raw("{}"),
        r#"{"settings":{"theme":"light","mitmSudoEncrypted":"planted-mitm","accessToken":"planted-access","nested":{"refreshToken":"planted-refresh","keep":2}}}"#,
        false,
    );
    assert_eq!(imported.status, 200);
    let state = imported.raw.expect("persisted");
    let text = serde_json::Value::Object(state).to_string();
    for marker in ["planted-mitm", "planted-access", "planted-refresh"] {
        assert!(!text.contains(marker), "{marker} in {text}");
    }
    assert!(text.contains("\"keep\":2"));
}

#[test]
fn logo_multipart_and_version() {
    let body = b"--abc\r\nContent-Disposition: form-data; name=\"file\"; filename=\"logo.png\"\r\nContent-Type: image/png\r\n\r\nPNGDATA\r\n--abc--\r\n";
    let upload = parse_logo_multipart("multipart/form-data; boundary=abc", body)
        .unwrap_or_else(|_| panic!("upload parses"));
    assert_eq!(upload.ext, ".png");
    assert_eq!(upload.bytes, b"PNGDATA");
    assert!(parse_logo_multipart("multipart/form-data; boundary=abc", b"--abc--\r\n").is_err());
    assert!(version_is_newer("v0.2.0", "0.1.0"));
    assert!(!version_is_newer("0.1.0", "0.1.0"));
    let view = version_check_view("0.1.0", None, "", "offline", "linux", "x86_64", 0);
    assert_eq!(view["hasUpdate"], json!(false));
    assert_eq!(view["arch"], json!("amd64"));
    assert_eq!(view["note"], json!("offline"));
}
