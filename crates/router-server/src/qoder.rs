//! Qoder device sign-in, ported from 9router-go
//! `internal/handlers/oauth/{device_start,device_poll_qoder}.go`.
//! Start is fully local (PKCE + nonce + machine id, account-
//! selection URL); the dashboard opens that URL and polls here.
//! Verifier/nonce stay server-side behind an opaque session id
//! (Kiro/MiniMax pattern), never in the dashboard. Inference
//! lane stays decision-pending; this is connect + identity only,
//! so check-in/quota rows can exist for a real account.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use serde_json::{Value, json};

use crate::state::AppState;

pub(crate) const PROVIDERS: [&str; 3] = ["qoder", "qoder-cn", "qoder-team"];
const EXPIRES_IN: i64 = 300;
const INTERVAL: i64 = 2;
/// Grant with no `expires_in` still gets a bounded lifetime
/// (Go `qoderDefaultTokenLifetimeSeconds`, 30 days).
const DEFAULT_TOKEN_LIFETIME_S: i64 = 30 * 24 * 60 * 60;

fn login_url(provider: &str) -> &'static str {
    if matches!(provider, "qoder-cn" | "qoder-team") {
        "https://qoder.com.cn/device/selectAccounts"
    } else {
        "https://qoder.com/device/selectAccounts"
    }
}

fn openapi_base(provider: &str) -> &'static str {
    if matches!(provider, "qoder-cn" | "qoder-team") {
        "https://openapi.qoder.com.cn"
    } else {
        "https://openapi.qoder.sh"
    }
}

struct Session {
    provider: String,
    nonce: String,
    verifier: String,
    expires_at_ms: i64,
}

fn sessions() -> &'static Mutex<BTreeMap<String, Session>> {
    static SESSIONS: OnceLock<Mutex<BTreeMap<String, Session>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn uuid() -> Option<String> {
    let hex = crate::oauth::random_string(32)?;
    // random_string is alnum; fold to hex-shaped uuid text.
    let bytes: Vec<u8> = hex
        .bytes()
        .map(|b| b"0123456789abcdef"[usize::from(b) % 16])
        .collect();
    let h = String::from_utf8(bytes).ok()?;
    Some(format!(
        "{}-{}-4{}-a{}-{}",
        &h[0..8],
        &h[8..12],
        &h[13..16],
        &h[17..20],
        &h[20..32]
    ))
}

/// Device start: mint PKCE/nonce/machine locally, hand back
/// the account-selection URL (Go `qoderStart`).
pub(crate) fn device_start(provider: &str) -> Result<Value, (u16, String)> {
    if !PROVIDERS.contains(&provider) {
        return Err((400, "unknown Qoder site".into()));
    }
    let verifier =
        crate::oauth::pkce_verifier().ok_or((500, "random source unavailable".to_string()))?;
    let challenge = crate::oauth::pkce_challenge(&verifier);
    let nonce = uuid().ok_or((500, "random source unavailable".to_string()))?;
    let machine_id = uuid().ok_or((500, "random source unavailable".to_string()))?;
    let session =
        crate::oauth::random_string(32).ok_or((500, "random source unavailable".to_string()))?;
    let login = login_url(provider);
    let complete = format!(
        "{login}?challenge={}&challenge_method=S256&machine_id={}&nonce={}",
        crate::oauth::encode(&challenge),
        crate::oauth::encode(&machine_id),
        crate::oauth::encode(&nonce),
    );
    let user_code = nonce[..8].to_ascii_uppercase();
    if let Ok(mut map) = sessions().lock() {
        let now = crate::now_ms();
        map.retain(|_, s| s.expires_at_ms > now);
        map.insert(
            session.clone(),
            Session {
                provider: provider.to_string(),
                nonce,
                verifier,
                expires_at_ms: now + EXPIRES_IN * 1000,
            },
        );
    }
    Ok(json!({"provider": provider, "device_code": session,
        "user_code": user_code, "verification_uri": login,
        "verification_uri_complete": complete,
        "expires_in": EXPIRES_IN, "interval": INTERVAL,
        "session": session}))
}

fn client() -> Result<wreq::Client, String> {
    wreq::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(wreq::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())
}

