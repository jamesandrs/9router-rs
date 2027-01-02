//! Device sign-in, token refresh, catalogue sync and
//! quota reads for the three buddy lanes.
//!
//! Device flow (all three, plugin-auth shape):
//! `POST {base}/v2/plugin/auth/state?platform=…` →
//! `{code:0,data:{state,authUrl}}`, then poll
//! `GET {base}/v2/plugin/auth/token?state=…` every 5s —
//! code 11217 while pending, code 0 + `data.accessToken`
//! when done. The state stays server-side behind an
//! opaque session id (Qoder/MiniMax pattern).
//!
//! Refresh: `POST {base}/v2/plugin/auth/token/refresh`
//! with the refresh token in the `X-Refresh-Token`
//! header and a `{}` body; envelope `{code,data}`.
//! `CodeBuddy` headers follow the JS
//! `tokenRefresh/providers.js` shape (the Go generic
//! form refresh for codebuddy-* is not ported);
//! `WorkBuddy` follows Go `proxy/oauth/workbuddy.go`.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use serde_json::{Value, json};

use super::{Spec, base_url, client_timeout, code_of, spec, static_models, text};
use crate::providers::oauth::OAuthCredentials;
use crate::state::AppState;

const INTERVAL: i64 = 5;
const SESSION_TTL_MS: i64 = 10 * 60 * 1000;
/// `WorkBuddy` grant with no `expiresIn` (Go
/// `workbuddyDefaultExpiresIn`, 360 days).
const WORKBUDDY_DEFAULT_EXPIRES_IN: i64 = 31_104_000;

struct Session {
    provider: String,
    state: String,
    expires_at_ms: i64,
    /// A poll is in flight for this session: concurrent
    /// polls answer pending instead of dialing/storing
    /// a duplicate connection.
    claimed: bool,
}

/// RAII device-poll claim: dropping the guard —
/// early return, error leg, panic, or the poll future
/// being cancelled mid-dial — releases the session for
/// the next poll instead of wedging it `claimed` until
/// expiry. [`SessionClaim::consume`] is the authorized
/// leg: the session is removed, not released.
struct SessionClaim {
    session_id: String,
    armed: bool,
}

impl SessionClaim {
    /// Authorized: consume the session outright.
    fn consume(mut self) {
        self.armed = false;
        if let Ok(mut map) = sessions().lock() {
            map.remove(&self.session_id);
        }
    }
}

impl Drop for SessionClaim {
    fn drop(&mut self) {
        if self.armed
            && let Ok(mut map) = sessions().lock()
            && let Some(found) = map.get_mut(&self.session_id)
        {
            found.claimed = false;
        }
    }
}

/// Atomically claim one device session for polling.
/// Returns `(provider, plugin_state, claim_guard)` for
/// the single winner; `None` when unknown/expired/
/// already claimed. The guard must live for the whole
/// poll: its drop is the release on every non-
/// authorized exit, cancellation included.
fn claim_session(session_id: &str) -> Option<(String, String, SessionClaim)> {
    let mut map = sessions().lock().ok()?;
    let found = map.get_mut(session_id)?;
    if found.expires_at_ms <= crate::now_ms() || found.claimed {
        return None;
    }
    found.claimed = true;
    Some((
        found.provider.clone(),
        found.state.clone(),
        SessionClaim {
            session_id: session_id.to_string(),
            armed: true,
        },
    ))
}

#[cfg(test)]
fn insert_session_for_test(id: &str, provider: &str, state: &str) {
    if let Ok(mut map) = sessions().lock() {
        map.insert(
            id.to_string(),
            Session {
                provider: provider.to_string(),
                state: state.to_string(),
                expires_at_ms: crate::now_ms() + SESSION_TTL_MS,
                claimed: false,
            },
        );
    }
}

fn sessions() -> &'static Mutex<BTreeMap<String, Session>> {
    static SESSIONS: OnceLock<Mutex<BTreeMap<String, Session>>> = OnceLock::new();
    SESSIONS.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Plugin-auth headers for one lane/leg. `WorkBuddy`
