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
        totp: TotpState::Disarmed,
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
        totp: TotpState::Disarmed,
    };
    assert!(!existing.require_login());
    assert!(existing.open_access());
    let on = Snapshot {
        state: SetupState::On,
        fresh: false,
        has_password: true,
        password_changed: true,
        totp: TotpState::Disarmed,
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
    // At threshold the pre-verify throttle engages
    // (TOTP correct code waits); below it, it does not.
    assert!(backoff.throttled(ip, 2000).is_some());
    assert_eq!(
        backoff.throttled("192.168.1.10".parse().expect("ip2"), 2000),
        None
    );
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
    assert_eq!(backoff.throttled(ip, 2000), None);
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
    let line = doctor_line(&dir, &router_core::vault::Vault::disabled(), 1000);
    assert!(line.contains("ERROR"), "{line}");
    let err = bind_verdict(&dir, "0.0.0.0".parse().expect("ip")).expect_err("refused");
    assert!(err.contains("auth store unreadable"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

const TOTP_NOW_MS: i64 = 2_000_000_000_000;

fn totp_store(dir: &std::path::Path, master: u8) -> Store {
    Store::open_with_vault(
        dir,
        Some(false),
        router_core::vault::Vault::new([master; 32]),
    )
    .expect("totp store")
}

fn armed_store(dir: &std::path::Path) -> (Store, TotpSetup) {
    let mut store = totp_store(dir, 7);
    let setup = store.totp_start_setup(TOTP_NOW_MS).expect("setup");
    let code = totp::code(&setup.secret, TOTP_NOW_MS / 1000).expect("code");
    assert!(store.totp_enable(&code, TOTP_NOW_MS).expect("enable"));
    (store, setup)
}

#[test]
fn totp_setup_enable_login_replay_and_backup() {
    let dir = temp_dir("totp-flow");
    let mut store = totp_store(&dir, 7);
    let status = store.totp_status(TOTP_NOW_MS).expect("status");
    assert!(!status.enabled && !status.has_pending_setup);
    assert_eq!(status.backup_codes_remaining, 0);

    let setup = store.totp_start_setup(TOTP_NOW_MS).expect("setup");
    assert_eq!(setup.backup_codes.len(), 10);
    assert!(setup.otpauth_url.contains(&setup.secret));
    let status = store.totp_status(TOTP_NOW_MS).expect("pending status");
    assert!(!status.enabled && status.has_pending_setup);
    assert_eq!(status.backup_codes_remaining, 0);
    // Pending does not verify at login, wrong enable fails.
    let code = totp::code(&setup.secret, TOTP_NOW_MS / 1000).expect("code");
    assert!(
        !store
            .totp_verify_login(&code, TOTP_NOW_MS)
            .expect("pending login")
    );
    assert!(
        !store
            .totp_enable("000000", TOTP_NOW_MS)
            .expect("wrong enable")
    );
    assert!(store.totp_enable(&code, TOTP_NOW_MS).expect("enable"));

    let status = store.totp_status(TOTP_NOW_MS).expect("armed status");
    assert!(status.enabled && !status.has_pending_setup);
    assert_eq!(status.backup_codes_remaining, 10);
    assert!(store.snapshot().expect("snap").totp_enabled());
    // Setup while enabled is Go's exact refusal.
    assert!(matches!(
        store.totp_start_setup(TOTP_NOW_MS),
        Err(TotpError::AlreadyEnabled)
    ));
    // The enable code is replay-dead at login; next step works once.
    assert!(
        !store
            .totp_verify_login(&code, TOTP_NOW_MS)
            .expect("replay enable code")
    );
    let next_ms = TOTP_NOW_MS + 30_000;
    let next = totp::code(&setup.secret, next_ms / 1000).expect("next code");
    assert!(store.totp_verify_login(&next, next_ms).expect("login code"));
    assert!(
        !store
            .totp_verify_login(&next, next_ms)
            .expect("replay login code")
    );
    // Backup code: single-use, undashed paste accepted.
    let backup = setup.backup_codes[0].clone();
    assert!(
        store
            .totp_verify_login(&backup.replace('-', "").to_lowercase(), next_ms)
            .expect("backup login")
    );
    assert!(
        !store
            .totp_verify_login(&backup, next_ms)
            .expect("backup reuse")
    );
    assert_eq!(
        store
            .totp_status(next_ms)
            .expect("status")
            .backup_codes_remaining,
        9
    );
    // Secret never persisted in plaintext.
    let raw = std::fs::read(Store::db_path(&dir)).expect("db bytes");
    assert!(
        !raw.windows(setup.secret.len())
            .any(|w| w == setup.secret.as_bytes()),
        "plaintext secret in auth DB"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn totp_pending_expires_and_disable_wipes() {
    let dir = temp_dir("totp-expire");
    let mut store = totp_store(&dir, 7);
    let setup = store.totp_start_setup(TOTP_NOW_MS).expect("setup");
    let later = TOTP_NOW_MS + totp::PENDING_TTL_MS;
    assert!(!store.totp_status(later).expect("status").has_pending_setup);
    let code = totp::code(&setup.secret, later / 1000).expect("code");
    assert!(!store.totp_enable(&code, later).expect("expired enable"));
    assert!(!store.totp_status(later).expect("status").has_pending_setup);

    // Re-setup, enable, disable with a backup code.
    let (mut store, setup) = armed_store(&dir);
    assert!(
        !store
            .totp_disable("000000", TOTP_NOW_MS)
            .expect("wrong disable")
    );
    assert!(
        store
            .totp_disable(&setup.backup_codes[1], TOTP_NOW_MS)
            .expect("backup disable")
    );
    let status = store.totp_status(TOTP_NOW_MS).expect("status");
    assert!(!status.enabled && status.backup_codes_remaining == 0);
    assert!(!store.snapshot().expect("snap").totp_enabled());
    // Disable while disarmed: no state oracle.
    assert!(
        !store
            .totp_disable(&setup.backup_codes[2], TOTP_NOW_MS)
            .expect("again")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn totp_sealed_unopenable_fails_closed() {
    let dir = temp_dir("totp-sealed");
    let (store, setup) = armed_store(&dir);
    drop(store);
    // Wrong master: verify/disable error, never silent-off.
    let mut wrong = totp_store(&dir, 9);
    let next_ms = TOTP_NOW_MS + 30_000;
    let code = totp::code(&setup.secret, next_ms / 1000).expect("code");
    let err = wrong
        .totp_verify_login(&code, next_ms)
        .expect_err("fail closed");
    assert!(err.contains("unreadable"), "{err}");
    assert!(wrong.totp_disable(&code, next_ms).is_err());
    assert!(wrong.totp_status(next_ms).expect("status").enabled);
    drop(wrong);
    // No master at all: setup refuses, no plaintext fallback.
    let dir2 = temp_dir("totp-nomaster");
    let mut bare =
        Store::open_with_vault(&dir2, Some(false), router_core::vault::Vault::disabled())
            .expect("bare store");
    assert!(matches!(
        bare.totp_start_setup(TOTP_NOW_MS),
        Err(TotpError::Unavailable(_))
    ));
    assert!(
        !bare
            .totp_status(TOTP_NOW_MS)
            .expect("status")
            .has_pending_setup
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

#[test]
fn totp_migration_on_pre_totp_db_and_reset_clears() {
    let dir = temp_dir("totp-migrate");
    // Pre-T1 schema: singleton without any totp columns.
    {
        let conn = rusqlite::Connection::open(Store::db_path(&dir)).expect("seed db");
        conn.execute_batch(
            "CREATE TABLE dashboard_auth (\
               id INTEGER PRIMARY KEY CHECK (id = 1), \
               setup_state TEXT NOT NULL DEFAULT 'undecided', \
               fresh INTEGER NOT NULL DEFAULT 0, \
               password_hash TEXT, \
               password_changed INTEGER NOT NULL DEFAULT 1, \
               updated_ms INTEGER NOT NULL DEFAULT 0); \
             INSERT INTO dashboard_auth (id, setup_state) VALUES (1, 'off');",
        )
        .expect("seed schema");
    }
    // Read-only snapshot over the unmigrated DB: disarmed.
    assert!(!Store::snapshot_at(&dir).expect("snap").totp_enabled());
    let (mut store, setup) = armed_store(&dir);
    assert!(store.totp_status(TOTP_NOW_MS).expect("status").enabled);
    // CLI reset clears TOTP with the password.
    store.reset_password(TOTP_NOW_MS).expect("reset");
    let status = store.totp_status(TOTP_NOW_MS).expect("status");
    assert!(!status.enabled && status.backup_codes_remaining == 0);
    assert!(
        !store
            .totp_verify_login(&setup.backup_codes[0], TOTP_NOW_MS)
            .expect("backup after reset")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn totp_rewrap_rotates_armed_and_pending_partial_fails_named() {
    // Armed secret rewraps; only the new master opens it.
    let dir = temp_dir("totp-rewrap");
    let (mut store, setup) = armed_store(&dir);
    assert_eq!(store.totp_sealed_count(), 1);
    let (rewrapped, failures) = store.rewrap_totp([8u8; 32]);
    assert_eq!((rewrapped, failures.len()), (1, 0), "{failures:?}");
    store.set_vault(router_core::vault::Vault::new([8u8; 32]));
    let next_ms = TOTP_NOW_MS + 30_000;
    let code = totp::code(&setup.secret, next_ms / 1000).expect("code");
    assert!(store.totp_verify_login(&code, next_ms).expect("verify"));
    // Partial pair: rotation names it, login fails closed
    // (armed flag still set, never silent disarm).
    store
        .conn
        .execute(
            "UPDATE dashboard_auth SET totp_secret_cipher = '' WHERE id = 1",
            [],
        )
        .expect("tear pair");
    let (rewrapped, failures) = store.rewrap_totp([9u8; 32]);
    assert_eq!(rewrapped, 0);
    assert!(
        failures.iter().any(|f| f.contains("partial sealed pair")),
        "{failures:?}"
    );
    assert!(store.snapshot().expect("snap").totp_enabled());
    assert!(store.totp_status(next_ms).expect("status").enabled);
    assert!(!store.totp_secret_openable());
    let err = store
        .totp_verify_login(&code, next_ms + 30_000)
        .expect_err("partial fails closed");
    assert!(err.contains("unreadable"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);

    // Pending setup rewraps too; enable works under the
    // new master only.
    let dir = temp_dir("totp-rewrap-pending");
    let mut store = totp_store(&dir, 7);
    let setup = store.totp_start_setup(TOTP_NOW_MS).expect("setup");
    let (rewrapped, failures) = store.rewrap_totp([8u8; 32]);
    assert_eq!((rewrapped, failures.len()), (1, 0), "{failures:?}");
    store.set_vault(router_core::vault::Vault::new([8u8; 32]));
    let code = totp::code(&setup.secret, TOTP_NOW_MS / 1000).expect("code");
    assert!(store.totp_enable(&code, TOTP_NOW_MS).expect("enable"));
    let _ = std::fs::remove_dir_all(&dir);
}
