//! Config persistence and dashboard write routes.

use crate::{
    AppState, HttpRequest, Response, State, Uri, Value, auth, auth_json_response, auth_snapshot,
    catalog_snapshot, cookie_secure_for, envelope_error_response, fresh_stored,
    issue_session_cookie, json, keys, loopback_guard_ok, now_ms, pricing_overlay_from_raw,
    query_opt, raw_config_map, reply_response, settings_view_now, web,
};

// ---------- dashboard writes (dashboard::writes) ----------

/// Persist the raw config map to `config.json` atomically
/// (tmp + rename, 0600 like the recorded atomic write) and
/// swap the live stored config so writes apply without a
/// restart. Returns Go's 500 shape on failure.
pub(crate) fn persist_raw(
    state: &AppState,
    raw: &serde_json::Map<String, Value>,
) -> Result<(), Box<Response>> {
    persist_raw_inner(state, raw, false).map_err(|error| Box::new(error.response()))
}

/// Rotate persist: re-wrapped DEKs are legitimate.
pub(crate) fn persist_raw_rewrapped(
    state: &AppState,
    raw: &serde_json::Map<String, Value>,
) -> Result<(), Box<Response>> {
    persist_raw_inner(state, raw, true).map_err(|error| Box::new(error.response()))
}

/// Send-safe persist failure (settings save runs the
/// blocking persist on `spawn_blocking`; actix
/// `Response` is not `Send`).
pub(crate) enum PersistRawError {
    Seal(String),
    Write(String),
}

impl PersistRawError {
    pub(crate) fn response(&self) -> Response {
        match self {
            Self::Seal(message) => envelope_error_response(500, message),
            Self::Write(message) => reply_response(
                500,
                Some("application/json"),
                json!({
                    "error": {
                        "message": message,
                        "type": "server_error",
                        "code": "internal_server_error",
                    }
                })
                .to_string()
                .into_bytes(),
            ),
        }
    }
}

fn migrate_nested_plugins(raw: &mut serde_json::Map<String, Value>) {
    // Migrate-on-save: nested `plugins` expands to flat
    // canonical keys (canonical wins), nested removed;
    // unknown plugin entries drop with it.
    let mut raw = raw.clone();
    if let Some(plugins) = raw.get("plugins").and_then(Value::as_object).cloned() {
        for (name, enabled_key, level_key) in [
            ("rtk", "rtkEnabled", "rtkIntensity"),
            ("caveman", "cavemanEnabled", "cavemanLevel"),
            ("ponytail", "ponytailEnabled", "ponytailLevel"),
            ("adhd", "adhdEnabled", "adhdLevel"),
            ("mrClean", "mrCleanEnabled", "mrCleanLevel"),
        ] {
            if let Some(entry) = plugins.get(name).and_then(Value::as_object) {
                if !raw.contains_key(enabled_key)
                    && let Some(enabled) = entry.get("enabled")
                {
                    raw.insert(enabled_key.to_string(), enabled.clone());
                }
                // RTK intensity deprecated (R6): nested
                // level never expands to a flat key.
                if name != "rtk"
                    && !raw.contains_key(level_key)
                    && let Some(level) = entry.get("level").and_then(Value::as_str)
                {
                    raw.insert(level_key.to_string(), json!(level));
                }
            }
        }
        raw.remove("plugins");
    }
}