/// carries its client identity on every route; `CodeBuddy`
/// device legs carry the no-auth/no-user markers, poll
/// adds the enterprise/department markers (Go
/// `codebuddyStart`/`codebuddyPoll`).
pub(crate) fn auth_headers(spec: &Spec, poll: bool) -> Vec<(String, String)> {
    let mut headers = vec![
        ("user-agent".into(), spec.auth_ua.into()),
        ("x-requested-with".into(), "XMLHttpRequest".into()),
        ("x-domain".into(), spec.domain.into()),
        ("x-product".into(), "SaaS".into()),
        ("accept".into(), "application/json".into()),
    ];
    if spec.provider == "workbuddy" {
        headers.push(("x-ide-type".into(), "WorkBuddy".into()));
        headers.push(("x-ide-name".into(), "WorkBuddy".into()));
        headers.push(("x-ide-version".into(), "5.5.6".into()));
    } else {
        headers.push(("x-no-authorization".into(), "true".into()));
        headers.push(("x-no-user-id".into(), "true".into()));
        if poll {
            headers.push(("x-no-enterprise-id".into(), "true".into()));
            headers.push(("x-no-department-info".into(), "true".into()));
        }
    }
    headers
}

/// Parse a device-start envelope into `(state, authUrl)`.
pub(crate) fn parse_start(spec: &Spec, body: &Value) -> Result<(String, String), String> {
    let inner = &body["data"];
    let state = text(inner, &["state"]);
    let auth_url = text(inner, &["authUrl", "url"]);
    if code_of(body) != 0 || state.is_empty() || !valid_auth_url(&auth_url) {
        let msg = text(body, &["msg", "message", "error"]);
        return Err(format!(
            "{} state error{}",
            spec.name,
            if msg.is_empty() {
                String::new()
            } else {
                format!(": {msg}")
            }
        ));
    }
    Ok((state, auth_url))
}

/// The auth URL is handed to the dashboard to open:
/// only an absolute `https://` URL with a host is
/// accepted — never `javascript:`/`data:`/relative or
/// plain-http downgrade spellings from a hostile or
/// broken upstream envelope.
fn valid_auth_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty() && !host.contains(char::is_whitespace) && !url.contains(char::is_whitespace)
}

pub(crate) enum Poll {
    Pending,
    Tokens {
        access: String,
        refresh: String,
        expires_in: i64,
    },
    Error(String),
}

/// Parse one device-poll envelope: 11217 pending, code 0
/// with an access token authorized, anything else named.
pub(crate) fn parse_poll(spec: &Spec, body: &Value) -> Poll {
    let inner = &body["data"];
    let access = text(inner, &["accessToken"]);
    if code_of(body) == 0 && !access.is_empty() {
        let expires_in = inner["expiresIn"].as_i64().filter(|n| *n > 0).unwrap_or(
            if spec.provider == "workbuddy" {
                WORKBUDDY_DEFAULT_EXPIRES_IN
            } else {
                0
            },
        );
        return Poll::Tokens {
            access,
            refresh: text(inner, &["refreshToken"]),
            expires_in,
        };
    }
    if code_of(body) == 11217 {
        return Poll::Pending;
    }
    let msg = text(body, &["msg", "message", "error"]);
    Poll::Error(if msg.is_empty() {
        format!(
            "{} authorization failed (code {})",
            spec.name,
            code_of(body)
        )
    } else {
        msg
    })
}

/// Stream-capped JSON read (shared with check-in):
/// chunk-by-chunk under a parameterized cap, aborted
/// over cap (`bounded_json` = the 1 `MiB` default).
pub(crate) use crate::checkin::{bounded_json, bounded_json_capped};

/// `WorkBuddy` `/v3/config` stream cap: the per-account
/// catalogue legitimately exceeds the 1 `MiB` default,
/// but is still read chunk-by-chunk and aborted over
/// this cap — never buffered whole before a size check.
const WORKBUDDY_CONFIG_CAP_BYTES: usize = 4 << 20;
#[cfg(test)]
use crate::checkin::capped_push;

