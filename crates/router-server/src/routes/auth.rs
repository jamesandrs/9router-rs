//! Dashboard auth wiring: session gate, setup, login, lockouts.

use crate::{
    AppState, HttpRequest, HttpResponse, Response, State, Value, auth, auth_json_response,
    envelope_error_response, flat_error_response, fresh_raw, header, json, keys, now_ms,
    persist_raw, web,
};

pub(crate) fn header_str<'a>(req: &'a HttpRequest, name: &str) -> Option<&'a str> {
    req.headers().get(name).and_then(|v| v.to_str().ok())
}

pub(crate) fn peer_ip(req: &HttpRequest) -> Option<std::net::IpAddr> {
    req.peer_addr().map(|addr| addr.ip())
}

pub(crate) fn request_is_local(req: &HttpRequest) -> bool {
    peer_ip(req).is_some_and(keys::is_loopback)
}

pub(crate) fn cookie_secure_for(req: &HttpRequest) -> bool {
    auth::cookie_secure(peer_ip(req), header_str(req, "x-forwarded-proto"))
}

/// Auth snapshot, or the fail-closed 503 (corrupt store).
pub(crate) fn auth_snapshot(state: &AppState) -> Result<auth::Snapshot, Box<Response>> {
    let unavailable = |reason: &str| {
        Box::new(envelope_error_response(
            503,
            &format!("dashboard auth store unavailable: {reason}"),
        ))
    };
    match state.auth.lock() {
        Ok(guard) => match guard.as_ref() {
            Some(store) => store.snapshot().map_err(|e| unavailable(&e)),
            None => Err(unavailable(
                state.auth_error.as_deref().unwrap_or("unknown error"),
            )),
        },
        Err(_) => Err(unavailable("auth store lock poisoned")),
    }
}

pub(crate) fn session_token(req: &HttpRequest) -> Option<String> {
    auth::cookie_value(header_str(req, "cookie"), auth::COOKIE_NAME)
        .filter(|token| !token.is_empty())
}

pub(crate) fn has_valid_session(state: &AppState, req: &HttpRequest) -> bool {
    let Some(token) = session_token(req) else {
        return false;
    };
    state.auth.lock().is_ok_and(|guard| {
        guard
            .as_ref()
            .is_some_and(|store| store.session_valid(&token, now_ms()))
    })
}

/// Mint a session and render its cookie (TTL from the
/// stored `sessionTimeout`).
pub(crate) fn issue_session_cookie(state: &AppState, req: &HttpRequest) -> Option<String> {
    let ttl_ms = auth::session_ttl_ms(
        fresh_raw(state)
            .get("sessionTimeout")
            .and_then(Value::as_str),
    );
    let token = state.auth.lock().ok().and_then(|mut guard| {
        guard
            .as_mut()
            .and_then(|store| store.create_session(now_ms(), ttl_ms).ok())
    })?;
    Some(auth::session_cookie(
        &token,
        ttl_ms.map(|ttl| ttl / 1000),
        cookie_secure_for(req),
    ))
}

/// Open-access auto-session: while login is off (or an
/// existing install is undecided) the always-protected
/// routes still demand a session (Go parity), so a loopback
/// status/require-login read mints one for the operator's
/// browser. Loopback peer + loopback Host only; turning
/// login on revokes these, so one can never bypass a later
/// password. Returns the cookie to set, if minted.
pub(crate) fn maybe_auto_session(
    state: &AppState,
    req: &HttpRequest,
    snapshot: auth::Snapshot,
) -> Option<String> {
    if !snapshot.open_access() || has_valid_session(state, req) {
        return None;
    }
    if !request_is_local(req) || !header_str(req, "host").is_some_and(keys::host_is_loopback) {
        return None;
    }
    issue_session_cookie(state, req)
}

pub(crate) fn csrf_ok_for(req: &HttpRequest) -> bool {
    auth::csrf_ok(
        header_str(req, "host"),
        header_str(req, "origin"),
        header_str(req, "referer"),
        header_str(req, "sec-fetch-site"),
    )
}

