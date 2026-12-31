//! TOTP second-factor endpoints + login gate (unit T2).
//!
//! Wire shapes are Go/UI exact (`auth_totp.go` @ `82f140b`,
//! `web/src/api/endpoints/auth.ts`); hardened divergences
//! are listed in `auth/mod.rs`: setup requires login on
//! with a changed password, login checks TOTP before
//! backoff-clear/rotation/session, enable/disable guessing
//! shares the login backoff bucket and every code verify
//! is throttled *before* verification once the bucket is
//! at threshold (correct code included — it waits out the
//! window; verify-first would leave a 6-digit code
//! brute-forceable past the threshold), enable/disable revoke
//! other sessions, sealed-unopenable answers 503.

use crate::routes::auth::{auth_snapshot, peer_ip, session_token};
use crate::{
    AppState, HttpRequest, Response, State, Value, auth, auth_json_response, json, now_ms,
};

fn totp_error(status: u16, message: &str) -> Response {
    auth_json_response(status, &json!({"error": message}), None, None)
}

/// Shape one failed/throttled second-factor answer from
/// an already-recorded backoff outcome: 401 with the
/// remaining count under the threshold, 429 +
/// `Retry-After` over it. `totp_required` keeps the login
/// form's code field revealed through lockout
/// (UI-compatible). Recording happens in the caller,
/// under the auth lock, so throttle-check + verify +
/// record serialize against concurrent guesses.
fn totp_failure_response(
    outcome: auth::FailOutcome,
    message: &str,
    totp_required: bool,
    exact_error: bool,
) -> Response {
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

/// Throttle verdict before any code verification:
/// `Ok(Some(retry))` = bucket at threshold, answer 429
/// without verifying (correct code waits too);
/// `Err(())` = backoff lock poisoned, fail closed.
fn totp_throttled(state: &AppState, ip: std::net::IpAddr) -> Result<Option<u64>, ()> {
    state
        .login_backoff
        .lock()
        .map(|mut backoff| backoff.throttled(ip, now_ms()))
        .map_err(|_| ())
}

/// Record a failed code in the shared bucket; a poisoned
/// lock answers the 429 shape (fail closed, never a
/// free guess).
fn totp_record_failure(state: &AppState, ip: std::net::IpAddr) -> auth::FailOutcome {
    state.login_backoff.lock().map_or(
        auth::FailOutcome {
            remaining: 0,
            retry_after: Some(60),
        },
        |mut backoff| backoff.record_failure(ip, now_ms()),
    )
}

fn throttled_outcome(retry: u64) -> auth::FailOutcome {
    auth::FailOutcome {
        remaining: 0,
        retry_after: Some(retry),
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
    // The auth lock is held across throttle-check,
    // verify, and failure-record so concurrent guesses
    // cannot all pass the check before any failure lands.
    let verdict: Result<(), Box<Response>> = match state.auth.lock() {
        Err(_) => Err(Box::new(totp_error(503, "auth store lock poisoned"))),
        Ok(mut guard) => match guard.as_mut() {
            None => Err(Box::new(totp_error(
                503,
                state.auth_error.as_deref().unwrap_or("unknown error"),
            ))),
            Some(store) => match store.snapshot() {
                Err(error) => Err(Box::new(totp_error(503, &error))),
                // Disarmed (or concurrently disabled) passes:
                // the password factor alone decides, a filled
                // bucket never blocks a correct password.
                Ok(snapshot) if !snapshot.totp_enabled() => Ok(()),
                Ok(_) => match totp_throttled(state, ip) {
                    Err(()) => Err(Box::new(totp_error(
                        503,
                        "login backoff unavailable; TOTP verification is fail-closed",
                    ))),
                    Ok(Some(retry)) => Err(Box::new(totp_failure_response(
                        throttled_outcome(retry),
                        "Invalid authenticator code.",
                        true,
                        false,
                    ))),
                    Ok(None) => match store.totp_verify_login(code, now_ms()) {
                        Ok(true) => Ok(()),
                        Ok(false) => {
                            store.record_audit(now_ms(), "totp-login-fail", "");
                            let outcome = totp_record_failure(state, ip);
                            Err(Box::new(totp_failure_response(
                                outcome,
                                "Invalid authenticator code.",
                                true,
                                false,
                            )))
                        }
                        // Sealed secret unopenable / store
                        // failure: fail closed, never Go's
                        // silent disable.
                        Err(error) => Err(Box::new(totp_error(503, &error))),
                    },
                },
            },
        },
    };
    verdict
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
    let ip = peer_ip(req).unwrap_or(std::net::IpAddr::from([127, 0, 0, 1]));
    // Auth lock held across throttle-check + verify +
    // record (see login gate): guessing is bounded even
    // under concurrent session-holder attempts.
    let verdict: Result<(), Box<Response>> = match state.auth.lock() {
        Err(_) => Err(Box::new(totp_error(503, "auth store lock poisoned"))),
        Ok(mut guard) => match guard.as_mut() {
            None => Err(Box::new(totp_error(
                503,
                state.auth_error.as_deref().unwrap_or("unknown error"),
            ))),
            Some(store) => match totp_throttled(state, ip) {
                Err(()) => Err(Box::new(totp_error(
                    503,
                    "login backoff unavailable; TOTP verification is fail-closed",
                ))),
                Ok(Some(retry)) => Err(Box::new(totp_failure_response(
                    throttled_outcome(retry),
                    if enable {
                        "Invalid authenticator code"
                    } else {
                        "Invalid authenticator or backup code"
                    },
                    false,
                    true,
                ))),
                Ok(None) => {
                    let ok = if enable {
                        store.totp_enable(code, now_ms())
                    } else {
                        store.totp_disable(code, now_ms())
                    };
                    match ok {
                        Ok(true) => {
                            if let Some(token) = session_token(req) {
                                store.revoke_other_sessions(&token);
                            }
                            if let Ok(mut backoff) = state.login_backoff.lock() {
                                backoff.record_success(ip);
                            }
                            Ok(())
                        }
                        Ok(false) => {
                            let outcome = totp_record_failure(state, ip);
                            Err(Box::new(totp_failure_response(
                                outcome,
                                if enable {
                                    "Invalid authenticator code"
                                } else {
                                    "Invalid authenticator or backup code"
                                },
                                false,
                                true,
                            )))
                        }
                        Err(error) => Err(Box::new(totp_error(503, &error))),
                    }
                }
            },
        },
    };
    match verdict {
        Ok(()) => auth_json_response(200, &json!({"enabled": enable}), None, None),
        Err(response) => *response,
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