/// Device start: mint the plugin-auth state upstream,
/// hand back the auth URL + opaque session.
pub(crate) async fn device_start(provider: &str) -> Result<Value, (u16, String)> {
    let spec = spec(provider).ok_or((400, "unknown buddy provider".to_string()))?;
    let url = format!(
        "{}/v2/plugin/auth/state?platform={}",
        base_url(&spec),
        spec.platform
    );
    let body = if spec.provider == "workbuddy" {
        json!({"platform": spec.platform})
    } else {
        json!({})
    };
    let mut req = client_timeout(20)
        .map_err(|e| (502, e))?
        .post(&url)
        .header("content-type", "application/json")
        .body(body.to_string());
    for (k, v) in auth_headers(&spec, false) {
        req = req.header(k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| (502, format!("{} state request failed: {e}", spec.name)))?;
    let (status, data) = bounded_json(resp)
        .await
        .map_err(|e| (502, format!("{} state request failed: {e}", spec.name)))?;
    if status != 200 {
        return Err((
            502,
            format!("{} state request failed: status {status}", spec.name),
        ));
    }
    let (state, auth_url) = parse_start(&spec, &data).map_err(|e| (502, e))?;
    let session =
        crate::oauth::random_string(32).ok_or((500, "random source unavailable".to_string()))?;
    if let Ok(mut map) = sessions().lock() {
        let now = crate::now_ms();
        map.retain(|_, s| s.expires_at_ms > now);
        map.insert(
            session.clone(),
            Session {
                provider: provider.to_string(),
                state,
                expires_at_ms: now + SESSION_TTL_MS,
                claimed: false,
            },
        );
    }
    Ok(json!({"provider": provider, "device_code": session,
        "user_code": "", "verification_uri": auth_url,
        "verification_uri_complete": auth_url,
        "expires_in": SESSION_TTL_MS / 1000, "interval": INTERVAL,
        "session": session}))
}

/// Device poll: pending until the auth page approves,
/// then store the sealed connection.
pub(crate) async fn device_poll(
    state: &AppState,
    session_id: &str,
) -> Result<Value, (u16, String)> {
    // Atomic claim: exactly one concurrent poll dials
    // upstream and stores the connection; the rest
    // answer pending (or unknown/expired when no live
    // session exists at all). The RAII guard releases
    // the claim on every early return / error /
    // cancellation below; only authorized consumes it.
    let Some((provider, plugin_state, claim)) = claim_session(session_id) else {
        let live = sessions().lock().is_ok_and(|map| {
            map.get(session_id)
                .is_some_and(|found| found.expires_at_ms > crate::now_ms())
        });
        if live {
            return Ok(json!({"status": "pending"}));
        }
        return Err((400, "unknown or expired device session".to_string()));
    };
    let spec = spec(&provider).ok_or((400, "unknown buddy provider".to_string()))?;
    let url = format!(
        "{}/v2/plugin/auth/token?state={}",
        base_url(&spec),
        crate::oauth::encode(&plugin_state)
    );
    let mut req = client_timeout(20).map_err(|e| (502, e))?.get(&url);
    for (k, v) in auth_headers(&spec, true) {
        req = req.header(k, v);
    }
    let outcome = async {
        let resp = req
            .send()
            .await
            .map_err(|e| (502, format!("poll_failed: {e}")))?;
        let (status, data) = bounded_json(resp)
            .await
            .map_err(|e| (502, format!("poll_failed: {e}")))?;
        if status != 200 {
            return Ok(json!({"status": "error", "provider": provider,
                "error": "request_failed"}));
        }
        match parse_poll(&spec, &data) {
            Poll::Pending => Ok(json!({"status": "pending", "provider": provider})),
            Poll::Error(message) => {
                Ok(json!({"status": "error", "provider": provider, "error": message}))
            }
            Poll::Tokens {
                access,
                refresh,
                expires_in,
            } => {
                let id = store_connection(state, &spec, &access, &refresh, expires_in)?;
                Ok(json!({"status": "authorized", "provider": provider,
                    "connectionId": id, "name": spec.name, "email": ""}))
            }
        }
    }
    .await;
    // Authorized consumes the session; every other
    // outcome drops the guard, releasing the claim so
    // the next poll can dial again.
    if outcome
        .as_ref()
        .is_ok_and(|value| value["status"] == "authorized")
    {
        claim.consume();
    } else {
        drop(claim);
    }
    outcome
}

fn store_connection(
    state: &AppState,
    spec: &Spec,
    access: &str,
    refresh: &str,
    expires_in: i64,
) -> Result<String, (u16, String)> {
    let data = json!({
        "authMethod": "device",
        "providerSpecificData": {"authMethod": "device"},
    })
    .to_string();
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
                id_prefix: &format!("{}-", spec.provider),
                provider: spec.provider,
                auth_type: "oauth",
                name: spec.name,
                access,
                refresh,
                email: "",
                machine_id: "",
                expires_at_ms: if expires_in > 0 {
                    crate::now_ms() + expires_in * 1000
                } else {
                    0
                },
                data: &data,
            },
            crate::now_ms(),
        )
        .map_err(|e| (e.status, e.body.to_string()))
}

