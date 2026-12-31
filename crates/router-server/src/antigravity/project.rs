use super::{
    AgData, AppState, MAX_BODY, OAuthCredentials, OAuthImport, RESOLVE_LOCK, Value, client_timeout,
    clip, ensure_fresh, json, load_credentials_for, now_ms, onboard_backoff, rpc_error_retry,
    rpc_on, stub_base, text,
};

/// Project id field paths across load/onboard shapes
/// (CLIProxyAPI/OmniRoute): `cloudaicompanionProject`
/// (string or `{id}`), `projectId`, `project` (string or
/// `{id}`), nested under onboard `response`.
#[must_use]
pub fn extract_project(value: &Value) -> String {
    for key in ["cloudaicompanionProject", "projectId", "project"] {
        match value.get(key) {
            Some(Value::String(id)) if !id.trim().is_empty() => return id.trim().to_string(),
            Some(obj @ Value::Object(_)) => {
                let id = text(obj, "id");
                if !id.trim().is_empty() {
                    return id.trim().to_string();
                }
            }
            _ => {}
        }
    }
    value
        .get("response")
        .map_or_else(String::new, extract_project)
}

/// Tier truth: paid tier wins, then current, then the
/// default/first allowed tier (onboard target).
#[must_use]
pub fn extract_tier(value: &Value) -> String {
    for path in ["/paidTier/id", "/currentTier/id"] {
        let tier = value
            .pointer(path)
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !tier.is_empty() {
            return tier.to_string();
        }
    }
    let allowed = value
        .get("allowedTiers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for tier in &allowed {
        if tier.get("isDefault").and_then(Value::as_bool) == Some(true) {
            return text(tier, "id");
        }
    }
    allowed.first().map_or_else(String::new, |t| text(t, "id"))
}

pub(crate) fn cli_metadata() -> Value {
    // Official CLI loadCodeAssist body (agy capture via
    // CLIProxyAPI issue): metadata ideType only.
    json!({ "ideType": "ANTIGRAVITY" })
}

/// Onboard target tier: allowed-tier default only
/// (`CLIProxyAPI`), never paid/current tier ids.
pub(crate) fn allowed_default_tier(value: &Value) -> String {
    let allowed = value
        .get("allowedTiers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for tier in &allowed {
        if tier.get("isDefault").and_then(Value::as_bool) == Some(true) {
            return text(tier, "id");
        }
    }
    allowed.first().map_or_else(String::new, |t| text(t, "id"))
}

/// Two load shapes before onboard; auth-shaped errors
/// return at once for the caller's one refresh retry.
async fn load_attempts(
    access: &str,
    loads: &[(Value, bool, bool); 2],
) -> Result<(Option<String>, String, String, Value, String), String> {
    let mut tier = String::new();
    let mut onboard_tier = String::new();
    let mut last_value = Value::Null;
    let mut load_error = String::new();
    for (body, prod_first, track) in loads {
        match rpc_on(access, "loadCodeAssist", body, *prod_first, *track, true).await {
            Ok((status, value, _retry)) if status < 400 => {
                let project = extract_project(&value);
                if tier.is_empty() {
                    tier = extract_tier(&value);
                }
                if onboard_tier.is_empty() {
                    onboard_tier = allowed_default_tier(&value);
                }
                last_value = value;
                if !project.is_empty() {
                    return Ok((Some(project), tier, onboard_tier, last_value, load_error));
                }
            }
            Ok((status, value, retry)) => {
                load_error = rpc_error_retry("loadCodeAssist", status, &value, retry);
                if status == 401 || status == 403 {
                    return Err(load_error);
                }
            }
            Err(error) => load_error = error,
        }
    }
    Ok((None, tier, onboard_tier, last_value, load_error))
}

