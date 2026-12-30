//! Kiro auth flows (O2): device, social, import, API key,
//! refresh. Secrets stay server-side / vault-sealed.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use serde_json::{Value, json};

use super::{
    ISSUER_URL, KiroData, SOCIAL_REDIRECT, base64_url, call, call_json, identity_headers,
    list_models, now_ms, region_or, sha256_bytes, text, url, url_encode,
};
use crate::AppState;
use crate::providers::oauth::{OAuthCredentials, OAuthImport};

struct DeviceSession {
    client_id: String,
    client_secret: String,
    device_code: String,
    region: String,
    auth_method: String,
    expires_at_ms: i64,
}

struct SocialSession {
    verifier: String,
    expires_at_ms: i64,
}

struct SocialDeviceSession {
    device_code: String,
    provider: String,
    expires_at_ms: i64,
}

fn social_device_sessions() -> &'static Mutex<BTreeMap<String, SocialDeviceSession>> {
    static SESSIONS: OnceLock<Mutex<BTreeMap<String, SocialDeviceSession>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Callback codes captured by the temporary 3128 listener,
/// keyed by state; consumed by social-exchange poll.
fn captured_callbacks() -> &'static Mutex<BTreeMap<String, String>> {
    static CAPTURED: OnceLock<Mutex<BTreeMap<String, String>>> = OnceLock::new();
    CAPTURED.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Bounded upstream error: status + error fields only,
/// never tokens/codes, truncated.
fn upstream_error(what: &str, status: u16, body: &Value) -> String {
    let mut detail = String::new();
    for key in ["error", "error_description", "message", "status"] {
        let v = text(body, key);
        if !v.is_empty() && v.len() <= 200 {
            if !detail.is_empty() {
                detail.push_str(": ");
            }
            detail.push_str(&v);
        }
    }
    if detail.is_empty() {
        format!("{what} failed (upstream {status})")
    } else {
        format!("{what} failed (upstream {status}): {detail}")
    }
}

/// Temporary loopback listener on the portal-allowlisted
/// port: single callback, bounded TTL, then exits.
/// Port-in-use is a named, non-fatal result (device flow
/// and paste-back still work).
#[cfg(test)]
pub(super) fn spawn_callback_listener_on_test(addr: &str) {
    spawn_callback_listener_on(addr, std::time::Duration::from_secs(5)).expect("listener");
}
#[cfg(test)]
pub(super) fn spawn_callback_listener_on_test_err(addr: &str) -> String {
    spawn_callback_listener_on(addr, std::time::Duration::from_secs(5)).unwrap_err()
}
#[cfg(test)]
pub(super) fn take_captured_for_test(state: &str) -> Option<String> {
    captured_callbacks()
        .lock()
        .ok()
        .and_then(|mut m| m.remove(state))
}

pub fn spawn_callback_listener() -> Result<(), String> {
    spawn_callback_listener_on("127.0.0.1:3128", std::time::Duration::from_secs(600))
}

pub(super) fn spawn_callback_listener_on(
    addr: &str,
    ttl: std::time::Duration,
) -> Result<(), String> {
    let listener = std::net::TcpListener::bind(addr)
        .map_err(|e| format!("callback listener {addr} unavailable: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let deadline = std::time::Instant::now() + ttl;
        while std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let target = req
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .to_string();
                    if target.starts_with("/oauth/callback") {
                        let query = target.split('?').nth(1).unwrap_or_default();
                        let get = |key: &str| {
                            query
                                .split('&')
                                .find_map(|pair| {
                                    let (k, v) = pair.split_once('=')?;
                                    (k == key).then(|| v.to_string())
                                })
                                .unwrap_or_default()
                        };
                        let (code, state) = (get("code"), get("state"));
                        if !code.is_empty()
                            && !state.is_empty()
                            && let Ok(mut map) = captured_callbacks().lock()
                        {
                            map.insert(state, code);
                        }
                        let page = "<html><body><h3>Kiro sign-in captured</h3><p>Return to 9router; connecting automatically.</p></body></html>";
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
                            page.len()
                        );
                        return;
                    }
                    let _ = write!(
                        stream,
                        "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                    );
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                Err(_) => return,
            }
        }
    });
    Ok(())
}

