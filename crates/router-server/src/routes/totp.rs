//! TOTP second-factor endpoints + login gate (unit T2).
//!
//! Wire shapes are Go/UI exact (`auth_totp.go` @ `82f140b`,
//! `web/src/api/endpoints/auth.ts`); hardened divergences
//! are listed in `auth/mod.rs`: setup requires login on
//! with a changed password, login checks TOTP before
//! backoff-clear/rotation/session, enable/disable guessing
//! shares the login backoff bucket, enable/disable revoke
//! other sessions, sealed-unopenable answers 503.

use crate::routes::auth::{auth_snapshot, peer_ip, session_token};
use crate::{
    AppState, HttpRequest, Response, State, Value, auth, auth_json_response, json, now_ms,
};

fn totp_error(status: u16, message: &str) -> Response {
    auth_json_response(status, &json!({"error": message}), None, None)
}

/// Record one failed second-factor attempt in the shared
/// per-IP login bucket and shape the answer: 401 with the
/// remaining count under the threshold, 429 + `Retry-After`
/// over it. `totp_required` keeps the login form's code
/// field revealed through lockout (UI-compatible).
fn totp_failure_response(
    state: &AppState,
    ip: std::net::IpAddr,
    message: &str,
    totp_required: bool,
    exact_error: bool,
) -> Response {
    let outcome = state.login_backoff.lock().map_or(
        auth::FailOutcome {
            remaining: 0,
            retry_after: None,
        },
        |mut backoff| backoff.record_failure(ip, now_ms()),
    );
    if let Some(retry) = outcome.retry_after {
        let mut body = json!({
            "error": format!(
                "Too many failed attempts. Try again in {retry}s. {}",
                auth::RESET_HINT
            ),
            "retryAfter": retry,
            "resetHint": auth::RESET_HINT,
        });
        if totp_required {
            body["totpRequired"] = json!(true);
        }
        auth_json_response(429, &body, None, Some(retry))
    } else {
        // Enable/disable keep Go's exact 401 body;
        // login carries the remaining count (Go shape).
        let mut body = if exact_error {
            json!({"error": message})
        } else {
            json!({
                "error": format!(
                    "{message} {} attempt(s) left before lockout.",
                    outcome.remaining
                ),
                "remainingBeforeLock": outcome.remaining,
            })
        };
        if totp_required {
            body["totpRequired"] = json!(true);
        }
        auth_json_response(401, &body, None, None)
    }
}

/// Login second-factor gate, called only after the
/// password verifies (no `totpRequired` oracle for
/// password guessers) and before backoff-clear, password
/// rotation, or session issuance — a failed code changes
/// nothing. Disarmed (or concurrently disabled) passes.
pub(crate) fn login_totp_gate(
    state: &AppState,
    ip: std::net::IpAddr,
    code: &str,
) -> Result<(), Box<Response>> {
    let verdict = state.auth.lock().map_or_else(
        |_| Err("auth store lock poisoned".to_string()),
        |mut guard| match guard.as_mut() {
            Some(store) => match store.snapshot() {
                Ok(snapshot) if snapshot.totp_enabled() => {
                    store.totp_verify_login(code, now_ms()).map(Some)
                }
                Ok(_) => Ok(None),
                Err(error) => Err(error),
            },
            None => Err(state
                .auth_error
                .clone()
                .unwrap_or_else(|| "unknown error".to_string())),
        },
    );
    match verdict {
        Ok(None | Some(true)) => Ok(()),
        Ok(Some(false)) => {
            if let Ok(guard) = state.auth.lock()
                && let Some(store) = guard.as_ref()
            {
                store.record_audit(now_ms(), "totp-login-fail", "");
            }
            Err(Box::new(totp_failure_response(
                state,
                ip,
                "Invalid authenticator code.",
                true,
                false,
            )))
        }
        // Sealed secret unopenable / store failure: fail
        // closed, never Go's silent disable.
        Err(error) => Err(Box::new(totp_error(503, &error))),
    }
}

pub(crate) async fn api_totp_get(State(state): State) -> Response {
    if let Err(response) = auth_snapshot(&state) {
        return *response;
    }
    let status = state.auth.lock().map_or_else(
        |_| Err("auth store lock poisoned".to_string()),
        |guard| match guard.as_ref() {
            Some(store) => store.totp_status(now_ms()),
            None => Err(state
                .auth_error
                .clone()
                .unwrap_or_else(|| "unknown error".to_string())),
        },
    );
    match status {
        Ok(status) => auth_json_response(
            200,
            &json!({
                "enabled": status.enabled,
                "backupCodesRemaining": status.backup_codes_remaining,
                "hasPendingSetup": status.has_pending_setup,
            }),
            None,
            None,
        ),
        Err(error) => totp_error(503, &error),
    }
}