/// loadCodeAssist -> project + tier, auto-onboarding
/// when the project is missing (Harry device: chat
/// worked with an empty stored project, sync then
/// demanded reconnect). OmniRoute/CLIProxyAPI flow:
/// load (prod) -> onboardUser (prod, poll `done`,
/// extract `response` project) -> re-load. Bounded
/// upstream errors; reconnect is never the first ask.
///
/// # Errors
/// Bounded named failure (status + Google message).
async fn resolve_project(access: &str) -> Result<(String, String), String> {
    // Total deadline: load attempts + onboard poll/backoff
    // + re-load must finish or name its failure — never an
    // infinite sync spinner (Harry device).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    // Load attempts before onboardUser (the 429-prone mint
    // step): prod untracked (CLIProxyAPI), then daily with
    // the consumer account-track header + CLI metadata —
    // consumer accounts only return `aicode-consumers`
    // on the tracked call (Harry: untracked load tier-only,
    // onboard 429, cooldown attempt 2).
    // Identity (false-429 fingerprint, minhgv/9router
    // ANTIGRAVITY.md firsthand): load/onboard carry only
    // IDE UA + content-type — no X-Goog-Api-Client /
    // Client-Metadata (Google silently refuses to
    // provision, bare 429) — and metadata is the CLI
    // shape {ideType: ANTIGRAVITY} alone, not
    // PLATFORM_UNSPECIFIED/GEMINI. Prod first (IDE),
    // then daily consumer-tracked (agy capture).
    let loads: [(Value, bool, bool); 2] = [
        (json!({ "metadata": cli_metadata() }), true, false),
        (json!({ "metadata": cli_metadata() }), false, true),
    ];
    let (found, tier, mut onboard_tier, mut last_value, load_error) =
        load_attempts(access, &loads).await?;
    if let Some(project) = found {
        return Ok((project, tier));
    }
    if onboard_tier.is_empty() {
        onboard_tier = "free-tier".to_string();
    }
    let onboard = json!({ "tierId": onboard_tier, "metadata": cli_metadata() });
    let mut last = if load_error.is_empty() {
        String::new()
    } else {
        format!("; {load_error}")
    };
    for attempt in 0..6u32 {
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "antigravity onboardUser timed out after 8s; \
                 last-good/static catalog kept{last}; \
                 or set a manual project id in the connect dialog"
            ));
        }
        let (status, value, retry) =
            rpc_on(access, "onboardUser", &onboard, true, false, false).await?;
        if status == 429 || status >= 500 {
            last = format!(
                "; {}",
                rpc_error_retry("onboardUser", status, &value, retry)
            );
            let short = retry.is_some_and(|secs| secs <= 2);
            if attempt > 0 || (status == 429 && !short) {
                break;
            }
            let wait = onboard_backoff(attempt, retry)
                .min(deadline.saturating_duration_since(std::time::Instant::now()));
            tokio::time::sleep(wait).await;
            continue;
        }
        if status >= 400 {
            return Err(format!(
                "{}; or set a manual project id in the connect dialog",
                rpc_error_retry("onboardUser", status, &value, retry)
            ));
        }
        let project = extract_project(&value);
        if !project.is_empty() {
            return Ok((project, onboard_tier));
        }
        if value.get("done").and_then(Value::as_bool) == Some(true) {
            break;
        }
        last = format!(
            "; onboard operation pending (keys: {})",
            value
                .as_object()
                .map_or_else(Vec::new, |m| m.keys().cloned().collect::<Vec<_>>())
                .join(",")
        );
        tokio::time::sleep(
            std::time::Duration::from_secs(2)
                .min(deadline.saturating_duration_since(std::time::Instant::now())),
        )
        .await;
    }
    if last.contains("onboardUser failed (429)") {
        return Err(format!(
            "antigravity onboardUser rate-limited (429); \
             last-good/static catalog kept{last}; \
             or set a manual project id in the connect dialog"
        ));
    }
    // Re-load prod untracked: onboard may have minted
    // the consumer project without returning it inline.
    let body = json!({ "metadata": cli_metadata() });
    if let Ok((status, value, _)) = rpc_on(access, "loadCodeAssist", &body, true, false, true).await
        && status < 400
    {
        let project = extract_project(&value);
        if !project.is_empty() {
            return Ok((project, extract_tier(&value)));
        }
        last_value = value;
    }
    Err(unresolved_error(&last_value, &last))
}