fn strip_non_persisted_keys(raw: &mut serde_json::Map<String, Value>) {
    // Canonicalize folded secret slots first
    // (`KiloApiKey`/`LocalUpstreams[{ApiKey}]` heal to
    // the shape seal/view recognize), then strip
    // non-persisted keys fold-aware: legacy auth keys
    // never persist (the auth store owns
    // requireLogin/password; tokenVersion is Go's JWT
    // epoch), antislop/rtkIntensity dead fields drop,
    // and unused webhook/tunnel/tailscale/SSO secrets
    // never persist (writes refuse by name in
    // settings_write; pre-existing values, any case,
    // drop on the next save).
    crate::dashboard::writes::canonicalize_secret_keys(raw);
    for key in [
        "antislopEnabled",
        "antislopLevel",
        "rtkIntensity",
        "requireLogin",
        "password",
        "tokenVersion",
        "webhookSecret",
        "oidcClientSecret",
        "tunnelToken",
        "tunnelCfApiToken",
        "tailscaleAuthKey",
        // Secret-shaped plants / pre-existing values drop on
        // the next save (settings/export strip them sooner).
        "mitmSudoEncrypted",
        "ssoLastTestOk",
        "cfApiToken",
        "apiKey",
        "apiKeys",
        "authToken",
        "accessToken",
        "refreshToken",
        "newPassword",
        "currentPassword",
        "providerConnections",
        "providerNodes",
        "proxyPools",
    ] {
        raw.retain(|existing, _| !crate::dashboard::api::fold_eq(existing, key));
    }
}

fn sanitize_persisted_secrets(raw: &mut serde_json::Map<String, Value>) {
    // Pre-existing blocked override headers (x-api-key…)
    // strip on persist, not just on read/export.
    crate::dashboard::stub::strip_blocked_overrides(raw);
    // Nested secret-shaped plants drop at rest too (the
    // legitimate credential slot localUpstreams is exempt;
    // kiloApiKey/sealed pair are handled by seal below).
    for (key, value) in raw.iter_mut() {
        if key != "localUpstreams" {
            *value = crate::dashboard::api::sanitize_secret_value(value);
        }
    }
    // Upstream rows: credential fields stay, secret-shaped
    // extras (planted headers/tokens) drop.
    if let Some(rows) = raw.get_mut("localUpstreams").and_then(Value::as_array_mut) {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            row.retain(|key, _| {
                [
                    "name",
                    "baseUrl",
                    "apiKey",
                    "apiKeyWrappedDek",
                    "apiKeyCiphertext",
                    "models",
                    "enabled",
                    "weight",
                    "priority",
                ]
                .iter()
                .any(|known| crate::dashboard::api::fold_eq(key, known))
                    || !crate::dashboard::api::sanitize_secret_value(&json!({ key.clone(): 1 }))
                        .as_object()
                        .is_some_and(serde_json::Map::is_empty)
            });
            for (key, value) in &mut *row {
                if !["apiKey", "apiKeyWrappedDek", "apiKeyCiphertext"]
                    .iter()
                    .any(|known| crate::dashboard::api::fold_eq(key, known))
                {
                    *value = crate::dashboard::api::sanitize_secret_value(value);
                }
            }
        }
    }
}

fn seal_persisted_secrets(
    state: &AppState,
    raw: &mut serde_json::Map<String, Value>,
    allow_rewrap: bool,
) -> Result<(), PersistRawError> {
    // Vault (1b): seal plaintext credential slots, blank
    // preserves stored, sealed never overwritten without a
    // working master, malformed master refuses new plaintext.
    let existing = raw_config_map(&fresh_stored(state));
    let vault = state
        .vault
        .lock()
        .map_or_else(|_| router_core::vault::Vault::disabled(), |g| g.clone());
    let seal_result = if allow_rewrap {
        router_core::config_store::seal_raw_secrets_rewrapped(raw, &existing, &vault)
    } else {
        router_core::config_store::seal_raw_secrets(raw, &existing, &vault)
    };
    if let Err(message) = seal_result {
        return Err(PersistRawError::Seal(message));
    }
    Ok(())
}

fn write_config_atomically(state: &AppState, body: &str) -> Result<(), PersistRawError> {
    // O_EXCL unique temp (0600 at creation) + rename:
    // a pre-planted symlink at a predictable
    // `config.json.tmp` is never followed.
    router_core::config_store::write_atomic_0600(&state.config_file, body.as_bytes())
        .map_err(|err| PersistRawError::Write(err.to_string()))
}