pub(crate) fn loopback_guard_ok(req: &HttpRequest) -> bool {
    keys::guard(
        peer_ip(req),
        header_str(req, "host"),
        header_str(req, "origin"),
        header_str(req, "referer"),
        header_str(req, "sec-fetch-site"),
    )
    .is_ok()
}

/// Dashboard gate middleware (deny-default `/api/*`):
/// public routes pass, engine lanes are untouched, normal
/// dashboard routes need a session once login is on,
/// always-protected routes need one even when it is off
/// (storage-maintenance trio excepted login-off, Go
/// parity), database export/import take a session or the
/// login-off loopback guard (plus the export password
/// header path), and `/dashboard/*` pages bounce to
/// `/login`. A client key never counts here; a session
/// never counts on `/v1`. Mutating dashboard requests are
/// CSRF-checked (Origin/Referer/Sec-Fetch vs Host).
pub(crate) async fn dashboard_gate(
    req: actix_web::dev::ServiceRequest,
    next: actix_web::middleware::Next<actix_web::body::BoxBody>,
) -> Result<actix_web::dev::ServiceResponse<actix_web::body::BoxBody>, actix_web::Error> {
    let path = req.path().to_string();
    let class = auth::classify(&path);
    let mutating = matches!(
        *req.method(),
        actix_web::http::Method::POST
            | actix_web::http::Method::PUT
            | actix_web::http::Method::PATCH
            | actix_web::http::Method::DELETE
    );
    let deny = |req: actix_web::dev::ServiceRequest, response: Response| {
        Ok(req.into_response(response).map_into_boxed_body())
    };
    match class {
        auth::RouteClass::Engine | auth::RouteClass::Other => return next.call(req).await,
        auth::RouteClass::Public => {
            // Login/setup/logout mutations are CSRF-checked
            // even though they are sessionless.
            let auth_mutation = matches!(
                path.trim_end_matches('/'),
                "/api/auth/login" | "/api/auth/logout" | "/api/setup"
            );
            if mutating && auth_mutation && !csrf_ok_for(req.request()) {
                return deny(
                    req,
                    flat_error_response(403, "Cross-site request is prohibited"),
                );
            }
            return next.call(req).await;
        }
        _ => {}
    }
    let Some(state) = req
        .app_data::<web::Data<std::sync::Arc<AppState>>>()
        .map(|data| data.get_ref().clone())
    else {
        return next.call(req).await;
    };
    let snapshot = match auth_snapshot(&state) {
        Ok(snapshot) => snapshot,
        Err(response) => return deny(req, *response),
    };
    let session = has_valid_session(&state, req.request());
    if class == auth::RouteClass::DashboardPage {
        if (snapshot.gate_requires_session() || snapshot.require_login()) && !session {
            let mut response = HttpResponse::Found();
            response.insert_header((header::LOCATION, "/login"));
            return deny(req, response.finish());
        }
        return next.call(req).await;
    }
    if mutating && !csrf_ok_for(req.request()) {
        return deny(
            req,
            envelope_error_response(403, "Cross-site request is prohibited"),
        );
    }
    let allowed = match class {
        auth::RouteClass::Dashboard => !snapshot.gate_requires_session() || session,
        auth::RouteClass::AlwaysProtected => session,
        auth::RouteClass::StorageMaintenance => session || !snapshot.gate_requires_session(),
        auth::RouteClass::Database => {
            session
                || (!snapshot.gate_requires_session() && loopback_guard_ok(req.request()))
                // Export password-header path (Go): admitted
                // to the handler, which re-verifies the value.
                || (*req.method() == actix_web::http::Method::GET
                    && header_str(req.request(), "x-9r-password")
                        .is_some_and(|v| !v.is_empty()))
        }
        _ => true,
    };
    if allowed {
        next.call(req).await
    } else {
        let message = if class == auth::RouteClass::Dashboard {
            "Unauthorized: dashboard session required"
        } else {
            "Unauthorized: admin session required"
        };
        deny(req, envelope_error_response(401, message))
    }
}

