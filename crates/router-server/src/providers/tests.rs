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
    for (id, url) in [
        ("openai", "https://api.openai.com/v1/models"),
        ("anthropic", "https://api.anthropic.com/v1/models"),
        ("openrouter", "https://openrouter.ai/api/v1/models"),
    ] {
        assert_eq!(builtin(id).expect(id).models_url(), url);
    }
    assert_eq!(builtin("or").map(|r| r.id), Some("openrouter"));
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

#[test]
fn builtin_cf_glm_ollama_registry_and_slash_ids() {
    use super::builtin::{
        builtin, cloudflare_base_url, effective_base_url, normalize_model_id, static_model_defs,
        valid_account_id,
    };
    assert_eq!(builtin("cf").map(|r| r.id), Some("cf"));
    assert_eq!(builtin("cloudflare-ai").map(|r| r.id), Some("cf"));
    assert_eq!(
        builtin("glm").map(|r| r.base_url),
        Some("https://api.z.ai/api/coding/paas/v4")
    );
    assert_eq!(builtin("ollama-cloud").map(|r| r.id), Some("ollama"));
    assert_eq!(
        builtin("ollama").map(|r| r.base_url),
        Some("https://ollama.com/v1")
    );
    // Slash/colon ids pass normalization byte-exact:
    // routing strips only the first prefix segment.
    assert_eq!(
        normalize_model_id("cf", "@cf/meta/llama-3.3-70b-instruct-fp8-fast"),
        "@cf/meta/llama-3.3-70b-instruct-fp8-fast"
    );
    assert_eq!(normalize_model_id("ollama", "qwen3:32b"), "qwen3:32b");
    let published = "cf/@cf/meta/llama-3.3-70b-instruct-fp8-fast";
    assert_eq!(
        published.strip_prefix("cf/"),
        Some("@cf/meta/llama-3.3-70b-instruct-fp8-fast")
    );
    assert_eq!(
        "ollama/qwen3:32b".strip_prefix("ollama/"),
        Some("qwen3:32b")
    );
    // Account id validation + exact template splice.
    assert!(valid_account_id("0123456789abcdef0123456789abcdef"));
    assert!(!valid_account_id("short"));
    assert!(!valid_account_id("../../evil.example"));
    assert!(!valid_account_id("abc def123456"));
    assert_eq!(
        cloudflare_base_url("0123456789abcdef0123456789abcdef").expect("cf base"),
        "https://api.cloudflare.com/client/v4/accounts/0123456789abcdef0123456789abcdef/ai/v1"
    );
    assert!(cloudflare_base_url("").is_err());
    // GLM static fallback: exactly the plan models.
    let glm = static_model_defs(builtin("glm").expect("glm"));
    let ids: Vec<&str> = glm.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["glm-5.4", "glm-5.3", "glm-5.3-flash"]);
    assert!(
        glm.iter()
            .all(|m| m.reasoning && m.paid && m.source == "glm")
    );
    assert!(glm[0].input.iter().any(|i| i == "image"));
    assert!(!glm[1].input.iter().any(|i| i == "image"));
    assert!(glm[2].input.iter().any(|i| i == "image"));
    let _ = effective_base_url;
}

