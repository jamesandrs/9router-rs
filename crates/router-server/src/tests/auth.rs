//! Auth setup-race and vault tests (moved from inline `mod tests`).

use crate::tests::support::{TestCall, call, call_state, cookie_pair};
use crate::*;

/// Existing install upgrade: no lockout, no wizard,
/// auto-session covers always-protected routes, first
/// password set via Settings decides login on.
#[tokio::test]
async fn dashboard_auth_existing_install_no_lockout() {
    let dir = std::env::temp_dir().join(format!(
        "auth-existing-test-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(
        dir.join("config.json"),
        br#"{"requireLogin":true,"password":"legacy-hash","tokenVersion":7}"#,
    )
    .expect("seed config");
    let config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    let state = build_state(&config);
    let lo = "127.0.0.1:12345";
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json");
    // Legacy raw requireLogin/password ignored.
    let (status, text, set_cookie) =
        call_state(&state, TestCall::get("/api/auth/status", None, lo)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let view = parse(&text);
    assert_eq!(view["requireLogin"], json!(false));
    assert_eq!(view["hasPassword"], json!(false));
    assert_eq!(view["authenticated"], json!(true));
    let auto = cookie_pair(set_cookie.as_ref());
    let (status, _, _) = call_state(
        &state,
        TestCall::get("/api/security/lockouts", Some(&auto), lo),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, text, _) = call_state(&state, TestCall::get("/api/setup", None, lo)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse(&text)["status"], json!(false));
    // Require-login on without a password: 400.
    let (status, _, _) = call_state(
        &state,
        TestCall::new(
            "PUT",
            "/api/settings",
            Some(r#"{"requireLogin":true}"#),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // SSO config: named 501 gap.
    let (status, _, _) = call_state(
        &state,
        TestCall::new(
            "PUT",
            "/api/settings",
            Some(r#"{"authMode":"sso","oidcIssuerUrl":"https://idp.example"}"#),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    // First set via Settings (empty current): decides
    // on, revokes the auto-session, issues the caller.
    let (status, text, set_cookie) = call_state(
        &state,
        TestCall::new(
            "PUT",
            "/api/settings",
            Some(r#"{"currentPassword":"","newPassword":"first-password-9"}"#),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let session = cookie_pair(set_cookie.as_ref());
    let (status, _, _) = call_state(&state, TestCall::get("/api/settings", None, lo)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call_state(&state, TestCall::get("/api/settings", Some(&auto), lo)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) =
        call_state(&state, TestCall::get("/api/settings", Some(&session), lo)).await;
    assert_eq!(status, StatusCode::OK);
    // Legacy keys stripped on persist.
    let config_text = std::fs::read_to_string(dir.join("config.json")).expect("config");
    assert!(!config_text.contains("legacy-hash"), "{config_text}");
    assert!(!config_text.contains("tokenVersion"), "{config_text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Concurrent setup POSTs: exactly one winner.
#[tokio::test]
async fn dashboard_auth_setup_race_single_winner() {
    let dir = std::env::temp_dir().join(format!(
        "auth-race-test-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    // Existing undecided install: setup wizard race.
    std::fs::write(dir.join("config.json"), b"{}").expect("seed existing");
    let config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    let state = build_state(&config);
    let lo = "127.0.0.1:12345";
    let first = call_state(
        &state,
        TestCall::new(
            "POST",
            "/api/setup",
            Some(r#"{"password":"race-password-a"}"#),
            None,
            &[],
            lo,
        ),
    );
    let second = call_state(
        &state,
        TestCall::new(
            "POST",
            "/api/setup",
            Some(r#"{"skipPassword":true}"#),
            None,
            &[],
            lo,
        ),
    );
    let ((status_a, _, cookie_a), (status_b, _, cookie_b)) = tokio::join!(first, second);
    let winners = [status_a, status_b]
        .iter()
        .filter(|status| **status == StatusCode::OK)
        .count();
    assert_eq!(winners, 1, "{status_a} {status_b}");
    let loser_cookie = if status_a == StatusCode::OK {
        cookie_b
    } else {
        cookie_a
    };
    assert!(loser_cookie.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

async fn vault_status_surfaces(config: &Config) {
    // Status counts, no material.
    let (status, text) = call(config, "GET", "/api/vault/status", None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains(r#""enabled":true"#), "{text}");
    assert!(text.contains(r#""sealedCount":2"#), "{text}");
    assert!(text.contains(r#""plaintextCount":0"#), "{text}");
    assert!(!text.contains("synthetic"), "{text}");
    // Settings + export strip plaintext, ciphertext, tunnel.
    for uri in ["/api/settings", "/api/settings/database"] {
        let (status, text) = call(config, "GET", uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri} {text}");
        for needle in [
            "synthetic-kilo",
            "synthetic-local",
            "synthetic-tunnel",
            "Ciphertext",
            "WrappedDek",
            "tunnelToken",
        ] {
            assert!(!text.contains(needle), "{uri} leaks {needle}: {text}");
        }
    }
}

async fn vault_rotate_surfaces(config: &Config, dir: &std::path::Path) {
    // Rotate to a new master; file re-wrapped, counts hold.
    let new_key = router_core::vault::b64_encode(&[8u8; 32]);
    let (status, text) = call(
        config,
        "POST",
        "/api/vault/rotate",
        Some(&format!(r#"{{"masterKey":"{new_key}"}}"#)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains(r#""rewrapped":2"#), "{text}");
    assert!(text.contains(r#""failures":[]"#), "{text}");
    let persisted = std::fs::read_to_string(dir.join("config.json")).expect("file");
    assert!(!persisted.contains("synthetic"), "{persisted}");
    // Bad rotate key refused; disabled vault refused.
    let (status, _) = call(
        config,
        "POST",
        "/api/vault/rotate",
        Some(r#"{"masterKey":"bogus"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let disabled = Config {
        data_dir: dir.to_path_buf(),
        ..Config::default()
    };
    let (status, text) = call(
        &disabled,
        "POST",
        "/api/vault/rotate",
        Some(&format!(r#"{{"masterKey":"{new_key}"}}"#)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(text.contains("vault is disabled"), "{text}");
}

async fn vault_secret_write_surfaces(config: &Config, dir: &std::path::Path) {
    // 1b-0: unused secret writes named 501.
    let (status, text) = call(
        config,
        "PUT",
        "/api/settings",
        Some(r#"{"webhookSecret":"synthetic-hook"}"#),
    )
    .await;
    assert_eq!(status.as_u16(), 501, "{text}");
    assert!(text.contains("webhookSecret"), "{text}");
    assert!(!text.contains("synthetic-hook"), "{text}");
    // Secret override header blocked.
    let (status, text) = call(
        config,
        "PUT",
        "/api/providers/kilocode/overrides",
        Some(r#"{"headers":{"X-Api-Key":"synthetic"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    // Import sanitizes connectionState/customModels secrets.
    let (status, text) = call(
        config,
        "POST",
        "/api/settings/database",
        Some(
            r#"{"connectionState":{"opencode":{"isActive":true,"apiKey":"synthetic-conn"}},"customModels":[{"providerAlias":"oc","id":"m1","type":"llm","apiKey":"synthetic-cm","name":"M"}]}"#,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let persisted = std::fs::read_to_string(dir.join("config.json")).expect("file");
    assert!(!persisted.contains("synthetic-conn"), "{persisted}");
    assert!(!persisted.contains("synthetic-cm"), "{persisted}");
    assert!(persisted.contains("isActive"), "{persisted}");
}

#[tokio::test]
async fn vault_status_rotate_and_secret_surfaces() {
    let dir = std::env::temp_dir().join(format!("vault-srv-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let seed = br#"{"kiloApiKey":"synthetic-kilo","tunnelToken":"synthetic-tunnel","localUpstreams":[{"name":"lab","baseUrl":"http://127.0.0.1:9","apiKey":"synthetic-local"}]}"#;
    std::fs::write(dir.join("config.json"), seed).expect("seed");
    let (mut stored, _) = router_core::config_store::load_from_bytes(Some(seed));
    let vault = router_core::vault::Vault::new([7u8; 32]);
    router_core::config_store::apply_vault(&dir, &mut stored, &vault);
    let config = Config {
        data_dir: dir.clone(),
        stored,
        vault: vault.clone(),
        ..Config::default()
    };
    vault_status_surfaces(&config).await;
    vault_rotate_surfaces(&config, &dir).await;
    vault_secret_write_surfaces(&config, &dir).await;
    let _ = std::fs::remove_dir_all(&dir);
}
