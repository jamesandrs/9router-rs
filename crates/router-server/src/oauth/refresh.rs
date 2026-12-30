//! Generic `OAuth` refresh + userinfo backfill for the
//! PKCE providers (claude/codex/xai/gitlab). Refresh is
//! single-flight per connection with failure
//! cooldown/backoff (rotated refresh tokens make parallel
//! refreshes actively harmful — Antigravity pattern,
//! narrowed to one flight per connection). No inference
//! lanes here; callers decide when a fresh token is due.
//! Secrets never logged: errors carry status/host/detail
//! from the token endpoint only, never token material.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Value, json};

use super::{
    PkceConfig, encode, gitlab_base, jwt_email, merge_codex_data, parse_tokens_named, pkce_config,
};
use crate::providers::oauth::OAuthCredentials;
use crate::{AppState, now_ms};

const MAX_TOKEN_BODY: usize = 64 << 10;
const BACKFILL_RETRY_MS: i64 = 30 * 60 * 1000;

/// Loopback stub override for local smoke/tests only
/// (Kiro/Antigravity seam parity): `OAUTH_UPSTREAM_BASE`
/// honored only as `http://` loopback, never a
/// dashboard-steerable SSRF seam.
#[must_use]
pub fn stub_base() -> Option<String> {
    let base = std::env::var("OAUTH_UPSTREAM_BASE").ok()?;
    let rest = base.strip_prefix("http://")?;
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        Some(base.trim_end_matches('/').to_string())
    } else {
        None
    }
}

/// Refresh lead time: refresh when expiry is nearer than
/// this. Claude 4h (9router parity: long-lived access
/// tokens, refresh early so a dead refresh token surfaces
/// while the access token still works), Codex ~10min,
/// xAI/`GitLab` 5min default.
#[must_use]
pub fn lead_ms(provider: &str) -> i64 {
    match provider {
        "claude" => 4 * 60 * 60 * 1000,
        "codex" => 10 * 60 * 1000,
        _ => 5 * 60 * 1000,
    }
}

