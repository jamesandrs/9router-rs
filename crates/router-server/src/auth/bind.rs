use std::net::IpAddr;
use std::path::Path;

use serde_json::Value;

use super::store::{SetupState, Store, fresh_install};

// ---------- bind revisit ----------

/// Non-loopback bind verdict: allowed only with requireLogin
/// on + password set + at least one active client key.
/// Refusals name every missing piece; corrupt stores refuse
/// (fail closed). Loopback always passes. Hostnames never
/// reach here (IP literals only parse).
///
/// # Errors
/// For a non-loopback `ip` only, naming every missing piece:
/// requireLogin off, no dashboard password, password still the seeded
/// default, no active client key, or an unreadable auth/keys store
/// (fail-closed). Loopback always returns `Ok`.
pub fn bind_verdict(data_dir: &Path, ip: IpAddr) -> Result<(), String> {
    if crate::keys::is_loopback(ip) {
        return Ok(());
    }
    let mut missing: Vec<String> = Vec::new();
    match Store::snapshot_at(data_dir) {
        Ok(snapshot) => {
            if snapshot.state != SetupState::On {
                missing.push("requireLogin is not on".to_string());
            }
            if !snapshot.has_password {
                missing.push("no dashboard password is set".to_string());
            }
            if snapshot.default_password() {
                missing.push(
                    "dashboard password is still the default (123456); \
                     change it in Settings > Security first"
                        .to_string(),
                );
            }
        }
        Err(error) => missing.push(format!("auth store unreadable ({error})")),
    }
    // Never create the keys DB here: a refused bind attempt
    // must not turn a fresh install into an existing one
    // (fresh detection keys off its absence).
    if crate::keys::KeyStore::db_path(data_dir).exists() {
        match crate::keys::KeyStore::open(data_dir).and_then(|store| store.counts()) {
            Ok((_, active)) if active >= 1 => {}
            Ok(_) => missing.push("no active client key exists".to_string()),
            Err(error) => missing.push(format!("keys store unreadable ({error})")),
        }
    } else {
        missing.push("no active client key exists".to_string());
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "refusing non-loopback bind {ip}: {}; fix the above \
             (Settings > Security) first — there is no escape hatch",
            missing.join(", ")
        ))
    }
}

pub const PLAIN_HTTP_WARNING: &str = "plain HTTP on a non-loopback bind: the dashboard password, session cookie and client keys are sniffable on this network; put 9router-rs behind a tunnel or a TLS reverse proxy";

/// Doctor bind line: mode + verdict + plain-HTTP warning.
#[must_use]
pub fn bind_doctor_line(data_dir: &Path, bind: std::net::SocketAddr) -> String {
    if crate::keys::is_loopback(bind.ip()) {
        return "bind gate: loopback only — ok (non-loopback needs requireLogin on + changed password + active client key)"
            .to_string();
    }
    match bind_verdict(data_dir, bind.ip()) {
        Ok(()) => format!(
            "bind gate: non-loopback allowed (requireLogin on, password set, active client key); WARNING {PLAIN_HTTP_WARNING}"
        ),
        Err(error) => format!("bind gate: REFUSED — {error}"),
    }
}

/// Legacy auth keys still sitting in raw config (ignored;
/// stripped on next persist).
#[must_use]
pub fn legacy_config_auth_keys(data_dir: &Path) -> Vec<&'static str> {
    let Ok(content) = std::fs::read(data_dir.join("config.json")) else {
        return Vec::new();
    };
    let Ok(raw) = serde_json::from_slice::<Value>(&content) else {
        return Vec::new();
    };
    ["requireLogin", "password", "tokenVersion"]
        .into_iter()
        .filter(|key| raw.get(key).is_some())
        .collect()
}

/// Doctor auth line: state/counts/warnings only.
#[must_use]
pub fn doctor_line(data_dir: &Path, vault: &router_core::vault::Vault, now_ms: i64) -> String {
    let path = Store::db_path(data_dir);
    let legacy = legacy_config_auth_keys(data_dir);
    let legacy_note = if legacy.is_empty() {
        String::new()
    } else {
        format!(
            " WARNING legacy config auth keys ignored ({}; stripped on next settings save)",
            legacy.join(", ")
        )
    };
    if !path.exists() {
        let fresh = fresh_install(data_dir);
        return format!(
            "auth:     {} (no auth store yet){legacy_note}",
            if fresh {
                "fresh install, login on with default password 123456 on first serve (change it; loopback only until changed)"
            } else {
                "not set up, login off (existing install; set a password in Settings > Security to enable)"
            }
        );
    }
    match Store::open_with_vault(data_dir, None, vault.clone()) {
        Ok(store) => match store.snapshot() {
            Ok(snapshot) => {
                let sessions = store.session_count(now_ms);
                let state = match snapshot.state {
                    SetupState::On => "requireLogin ON",
                    SetupState::Off => "requireLogin off",
                    SetupState::Undecided if snapshot.fresh => {
                        "fresh install, default password seeds on first serve"
                    }
                    SetupState::Undecided => {
                        "not set up, login off (existing install; set a password in Settings > Security to enable)"
                    }
                };
                let hint = if snapshot.default_password() {
                    "; WARNING default password still set (123456) — change it in Settings > Security; non-loopback binds refused until changed"
                } else if snapshot.has_password {
                    "; forgotten password: `9router-rs auth reset-password` (local only)"
                } else {
                    ""
                };
                let totp_note = match store.totp_status(now_ms) {
                    Ok(status) if status.enabled && !store.totp_secret_openable() => {
                        "; ERROR TOTP secret unreadable (master key missing or wrong); \
                         login fails closed, recover with `9router-rs auth reset-password`"
                            .to_string()
                    }
                    Ok(status) if status.enabled => format!(
                        ", TOTP on ({} backup codes left){}",
                        status.backup_codes_remaining,
                        if snapshot.require_login() {
                            ""
                        } else {
                            " — dormant while login is off"
                        }
                    ),
                    Ok(status) if status.has_pending_setup => ", TOTP pending setup".to_string(),
                    _ => String::new(),
                };
                format!(
                    "auth:     {state}, password {}, {sessions} live session(s){totp_note}{hint}{legacy_note}",
                    if snapshot.has_password {
                        "set"
                    } else {
                        "not set"
                    }
                )
            }
            Err(error) => format!("auth:     ERROR reading {}: {error}", path.display()),
        },
        Err(error) => format!("auth:     ERROR reading {}: {error}", path.display()),
    }
}

/// CLI `auth reset-password` core: local file access only,
/// works while the server runs (WAL + per-request reads).
/// Returns the operator summary.
///
/// # Errors
/// When the auth store cannot be opened or created under `data_dir`,
/// its snapshot cannot be read, or the reset itself fails (backup or
/// SQLite update); see [`Store::open`] and
/// [`Store::reset_password`].
pub fn cli_reset_password(data_dir: &Path, now_ms: i64) -> Result<String, String> {
    let mut store = Store::open(data_dir, None)?;
    let had_password = store.snapshot()?.has_password;
    let revoked = store.reset_password(now_ms)?;
    Ok(format!(
        "dashboard password {}cleared, requireLogin off, {revoked} session(s) revoked; \
         set a new password in Settings > Security to re-enable login",
        if had_password { "" } else { "(none was set) " }
    ))
}
