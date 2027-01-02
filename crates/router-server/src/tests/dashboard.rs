//! Dashboard read/write/enforcement tests (moved from inline `mod tests`).

use crate::tests::support::call;
use crate::*;

async fn reads_get(config: &Config, uri: &str) -> (StatusCode, Value) {
    let (status, text) = call(config, "GET", uri, None).await;
    (status, serde_json::from_str(&text).expect("json body"))
}

async fn reads_settings_connections(config: &Config) {
    let (status, view) = reads_get(config, "/api/settings").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["custom"], json!(1));
    assert_eq!(view["rtkEnabled"], json!(true));
    assert_eq!(view["rtkIntensity"], json!("standard")); // level ultra healed (R6)
    assert_eq!(view["hasPassword"], json!(false));
    assert!(view.get("kiloApiKey").is_none());
    assert!(view.get("localUpstreams").is_none());
    assert!(!view.to_string().contains("secret"));

    let (status, view) = reads_get(config, "/api/connections").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view.as_array().map(Vec::len), Some(2));
    assert_eq!(view[0]["provider"], json!("opencode"));
    assert!(
        view[0]["providerSpecificData"]["enabledModels"]
            .as_array()
            .is_some_and(|models| !models.is_empty())
    );
    assert!(!view.to_string().contains("secret"));

    let (status, view) = reads_get(config, "/api/providers/catalog").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["sections"][0]["key"], json!("free")); // Free/API/OAuth order
    assert_eq!(view["sections"][2]["key"], json!("oauth"));
    // kiro+antigravity+qoder+minimax-code+minimax-code-global
    // +workbuddy+codebuddy-cn+codebuddy-intl+copilot
    assert_eq!(view["sections"][2]["count"], json!(9));

    let (status, view) = reads_get(config, "/api/providers/client?pageSize=1&page=5").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["pagination"]["page"], json!(2));
    assert_eq!(view["totals"]["eligibleConnections"], json!(2));
}