pub(crate) fn persist_raw_inner(
    state: &AppState,
    raw: &serde_json::Map<String, Value>,
    allow_rewrap: bool,
) -> Result<(), PersistRawError> {
    let mut raw = raw.clone();
    migrate_nested_plugins(&mut raw);
    strip_non_persisted_keys(&mut raw);
    sanitize_persisted_secrets(&mut raw);
    seal_persisted_secrets(state, &mut raw, allow_rewrap)?;
    let overlay = pricing_overlay_from_raw(&raw);
    let body = format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(raw)).unwrap_or_else(|_| "{}".to_string())
    );
    write_config_atomically(state, &body)?;
    let (mut stored, _) = router_core::config_store::load_from_bytes(Some(body.as_bytes()));
    if let Ok(vault) = state.vault.lock() {
        let _ = router_core::config_store::apply_vault(&state.data_dir, &mut stored, &vault);
    }
    if let Ok(mut guard) = state.stored.lock() {
        *guard = stored;
    }
    if let Ok(mut guard) = state.pricing.lock() {
        *guard = overlay;
    }
    Ok(())
}

/// Run one pure write core against the fresh raw map,
/// persist when it changed, answer its status/body.
pub(crate) fn run_write(
    state: &AppState,
    outcome: &crate::dashboard::writes::WriteOutcome,
) -> Response {
    if let Some(raw) = &outcome.raw
        && let Err(response) = persist_raw(state, raw)
    {
        return *response;
    }
    reply_response(
        outcome.status,
        Some("application/json"),
        outcome.body.to_string().into_bytes(),
    )
}

pub(crate) fn fresh_raw(state: &AppState) -> serde_json::Map<String, Value> {
    raw_config_map(&fresh_stored(state))
}

/// SSO config fields whose non-empty values are a named
/// 501 gap (empty values are a no-op the profile form
/// sends routinely).
pub(crate) const SSO_CONFIG_FIELDS: [&str; 5] = [
    "oidcIssuerUrl",
    "oidcClientId",
    "oidcClientSecret",
    "samlEntryPoint",
    "samlCert",
];

struct SettingsAuthIntercept {
    updates: Option<serde_json::Map<String, Value>>,
    require_login: Option<Value>,
    new_password: Option<Value>,
    current_password: Option<Value>,
    sso_gap: bool,
}

fn intercept_settings_auth(body: &str) -> SettingsAuthIntercept {
    // 1a-iii intercept: auth fields are pulled out before
    // the raw-map core runs; they never land in config.json.
    let mut updates = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| value.as_object().cloned());
    let (mut require_login, mut new_password, mut current_password) = (None, None, None);
    let mut sso_gap = false;
    if let Some(map) = updates.as_mut() {
        if let Some(value) = map.remove("requireLogin") {
            require_login = Some(value);
        }
        if let Some(value) = map.remove("newPassword") {
            new_password = Some(value);
        }
        if let Some(value) = map.remove("currentPassword") {
            current_password = Some(value);
        }
        // Derived overlays are not writable.
        map.remove("requireApiKey");
        map.remove("hasPassword");
        map.remove("defaultPassword");
        if let Some(mode) = map.get("authMode").and_then(Value::as_str)
            && mode != "password"
        {
            sso_gap = true;
        }
        if let Some(sso_type) = map.get("ssoType").and_then(Value::as_str)
            && !matches!(sso_type, "" | "oidc")
        {
            sso_gap = true;
        }
        for field in SSO_CONFIG_FIELDS {
            match map.get(field).and_then(Value::as_str) {
                Some(value) if !value.trim().is_empty() => sso_gap = true,
                Some(_) => {
                    map.remove(field);
                }
                None => {}
            }
        }
    }
    SettingsAuthIntercept {
        updates,
        require_login,
        new_password,
        current_password,
        sso_gap,
    }
}