pub(crate) async fn require_login(req: HttpRequest, State(state): State) -> Response {
    let snapshot = match auth_snapshot(&state) {
        Ok(snapshot) => snapshot,
        Err(response) => return *response,
    };
    let cookie = maybe_auto_session(&state, &req, snapshot);
    let authenticated = has_valid_session(&state, &req) || snapshot.open_access();
    auth_json_response(
        200,
        &json!({
            "requireLogin": snapshot.require_login(),
            "tunnelDashboardAccess": false,
            "tunnelUrl": "",
            "tailscaleUrl": "",
            "authenticated": authenticated,
        }),
        cookie,
        None,
    )
}

pub(crate) async fn auth_status(req: HttpRequest, State(state): State) -> Response {
    let snapshot = match auth_snapshot(&state) {
        Ok(snapshot) => snapshot,
        Err(response) => return *response,
    };
    let cookie = maybe_auto_session(&state, &req, snapshot);
    let authenticated = has_valid_session(&state, &req) || snapshot.open_access();
    auth_json_response(
        200,
        &auth::status_view(
            snapshot,
            authenticated,
            request_is_local(&req),
            &fresh_raw(&state),
        ),
        cookie,
        None,
    )
}

pub(crate) async fn api_setup_get(req: HttpRequest, State(state): State) -> Response {
    let snapshot = match auth_snapshot(&state) {
        Ok(snapshot) => snapshot,
        Err(response) => return *response,
    };
    auth_json_response(
        200,
        &json!({
            "status": snapshot.state == auth::SetupState::Undecided && snapshot.fresh,
            "databaseType": "sqlite",
            "requestIsLocal": request_is_local(&req),
        }),
        None,
        None,
    )
}

/// Best-effort personal-mode nav hide after the auth
/// commit (Go `advancedMode: false`): failure never
/// un-decides setup.
pub(crate) fn apply_personal_nav(state: &AppState) {
    let mut raw = fresh_raw(state);
    raw.insert(
        "navVisibility".to_string(),
        json!({"hidden": ["plans", "jailbreak"]}),
    );
    if let Err(response) = persist_raw(state, &raw) {
        tracing::warn!("setup nav visibility persist failed: {}", response.status());
    }
}

fn setup_fail(status: u16, message: &str) -> Response {
    auth_json_response(
        status,
        &json!({"success": false, "error": message}),
        None,
        None,
    )
}

fn setup_decide_response(
    state: &AppState,
    req: &HttpRequest,
    advanced: bool,
    hash: Option<&str>,
    skipped: bool,
) -> Response {
    let winner = state.auth.lock().ok().and_then(|mut guard| {
        guard
            .as_mut()
            .and_then(|store| store.setup_decide(hash, now_ms()).ok())
    });
    match winner {
        Some(true) => {
            if !advanced {
                apply_personal_nav(state);
            }
            let cookie = issue_session_cookie(state, req);
            if skipped {
                auth_json_response(
                    200,
                    &json!({
                        "success": true,
                        "passwordSkipped": true,
                        "warning": auth::WARN_SETUP_SKIPPED,
                    }),
                    cookie,
                    None,
                )
            } else {
                auth_json_response(200, &json!({"success": true}), cookie, None)
            }
        }
        Some(false) => setup_fail(
            403,
            "Setup already completed or password path already chosen",
        ),
        None => setup_fail(500, "Failed to record setup"),
    }
}

async fn setup_with_password(
    state: &AppState,
    req: &HttpRequest,
    advanced: bool,
    password: String,
) -> Response {
    let Ok(_permit) = state.verify_semaphore.clone().try_acquire_owned() else {
        return auth_json_response(
            429,
            &json!({
                "success": false,
                "error": "Too many authentication attempts. Try again in 1s.",
                "retryAfter": 1,
            }),
            None,
            Some(1),
        );
    };
    let hashed = tokio::task::spawn_blocking(move || auth::hash_password(&password)).await;
    let Ok(Ok(hash)) = hashed else {
        return setup_fail(500, "Failed to hash password");
    };
    setup_decide_response(state, req, advanced, Some(&hash), false)
}