async fn reads_combos_tables_version(config: &Config) {
    let (status, view) = reads_get(config, "/api/combos").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view[0]["id"], json!("fast"));
    assert_eq!(view[0]["models"], json!(r#"["big-pickle"]"#));
    assert_eq!(view[0]["strategy"], json!("fallback"));

    for (uri, expected) in [
        ("/api/provider-nodes", json!({ "nodes": [] })),
        ("/api/keys", json!([])),
        (
            "/api/notifications?unread=1",
            json!({ "events": [], "unread": 0 }),
        ),
        (
            "/api/health",
            json!({ "status": "ok", "stall": { "count": 0, "maxMs": 0 } }),
        ),
    ] {
        let (status, view) = reads_get(config, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(view, expected, "{uri}");
    }

    let (status, view) = reads_get(config, "/api/version").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["currentVersion"], json!(env!("CARGO_PKG_VERSION")));
    assert_eq!(view["hasUpdate"], json!(false));
}

async fn reads_suggested_providers(config: &Config) {
    // Suggested-models validation never touches the network.
    let (status, view) = reads_get(config, "/api/providers/suggested-models").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(view["error"]["message"], json!("Missing url or type"));
    assert_eq!(view["error"]["code"], json!("bad_request"));
    let (status, view) = reads_get(
        config,
        "/api/providers/suggested-models?url=https%3A%2F%2Fexample.com%2Fmodels&type=bogus",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(view["error"]["message"], json!("Unknown filter type"));
    let (status, view) = reads_get(
        config,
        "/api/providers/suggested-models?url=https%3A%2F%2Fexample.com%2Fmodels&type=opencode-free",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view, json!({ "data": [] }));

    // /api/providers no longer leaks local upstream keys.
    let (status, view) = reads_get(config, "/api/providers").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["config"]["localUpstreams"][0]["name"], json!("lab"));
    assert!(view["config"]["localUpstreams"][0].get("apiKey").is_none());
    assert!(!view.to_string().contains("local-secret"));
}

#[tokio::test]
async fn dashboard_api_reads() {
    let dir = std::env::temp_dir().join(format!("dashboard-api-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config_text = br#"{"combos":[{"name":"fast","models":["big-pickle"]}],
        "kiloApiKey":"secret-key","custom":1,
        "localUpstreams":[{"name":"lab","baseUrl":"http://127.0.0.1:9","apiKey":"local-secret"}],
        "plugins":{"rtk":{"enabled":true,"level":"ultra"}}}"#;
    std::fs::write(dir.join("config.json"), config_text).expect("config writes");
    let (stored, invalid) = router_core::config_store::load_from_bytes(Some(config_text));
    assert!(!invalid);
    let config = Config {
        data_dir: dir.clone(),
        stored,
        ..Config::default()
    };
    reads_settings_connections(&config).await;
    reads_combos_tables_version(&config).await;
    reads_suggested_providers(&config).await;
    let _ = std::fs::remove_dir_all(&dir);
}

async fn sweep_connections(config: &Config) {
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json body");
    // Connection toggle + reorder persist and read back.
    let (status, text) = call(
        config,
        "PUT",
        "/api/connections/kilocode",
        Some(r#"{"isActive":false}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = call(
        config,
        "POST",
        "/api/connections/kilocode/reorder",
        Some(r#"{"direction":"up"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["connections"][0]["id"], json!("kilocode"));
    let (status, text) = call(config, "GET", "/api/connections", None).await;
    assert_eq!(status, StatusCode::OK);
    let rows = parse(&text);
    assert_eq!(rows[0]["id"], json!("kilocode"));
    assert_eq!(rows[0]["isActive"], json!(0));
    assert_eq!(rows[0]["priority"], json!(1));
}

async fn sweep_overrides_caps(config: &Config) {
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json body");
    // Overrides + caps round-trip; caps merge into the view.
    let (status, _) = call(
        config,
        "PUT",
        "/api/providers/kilocode/overrides",
        Some(r#"{"headers":{"X-Custom":"1"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, text) = call(config, "GET", "/api/providers/kc/overrides", None).await;
    assert_eq!(parse(&text)["headers"]["X-Custom"], json!("1"));
    let (status, text) = call(
        config,
        "PUT",
        "/api/providers/opencode/models/big-pickle/caps",
        Some(r#"{"capsOverride":{"vision":true}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["detected"]["tools"], json!(true));
    let (_, text) = call(config, "GET", "/api/models/caps?provider=opencode", None).await;
    assert_eq!(parse(&text)["caps"]["big-pickle"]["vision"], json!(true));
}

async fn sweep_notifications(config: &Config) {
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json body");
    // Notifications event -> read -> clear.
    let (status, text) = call(
        config,
        "POST",
        "/api/notifications",
        Some(r#"{"action":"event","kind":"job","subject":"sync","title":"Done"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (_, text) = call(config, "GET", "/api/notifications?unread=1", None).await;
    assert_eq!(parse(&text)["unread"], json!(1));
    let (status, _) = call(
        config,
        "POST",
        "/api/notifications",
        Some(r#"{"action":"read-all"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, text) = call(config, "GET", "/api/notifications", None).await;
    assert_eq!(parse(&text)["unread"], json!(0));
}

async fn sweep_export_import(config: &Config) {
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json body");
    // Export carries no secret; import ignores key sections.
    let (status, text) = call(config, "GET", "/api/settings/database", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!text.contains("synthetic-secret"), "{text}");
    assert_eq!(parse(&text)["settings"]["theme"], json!("dark"));
    let (status, text) = call(
        config,
        "POST",
        "/api/settings/database?dryRun=1",
        Some(r#"{"settings":{"theme":"light"},"apiKeys":[{"key":"k"}]}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["ignored"], json!(["apiKeys"]));
    let (_, text) = call(config, "GET", "/api/settings", None).await;
    assert_eq!(
        parse(&text)["theme"],
        json!("dark"),
        "dry run must not persist"
    );
}

async fn sweep_database_ops(config: &Config) {
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json body");
    // Database stats/prune-usage validation (no network).
    let (status, text) = call(config, "GET", "/api/settings/database/stats", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["reclaimableBytes"], json!(0));
    let (status, text) = call(
        config,
        "POST",
        "/api/settings/database/prune-usage?dryRun=1",
        Some(r#"{"days":30}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["wouldDelete"], json!(0));
    let (status, _) = call(config, "POST", "/api/settings/database/vacuum", Some("")).await;
    assert_eq!(status, StatusCode::OK);
}

async fn sweep_logo(config: &Config) {
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json body");
    // Logo upload -> serve -> settings reflects it.
    let app = actix_web::test::init_service(
        App::new()
            .app_data(web::Data::new(build_state(config)))
            .configure(routes),
    )
    .await;
    let request = actix_web::test::TestRequest::post()
        .uri("/api/settings/logo")
        .insert_header(("content-type", "multipart/form-data; boundary=abc"))
        .set_payload(
            "--abc\r\nContent-Disposition: form-data; name=\"file\"; filename=\"logo.png\"\r\n\r\nPNGDATA\r\n--abc--\r\n",
        )
        .to_request();
    let response = actix_web::test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let (status, text) = call(config, "GET", "/uploads/logo.png", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(text, "PNGDATA");
    let (_, text) = call(config, "GET", "/api/settings", None).await;
    assert_eq!(parse(&text)["appLogoUrl"], json!("/uploads/logo.png"));
}

async fn sweep_gap_shapes(config: &Config) {
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json body");
    // Shapes + named-gap refusals (no network).
    for (method, uri, body, want) in [
        ("GET", "/api/proxy-pools", None, StatusCode::OK),
        ("GET", "/api/tunnel/status", None, StatusCode::OK),
        ("GET", "/api/tunnel/tailscale-check", None, StatusCode::OK),
        ("GET", "/api/jailbreak/models/catalog", None, StatusCode::OK),
        ("GET", "/api/changelog", None, StatusCode::OK),
        (
            // C1: custom create is real; empty body is a
            // named 400, not the old 501 gap.
            "POST",
            "/api/connections",
            Some("{}"),
            StatusCode::BAD_REQUEST,
        ),
        (
            "DELETE",
            "/api/connections/opencode",
            None,
            StatusCode::NOT_IMPLEMENTED,
        ),
        (
            "POST",
            "/api/provider-nodes",
            Some("{}"),
            StatusCode::BAD_REQUEST,
        ),
        (
            "POST",
            "/api/tunnel/enable",
            Some("{}"),
            StatusCode::NOT_IMPLEMENTED,
        ),
        (
            // Always-protected (1a-iii): session required
            // even login-off, so the 501 gap sits behind
            // the gate here.
            "POST",
            "/api/version/update",
            Some("{}"),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "POST",
            "/api/models/test",
            Some(r#"{"model":"x","kind":"image"}"#),
            StatusCode::OK,
        ),
        (
            "POST",
            "/api/models/sync?provider=openai",
            Some(""),
            StatusCode::NOT_FOUND,
        ),
        (
            "POST",
            "/api/settings/currency/refresh",
            Some(r#"{"code":"ID","codes":["IDR"]}"#),
            StatusCode::BAD_REQUEST,
        ),
        (
            "POST",
            "/api/provider-nodes/validate",
            Some(r#"{"baseUrl":"http://169.254.169.254/","apiKey":"k"}"#),
            StatusCode::OK,
        ),
    ] {
        let (status, text) = call(config, method, uri, body).await;
        assert_eq!(status, want, "{method} {uri}: {text}");
        assert!(!text.contains("synthetic-secret"), "{method} {uri}");
    }
    let (_, text) = call(config, "GET", "/api/jailbreak/models/catalog", None).await;
    assert!(
        parse(&text)["models"]
            .as_array()
            .is_some_and(|models| models.iter().any(|m| m == "combo/fast")),
        "{text}"
    );
}

#[tokio::test]
async fn stub_sweep_write_read_and_gaps() {
    let dir = std::env::temp_dir().join(format!("stub-sweep-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(
        dir.join("config.json"),
        r#"{"theme":"dark","kiloApiKey":"synthetic-secret","combos":[{"name":"fast","models":["big-pickle"]}]}"#,
    )
    .expect("seed config");
    let config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    sweep_connections(&config).await;
    sweep_overrides_caps(&config).await;
    sweep_notifications(&config).await;
    sweep_export_import(&config).await;
    sweep_database_ops(&config).await;
    sweep_logo(&config).await;
    sweep_gap_shapes(&config).await;
    let _ = std::fs::remove_dir_all(&dir);
}

async fn enforcement_no_key_envelopes(config: &Config, secret: &str) {
    // Health public minimal, both spellings.
    for uri in ["/health", "/api/health"] {
        let (status, _) = call(config, "GET", uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
    }
    // Every enforced route, no key: 401 + Go missing message.
    for (method, uri, body) in [
        ("GET", "/v1/models", None),
        (
            "POST",
            "/v1/chat/completions",
            Some(r#"{"model":"m","messages":[]}"#),
        ),
        (
            "POST",
            "/v1/messages",
            Some(r#"{"model":"m","messages":[]}"#),
        ),
        (
            "POST",
            "/v1/responses",
            Some(r#"{"model":"m","input":"hi"}"#),
        ),
        ("POST", "/responses", Some(r#"{"model":"m","input":"hi"}"#)),
    ] {
        let (status, text) = call(config, method, uri, body).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}: {text}");
        assert!(text.contains("Authentication required."), "{uri}: {text}");
        assert!(!text.contains(secret), "{uri}");
    }
    // Lane envelopes: messages is Anthropic-shaped,
    // responses carries param/retryable, chat/models OpenAI.
    let (_, text) = call(config, "POST", "/v1/messages", Some("{}")).await;
    assert!(text.contains(r#""type":"error""#), "{text}");
    assert!(text.contains("authentication_error"), "{text}");
    let (_, text) = call(config, "POST", "/v1/responses", Some("{}")).await;
    assert!(text.contains(r#""param":null"#), "{text}");
    assert!(text.contains("invalid_api_key"), "{text}");
    let (_, text) = call(config, "GET", "/v1/models", None).await;
    assert!(text.contains("invalid_api_key"), "{text}");
}

async fn enforcement_header_keys(config: &Config, secret: &str) {
    // Bad key: invalid, indistinguishable from rotated.
    let app = actix_web::test::init_service(
        App::new()
            .app_data(web::Data::new(build_state(config)))
            .configure(routes),
    )
    .await;
    let request = actix_web::test::TestRequest::get()
        .uri("/v1/models")
        .peer_addr("127.0.0.1:12345".parse().expect("peer"))
        .insert_header(("authorization", "Bearer sk-wrong"))
        .to_request();
    let response = actix_web::test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let text =
        String::from_utf8(actix_web::test::read_body(response).await.to_vec()).expect("utf8");
    assert!(text.contains("Invalid API key."), "{text}");
    // x-goog-api-key rejected (missing, Go parity).
    let request = actix_web::test::TestRequest::get()
        .uri("/v1/models")
        .peer_addr("127.0.0.1:12345".parse().expect("peer"))
        .insert_header(("x-goog-api-key", secret))
        .to_request();
    let response = actix_web::test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    // Good key: models 200 via Bearer and via X-API-Key.
    for (name, value) in [
        ("authorization", format!("Bearer {secret}")),
        ("x-api-key", secret.to_string()),
    ] {
        let request = actix_web::test::TestRequest::get()
            .uri("/v1/models")
            .peer_addr("127.0.0.1:12345".parse().expect("peer"))
            .insert_header((name, value.as_str()))
            .to_request();
        let response = actix_web::test::call_service(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK, "{name}");
        // omp discovery shape: data[].id + endpoint types.
        let text =
            String::from_utf8(actix_web::test::read_body(response).await.to_vec()).expect("utf8");
        assert!(text.contains(r#""object":"list""#), "{text}");
        assert!(
            text.contains(r#""supported_endpoint_types":["openai","anthropic"]"#),
            "{text}"
        );
        assert!(text.contains(r#""owned_by":"#), "{text}");
    }
}

async fn enforcement_query_keys(config: &Config, secret: &str) {
    // Non-stream query key rejected; stream query key
    // passes auth (400 body validation proves it, and the
    // secret is not echoed).
    let uri = format!("/v1/chat/completions?key={secret}");
    let (status, text) = call(
        config,
        "POST",
        &uri,
        Some(r#"{"model":"m","messages":[],"stream":false}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
    assert!(!text.contains(secret), "{text}");
    let uri = format!("/v1/messages?key={secret}");
    let (status, text) = call(config, "POST", &uri, Some(r#"{"model":"m","stream":true}"#)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(!text.contains(secret), "{text}");
    let uri = format!("/v1/responses?apiKey={secret}");
    let (status, text) = call(
        config,
        "POST",
        &uri,
        Some(r#"{"stream":true,"input":"hi"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    // Dashboard keys CRUD still loopback-guarded, client
    // key grants no dashboard access change (unchanged
    // until 1a-iii): list works from loopback harness.
    let (status, text) = call(config, "GET", "/api/keys", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains(secret), "{text}");
}

/// 1a-ii route enumeration: every enforced engine route
/// 401s without a key once one is stored (loopback peer —
/// no exemption), health stays public, lane envelopes and
/// Go messages are exact, query keys work only on stream
/// turns, and a good key passes (models 200; chat-shaped
/// lanes prove auth by reaching body validation, no
/// upstream call).
#[tokio::test]
async fn enforcement_route_enumeration() {
    let dir = std::env::temp_dir().join(format!("enforcement-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    // Existing install: login undecided/off, dashboard
    // loopback surface open as before U1.
    std::fs::write(dir.join("config.json"), b"{}").expect("seed existing");
    let config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    // No keys: models open (auth off).
    let (status, _) = call(&config, "GET", "/v1/models", None).await;
    assert_eq!(status, StatusCode::OK);
    // Seed one key directly in the store.
    let secret = format!("sk-{}", "ab".repeat(32));
    {
        let mut store = keys::KeyStore::open(&dir).expect("keys store");
        let created = keys::apply_op(
            &mut store,
            "create",
            "",
            r#"{"name":"Probe"}"#,
            "2026-12-23T00:00:00Z",
            &|| {
                Ok((
                    "11111111-2222-4333-8444-555555555555".to_string(),
                    format!("sk-{}", "ab".repeat(32)),
                ))
            },
        );
        assert_eq!(created.status, 200);
    }
    enforcement_no_key_envelopes(&config, &secret).await;
    enforcement_header_keys(&config, &secret).await;
    enforcement_query_keys(&config, &secret).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Corrupt keys DB at boot: /v1 fails closed 503, health
/// still answers, nothing opens.
#[tokio::test]
async fn corrupt_keys_db_fails_closed() {
    let dir = std::env::temp_dir().join(format!("enforcement-corrupt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("keys.sqlite3"), b"not a database").expect("seed corrupt");
    let config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    for (method, uri, body) in [
        ("GET", "/v1/models", None),
        ("POST", "/v1/chat/completions", Some("{}")),
        ("POST", "/v1/messages", Some("{}")),
        ("POST", "/v1/responses", Some("{}")),
        ("POST", "/responses", Some("{}")),
    ] {
        let (status, text) = call(&config, method, uri, body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}: {text}");
        assert!(text.contains("fail-closed"), "{uri}: {text}");
    }
    let (status, _) = call(&config, "GET", "/health", None).await;
    assert_eq!(status, StatusCode::OK);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Harry 2026-12-30: omp combos not recognized and
/// `/v1/models` bare Zen/Kilo ids (`9router/hy4-flash`
/// instead of exact `9router/oc/hy4-flash`). Zen/Kilo
/// publish `oc/`/`kc/` only; combo rows carry the full
/// omp discovery shape (reasoning/architecture/limits/
/// `top_provider`/thinking ladder, caps narrowest leaf).
#[tokio::test]
async fn v1_models_oc_kc_prefix_and_combo_omp_shape() {
    let dir = std::env::temp_dir().join(format!("v1-models-omp-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config_text = br#"{"combos":[{"name":"fast","models":["oc/big-pickle"]},
                      {"name":"empty","models":["no-such-model"]}]}"#;
    std::fs::write(dir.join("config.json"), config_text).expect("seed config");
    let (stored, invalid) = router_core::config_store::load_from_bytes(Some(config_text));
    assert!(!invalid);
    let config = Config {
        data_dir: dir.clone(),
        stored,
        ..Config::default()
    };
    let (status, text) = call(&config, "GET", "/v1/models", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let view: Value = serde_json::from_str(&text).expect("json body");
    let data = view["data"].as_array().expect("data array");
    let ids: Vec<&str> = data.iter().filter_map(|row| row["id"].as_str()).collect();
    // Zen prefixed, bare spelling gone.
    assert!(ids.contains(&"oc/big-pickle"), "{ids:?}");
    assert!(!ids.contains(&"big-pickle"), "{ids:?}");
    // Kilo static fallback prefixed kc/ when present;
    // no bare kilo-auto/free, no double prefix anywhere.
    assert!(!ids.contains(&"kilo-auto/free"), "{ids:?}");
    assert!(
        ids.iter()
            .all(|id| !id.starts_with("oc/oc/") && !id.starts_with("kc/kc/")),
        "{ids:?}"
    );
    // Combo row: full omp discovery shape.
    let combo = data
        .iter()
        .find(|row| row["id"] == "combo/fast")
        .expect("combo/fast row");
    assert_eq!(combo["owned_by"], json!("combo"));
    assert!(combo["reasoning"].is_boolean(), "{combo}");
    assert_eq!(combo["architecture"]["output_modalities"], json!(["text"]));
    assert!(combo["context_length"].as_i64().unwrap_or(0) > 0, "{combo}");
    assert!(
        combo["max_completion_tokens"].as_i64().unwrap_or(0) > 0,
        "{combo}"
    );
    assert_eq!(
        combo["limits"]["max_output_tokens"],
        combo["max_completion_tokens"]
    );
    assert_eq!(
        combo["top_provider"]["max_completion_tokens"],
        combo["max_completion_tokens"]
    );
    assert!(combo["capabilities"].is_object(), "{combo}");
    // Empty combo still recognized: floor caps/limits.
    let empty = data
        .iter()
        .find(|row| row["id"] == "combo/empty")
        .expect("combo/empty row");
    assert_eq!(empty["context_length"], json!(128_000));
    assert_eq!(empty["max_completion_tokens"], json!(4_096));
    let _ = std::fs::remove_dir_all(&dir);
}
