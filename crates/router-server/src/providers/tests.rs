use serde_json::{Map, Value, json};

use super::{Store, check_base_url, dns_answers_allowed};

fn payload(value: &Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

fn temp_dir(label: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "providers-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn vault() -> router_core::vault::Vault {
    router_core::vault::Vault::new([7u8; 32])
}

#[test]
fn node_connection_crud_sealed_and_conflicts() {
    let dir = temp_dir("crud");
    let mut store = Store::open(&dir, vault()).expect("open");
    let node = store
        .create_node(
            &payload(&json!({
                "name": "My Provider", "prefix": "mine",
                "baseUrl": "https://example.com/v1/", "urlSuffix": "mine1"
            })),
            false,
            1_700_000_000_000,
        )
        .expect("create node");
    assert_eq!(node.id, "openai-compatible-chat-mine1");
    assert_eq!(node.base_url, "https://example.com/v1");
    // Prefix + name conflicts are 409 coded.
    let clash = store
        .create_node(
            &payload(&json!({ "name": "Other", "prefix": "MINE" })),
            false,
            0,
        )
        .expect_err("prefix clash");
    assert_eq!(clash.status, 409);
    assert_eq!(clash.body["code"], "PREFIX_CONFLICT");
    let reserved = store
        .create_node(
            &payload(&json!({ "name": "Other", "prefix": "opencode" })),
            false,
            0,
        )
        .expect_err("reserved");
    assert_eq!(reserved.status, 409);
    let conn = store
        .create_connection(
            &payload(&json!({
                "provider": node.id, "name": "main",
                "apiKey": "sk-secret-value-1234567890"
            })),
            false,
            1_700_000_000_000,
        )
        .expect("create connection");
    assert!(conn.is_active);
    assert!(!conn.key_display.contains("secret-value"));
    assert_eq!(
        store.connection_key(&conn.id).expect("open key"),
        Some("sk-secret-value-1234567890".to_string())
    );
    // Duplicate key + name conflicts.
    let dup = store
        .create_connection(
            &payload(&json!({
                "provider": node.id, "name": "second",
                "apiKey": "sk-secret-value-1234567890"
            })),
            false,
            0,
        )
        .expect_err("duplicate");
    assert_eq!(dup.body["code"], "duplicate");
    let name_clash = store
        .create_connection(
            &payload(
                &json!({ "provider": node.id, "name": "MAIN", "apiKey": "sk-other-123456789" }),
            ),
            false,
            0,
        )
        .expect_err("name clash");
    assert_eq!(name_clash.body["code"], "PROVIDER_NAME_CONFLICT");
    // No plaintext secret in DB bytes.
    let bytes = std::fs::read(Store::db_path(&dir)).expect("db bytes");
    assert!(
        !bytes.windows(12).any(|window| window == b"secret-value"),
        "plaintext secret in providers.sqlite3"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(Store::db_path(&dir))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // Blank-key update preserves; delete-last returns node.
    let updated = store
        .update_connection(
            &conn.id,
            &payload(&json!({ "name": "main", "isActive": false })),
            false,
            0,
        )
        .expect("update");
    assert!(!updated.is_active);
    assert_eq!(
        store.connection_key(&conn.id).expect("key kept"),
        Some("sk-secret-value-1234567890".to_string())
    );
    let pruned = store.delete_connection(&conn.id).expect("delete");
    assert_eq!(pruned.map(|node| node.prefix), Some("mine".to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn anthropic_node_and_private_guard() {
    let dir = temp_dir("anthropic");
    let mut store = Store::open(&dir, vault()).expect("open");
    let node = store
        .create_node(
            &payload(&json!({
                "name": "Claude-ish", "type": "anthropic-compatible",
                "baseUrl": "https://api.example.com/v1/messages"
            })),
            false,
            0,
        )
        .expect("anthropic node");
    assert!(node.id.starts_with("anthropic-compatible-"));
    assert_eq!(node.base_url, "https://api.example.com/v1");
    assert_ne!(node.prefix, "");
    // Metadata always blocked, even with opt-in + auth.
    assert!(check_base_url("http://169.254.169.254/", true, true).is_err());
    assert!(check_base_url("http://metadata.google.internal/", true, true).is_err());
    // Private needs flag AND auth.
    assert!(check_base_url("http://127.0.0.1:11434/v1", false, true).is_err());
    assert!(check_base_url("http://127.0.0.1:11434/v1", true, false).is_err());
    assert!(check_base_url("http://127.0.0.1:11434/v1", true, true).is_ok());
    let refused = store
        .create_node(
            &payload(&json!({
                "name": "Local", "prefix": "local",
                "baseUrl": "http://127.0.0.1:11434/v1"
            })),
            true,
            0,
        )
        .expect_err("private refused without flag");
    assert_eq!(refused.status, 400);
    let local = store
        .create_node(
            &payload(&json!({
                "name": "Local", "prefix": "local",
                "baseUrl": "http://127.0.0.1:11434/v1",
                "allowPrivateNetworking": true
            })),
            true,
            0,
        )
        .expect("private with flag+auth");
    let conn = store
        .create_connection(
            &payload(&json!({ "provider": local.id, "name": "ollama" })),
            true,
            0,
        )
        .expect_err("connection needs its own flag");
    assert_eq!(conn.status, 400);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_vault_refuses_key_and_wrong_master_fails_closed() {
    let dir = temp_dir("vault");
    let mut store = Store::open(&dir, router_core::vault::Vault::disabled()).expect("open");
    let node = store
        .create_node(&payload(&json!({ "name": "P", "prefix": "p1" })), false, 0)
        .expect("node");
    let refused = store
        .create_connection(
            &payload(&json!({ "provider": node.id, "apiKey": "sk-123456789012345" })),
            false,
            0,
        )
        .expect_err("no vault");
    assert_eq!(refused.status, 400);
    drop(store);
    let mut store = Store::open(&dir, vault()).expect("reopen");
    let conn = store
        .create_connection(
            &payload(&json!({ "provider": node.id, "apiKey": "sk-123456789012345" })),
            false,
            0,
        )
        .expect("sealed");
    drop(store);
    let store = Store::open(&dir, router_core::vault::Vault::new([9u8; 32])).expect("wrong master");
    let error = store.connection_key(&conn.id).expect_err("fail closed");
    assert_eq!(error.status, 503);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn embedding_node_type_prefix_required_api_type_normalized() {
    let dir = temp_dir("embedding");
    let mut store = Store::open(&dir, vault()).expect("open");
    // UI shape: type custom-embedding, no apiType, prefix required.
    let missing = store
        .create_node(
            &payload(&json!({ "name": "Voyage", "type": "custom-embedding" })),
            false,
            0,
        )
        .expect_err("prefix required");
    assert_eq!(missing.status, 400);
    let node = store
        .create_node(
            &payload(&json!({
                "name": "Voyage", "type": "custom-embedding",
                "prefix": "voy", "urlSuffix": "voy1",
                "baseUrl": "https://example.com/v1"
            })),
            false,
            1_700_000_000_000,
        )
        .expect("create embedding node");
    assert_eq!(node.id, "custom-embedding-voy1");
    assert_eq!(node.api_type, "embedding");
    // apiType spelling normalizes to the same family.
    let other = store
        .create_node(
            &payload(&json!({
                "name": "Other Embed", "apiType": "embedding",
                "prefix": "oemb", "urlSuffix": "oemb1",
                "baseUrl": "https://example.com/v1"
            })),
            false,
            0,
        )
        .expect("apiType embedding");
    assert_eq!(other.node_type, "custom-embedding");
    assert_eq!(other.id, "custom-embedding-oemb1");
}

#[test]
fn builtin_registry_spellings_and_endpoints() {
    use super::builtin::{builtin, normalize_model_id};
    assert_eq!(builtin("gemini").map(|r| r.id), Some("gemini"));
    assert_eq!(builtin("google").map(|r| r.id), Some("gemini"));
    assert_eq!(builtin("tokenharbor").map(|r| r.id), Some("tokenharbor"));
    assert!(builtin("kiro").is_none());
    assert_eq!(
        builtin("gemini").expect("gemini").models_url(),
        "https://generativelanguage.googleapis.com/v1beta/openai/models"
    );
    assert_eq!(
        builtin("tokenharbor").expect("th").models_url(),
        "https://tokenharbor.ai/v1/models"
    );
    assert_eq!(
        normalize_model_id("gemini", "models/gemini-2.5-flash"),
        "gemini-2.5-flash"
    );
    assert_eq!(
        normalize_model_id("tokenharbor", "deepseek-v4.1-flash:free"),
        "deepseek-v4.1-flash:free"
    );
}

#[test]
fn builtin_gemini_tokenharbor_seed_seal_and_lock() {
    let dir = temp_dir("builtin");
    let mut store = Store::open(&dir, vault()).expect("open");
    // Connection create seeds the internal node.
    let conn = store
        .create_connection(
            &payload(&json!({
                "provider": "google", "name": "main",
                "apiKey": "AIza-stub-secret-1234"
            })),
            false,
            1_700_000_000_000,
        )
        .expect("gemini connection");
    let node = store
        .node("openai-compatible-chat-gemini")
        .expect("node read")
        .expect("seeded node");
    assert_eq!(node.prefix, "gemini");
    assert_eq!(
        node.base_url,
        "https://generativelanguage.googleapis.com/v1beta/openai"
    );
    // Row reports catalog id, key masked + sealed.
    let view = conn.view(&node);
    assert_eq!(view["provider"], "gemini");
    assert!(!view.to_string().contains("stub-secret"));
    assert_eq!(
        store.connection_key(&conn.id).expect("open key"),
        Some("AIza-stub-secret-1234".to_string())
    );
    // TokenHarbor seeds the same way.
    let th = store
        .create_connection(
            &payload(&json!({
                "provider": "tokenharbor", "name": "main",
                "apiKey": "thk_live_stubsecret5678"
            })),
            false,
            1_700_000_000_000,
        )
        .expect("tokenharbor connection");
    let th_node = store
        .node(&th.node_id)
        .expect("node read")
        .expect("th node");
    assert_eq!(th_node.base_url, "https://tokenharbor.ai/v1");
    assert_eq!(th.view(&th_node)["provider"], "tokenharbor");
    // Repoint base_url (operator proxy): prefix locked,
    // re-seed on next create keeps the override.
    let (moved, _) = store
        .update_node(
            &node.id,
            &payload(&json!({
                "name": node.name, "prefix": "gemini",
                "baseUrl": "https://proxy.example.com/v1beta/openai"
            })),
            false,
            1_700_000_001_000,
        )
        .expect("repoint base");
    assert_eq!(moved.base_url, "https://proxy.example.com/v1beta/openai");
    let locked = store
        .update_node(
            &node.id,
            &payload(&json!({ "name": node.name, "prefix": "goog" })),
            false,
            0,
        )
        .expect_err("prefix locked");
    assert_eq!(locked.status, 409);
    let second = store
        .create_connection(
            &payload(&json!({
                "provider": "gemini", "name": "second",
                "apiKey": "AIza-stub-secret-9999"
            })),
            false,
            1_700_000_002_000,
        )
        .expect("second gemini connection");
    assert_eq!(second.node_id, node.id);
    assert_eq!(
        store.node(&node.id).expect("read").expect("node").base_url,
        "https://proxy.example.com/v1beta/openai",
        "re-seed must not reset operator base_url"
    );
    // User node cannot claim the reserved prefix.
    let reserved = store
        .create_node(
            &payload(&json!({ "name": "Fake", "prefix": "tokenharbor" })),
            false,
            0,
        )
        .expect_err("reserved prefix");
    assert_eq!(reserved.status, 409);
}

#[test]
fn builtin_host_fake_ip_dns_allowed_repointed_blocked() {
    // Harry: TokenHarbor all/free sync "URL not allowed"
    // — device fake-IP DNS answers for the registry host.
    for ip in ["198.18.238.224", "100.64.0.1", "10.0.0.5"] {
        assert!(
            dns_answers_allowed(
                "https://tokenharbor.ai/v1",
                "tokenharbor.ai",
                &[ip.to_string()],
                false,
                false
            )
            .is_ok(),
            "{ip}"
        );
    }
    // Metadata answer blocked even for the registry host.
    assert!(
        dns_answers_allowed(
            "https://tokenharbor.ai/v1",
            "tokenharbor.ai",
            &["169.254.169.254".to_string()],
            false,
            false
        )
        .is_err()
    );
    // Repointed node keeps full SSRF answer check.
    assert!(
        dns_answers_allowed(
            "https://mirror.example/v1",
            "mirror.example",
            &["10.0.0.5".to_string()],
            false,
            false
        )
        .is_err()
    );
    assert!(
        dns_answers_allowed(
            "http://tokenharbor.ai/v1",
            "tokenharbor.ai",
            &["10.0.0.5".to_string()],
            false,
            false
        )
        .is_err()
    );
}