pub(crate) async fn api_setup_post(
    req: HttpRequest,
    State(state): State,
    body: String,
) -> Response {
    let snapshot = match auth_snapshot(&state) {
        Ok(snapshot) => snapshot,
        Err(response) => return *response,
    };
    if snapshot.state != auth::SetupState::Undecided {
        return setup_fail(
            403,
            "Setup already completed or password path already chosen",
        );
    }
    if !request_is_local(&req) {
        return setup_fail(403, "Setup is only available from the local machine");
    }
    if !loopback_guard_ok(&req) {
        return setup_fail(403, "Cross-site setup is prohibited");
    }
    if body.len() > auth::MAX_AUTH_BODY {
        return setup_fail(400, "invalid JSON");
    }
    let Ok(parsed) = serde_json::from_str::<Value>(&body) else {
        return setup_fail(400, "invalid JSON");
    };
    let Some(object) = parsed.as_object() else {
        return setup_fail(400, "invalid JSON");
    };
    let advanced = object
        .get("advancedMode")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let skip = object
        .get("skipPassword")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if skip {
        return setup_decide_response(&state, &req, advanced, None, true);
    }
    let password = object
        .get("password")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if let Err(message) = auth::validate_new_password(&password) {
        return setup_fail(400, &message);
    }
    setup_with_password(&state, &req, advanced, password).await
}

async fn verify_login_password(state: &AppState, candidate: String) -> Result<bool, Box<Response>> {
    let stored_hash = state.auth.lock().ok().and_then(|guard| {
        guard
            .as_ref()
            .and_then(|store| store.password_hash().ok().flatten())
    });
    let Ok(_permit) = state.verify_semaphore.clone().try_acquire_owned() else {
        // Bounded verification: excess attempts answer 429
        // without verifying (stated divergence from a pure
        // correct-password-always-works rule under flood).
        return Err(Box::new(auth_json_response(
            429,
            &// No resetHint here: the hint appears only
            // after the per-IP lockout threshold, never on
            // a flood 429 (no pre-threshold oracle).
            json!({
                "error": "Too many authentication attempts. Try again in 1s.",
                "retryAfter": 1,
            }),
            None,
            Some(1),
        )));
    };
    let verified = tokio::task::spawn_blocking(move || {
        if let Some(hash) = &stored_hash {
            !candidate.is_empty()
                && candidate.len() <= auth::MAX_PASSWORD_LEN
                && auth::verify_password(&candidate, hash)
        } else {
            // No password set: dummy verify for timing, never
            // a match — there is no default password.
            auth::verify_dummy(&candidate);
            false
        }
    })
    .await
    .unwrap_or(false);
    Ok(verified)
}

fn login_failure_response(state: &AppState, ip: std::net::IpAddr) -> Response {
    let outcome = state.login_backoff.lock().map_or(
        auth::FailOutcome {
            remaining: 0,
            retry_after: None,
        },
        |mut backoff| backoff.record_failure(ip, now_ms()),
    );
    match outcome.retry_after {
        Some(retry) => auth_json_response(
            429,
            &json!({
                "error": format!(
                    "Too many failed attempts. Try again in {retry}s. {}",
                    auth::RESET_HINT
                ),
                "retryAfter": retry,
                "resetHint": auth::RESET_HINT,
            }),
            None,
            Some(retry),
        ),
        None => auth_json_response(
            401,
            &json!({
                "error": format!(
                    "Invalid password. {} attempt(s) left before lockout.",
                    outcome.remaining
                ),
                "remainingBeforeLock": outcome.remaining,
            }),
            None,
            None,
        ),
    }
}

