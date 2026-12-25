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
    persist_raw_inner(state, raw, false)
}

/// Rotate persist: re-wrapped DEKs are legitimate.
pub(crate) fn persist_raw_rewrapped(
    state: &AppState,
    raw: &serde_json::Map<String, Value>,
) -> Result<(), Box<Response>> {
    persist_raw_inner(state, raw, true)
}

#[allow(clippy::too_many_lines)] // plugins/auth/vault/persist sequence
pub(crate) fn persist_raw_inner(
    state: &AppState,
    raw: &serde_json::Map<String, Value>,
    allow_rewrap: bool,
) -> Result<(), Box<Response>> {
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
        ] {
            if let Some(entry) = plugins.get(name).and_then(Value::as_object) {
                if !raw.contains_key(enabled_key)
                    && let Some(enabled) = entry.get("enabled")
                {
                    raw.insert(enabled_key.to_string(), enabled.clone());
                }
                if !raw.contains_key(level_key)
                    && let Some(level) = entry.get("level").and_then(Value::as_str)
                {
                    let level = if name == "rtk" {
                        match level {
                            "lite" => "minimal",
                            "ultra" => "aggressive",
                            _ => "standard",
                        }
                    } else {
                        level
                    };
                    raw.insert(level_key.to_string(), json!(level));
                }
            }
        }
        raw.remove("plugins");
    }
    // Legacy auth keys never persist (1a-iii): the auth
    // store owns requireLogin/password; tokenVersion is
    // Go's JWT epoch and means nothing here.
    // Antislop dead toggle: flat keys drop on next save
    // (tolerated in existing config until then, never
    // echoed by settings view).
    for key in ["antislopEnabled", "antislopLevel"] {
        raw.remove(key);
    }
    for key in ["requireLogin", "password", "tokenVersion"] {
        raw.remove(key);
    }
    // 1b-0: unused webhook/tunnel/tailscale secrets never
    // persist (writes refuse by name in settings_write;
    // pre-existing values drop on the next save).
    for key in [
        "webhookSecret",
        "tunnelToken",
        "tunnelCfApiToken",
        "tailscaleAuthKey",
        // Secret-shaped plants / pre-existing values drop on
        // the next save (settings/export strip them sooner).
        "mitmSudoEncrypted",
        "cfApiToken",
        "apiKey",
        "apiKeys",
        "authToken",
        "accessToken",
        "refreshToken",
        "newPassword",
        "currentPassword",
    ] {
        raw.remove(key);
    }
    // Pre-existing blocked override headers (x-api-key…)
    // strip on persist, not just on read/export.
    crate::dashboard::stub::strip_blocked_overrides(&mut raw);
    // Nested secret-shaped plants drop at rest too (the
    // legitimate credential slot localUpstreams is exempt;
    // kiloApiKey/sealed pair are handled by seal below).
    for (key, value) in &mut raw {
        if key != "localUpstreams" {
            *value = crate::dashboard::api::sanitize_secret_value(value);
        }
    }
    // Upstream rows: credential fields stay, secret-shaped
    // extras (planted headers/tokens) drop.
    if let Some(rows) = raw.get_mut("localUpstreams").and_then(Value::as_array_mut) {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            row.retain(|key, _| {
                matches!(
                    key.as_str(),
                    "name"
                        | "baseUrl"
                        | "apiKey"
                        | "apiKeyWrappedDek"
                        | "apiKeyCiphertext"
                        | "models"
                        | "enabled"
                        | "weight"
                        | "priority"
                ) || !crate::dashboard::api::sanitize_secret_value(&json!({ key.clone(): 1 }))
                    .as_object()
                    .is_some_and(serde_json::Map::is_empty)
            });
            for (key, value) in &mut *row {
                if !matches!(
                    key.as_str(),
                    "apiKey" | "apiKeyWrappedDek" | "apiKeyCiphertext"
                ) {
                    *value = crate::dashboard::api::sanitize_secret_value(value);
                }
            }
        }
    }
    // Vault (1b): seal plaintext credential slots, blank
    // preserves stored, sealed never overwritten without a
    // working master, malformed master refuses new plaintext.
    {
        let existing = raw_config_map(&fresh_stored(state));
        let vault = state
            .vault
            .lock()
            .map_or_else(|_| router_core::vault::Vault::disabled(), |g| g.clone());
        let seal_result = if allow_rewrap {
            router_core::config_store::seal_raw_secrets_rewrapped(&mut raw, &existing, &vault)
        } else {
            router_core::config_store::seal_raw_secrets(&mut raw, &existing, &vault)
        };
        if let Err(message) = seal_result {
            return Err(Box::new(envelope_error_response(500, &message)));
        }
    }
    let overlay = pricing_overlay_from_raw(&raw);
    let body = format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(raw)).unwrap_or_else(|_| "{}".to_string())
    );
    let tmp = state.config_file.with_extension("json.tmp");
    let write = (|| -> std::io::Result<()> {
        if let Some(parent) = state.config_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&tmp, body.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        std::fs::rename(&tmp, &state.config_file)
    })();
    if let Err(err) = write {
        return Err(Box::new(reply_response(
            500,
            Some("application/json"),
            json!({
                "error": {
                    "message": err.to_string(),
                    "type": "server_error",
                    "code": "internal_server_error",
                }
            })
            .to_string()
            .into_bytes(),
        )));
    }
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
#[allow(clippy::needless_pass_by_value)] // outcome consumed by caller convention
pub(crate) fn run_write(
    state: &AppState,
    outcome: crate::dashboard::writes::WriteOutcome,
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

#[allow(clippy::too_many_lines)] // auth intercept + settings merge sequence
pub(crate) async fn api_settings_write(
    req: HttpRequest,
    State(state): State,
    body: String,
) -> Response {
    let previous_logo = fresh_raw(&state)
        .get("appLogoUrl")
        .and_then(Value::as_str)
        .map(str::to_string);
    let clears_logo = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("appLogoUrl")
                .and_then(Value::as_str)
                .map(str::is_empty)
        })
        .unwrap_or(false);
    // 1a-iii intercept: auth fields are pulled out before
    // the raw-map core runs; they never land in config.json.
    let mut updates = serde_json::from_str::<Value>(&body)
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
    let outcome = crate::dashboard::writes::settings_write(&fresh_raw(&state), &sanitized_body);
    if outcome.status != 200 {
        // Protected keys / sessionTimeout / validation all
        // refuse before any auth state changes (Go order).
        return run_write(&state, outcome);
    }
    if sso_gap {
        return envelope_error_response(501, auth::SSO_GAP);
    }
    let require_value: Option<bool> = match &require_login {
        None => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => return envelope_error_response(400, "requireLogin must be a boolean"),
    };
    let new_password_text: Option<String> = match &new_password {
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(_) => return envelope_error_response(400, "newPassword is required"),
    };
    if let Some(text) = &new_password_text
        && let Err(message) = auth::validate_new_password(text)
    {
        return envelope_error_response(400, &message);
    }
    let mut cookie: Option<String> = None;
    let mut warning: Option<&str> = None;
    if require_value.is_some() || new_password_text.is_some() {
        let snapshot = match auth_snapshot(&state) {
            Ok(snapshot) => snapshot,
            Err(response) => return *response,
        };
        // While login is off/undecided there is no session
        // to authorize an auth change: loopback guard only.
        // (Login on: the gate already demanded a session.)
        if !snapshot.gate_requires_session() && !loopback_guard_ok(&req) {
            return envelope_error_response(
                403,
                "dashboard auth changes are loopback-only while login is off",
            );
        }
        if require_value == Some(false)
            && snapshot.state == auth::SetupState::On
            && !keys::is_loopback(state.bind_ip)
        {
            return envelope_error_response(
                409,
                &format!(
                    "refusing to turn requireLogin off while bound to non-loopback {}; \
                     restart on loopback first",
                    state.bind_ip
                ),
            );
        }
        if require_value == Some(true) && new_password_text.is_none() && !snapshot.has_password {
            return envelope_error_response(400, "set a dashboard password before requiring login");
        }
        if let Some(text) = &new_password_text {
            let current = current_password
                .as_ref()
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let stored_hash = state.auth.lock().ok().and_then(|guard| {
                guard
                    .as_ref()
                    .and_then(|store| store.password_hash().ok().flatten())
            });
            let Ok(_permit) = state.verify_semaphore.clone().try_acquire_owned() else {
                return auth_json_response(
                    429,
                    json!({"error": {"message": "too many authentication attempts", "type": "rate_limit_error", "code": "rate_limit_exceeded"}, "retryAfter": 1}),
                    None,
                    Some(1),
                );
            };
            let new_text = text.clone();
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
                    return envelope_error_response(401, "Invalid current password");
                }
                _ => return envelope_error_response(500, "Failed to hash password"),
            };
            let applied = state.auth.lock().ok().and_then(|mut guard| {
                guard
                    .as_mut()
                    .map(|store| store.set_password(&hash, require_value, now_ms()))
            });
            if !matches!(applied, Some(Ok(()))) {
                return envelope_error_response(500, "Failed to change password");
            }
            if require_value == Some(false) {
                warning = Some(auth::WARN_REQUIRE_LOGIN_OFF);
                cookie = Some(auth::clear_cookie(cookie_secure_for(&req)));
            } else {
                // Revoked every session; re-issue the caller.
                cookie = issue_session_cookie(&state, &req);
            }
        } else if let Some(value) = require_value {
            let already = matches!(
                (snapshot.state, value),
                (auth::SetupState::On, true) | (auth::SetupState::Off, false)
            );
            if !already {
                let applied = state.auth.lock().ok().and_then(|mut guard| {
                    guard
                        .as_mut()
                        .map(|store| store.set_require_login(value, now_ms()))
                });
                if !matches!(applied, Some(Ok(()))) {
                    return envelope_error_response(500, "Failed to update requireLogin");
                }
                if value {
                    cookie = issue_session_cookie(&state, &req);
                } else {
                    warning = Some(auth::WARN_REQUIRE_LOGIN_OFF);
                    cookie = Some(auth::clear_cookie(cookie_secure_for(&req)));
                }
            } else if !value {
                warning = Some(auth::WARN_REQUIRE_LOGIN_OFF);
            }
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
    if let Some(raw) = &outcome.raw
        && let Err(response) = persist_raw(&state, raw)
    {
        return *response;
    }
    let mut view = settings_view_now(&state);
    if let Some(warning) = warning {
        view["warning"] = json!(warning);
    }
    auth_json_response(200, view, cookie, None)
}

pub(crate) async fn api_combo_create(State(state): State, body: String) -> Response {
    run_write(
        &state,
        crate::dashboard::writes::combo_create(&fresh_raw(&state), &body),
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
        crate::dashboard::writes::combo_update(&fresh_raw(&state), &id, &body),
    )
}

pub(crate) async fn api_combo_delete(State(state): State, path: web::Path<String>) -> Response {
    let id = path.into_inner();
    run_write(
        &state,
        crate::dashboard::writes::combo_delete(&fresh_raw(&state), &id),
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
        crate::dashboard::writes::combo_smart(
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
        crate::dashboard::writes::combo_smart(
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
        crate::dashboard::writes::combo_reconcile(
            &fresh_raw(&state),
            id.as_deref(),
            &candidate_ids(&state),
        ),
    )
}
