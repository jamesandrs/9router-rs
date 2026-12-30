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