fn social_sessions() -> &'static Mutex<BTreeMap<String, SocialSession>> {
    static SESSIONS: OnceLock<Mutex<BTreeMap<String, SocialSession>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Portal callback origin (Kiro IDE listener port; the
/// portal only returns to allowlisted localhost ports).
pub const SOCIAL_PORTAL_REDIRECT: &str = "http://localhost:3128";

fn sessions() -> &'static Mutex<BTreeMap<String, DeviceSession>> {
    static SESSIONS: OnceLock<Mutex<BTreeMap<String, DeviceSession>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = file.read_exact(&mut buf);
    }
    buf.iter().fold(String::new(), |mut acc, b| {
        use std::fmt::Write as _;
        let _ = write!(acc, "{b:02x}");
        acc
    })
}

/// Device-flow start: register OIDC client, start device
/// authorization. The client secret stays server-side in
/// the session; the dashboard gets an opaque session id.
///
/// # Errors
/// `(status, message)` for the route layer.
pub async fn device_start(
    auth_method: &str,
    start_url: &str,
    region: &str,
) -> Result<Value, (u16, String)> {
    let region = region_or(region)?;
    let (method, start) = match auth_method {
        "idc" => {
            if start_url.trim().is_empty() {
                return Err((400, "startUrl required for IAM Identity Center".into()));
            }
            ("idc", start_url.trim().to_string())
        }
        _ => ("builder-id", "https://view.awsapps.com/start".to_string()),
    };
    let register = json!({
        "clientName": "kiro-oauth-client",
        "clientType": "public",
        "scopes": [
            "codewhisperer:completions",
            "codewhisperer:analysis",
            "codewhisperer:conversations"
        ],
        "grantTypes": [
            "urn:ietf:params:oauth:grant-type:device_code",
            "refresh_token"
        ],
        "issuerUrl": ISSUER_URL,
    });
    let (status, body) = call_json(
        "POST",
        &url("oidc", &region, "/client/register"),
        &[],
        Some(&register),
    )
    .await
    .map_err(|e| (502, e))?;
    let client_id = text(&body, "clientId");
    let client_secret = text(&body, "clientSecret");
    if status >= 400 || client_id.is_empty() {
        return Err((502, "kiro client registration failed".into()));
    }
    let authorize = json!({
        "clientId": client_id,
        "clientSecret": client_secret,
        "startUrl": start,
    });
    let (status, body) = call_json(
        "POST",
        &url("oidc", &region, "/device_authorization"),
        &[],
        Some(&authorize),
    )
    .await
    .map_err(|e| (502, e))?;
    let device_code = text(&body, "deviceCode");
    if status >= 400 || device_code.is_empty() {
        return Err((502, "kiro device authorization failed".into()));
    }
    let expires_in = body.get("expiresIn").and_then(Value::as_i64).unwrap_or(600);
    let session_id = random_hex(16);
    if let Ok(mut map) = sessions().lock() {
        map.retain(|_, s| s.expires_at_ms > now_ms());
        map.insert(
            session_id.clone(),
            DeviceSession {
                client_id,
                client_secret,
                device_code,
                region,
                auth_method: method.to_string(),
                expires_at_ms: now_ms() + expires_in * 1000,
            },
        );
    }
    Ok(json!({
        "device_code": session_id,
        "user_code": text(&body, "userCode"),
        "verification_uri": text(&body, "verificationUri"),
        "verification_uri_complete": text(&body, "verificationUriComplete"),
        "expires_in": expires_in,
        "interval": body.get("interval").and_then(Value::as_i64).unwrap_or(5),
        "session": session_id,
    }))
}

/// Account email wherever a Kiro identity payload puts
/// it: token/social responses and `GetUsageLimits`
/// (`isEmailRequired=true` answers `userInfo.email`).
/// Connections stored no email at all before this —
/// every connect path passed `""` (Harry 2026-12-30).
pub(super) fn email_from_value(body: &Value) -> String {
    for candidate in [
        text(body, "email"),
        text(body, "userEmail"),
        body.pointer("/userInfo/email")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        body.pointer("/user/email")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        body.pointer("/profile/email")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    ] {
        let email = candidate.trim();
        if email.contains('@') && email.len() <= 320 {
            return email.to_string();
        }
    }
    String::new()
}