async fn rotate_login_password(
    state: &AppState,
    new_password: String,
) -> Result<(), Box<Response>> {
    if let Err(message) = auth::validate_new_password(&new_password) {
        return Err(Box::new(auth_json_response(
            400,
            &json!({"success": false, "error": message}),
            None,
            None,
        )));
    }
    let hashed = tokio::task::spawn_blocking(move || auth::hash_password(&new_password)).await;
    let Ok(Ok(hash)) = hashed else {
        return Err(Box::new(auth_json_response(
            500,
            &json!({"success": false, "error": "Failed to hash password"}),
            None,
            None,
        )));
    };
    let applied = state.auth.lock().ok().and_then(|mut guard| {
        guard
            .as_mut()
            .map(|store| store.set_password(&hash, None, now_ms()))
    });
    if !matches!(applied, Some(Ok(()))) {
        return Err(Box::new(auth_json_response(
            500,
            &json!({"success": false, "error": "Failed to change password"}),
            None,
            None,
        )));
    }
    Ok(())
}

pub(crate) async fn api_auth_login(
    req: HttpRequest,
    State(state): State,
    body: String,
) -> Response {
    if let Err(response) = auth_snapshot(&state) {
        return *response;
    }
    if body.len() > auth::MAX_AUTH_BODY {
        return auth_json_response(400, &json!({"error": "invalid JSON"}), None, None);
    }
    let Ok(parsed) = serde_json::from_str::<Value>(&body) else {
        return auth_json_response(400, &json!({"error": "invalid JSON"}), None, None);
    };
    let password = parsed
        .get("password")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let new_password = parsed
        .get("newPassword")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    // totpCode is accepted and ignored: TOTP is a named
    // 501 gap and never required, so no code is checked.
    let verified = match verify_login_password(&state, password).await {
        Ok(verified) => verified,
        Err(response) => return *response,
    };
    let ip = peer_ip(&req).unwrap_or(std::net::IpAddr::from([127, 0, 0, 1]));
    if !verified {
        return login_failure_response(&state, ip);
    }
    if let Ok(mut backoff) = state.login_backoff.lock() {
        backoff.record_success(ip);
    }
    // Optional rotation in the same call (Go login shape):
    // revokes every session, then issues the caller's.
    if !new_password.is_empty()
        && let Err(response) = rotate_login_password(&state, new_password).await
    {
        return *response;
    }
    let cookie = issue_session_cookie(&state, &req);
    auth_json_response(
        200,
        &json!({"success": true, "mustChangePassword": false}),
        cookie,
        None,
    )
}

pub(crate) async fn api_auth_logout(req: HttpRequest, State(state): State) -> Response {
    if let Some(token) = session_token(&req)
        && let Ok(guard) = state.auth.lock()
        && let Some(store) = guard.as_ref()
    {
        store.delete_session(&token);
    }
    auth_json_response(
        200,
        &json!({"success": true}),
        Some(auth::clear_cookie(cookie_secure_for(&req))),
        None,
    )
}

pub(crate) async fn api_lockouts(State(state): State) -> Response {
    let lockouts = state
        .login_backoff
        .lock()
        .map_or_else(|_| Vec::new(), |mut backoff| backoff.list(now_ms()));
    auth_json_response(200, &json!({"lockouts": lockouts}), None, None)
}

pub(crate) async fn api_lockouts_unlock(State(state): State, body: String) -> Response {
    let Ok(parsed) = serde_json::from_str::<Value>(&body) else {
        return envelope_error_response(400, "invalid JSON");
    };
    if parsed.get("action").and_then(Value::as_str) != Some("unlock") {
        return envelope_error_response(400, "unknown action");
    }
    let ip = parsed
        .get("ip")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if ip.is_empty() {
        return envelope_error_response(400, "missing ip");
    }
    if let Ok(mut backoff) = state.login_backoff.lock() {
        backoff.unlock(&ip);
    }
    auth_json_response(200, &json!({"unlocked": ip}), None, None)
}

pub(crate) async fn api_totp_get() -> Response {
    auth_json_response(
        200,
        &json!({"enabled": false, "backupCodesRemaining": 0, "hasPendingSetup": false}),
        None,
        None,
    )
}

pub(crate) async fn api_totp_post() -> Response {
    auth_json_response(501, &json!({"error": auth::TOTP_GAP}), None, None)
}