fn totp_setup(state: &AppState, snapshot: auth::Snapshot) -> Response {
    // Hardening vs Go: arming a second factor needs login
    // on with an operator-chosen password. Under login-off
    // open access any dashboard reacher holds an
    // auto-session; under the seeded default the password
    // is well-known. Already-enabled keeps Go's exact 400
    // from the store, so the precondition only gates the
    // disarmed path.
    let precondition =
        snapshot.require_login() && snapshot.has_password && snapshot.password_changed;
    if !snapshot.totp_enabled() && !precondition {
        return totp_error(
            400,
            "TOTP setup requires login to be on with a changed password; \
             change the dashboard password first, then set up TOTP",
        );
    }
    let setup = state.auth.lock().map_or_else(
        |_| {
            Err(auth::TotpError::Store(
                "auth store lock poisoned".to_string(),
            ))
        },
        |mut guard| match guard.as_mut() {
            Some(store) => store.totp_start_setup(now_ms()),
            None => Err(auth::TotpError::Store(
                state
                    .auth_error
                    .clone()
                    .unwrap_or_else(|| "unknown error".to_string()),
            )),
        },
    );
    match setup {
        // Shown once; `auth_json_response` sets no-store.
        Ok(setup) => auth_json_response(
            200,
            &json!({
                "secret": setup.secret,
                "otpauthUrl": setup.otpauth_url,
                "backupCodes": setup.backup_codes,
            }),
            None,
            None,
        ),
        Err(auth::TotpError::AlreadyEnabled) => totp_error(400, "TOTP is already enabled"),
        Err(error) => totp_error(503, &error.to_string()),
    }
}

/// Enable/disable share the shape: verify against the
/// store, revoke other sessions on success (caller's
/// kept), wrong codes feed the login backoff bucket.
fn totp_toggle(state: &AppState, req: &HttpRequest, enable: bool, code: &str) -> Response {
    let verdict = state.auth.lock().map_or_else(
        |_| Err("auth store lock poisoned".to_string()),
        |mut guard| match guard.as_mut() {
            Some(store) => {
                let ok = if enable {
                    store.totp_enable(code, now_ms())
                } else {
                    store.totp_disable(code, now_ms())
                };
                if ok == Ok(true)
                    && let Some(token) = session_token(req)
                {
                    store.revoke_other_sessions(&token);
                }
                ok
            }
            None => Err(state
                .auth_error
                .clone()
                .unwrap_or_else(|| "unknown error".to_string())),
        },
    );
    match verdict {
        Ok(true) => {
            let ip = peer_ip(req).unwrap_or(std::net::IpAddr::from([127, 0, 0, 1]));
            if let Ok(mut backoff) = state.login_backoff.lock() {
                backoff.record_success(ip);
            }
            auth_json_response(200, &json!({"enabled": enable}), None, None)
        }
        Ok(false) => {
            let ip = peer_ip(req).unwrap_or(std::net::IpAddr::from([127, 0, 0, 1]));
            if enable {
                // Go exact under the threshold; the shared
                // bucket bounds session-holder guessing.
                totp_failure_response(state, ip, "Invalid authenticator code", false, true)
            } else {
                totp_failure_response(
                    state,
                    ip,
                    "Invalid authenticator or backup code",
                    false,
                    true,
                )
            }
        }
        Err(error) => totp_error(503, &error),
    }
}

pub(crate) async fn api_totp_post(req: HttpRequest, State(state): State, body: String) -> Response {
    let snapshot = match auth_snapshot(&state) {
        Ok(snapshot) => snapshot,
        Err(response) => return *response,
    };
    if body.len() > auth::MAX_AUTH_BODY {
        return totp_error(400, "invalid JSON");
    }
    let Ok(parsed) = serde_json::from_str::<Value>(&body) else {
        return totp_error(400, "invalid JSON");
    };
    let action = parsed.get("action").and_then(Value::as_str).unwrap_or("");
    let code = parsed
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    match action {
        "setup" => totp_setup(&state, snapshot),
        "enable" => totp_toggle(&state, &req, true, &code),
        "disable" => totp_toggle(&state, &req, false, &code),
        _ => totp_error(400, "Unknown action"),
    }
}