/// Best-effort account email at connect/backfill time:
/// response fields, then access-token JWT claim, then
/// `getUsageLimits?isEmailRequired=true`. Empty on any
/// failure — email capture must never fail a connect.
pub(super) async fn resolve_email(access: &str, profile_arn: &str, resp: &Value) -> String {
    let from_resp = email_from_value(resp);
    if !from_resp.is_empty() {
        return from_resp;
    }
    let from_jwt = crate::oauth::jwt_email(access);
    if from_jwt.contains('@') {
        return from_jwt;
    }
    if access.is_empty() {
        return String::new();
    }
    let mut headers = identity_headers(access, "codewhispererruntime");
    headers.push(("authorization".into(), format!("Bearer {access}")));
    let profile_q = if profile_arn.is_empty() {
        String::new()
    } else {
        format!("&profileArn={}", url_encode(profile_arn))
    };
    let target = format!(
        "{}?isEmailRequired=true&origin=AI_EDITOR&resourceType=AGENTIC_REQUEST{profile_q}",
        url("codewhisperer", "us-east-1", "/getUsageLimits")
    );
    let attempt = call_json("GET", &target, &headers, None);
    match tokio::time::timeout(std::time::Duration::from_secs(8), attempt).await {
        Ok(Ok((status, body))) if status < 400 => email_from_value(&body),
        _ => String::new(),
    }
}

/// Backfill a row stored before email capture existed
/// from a successful usage body (fill-only, best-effort).
pub(super) async fn backfill_email(
    state: &AppState,
    creds: &OAuthCredentials,
    profile_arn: &str,
    body: &Value,
) {
    let mut email = email_from_value(body);
    if email.is_empty() {
        email = resolve_email(&creds.access, profile_arn, &Value::Null).await;
    }
    if !email.is_empty()
        && let Ok(mut guard) = state.providers.lock()
        && let Some(store) = guard.as_mut()
    {
        let _ = store.oauth_update_email(&creds.id, &email, now_ms());
    }
}

fn store_connection(
    state: &AppState,
    name: &str,
    access: &str,
    refresh: &str,
    expires_in: i64,
    email: &str,
    data: &KiroData,
) -> Result<String, (u16, String)> {
    let data_json = serde_json::to_string(data).unwrap_or_default();
    let expires_at_ms = if expires_in > 0 {
        now_ms() + expires_in * 1000
    } else {
        0
    };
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
                id_prefix: "kiro-",
                provider: "kiro",
                auth_type: "oauth",
                name,
                access,
                refresh,
                email,
                machine_id: "",
                expires_at_ms,
                data: &data_json,
            },
            now_ms(),
        )
        .map_err(|error| (error.status, error.body.to_string()))
}

pub(super) async fn resolve_profile(access: &str, region: &str, seed: &str) -> String {
    let mut headers = identity_headers(seed, "codewhispererruntime");
    headers.push(("authorization".into(), format!("Bearer {access}")));
    headers.push(("content-type".into(), "application/x-amz-json-1.0".into()));
    headers.push((
        "x-amz-target".into(),
        "AmazonCodeWhispererService.ListAvailableProfiles".into(),
    ));
    let body = json!({ "maxResults": 10 });
    let Ok((status, bytes)) = call(
        "POST",
        &url("codewhisperer", region, ""),
        &headers,
        Some(body.to_string().into_bytes()),
    )
    .await
    else {
        return String::new();
    };
    if status >= 400 {
        return String::new();
    }
    let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let profiles = value
        .get("profiles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let arn_of = |profile: &Value| {
        let arn = text(profile, "arn");
        if arn.is_empty() {
            text(profile, "profileArn")
        } else {
            arn
        }
    };
    profiles
        .iter()
        .find(|p| arn_of(p).contains(&format!(":{region}:")))
        .or_else(|| profiles.first())
        .map_or_else(String::new, arn_of)
}