fn settings_auth_values(
    require_login: Option<&Value>,
    new_password: Option<&Value>,
) -> Result<(Option<bool>, Option<String>), Box<Response>> {
    let require_value: Option<bool> = match require_login {
        None => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => {
            return Err(Box::new(envelope_error_response(
                400,
                "requireLogin must be a boolean",
            )));
        }
    };
    let new_password_text: Option<String> = match new_password {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => {
            return Err(Box::new(envelope_error_response(
                400,
                "newPassword is required",
            )));
        }
    };
    if let Some(text) = &new_password_text
        && let Err(message) = auth::validate_new_password(text)
    {
        return Err(Box::new(envelope_error_response(400, &message)));
    }
    Ok((require_value, new_password_text))
}

fn check_settings_auth_change(
    state: &AppState,
    req: &HttpRequest,
    snapshot: auth::Snapshot,
    require_value: Option<bool>,
    has_new_password: bool,
) -> Result<(), Box<Response>> {
    // While login is off/undecided there is no session
    // to authorize an auth change: loopback guard only.
    // (Login on: the gate already demanded a session.)
    if !snapshot.gate_requires_session() && !loopback_guard_ok(req) {
        return Err(Box::new(envelope_error_response(
            403,
            "dashboard auth changes are loopback-only while login is off",
        )));
    }
    if require_value == Some(false)
        && snapshot.state == auth::SetupState::On
        && !keys::is_loopback(state.bind_ip)
    {
        return Err(Box::new(envelope_error_response(
            409,
            &format!(
                "refusing to turn requireLogin off while bound to non-loopback {}; \
                 restart on loopback first",
                state.bind_ip
            ),
        )));
    }
    if require_value == Some(true) && !has_new_password && !snapshot.has_password {
        return Err(Box::new(envelope_error_response(
            400,
            "set a dashboard password before requiring login",
        )));
    }
    Ok(())
}

async fn change_settings_password(
    state: &AppState,
    req: &HttpRequest,
    text: &str,
    current_password: Option<&Value>,
    require_value: Option<bool>,
) -> Result<(Option<String>, Option<&'static str>), Box<Response>> {
    let current = current_password
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let stored_hash = state.auth.lock().ok().and_then(|guard| {
        guard
            .as_ref()
            .and_then(|store| store.password_hash().ok().flatten())
    });
    let Ok(_permit) = state.verify_semaphore.clone().try_acquire_owned() else {
        return Err(Box::new(auth_json_response(
            429,
            &json!({"error": {"message": "too many authentication attempts", "type": "rate_limit_error", "code": "rate_limit_exceeded"}, "retryAfter": 1}),
            None,
            Some(1),
        )));
    };
    let new_text = text.to_string();
    let checked = tokio::task::spawn_blocking(move || {
        let current_ok = match &stored_hash {
            Some(hash) => {
                !current.is_empty()
                    && current.len() <= auth::MAX_PASSWORD_LEN
                    && auth::verify_password(&current, hash)
            }
            // First set: empty current only — there
            // is no default password to type.
            None => current.is_empty(),
        };
        if current_ok {
            auth::hash_password(&new_text).map(Some)
        } else {
            Ok(None)
        }
    })
    .await;
    let hash = match checked {
        Ok(Ok(Some(hash))) => hash,
        Ok(Ok(None)) => {
            return Err(Box::new(envelope_error_response(
                401,
                "Invalid current password",
            )));
        }
        _ => {
            return Err(Box::new(envelope_error_response(
                500,
                "Failed to hash password",
            )));
        }
    };
    let applied = state.auth.lock().ok().and_then(|mut guard| {
        guard
            .as_mut()
            .map(|store| store.set_password(&hash, require_value, now_ms()))
    });
    if !matches!(applied, Some(Ok(()))) {
        return Err(Box::new(envelope_error_response(
            500,
            "Failed to change password",
        )));
    }
    if require_value == Some(false) {
        Ok((
            Some(auth::clear_cookie(cookie_secure_for(req))),
            Some(auth::WARN_REQUIRE_LOGIN_OFF),
        ))
    } else {
        // Revoked every session; re-issue the caller.
        Ok((issue_session_cookie(state, req), None))
    }
}