// ---------- refresh ----------

/// Refresh headers (JS `refreshCodebuddyToken` /
/// `refreshCodebuddyIntlToken`; Go `WorkBuddy` refresher).
/// The refresh token rides `X-Refresh-Token`, never a
/// form body.
pub(crate) fn refresh_headers(spec: &Spec, refresh: &str) -> Vec<(String, String)> {
    let mut headers = vec![
        ("content-type".into(), "application/json".into()),
        ("accept".into(), "application/json".into()),
        ("user-agent".into(), spec.auth_ua.into()),
        ("x-requested-with".into(), "XMLHttpRequest".into()),
        ("x-domain".into(), spec.domain.into()),
        ("x-refresh-token".into(), refresh.into()),
        ("x-product".into(), "SaaS".into()),
    ];
    if spec.provider == "workbuddy" {
        headers.push(("x-ide-type".into(), "WorkBuddy".into()));
        headers.push(("x-ide-name".into(), "WorkBuddy".into()));
        headers.push(("x-ide-version".into(), "5.5.6".into()));
    } else {
        headers.push(("x-auth-refresh-source".into(), "plugin".into()));
    }
    headers
}

/// Parse a refresh envelope; a missing rotated refresh
/// token keeps the stored one.
pub(crate) fn parse_refresh(
    spec: &Spec,
    body: &Value,
    old_refresh: &str,
) -> Result<(String, String, i64), String> {
    let inner = &body["data"];
    let access = text(inner, &["accessToken"]);
    if code_of(body) != 0 || access.is_empty() {
        return Err(format!(
            "{} refresh returned no token (code {})",
            spec.name,
            code_of(body)
        ));
    }
    let refresh = text(inner, &["refreshToken"]);
    let expires_in =
        inner["expiresIn"]
            .as_i64()
            .filter(|n| *n > 0)
            .unwrap_or(if spec.provider == "workbuddy" {
                365 * 24 * 60 * 60
            } else {
                0
            });
    Ok((
        access,
        if refresh.is_empty() {
            old_refresh.to_string()
        } else {
            refresh
        },
        expires_in,
    ))
}