/// Device-flow poll: pending until authorized, then store.
///
/// # Errors
/// `(status, message)` for the route layer.
pub async fn device_poll(state: &AppState, session_id: &str) -> Result<Value, (u16, String)> {
    let session = {
        let map = sessions()
            .lock()
            .map_err(|_| (500, "kiro session store unavailable".to_string()))?;
        let Some(found) = map.get(session_id) else {
            return Err((400, "unknown or expired device session".into()));
        };
        if found.expires_at_ms <= now_ms() {
            return Err((400, "device session expired; start again".into()));
        }
        DeviceSession {
            client_id: found.client_id.clone(),
            client_secret: found.client_secret.clone(),
            device_code: found.device_code.clone(),
            region: found.region.clone(),
            auth_method: found.auth_method.clone(),
            expires_at_ms: found.expires_at_ms,
        }
    };
    let poll = json!({
        "clientId": session.client_id,
        "clientSecret": session.client_secret,
        "deviceCode": session.device_code,
        "grantType": "urn:ietf:params:oauth:grant-type:device_code",
    });
    let (status, body) = call_json(
        "POST",
        &url("oidc", &session.region, "/token"),
        &[],
        Some(&poll),
    )
    .await
    .map_err(|e| (502, e))?;
    let access = text(&body, "accessToken");
    if access.is_empty() {
        let error = text(&body, "error");
        if status < 500 && matches!(error.as_str(), "authorization_pending" | "slow_down" | "") {
            return Ok(json!({ "status": "pending", "interval": 5 }));
        }
        return Err((502, format!("kiro device authorization failed: {error}")));
    }
    let refresh = text(&body, "refreshToken");
    let expires_in = body
        .get("expiresIn")
        .and_then(Value::as_i64)
        .unwrap_or(3600);
    let profile_arn = resolve_profile(&access, &session.region, &session.client_id).await;
    let email = resolve_email(&access, &profile_arn, &body).await;
    let data = KiroData {
        auth_method: session.auth_method.clone(),
        region: session.region.clone(),
        profile_arn,
        client_id: session.client_id.clone(),
        client_secret: session.client_secret.clone(),
    };
    let id = store_connection(state, "Kiro", &access, &refresh, expires_in, &email, &data)?;
    if let Ok(mut map) = sessions().lock() {
        map.remove(session_id);
    }
    Ok(json!({
        "status": "authorized",
        "connectionId": id,
        "name": "Kiro",
    }))
}

/// Social authorize (Google/GitHub), `OmniRoute` parity
/// verified firsthand 2026-12-30 (MIT): social *device*
/// flow — POST desktop `/oauth/device/authorization`
/// {clientId:"kiro-cli", loginProvider} — no callback
/// redirect at all, so mobile/Termux cannot get stuck on
/// `kiro://` or an unlistened 3128. Portal PKCE URL +
/// temporary 3128 listener + paste-back remain fallback.
///
/// # Errors
/// Unknown provider, or bounded upstream error.
pub async fn social_authorize(provider: &str) -> Result<Value, (u16, String)> {
    let (login_option, login_provider) = match provider {
        "google" => ("google", "Google"),
        "github" => ("github", "Github"),
        _ => {
            return Err((
                400,
                "unsupported social provider (want google|github)".into(),
            ));
        }
    };
    let verifier = random_hex(32);
    let challenge = base64_url(&sha256_bytes(verifier.as_bytes()));
    let state = random_hex(16);
    if let Ok(mut guard) = social_sessions().lock() {
        guard.retain(|_, s| s.expires_at_ms > now_ms());
        guard.insert(
            state.clone(),
            SocialSession {
                verifier: verifier.clone(),
                expires_at_ms: now_ms() + 10 * 60 * 1000,
            },
        );
    }
    let portal_url = format!(
        "https://app.kiro.dev/signin?state={state}&code_challenge={challenge}&code_challenge_method=S256&redirect_uri={}&redirect_from=KiroIDE&login_option={login_option}",
        url_encode(SOCIAL_PORTAL_REDIRECT),
    );
    let listener = spawn_callback_listener();
    let body = json!({ "clientId": "kiro-cli", "loginProvider": login_provider });
    let (status, resp) = call_json(
        "POST",
        &url("desktop", "us-east-1", "/oauth/device/authorization"),
        &[],
        Some(&body),
    )
    .await
    .map_err(|e| (502, e))?;
    let device_code = text(&resp, "deviceCode");
    let auth_url = text(&resp, "verificationUriComplete");
    if status >= 400 || device_code.is_empty() || auth_url.is_empty() {
        return Err((
            502,
            upstream_error("kiro social device authorization", status, &resp),
        ));
    }
    let expires_in = resp
        .get("expiresInMilliseconds")
        .and_then(Value::as_i64)
        .unwrap_or(300_000)
        / 1000;
    let interval = resp
        .get("intervalInMilliseconds")
        .and_then(Value::as_i64)
        .unwrap_or(5_000)
        / 1000;
    let session_id = random_hex(16);
    if let Ok(mut map) = social_device_sessions().lock() {
        map.retain(|_, s| s.expires_at_ms > now_ms());
        map.insert(
            session_id.clone(),
            SocialDeviceSession {
                device_code,
                provider: provider.to_string(),
                expires_at_ms: now_ms() + expires_in * 1000,
            },
        );
    }
    Ok(json!({
        "authUrl": auth_url, "url": auth_url, "flow": "device",
        "deviceCode": session_id, "session": session_id,
        "userCode": text(&resp, "userCode"),
        "expiresIn": expires_in, "interval": interval.max(1),
        "state": state, "codeVerifier": verifier,
        "portalUrl": portal_url, "redirectUri": SOCIAL_PORTAL_REDIRECT,
        "callbackListener": listener.is_ok(),
        "callbackListenerError": listener.err().unwrap_or_default(),
        "callbackHint": "Open the sign-in URL and approve; 9router polls automatically. No callback paste needed.",
    }))
}

