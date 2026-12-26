use std::net::IpAddr;
use std::path::PathBuf;

use serde_json::json;

use super::*;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "9router-auth-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

#[test]
fn state_machine_views() {
    // Fresh installs seed login on + default password.
    let fresh = Snapshot {
        state: SetupState::On,
        fresh: true,
        has_password: true,
        password_changed: false,
    };
    assert!(fresh.require_login());
    assert!(fresh.gate_requires_session());
    assert!(!fresh.open_access());
    assert!(fresh.default_password());
    let existing = Snapshot {
        state: SetupState::Undecided,
        fresh: false,
        has_password: false,
        password_changed: true,
    };
    assert!(!existing.require_login());
    assert!(existing.open_access());
    let on = Snapshot {
        state: SetupState::On,
        fresh: false,
        has_password: true,
        password_changed: true,
    };
    assert!(!on.default_password());
    assert!(on.require_login() && on.gate_requires_session() && !on.open_access());
    let off = Snapshot {
        state: SetupState::Off,
        ..on
    };
    assert!(!off.require_login() && off.open_access());
}

#[test]
fn fresh_detection_and_store_round_trip() {
    let dir = temp_dir("fresh");
    assert!(fresh_install(&dir));
    let mut store = Store::open(&dir, Some(true)).expect("open");
    let snapshot = store.snapshot().expect("snapshot");
    // Fresh: login on, default password seeded hashed.
    assert_eq!(snapshot.state, SetupState::On);
    assert!(snapshot.fresh && snapshot.has_password);
    assert!(snapshot.default_password());
    let hash = store.password_hash().expect("hash").expect("some");
    assert!(verify_password(DEFAULT_PASSWORD, &hash));
    assert!(!hash.contains(DEFAULT_PASSWORD));
    // Changing it clears the default flag.
    let new_hash = hash_password("operator-chosen-1").expect("hash2");
    store.set_password(&new_hash, None, 1000).expect("change");
    let snapshot = store.snapshot().expect("snapshot2");
    assert!(snapshot.password_changed && !snapshot.default_password());
    drop(store);
    // Existing data flips fresh detection for new dirs.
    let dir2 = temp_dir("existing");
    std::fs::write(dir2.join("config.json"), b"{}").expect("config");
    assert!(!fresh_install(&dir2));
    let store2 = Store::open(&dir2, None).expect("open2");
    let snap2 = store2.snapshot().expect("snap2");
    // Existing undecided: untouched, login off, no seed.
    assert!(!snap2.fresh);
    assert_eq!(snap2.state, SetupState::Undecided);
    assert!(!snap2.has_password && !snap2.require_login());
    // 0600 on the DB file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(Store::db_path(&dir))
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn setup_single_winner_and_sessions_revoke() {
    let dir = temp_dir("race");
    // Existing undecided install: setup wizard path.
    let mut a = Store::open(&dir, Some(false)).expect("a");
    let mut b = Store::open(&dir, Some(false)).expect("b");
    let hash = hash_password("correct horse battery").expect("hash");
    assert!(a.setup_decide(Some(&hash), 1000).expect("winner"));
    assert!(!b.setup_decide(None, 1001).expect("loser"));
    let snapshot = b.snapshot().expect("snap");
    assert_eq!(snapshot.state, SetupState::On);
    assert!(snapshot.has_password);
    // Session lifecycle: create, valid, expire, revoke.
    let token = a.create_session(2000, Some(60_000)).expect("session");
    assert!(a.session_valid(&token, 3000));
    assert!(!a.session_valid(&token, 62_001));
    let token2 = a.create_session(2000, None).expect("session2");
    assert!(a.session_valid(&token2, i64::MAX / 2));
    assert!(a.delete_session(&token2));
    assert!(!a.session_valid(&token2, 3000));
    // Password change revokes all.
    let token3 = a.create_session(2000, None).expect("session3");
    let hash2 = hash_password("another password 9").expect("hash2");
    a.set_password(&hash2, None, 4000).expect("change");
    assert!(!a.session_valid(&token3, 5000));
    assert!(verify_password(
        "another password 9",
        &a.password_hash().expect("hash read").expect("some")
    ));
    assert!(!verify_password(
        "correct horse battery",
        &a.password_hash().expect("hash read").expect("some")
    ));
    // CLI reset clears + decides off.
    let token4 = a.create_session(2000, None).expect("session4");
    let summary = cli_reset_password(&dir, 6000).expect("reset");
    assert!(summary.contains("requireLogin off"), "{summary}");
    assert!(!a.session_valid(&token4, 7000));
    let snapshot = a.snapshot().expect("snap after reset");
    assert_eq!(snapshot.state, SetupState::Off);
    assert!(!snapshot.has_password);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn argon2_phc_params_and_dummy() {
    let hash = hash_password("password-123").expect("hash");
    assert!(
        hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
        "{hash}"
    );
    assert!(verify_password("password-123", &hash));
    assert!(!verify_password("password-124", &hash));
    assert!(!verify_password("123456", &hash));
    verify_dummy("whatever");
    assert!(validate_new_password("short").is_err());
    assert!(validate_new_password("").is_err());
    assert!(validate_new_password(&"x".repeat(1025)).is_err());
    assert!(validate_new_password("long enough").is_ok());
}

#[test]
fn backoff_threshold_lockout_unlock() {
    let ip: IpAddr = "192.168.1.9".parse().expect("ip");
    let mut backoff = LoginBackoff::new();
    for (index, remaining) in [4, 3, 2, 1, 0].into_iter().enumerate() {
        let outcome = backoff.record_failure(ip, 1000 + i64::try_from(index).unwrap());
        assert_eq!(outcome.remaining, remaining);
        assert_eq!(outcome.retry_after, None);
    }
    let locked = backoff.record_failure(ip, 2000);
    assert!(
        locked
            .retry_after
            .is_some_and(|secs| (1..=60).contains(&secs))
    );
    let rows = backoff.list(2000);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["ip"], json!("192.168.1.9"));
    assert!(rows[0]["lockLevel"].as_u64().unwrap_or(0) >= 1);
    assert!(backoff.unlock("192.168.1.9"));
    assert_eq!(backoff.list(2000).len(), 0);
    // Success clears; window expiry clears.
    backoff.record_failure(ip, 3000);
    backoff.record_success(ip);
    assert_eq!(backoff.tracked(), 0);
    backoff.record_failure(ip, 3000);
    assert_eq!(backoff.list(3000 + BACKOFF_WINDOW_MS + 1).len(), 0);
}

#[test]
fn classify_gate_matrix() {
    for (path, class) in [
        ("/health", RouteClass::Public),
        ("/api/health/", RouteClass::Public),
        ("/api/auth/status", RouteClass::Public),
        ("/api/auth/login", RouteClass::Public),
        ("/api/setup", RouteClass::Public),
        ("/api/settings/require-login", RouteClass::Public),
        ("/api/version/check", RouteClass::Public),
        ("/api/changelog", RouteClass::Public),
        ("/api/tunnel/status", RouteClass::Public),
        ("/login", RouteClass::Public),
        ("/assets/app.js", RouteClass::Public),
        ("/api/settings", RouteClass::Dashboard),
        ("/api/keys", RouteClass::Dashboard),
        ("/api/unknown-thing", RouteClass::Dashboard),
        ("/uploads/logo.png", RouteClass::Dashboard),
        ("/api/security/lockouts", RouteClass::AlwaysProtected),
        ("/api/auth/totp", RouteClass::AlwaysProtected),
        ("/api/system/restart", RouteClass::AlwaysProtected),
        ("/api/version/update", RouteClass::AlwaysProtected),
        ("/api/settings/database", RouteClass::Database),
        (
            "/api/settings/database/prune",
            RouteClass::StorageMaintenance,
        ),
        (
            "/api/settings/database/vacuum",
            RouteClass::StorageMaintenance,
        ),
        ("/api/settings/database/stats", RouteClass::Dashboard),
        ("/dashboard/keys", RouteClass::DashboardPage),
        ("/v1/chat/completions", RouteClass::Engine),
        ("/responses", RouteClass::Engine),
        ("/nope", RouteClass::Other),
        ("/api/auth/reset-password", RouteClass::Dashboard),
    ] {
        assert_eq!(classify(path), class, "{path}");
    }
}

#[test]
fn csrf_and_cookie_shapes() {
    assert!(csrf_ok(Some("127.0.0.1:20128"), None, None, None));
    assert!(csrf_ok(
        Some("127.0.0.1:20128"),
        Some("http://127.0.0.1:20128"),
        None,
        Some("same-origin")
    ));
    assert!(!csrf_ok(
        Some("127.0.0.1:20128"),
        Some("http://evil.example"),
        None,
        None
    ));
    assert!(!csrf_ok(
        Some("127.0.0.1:20128"),
        None,
        None,
        Some("cross-site")
    ));
    let cookie = session_cookie("abc", Some(86_400), false);
    assert_eq!(
        cookie,
        "auth_token=abc; HttpOnly; SameSite=Lax; Path=/; Max-Age=86400"
    );
    assert!(session_cookie("abc", None, true).ends_with("; Secure"));
    assert_eq!(
        cookie_value(Some("x=1; auth_token=tok; y=2"), "auth_token"),
        Some("tok".to_string())
    );
    assert_eq!(session_ttl_ms(Some("15m")), Some(900_000));
    assert_eq!(session_ttl_ms(Some("never")), None);
    assert_eq!(session_ttl_ms(Some("bogus")), Some(86_400_000));
    assert_eq!(session_ttl_ms(None), Some(86_400_000));
    // x-forwarded-proto is trusted only from a loopback
    // peer (local TLS proxy); a LAN peer cannot assert
    // Secure, and unknown peer fails closed.
    let lo: IpAddr = "127.0.0.1".parse().expect("lo");
    let lan: IpAddr = "192.168.1.9".parse().expect("lan");
    assert!(cookie_secure(Some(lo), Some("https")));
    assert!(!cookie_secure(Some(lo), Some("http")));
    assert!(!cookie_secure(Some(lo), None));
    assert!(!cookie_secure(Some(lan), Some("https")));
    assert!(!cookie_secure(None, Some("https")));
}

#[test]
fn session_cap_evicts_oldest_and_hash_at_rest() {
    let dir = temp_dir("cap");
    let mut store = Store::open(&dir, Some(false)).expect("store");
    let first = store.create_session(1000, None).expect("first");
    // Only the SHA-256 is stored, never the bearer token.
    let stored: String = store
        .conn
        .query_row("SELECT token_hash FROM sessions", [], |row| row.get(0))
        .expect("row");
    assert_ne!(stored, first);
    assert_eq!(stored, router_core::sha256::hex_digest(first.as_bytes()));
    let mut last = String::new();
    for index in 0..MAX_SESSIONS {
        last = store.create_session(2000 + index, None).expect("fill");
    }
    assert_eq!(store.session_count(3000), MAX_SESSIONS);
    assert!(!store.session_valid(&first, 3000), "oldest evicted");
    assert!(store.session_valid(&last, 3000));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bind_matrix_names_missing_pieces() {
    let dir = temp_dir("bind");
    let lan: IpAddr = "0.0.0.0".parse().expect("ip");
    assert!(bind_verdict(&dir, "127.0.0.1".parse().expect("lo")).is_ok());
    // Fresh: login on with the default password, which
    // alone refuses LAN (plus no client key yet).
    let err = bind_verdict(&dir, lan).expect_err("refused");
    assert!(err.contains("still the default (123456)"), "{err}");
    assert!(err.contains("no active client key"), "{err}");
    assert!(!err.contains("requireLogin is not on"), "{err}");
    // Password + login on, still no key.
    let mut store = Store::open(&dir, Some(false)).expect("store");
    let hash = hash_password("password-123").expect("hash");
    store.set_password(&hash, Some(true), 1000).expect("set");
    drop(store);
    let err = bind_verdict(&dir, lan).expect_err("still refused");
    assert!(err.contains("no active client key"), "{err}");
    assert!(!err.contains("requireLogin"), "{err}");
    // Active key completes the matrix.
    let mut keys = crate::keys::KeyStore::open(&dir).expect("keys");
    let outcome = crate::keys::apply_op(
        &mut keys,
        "create",
        "",
        r#"{"name":"lan"}"#,
        "2026-12-23T00:00:00Z",
        &crate::keys::mint,
    );
    assert_eq!(outcome.status, 200);
    drop(keys);
    assert!(bind_verdict(&dir, lan).is_ok());
    let line = bind_doctor_line(&dir, "0.0.0.0:20128".parse().expect("addr"));
    assert!(line.contains("plain HTTP"), "{line}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_store_is_loud() {
    let dir = temp_dir("corrupt");
    std::fs::write(Store::db_path(&dir), b"not a database").expect("seed");
    assert!(Store::open(&dir, Some(false)).is_err());
    assert!(Store::snapshot_at(&dir).is_err());
    let line = doctor_line(&dir, 1000);
    assert!(line.contains("ERROR"), "{line}");
    let err = bind_verdict(&dir, "0.0.0.0".parse().expect("ip")).expect_err("refused");
    assert!(err.contains("auth store unreadable"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}