fn data_text(data: &str, key: &str) -> String {
    serde_json::from_str::<Value>(data)
        .ok()
        .and_then(|v| v.get(key).and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

/// Sealed provider-data blob for a fresh exchange/import:
/// Codex account claims, `GitLab` operator client pair +
/// base (refresh/userinfo cannot run without them).
/// Empty string = keep any stored blob.
#[must_use]
pub fn connection_data(
    provider: &str,
    id_token: &str,
    client_id: &str,
    client_secret: &str,
    base_url: &str,
) -> String {
    match provider {
        "codex" => merge_codex_data("", id_token).unwrap_or_default(),
        "gitlab" if !client_id.is_empty() => json!({
            "clientId": client_id,
            "clientSecret": client_secret,
            "baseUrl": base_url,
        })
        .to_string(),
        _ => String::new(),
    }
}

fn gitlab_origin(data: &str) -> String {
    gitlab_base(&data_text(data, "baseUrl")).unwrap_or_else(|_| "https://gitlab.com".to_string())
}

fn token_url(cfg: &PkceConfig, data: &str, stub: Option<&str>) -> String {
    if let Some(base) = stub {
        return format!("{base}/{}/token", cfg.provider);
    }
    if cfg.provider == "gitlab" {
        format!("{}/oauth/token", gitlab_origin(data))
    } else {
        cfg.token_url.to_string()
    }
}

fn userinfo_url(provider: &str, data: &str, stub: Option<&str>) -> Option<String> {
    if let Some(base) = stub {
        return matches!(provider, "claude" | "gitlab")
            .then(|| format!("{base}/{provider}/userinfo"));
    }
    match provider {
        "claude" => Some("https://api.anthropic.com/api/oauth/profile".into()),
        "gitlab" => Some(format!("{}/api/v4/user", gitlab_origin(data))),
        _ => None,
    }
}

fn client(secs: u64) -> Result<wreq::Client, String> {
    wreq::Client::builder()
        .timeout(std::time::Duration::from_secs(secs))
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(wreq::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|_| "oauth client unavailable".to_string())
}

async fn bounded_text(response: wreq::Response) -> Result<(u16, String), String> {
    let status = response.status().as_u16();
    if response
        .content_length()
        .is_some_and(|length| length > MAX_TOKEN_BODY as u64)
    {
        return Err("oauth upstream response too large".into());
    }
    match response.text().await {
        Ok(raw) if raw.len() <= MAX_TOKEN_BODY => Ok((status, raw)),
        Ok(_) => Err("oauth upstream response too large".into()),
        Err(_) => Err("failed to read oauth upstream response".into()),
    }
}

fn load(state: &AppState, id: &str) -> Option<OAuthCredentials> {
    let guard = state.providers.lock().ok()?;
    guard.as_ref()?.oauth_credentials(id).ok().flatten()
}

fn persist_tokens(
    state: &AppState,
    id: &str,
    access: &str,
    refresh: &str,
    expires_at_ms: i64,
) -> Result<(), String> {
    let mut guard = state
        .providers
        .lock()
        .map_err(|_| "providers store unavailable".to_string())?;
    let store = guard
        .as_mut()
        .ok_or_else(|| "providers store unavailable".to_string())?;
    store
        .oauth_update_tokens(id, access, refresh, expires_at_ms, now_ms())
        .map_err(|e| e.body.to_string())
}

// ---------- single-flight + cooldown state ----------

type Flights = Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>;

fn flight(id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let flights = FLIGHTS.get_or_init(|| Mutex::new(HashMap::new()));
    let Ok(mut map) = flights.lock() else {
        return Arc::new(tokio::sync::Mutex::new(()));
    };
    // Prune idle flights so the map stays bounded by live
    // connections, not by every id ever refreshed.
    if map.len() > 256 {
        map.retain(|_, lock| Arc::strong_count(lock) > 1);
    }
    map.entry(id.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

static FLIGHTS: OnceLock<Flights> = OnceLock::new();

#[derive(Clone, Copy, Default)]
struct Cooldown {
    until_ms: i64,
    failures: u32,
}

static COOLDOWNS: OnceLock<Mutex<HashMap<String, Cooldown>>> = OnceLock::new();
static BACKFILL_UNTIL: OnceLock<Mutex<HashMap<String, i64>>> = OnceLock::new();

/// Exponential failure backoff: 30s, 60s, 120s, … 900s cap.
fn cooldown_secs(failures: u32) -> i64 {
    let shift = failures.saturating_sub(1).min(5);
    (30_i64 << shift).min(900)
}

fn cooldown_left(id: &str, now: i64) -> i64 {
    COOLDOWNS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .and_then(|map| map.get(id).map(|c| c.until_ms - now))
        .unwrap_or(0)
}

fn note_failure(id: &str) {
    let cooldowns = COOLDOWNS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut map) = cooldowns.lock() {
        let entry = map.entry(id.to_string()).or_default();
        entry.failures = entry.failures.saturating_add(1);
        entry.until_ms = now_ms() + cooldown_secs(entry.failures) * 1000;
    }
}

fn note_success(id: &str) {
    let cooldowns = COOLDOWNS.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut map) = cooldowns.lock() {
        map.remove(id);
    }
}

// ---------- ensure_fresh ----------

/// Refresh a PKCE connection when due (near expiry per
/// [`lead_ms`]) or forced (401 retry). Non-PKCE
/// providers, API-key imports, and connections without a
/// refresh token pass through unchanged; unknown expiry
/// (imported) refreshes only when forced. Concurrent
/// callers for one connection share one flight; a failed
/// refresh cools down with backoff — callers holding a
/// still-valid access token get it back, callers holding
/// an expired one get the named cooldown error.
///
/// # Errors
/// Named refresh failure (token endpoint status/detail,
/// cooldown, missing `GitLab` client pair, persist
/// failure). Token material never appears in errors.
pub(crate) async fn ensure_fresh(
    state: &AppState,
    creds: OAuthCredentials,
    force: bool,
) -> Result<OAuthCredentials, String> {
    ensure_fresh_with(state, creds, force, stub_base().as_deref()).await
}

async fn ensure_fresh_with(
    state: &AppState,
    creds: OAuthCredentials,
    force: bool,
    stub: Option<&str>,
) -> Result<OAuthCredentials, String> {
    let Some(cfg) = pkce_config(&creds.provider) else {
        return Ok(creds);
    };
    if creds.auth_type != "oauth" || creds.refresh.is_empty() {
        return Ok(creds);
    }
    let due =
        |expires_at_ms: i64| expires_at_ms > 0 && expires_at_ms - now_ms() < lead_ms(cfg.provider);
    if !force && !due(creds.expires_at_ms) {
        return Ok(creds);
    }
    let lock = flight(&creds.id);
    let _guard = lock.lock().await;
    // Single-flight re-read: the flight winner may have
    // already rotated this connection while we waited.
    let mut creds = if let Some(fresh) = load(state, &creds.id) {
        if fresh.access != creds.access && !due(fresh.expires_at_ms) {
            return Ok(fresh);
        }
        fresh
    } else {
        creds
    };
    if creds.refresh.is_empty() {
        return Ok(creds);
    }
    let left_ms = cooldown_left(&creds.id, now_ms());
    if left_ms > 0 {
        if creds.expires_at_ms == 0 || creds.expires_at_ms > now_ms() {
            return Ok(creds);
        }
        return Err(format!(
            "{} token refresh cooling down ({}s left after a failed refresh); \
             reconnect if it keeps failing",
            cfg.display,
            (left_ms + 999) / 1000
        ));
    }
    let (url, body, content_type) = grant_request(cfg, &creds, stub)?;
    let tokens = post_grant(&url, body, content_type).await;
    let tokens = match tokens {
        Ok(tokens) => tokens,
        Err(message) => {
            note_failure(&creds.id);
            return Err(message);
        }
    };
    let expires_at_ms = now_ms()
        + if tokens.expires_in > 0 {
            tokens.expires_in
        } else {
            3600
        } * 1000;
    if let Err(message) = persist_tokens(
        state,
        &creds.id,
        &tokens.access,
        &tokens.refresh,
        expires_at_ms,
    ) {
        note_failure(&creds.id);
        return Err(format!(
            "{} token refresh succeeded but persisting it failed: {message}",
            cfg.display
        ));
    }
    note_success(&creds.id);
    creds.access = tokens.access;
    if !tokens.refresh.is_empty() {
        creds.refresh = tokens.refresh;
    }
    creds.expires_at_ms = expires_at_ms;
    identity_upkeep(state, cfg, &mut creds, &tokens.id_token, stub).await;
    Ok(creds)
}

/// Resolved refresh grant: token URL + encoded body.
/// Claude refresh is JSON, the rest form (exchange
/// parity). Codex asks for the `id_token` scope back so
/// account claims stay current; others omit scope so
/// the grant is never narrowed.
fn grant_request(
    cfg: &PkceConfig,
    creds: &OAuthCredentials,
    stub: Option<&str>,
) -> Result<(String, String, &'static str), String> {
    let (client_id, client_secret) = if cfg.provider == "gitlab" {
        (
            data_text(&creds.data, "clientId"),
            data_text(&creds.data, "clientSecret"),
        )
    } else {
        (cfg.client_id.to_string(), String::new())
    };
    if client_id.is_empty() {
        return Err(format!(
            "{} connection has no stored clientId; reconnect to refresh",
            cfg.display
        ));
    }
    let mut fields: Vec<(&str, String)> = vec![
        ("grant_type", "refresh_token".into()),
        ("refresh_token", creds.refresh.clone()),
        ("client_id", client_id),
    ];
    if !client_secret.is_empty() {
        fields.push(("client_secret", client_secret));
    }
    if cfg.provider == "codex" {
        fields.push(("scope", "openid profile email".into()));
    }
    let (body, content_type) = if cfg.exchange_json {
        let map: serde_json::Map<String, Value> = fields
            .iter()
            .map(|(k, v)| ((*k).to_string(), json!(v)))
            .collect();
        (Value::Object(map).to_string(), "application/json")
    } else {
        (
            fields
                .iter()
                .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
                .collect::<Vec<_>>()
                .join("&"),
            "application/x-www-form-urlencoded",
        )
    };
    Ok((token_url(cfg, &creds.data, stub), body, content_type))
}

/// Send the refresh grant: no redirect/proxy, bounded
/// body, 15s timeout (exchange parity).
async fn post_grant(url: &str, body: String, content_type: &str) -> Result<super::Tokens, String> {
    let sent = client(15)?
        .post(url)
        .header("content-type", content_type)
        .header("accept", "application/json")
        .body(body)
        .send()
        .await;
    if let Ok(response) = sent {
        let (status, raw) = bounded_text(response).await?;
        parse_tokens_named(status, &raw, url, "token refresh").map_err(|(_, m)| m)
    } else {
        let host = crate::dashboard::stub::http_url_host(url).unwrap_or_else(|| "provider".into());
        Err(format!("token refresh to {host} failed"))
    }
}

/// Account identity upkeep after a refresh, all
/// best-effort: Codex claims into the sealed blob,
/// `id_token` email fill-only, claude/gitlab userinfo
/// backfill.
async fn identity_upkeep(
    state: &AppState,
    cfg: &PkceConfig,
    creds: &mut OAuthCredentials,
    id_token: &str,
    stub: Option<&str>,
) {
    if cfg.provider == "codex"
        && let Some(data) = merge_codex_data(&creds.data, id_token)
        && let Ok(mut guard) = state.providers.lock()
        && let Some(store) = guard.as_mut()
        && store.oauth_update_data(&creds.id, &data, now_ms()).is_ok()
    {
        creds.data = data;
    }
    if creds.email.is_empty() {
        let from_jwt = jwt_email(id_token);
        if !from_jwt.is_empty() {
            fill_email(state, &creds.id, &from_jwt);
            creds.email = from_jwt;
        } else if let Some(email) = backfill_email_with(state, creds, stub).await {
            creds.email = email;
        }
    }
}

fn fill_email(state: &AppState, id: &str, email: &str) {
    if let Ok(mut guard) = state.providers.lock()
        && let Some(store) = guard.as_mut()
    {
        let _ = store.oauth_update_email(id, email, now_ms());
    }
}

// ---------- userinfo email backfill ----------

/// Email from a userinfo/profile body: Claude
/// `account.email` (top-level `email` fallback),
/// `GitLab` `email` (`public_email` fallback).
#[must_use]
pub fn parse_userinfo_email(provider: &str, raw: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return String::new();
    };
    let text = |v: &Value, key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let email = match provider {
        "claude" => {
            let nested = value
                .get("account")
                .map_or_else(String::new, |account| text(account, "email"));
            if nested.is_empty() {
                text(&value, "email")
            } else {
                nested
            }
        }
        "gitlab" => {
            let primary = text(&value, "email");
            if primary.is_empty() {
                text(&value, "public_email")
            } else {
                primary
            }
        }
        _ => String::new(),
    };
    if email.contains('@') && email.len() <= 320 {
        email
    } else {
        String::new()
    }
}

async fn fetch_email(
    provider: &str,
    access: &str,
    data: &str,
    stub: Option<&str>,
) -> Option<String> {
    let url = userinfo_url(provider, data, stub)?;
    let mut request = client(8)
        .ok()?
        .get(&url)
        .header("authorization", format!("Bearer {access}"))
        .header("accept", "application/json");
    if provider == "claude" {
        request = request.header("anthropic-beta", "oauth-2025-04-20");
    }
    let (status, raw) = bounded_text(request.send().await.ok()?).await.ok()?;
    if status != 200 {
        return None;
    }
    let email = parse_userinfo_email(provider, &raw);
    (!email.is_empty()).then_some(email)
}

/// Best-effort email backfill for claude/gitlab rows
/// stored without one: userinfo fetch (8s), fill-only
/// persist, failed attempts throttled so a usage poll
/// cannot hammer the profile endpoint. Returns the
/// filled email. Never fails the caller.
pub(crate) async fn backfill_email(state: &AppState, creds: &OAuthCredentials) -> Option<String> {
    backfill_email_with(state, creds, stub_base().as_deref()).await
}

async fn backfill_email_with(
    state: &AppState,
    creds: &OAuthCredentials,
    stub: Option<&str>,
) -> Option<String> {
    if !creds.email.is_empty()
        || creds.access.is_empty()
        || !matches!(creds.provider.as_str(), "claude" | "gitlab")
    {
        return None;
    }
    let throttles = BACKFILL_UNTIL.get_or_init(|| Mutex::new(HashMap::new()));
    if throttles
        .lock()
        .is_ok_and(|map| map.get(&creds.id).is_some_and(|until| *until > now_ms()))
    {
        return None;
    }
    let email = fetch_email(&creds.provider, &creds.access, &creds.data, stub).await;
    if let Ok(mut map) = throttles.lock() {
        if email.is_some() {
            map.remove(&creds.id);
        } else {
            map.insert(creds.id.clone(), now_ms() + BACKFILL_RETRY_MS);
        }
    }
    let email = email?;
    fill_email(state, &creds.id, &email);
    Some(email)
}

#[cfg(test)]
mod tests;