/// Poll social device flow; also consumes a 3128-listener
/// captured portal callback for `state` when present.
///
/// # Errors
/// Bounded upstream error; pending is Ok(status=pending).
pub async fn social_poll(
    state: &AppState,
    session_id: &str,
    state_param: &str,
) -> Result<Value, (u16, String)> {
    if !state_param.is_empty() {
        let captured = captured_callbacks()
            .lock()
            .ok()
            .and_then(|mut m| m.remove(state_param));
        if let Some(code) = captured {
            return social_exchange(state, &code, "", "", state_param).await;
        }
    }
    let session = {
        let map = social_device_sessions()
            .lock()
            .map_err(|_| (500, "kiro session store unavailable".to_string()))?;
        let Some(found) = map.get(session_id) else {
            return Err((
                400,
                "unknown or expired social session; restart login".into(),
            ));
        };
        if found.expires_at_ms <= now_ms() {
            return Err((400, "social session expired; restart login".into()));
        }
        (found.device_code.clone(), found.provider.clone())
    };
    let body = json!({ "deviceCode": session.0, "clientId": "kiro-cli" });
    let (status, resp) = call_json(
        "POST",
        &url("desktop", "us-east-1", "/oauth/device/poll"),
        &[],
        Some(&body),
    )
    .await
    .map_err(|e| (502, e))?;
    let progress = {
        let e = text(&resp, "error");
        if e.is_empty() {
            text(&resp, "status")
        } else {
            e
        }
    };
    if progress == "authorization_pending" || progress == "slow_down" {
        return Ok(json!({ "status": "pending", "pending": true, "error": progress }));
    }
    let access = text(&resp, "accessToken");
    if status >= 400 || access.is_empty() {
        return Err((
            502,
            upstream_error("kiro social device poll", status, &resp),
        ));
    }
    let refresh = text(&resp, "refreshToken");
    let expires_in = resp
        .get("expiresIn")
        .and_then(Value::as_i64)
        .unwrap_or(3600);
    let mut profile_arn = text(&resp, "profileArn");
    if profile_arn.is_empty() {
        profile_arn = resolve_profile(&access, "us-east-1", &refresh).await;
    }
    let email = resolve_email(&access, &profile_arn, &resp).await;
    let data = KiroData {
        auth_method: session.1,
        region: "us-east-1".into(),
        profile_arn,
        client_id: String::new(),
        client_secret: String::new(),
    };
    let id = store_connection(state, "Kiro", &access, &refresh, expires_in, &email, &data)?;
    if let Ok(mut map) = social_device_sessions().lock() {
        map.remove(session_id);
    }
    Ok(json!({ "success": true, "status": "authorized", "id": id, "connectionId": id }))
}

