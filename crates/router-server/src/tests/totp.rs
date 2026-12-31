//! TOTP endpoints + login gate (unit T2) over the actix
//! app. Codes are computed from the setup secret in-test
//! and never asserted into output; backup codes likewise.

use crate::tests::support::{TestCall, call_state, cookie_pair};
use crate::*;

const LO: &str = "127.0.0.1:12345";
const PASSWORD: &str = "totp-password-9";

fn parse(text: &str) -> Value {
    serde_json::from_str::<Value>(text).expect("json")
}

fn fresh_state(tag: &str, master: u8) -> (std::path::PathBuf, std::sync::Arc<AppState>) {
    let dir = std::env::temp_dir().join(format!("totp-{tag}-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([master; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    (dir, state)
}

/// Login with the seeded default, rotating to `PASSWORD`
/// in the same call (setup precondition: changed).
async fn login_changed(state: &std::sync::Arc<AppState>) -> String {
    let (status, text, set_cookie) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/login",
            Some(&format!(
                r#"{{"password":"123456","newPassword":"{PASSWORD}"}}"#
            )),
            None,
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    cookie_pair(set_cookie.as_ref())
}

async fn login(
    state: &std::sync::Arc<AppState>,
    body: String,
) -> (StatusCode, String, Option<String>) {
    call_state(
        state,
        TestCall::new("POST", "/api/auth/login", Some(&body), None, &[], LO),
    )
    .await
}

async fn totp_post(
    state: &std::sync::Arc<AppState>,
    session: Option<&str>,
    body: String,
) -> (StatusCode, String) {
    let (status, text, _) = call_state(
        state,
        TestCall::new("POST", "/api/auth/totp", Some(&body), session, &[], LO),
    )
    .await;
    (status, text)
}

async fn totp_get(state: &std::sync::Arc<AppState>, session: &str) -> Value {
    let (status, text, _) =
        call_state(state, TestCall::get("/api/auth/totp", Some(session), LO)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    parse(&text)
}

fn code_at(secret: &str, offset_secs: i64) -> String {
    auth::totp_code(secret, now_ms() / 1000 + offset_secs).expect("code")
}

fn wrong_code(secret: &str) -> String {
    let valid: Vec<String> = [-30, 0, 30].iter().map(|o| code_at(secret, *o)).collect();
    (0..1_000_000)
        .map(|n| format!("{n:06}"))
        .find(|candidate| !valid.contains(candidate))
        .expect("wrong code exists")
}

/// Setup + enable; returns (secret, backup codes).
async fn enroll(state: &std::sync::Arc<AppState>, session: &str) -> (String, Vec<String>) {
    let (status, text) = totp_post(state, Some(session), r#"{"action":"setup"}"#.into()).await;
    assert_eq!(status, StatusCode::OK, "setup failed");
    let setup = parse(&text);
    let secret = setup["secret"].as_str().expect("secret").to_string();
    assert_eq!(secret.len(), 32);
    assert!(
        setup["otpauthUrl"]
            .as_str()
            .expect("otpauth")
            .starts_with("otpauth://totp/9Router:9Router?secret=")
    );
    let backups: Vec<String> = setup["backupCodes"]
        .as_array()
        .expect("backupCodes")
        .iter()
        .map(|code| code.as_str().expect("code").to_string())
        .collect();
    assert_eq!(backups.len(), 10);
    let enable = code_at(&secret, 0);
    let (status, _) = totp_post(
        state,
        Some(session),
        format!(r#"{{"action":"enable","code":"{enable}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "enable failed");
    (secret, backups)
}

/// Login legs after enable: returns a live session.
async fn flow_login_legs(
    state: &std::sync::Arc<AppState>,
    session: &str,
    secret: &str,
    backups: &[String],
    enable_code: &str,
) -> String {
    // Logout, then login legs.
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/logout",
            Some("{}"),
            Some(session),
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Wrong password never reveals totpRequired.
    let (status, text, _) = login(
        state,
        format!(r#"{{"password":"wrong-password","totpCode":"{enable_code}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
    assert!(parse(&text).get("totpRequired").is_none(), "{text}");
    // Password only: totpRequired + remaining, no cookie.
    let (status, text, set_cookie) = login(state, format!(r#"{{"password":"{PASSWORD}"}}"#)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
    let view = parse(&text);
    assert_eq!(view["totpRequired"], json!(true));
    assert!(view["remainingBeforeLock"].as_u64().is_some(), "{text}");
    assert!(set_cookie.is_none());
    // Enable code is replay-dead at login.
    let (status, text, _) = login(
        state,
        format!(r#"{{"password":"{PASSWORD}","totpCode":"{enable_code}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
    assert_eq!(parse(&text)["totpRequired"], json!(true));
    // Next-counter code logs in; replaying it fails.
    let next_code = code_at(secret, 30);
    let (status, _, set_cookie) = login(
        state,
        format!(r#"{{"password":"{PASSWORD}","totpCode":"{next_code}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "next-code login failed");
    let session = cookie_pair(set_cookie.as_ref());
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/logout",
            Some("{}"),
            Some(&session),
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = login(
        state,
        format!(r#"{{"password":"{PASSWORD}","totpCode":"{next_code}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "replay must fail");
    flow_backup_legs(state, backups).await
}

/// Backup-code login legs; returns a live session.
async fn flow_backup_legs(state: &std::sync::Arc<AppState>, backups: &[String]) -> String {
    // Rotation is not applied on TOTP failure.
    let (status, _, _) = login(
        state,
        format!(r#"{{"password":"{PASSWORD}","newPassword":"rotated-password-9"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // Backup code logs in once (old password still valid).
    let (status, _, set_cookie) = login(
        state,
        format!(r#"{{"password":"{PASSWORD}","totpCode":"{}"}}"#, backups[0]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "backup login failed");
    let session = cookie_pair(set_cookie.as_ref());
    assert_eq!(
        totp_get(state, &session).await["backupCodesRemaining"],
        json!(9)
    );
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/logout",
            Some("{}"),
            Some(&session),
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = login(
        state,
        format!(r#"{{"password":"{PASSWORD}","totpCode":"{}"}}"#, backups[0]),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "backup reuse must fail");
    let (status, _, set_cookie) = login(
        state,
        format!(r#"{{"password":"{PASSWORD}","totpCode":"{}"}}"#, backups[1]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "second backup login failed");

    cookie_pair(set_cookie.as_ref())
}

/// Disable legs; ends logged in password-only.
async fn flow_disable_legs(
    state: &std::sync::Arc<AppState>,
    session: &str,
    backups: &[String],
    wrong: &str,
) {
    // Disable: wrong exact 401, backup succeeds, then
    // password-only login works again.
    let (status, text) = totp_post(
        state,
        Some(session),
        format!(r#"{{"action":"disable","code":"{wrong}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
    assert_eq!(
        parse(&text)["error"],
        json!("Invalid authenticator or backup code")
    );
    let (status, text) = totp_post(
        state,
        Some(session),
        format!(r#"{{"action":"disable","code":"{}"}}"#, backups[2]),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["enabled"], json!(false));
    assert_eq!(totp_get(state, session).await["enabled"], json!(false));
    let (status, _, _) = call_state(
        state,
        TestCall::new(
            "POST",
            "/api/auth/logout",
            Some("{}"),
            Some(session),
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = login(state, format!(r#"{{"password":"{PASSWORD}"}}"#)).await;
    assert_eq!(status, StatusCode::OK, "password-only login after disable");
}

#[tokio::test]
async fn totp_full_flow_login_backup_disable() {
    let (dir, state) = fresh_state("flow", 9);
    let session = login_changed(&state).await;
    // A second live session: enable must revoke it.
    let (status, _, set_cookie) = login(&state, format!(r#"{{"password":"{PASSWORD}"}}"#)).await;
    assert_eq!(status, StatusCode::OK);
    let other = cookie_pair(set_cookie.as_ref());

    // No session / CSRF / unknown action / invalid JSON.
    let (status, _) = totp_post(&state, None, r#"{"action":"setup"}"#.into()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/api/auth/totp",
            Some(r#"{"action":"setup"}"#),
            Some(&session),
            &[("origin", "http://evil.example")],
            LO,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, text) = totp_post(&state, Some(&session), r#"{"action":"bogus"}"#.into()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert_eq!(parse(&text)["error"], json!("Unknown action"));
    let (status, _) = totp_post(&state, Some(&session), "not json".into()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(totp_get(&state, &session).await["enabled"], json!(false));

    // Setup shape + pending status; wrong enable exact 401.
    let (status, text) = totp_post(&state, Some(&session), r#"{"action":"setup"}"#.into()).await;
    assert_eq!(status, StatusCode::OK, "setup failed");
    let setup = parse(&text);
    let secret = setup["secret"].as_str().expect("secret").to_string();
    let backups: Vec<String> = setup["backupCodes"]
        .as_array()
        .expect("backupCodes")
        .iter()
        .map(|code| code.as_str().expect("code").to_string())
        .collect();
    let view = totp_get(&state, &session).await;
    assert_eq!(view["enabled"], json!(false));
    assert_eq!(view["hasPendingSetup"], json!(true));
    assert_eq!(view["backupCodesRemaining"], json!(0));
    let wrong = wrong_code(&secret);
    let (status, text) = totp_post(
        &state,
        Some(&session),
        format!(r#"{{"action":"enable","code":"{wrong}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{text}");
    assert_eq!(parse(&text)["error"], json!("Invalid authenticator code"));

    // Enable: caller kept, other session revoked.
    let enable_code = code_at(&secret, 0);
    let (status, text) = totp_post(
        &state,
        Some(&session),
        format!(r#"{{"action":"enable","code":"{enable_code}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(parse(&text)["enabled"], json!(true));
    let view = totp_get(&state, &session).await;
    assert_eq!(view["enabled"], json!(true));
    assert_eq!(view["backupCodesRemaining"], json!(10));
    assert_eq!(view["hasPendingSetup"], json!(false));
    let (status, _, _) = call_state(&state, TestCall::get("/api/settings", Some(&other), LO)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "other session must die");
    let (status, text, _) =
        call_state(&state, TestCall::get("/api/settings", Some(&session), LO)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(
        !text.contains(&secret),
        "settings must not carry the secret"
    );
    // Setup while enabled: Go exact 400.
    let (status, text) = totp_post(&state, Some(&session), r#"{"action":"setup"}"#.into()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert_eq!(parse(&text)["error"], json!("TOTP is already enabled"));
    // Export cannot read TOTP material.
    let (status, text, _) = call_state(
        &state,
        TestCall::get("/api/settings/database", Some(&session), LO),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains(&secret) && !text.contains(&backups[0]));

    let session = flow_login_legs(&state, &session, &secret, &backups, &enable_code).await;
    flow_disable_legs(&state, &session, &backups, &wrong).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn totp_setup_preconditions_and_guessing_bound() {
    // Login off (existing install, auto-session): setup
    // refused naming the precondition.
    let dir = std::env::temp_dir().join(format!("totp-off-{}-{}", std::process::id(), now_ms()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    std::fs::write(dir.join("config.json"), b"{}").expect("seed existing");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([9u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    let (status, _, set_cookie) =
        call_state(&state, TestCall::get("/api/auth/status", None, LO)).await;
    assert_eq!(status, StatusCode::OK);
    let auto = cookie_pair(set_cookie.as_ref());
    let (status, text) = totp_post(&state, Some(&auto), r#"{"action":"setup"}"#.into()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(text.contains("changed password"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);

    // Guessing bound: 5 wrong enables 401, then the
    // bucket throttles *before* verify — wrong and
    // correct codes alike answer 429 until the window
    // passes (verify-first left the code brute-forceable
    // past the threshold).
    let (dir, state) = fresh_state("bound", 9);
    let session = login_changed(&state).await;
    let (status, text) = totp_post(&state, Some(&session), r#"{"action":"setup"}"#.into()).await;
    assert_eq!(status, StatusCode::OK, "setup failed");
    let secret = parse(&text)["secret"].as_str().expect("secret").to_string();
    let wrong = wrong_code(&secret);
    for attempt in 1..=6 {
        let (status, _) = totp_post(
            &state,
            Some(&session),
            format!(r#"{{"action":"enable","code":"{wrong}"}}"#),
        )
        .await;
        if attempt <= 5 {
            assert_eq!(status, StatusCode::UNAUTHORIZED, "attempt {attempt}");
        } else {
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "attempt {attempt}");
        }
    }
    let enable = code_at(&secret, 0);
    let (status, text) = totp_post(
        &state,
        Some(&session),
        format!(r#"{{"action":"enable","code":"{enable}"}}"#),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "correct code waits: {text}"
    );
    assert_eq!(totp_get(&state, &session).await["enabled"], json!(false));
    let _ = std::fs::remove_dir_all(&dir);

    // Login lockout: fresh enrolled state, 5 password-only
    // logins fill the bucket, then even the correct code
    // is throttled pre-verify (totpRequired kept on 429).
    let (dir, state) = fresh_state("bound-login", 9);
    let session = login_changed(&state).await;
    let (secret, _backups) = enroll(&state, &session).await;
    let (status, _, _) = call_state(
        &state,
        TestCall::new(
            "POST",
            "/api/auth/logout",
            Some("{}"),
            Some(&session),
            &[],
            LO,
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let mut last = (StatusCode::OK, String::new());
    for _ in 0..6 {
        let (status, text, _) = login(&state, format!(r#"{{"password":"{PASSWORD}"}}"#)).await;
        last = (status, text);
    }
    assert_eq!(last.0, StatusCode::TOO_MANY_REQUESTS, "{}", last.1);
    assert_eq!(parse(&last.1)["totpRequired"], json!(true));
    let next = code_at(&secret, 30);
    let (status, text, set_cookie) = login(
        &state,
        format!(r#"{{"password":"{PASSWORD}","totpCode":"{next}"}}"#),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "correct code waits: {text}"
    );
    assert_eq!(parse(&text)["totpRequired"], json!(true));
    assert!(set_cookie.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn totp_sealed_unopenable_login_fails_closed() {
    let (dir, state) = fresh_state("sealed", 9);
    let session = login_changed(&state).await;
    let (secret, _backups) = enroll(&state, &session).await;
    // Same data dir, wrong master: login 503, never a
    // silent disable; status still reports enabled.
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([8u8; 32]),
        ..Config::default()
    };
    let state = build_state(&config);
    let next = code_at(&secret, 30);
    let (status, text, set_cookie) = login(
        &state,
        format!(r#"{{"password":"{PASSWORD}","totpCode":"{next}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{text}");
    assert!(text.contains("unreadable"), "{text}");
    assert!(!text.contains(&secret));
    assert!(set_cookie.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}