async fn get_json(url: &str, token: Option<&str>) -> Result<(u16, Value), String> {
    let mut req = client()?
        .get(url)
        .header("accept", "application/json")
        .header("user-agent", "Go-http-client/2.0");
    if let Some(token) = token {
        req = req.header("authorization", format!("Bearer {}", token.trim()));
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() > 1 << 20 {
        return Err("reply too large".into());
    }
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

fn text(v: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| {
            v.get(*k)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// Account id Qoder may publish as string or number.
fn id_text(v: &Value, keys: &[&str]) -> String {
    for key in keys {
        match v.get(*key) {
            Some(Value::String(s)) if !s.trim().is_empty() => return s.trim().to_string(),
            Some(Value::Number(n)) if n.as_f64().is_some_and(|f| f > 0.0) => {
                return format!("{:.0}", n.as_f64().unwrap_or_default());
            }
            _ => {}
        }
    }
    String::new()
}

fn org_identity(ui: &Value) -> (String, String) {
    let mut id = id_text(
        ui,
        &["organization_id", "organizationId", "orgId", "org_id"],
    );
    let mut name = text(
        ui,
        &[
            "organization_name",
            "organizationName",
            "orgName",
            "org_name",
        ],
    );
    if let Some(nested) = ui.get("organization") {
        if id.is_empty() {
            id = id_text(nested, &["id", "org_id", "orgId"]);
        }
        if name.is_empty() {
            name = text(nested, &["name", "org_name", "orgName"]);
        }
    }
    (id, name)
}

/// Stable per-account machine id (Go `QoderDeriveMachineID`):
/// sha256("qoder-machine\0" + uid) formatted as a UUID.
fn derive_machine_id(uid: &str) -> String {
    let mut seed = b"qoder-machine\0".to_vec();
    seed.extend_from_slice(uid.as_bytes());
    let h = router_core::sha256::hex_digest(&seed);
    format!(
        "{}-{}-5{}-a{}-{}",
        &h[0..8],
        &h[8..12],
        &h[13..16],
        &h[17..20],
        &h[20..32]
    )
}

/// Pending classification of a poll reply (Go `qoderPoll`):
/// HTTP 202/404, or a 200 body whose `errorCode` is
/// `NotFound`/`DeviceTokenNonceRequired`, means still
/// authorizing; any other `errorCode` is a real failure.
fn poll_outcome(status: u16, body: &Value) -> Result<(), String> {
    if status == 202 || status == 404 {
        return Err("authorization_pending".into());
    }
    if status != 200 {
        return Err(format!("poll_failed: HTTP {status}"));
    }
    let code = text(body, &["errorCode"]);
    if code.is_empty() {
        return Ok(());
    }
    if matches!(code.as_str(), "NotFound" | "DeviceTokenNonceRequired") {
        return Err("authorization_pending".into());
    }
    Err(format!("poll_failed: {code}"))
}

fn take_session(session_id: &str) -> Result<(String, String, String), (u16, String)> {
    let map = sessions()
        .lock()
        .map_err(|_| (500, "Qoder session store unavailable".to_string()))?;
    let found = map
        .get(session_id)
        .ok_or((400, "unknown or expired device session".to_string()))?;
    if found.expires_at_ms <= crate::now_ms() {
        return Err((400, "device session expired; start again".into()));
    }
    Ok((
        found.provider.clone(),
        found.nonce.clone(),
        found.verifier.clone(),
    ))
}

/// Device poll: pending until the account-selection page
/// approves, then store the sealed connection.
pub(crate) async fn device_poll(
    state: &AppState,
    session_id: &str,
) -> Result<Value, (u16, String)> {
    let (provider, nonce, verifier) = take_session(session_id)?;
    let openapi = openapi_base(&provider);
    let url = format!(
        "{openapi}/api/v1/deviceToken/poll?nonce={}&verifier={}&challenge_method=S256",
        crate::oauth::encode(&nonce),
        crate::oauth::encode(&verifier),
    );
    let (status, body) = get_json(&url, None)
        .await
        .map_err(|e| (502, format!("poll_failed: {e}")))?;
    if let Err(msg) = poll_outcome(status, &body) {
        if msg == "authorization_pending" {
            return Ok(json!({"status": "pending", "provider": provider}));
        }
        return Ok(json!({"status": "error", "provider": provider, "error": msg}));
    }
    let access = text(&body, &["token", "access_token", "accessToken"]);
    if access.is_empty() {
        return Ok(json!({"status": "error", "provider": provider,
            "error": "poll_failed: no token"}));
    }
    let refresh = text(&body, &["refresh_token", "refreshToken"]);
    let mut uid = id_text(&body, &["user_id", "id"]);
    let mut name = String::new();
    let mut email = String::new();
    let (mut org_id, mut org_name) = (String::new(), String::new());
    if let Ok((_, ui)) = get_json(&format!("{openapi}/api/v1/userinfo"), Some(&access)).await {
        name = text(&ui, &["name", "username"]);
        email = text(&ui, &["email"]);
        (org_id, org_name) = org_identity(&ui);
        if uid.is_empty() {
            uid = id_text(&ui, &["id", "userId", "user_id"]);
        }
    }
    if uid.is_empty() {
        // COSY signing is bound to the user id; storing a
        // credential without one only yields 403 later.
        return Ok(json!({"status": "error", "provider": provider,
            "error": "MISSING_UID: the Qoder connection has no user id; \
                      reconnect the Qoder account"}));
    }
    if email.is_empty() {
        email = format!("qoder-user-{uid}");
    }
    // Teams rows carry the org label so they never render as
    // the operator's personal qoder-cn account (idempotent).
    if provider == "qoder-team" {
        let label = if org_name.is_empty() {
            org_id.clone()
        } else {
            org_name.clone()
        };
        if !label.is_empty() {
            let suffix = format!(" ({label})");
            if !email.ends_with(&suffix) {
                email.push_str(&suffix);
            }
            if !name.is_empty() {
                let name_suffix = format!(" · {label}");
                if !name.ends_with(&name_suffix) {
                    name.push_str(&name_suffix);
                }
            }
        }
    }
    let expires_in = body["expires_in"]
        .as_i64()
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_TOKEN_LIFETIME_S);
    let (id, name, email) = store_connection(
        state,
        &provider,
        &access,
        &refresh,
        Identity {
            name,
            email,
            uid,
            org_id,
            org_name,
        },
        expires_in,
    )?;
    if let Ok(mut map) = sessions().lock() {
        map.remove(session_id);
    }
    Ok(json!({"status": "authorized", "provider": provider,
        "connectionId": id, "name": name, "email": email}))
}

struct Identity {
    name: String,
    email: String,
    uid: String,
    org_id: String,
    org_name: String,
}

fn store_connection(
    state: &AppState,
    provider: &str,
    access: &str,
    refresh: &str,
    identity: Identity,
    expires_in: i64,
) -> Result<(String, String, String), (u16, String)> {
    let Identity {
        mut name,
        email,
        uid,
        org_id,
        org_name,
    } = identity;
    if name.is_empty() {
        name.clone_from(&email);
    }
    let machine_id = derive_machine_id(&uid);
    let data = json!({
        "authMethod": "device", "userId": uid, "machineId": machine_id,
        "organizationId": org_id, "orgId": org_id, "orgName": org_name,
        "providerSpecificData": {
            "authMethod": "device", "userId": uid, "machineId": machine_id,
            "organizationId": org_id, "orgId": org_id, "orgName": org_name,
        },
    })
    .to_string();
    let id = {
        let mut guard = state
            .providers
            .lock()
            .map_err(|_| (500, "providers store unavailable".to_string()))?;
        let store = guard
            .as_mut()
            .ok_or((500, "providers store unavailable".to_string()))?;
        store
            .import_oauth(
                &crate::providers::oauth::OAuthImport {
                    id_prefix: &format!("{provider}-"),
                    provider,
                    auth_type: "oauth",
                    name: &name,
                    access,
                    refresh,
                    email: &email,
                    machine_id: &machine_id,
                    expires_at_ms: crate::now_ms() + expires_in * 1000,
                    data: &data,
                },
                crate::now_ms(),
            )
            .map_err(|e| (e.status, e.body.to_string()))?
    };
    Ok((id, name, email))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_is_local_with_login_url_per_site() {
        for (provider, host) in [
            ("qoder", "https://qoder.com/device/selectAccounts"),
            ("qoder-cn", "https://qoder.com.cn/device/selectAccounts"),
            ("qoder-team", "https://qoder.com.cn/device/selectAccounts"),
        ] {
            let view = device_start(provider).expect("start");
            assert_eq!(view["verification_uri"], host);
            let complete = view["verification_uri_complete"]
                .as_str()
                .unwrap_or_default();
            assert!(complete.starts_with(host), "{complete}");
            assert!(complete.contains("challenge_method=S256"), "{complete}");
            assert!(complete.contains("nonce="), "{complete}");
            assert!(complete.contains("machine_id="), "{complete}");
            // Verifier never reaches the dashboard.
            assert!(view.get("verifier").is_none());
            assert_eq!(view["interval"], INTERVAL);
            assert_eq!(view["user_code"].as_str().map(str::len), Some(8));
        }
        assert!(device_start("nope").is_err());
    }

    #[test]
    fn poll_pending_classification() {
        assert_eq!(
            poll_outcome(202, &Value::Null).unwrap_err(),
            "authorization_pending"
        );
        assert_eq!(
            poll_outcome(404, &Value::Null).unwrap_err(),
            "authorization_pending"
        );
        for code in ["NotFound", "DeviceTokenNonceRequired"] {
            assert_eq!(
                poll_outcome(200, &json!({"errorCode": code})).unwrap_err(),
                "authorization_pending"
            );
        }
        assert_eq!(
            poll_outcome(200, &json!({"errorCode": "SomethingElse"})).unwrap_err(),
            "poll_failed: SomethingElse"
        );
        assert!(poll_outcome(200, &json!({"token": "t"})).is_ok());
        assert_eq!(
            poll_outcome(500, &Value::Null).unwrap_err(),
            "poll_failed: HTTP 500"
        );
    }

    #[test]
    fn machine_id_stable_uuid_shaped() {
        let a = derive_machine_id("user-1");
        assert_eq!(a, derive_machine_id("user-1"));
        assert_ne!(a, derive_machine_id("user-2"));
        assert_eq!(a.len(), 36);
        assert_eq!(&a[14..15], "5");
        assert_eq!(&a[19..20], "a");
    }

    #[test]
    fn org_identity_shapes() {
        assert_eq!(
            org_identity(&json!({"organization_id": 7, "organization_name": "Acme"})),
            ("7".to_string(), "Acme".to_string())
        );
        assert_eq!(
            org_identity(&json!({"organization": {"id": "o1", "name": "Beta"}})),
            ("o1".to_string(), "Beta".to_string())
        );
        assert_eq!(org_identity(&json!({})), (String::new(), String::new()));
    }
}