fn apply_require_login(
    state: &AppState,
    req: &HttpRequest,
    snapshot: auth::Snapshot,
    value: bool,
) -> Result<(Option<String>, Option<&'static str>), Box<Response>> {
    let already = matches!(
        (snapshot.state, value),
        (auth::SetupState::On, true) | (auth::SetupState::Off, false)
    );
    if already {
        let warning = if value {
            None
        } else {
            Some(auth::WARN_REQUIRE_LOGIN_OFF)
        };
        return Ok((None, warning));
    }
    let applied = state.auth.lock().ok().and_then(|mut guard| {
        guard
            .as_mut()
            .map(|store| store.set_require_login(value, now_ms()))
    });
    if !matches!(applied, Some(Ok(()))) {
        return Err(Box::new(envelope_error_response(
            500,
            "Failed to update requireLogin",
        )));
    }
    if value {
        Ok((issue_session_cookie(state, req), None))
    } else {
        Ok((
            Some(auth::clear_cookie(cookie_secure_for(req))),
            Some(auth::WARN_REQUIRE_LOGIN_OFF),
        ))
    }
}

async fn apply_settings_auth(
    state: &AppState,
    req: &HttpRequest,
    require_value: Option<bool>,
    new_password_text: Option<&str>,
    current_password: Option<&Value>,
) -> Result<(Option<String>, Option<&'static str>), Box<Response>> {
    let snapshot = auth_snapshot(state)?;
    check_settings_auth_change(
        state,
        req,
        snapshot,
        require_value,
        new_password_text.is_some(),
    )?;
    if let Some(text) = new_password_text {
        change_settings_password(state, req, text, current_password, require_value).await
    } else if let Some(value) = require_value {
        apply_require_login(state, req, snapshot, value)
    } else {
        Ok((None, None))
    }
}