/// Social code exchange + store.
///
/// # Errors
/// `(status, message)` for the route layer.
pub async fn social_exchange(
    state: &AppState,
    code: &str,
    verifier: &str,
    provider: &str,
    state_param: &str,
) -> Result<Value, (u16, String)> {
    // Portal flow: verifier server-side by state; legacy
    // kiro:// paste still works with a supplied verifier.
    let session_verifier = social_sessions()
        .lock()
        .ok()
        .and_then(|mut guard| guard.remove(state_param))
        .filter(|s| s.expires_at_ms > now_ms())
        .map(|s| s.verifier);
    let (verifier, redirect_uri) = match session_verifier {
        Some(v) => (v, SOCIAL_PORTAL_REDIRECT),
        None if !verifier.trim().is_empty() => (verifier.trim().to_string(), SOCIAL_REDIRECT),
        None => {
            return Err((
                400,
                "social session expired or state mismatch; restart Google/GitHub login".into(),
            ));
        }
    };
    if code.trim().is_empty() {
        return Err((400, "missing code".into()));
    }
    let exchange = json!({
        "code": code.trim(),
        "code_verifier": verifier,
        "redirect_uri": redirect_uri,
    });
    let (status, body) = call_json(
        "POST",
        &url("desktop", "us-east-1", "/oauth/token"),
        &[],
        Some(&exchange),
    )
    .await
    .map_err(|e| (502, e))?;
    let access = text(&body, "accessToken");
    if status >= 400 || access.is_empty() {
        return Err((502, upstream_error("kiro social exchange", status, &body)));
    }
    let refresh = text(&body, "refreshToken");
    let expires_in = body
        .get("expiresIn")
        .and_then(Value::as_i64)
        .unwrap_or(3600);
    let mut profile_arn = text(&body, "profileArn");
    if profile_arn.is_empty() {
        profile_arn = resolve_profile(&access, "us-east-1", &refresh).await;
    }
    let email = resolve_email(&access, &profile_arn, &body).await;
    let data = KiroData {
        auth_method: provider.to_string(),
        region: "us-east-1".into(),
        profile_arn,
        client_id: String::new(),
        client_secret: String::new(),
    };
    let id = store_connection(state, "Kiro", &access, &refresh, expires_in, &email, &data)?;
    Ok(json!({ "success": true, "id": id, "connectionId": id }))
}

/// Import a desktop refresh token (`aorAAAAAG…`): validate
/// by refreshing, resolve profile, store.
///
/// # Errors
/// `(status, message)` for the route layer.
pub async fn import_refresh(
    state: &AppState,
    refresh_token: &str,
    region: &str,
) -> Result<Value, (u16, String)> {
    let token = refresh_token.trim();
    if !token.starts_with("aorAAAAAG") {
        return Err((
            400,
            "not a Kiro refresh token (want the aorAAAAAG desktop token)".into(),
        ));
    }
    let region = region_or(region)?;
    let (access, refresh, expires_in) = refresh_desktop(token).await.map_err(|e| (502, e))?;
    let profile_arn = resolve_profile(&access, &region, token).await;
    let email = resolve_email(&access, &profile_arn, &Value::Null).await;
    let data = KiroData {
        auth_method: "import".into(),
        region,
        profile_arn,
        client_id: String::new(),
        client_secret: String::new(),
    };
    let kept_refresh = if refresh.is_empty() { token } else { &refresh };
    let id = store_connection(
        state,
        "Kiro",
        &access,
        kept_refresh,
        expires_in,
        &email,
        &data,
    )?;
    Ok(json!({ "success": true, "id": id, "connectionId": id }))
}

/// API-key connect: validate against `ListAvailableModels`
/// (the only endpoint that rejects arbitrary keys).
///
/// # Errors
/// `(status, message)` for the route layer.
pub async fn api_key_connect(
    state: &AppState,
    api_key: &str,
    region: &str,
) -> Result<Value, (u16, String)> {
    let key = api_key.trim();
    if key.is_empty() || key.len() > 8192 {
        return Err((400, "missing apiKey".into()));
    }
    let region = region_or(region)?;
    let models = list_models(key, &region, "", true).await;
    match models {
        Ok(models) if !models.is_empty() => {}
        Ok(_) => return Err((401, "kiro API key rejected (no models)".into())),
        Err(error) => return Err((502, error)),
    }
    let data = KiroData {
        auth_method: "api-key".into(),
        region,
        profile_arn: String::new(),
        client_id: String::new(),
        client_secret: String::new(),
    };
    let id = store_connection(state, "Kiro API key", key, "", 0, "", &data)?;
    Ok(json!({ "success": true, "id": id, "connectionId": id }))
}

