//! Custom provider CRUD (C1) over the actix app: node +
//! connection create/list/update/delete, masked key, combo
//! prune on delete, SSRF validate refusal. No network: the
//! validate leg targets a metadata address (refused before
//! any dial).

use crate::tests::support::{TestCall, call_state};
use crate::*;

const LO: &str = "127.0.0.1:12345";

fn parse(text: &str) -> Value {
    serde_json::from_str::<Value>(text).expect("json")
}

#[tokio::test]
async fn custom_node_connection_crud_and_prune() {
    let dir = std::env::temp_dir().join(format!("custom-c1-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(
        dir.join("config.json"),
        r#"{"combos":[{"name":"mix","models":["mine/model-a","big-pickle"]}]}"#,
    )
    .expect("seed config");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    let call = |method: &'static str, uri: &'static str, body: Option<&'static str>| {
        let state = state.clone();
        async move { call_state(&state, TestCall::new(method, uri, body, None, &[], LO)).await }
    };
    let (status, text, _) = call(
        "POST",
        "/api/provider-nodes",
        Some(
            r#"{"name":"Mine","prefix":"mine","baseUrl":"https://example.com/v1","urlSuffix":"mine1"}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let node_id = parse(&text)["node"]["id"]
        .as_str()
        .expect("node id")
        .to_string();
    assert_eq!(node_id, "openai-compatible-chat-mine1");
    let (status, text, _) = call("GET", "/api/provider-nodes", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["nodes"].as_array().map(Vec::len), Some(1));
    // Availability now consults the store.
    let (status, text, _) = call(
        "POST",
        "/api/provider-nodes/availability",
        Some(r#"{"prefix":"mine","urlSuffix":"mine1"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["prefix"]["status"], "taken");
    assert_eq!(parse(&text)["urlSuffix"]["status"], "taken");
    let body =
        format!(r#"{{"provider":"{node_id}","name":"main","apiKey":"sk-route-secret-123456"}}"#);
    let (status, text, _) = call_state(
        &state,
        TestCall::new("POST", "/api/connections", Some(&body), None, &[], LO),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("route-secret"), "{text}");
    let conn_id = parse(&text)["id"].as_str().expect("conn id").to_string();
    let (status, text, _) = call("GET", "/api/connections", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("route-secret"), "key leaked: {text}");
    let rows = parse(&text);
    let custom = rows
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["id"] == conn_id)
        .expect("custom row")
        .clone();
    assert_eq!(custom["provider"], node_id);
    assert!(
        custom["apiKeyMasked"]
            .as_str()
            .is_some_and(|m| m.contains('•'))
    );
    // Validate against metadata is refused pre-dial.
    let (status, text, _) = call(
        "POST",
        "/api/provider-nodes/validate",
        Some(r#"{"baseUrl":"http://169.254.169.254/","apiKey":"k","allowPrivateNetworking":true}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["valid"], false);
    // Delete connection (last) prunes combo members.
    let uri = format!("/api/connections/{conn_id}");
    let (status, text, _) =
        call_state(&state, TestCall::new("DELETE", &uri, None, None, &[], LO)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text, _) = call("GET", "/api/combos", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("mine/model-a"), "combo not pruned: {text}");
    assert!(text.contains("big-pickle"), "{text}");
    let uri = format!("/api/provider-nodes/{node_id}");
    let (status, text, _) =
        call_state(&state, TestCall::new("DELETE", &uri, None, None, &[], LO)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text, _) = call("GET", "/api/provider-nodes", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["nodes"].as_array().map(Vec::len), Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}

/// C2a sync/catalog surfaces with a seeded synced list (no
/// network): snapshot publishes `{prefix}/{bare}`, inventory
/// group + sync state, routable/list/meta/caps/route-check,
/// provider-models by connection id, per-node settings key,
/// prune replacement, node-delete cache eviction, and the
/// manual-sync disabled/unknown refusals.
fn seed_custom_synced(tag: &str) -> (std::path::PathBuf, std::sync::Arc<AppState>, String, String) {
    let dir = std::env::temp_dir().join(format!(
        "custom-c2a-{tag}-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(
        dir.join("config.json"),
        r#"{"combos":[{"name":"mix","models":["mine/dead","big-pickle"]}],
            "disabledModels":{"mine":["mine/model-b"]}}"#,
    )
    .expect("seed config");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    // Node + active connection straight through the store
    // (the HTTP create path would spawn a background sync).
    let (node_id, conn_id) = {
        let mut guard = state.providers.lock().expect("providers lock");
        let store = guard.as_mut().expect("providers store");
        let payload = json!({"name":"Mine","prefix":"mine",
            "baseUrl":"https://example.com/v1","urlSuffix":"mine1"});
        let node = store
            .create_node(payload.as_object().expect("object"), false, now_ms())
            .expect("create node");
        let payload = json!({"provider": node.id, "name": "main", "apiKey": "sk-test-123456"});
        let conn = store
            .create_connection(payload.as_object().expect("object"), false, now_ms())
            .expect("create connection");
        assert!(conn.is_active);
        (node.id, conn.id)
    };
    // Seed the synced cache: bare ids, source=prefix, paid.
    {
        let mut store = state.model_sync.lock().expect("sync lock");
        let models = vec![
            ModelDef {
                id: "model-a".to_string(),
                name: "Model A".to_string(),
                source: "mine".to_string(),
                context_window: 64_000,
                paid: true,
                ..ModelDef::default()
            },
            ModelDef {
                id: "model-b".to_string(),
                name: "model-b".to_string(),
                source: "mine".to_string(),
                paid: true,
                ..ModelDef::default()
            },
        ];
        store
            .providers
            .entry(node_id.clone())
            .or_default()
            .apply_success(models, now_ms());
        store.save(&state.data_dir).expect("save cache");
    }
    (dir, state, node_id, conn_id)
}

#[tokio::test]
async fn custom_synced_models_listing() {
    let (dir, state, node_id, conn_id) = seed_custom_synced("listing");
    let get = |uri: &'static str| {
        let state = state.clone();
        async move { call_state(&state, TestCall::get(uri, None, LO)).await }
    };
    // Inventory group + sync overlay.
    let (status, text, _) = get("/api/models/inventory").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let view = parse(&text);
    let group = view["providers"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|group| group["id"] == node_id)
        .expect("custom group")
        .clone();
    assert_eq!(group["provider"], "mine");
    assert_eq!(group["active"], true);
    assert_eq!(group["sync"]["provider"], node_id);
    assert_eq!(group["sync"]["source"], "synced");
    assert_eq!(group["sync"]["modelCount"], 2);
    let entries = group["models"].as_array().expect("models");
    assert_eq!(entries[0]["id"], "mine/model-a");
    assert_eq!(entries[0]["disabled"], false);
    assert_eq!(entries[1]["id"], "mine/model-b");
    assert_eq!(entries[1]["disabled"], true);
    assert_eq!(view["modelSync"]["providers"][&node_id]["enabled"], true);
    // Routable + /api/models: disabled custom excluded.
    let (_, text, _) = get("/api/models/routable").await;
    assert!(text.contains("mine/model-a"), "{text}");
    assert!(!text.contains("mine/model-b"), "{text}");
    let (_, text, _) = get("/api/models").await;
    let view = parse(&text);
    assert_eq!(view["connections"], 3, "{text}");
    let listed: Vec<&Value> = view["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter(|entry| entry["owned_by"] == "mine")
        .collect();
    assert_eq!(listed.len(), 1, "{text}");
    assert_eq!(listed[0]["id"], "mine/model-a");
    assert!(
        listed[0].get("pricing").is_none(),
        "unknown pricing omitted"
    );
    // Meta / caps / route-check.
    let (_, text, _) = get("/api/models/meta").await;
    assert_eq!(
        parse(&text)["meta"]["mine|mine/model-a"]["provider"],
        "mine"
    );
    let (_, text, _) = get("/api/models/caps?provider=mine").await;
    let view = parse(&text);
    assert_eq!(view["provider"], node_id);
    assert_eq!(view["caps"]["mine/model-a"]["free"], false);
    assert_eq!(view["caps"]["mine/model-a"]["contextWindow"], 64_000);
    let (_, text, _) = get("/api/models/route-check?id=mine/model-a").await;
    assert_eq!(parse(&text)["routable"], true, "{text}");
    assert_eq!(parse(&text)["provider"], node_id);
    let (_, text, _) = get("/api/models/route-check?id=mine/nope").await;
    assert_eq!(parse(&text)["routable"], false, "{text}");
    // Provider-models by connection id: bare ids.
    let uri = format!("/api/providers/{conn_id}/models");
    let (status, text, _) = call_state(&state, TestCall::get(&uri, None, LO)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let view = parse(&text);
    assert_eq!(view["provider"], node_id);
    assert_eq!(view["models"][0]["id"], "model-a");
    assert_eq!(view["models"][0]["name"], "Model A");
    assert_eq!(view["models"][1]["id"], "model-b");
    // Custom nodes report sync truth too (was built-in
    // only): the compatible page renders its auto-synced
    // list + meta from this envelope.
    assert_eq!(view["sync"]["synced"], true, "{text}");
    assert_eq!(view["sync"]["modelCount"], 2, "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Regression (Harry device probe PASS=56 FAIL=1,
/// harbor-models-provider): the provider-models envelope
/// reported `tokenharbor` before a connection existed
/// but flipped to the internal node id
/// `openai-compatible-chat-tokenharbor` once the first
/// connection seeded the built-in node. Public provider
/// identity must stay the catalog id across seeding —
/// provider-models, caps, and route-check alike — while
/// custom nodes keep their node id (asserted above).
#[tokio::test]
async fn builtin_provider_envelope_canonical_after_connect() {
    let dir = std::env::temp_dir().join(format!(
        "builtin-envelope-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    // Seeded config: fresh dir would seed dashboard login.
    std::fs::write(dir.join("config.json"), "{}").expect("seed config");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    let get = |uri: &'static str| {
        let state = state.clone();
        async move { call_state(&state, TestCall::get(uri, None, LO)).await }
    };
    // Before seeding: catalog id, empty list.
    let (status, text, _) = get("/api/providers/tokenharbor/models").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["provider"], "tokenharbor", "{text}");
    // Seed both built-ins straight through the store (the
    // HTTP create path would spawn a background sync).
    {
        let mut guard = state.providers.lock().expect("providers lock");
        let store = guard.as_mut().expect("providers store");
        for (provider, key) in [
            ("tokenharbor", "thk_live_probe_fake"),
            ("google", "AIza-probe-fake"),
        ] {
            let payload = json!({"provider": provider, "name": "probe", "apiKey": key});
            store
                .create_connection(payload.as_object().expect("object"), false, now_ms())
                .expect("create builtin connection");
        }
    }
    // After seeding: same catalog id, never the node id.
    for (uri, provider) in [
        ("/api/providers/tokenharbor/models", "tokenharbor"),
        ("/api/providers/gemini/models", "gemini"),
        ("/api/providers/google/models", "gemini"),
        ("/api/models/caps?provider=tokenharbor", "tokenharbor"),
        ("/api/models/caps?provider=gemini", "gemini"),
    ] {
        let (status, text, _) = get(uri).await;
        assert_eq!(status, StatusCode::OK, "{uri} {text}");
        assert_eq!(parse(&text)["provider"], provider, "{uri} {text}");
        assert!(
            !text.contains("openai-compatible-chat-"),
            "{uri} leaks internal node id: {text}"
        );
    }
    let (_, text, _) = get("/api/models/route-check?id=tokenharbor/nope").await;
    assert_eq!(parse(&text)["provider"], "tokenharbor", "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `OVHcloud` AI: keyless connect publishes the seeded
/// `ovh/…` catalogue on `/v1/models` before first
/// sync, and usage answers the bare rate-limit note.
#[tokio::test]
async fn ovh_keyless_connect_publishes_seeded_catalog() {
    let dir = std::env::temp_dir().join(format!("ovh-publish-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("config.json"), "{}").expect("seed config");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    let conn_id = {
        let mut guard = state.providers.lock().expect("providers lock");
        let store = guard.as_mut().expect("providers store");
        let payload = json!({"provider": "ovh", "name": "main"});
        store
            .create_connection(payload.as_object().expect("object"), false, now_ms())
            .expect("keyless ovh connection")
            .id
    };
    let (status, text, _) = call_state(&state, TestCall::get("/v1/models", None, LO)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("ovh/gpt-oss-120b"), "{text}");
    assert!(text.contains("ovh/Qwen3.5-397B-A17B"), "{text}");
    let uri = format!("/api/usage/{conn_id}");
    let (status, text, _) = call_state(&state, TestCall::get(&uri, None, LO)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("no quota API"), "{text}");
    assert!(text.contains("rate limit"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `MiniMax` Code sync (Jayden device): sync via the
/// `mmc` alias spelling must land, provider-models
/// must report it synced with the model list, and
/// /v1/models must publish mmc/… (was: cache written,
/// never published — sync no-op + 400 unknown model).
async fn assert_minimax_sync(state: &std::sync::Arc<AppState>) {
    let (status, text, _) = call_state(
        state,
        TestCall::new("POST", "/api/models/sync?provider=mmc", None, None, &[], LO),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["synced"], 1, "{text}");
    let (status, text, _) = call_state(
        state,
        TestCall::get("/api/providers/minimax-code/models", None, LO),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let view = parse(&text);
    assert_eq!(view["sync"]["synced"], true, "{text}");
    assert!(
        view["models"]
            .as_array()
            .is_some_and(|models| models.iter().any(|m| m["id"] == "MiniMax-M3")),
        "{text}"
    );
    let (status, text, _) = call_state(state, TestCall::get("/v1/models", None, LO)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("mmc/MiniMax-M3"), "{text}");
}

/// Regression (Harry device log): provider-models keyed
/// by an `OAuth` connection id (`kiro-<hash>` /
/// `antigravity-<hash>`, the picker/import shape) 501'd
/// into the Zen/Kilo-free gap for every account, and
/// connection create 501'd for prefix / builtin node-id
/// provider spellings and `apiKey` authType casing.
#[tokio::test]
async fn oauth_connection_models_and_create_spellings() {
    let dir = std::env::temp_dir().join(format!(
        "oauth-conn-models-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("config.json"), "{}").expect("seed config");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    let mut conn_ids = Vec::new();
    {
        let mut guard = state.providers.lock().expect("providers lock");
        let store = guard.as_mut().expect("providers store");
        // Legacy `antigravity` seed row heals to the
        // canonical `antigravity-cli` provider id.
        for (provider, prefix, expected) in [
            ("kiro", "kiro-", "kiro"),
            ("antigravity", "antigravity-", "antigravity-cli"),
            ("minimax-code", "minimax-code-", "minimax-code"),
        ] {
            let id = store
                .import_oauth(
                    &crate::providers::oauth::OAuthImport {
                        id_prefix: prefix,
                        provider,
                        auth_type: "oauth",
                        name: "probe",
                        access: "access-probe-fake-123456",
                        refresh: "",
                        email: "probe@example.com",
                        machine_id: "",
                        expires_at_ms: 0,
                        data: "",
                    },
                    now_ms(),
                )
                .expect("seed oauth row");
            assert!(id.starts_with(prefix), "{id}");
            conn_ids.push((expected, id));
        }
        // Custom node for the prefix-spelling create leg.
        let node = json!({
            "name": "Mine", "prefix": "mine",
            "baseUrl": "https://example.com/v1", "urlSuffix": "mine1"
        });
        store
            .create_node(node.as_object().expect("object"), false, now_ms())
            .expect("seed node");
    }
    for (provider, conn_id) in &conn_ids {
        let uri = format!("/api/providers/{conn_id}/models");
        let (status, text, _) = call_state(&state, TestCall::get(&uri, None, LO)).await;
        assert_eq!(status, StatusCode::OK, "{uri} {text}");
        let view = parse(&text);
        assert_eq!(view["provider"], *provider, "{text}");
        assert_eq!(view["connectionId"], conn_id.as_str(), "{text}");
        assert!(view["models"].is_array(), "{text}");
        assert!(view["sync"].is_object(), "{text}");
    }
    assert_minimax_sync(&state).await;
    // Stale OAuth connection id: named 404, never 501.
    let (status, text, _) = call_state(
        &state,
        TestCall::get("/api/providers/kiro-000000000000/models", None, LO),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{text}");
    // Create spellings that used to 501: custom prefix,
    // builtin internal node id (unseeded), apiKey casing.
    for body in [
        r#"{"provider":"mine","authType":"apiKey","name":"by-prefix","apiKey":"sk-probe-1"}"#,
        r#"{"provider":"openai-compatible-chat-tokenharbor","authType":"apikey","name":"by-node-id","apiKey":"thk_live_probe_fake"}"#,
        r#"{"provider":"CF","authType":"API-KEY","name":"by-case","apiKey":"cf-probe-fake","accountId":"abcd1234efgh"}"#,
    ] {
        let (status, text, _) = call_state(
            &state,
            TestCall::new("POST", "/api/connections", Some(body), None, &[], LO),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body} {text}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn custom_synced_settings_prune_and_delete() {
    let (dir, state, node_id, _conn_id) = seed_custom_synced("prune");
    let get = |uri: &'static str| {
        let state = state.clone();
        async move { call_state(&state, TestCall::get(uri, None, LO)).await }
    };
    // Per-node auto-sync settings key round-trips.
    let body = format!(r#"{{"modelAutoSyncProviders":{{"{node_id}":false}}}}"#);
    let (status, text, _) = call_state(
        &state,
        TestCall::new("PUT", "/api/settings", Some(&body), None, &[], LO),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (_, text, _) = get("/api/settings").await;
    assert_eq!(
        parse(&text)["modelAutoSyncProviders"][&node_id],
        false,
        "{text}"
    );
    let body = r#"{"modelAutoSyncProviders":{"junk":false}}"#;
    let (status, text, _) = call_state(
        &state,
        TestCall::new("PUT", "/api/settings", Some(body), None, &[], LO),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "junk provider key refused: {text}");
    // Prune: dead combo member replaced same-node.
    prune_dead_models(&state, "test");
    let (_, text, _) = get("/api/combos").await;
    assert!(text.contains("mine/model-a"), "{text}");
    assert!(!text.contains("mine/dead"), "{text}");
    // Manual sync: unknown provider and disabled node refuse.
    let (status, text, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/api/models/sync?provider=nope",
            None,
            None,
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{text}");
    {
        let mut guard = state.providers.lock().expect("providers lock");
        let store = guard.as_mut().expect("providers store");
        let payload = json!({"name":"Other","prefix":"other",
            "baseUrl":"https://example.com/v1","urlSuffix":"other1"});
        store
            .create_node(payload.as_object().expect("object"), false, now_ms())
            .expect("create other node");
    }
    let (status, text, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/api/models/sync?provider=other",
            None,
            None,
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "disabled node skipped: {text}"
    );
    // Never-synced enabled node lists nothing, labeled.
    let (_, text, _) = get("/api/models/inventory").await;
    let view = parse(&text);
    let other = view["providers"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|group| group["provider"] == "other")
        .expect("other group")
        .clone();
    assert_eq!(other["models"].as_array().map(Vec::len), Some(0));
    assert_eq!(other["sync"]["source"], "disabled");
    // Node delete evicts the cache entry.
    let uri = format!("/api/provider-nodes/{node_id}");
    let (status, text, _) =
        call_state(&state, TestCall::new("DELETE", &uri, None, None, &[], LO)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(
        !state
            .model_sync
            .lock()
            .expect("sync lock")
            .providers
            .contains_key(&node_id),
        "cache entry evicted"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

type StubRequests = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

/// Loopback stub upstream answering queued responses and
/// recording raw requests.
fn stub_upstream(responses: Vec<(u16, &'static str, String)>) -> (String, StubRequests) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("stub bind");
    let addr = listener.local_addr().expect("stub addr");
    let requests: StubRequests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = requests.clone();
    std::thread::spawn(move || {
        for (status, content_type, body) in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            while let Ok(n) = stream.read(&mut buf) {
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw);
                if let Some(split) = text.find("\r\n\r\n") {
                    let length: usize = text[..split]
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse().ok())
                        })
                        .unwrap_or(0);
                    if raw.len() >= split + 4 + length {
                        break;
                    }
                }
            }
            seen.lock()
                .expect("requests lock")
                .push(String::from_utf8_lossy(&raw).into_owned());
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (format!("http://{addr}/v1"), requests)
}

/// Node + keyed connections + one synced bare model, with
/// the private-networking opt-in (login-on state).
struct SeedNode<'a> {
    node_type: &'a str,
    name: &'a str,
    prefix: &'a str,
    suffix: &'a str,
    keys: &'a [&'a str],
    bare: &'a str,
}

fn seed_custom_node(state: &AppState, base: &str, seed: &SeedNode<'_>) {
    let SeedNode {
        node_type,
        name,
        prefix,
        suffix,
        keys,
        bare,
    } = *seed;
    let node_id = {
        let mut guard = state.providers.lock().expect("providers lock");
        let store = guard.as_mut().expect("providers store");
        let payload = json!({"type": node_type, "name": name, "prefix": prefix,
            "baseUrl": base, "urlSuffix": suffix, "allowPrivateNetworking": true});
        let node = store
            .create_node(payload.as_object().expect("object"), true, now_ms())
            .expect("create node");
        for (index, key) in keys.iter().enumerate() {
            let payload = json!({"provider": node.id, "name": format!("c{index}"),
                "apiKey": key, "priority": index + 1,
                "allowPrivateNetworking": true});
            store
                .create_connection(payload.as_object().expect("object"), true, now_ms())
                .expect("create connection");
        }
        node.id
    };
    let mut sync = state.model_sync.lock().expect("sync lock");
    sync.providers.entry(node_id).or_default().apply_success(
        vec![ModelDef {
            id: bare.to_string(),
            name: bare.to_string(),
            source: prefix.to_string(),
            paid: true,
            ..ModelDef::default()
        }],
        now_ms(),
    );
}

fn stub_responses() -> Vec<(u16, &'static str, String)> {
    let chat_ok = r#"{"id":"chatcmpl-1","object":"chat.completion","created":1,"model":"model-a","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#;
    let anthropic_ok = r#"{"id":"msg_1","type":"message","role":"assistant","model":"claude-x","stop_reason":"end_turn","content":[{"type":"text","text":"bonjour"}],"usage":{"input_tokens":4,"output_tokens":2}}"#;
    let anthropic_sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"model\":\"claude-x\",\"usage\":{\"input_tokens\":4}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"streamed\"}}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    vec![
        (
            429,
            "application/json",
            r#"{"error":{"message":"slow down"}}"#.to_string(),
        ),
        (200, "application/json", chat_ok.to_string()),
        (200, "application/json", chat_ok.to_string()),
        (200, "application/json", anthropic_ok.to_string()),
        (200, "application/json", anthropic_ok.to_string()),
        (200, "text/event-stream", anthropic_sse.to_string()),
    ]
}

fn assert_stub_requests(requests: &StubRequests) {
    let seen = requests.lock().expect("requests lock");
    assert_eq!(seen.len(), 6, "{seen:?}");
    let lower: Vec<String> = seen.iter().map(|r| r.to_ascii_lowercase()).collect();
    assert!(
        lower[0].contains("post /v1/chat/completions"),
        "{}",
        seen[0]
    );
    assert!(
        lower[0].contains("authorization: bearer sk-first-123456"),
        "{}",
        seen[0]
    );
    assert!(seen[0].contains(r#""model":"model-a""#), "{}", seen[0]);
    assert!(
        lower[1].contains("authorization: bearer sk-second-123456"),
        "{}",
        seen[1]
    );
    assert!(
        lower[2].contains("authorization: bearer sk-second-123456"),
        "cooldown skip: {}",
        seen[2]
    );
    assert!(lower[3].contains("post /v1/messages"), "{}", seen[3]);
    assert!(lower[3].contains("x-api-key: sk-ant-123456"), "{}", seen[3]);
    assert!(
        lower[3].contains("anthropic-version: 2023-06-01"),
        "{}",
        seen[3]
    );
    assert!(seen[3].contains(r#""model":"claude-x""#), "{}", seen[3]);
    assert!(
        seen[3].contains(r#""max_tokens":4096"#),
        "default: {}",
        seen[3]
    );
    assert!(seen[3].contains(r#""system":"terse""#), "{}", seen[3]);
    assert!(seen[4].contains(r#""max_tokens":64"#), "{}", seen[4]);
    assert!(seen[5].contains(r#""stream":true"#), "{}", seen[5]);
}

/// C2b routing over a loopback stub upstream: fresh install
/// (dashboard login on) + `allowPrivateNetworking` opt-in.
/// `OpenAI` node connection failover + cooldown skip,
/// Anthropic node conversion both ways, bare-id refusal.
#[tokio::test]
async fn custom_routing_stub_upstream() {
    let (base, requests) = stub_upstream(stub_responses());
    // Fresh dir (no config.json): login seeds on, so the
    // private-networking opt-in can pass auth_on.
    let dir = std::env::temp_dir().join(format!("custom-c2b-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Mine",
            prefix: "mine",
            suffix: "mine1",
            keys: &["sk-first-123456", "sk-second-123456"],
            bare: "model-a",
        },
    );
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "anthropic-compatible",
            name: "Claudeish",
            prefix: "myant",
            suffix: "ant1",
            keys: &["sk-ant-123456"],
            bare: "claude-x",
        },
    );
    let post = |uri: &'static str, body: &'static str| {
        let state = state.clone();
        async move {
            call_state(
                &state,
                TestCall::new("POST", uri, Some(body), None, &[], LO),
            )
            .await
        }
    };
    // Bare id must not suffix-match the custom entry.
    let (status, text, _) = post(
        "/v1/chat/completions",
        r#"{"model":"model-a","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    // 429 on conn1 fails over to conn2; bare model upstream.
    let (status, text, _) = post(
        "/v1/chat/completions",
        r#"{"model":"mine/model-a","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("hello"), "{text}");
    // Conn1 cooling: next request goes straight to conn2.
    let (status, text, _) = post(
        "/v1/chat/completions",
        r#"{"model":"mine/model-a","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    // Anthropic node via chat, then via messages, then stream.
    let (status, text, _) = post(
        "/v1/chat/completions",
        r#"{"model":"myant/claude-x","messages":[{"role":"system","content":"terse"},{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("bonjour"), "{text}");
    assert!(text.contains(r#""prompt_tokens":4"#), "{text}");
    let (status, text, _) = post(
        "/v1/messages",
        r#"{"model":"myant/claude-x","max_tokens":64,"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("bonjour"), "{text}");
    assert!(text.contains(r#""type":"message""#), "{text}");
    let (status, text, _) = post(
        "/v1/chat/completions",
        r#"{"model":"myant/claude-x","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("streamed"), "{text}");
    assert!(text.contains("[DONE]"), "{text}");

    assert_stub_requests(&requests);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Regression (media device batch): manual sync colliding
/// with the on-create background sync must wait for it, not
/// fail 502 "already in flight". Unknown lane keeps this
/// network-free: after the wait it reaches the fetch stage.
#[tokio::test]
async fn sync_lane_waits_for_in_flight_sync() {
    let dir = std::env::temp_dir().join(format!("sync-wait-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    let state = build_state(&config);
    state
        .syncing_lanes
        .lock()
        .expect("syncing lock")
        .insert("nope".to_string());
    let releaser = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        releaser
            .syncing_lanes
            .lock()
            .expect("syncing lock")
            .remove("nope");
    });
    let started = std::time::Instant::now();
    let error = crate::routes::sync::sync_lane(&state, "nope")
        .await
        .expect_err("unknown lane still errors after waiting");
    assert_eq!(error, "unknown provider: nope");
    assert!(started.elapsed() >= std::time::Duration::from_millis(100));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Drip stub upstream: chunked SSE, one frame every
/// 400ms, recording when each frame left and when the
/// upstream completed. Slice-1 timing proof: the
/// client must see frame 1 long before upstream
/// completion, chunks spaced, `[DONE]` last.
type StubMarks = std::sync::Arc<std::sync::Mutex<Vec<(&'static str, std::time::Instant)>>>;

fn stub_drip_upstream() -> (String, StubMarks) {
    stub_drip_frames(vec![
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"one\"},\"finish_reason\":null}]}\n\n".to_string(),
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\" two\"},\"finish_reason\":null}]}\n\n".to_string(),
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\ndata: [DONE]\n\n".to_string(),
    ])
}

fn stub_drip_frames(frames: Vec<String>) -> (String, StubMarks) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("stub bind");
    let addr = listener.local_addr().expect("stub addr");
    let marks: StubMarks = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = marks.clone();
    std::thread::spawn(move || {
        let Ok((mut stream, _)) = listener.accept() else {
            return;
        };
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&raw);
            if let Some(split) = text.find("\r\n\r\n") {
                let length: usize = text[..split]
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .and_then(|v| v.trim().parse().ok())
                    })
                    .unwrap_or(0);
                if raw.len() >= split + 4 + length {
                    break;
                }
            }
        }
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n"
        );
        for (index, frame) in frames.iter().enumerate() {
            let _ = write!(stream, "{:x}\r\n{frame}\r\n", frame.len());
            let _ = stream.flush();
            seen.lock().expect("marks lock").push((
                Box::leak(format!("frame{}", index + 1).into_boxed_str()),
                std::time::Instant::now(),
            ));
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        let _ = write!(stream, "0\r\n\r\n");
        let _ = stream.flush();
        seen.lock()
            .expect("marks lock")
            .push(("upstream_complete", std::time::Instant::now()));
    });
    (format!("http://{addr}/v1"), marks)
}

/// The client may complete on `[DONE]` before the
/// stub writes its terminal chunk and marks
/// completion; wait (bounded) for that mark.
async fn upstream_complete_mark(marks: &StubMarks) -> std::time::Instant {
    for _ in 0..100 {
        if let Some(at) = marks
            .lock()
            .expect("marks lock")
            .iter()
            .find(|(name, _)| *name == "upstream_complete")
            .map(|(_, at)| *at)
        {
            return at;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("upstream completed");
}

/// Collect a response body chunk by chunk, stamping
/// each chunk's arrival relative to `started`.
async fn collect_timed_chunks(
    mut body: actix_web::body::BoxBody,
    started: std::time::Instant,
) -> Vec<(std::time::Duration, String)> {
    let mut chunks: Vec<(std::time::Duration, String)> = Vec::new();
    loop {
        let item = std::future::poll_fn(|cx| {
            actix_web::body::MessageBody::poll_next(std::pin::Pin::new(&mut body), cx)
        })
        .await;
        match item {
            Some(Ok(bytes)) => chunks.push((
                started.elapsed(),
                String::from_utf8_lossy(&bytes).into_owned(),
            )),
            Some(Err(error)) => panic!("body error: {error}"),
            None => break,
        }
    }
    chunks
}

/// Activity is recorded at stream end (producer): poll
/// briefly for the event to land.
async fn wait_activity_events(state: &AppState) -> Vec<crate::activity::Event> {
    let mut events = Vec::new();
    for _ in 0..50 {
        events = state
            .activity
            .lock()
            .expect("activity lock")
            .get_all_events();
        if !events.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    events
}

/// Incremental streaming slice 1, local timing proof
/// (Harry: test local first, not device): first chunk
/// reaches the client before the upstream completes,
/// chunks are spaced like the drip, `[DONE]` ends it,
/// and activity records ok with scanned usage at
/// stream end.
#[tokio::test]
async fn custom_stream_incremental_timing() {
    let (base, marks) = stub_drip_upstream();
    let dir =
        std::env::temp_dir().join(format!("custom-stream-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Mine",
            prefix: "mine",
            suffix: "mine1",
            keys: &["sk-first-123456"],
            bare: "model-a",
        },
    );
    let app = actix_web::test::init_service(
        App::new()
            .app_data(web::Data::new(state.clone()))
            .configure(crate::routes::routes),
    )
    .await;
    let started = std::time::Instant::now();
    let request = actix_web::test::TestRequest::post()
        .uri("/v1/chat/completions")
        .peer_addr(LO.parse().expect("peer"))
        .insert_header(("host", "127.0.0.1:20128"))
        .set_payload(
            r#"{"model":"mine/model-a","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
        )
        .to_request();
    let response = actix_web::test::call_service(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream")
    );
    let chunks = collect_timed_chunks(response.into_body(), started).await;
    let upstream_complete = upstream_complete_mark(&marks).await;
    let first_at = started + chunks.first().expect("first chunk").0;
    let evidence: Vec<String> = chunks
        .iter()
        .map(|(at, text)| format!("+{}ms {:?}", at.as_millis(), text.trim()))
        .collect();
    eprintln!(
        "incremental timing evidence: chunks={evidence:?} upstream_complete=+{}ms",
        upstream_complete.duration_since(started).as_millis()
    );
    assert!(
        first_at + std::time::Duration::from_millis(600) < upstream_complete,
        "first chunk must arrive well before upstream completes: {evidence:?}"
    );
    assert!(
        chunks.len() >= 3,
        "drip frames must arrive as separate chunks: {evidence:?}"
    );
    let span = chunks
        .last()
        .expect("last")
        .0
        .checked_sub(chunks.first().expect("first").0)
        .expect("chunk times monotonic");
    assert!(
        span >= std::time::Duration::from_millis(600),
        "chunks spaced like the 400ms drip, span {span:?}: {evidence:?}"
    );
    let joined: String = chunks.iter().map(|(_, text)| text.as_str()).collect();
    assert!(joined.contains("one"), "{joined}");
    assert!(joined.contains(" two"), "{joined}");
    assert!(joined.trim_end().ends_with("data: [DONE]"), "{joined}");
    // Activity recorded at stream end (producer), ok +
    // usage scanned from frames.
    let events = wait_activity_events(&state).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].status, "ok");
    assert_eq!(events[0].model, "mine/model-a");
    assert_eq!((events[0].input_tokens, events[0].output_tokens), (3, 2));
    assert_eq!(events[0].finish_reason, "stop");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pre-commit peek failover at the connection walk: a
/// 200 error first frame on conn1 fails over to conn2
/// before anything is committed to the client.
#[tokio::test]
async fn custom_stream_error_frame_fails_over_connection() {
    let (base, requests) = stub_upstream(vec![
        (
            200,
            "text/event-stream",
            "data: {\"error\":{\"message\":\"quota burned\"}}\n\n".to_string(),
        ),
        (
            200,
            "text/event-stream",
            concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n",
            )
            .to_string(),
        ),
    ]);
    let dir = std::env::temp_dir().join(format!(
        "custom-stream-fo-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Mine",
            prefix: "mine",
            suffix: "mine1",
            keys: &["sk-first-123456", "sk-second-123456"],
            bare: "model-a",
        },
    );
    let (status, text, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/v1/chat/completions",
            Some(
                r#"{"model":"mine/model-a","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
            ),
            None,
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("recovered"), "{text}");
    assert!(
        !text.contains("quota burned"),
        "error frame never committed: {text}"
    );
    assert!(text.contains("[DONE]"), "{text}");
    assert_eq!(requests.lock().expect("requests").len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Shared drip-lane harness: seed one custom node,
/// POST `uri`, assert first chunk well before upstream
/// completion and chunks spaced like the drip.
async fn drip_lane(
    label: &str,
    uri: &str,
    payload: &str,
    frames: Vec<String>,
    node_type: &'static str,
    config_json: Option<&str>,
    setup: impl FnOnce(&AppState),
) -> String {
    let (base, marks) = stub_drip_frames(frames);
    let dir =
        std::env::temp_dir().join(format!("drip-{label}-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type,
            name: "Mine",
            prefix: "mine",
            suffix: "mine1",
            keys: &["sk-first-123456"],
            bare: "model-a",
        },
    );
    setup(&state);
    if let Some(config_json) = config_json {
        // After build_state: fresh-install auth seed
        // already ran; fresh_raw re-reads the file.
        std::fs::write(dir.join("config.json"), config_json).expect("config");
    }
    let app = actix_web::test::init_service(
        App::new()
            .app_data(web::Data::new(state.clone()))
            .configure(crate::routes::routes),
    )
    .await;
    let started = std::time::Instant::now();
    let request = actix_web::test::TestRequest::post()
        .uri(uri)
        .peer_addr(LO.parse().expect("peer"))
        .insert_header(("host", "127.0.0.1:20128"))
        .set_payload(payload.to_string())
        .to_request();
    let response = actix_web::test::call_service(&app, request).await;
    let status = response.status();
    let chunks = collect_timed_chunks(response.into_body(), started).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{label}: {}",
        chunks.iter().map(|(_, t)| t.as_str()).collect::<String>()
    );
    let upstream_complete = upstream_complete_mark(&marks).await;
    let joined: String = chunks.iter().map(|(_, text)| text.as_str()).collect();
    let evidence: Vec<String> = chunks
        .iter()
        .map(|(at, text)| format!("+{}ms {:?}", at.as_millis(), text.trim()))
        .collect();
    eprintln!(
        "drip {label}: chunks={evidence:?} upstream_complete=+{}ms",
        upstream_complete.duration_since(started).as_millis()
    );
    let first_at = started + chunks.first().expect("first chunk").0;
    assert!(
        first_at + std::time::Duration::from_millis(500) < upstream_complete,
        "{label}: first chunk before upstream completes: {evidence:?}"
    );
    assert!(chunks.len() >= 2, "{label}: spaced chunks: {evidence:?}");
    let span = chunks
        .last()
        .expect("last")
        .0
        .checked_sub(chunks.first().expect("first").0)
        .expect("monotonic");
    assert!(
        span >= std::time::Duration::from_millis(500),
        "{label}: span {span:?}: {evidence:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    joined
}

fn chat_drip_frames() -> Vec<String> {
    vec![
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"one\"},\"finish_reason\":null}]}\n\n".to_string(),
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\" two\"},\"finish_reason\":null}]}\n\n".to_string(),
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\ndata: [DONE]\n\n".to_string(),
    ]
}

/// Anthropic-compatible custom node streams live
/// (normalized incrementally to chat SSE).
#[tokio::test]
async fn anthropic_custom_stream_incremental_timing() {
    let frames = vec![
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"model\":\"model-a\",\"usage\":{\"input_tokens\":3}}}\n\n".to_string(),
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"one\"}}\n\n".to_string(),
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\" two\"}}\n\n".to_string(),
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".to_string(),
    ];
    let joined = drip_lane(
        "anthropic-custom",
        "/v1/chat/completions",
        r#"{"model":"mine/model-a","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
        frames,
        "anthropic-compatible",
        None,
        |_| {},
    )
    .await;
    assert!(joined.contains("one"), "{joined}");
    assert!(joined.contains(" two"), "{joined}");
    assert!(joined.trim_end().ends_with("data: [DONE]"), "{joined}");
}

/// `/v1/messages` streams live through the Anthropic
/// encoder.
#[tokio::test]
async fn messages_stream_incremental_timing() {
    let joined = drip_lane(
        "messages",
        "/v1/messages",
        r#"{"model":"mine/model-a","stream":true,"max_tokens":64,"messages":[{"role":"user","content":"hi"}]}"#,
        chat_drip_frames(),
        "openai-compatible",
        None,
        |_| {},
    )
    .await;
    assert!(joined.contains("message_start"), "{joined}");
    assert!(joined.contains("one"), "{joined}");
    assert!(joined.contains("message_stop"), "{joined}");
}

/// `/v1/responses` streams live through the Responses
/// encoder.
#[tokio::test]
async fn responses_stream_incremental_timing() {
    let joined = drip_lane(
        "responses",
        "/v1/responses",
        r#"{"model":"mine/model-a","stream":true,"input":"hi"}"#,
        chat_drip_frames(),
        "openai-compatible",
        None,
        |_| {},
    )
    .await;
    assert!(joined.contains("response.created"), "{joined}");
    assert!(joined.contains("one"), "{joined}");
    assert!(joined.contains("response.completed"), "{joined}");
}

/// Combo fallback member streams live.
#[tokio::test]
async fn combo_stream_incremental_timing() {
    let joined = drip_lane(
        "combo",
        "/v1/chat/completions",
        r#"{"model":"combo/mix","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
        chat_drip_frames(),
        "openai-compatible",
        None,
        |state| {
            state.stored.lock().expect("stored lock").combos.push(
                router_core::config_store::Combo {
                    name: "mix".to_string(),
                    models: vec!["mine/model-a".to_string()],
                },
            );
        },
    )
    .await;
    assert!(joined.contains("one"), "{joined}");
    assert!(joined.trim_end().ends_with("data: [DONE]"), "{joined}");
}

/// Guardrails-on (mask policy) still streams live
/// through the hold-back pipeline; the email split
/// across frames never reaches the client raw.
#[tokio::test]
async fn guardrails_stream_incremental_timing() {
    let long = "word ".repeat(400);
    let frames = vec![
        format!(
            "data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"{long}mail jane@exa\"}},\"finish_reason\":null}}]}}\n\n"
        ),
        format!(
            "data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{{\"index\":0,\"delta\":{{\"content\":\"mple.com {long}\"}},\"finish_reason\":null}}]}}\n\n"
        ),
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\" tail\"},\"finish_reason\":null}]}\n\n".to_string(),
        "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"model-a\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n".to_string(),
    ];
    let joined = drip_lane(
        "guardrails",
        "/v1/chat/completions",
        r#"{"model":"mine/model-a","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
        frames,
        "openai-compatible",
        Some(r#"{"guardrailsEnabled":true}"#),
        |state| {
            let mut guard = state.guardrails.lock().expect("guardrails lock");
            let store = guard.as_mut().expect("guardrails store");
            let mut policy = crate::guardrails::Policy {
                id: "p1".to_string(),
                tenant_id: crate::guardrails::TENANT.to_string(),
                scope: "global".to_string(),
                scope_id: String::new(),
                name: "probe".to_string(),
                enabled: true,
                config: r#"{"detectors":["pii"],"action":"mask"}"#.to_string(),
                created_at: String::new(),
                updated_at: String::new(),
            };
            store.create_policy(&mut policy, now_ms()).expect("policy");
        },
    )
    .await;
    assert!(!joined.contains("jane@example.com"), "{joined}");
    assert!(!joined.contains("jane@exa"), "{joined}");
    assert!(joined.trim_end().ends_with("data: [DONE]"), "{joined}");
}

/// Failed combo head is captured in request logs: a 401
/// head falling over to a 200 fallback records an error
/// leg for the head plus the ok main row (previously only
/// the winning attempt reached activity, so the failed
/// request left no trace). A terminal failure records its
/// error main row with the earlier leg attached.
#[tokio::test]
async fn combo_failed_head_recorded_as_error_leg() {
    let chat_ok = r#"{"id":"chatcmpl-1","object":"chat.completion","created":1,"model":"model-b","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#;
    let (base, _requests) = stub_upstream(vec![
        (
            401,
            "application/json",
            r#"{"error":{"message":"bad key"}}"#.to_string(),
        ),
        (200, "application/json", chat_ok.to_string()),
    ]);
    let dir = std::env::temp_dir().join(format!("custom-legs-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Mine",
            prefix: "mine",
            suffix: "mine1",
            keys: &["sk-first-123456"],
            bare: "model-a",
        },
    );
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Yours",
            prefix: "yours",
            suffix: "yours1",
            keys: &["sk-second-123456"],
            bare: "model-b",
        },
    );
    state
        .stored
        .lock()
        .expect("stored lock")
        .combos
        .push(router_core::config_store::Combo {
            name: "mix".to_string(),
            models: vec!["mine/model-a".to_string(), "yours/model-b".to_string()],
        });
    let (status, text, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/v1/chat/completions",
            Some(r#"{"model":"combo/mix","messages":[{"role":"user","content":"hi"}]}"#),
            None,
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let events = state
        .activity
        .lock()
        .expect("activity lock")
        .get_detail_events();
    assert_eq!(events.len(), 2, "{events:?}");
    let (leg, main) = (&events[0], &events[1]);
    assert_eq!(leg.status, "error");
    assert_eq!(leg.status_code, Some(401));
    assert!(leg.model.contains("model-a"), "{}", leg.model);
    assert!(leg.leg, "failed head is a leg row");
    assert!(
        leg.upstream_error.contains("bad key"),
        "{}",
        leg.upstream_error
    );
    assert_eq!(main.status, "ok");
    assert!(main.model.contains("model-b"), "{}", main.model);
    assert!(!main.leg);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Seed raw `disableFallback=true` (+ optional raw keys)
/// into the stored snapshot the forward path reads.
fn seed_disable_fallback(state: &AppState, extra: &[(&str, &str)]) {
    let mut stored = state.stored.lock().expect("stored lock");
    let raw = stored.raw.get_or_insert_with(Default::default);
    raw.insert("disableFallback".to_string(), b"true".to_vec());
    for (key, value) in extra {
        raw.insert(key.to_string(), value.as_bytes().to_vec());
    }
}

fn disable_test_state(tag: &str) -> (std::path::PathBuf, std::sync::Arc<AppState>) {
    let dir =
        std::env::temp_dir().join(format!("disable-{tag}-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    (dir, state)
}

/// Disable-fallback combo: stored head only. A
/// round-robin strategy with the rotation counter
/// already at 1 must not rotate the start member, the
/// counter must not advance, and the head's 429
/// surfaces with no second dial.
#[tokio::test]
async fn disable_fallback_combo_stored_head_only() {
    let chat_ok = r#"{"id":"chatcmpl-1","object":"chat.completion","created":1,"model":"model-b","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#;
    let (base, requests) = stub_upstream(vec![
        (
            429,
            "application/json",
            r#"{"error":{"message":"head quota"}}"#.to_string(),
        ),
        (200, "application/json", chat_ok.to_string()),
    ]);
    let (dir, state) = disable_test_state("combo");
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Mine",
            prefix: "mine",
            suffix: "mine1",
            keys: &["sk-first-123456"],
            bare: "model-a",
        },
    );
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Yours",
            prefix: "yours",
            suffix: "yours1",
            keys: &["<redacted>"],
            bare: "model-b",
        },
    );
    state
        .stored
        .lock()
        .expect("stored lock")
        .combos
        .push(router_core::config_store::Combo {
            name: "mix".to_string(),
            models: vec!["mine/model-a".to_string(), "yours/model-b".to_string()],
        });
    seed_disable_fallback(
        &state,
        &[("comboStrategies", r#"{"mix":{"strategy":"round-robin"}}"#)],
    );
    state
        .combo_rotation
        .lock()
        .expect("rotation lock")
        .insert("mix".to_string(), 1);
    let (status, text, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/v1/chat/completions",
            Some(r#"{"model":"combo/mix","messages":[{"role":"user","content":"hi"}]}"#),
            None,
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");
    assert!(text.contains("head quota"), "{text}");
    let seen = requests.lock().expect("requests");
    assert_eq!(seen.len(), 1, "exactly one dial: {seen:?}");
    assert!(
        seen[0].contains("model-a"),
        "stored head dialed: {}",
        seen[0]
    );
    assert_eq!(
        state.combo_rotation.lock().expect("rotation lock")["mix"],
        1,
        "rotation counter must not advance"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Disable-fallback custom: cross-provider fallback off,
/// intra-provider keys walk still runs — cooling first
/// connection is skipped, second serves.
#[tokio::test]
async fn disable_fallback_custom_intra_provider_walk_still_runs() {
    let chat_ok = r#"{"id":"chatcmpl-1","object":"chat.completion","created":1,"model":"model-a","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#;
    let (base, requests) = stub_upstream(vec![
        (
            429,
            "application/json",
            r#"{"error":{"message":"first quota"}}"#.to_string(),
        ),
        (200, "application/json", chat_ok.to_string()),
    ]);
    let (dir, state) = disable_test_state("custom");
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Mine",
            prefix: "mine",
            suffix: "mine1",
            keys: &["sk-first-123456", "<redacted>"],
            bare: "model-a",
        },
    );
    seed_disable_fallback(&state, &[]);
    let (status, text, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/v1/chat/completions",
            Some(r#"{"model":"mine/model-a","messages":[{"role":"user","content":"hi"}]}"#),
            None,
            &[],
            LO,
        ),
    )
    .await;
    let seen = requests.lock().expect("requests");
    assert_eq!(
        status,
        StatusCode::OK,
        "{text} dials={} first={}",
        seen.len(),
        seen.first().is_some_and(|r| r.contains("sk-first"))
    );
    assert_eq!(seen.len(), 2, "key1 then key2: {seen:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Synced-model delete = disabledModels exclusion keyed by
/// node id with bare id (the web write shape): absent from
/// /api/models + routable while the synced row still exists.
#[tokio::test]
async fn custom_synced_delete_exclusion_absent_from_models() {
    let (dir, state, node_id, _conn_id) = seed_custom_synced("delete-exclusion");
    let uri = format!("/api/models/disabled/{node_id}");
    let (status, text, _) = call_state(
        &state,
        TestCall::new("PUT", &uri, Some(r#"["model-a"]"#), None, &[], LO),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (_, text, _) = call_state(&state, TestCall::get("/api/models", None, LO)).await;
    assert!(!text.contains("mine/model-a"), "{text}");
    let (_, text, _) = call_state(&state, TestCall::get("/api/models/routable", None, LO)).await;
    assert!(!text.contains("mine/model-a"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

const CHAT_OK: &str = r#"{"id":"chatcmpl-1","object":"chat.completion","created":1,"model":"model-a","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#;

async fn custom_walk_case(
    tag: &str,
    responses: Vec<(u16, &'static str, String)>,
    disable_first: bool,
) -> (StatusCode, String, StubRequests, std::path::PathBuf) {
    let (base, requests) = stub_upstream(responses);
    let (dir, state) = disable_test_state(tag);
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Mine",
            prefix: "mine",
            suffix: "mine1",
            keys: &["sk-first-123456", "sk-second-123456"],
            bare: "model-a",
        },
    );
    if disable_first {
        let mut guard = state.providers.lock().expect("providers lock");
        let store = guard.as_mut().expect("providers store");
        let first = store
            .connections()
            .expect("connections")
            .into_iter()
            .min_by_key(|conn| conn.priority)
            .expect("first");
        let payload = json!({"isActive": 0});
        store
            .update_connection(
                &first.id,
                payload.as_object().expect("object"),
                true,
                now_ms(),
            )
            .expect("disable first");
    }
    let (status, text, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/v1/chat/completions",
            Some(r#"{"model":"mine/model-a","messages":[{"role":"user","content":"hi"}]}"#),
            None,
            &[],
            LO,
        ),
    )
    .await;
    (status, text, requests, dir)
}

#[tokio::test]
async fn custom_disabled_first_connection_never_dialed() {
    let (status, text, requests, dir) = custom_walk_case(
        "disabled-first",
        vec![(200, "application/json", CHAT_OK.to_string())],
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let seen = requests.lock().expect("requests");
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen[0].contains("sk-second-123456"), "{}", seen[0]);
    assert!(!seen[0].contains("sk-first"), "{}", seen[0]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn custom_429_first_advances_to_second() {
    let (status, text, requests, dir) = custom_walk_case(
        "429-first",
        vec![
            (
                429,
                "application/json",
                r#"{"error":{"message":"quota"}}"#.to_string(),
            ),
            (200, "application/json", CHAT_OK.to_string()),
        ],
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let seen = requests.lock().expect("requests");
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(seen[0].contains("sk-first-123456"), "{}", seen[0]);
    assert!(seen[1].contains("sk-second-123456"), "{}", seen[1]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn custom_404_first_advances_400_terminal() {
    let (status, text, requests, dir) = custom_walk_case(
        "404-first",
        vec![
            (
                404,
                "application/json",
                r#"{"error":{"message":"model not found"}}"#.to_string(),
            ),
            (200, "application/json", CHAT_OK.to_string()),
        ],
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "404 must advance: {text}");
    assert_eq!(requests.lock().expect("requests").len(), 2);
    let _ = std::fs::remove_dir_all(&dir);

    let (status, _text, requests, dir) = custom_walk_case(
        "400-terminal",
        vec![
            (
                400,
                "application/json",
                r#"{"error":{"message":"bad request"}}"#.to_string(),
            ),
            (200, "application/json", CHAT_OK.to_string()),
        ],
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(requests.lock().expect("requests").len(), 1, "400 terminal");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Device: first key limited, second not — request must
/// fail over in order without manual reorder, whatever
/// shape the limit takes (402 credits, quota-shaped 400,
/// 200 error envelope). Plain 400 stays terminal (above).
#[tokio::test]
async fn custom_limit_first_advances_to_second() {
    for (tag, first) in [
        (
            "402-first",
            (
                402,
                "application/json",
                r#"{"error":{"message":"insufficient credits"}}"#.to_string(),
            ),
        ),
        (
            "400-quota-first",
            (
                400,
                "application/json",
                r#"{"error":{"code":"insufficient_quota","message":"quota exceeded for this key"}}"#
                    .to_string(),
            ),
        ),
        (
            "200-envelope-first",
            (
                200,
                "application/json",
                r#"{"error":{"code":"rate_limit_exceeded","message":"rate limit reached"}}"#
                    .to_string(),
            ),
        ),
    ] {
        let (status, text, requests, dir) = custom_walk_case(
            tag,
            vec![first, (200, "application/json", CHAT_OK.to_string())],
            false,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{tag} must advance: {text}");
        let seen = requests.lock().expect("requests");
        assert_eq!(seen.len(), 2, "{tag}: {seen:?}");
        assert!(seen[0].contains("sk-first-123456"), "{tag}: {}", seen[0]);
        assert!(seen[1].contains("sk-second-123456"), "{tag}: {}", seen[1]);
        drop(seen);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Streaming (omp) intra-provider failover: key1 429 ->
/// key2 stream, even with disableFallback on (that setting
/// stops cross-provider/model fallback only, never the
/// keys/accounts walk inside one provider).
#[tokio::test]
async fn custom_stream_intra_provider_failover_under_disable_fallback() {
    let sse = "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"model-a\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\ndata: [DONE]\n\n";
    for (tag, disable) in [("stream-intra", false), ("stream-intra-disable", true)] {
        let (base, requests) = stub_upstream(vec![
            (
                429,
                "application/json",
                r#"{"error":{"message":"quota"}}"#.to_string(),
            ),
            (200, "text/event-stream", sse.to_string()),
        ]);
        let (dir, state) = disable_test_state(tag);
        seed_custom_node(
            &state,
            &base,
            &SeedNode {
                node_type: "openai-compatible",
                name: "Mine",
                prefix: "mine",
                suffix: "mine1",
                keys: &["sk-first-123456", "sk-second-123456"],
                bare: "model-a",
            },
        );
        if disable {
            seed_disable_fallback(&state, &[]);
        }
        let (status, text, _) = call_state(&state, TestCall::new(
            "POST", "/v1/chat/completions",
            Some(r#"{"model":"mine/model-a","stream":true,"messages":[{"role":"user","content":"hi"}]}"#),
            None, &[], LO,
        )).await;
        assert_eq!(status, StatusCode::OK, "{tag}: {text}");
        let seen = requests.lock().expect("requests");
        assert_eq!(seen.len(), 2, "{tag}: {seen:?}");
        assert!(seen[0].contains("sk-first-123456"), "{tag}");
        assert!(seen[1].contains("sk-second-123456"), "{tag}");
        drop(seen);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Zen/Kilo disabled in connectionState: dispatch refuses
/// before any dial, combo failover advances to custom.
#[tokio::test]
async fn zen_kilo_disabled_zero_dials_combo_advances() {
    let (base, requests) = stub_upstream(vec![(200, "application/json", CHAT_OK.to_string())]);
    let (dir, state) = disable_test_state("zen-kilo-disabled");
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Mine",
            prefix: "mine",
            suffix: "mine1",
            keys: &["sk-first-123456"],
            bare: "model-a",
        },
    );
    {
        let mut stored = state.stored.lock().expect("stored lock");
        let raw = stored.raw.get_or_insert_with(Default::default);
        raw.insert(
            "connectionState".to_string(),
            br#"{"opencode":{"isActive":false},"kilocode":{"isActive":false}}"#.to_vec(),
        );
        stored.combos.push(router_core::config_store::Combo {
            name: "mix".to_string(),
            models: vec!["big-pickle".to_string(), "mine/model-a".to_string()],
        });
    }
    let (status, text, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/v1/chat/completions",
            Some(r#"{"model":"combo/mix","messages":[{"role":"user","content":"hi"}]}"#),
            None,
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "failover advances past disabled zen: {text}"
    );
    let seen = requests.lock().expect("requests");
    assert_eq!(seen.len(), 1, "only custom dialed: {seen:?}");
    assert!(seen[0].contains("sk-first-123456"), "{}", seen[0]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn provider_strategy_round_robin_rotates_custom_start() {
    let (base, requests) = stub_upstream(vec![
        (200, "application/json", CHAT_OK.to_string()),
        (200, "application/json", CHAT_OK.to_string()),
        (200, "application/json", CHAT_OK.to_string()),
    ]);
    let (dir, state) = disable_test_state("rr-custom");
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Mine",
            prefix: "mine",
            suffix: "mine1",
            keys: &["sk-first-123456", "sk-second-123456"],
            bare: "model-a",
        },
    );
    {
        let mut stored = state.stored.lock().expect("stored lock");
        let raw = stored.raw.get_or_insert_with(Default::default);
        raw.insert(
            "providerStrategies".to_string(),
            br#"{"mine":{"fallbackStrategy":"round-robin","stickyRoundRobinLimit":2}}"#.to_vec(),
        );
    }
    for _ in 0..3 {
        let (status, text, _) = call_state(
            &state,
            TestCall::new(
                "POST",
                "/v1/chat/completions",
                Some(r#"{"model":"mine/model-a","messages":[{"role":"user","content":"hi"}]}"#),
                None,
                &[],
                LO,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{text}");
    }
    let seen = requests.lock().expect("requests");
    assert_eq!(seen.len(), 3, "{seen:?}");
    assert!(
        seen[0].contains("sk-first-123456"),
        "sticky slot 1: {}",
        seen[0]
    );
    assert!(
        seen[1].contains("sk-first-123456"),
        "sticky holds: {}",
        seen[1]
    );
    assert!(seen[2].contains("sk-second-123456"), "rotates: {}", seen[2]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Disable-fallback dead head: stored combo head is
/// unresolvable — its error surfaces, second member
/// is never dialed.
#[tokio::test]
async fn disable_fallback_dead_head_surfaces_no_second_dial() {
    let chat_ok = r#"{"id":"chatcmpl-1","object":"chat.completion","created":1,"model":"model-b","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#;
    let (base, requests) = stub_upstream(vec![(200, "application/json", chat_ok.to_string())]);
    let (dir, state) = disable_test_state("dead-head");
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Yours",
            prefix: "yours",
            suffix: "yours1",
            keys: &["sk-second-123456"],
            bare: "model-b",
        },
    );
    state
        .stored
        .lock()
        .expect("stored lock")
        .combos
        .push(router_core::config_store::Combo {
            name: "mix".to_string(),
            models: vec!["dead/model-x".to_string(), "yours/model-b".to_string()],
        });
    seed_disable_fallback(&state, &[]);
    let (status, text, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/v1/chat/completions",
            Some(r#"{"model":"combo/mix","messages":[{"role":"user","content":"hi"}]}"#),
            None,
            &[],
            LO,
        ),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "{text}");
    assert!(text.contains("dead/model-x"), "head named: {text}");
    assert_eq!(
        requests.lock().expect("requests").len(),
        0,
        "second member never dialed"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Disable-fallback connect failure: exactly one dial
/// (accept-and-drop upstream counts dials), no redial.
#[tokio::test]
async fn disable_fallback_custom_connect_failure_one_dial() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let accepts = std::sync::Arc::new(std::sync::Mutex::new(0usize));
    let counter = accepts.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stream.is_err() {
                return;
            }
            *counter.lock().expect("counter") += 1;
            // Drop at once: pre-response connect failure.
        }
    });
    let base = format!("http://{addr}/v1");
    let (dir, state) = disable_test_state("connect");
    seed_custom_node(
        &state,
        &base,
        &SeedNode {
            node_type: "openai-compatible",
            name: "Mine",
            prefix: "mine",
            suffix: "mine1",
            keys: &["sk-first-123456"],
            bare: "model-a",
        },
    );
    seed_disable_fallback(&state, &[]);
    let (status, text, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/v1/chat/completions",
            Some(r#"{"model":"mine/model-a","messages":[{"role":"user","content":"hi"}]}"#),
            None,
            &[],
            LO,
        ),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "{text}");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert_eq!(
        *accepts.lock().expect("accepts"),
        1,
        "exactly one dial under disableFallback"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn provider_strategy_rotates_qoder_minimax_zen_kilo_keys() {
    let (dir, state) = disable_test_state("rr-lanes");
    {
        let mut stored = state.stored.lock().expect("stored lock");
        let raw = stored.raw.get_or_insert_with(Default::default);
        raw.insert(
            "providerStrategies".to_string(),
            br#"{"qoder":{"fallbackStrategy":"round-robin"},"minimax-code":{"fallbackStrategy":"round-robin","stickyRoundRobinLimit":2},"opencode":{"fallbackStrategy":"round-robin"},"kilocode":{"fallbackStrategy":"round-robin"}}"#.to_vec(),
        );
    }
    let order = |provider: &str, disable: bool| {
        crate::forward::send::strategy_ordered(
            &state,
            provider,
            vec!["a".to_string(), "b".to_string()],
            disable,
        )
    };
    // disableFallback pins first, counter untouched.
    assert_eq!(order("qoder", true), ["a", "b"]);
    assert_eq!(order("qoder", false), ["a", "b"]);
    assert_eq!(order("qoder", false), ["b", "a"], "qoder rotates");
    // Sticky limit 2: two a-starts, then b.
    assert_eq!(order("minimax-code", false), ["a", "b"]);
    assert_eq!(order("minimax-code", false), ["a", "b"]);
    assert_eq!(
        order("minimax-code", false),
        ["b", "a"],
        "minimax sticky rotates"
    );
    assert_eq!(order("opencode", false), ["a", "b"]);
    assert_eq!(order("opencode", false), ["b", "a"], "zen key rotates");
    assert_eq!(order("kilocode", false), ["a", "b"]);
    assert_eq!(order("kilocode", false), ["b", "a"], "kilo key rotates");
    // Per-lane keys: a sibling lane's strategy never
    // rotates this lane (qoder-cn != qoder, buddy lanes
    // isolated, minimax global != cn).
    for lane in [
        "qoder-cn",
        "qoder-team",
        "minimax-code-global",
        "workbuddy",
        "codebuddy-cn",
        "codebuddy-intl",
    ] {
        assert_eq!(order(lane, false), ["a", "b"], "{lane} first");
        assert_eq!(
            order(lane, false),
            ["a", "b"],
            "{lane} must not rotate on sibling strategy"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