pub(crate) async fn api_settings_write(
    req: HttpRequest,
    State(state): State,
    body: String,
) -> Response {
    let clears_logo = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("appLogoUrl")
                .and_then(Value::as_str)
                .map(str::is_empty)
        })
        .unwrap_or(false);
    let SettingsAuthIntercept {
        updates,
        require_login,
        new_password,
        current_password,
        sso_gap,
    } = intercept_settings_auth(&body);
    // U2 sync settings are typed: refuse malformed toggle/
    // interval/per-lane values by name instead of storing
    // a shape the sync loop would silently default.
    if let Some(map) = updates.as_ref()
        && let Some(message) = crate::sync::models::validate_settings_write(map)
    {
        return envelope_error_response(400, &message);
    }
    let sanitized_body = updates.as_ref().map_or_else(
        || body.clone(),
        |map| Value::Object(map.clone()).to_string(),
    );
    // Prep is blocking too: fresh_raw re-reads + parses
    // config.json and unseals vault slots, settings_write
    // walks the whole raw map. On the 2 async workers a
    // Warp lane add/remove save queued behind (and
    // stalled) every dashboard call while a rotation
    // build held the other worker — whole app lagged,
    // save spinner stuck. Off-worker like persist.
    let prep_state = std::sync::Arc::clone(&state);
    let prepared = tokio::task::spawn_blocking(move || {
        let raw = fresh_raw(&prep_state);
        let previous_logo = raw
            .get("appLogoUrl")
            .and_then(Value::as_str)
            .map(str::to_string);
        let outcome = crate::dashboard::writes::settings_write(&raw, &sanitized_body);
        (previous_logo, outcome)
    })
    .await;
    let Ok((previous_logo, outcome)) = prepared else {
        return envelope_error_response(500, "settings save failed");
    };
    if outcome.status != 200 {
        // Protected keys / sessionTimeout / validation all
        // refuse before any auth state changes (Go order).
        return run_write(&state, &outcome);
    }
    if sso_gap {
        return envelope_error_response(501, auth::SSO_GAP);
    }
    let (require_value, new_password_text) =
        match settings_auth_values(require_login.as_ref(), new_password.as_ref()) {
            Ok(values) => values,
            Err(response) => return *response,
        };
    let mut cookie: Option<String> = None;
    let mut warning: Option<&str> = None;
    if require_value.is_some() || new_password_text.is_some() {
        match apply_settings_auth(
            &state,
            &req,
            require_value,
            new_password_text.as_deref(),
            current_password.as_ref(),
        )
        .await
        {
            Ok((applied_cookie, applied_warning)) => {
                cookie = applied_cookie;
                warning = applied_warning;
            }
            Err(response) => return *response,
        }
    }
    if clears_logo
        && let Some(previous) = previous_logo
        && let Some(name) = previous.strip_prefix("/uploads/")
        && name.starts_with("logo.")
    {
        let _ = std::fs::remove_file(state.data_dir.join("uploads").join(name));
    }
    // Go answers the full sanitized settings (GET shape).
    // Persist + view rebuild are blocking file IO/crypto:
    // off the 2 async workers (phone gateway — a Warp
    // lane edit save stalled every queued dashboard call).
    let state_arc = std::sync::Arc::clone(&state);
    let raw = outcome.raw.clone();
    let saved = tokio::task::spawn_blocking(move || {
        if let Some(raw) = &raw {
            persist_raw_inner(&state_arc, raw, false)?;
        }
        Ok::<Value, PersistRawError>(settings_view_now(&state_arc))
    })
    .await;
    let mut view = match saved {
        Ok(Ok(view)) => view,
        Ok(Err(error)) => return error.response(),
        Err(_) => return envelope_error_response(500, "settings save failed"),
    };
    if let Some(warning) = warning {
        view["warning"] = json!(warning);
    }
    auth_json_response(200, &view, cookie, None)
}

pub(crate) async fn api_combo_create(State(state): State, body: String) -> Response {
    run_write(
        &state,
        &crate::dashboard::writes::combo_create(&fresh_raw(&state), &body),
    )
}

pub(crate) async fn api_combo_update(
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    let id = path.into_inner();
    run_write(
        &state,
        &crate::dashboard::writes::combo_update(&fresh_raw(&state), &id, &body),
    )
}

pub(crate) async fn api_combo_delete(State(state): State, path: web::Path<String>) -> Response {
    let id = path.into_inner();
    run_write(
        &state,
        &crate::dashboard::writes::combo_delete(&fresh_raw(&state), &id),
    )
}

/// Catalog ids smart rules can claim: bare published ids.
pub(crate) fn candidate_ids(state: &AppState) -> Vec<String> {
    let mut ids: Vec<String> = catalog_snapshot(state)
        .iter()
        .map(|model| model.id.clone())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

pub(crate) async fn api_combo_preview(
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    let id = path.into_inner();
    run_write(
        &state,
        &crate::dashboard::writes::combo_smart(
            &fresh_raw(&state),
            &id,
            &body,
            &candidate_ids(&state),
            false,
        ),
    )
}

pub(crate) async fn api_combo_load(
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    let id = path.into_inner();
    run_write(
        &state,
        &crate::dashboard::writes::combo_smart(
            &fresh_raw(&state),
            &id,
            &body,
            &candidate_ids(&state),
            true,
        ),
    )
}

pub(crate) async fn api_combo_reconcile(State(state): State, uri: Uri) -> Response {
    let id = query_opt(uri.query(), "id");
    run_write(
        &state,
        &crate::dashboard::writes::combo_reconcile(
            &fresh_raw(&state),
            id.as_deref(),
            &candidate_ids(&state),
        ),
    )
}
