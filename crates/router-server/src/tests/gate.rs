//! RTK and dashboard auth-gate tests (moved from inline `mod tests`).

use crate::tests::support::{TestCall, call_state, cookie_pair};
use crate::*;

fn assert_rtk_engine(method: &str, status: StatusCode, text: &str) {
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json");
    assert_eq!(status, StatusCode::OK, "{method}: {text}");
    let view = parse(text);
    if method == "POST" {
        assert_eq!(view["matchedFilter"], json!("git-status"), "{text}");
        assert!(view["savedTokens"].as_u64().expect("saved") > 0, "{text}");
        assert!(
            view["text"]
                .as_str()
                .expect("text")
                .contains("RTK-SAMPLE-MARKER"),
            "{text}"
        );
    } else {
        let filters = view["filters"].as_array().expect("filters");
        assert_eq!(view["tomlFilters"], json!(62), "{text}");
        assert_eq!(
            filters.len() as u64,
            view["count"].as_u64().expect("count"),
            "{text}"
        );
        assert!(
            filters.iter().any(|f| f["id"] == json!("git")
                && f["kind"] == json!("handler")
                && f["enabled"] == json!(true)),
            "{text}"
        );
        assert!(
            filters
                .iter()
                .any(|f| f["kind"] == json!("toml") && f["matchCommand"].is_string()),
            "{text}"
        );
        assert!(!text.contains("RTK-SAMPLE-MARKER"), "{text}");
    }
}

