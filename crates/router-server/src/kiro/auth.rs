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

fn store_connection(
    state: &AppState,
    name: &str,
    access: &str,
    refresh: &str,
    expires_in: i64,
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
                email: "",
                machine_id: "",
                expires_at_ms,
                data: &data_json,
            },
            now_ms(),
        )
        .map_err(|error| (error.status, error.body.to_string()))
}

async fn resolve_profile(access: &str, region: &str, seed: &str) -> String {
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
    let data = KiroData {
        auth_method: session.auth_method.clone(),
        region: session.region.clone(),
        profile_arn,
        client_id: session.client_id.clone(),
        client_secret: session.client_secret.clone(),
    };
    let id = store_connection(state, "Kiro", &access, &refresh, expires_in, &data)?;
    if let Ok(mut map) = sessions().lock() {
        map.remove(session_id);
    }
    Ok(json!({
        "status": "authorized",
        "connectionId": id,
        "name": "Kiro",
    }))
}

/// Social authorize URL (Google/GitHub PKCE). The verifier
/// rides back to the dashboard per the existing UI
/// contract; exchange validates it upstream.
///
/// # Errors
/// Unknown social provider.
pub fn social_authorize(provider: &str) -> Result<Value, (u16, String)> {
    let login_option = match provider {
        "google" => "google",
        "github" => "github",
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
    // Portal flow (OmniRoute/cockpit parity): the old
    // desktop `kiro://` custom-scheme redirect has no
    // handler on mobile Chrome, so login stuck after
    // Google with the code never surfacing (Harry device
    // 2026-12-29). The portal returns to an allowlisted
    // localhost origin; the browser lands on
    // localhost:3128/oauth/callback?code=…&state=… where
    // the full URL stays visible/copyable for paste-back
    // even when nothing listens there. Verifier stays
    // server-side keyed by state.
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
    let auth_url = format!(
        "https://app.kiro.dev/signin?state={state}&code_challenge={challenge}\
         &code_challenge_method=S256&redirect_uri={}\
         &redirect_from=KiroIDE&login_option={login_option}",
        url_encode(SOCIAL_PORTAL_REDIRECT),
    );
    Ok(json!({
        "authUrl": auth_url,
        "url": auth_url,
        "state": state,
        "codeVerifier": verifier,
        "redirectUri": SOCIAL_PORTAL_REDIRECT,
        "callbackHint": "After sign-in the browser goes to \
            localhost:3128/oauth/callback — copy that full URL \
            (even if the page fails to load) and paste it back here.",
    }))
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
        return Err((502, "kiro social exchange failed".into()));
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
    let data = KiroData {
        auth_method: provider.to_string(),
        region: "us-east-1".into(),
        profile_arn,
        client_id: String::new(),
        client_secret: String::new(),
    };
    let id = store_connection(state, "Kiro", &access, &refresh, expires_in, &data)?;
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
    let data = KiroData {
        auth_method: "import".into(),
        region,
        profile_arn,
        client_id: String::new(),
        client_secret: String::new(),
    };
    let kept_refresh = if refresh.is_empty() { token } else { &refresh };
    let id = store_connection(state, "Kiro", &access, kept_refresh, expires_in, &data)?;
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
    let id = store_connection(state, "Kiro API key", key, "", 0, &data)?;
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

pub fn load_credentials(state: &AppState) -> Result<OAuthCredentials, String> {
    let guard = state
        .providers
        .lock()
        .map_err(|_| "providers store unavailable".to_string())?;
    let store = guard
        .as_ref()
        .ok_or_else(|| "providers store unavailable".to_string())?;
    let ids = store
        .oauth_active_ids("kiro")
        .map_err(|e| e.body.to_string())?;
    let id = ids
        .first()
        .ok_or_else(|| "no active Kiro connection; connect Kiro first".to_string())?;
    store
        .oauth_credentials(id)
        .map_err(|e| e.body.to_string())?
        .ok_or_else(|| "Kiro connection missing".to_string())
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