pub(crate) fn unresolved_error(value: &Value, last: &str) -> String {
    let ineligible = value
        .get("ineligibleTiers")
        .and_then(Value::as_array)
        .and_then(|tiers| tiers.first())
        .map_or_else(String::new, |tier| {
            clip(
                tier.get("reasonMessage")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
        });
    let keys: Vec<&str> = value
        .as_object()
        .map_or_else(Vec::new, |m| m.keys().map(String::as_str).collect());
    format!(
        "antigravity project still unresolved after onboardUser \
         (loadCodeAssist keys: {}){}{}; or set a manual project \
         id in the connect dialog",
        keys.join(","),
        if ineligible.is_empty() {
            String::new()
        } else {
            format!(": {ineligible}")
        },
        last,
    )
}

/// Resolve + persist the project on the connection so
/// sync/usage/chat stop re-deriving it; one forced
/// token refresh + retry on a 401/403 load, so an
/// expired access token auto-recovers without reconnect.
///
/// # Errors
/// Bounded named failure from `resolve_project`.
pub async fn ensure_project(
    state: &AppState,
    creds: OAuthCredentials,
) -> Result<OAuthCredentials, String> {
    ensure_project_budget(state, creds, 8).await
}

/// Circuit-breaker cooldown after a failed resolve:
/// Retry-After wins, else exponential 60s..900s. Pure
/// for tests.
pub(crate) fn resolve_cooldown_secs(failures: u32, retry_after: Option<u64>) -> u64 {
    let exp = 60u64 << failures.saturating_sub(1).min(4);
    retry_after.unwrap_or(0).max(exp).min(900)
}

pub(crate) fn retry_after_from_error(error: &str) -> Option<u64> {
    let tail = error.split("retry after ").nth(1)?;
    tail.split('s').next()?.trim().parse().ok()
}

pub(crate) fn persist_data(state: &AppState, creds: &OAuthCredentials, data: &AgData) {
    if let Ok(mut guard) = state.providers.lock()
        && let Some(store) = guard.as_mut()
    {
        let _ = store.oauth_update_data(
            &creds.id,
            &serde_json::to_string(data).unwrap_or_default(),
            now_ms(),
        );
    }
}

/// Budgeted variant: sync gets 8s, chat/usage 3s so a
/// missing project never stalls a working lane. Hard
/// timeout wraps load+onboard+refresh+retry as one unit;
/// failure opens the persisted circuit breaker so the
/// next callers (and single-flight waiters) fail fast
/// with the last-good/static catalog instead of looping.
///
/// # Errors
/// Bounded named failure / cooldown notice.
pub async fn ensure_project_budget(
    state: &AppState,
    creds: OAuthCredentials,
    budget_secs: u64,
) -> Result<OAuthCredentials, String> {
    if !AgData::parse(&creds.data).project.is_empty() {
        return Ok(creds);
    }
    // Single-flight: sync + usage + chat racing an empty
    // project must not triple-onboard into a 429. Waiters
    // re-read persisted project/cooldown after the winner
    // — a failed winner must not make every waiter retry
    // serially (the looping Harry saw).
    let _guard = RESOLVE_LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    let creds = load_credentials_for(state, Some(&creds.id)).unwrap_or(creds);
    let mut data = AgData::parse(&creds.data);
    if !data.project.is_empty() {
        return Ok(creds);
    }
    let remaining_ms = data.resolve_cooldown_until_ms - now_ms();
    if remaining_ms > 0 {
        return Err(format!(
            "antigravity project resolve cooling down ({}s left,              {} failed attempt(s)); last-good/static catalog kept,              no onboard retry until cooldown ends",
            (remaining_ms + 999) / 1000,
            data.resolve_failures
        ));
    }
    let attempt = async {
        let mut creds = creds.clone();
        match resolve_project(&creds.access).await {
            Ok(pair) => Ok((creds, pair)),
            Err(error) if error.contains("(401)") || error.contains("(403)") => {
                creds = ensure_fresh(state, creds, true).await?;
                let pair = resolve_project(&creds.access).await?;
                Ok((creds, pair))
            }
            Err(error) => Err(error),
        }
    };
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(budget_secs), attempt).await;
    match outcome {
        Ok(Ok((mut creds, resolved))) => {
            data.project = resolved.0;
            if data.tier.is_empty() {
                data.tier = resolved.1;
            }
            data.resolve_cooldown_until_ms = 0;
            data.resolve_failures = 0;
            creds.data = serde_json::to_string(&data).unwrap_or_default();
            persist_data(state, &creds, &data);
            Ok(creds)
        }
        Ok(Err(error)) => {
            data.resolve_failures = data.resolve_failures.saturating_add(1);
            let cooldown =
                resolve_cooldown_secs(data.resolve_failures, retry_after_from_error(&error));
            data.resolve_cooldown_until_ms =
                now_ms() + i64::try_from(cooldown).unwrap_or(900) * 1000;
            persist_data(state, &creds, &data);
            Err(format!(
                "{error}; resolve circuit open {cooldown}s,                  last-good/static catalog kept"
            ))
        }
        Err(_) => {
            data.resolve_failures = data.resolve_failures.saturating_add(1);
            let cooldown = resolve_cooldown_secs(data.resolve_failures, None);
            data.resolve_cooldown_until_ms =
                now_ms() + i64::try_from(cooldown).unwrap_or(900) * 1000;
            persist_data(state, &creds, &data);
            Err(format!(
                "antigravity project resolve timed out after {budget_secs}s;                  resolve circuit open {cooldown}s, last-good/static catalog kept"
            ))
        }
    }
}