#[test]
fn builtin_cf_account_per_connection_and_migration() {
    let dir = temp_dir("cf");
    // Pre-accountId store shape, then reopen: the
    // migration adds the column, old rows read ''.
    {
        let mut store = Store::open(&dir, vault()).expect("open");
        store
            .create_connection(
                &payload(&json!({
                    "provider": "ollama", "name": "main",
                    "apiKey": "ollama-stub-secret-1234"
                })),
                false,
                1_700_000_000_000,
            )
            .expect("ollama connection");
        store
            .conn
            .execute_batch("ALTER TABLE connections DROP COLUMN accountId;")
            .expect("drop column to simulate old store");
    }
    let mut store = Store::open(&dir, vault()).expect("reopen migrates");
    let ollama = &store.connections().expect("connections")[0];
    assert_eq!(ollama.account_id, "");
    let ollama_node = store.node(&ollama.node_id).expect("read").expect("node");
    assert_eq!(ollama_node.base_url, "https://ollama.com/v1");
    assert_eq!(ollama.view(&ollama_node)["provider"], "ollama");
    // Cloudflare without / with a bad account id: 400.
    for bad in [
        json!({ "provider": "cf", "name": "main", "apiKey": "cf-stub-secret-1234" }),
        json!({
            "provider": "cloudflare-ai", "name": "main",
            "apiKey": "cf-stub-secret-1234",
            "providerSpecificData": { "accountId": "../../evil" }
        }),
    ] {
        let refused = store
            .create_connection(&payload(&bad), false, 0)
            .expect_err("cf needs valid account id");
        assert_eq!(refused.status, 400);
    }
    let cf = store
        .create_connection(
            &payload(&json!({
                "provider": "cf", "name": "main",
                "apiKey": "cf-stub-secret-1234",
                "providerSpecificData": {
                    "accountId": "0123456789abcdef0123456789abcdef"
                }
            })),
            false,
            1_700_000_000_000,
        )
        .expect("cf connection");
    assert_eq!(cf.account_id, "0123456789abcdef0123456789abcdef");
    let cf_node = store.node(&cf.node_id).expect("read").expect("cf node");
    assert_eq!(
        cf_node.base_url,
        "https://api.cloudflare.com/client/v4/accounts/{accountId}/ai/v1"
    );
    let view = cf.view(&cf_node);
    assert_eq!(view["provider"], "cf");
    assert_eq!(
        view["providerSpecificData"]["accountId"],
        "0123456789abcdef0123456789abcdef"
    );
    assert_eq!(
        view["providerSpecificData"]["baseUrl"],
        "https://api.cloudflare.com/client/v4/accounts/0123456789abcdef0123456789abcdef/ai/v1"
    );
    assert_eq!(
        super::builtin::effective_base_url(&cf_node, &cf).expect("effective"),
        "https://api.cloudflare.com/client/v4/accounts/0123456789abcdef0123456789abcdef/ai/v1"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn builtin_glm_ollama_seed_and_reserved_prefixes() {
    let dir = temp_dir("glm-ollama");
    let mut store = Store::open(&dir, vault()).expect("open");
    // GLM seeds with the coding endpoint.
    let glm = store
        .create_connection(
            &payload(&json!({
                "provider": "glm", "name": "main",
                "apiKey": "glm-stub-secret-1234"
            })),
            false,
            1_700_000_000_000,
        )
        .expect("glm connection");
    let glm_node = store.node(&glm.node_id).expect("read").expect("glm node");
    assert_eq!(glm_node.base_url, "https://api.z.ai/api/coding/paas/v4");
    assert_eq!(glm.view(&glm_node)["provider"], "glm");
    // Reserved prefixes stay reserved.
    for prefix in ["cf", "glm", "ollama"] {
        let reserved = store
            .create_node(
                &payload(&json!({ "name": "Fake", "prefix": prefix })),
                false,
                0,
            )
            .expect_err("reserved prefix");
        assert_eq!(reserved.status, 409, "{prefix}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn builtin_cf_second_account_update_and_base_lock() {
    let dir = temp_dir("cf2");
    let mut store = Store::open(&dir, vault()).expect("open");
    let cf = store
        .create_connection(
            &payload(&json!({
                "provider": "cf", "name": "main",
                "apiKey": "cf-stub-secret-1234",
                "accountId": "0123456789abcdef0123456789abcdef"
            })),
            false,
            1_700_000_000_000,
        )
        .expect("cf connection");
    let cf_node = store.node(&cf.node_id).expect("read").expect("cf node");
    // Second account on the same node: per-connection.
    let cf2 = store
        .create_connection(
            &payload(&json!({
                "provider": "cf", "name": "second",
                "apiKey": "cf-stub-secret-5678",
                "accountId": "fedcba9876543210fedcba9876543210"
            })),
            false,
            1_700_000_001_000,
        )
        .expect("cf second account");
    assert_eq!(cf2.node_id, cf.node_id);
    assert_ne!(cf2.account_id, cf.account_id);
    // Update replaces a sent account id, preserves on blank.
    let moved = store
        .update_connection(
            &cf.id,
            &payload(&json!({
                "name": "main",
                "providerSpecificData": { "accountId": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
            })),
            false,
            0,
        )
        .expect("update account");
    assert_eq!(moved.account_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let kept = store
        .update_connection(&cf.id, &payload(&json!({ "name": "main" })), false, 0)
        .expect("blank preserves");
    assert_eq!(kept.account_id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    // Node base locked to the template; rename-only ok.
    let repoint = store
        .update_node(
            &cf_node.id,
            &payload(&json!({
                "name": cf_node.name, "prefix": "cf",
                "baseUrl": "https://evil.example/v1"
            })),
            false,
            0,
        )
        .expect_err("cf base locked");
    assert_eq!(repoint.status, 409);
    let (renamed, _) = store
        .update_node(
            &cf_node.id,
            &payload(&json!({ "name": "Cloudflare Workers AI" })),
            false,
            0,
        )
        .expect("rename only");
    assert_eq!(renamed.base_url, cf_node.base_url);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn builtin_ollama_local_keyless_locked_matrix() {
    use super::builtin::{
        OLLAMA_LOCAL_BASE, builtin, effective_base_url, normalize_model_id, synced_model_paid,
    };
    let row = builtin("ollama-local").expect("ollama-local row");
    assert!(row.keyless_local);
    assert_eq!(row.category, "free");
    assert_eq!(row.base_url, OLLAMA_LOCAL_BASE);
    assert_eq!(normalize_model_id("ollama-local", "qwen3:32b"), "qwen3:32b");
    assert!(!synced_model_paid(Some(row), "qwen3:32b", true));
    assert!(synced_model_paid(builtin("ollama"), "qwen3:32b", true));
    assert!(!synced_model_paid(None, "m:free", true));

    let dir = temp_dir("ollama-local");
    let mut store = Store::open(&dir, vault()).expect("open");
    for (allow, auth) in [(false, true), (true, false), (false, false)] {
        let body = json!({"provider": "ollama-local", "name": "local",
            "allowPrivateNetworking": allow});
        let refused = store
            .create_connection(&payload(&body), auth, 0)
            .expect_err("gate matrix");
        assert_eq!(refused.status, 400, "allow={allow} auth={auth}");
    }
    for base in ["http://192.168.1.10:11434/v1", "http://127.0.0.1:9999/v1"] {
        let body = json!({"provider": "ollama-local", "name": "local",
            "allowPrivateNetworking": true, "providerSpecificData": {"baseUrl": base}});
        let refused = store
            .create_connection(&payload(&body), true, 0)
            .expect_err("client base refused");
        assert_eq!(refused.status, 400, "{base}");
    }
    // Keyless create: active, sent key ignored/not stored.
    let body = json!({"provider": "ollama-local", "name": "local",
        "apiKey": "should-not-be-stored-1234", "allowPrivateNetworking": true});
    let conn = store
        .create_connection(&payload(&body), true, 1_700_000_000_000)
        .expect("keyless create");
    assert!(conn.is_active, "keyless connection active on create");
    assert!(conn.allow_private_networking);
    assert_eq!(conn.key_display, "");
    assert_eq!(store.connection_key(&conn.id).expect("key"), None);
    let node = store.node(&conn.node_id).expect("read").expect("node");
    assert_eq!(node.prefix, "ollama-local");
    assert_eq!(node.base_url, OLLAMA_LOCAL_BASE);
    assert_eq!(conn.view(&node)["provider"], "ollama-local");
    assert_eq!(conn.view(&node)["isActive"], 1);
    assert_eq!(
        effective_base_url(&node, &conn).as_deref(),
        Ok(OLLAMA_LOCAL_BASE)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn builtin_ovh_live_listing_shaping() {
    use super::builtin::{ovh_live_models, ovh_non_chat};
    // Live listing shaping: non-chat + contextless
    // drop, seeded caps with live context winning,
    // unknown chat row keeps listing paid flag
    // (keyed-only paid; anonymous merge clears it).
    for non_chat in [
        "bge-m3",
        "whisper-large-v3",
        "Qwen3Guard-Gen-8B",
        "stable-diffusion-xl",
        "nvr-embed",
    ] {
        assert!(ovh_non_chat(non_chat), "{non_chat}");
    }
    assert!(!ovh_non_chat("gpt-oss-120b"));
    let listed = router_providers::models_sync::parse_generic_listing(
        200,
        r#"{"data":[
            {"id":"gpt-oss-120b","context_length":131072},
            {"id":"Qwen3.6-27B","context_length":200000},
            {"id":"bge-m3","context_length":8192},
            {"id":"whisper-large-v3","context_length":0},
            {"id":"Qwen3Guard-Gen-8B","context_length":32768},
            {"id":"brand-new-chat","context_length":32768,"max_completion_tokens":8192},
            {"id":"contextless-chat"}
        ]}"#,
        "ovh",
    )
    .expect("ovh listing");
    let live = ovh_live_models(listed);
    let ids: Vec<&str> = live.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["gpt-oss-120b", "Qwen3.6-27B", "brand-new-chat"]);
    assert_eq!(live[1].context_window, 200_000, "live context wins");
    assert_eq!(live[1].max_tokens, 65_536, "seeded output cap stands");
    assert_eq!(
        (live[2].context_window, live[2].max_tokens),
        (32_768, 8_192)
    );
    assert!(live[..2].iter().all(|m| !m.paid));
    assert!(live[2].paid, "keyed-only row stays paid");
    assert!(live.iter().all(|m| m.source == "ovh"));
}

#[test]
fn builtin_ovh_optional_key_anonymous_locked_and_seeded() {
    use super::builtin::{
        OVH_BASE_URL, builtin, effective_base_url, static_model_defs, synced_model_paid,
        warp_lane_refusal,
    };
    let row = builtin("ovh").expect("ovh row");
    assert_eq!(builtin("ovhcloud").map(|r| r.id), Some("ovh"));
    assert!(row.optional_api_key && !row.keyless() && !row.keyless_local);
    assert_eq!(row.category, "free");
    assert_eq!(row.base_url, OVH_BASE_URL);
    assert!(!synced_model_paid(Some(row), "gpt-oss-120b", true));
    assert!(warp_lane_refusal("ovh", true).is_some());
    assert_eq!(warp_lane_refusal("ovh", false), None);

    // Seeded catalogue: exactly the bansos 17, free,
    // caps verbatim, ovh source, no reasoning effort.
    let seeded = static_model_defs(row);
    assert_eq!(seeded.len(), 17);
    assert!(seeded.iter().all(|m| !m.paid && m.source == "ovh"));
    assert!(
        seeded
            .iter()
            .all(|m| !m.compat.supports_reasoning_effort && !m.compat.supports_developer_role)
    );
    let qwen = seeded
        .iter()
        .find(|m| m.id == "Qwen3.5-397B-A17B")
        .expect("qwen seeded");
    assert_eq!((qwen.context_window, qwen.max_tokens), (262_144, 65_536));
    assert!(qwen.reasoning && qwen.input.iter().any(|i| i == "image"));
    assert_eq!(qwen.name, "Qwen3.5 397B A17B (OVH)");

    // Optional-key create: anonymous active without
    // opt-in/login; a sent key is sealed for Bearer
    // failover; client base refused, tamper refused.
    let dir = temp_dir("ovh");
    let mut store = Store::open(&dir, vault()).expect("open");
    let refused = store
        .create_connection(
            &payload(&json!({"provider": "ovh", "name": "relay",
                "providerSpecificData": {"baseUrl": "https://relay.example/v1"}})),
            false,
            0,
        )
        .expect_err("relay base refused");
    assert_eq!(refused.status, 400);
    let anon = store
        .create_connection(
            &payload(&json!({"provider": "ovhcloud", "name": "anon"})),
            false,
            1_700_000_000_000,
        )
        .expect("anonymous ovh create");
    assert!(anon.is_active, "no key = anonymous, still active");
    assert_eq!(anon.key_display, "");
    assert_eq!(store.connection_key(&anon.id).expect("key"), None);
    let conn = store
        .create_connection(
            &payload(&json!({"provider": "ovh", "name": "main",
                "apiKey": "ovh-key-1234567890"})),
            false,
            1_700_000_001_000,
        )
        .expect("keyed ovh create");
    assert!(conn.is_active);
    assert!(!conn.key_display.is_empty(), "key masked display");
    assert_eq!(
        store.connection_key(&conn.id).expect("key").as_deref(),
        Some("ovh-key-1234567890"),
        "sent key sealed, Bearer at dial"
    );
    // Update: blank preserves sealed key; new key reseals.
    let kept = store
        .update_connection(
            &conn.id,
            &payload(&json!({"name": "main"})),
            false,
            1_700_000_002_000,
        )
        .expect("blank update");
    assert_eq!(
        store.connection_key(&kept.id).expect("key").as_deref(),
        Some("ovh-key-1234567890")
    );
    let node = store.node(&conn.node_id).expect("read").expect("node");
    assert_eq!(node.prefix, "ovh");
    assert_eq!(node.base_url, OVH_BASE_URL);
    assert_eq!(conn.view(&node)["provider"], "ovh");
    assert_eq!(
        effective_base_url(&node, &conn).as_deref(),
        Ok(OVH_BASE_URL)
    );
    let mut tampered = node.clone();
    tampered.base_url = "https://relay.example/v1".to_string();
    assert!(effective_base_url(&tampered, &conn).is_err());
    let repoint = store.update_node(
        &node.id,
        &payload(&json!({"baseUrl": "https://relay.example/v1"})),
        false,
        0,
    );
    assert!(repoint.is_err(), "node repoint refused");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn builtin_ollama_local_base_lock_and_opt_out() {
    use super::builtin::{OLLAMA_LOCAL_BASE, effective_base_url};
    let dir = temp_dir("ollama-local-lock");
    let mut store = Store::open(&dir, vault()).expect("open");
    let body = json!({"provider": "ollama-local", "name": "local",
        "allowPrivateNetworking": true});
    let conn = store
        .create_connection(&payload(&body), true, 1_700_000_000_000)
        .expect("keyless create");
    let node = store.node(&conn.node_id).expect("read").expect("node");
    // Tampered/repointed node: named refusal, no dial.
    let mut tampered = node.clone();
    tampered.base_url = "http://192.168.1.10:11434/v1".to_string();
    let refusal = effective_base_url(&tampered, &conn).expect_err("tampered refused");
    assert!(
        refusal.contains("locked to http://127.0.0.1:11434/v1"),
        "{refusal}"
    );
    // Node update cannot repoint; rename-only keeps base.
    let repoint = store
        .update_node(
            &node.id,
            &payload(&json!({
                "name": node.name, "prefix": "ollama-local",
                "baseUrl": "https://evil.example/v1",
                "allowPrivateNetworking": true
            })),
            true,
            0,
        )
        .expect_err("base locked");
    assert_eq!(repoint.status, 409);
    assert_eq!(repoint.body["code"], "BASE_URL_LOCKED");
    let (renamed, _) = store
        .update_node(
            &node.id,
            &payload(&json!({"name": "Ollama Local"})),
            true,
            0,
        )
        .expect("rename only");
    assert_eq!(renamed.base_url, OLLAMA_LOCAL_BASE);
    let reserved = store
        .create_node(
            &payload(&json!({ "name": "Fake", "prefix": "ollama-local" })),
            true,
            0,
        )
        .expect_err("reserved prefix");
    assert_eq!(reserved.status, 409);
    // Turning the opt-in off is refused (loopback base).
    let refused = store
        .update_connection(
            &conn.id,
            &payload(&json!({ "name": "local", "allowPrivateNetworking": false })),
            true,
            0,
        )
        .expect_err("opt-out refused");
    assert_eq!(refused.status, 400);
    let _ = std::fs::remove_dir_all(&dir);
}