/// Refresh one connection and persist the rotation.
/// Returns the fresh access token.
pub(crate) async fn refresh(state: &AppState, creds: &OAuthCredentials) -> Result<String, String> {
    let spec = spec(&creds.provider).ok_or("unknown buddy provider")?;
    if creds.refresh.trim().is_empty() {
        return Err(format!("{} refresh has no refresh token", spec.name));
    }
    let url = format!("{}/v2/plugin/auth/token/refresh", base_url(&spec));
    let mut req = client_timeout(20)?.post(&url).body("{}");
    for (k, v) in refresh_headers(&spec, creds.refresh.trim()) {
        req = req.header(k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("{} refresh failed: {e}", spec.name))?;
    let (status, data) = bounded_json(resp).await?;
    if status != 200 {
        return Err(format!("{} refresh failed: status {status}", spec.name));
    }
    let (access, refresh, expires_in) = parse_refresh(&spec, &data, creds.refresh.trim())?;
    let expires_at_ms = if expires_in > 0 {
        crate::now_ms() + expires_in * 1000
    } else {
        0
    };
    let mut guard = state
        .providers
        .lock()
        .map_err(|_| "providers store unavailable".to_string())?;
    let store = guard
        .as_mut()
        .ok_or_else(|| "providers store unavailable".to_string())?;
    store
        .oauth_update_tokens(&creds.id, &access, &refresh, expires_at_ms, crate::now_ms())
        .map_err(|e| e.body.to_string())?;
    Ok(access)
}

/// Access token for one account, refreshing first when
/// expiry is near/past (best-effort: a failed refresh
/// still tries the stored token, `MiniMax` shape).
pub(crate) async fn fresh_token(state: &AppState, creds: &OAuthCredentials) -> String {
    if creds.auth_type == "oauth"
        && !creds.refresh.trim().is_empty()
        && creds.expires_at_ms > 0
        && creds.expires_at_ms - crate::now_ms() < 600_000
        && let Ok(new) = refresh(state, creds).await
    {
        return new;
    }
    creds.access.trim().to_string()
}

// ---------- catalogue ----------

const MEDIA_ONLY_TAGS: [&str; 4] = [
    "text-to-image",
    "image-to-image",
    "text-to-video",
    "image-to-video",
];

/// `WorkBuddy` `/v3/config` catalogue (Go
/// `parseWorkbuddyCatalog`): `data.models` as an array
/// or an id-keyed object; rows whose tags are all
/// media-only drop out.
pub(crate) fn parse_workbuddy_catalog(body: &Value) -> Vec<crate::ModelDef> {
    let payload = if body["data"]["models"].is_null() {
        &body["models"]
    } else {
        &body["data"]["models"]
    };
    let rows: Vec<Value> = match payload {
        Value::Array(list) => list.clone(),
        Value::Object(map) => map
            .iter()
            .map(|(id, row)| {
                let mut row = row.clone();
                if row.get("id").is_none()
                    && let Some(obj) = row.as_object_mut()
                {
                    obj.insert("id".into(), json!(id));
                }
                row
            })
            .collect(),
        _ => Vec::new(),
    };
    rows.iter()
        .filter(|row| {
            let tags = row["tags"].as_array();
            !tags.is_some_and(|tags| {
                !tags.is_empty()
                    && tags
                        .iter()
                        .all(|t| t.as_str().is_some_and(|t| MEDIA_ONLY_TAGS.contains(&t)))
            })
        })
        .filter_map(|row| {
            let id = text(row, &["id", "model"]);
            if id.is_empty() {
                return None;
            }
            let name = text(row, &["name", "displayName"]);
            Some(crate::ModelDef {
                id: format!("wb/{id}"),
                name: if name.is_empty() { id } else { name },
                source: "workbuddy".into(),
                reasoning: true,
                input: vec!["text".into()],
                supports_tools: Some(true),
                paid: true,
                ..Default::default()
            })
        })
        .collect()
}

async fn fetch_workbuddy_models(
    state: &AppState,
    creds: &OAuthCredentials,
) -> Result<Vec<crate::ModelDef>, String> {
    let spec = spec("workbuddy").ok_or("unknown buddy provider")?;
    let token = fresh_token(state, creds).await;
    if token.is_empty() {
        return Err("no WorkBuddy credential on this connection".into());
    }
    let url = format!("{}/v3/config", base_url(&spec));
    let mut req = client_timeout(15)?
        .get(&url)
        .header("authorization", format!("Bearer {token}"));
    for (k, v) in auth_headers(&spec, false) {
        req = req.header(k, v);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    // Bounded stream read at the config cap: an
    // over-cap reply aborts mid-stream instead of
    // buffering unbounded then checking the length.
    let (status, body) = bounded_json_capped(resp, WORKBUDDY_CONFIG_CAP_BYTES)
        .await
        .map_err(|e| {
            if e == "reply too large" {
                "WorkBuddy config reply too large".to_string()
            } else {
                e
            }
        })?;
    if status != 200 {
        return Err(format!("WorkBuddy config returned HTTP {status}"));
    }
    if body.is_null() {
        return Err("WorkBuddy config was not JSON".into());
    }
    let models = parse_workbuddy_catalog(&body);
    if models.is_empty() {
        return Err("WorkBuddy config carried no chat models".into());
    }
    Ok(models)
}

/// Per-account catalogue sync for one lane: `CodeBuddy`
/// serves its static registry list (no listing route
/// exists), `WorkBuddy` fetches the account's live
/// `/v3/config`. Union lane aggregates (Qoder pattern).
pub(crate) async fn fetch_models_all(
    state: &AppState,
    provider: &str,
) -> Vec<(String, Result<Vec<crate::ModelDef>, String>)> {
    let mut out = Vec::new();
    for creds in crate::checkin::active_accounts(state, &[provider]) {
        let result = if provider == "workbuddy" {
            fetch_workbuddy_models(state, &creds).await
        } else {
            Ok(static_models(provider))
        };
        out.push((creds.id.clone(), result));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_start_poll_parse() {
        for provider in super::super::PROVIDERS {
            let spec = spec(provider).expect("spec");
            let (state, url) = parse_start(
                &spec,
                &json!({"code":0,"data":{"state":"st-1","authUrl":"https://auth.example/x"}}),
            )
            .expect("start");
            assert_eq!(state, "st-1");
            assert_eq!(url, "https://auth.example/x");
            assert!(parse_start(&spec, &json!({"code":9,"msg":"nope"})).is_err());
            for bad in [
                "javascript:alert(1)",
                "http://auth.example/x",
                "https://",
                "//auth.example/x",
                "data:text/html,x",
            ] {
                assert!(
                    parse_start(
                        &spec,
                        &json!({"code":0,"data":{"state":"st-1","authUrl":bad}})
                    )
                    .is_err(),
                    "authUrl {bad} must be rejected"
                );
            }
            assert!(matches!(
                parse_poll(&spec, &json!({"code":11217,"data":null})),
                Poll::Pending
            ));
            match parse_poll(
                &spec,
                &json!({"code":0,"data":{"accessToken":"at","refreshToken":"rt"}}),
            ) {
                Poll::Tokens {
                    access,
                    refresh,
                    expires_in,
                } => {
                    assert_eq!(access, "at");
                    assert_eq!(refresh, "rt");
                    if provider == "workbuddy" {
                        assert_eq!(expires_in, WORKBUDDY_DEFAULT_EXPIRES_IN);
                    } else {
                        assert_eq!(expires_in, 0);
                    }
                }
                _ => panic!("tokens expected"),
            }
            assert!(matches!(
                parse_poll(&spec, &json!({"code":5,"msg":"denied"})),
                Poll::Error(m) if m == "denied"
            ));
        }
    }

    #[test]
    fn device_poll_claim_is_atomic_and_releasable() {
        let id = format!("claim-test-{}-{}", std::process::id(), crate::now_ms());
        insert_session_for_test(&id, "workbuddy", "st-claim");
        let (_, _, guard) = claim_session(&id).expect("first poll claims");
        assert!(
            claim_session(&id).is_none(),
            "concurrent poll cannot also claim"
        );
        // RAII: dropping the guard (early return, error
        // leg, cancellation) releases the claim.
        drop(guard);
        let (_, _, guard) = claim_session(&id).expect("released claim polls again");
        guard.consume();
        assert!(
            claim_session(&id).is_none(),
            "consumed session never claims"
        );
    }

    #[tokio::test]
    async fn device_claim_guard_releases_on_cancel() {
        // Poll future cancelled mid-dial (client gone):
        // the guard drop must free the session for the
        // next poll instead of wedging it claimed until
        // expiry.
        let id = format!("claim-cancel-{}-{}", std::process::id(), crate::now_ms());
        insert_session_for_test(&id, "workbuddy", "st-cancel");
        let task_id = id.clone();
        let task = tokio::spawn(async move {
            let (_, _, _guard) = claim_session(&task_id).expect("poll claims");
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(claim_session(&id).is_none(), "in-flight poll holds claim");
        task.abort();
        let _ = task.await;
        let (_, _, guard) = claim_session(&id).expect("cancel released the claim");
        guard.consume();
    }

    #[test]
    fn bounded_json_cap_rejects_before_buffering() {
        let mut buf = Vec::new();
        capped_push(&mut buf, b"1234", 8).expect("under cap");
        assert!(capped_push(&mut buf, b"56789", 8).is_err(), "over cap");
        assert_eq!(buf, b"1234", "over-cap chunk never buffered");
        // `/v3/config` cap is parameterized above the
        // 1 MiB default: exactly-at-cap streams pass,
        // one byte over rejects whole.
        assert_eq!(WORKBUDDY_CONFIG_CAP_BYTES, 4 << 20);
        let mut buf = vec![b'x'; WORKBUDDY_CONFIG_CAP_BYTES - 1];
        capped_push(&mut buf, b"y", WORKBUDDY_CONFIG_CAP_BYTES).expect("at cap");
        assert_eq!(buf.len(), WORKBUDDY_CONFIG_CAP_BYTES);
        assert!(
            capped_push(&mut buf, b"z", WORKBUDDY_CONFIG_CAP_BYTES).is_err(),
            "over config cap"
        );
        assert_eq!(buf.len(), WORKBUDDY_CONFIG_CAP_BYTES);
    }

    #[test]
    fn refresh_parse_and_headers() {
        let cn = spec("codebuddy-cn").expect("cn");
        let (access, refresh, expires) = parse_refresh(
            &cn,
            &json!({"code":0,"data":{"accessToken":"a2","expiresIn":7200}}),
            "old-rt",
        )
        .expect("refresh");
        assert_eq!(access, "a2");
        assert_eq!(refresh, "old-rt", "stored refresh kept when not rotated");
        assert_eq!(expires, 7200);
        assert!(parse_refresh(&cn, &json!({"code":3,"data":{}}), "old").is_err());
        let headers = refresh_headers(&cn, "rt-1");
        assert!(headers.contains(&("x-refresh-token".into(), "rt-1".into())));
        assert!(headers.contains(&("x-auth-refresh-source".into(), "plugin".into())));
        assert!(headers.contains(&("x-domain".into(), "copilot.tencent.com".into())));
        let intl = spec("codebuddy-intl").expect("intl");
        let headers = refresh_headers(&intl, "rt-2");
        assert!(headers.contains(&("x-domain".into(), "www.codebuddy.ai".into())));
        assert!(headers.contains(&("user-agent".into(), "IDE/2.63.2 CodeBuddy/2.63.2".into())));
        let wb = spec("workbuddy").expect("wb");
        let (_, _, expires) =
            parse_refresh(&wb, &json!({"code":0,"data":{"accessToken":"a"}}), "r")
                .expect("wb refresh");
        assert_eq!(expires, 365 * 24 * 60 * 60);
    }

    #[test]
    fn workbuddy_catalog_parse_drops_media() {
        let models = parse_workbuddy_catalog(&json!({"data":{"models":[
            {"id":"glm-5.2","name":"GLM 5.2","tags":["chat"]},
            {"id":"img-1","tags":["text-to-image"]},
            {"id":"vid-1","tags":["text-to-video","image-to-video"]},
            {"model":"kimi-k2.6","tags":["chat","text-to-image"]},
            {"name":"no-id"}
        ]}}));
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["wb/glm-5.2", "wb/kimi-k2.6"]);
        // Id-keyed object spelling.
        let models = parse_workbuddy_catalog(&json!({"data":{"models":{
            "hy3":{"displayName":"Hy3"},
            "img":{"tags":["image-to-image"]}
        }}}));
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "wb/hy3");
        assert_eq!(models[0].name, "Hy3");
    }
}