pub(crate) fn store(
    state: &AppState,
    access: &str,
    refresh: &str,
    expires_in: i64,
    email: &str,
    data: &AgData,
) -> Result<String, (u16, String)> {
    let data_json = serde_json::to_string(data).unwrap_or_default();
    let mut guard = state
        .providers
        .lock()
        .map_err(|_| (500, "providers store unavailable".to_string()))?;
    let store = guard
        .as_mut()
        .ok_or_else(|| (500, "providers store unavailable".to_string()))?;
    store
        .import_oauth(
            &OAuthImport {
                id_prefix: "antigravity-cli-",
                provider: super::PROVIDER_ID,
                auth_type: "oauth",
                name: "AntigravityCLI",
                access,
                refresh,
                email,
                machine_id: "",
                expires_at_ms: if expires_in > 0 {
                    now_ms() + expires_in * 1000
                } else {
                    0
                },
                data: &data_json,
            },
            now_ms(),
        )
        .map_err(|e| (e.status, e.body.to_string()))
}

/// Account email from a Google `userinfo` body (the
/// `userinfo.email` scope is already requested at login;
/// it was simply never read, so connections stored no
/// email — Harry 2026-12-30).
pub(crate) fn email_from_userinfo(body: &Value) -> String {
    let email = text(body, "email");
    let email = email.trim();
    if email.contains('@') && email.len() <= 320 {
        email.to_string()
    } else {
        String::new()
    }
}

/// Best-effort account email: `id_token` claim when the
/// grant carried one, else Google `userinfo` with the
/// access token. Empty on any failure — email capture
/// must never fail a connect or a quota read.
pub(crate) async fn fetch_email(access: &str, tokens: &Value, timeout_secs: u64) -> String {
    let from_id_token = crate::oauth::jwt_email(&text(tokens, "id_token"));
    if from_id_token.contains('@') {
        return from_id_token;
    }
    if access.is_empty() {
        return String::new();
    }
    let target = stub_base().map_or_else(
        || "https://www.googleapis.com/oauth2/v2/userinfo".to_string(),
        |base| format!("{base}/userinfo"),
    );
    let Ok(http) = client_timeout(timeout_secs) else {
        return String::new();
    };
    let Ok(response) = http
        .get(&target)
        .header("authorization", format!("Bearer {access}"))
        .header("accept", "application/json")
        .send()
        .await
    else {
        return String::new();
    };
    if !response.status().is_success() {
        return String::new();
    }
    let Ok(bytes) = response.bytes().await else {
        return String::new();
    };
    if bytes.len() > MAX_BODY {
        return String::new();
    }
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    email_from_userinfo(&body)
}

pub(crate) async fn finish_connect(
    state: &AppState,
    tokens: &Value,
    client_id: &str,
    client_secret: &str,
    fallback_refresh: &str,
    manual_project: &str,
) -> Result<Value, (u16, String)> {
    let access = text(tokens, "access_token");
    let refresh = {
        let rotated = text(tokens, "refresh_token");
        if rotated.is_empty() {
            fallback_refresh.to_string()
        } else {
            rotated
        }
    };
    let (project, tier) = if manual_project.is_empty() {
        tokio::time::timeout(std::time::Duration::from_secs(8), resolve_project(&access))
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
    } else {
        (manual_project.to_string(), String::new())
    };
    let data = AgData {
        client_id: client_id.into(),
        client_secret: client_secret.into(),
        project,
        tier,
        resolve_cooldown_until_ms: 0,
        resolve_failures: 0,
    };
    let email = fetch_email(&access, tokens, 8).await;
    let id = store(
        state,
        &access,
        &refresh,
        tokens
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(3600),
        &email,
        &data,
    )?;
    let mut out = json!({ "success": true, "id": id, "connectionId": id });
    if !email.is_empty() {
        out["email"] = json!(email);
    }
    Ok(out)
}