async fn rtk_login_off_refusals(state: &std::sync::Arc<AppState>) {
    let lo = "127.0.0.1:12345";
    // Invalid JSON is Go's 400 envelope, sample absent.
    let (status, text, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/tokensaver/rtk/test",
            Some("RTK-SAMPLE-MARKER not json"),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(!text.contains("RTK-SAMPLE-MARKER"), "{text}");
    // Wrong methods: router 405.
    for (method, uri, body) in [
        ("GET", "/api/tokensaver/rtk/test", None),
        ("POST", "/api/tokensaver/rtk/filters", Some("{}")),
        ("DELETE", "/api/tokensaver/rtk/filters", None),
    ] {
        let (status, text, _) =
            call_state(state, TestCall::new(method, uri, body, None, &[], lo)).await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {uri}: {text}"
        );
        assert!(!text.contains("RTK-SAMPLE-MARKER"), "{text}");
    }
    // Payload cap (route-table 2MiB + 256KiB).
    let oversized = "x".repeat(2 * 1024 * 1024 + 512 * 1024);
    let (status, text, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/tokensaver/rtk/test",
            Some(&oversized),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{text}");
}

async fn rtk_login_off(sample: &str) {
    let lo = "127.0.0.1:12345";
    // Login off (explicit skip): both routes answer,
    // slash spellings included; caveman/test too.
    let dir =
        std::env::temp_dir().join(format!("rtk-off-test-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("config.json"), b"{}").expect("seed existing");
    let config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    let state = build_state(&config);
    let (status, text, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/api/setup",
            Some(r#"{"skipPassword":true}"#),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    for (method, uri, body) in [
        ("POST", "/api/tokensaver/rtk/test", Some(sample)),
        ("POST", "/api/tokensaver/rtk/test/", Some(sample)),
        ("GET", "/api/tokensaver/rtk/filters", None),
        ("GET", "/api/tokensaver/rtk/filters/", None),
    ] {
        let (status, text, _) =
            call_state(&state, TestCall::new(method, uri, body, None, &[], lo)).await;
        assert_rtk_engine(method, status, &text);
    }
    rtk_login_off_refusals(&state).await;
    let _ = std::fs::remove_dir_all(&dir);
}

async fn rtk_login_on_authorized(state: &std::sync::Arc<AppState>, sample: &str, session: &str) {
    let lo = "127.0.0.1:12345";
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json");
    // Client API key never grants the dashboard routes.
    let (status, text, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/keys",
            Some(r#"{"name":"rtk"}"#),
            Some(session),
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let secret = parse(&text)["key"].as_str().expect("secret").to_string();
    let bearer = format!("Bearer {secret}");
    for (method, uri, body) in [
        ("POST", "/api/tokensaver/rtk/test", Some(sample)),
        ("GET", "/api/tokensaver/rtk/filters", None),
    ] {
        let (status, text, _) = call_state(
            state,
            TestCall::new(method, uri, body, None, &[("authorization", &bearer)], lo),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}: {text}");
        assert!(!text.contains("RTK-SAMPLE-MARKER"), "{text}");
        assert!(!text.contains(&secret), "{text}");
    }
    // CSRF: cross-origin POST refused even with session.
    let (status, text, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/tokensaver/rtk/test",
            Some(sample),
            Some(session),
            &[("origin", "http://evil.example")],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{text}");
    assert!(!text.contains("RTK-SAMPLE-MARKER"), "{text}");
    // Session-authorized: engine answers both routes.
    for (method, uri, body) in [
        ("POST", "/api/tokensaver/rtk/test", Some(sample)),
        ("GET", "/api/tokensaver/rtk/filters", None),
    ] {
        let (status, text, _) = call_state(
            state,
            TestCall::new(method, uri, body, Some(session), &[], lo),
        )
        .await;
        assert_rtk_engine(method, status, &text);
    }
}

async fn rtk_login_on(sample: &str) {
    let lo = "127.0.0.1:12345";
    // Login on: no session and client-key callers gated
    // (401 like caveman/test), cross-origin POST CSRF
    // 403, session caller reaches the engine.
    let dir = std::env::temp_dir().join(format!("rtk-on-test-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    let state = build_state(&config);
    // Fresh install: login on, default password.
    let (status, text, set_cookie) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/api/auth/login",
            Some(r#"{"password":"123456"}"#),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let session = cookie_pair(set_cookie.as_ref());
    for (method, uri, body) in [
        ("POST", "/api/tokensaver/rtk/test", Some(sample)),
        ("GET", "/api/tokensaver/rtk/filters", None),
        ("POST", "/api/tokensaver/caveman/test", Some(sample)),
    ] {
        let (status, text, _) =
            call_state(&state, TestCall::new(method, uri, body, None, &[], lo)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}: {text}");
        assert!(!text.contains("RTK-SAMPLE-MARKER"), "{text}");
    }
    rtk_login_on_authorized(&state, sample, &session).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// R6 RTK routes: original-RTK engine behind the
/// dashboard gate. Auth-off and session-authorized
/// callers get command-matched compression + the
/// 62-TOML/handler catalog; login-on
/// without a session (client key included) is gated
/// like caveman/test; cross-origin POST is
/// CSRF-refused; wrong methods are the router's 405;
/// oversized payloads hit the route cap; the sample
/// marker only ever appears in the authorized test
/// response itself (never in refusals).
#[tokio::test]
async fn rtk_routes_dashboard_gated_engine() {
    let sample_text = format!(
        "On branch main\nChanges not staged for commit:\n  (use \"git add\" to update)\n\tmodified: RTK-SAMPLE-MARKER-7f3a.ts\n{}",
        "\tmodified: src/app.ts\n".repeat(40)
    );
    let sample = serde_json::json!({ "text": sample_text, "command": "git status" }).to_string();
    rtk_login_off(&sample).await;
    rtk_login_on(&sample).await;
}

async fn fresh_state_checks(state: &std::sync::Arc<AppState>) {
    let lo = "127.0.0.1:12345";
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json");
    // Fresh: login on with the seeded default password,
    // not authenticated, dashboard API gated from the
    // first request; no setup wizard.
    let (status, text, _) = call_state(
        state,
        TestCall::new("GET", "/api/auth/status", None, None, &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let view = parse(&text);
    assert_eq!(view["requireLogin"], json!(true));
    assert_eq!(view["hasPassword"], json!(true));
    assert_eq!(view["defaultPassword"], json!(true));
    assert_eq!(view["authenticated"], json!(false));
    assert_eq!(view["requestIsLocal"], json!(true));
    let (status, text, _) = call_state(
        state,
        TestCall::new("GET", "/api/setup", None, None, &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse(&text)["status"], json!(false));
    let (status, _, _) = call_state(
        state,
        TestCall::new("GET", "/api/settings", None, None, &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call_state(
        state,
        TestCall::new("GET", "/api/security/lockouts", None, None, &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

async fn wrong_setup_and_login(state: &std::sync::Arc<AppState>) -> String {
    let lo = "127.0.0.1:12345";
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json");
    // Wrong password: 401 with backoff accounting.
    let (status, text, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/login",
            Some(r#"{"password":"wrong-password"}"#),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
    assert_eq!(parse(&text)["remainingBeforeLock"], json!(4));
    // Setup is already decided on a fresh install.
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/setup",
            Some(r#"{"password":"wizard-password-1"}"#),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Default password logs in and mints the session.
    let (status, text, set_cookie) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/login",
            Some(r#"{"password":"123456"}"#),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    cookie_pair(set_cookie.as_ref())
}

async fn session_surface_checks(state: &std::sync::Arc<AppState>, session: &str) {
    let lo = "127.0.0.1:12345";
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json");
    // Gate on: no session 401, session 200, page 302.
    let (status, text, _) = call_state(
        state,
        TestCall::new("GET", "/api/settings", None, None, &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
    let (status, text, _) = call_state(
        state,
        TestCall::new("GET", "/api/settings", None, Some(session), &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["requireLogin"], json!(true));
    assert_eq!(parse(&text)["hasPassword"], json!(true));
    assert_eq!(parse(&text)["defaultPassword"], json!(true));
    let (status, _, _) = call_state(
        state,
        TestCall::new("GET", "/dashboard/keys", None, None, &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::FOUND);
    let (status, _, _) =
        call_state(state, TestCall::new("GET", "/health", None, None, &[], lo)).await;
    assert_eq!(status, StatusCode::OK);
    // Always-protected TOTP behind the session; setup is
    // refused while the seeded default password stands.
    let (status, text, _) = call_state(
        state,
        TestCall::new("GET", "/api/auth/totp", None, Some(session), &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["enabled"], json!(false));
    let (status, text, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/totp",
            Some(r#"{"action":"setup"}"#),
            Some(session),
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(text.contains("changed password"), "{text}");
    // No remote reset endpoint.
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/reset-password",
            Some("{}"),
            Some(session),
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // CSRF: cross-origin mutation with session refused.
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/combos",
            Some(r#"{"name":"x","models":[]}"#),
            Some(session),
            &[("origin", "http://evil.example")],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

async fn client_key_separation(state: &std::sync::Arc<AppState>, session: &str) {
    let lo = "127.0.0.1:12345";
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json");
    // Client key never grants dashboard; session never /v1.
    let (status, text, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/keys",
            Some(r#"{"name":"gate"}"#),
            Some(session),
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let secret = parse(&text)["key"].as_str().expect("secret").to_string();
    let bearer = format!("Bearer {secret}");
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "GET",
            "/api/settings",
            None,
            None,
            &[("authorization", &bearer)],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call_state(
        state,
        TestCall::new("GET", "/v1/models", None, Some(session), &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "GET",
            "/v1/models",
            None,
            None,
            &[("authorization", &bearer)],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Keys CRUD from LAN peer with session + same-origin.
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "GET",
            "/api/keys",
            None,
            Some(session),
            &[("origin", "http://127.0.0.1:20128")],
            "192.168.1.50:12345",
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

async fn backoff_and_unlock(state: &std::sync::Arc<AppState>, session: &str) -> String {
    let lo = "127.0.0.1:12345";
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json");
    // Backoff: five 401s counting down, sixth 429, then
    // the correct password still works and clears.
    for remaining in [4, 3, 2, 1, 0] {
        let (status, text, _) = call_state(
            state,
            TestCall::new(
                "POST",
                "/api/auth/login",
                Some(r#"{"password":"wrong-password"}"#),
                None,
                &[],
                lo,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
        assert_eq!(parse(&text)["remainingBeforeLock"], json!(remaining));
        assert!(parse(&text).get("resetHint").is_none(), "{text}");
    }
    let (status, text, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/login",
            Some(r#"{"password":"wrong-password"}"#),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");
    assert!(
        parse(&text)["resetHint"]
            .as_str()
            .is_some_and(|hint| hint.contains("auth reset-password"))
    );
    // Lockouts list + unlock behind the session.
    let (status, text, _) = call_state(
        state,
        TestCall::new(
            "GET",
            "/api/security/lockouts",
            None,
            Some(session),
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["lockouts"].as_array().map(Vec::len), Some(1));
    let (status, text, set_cookie) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/login",
            Some(r#"{"password":"123456"}"#),
            None,
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    cookie_pair(set_cookie.as_ref())
}

async fn logout_and_password_change(
    state: &std::sync::Arc<AppState>,
    session: &str,
    session2: &str,
) -> String {
    let lo = "127.0.0.1:12345";
    // Logout revokes immediately.
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/logout",
            Some("{}"),
            Some(session2),
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = call_state(
        state,
        TestCall::new("GET", "/api/settings", None, Some(session2), &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Password change: wrong current 401, right current
    // revokes the old session and re-issues the caller.
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "PUT",
            "/api/settings",
            Some(r#"{"currentPassword":"nope-nope","newPassword":"changed-password-2"}"#),
            Some(session),
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, text, set_cookie) = call_state(
        state,
        TestCall::new(
            "PUT",
            "/api/settings",
            Some(r#"{"currentPassword":"123456","newPassword":"changed-password-2"}"#),
            Some(session),
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let session3 = cookie_pair(set_cookie.as_ref());
    let (status, _, _) = call_state(
        state,
        TestCall::new("GET", "/api/settings", None, Some(session), &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call_state(
        state,
        TestCall::new("GET", "/api/settings", None, Some(&session3), &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    session3
}

async fn require_login_toggle(state: &std::sync::Arc<AppState>, session3: &str) -> String {
    let lo = "127.0.0.1:12345";
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json");
    // Require-login off: warning + sessions revoked.
    let (status, text, _) = call_state(
        state,
        TestCall::new(
            "PUT",
            "/api/settings",
            Some(r#"{"requireLogin":false}"#),
            Some(session3),
            &[],
            lo,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(
        parse(&text)["warning"]
            .as_str()
            .is_some_and(|w| w.contains("requireLogin is OFF"))
    );
    let (status, _, _) = call_state(
        state,
        TestCall::new("GET", "/api/settings", None, None, &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Back on (password exists): fresh cookie issued.
    let (status, text, set_cookie) = call_state(
        state,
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
    assert_eq!(status, StatusCode::OK, "{text}");
    let session4 = cookie_pair(set_cookie.as_ref());
    let (status, _, _) = call_state(
        state,
        TestCall::new("GET", "/api/settings", None, None, &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    session4
}

async fn cli_reset_checks(state: &std::sync::Arc<AppState>, dir: &std::path::Path, session4: &str) {
    let lo = "127.0.0.1:12345";
    let parse = |text: &str| serde_json::from_str::<Value>(text).expect("json");
    // CLI reset core revokes + opens (server running).
    auth::cli_reset_password(dir, now_ms()).expect("cli reset");
    let (status, _, _) = call_state(
        state,
        TestCall::new("GET", "/api/settings", None, Some(session4), &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, text, _) = call_state(
        state,
        TestCall::new("GET", "/api/auth/status", None, None, &[], lo),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse(&text)["hasPassword"], json!(false));
    assert_eq!(parse(&text)["requireLogin"], json!(false));
    // Secrets never landed in config.json.
    let config_text = std::fs::read_to_string(dir.join("config.json")).unwrap_or_default();
    assert!(!config_text.contains("changed-password"), "{config_text}");
    assert!(!config_text.contains("argon2"), "{config_text}");
}

/// 1a-iii gate enumeration: fresh wizard state, setup,
/// session gate, client-key separation, CSRF, backoff,
/// logout/change revocation, require-login toggle,
/// always-protected TOTP, no remote reset.
#[tokio::test]
async fn dashboard_auth_gate_enumeration() {
    let dir = std::env::temp_dir().join(format!(
        "auth-gate-test-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    let state = build_state(&config);
    fresh_state_checks(&state).await;
    let session = wrong_setup_and_login(&state).await;
    session_surface_checks(&state, &session).await;
    client_key_separation(&state, &session).await;
    let session2 = backoff_and_unlock(&state, &session).await;
    let session3 = logout_and_password_change(&state, &session, &session2).await;
    let session4 = require_login_toggle(&state, &session3).await;
    cli_reset_checks(&state, &dir, &session4).await;
    let _ = std::fs::remove_dir_all(&dir);
}