async fn refresh_desktop(refresh_token: &str) -> Result<(String, String, i64), String> {
    let body = json!({ "refreshToken": refresh_token });
    let (status, value) = call_json(
        "POST",
        &url("desktop", "us-east-1", "/refreshToken"),
        &[],
        Some(&body),
    )
    .await?;
    let access = text(&value, "accessToken");
    if status >= 400 || access.is_empty() {
        return Err("kiro refresh token rejected".into());
    }
    Ok((
        access,
        text(&value, "refreshToken"),
        value
            .get("expiresIn")
            .and_then(Value::as_i64)
            .unwrap_or(3600),
    ))
}

async fn refresh_oidc(
    data: &KiroData,
    refresh_token: &str,
) -> Result<(String, String, i64), String> {
    let body = json!({
        "clientId": data.client_id,
        "clientSecret": data.client_secret,
        "refreshToken": refresh_token,
        "grantType": "refresh_token",
    });
    let (status, value) = call_json(
        "POST",
        &url("oidc", data.region(), "/token"),
        &[],
        Some(&body),
    )
    .await?;
    let access = text(&value, "accessToken");
    if status >= 400 || access.is_empty() {
        return Err("kiro token refresh rejected; reconnect Kiro".into());
    }
    Ok((
        access,
        text(&value, "refreshToken"),
        value
            .get("expiresIn")
            .and_then(Value::as_i64)
            .unwrap_or(3600),
    ))
}

/// Whether any active Kiro connection exists (catalog gate:
/// default-off until the operator connects).
#[must_use]
pub fn has_active(state: &AppState) -> bool {
    state.providers.lock().is_ok_and(|guard| {
        guard.as_ref().is_some_and(|store| {
            store
                .oauth_active_ids("kiro")
                .is_ok_and(|ids| !ids.is_empty())
        })
    })
}

/// Load one named Kiro connection (`/api/usage/{id}`), or
/// the first active when `id` is `None`. A named id that is
/// missing or belongs to another provider is an error, so
/// quota never silently reads a different account.
pub fn load_credentials_for(
    state: &AppState,
    id: Option<&str>,
) -> Result<OAuthCredentials, String> {
    let guard = state
        .providers
        .lock()
        .map_err(|_| "providers store unavailable".to_string())?;
    let store = guard
        .as_ref()
        .ok_or_else(|| "providers store unavailable".to_string())?;
    let owned;
    let id = if let Some(id) = id {
        id
    } else {
        let ids = store
            .oauth_active_ids("kiro")
            .map_err(|e| e.body.to_string())?;
        owned = ids
            .first()
            .ok_or_else(|| "no active Kiro connection; connect Kiro first".to_string())?
            .clone();
        &owned
    };
    let creds = store
        .oauth_credentials(id)
        .map_err(|e| e.body.to_string())?
        .ok_or_else(|| "Kiro connection missing".to_string())?;
    if creds.provider != "kiro" {
        return Err("connection is not a Kiro connection".into());
    }
    Ok(creds)
}

/// Refresh when expired/near-expiry or forced (401 retry);
/// persists rotated tokens. API-key connections never
/// refresh (the key itself is the credential).
pub async fn ensure_fresh(
    state: &AppState,
    creds: OAuthCredentials,
    force: bool,
) -> Result<OAuthCredentials, String> {
    let data = KiroData::parse(&creds.data);
    if data.auth_method == "api-key" || creds.refresh.is_empty() {
        return Ok(creds);
    }
    let due = creds.expires_at_ms > 0 && creds.expires_at_ms - now_ms() < 5 * 60 * 1000;
    if !force && !due {
        return Ok(creds);
    }
    let (access, refresh, expires_in) = if data.client_id.is_empty() {
        refresh_desktop(&creds.refresh).await?
    } else {
        refresh_oidc(&data, &creds.refresh).await?
    };
    let expires_at_ms = now_ms() + expires_in * 1000;
    if let Ok(mut guard) = state.providers.lock()
        && let Some(store) = guard.as_mut()
    {
        let _ = store.oauth_update_tokens(&creds.id, &access, &refresh, expires_at_ms, now_ms());
    }
    Ok(OAuthCredentials {
        access,
        refresh: if refresh.is_empty() {
            creds.refresh
        } else {
            refresh
        },
        expires_at_ms,
        ..creds
    })
}
