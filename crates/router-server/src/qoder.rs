//! Qoder device sign-in, ported from 9router-go
//! `internal/handlers/oauth/{device_start,device_poll_qoder}.go`.
//! Start is fully local (PKCE + nonce + machine id, account-
//! selection URL); the dashboard opens that URL and polls here.
//! Verifier/nonce stay server-side behind an opaque session id
//! (Kiro/MiniMax pattern), never in the dashboard. Inference
//! lives in `qoder_chat`; connect + identity, check-in,
//! the quota read (`usage_for`, Go `fetchQoderUsageAt`), and
//! COSY-signed model sync (`fetch_models_all`, Go
//! `fetchQoderCatalogModels`) serve a real account.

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

pub(crate) fn uuid() -> Option<String> {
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
    client_timeout(20)
}

pub(crate) fn client_timeout(secs: u64) -> Result<wreq::Client, String> {
    wreq::Client::builder()
        .timeout(std::time::Duration::from_secs(secs))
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
        // Magpie's usage read identifies as Qoder's own client;
        // a bare Go UA gets zeroed buckets on some accounts.
        .header("cosy-clienttype", "10")
        .header("user-agent", "Qoder");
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

fn num(v: &Value) -> f64 {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .filter(|f| f.is_finite())
        .unwrap_or(0.0)
}

fn quota_row(quota: &Value, reset_at: &str) -> Value {
    let unit = text(quota, &["unit"]);
    // The org package names its total `cap`, not `total`
    // (Qoder SDK `UsageOrgResourcePackage`); reading only
    // `total` zeroed every org row and the card dropped it.
    let total = num(&quota["total"]).max(num(&quota["cap"]));
    // A bucket may report only `remaining` (used null/absent);
    // derive used instead of rendering a full pool as unused.
    let used = if quota["used"].is_number()
        || quota["used"].as_str().is_some_and(|v| !v.trim().is_empty())
    {
        num(&quota["used"])
    } else if total > 0.0 {
        (total - num(&quota["remaining"])).clamp(0.0, total)
    } else {
        0.0
    };
    json!({
        "total": total, "used": used,
        "remaining": num(&quota["remaining"]),
        "unit": if unit.is_empty() { "credits".to_string() } else { unit },
        "resetAt": reset_at,
    })
}

fn bucket_reported(quota: &Value) -> bool {
    quota.is_object()
        && (num(&quota["total"]) > 0.0
            || num(&quota["cap"]) > 0.0
            || num(&quota["used"]) > 0.0
            || num(&quota["remaining"]) > 0.0)
}

/// Explicit zero pool (`total`/`cap` present and 0): a free
/// account's plan bucket. Magpie shows it as 0 credits left;
/// hiding it left the card saying no bucket was reported.
fn bucket_zero_pool(quota: &Value) -> bool {
    quota.is_object()
        && (quota["total"].is_number() || quota["cap"].is_number())
        && num(&quota["total"]) == 0.0
        && num(&quota["cap"]) == 0.0
}

/// First present field among `camelCase`/`snake_case`
/// spellings (the sash envelope uses the former; some
/// sites answer the latter for the same buckets).
fn field<'a>(body: &'a Value, camel: &str, snake: &str) -> &'a Value {
    if body[camel].is_null() && !body[snake].is_null() {
        &body[snake]
    } else {
        &body[camel]
    }
}

/// Dedicated package title from `displayLabels` (English
/// first, as Qoder's own panel names it), else the package
/// `name`; empty when neither says anything.
fn package_title(pkg: &Value) -> String {
    let labels = field(pkg, "displayLabels", "display_labels");
    if let Some(labels) = labels.as_array() {
        for label in labels {
            if !text(label, &["dimension"]).eq_ignore_ascii_case("title") {
                continue;
            }
            let i18n = field(label, "valueI18n", "value_i18n");
            if let Some(map) = i18n.as_object() {
                for key in ["en-US", "en_US", "en"] {
                    if let Some(v) = map.get(key).and_then(Value::as_str)
                        && !v.trim().is_empty()
                    {
                        return v.trim().to_string();
                    }
                }
                if let Some(v) = map
                    .values()
                    .filter_map(Value::as_str)
                    .find(|v| !v.trim().is_empty())
                {
                    return v.trim().to_string();
                }
            }
        }
    }
    text(pkg, &["name"])
}

fn reset_at_of(body: &Value) -> String {
    // Far-future sentinel (9999-12-31) means no expiry, not a
    // reset in ~2.9M days.
    field(body, "expiresAt", "expires_at")
        .as_i64()
        .or_else(|| {
            field(body, "expiresAt", "expires_at")
                .as_str()
                .and_then(|v| v.trim().parse().ok())
        })
        .filter(|ms| *ms > 0 && *ms < 4_102_444_800_000)
        .map_or_else(String::new, crate::keys::rfc3339_utc)
}

/// Quota-card view from a usage reply: the sash envelope
/// (`{displayMode, qoderUsage}`, magpie's primary read) or
/// the bare `quota/usage` body (Go `fetchQoderUsageAt`).
/// Only buckets the account actually reports become rows —
/// a zeroed/absent bucket rendered as `0 / ∞ · 0%` with a
/// year-9999 reset on device — except an explicit zero
/// pool, which is a free account's real 0-credit plan and
/// renders as 0 left. Dedicated packages (SOTA/QBot
/// exclusive credits) are their own rows. No bucket at
/// all is a named message, never a fabricated balance.
fn usage_view(body: &Value) -> Value {
    let body = if body["qoderUsage"].is_object() {
        &body["qoderUsage"]
    } else {
        body
    };
    let reset_at = reset_at_of(body);
    let mut quotas = json!({});
    let user = field(body, "userQuota", "user_quota");
    let org = field(body, "orgResourcePackage", "org_resource_package");
    let add_on = field(body, "addOnQuota", "add_on_quota");
    if bucket_reported(user) {
        quotas["user"] = quota_row(user, &reset_at);
    }
    if bucket_reported(org) {
        quotas["organization"] = quota_row(org, &reset_at);
    }
    if bucket_reported(add_on) {
        let mut row = quota_row(add_on, "");
        row["neverExpires"] = json!(false);
        let detail = text(add_on, &["detailUrl", "detail_url"]);
        if !detail.is_empty() {
            row["detailUrl"] = json!(detail);
        }
        quotas["addOn"] = row;
    }
    let dedicated = field(
        body,
        "dedicatedResourcePackages",
        "dedicated_resource_packages",
    );
    if let Some(packages) = dedicated.as_array() {
        for (i, pkg) in packages.iter().enumerate() {
            if !bucket_reported(pkg) {
                continue;
            }
            let mut row = quota_row(pkg, &reset_at_of(pkg));
            let title = package_title(pkg);
            if !title.is_empty() {
                row["name"] = json!(title);
            }
            quotas[format!("dedicated{}", i + 1)] = row;
        }
    }
    // Free plan (personal_standard) with only zero pools:
    // the plan bucket is real and empty, not unreported.
    if quotas.as_object().is_some_and(serde_json::Map::is_empty)
        && [user, add_on, org].into_iter().any(bucket_zero_pool)
    {
        quotas["user"] = json!({
            "total": 0.0, "used": 0.0, "remaining": 0.0,
            "unit": "credits", "resetAt": reset_at,
            "zeroPool": true, "display": "0 credits left",
            "remainingPercentage": 0.0,
        });
    }
    let plan_raw = text(body, &["userType", "user_type"]);
    let plan = if plan_raw == "personal_standard" {
        "Free".to_string()
    } else {
        plan_raw
    };
    let mut view = json!({
        "plan": plan,
        "quotas": quotas,
        "totalUsagePercentage": num(field(
            body,
            "totalUsagePercentage",
            "total_usage_percentage",
        )),
    });
    if view["quotas"]
        .as_object()
        .is_some_and(serde_json::Map::is_empty)
    {
        view["message"] = json!("Qoder connected. No quota bucket reported for this account.");
    }
    if let Some(exceeded) = field(body, "isQuotaExceeded", "is_quota_exceeded").as_bool() {
        view["isQuotaExceeded"] = json!(exceeded);
    }
    let expires_ms = num(field(body, "expiresAt", "expires_at"));
    if !reset_at.is_empty() && expires_ms > 0.0 {
        view["expiresAt"] = json!(expires_ms);
    }
    view
}

/// Live quota for one connection (`GET /api/usage/{id}`):
/// each site reads its own openapi host. Primary read is
/// the sash usage envelope (`/sash/api/v2/me/usage`,
/// magpie parity — it carries dedicated packages and the
/// free plan's zero pool that `quota/usage` omits);
/// enterprise envelopes link out, so their numbers come
/// from `quota/usage`. A sash failure falls back to
/// `quota/usage` (Go/JS parity). Device tokens cannot be
/// refreshed, so 401/403 says re-authorize instead of
/// surfacing a bare status. Failures answer the bare
/// `{message}` card, never a fabricated balance.
pub(crate) async fn usage_for(state: &AppState, id: &str) -> Result<Value, String> {
    let creds = {
        let guard = state
            .providers
            .lock()
            .map_err(|_| "providers store unavailable".to_string())?;
        guard
            .as_ref()
            .and_then(|store| store.oauth_credentials(id).ok().flatten())
            .ok_or("connection not found")?
    };
    if !PROVIDERS.contains(&creds.provider.as_str()) {
        return Err("unknown Qoder site".into());
    }
    let mut token = creds.access.trim().to_string();
    if token.is_empty() {
        return Ok(json!({"message": "Qoder usage unavailable: no access token"}));
    }
    // A PAT sign-in reads usage on its job token (magpie).
    if token.starts_with("pt-") {
        match exchange_job_token(&creds.provider, &token).await {
            Ok(job) => token = job,
            Err(e) => {
                return Ok(json!({
                    "message": format!("Qoder connected. Unable to fetch usage: {e}"),
                }));
            }
        }
    }
    let base = openapi_base(&creds.provider);
    let sash = get_json(&format!("{base}/sash/api/v2/me/usage"), Some(&token)).await;
    if let Ok((200, env)) = &sash
        && env.is_object()
    {
        match env["displayMode"].as_str() {
            Some("qoder") if env["qoderUsage"].is_object() => {
                return Ok(usage_view(env));
            }
            Some("enterprise") => {
                // Enterprise numbers live in quota/usage;
                // the envelope alone still proves the plan.
                if let Ok((200, quota)) =
                    get_json(&format!("{base}/api/v2/quota/usage"), Some(&token)).await
                    && quota.is_object()
                {
                    let mut view = usage_view(&quota);
                    if view["plan"].as_str().is_none_or(str::is_empty) {
                        view["plan"] = json!("Enterprise");
                    }
                    return Ok(view);
                }
                return Ok(json!({"plan": "Enterprise", "quotas": {}}));
            }
            _ => {}
        }
    }
    let url = format!("{base}/api/v2/quota/usage");
    let (status, body) = match get_json(&url, Some(&token)).await {
        Ok(pair) => pair,
        Err(e) => {
            return Ok(json!({
                "message": format!("Qoder connected. Unable to fetch usage: {e}"),
            }));
        }
    };
    if matches!(status, 401 | 403) {
        return Ok(json!({
            "plan": "Qoder",
            "message": "Qoder authentication expired. Please re-authorize this connection.",
        }));
    }
    if !(200..300).contains(&status) {
        return Ok(json!({
            "message": format!("Qoder connected. Usage fetch returned {status}."),
        }));
    }
    if !body.is_object() {
        return Ok(json!({"message": "Qoder connected. Usage response was not JSON."}));
    }
    Ok(usage_view(&body))
}

// --- model sync (COSY-signed catalogue) ---

/// Qoder RSA public key wrapping the per-request AES key
/// (Go `qoderRSAPublicKeyPEM`, upstream cosy.js).
const RSA_PUBLIC_KEY_PEM: &str = "-----BEGIN PUBLIC KEY-----\n\
MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDA8iMH5c02LilrsERw9t6Pv5Nc\n\
4k6Pz1EaDicBMpdpxKduSZu5OANqUq8er4GM95omAGIOPOh+Nx0spthYA2BqGz+l\n\
6HRkPJ7S236FZz73In/KVuLnwI8JJ2CbuJap8kvheCCZpmAWpb/cPx/3Vr/J6I17\n\
XcW+ML9FoCI6AOvOzwIDAQAB\n\
-----END PUBLIC KEY-----";

/// Model-list host per site/token kind (Go
/// `QoderEndpointsFor` + `ModelListURLForToken`): intl job
/// tokens (`jt-`) are served by api2, device tokens by api3;
/// CN/Teams have one gateway for every token kind.
pub(crate) fn model_list_url(provider: &str, token: &str) -> &'static str {
    if matches!(provider, "qoder-cn" | "qoder-team") {
        "https://gateway.qoder.com.cn/algo/api/v2/model/list"
    } else if token.trim().starts_with("jt-") {
        "https://api2.qoder.sh/algo/api/v2/model/list"
    } else {
        "https://api3.qoder.sh/algo/api/v2/model/list"
    }
}

fn b64(data: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// AES-128-CBC encrypt, IV = key, PKCS#7 pad (Go
/// `aesEncryptCBCBase64`).
fn aes_cbc_b64(plaintext: &[u8], key: &[u8; 16]) -> String {
    use aes::cipher::{Array, BlockCipherEncrypt as _, KeyInit as _};
    let cipher = aes::Aes128::new(&Array::from(*key));
    let pad = 16 - (plaintext.len() % 16);
    let mut padded = plaintext.to_vec();
    padded.extend(std::iter::repeat_n(u8::try_from(pad).unwrap_or(16), pad));
    let mut prev = *key;
    let mut out = Vec::with_capacity(padded.len());
    for chunk in padded.as_chunks::<16>().0 {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev[i];
        }
        let mut arr = Array::from(block);
        cipher.encrypt_block(&mut arr);
        prev = arr.into();
        out.extend_from_slice(&prev);
    }
    b64(&out)
}

pub(crate) struct CosyCreds {
    pub(crate) user_id: String,
    pub(crate) token: String,
    pub(crate) name: String,
    pub(crate) email: String,
    pub(crate) machine_id: String,
}

/// COSY headers for one signed GET (Go
/// `buildQoderCosyHeaders`, empty body): AES envelope of the
/// user info, RSA-wrapped AES key, MD5 signature over
/// payload/key/date/body/sig-path. A missing user id fails
/// named here instead of a misleading upstream 403.
pub(crate) fn cosy_headers(url: &str, creds: &CosyCreds) -> Result<Vec<(String, String)>, String> {
    cosy_headers_body(url, creds, b"")
}

/// COSY headers signing `body` (chat signs the WAF-encoded
/// bytes; Go `buildQoderCosyHeaders`): signature input and
/// body hash/length cover exactly those bytes.
pub(crate) fn cosy_headers_body(
    url: &str,
    creds: &CosyCreds,
    body: &[u8],
) -> Result<Vec<(String, String)>, String> {
    if creds.user_id.is_empty() {
        return Err(
            "qoder: model catalogue needs the account user id — re-authorize this connection"
                .into(),
        );
    }
    if creds.token.is_empty() {
        return Err("qoder: model catalogue needs an auth token".into());
    }
    let aes_key_str = uuid().ok_or("random source unavailable")?;
    let aes_key: [u8; 16] = aes_key_str.as_bytes()[..16]
        .try_into()
        .map_err(|_| "aes key".to_string())?;
    let user_info = json!({
        "uid": creds.user_id,
        "security_oauth_token": creds.token,
        "name": creds.name,
        "aid": "",
        "email": creds.email,
    })
    .to_string();
    let info_b64 = aes_cbc_b64(user_info.as_bytes(), &aes_key);
    let public =
        <rsa::PublicKey as rsa::pkcs8::DecodePublicKey>::from_public_key_pem(RSA_PUBLIC_KEY_PEM)
            .map_err(|e| format!("qoder RSA key: {e}"))?;
    let cosy_key_b64 = b64(&public
        .pkcs1v15_encrypt(&aes_key)
        .map_err(|e| format!("qoder RSA wrap: {e}"))?);
    let timestamp = (crate::now_ms() / 1000).to_string();
    let req_id = uuid().ok_or("random source unavailable")?;
    let payload_b64 = b64(json!({
        "version": "v1", "requestId": req_id, "info": info_b64,
        "cosyVersion": "1.0.0", "ideVersion": "",
    })
    .to_string()
    .as_bytes());
    let sig_path = url
        .split('?')
        .next()
        .unwrap_or(url)
        .split_once("://")
        .and_then(|(_, rest)| rest.split_once('/'))
        .map_or(url, |(_, path)| path)
        .trim_start_matches("algo/");
    let sig_path = format!("/{sig_path}");
    let sig = crate::checkin::md5_hex(
        format!(
            "{payload_b64}\n{cosy_key_b64}\n{timestamp}\n{}\n{sig_path}",
            String::from_utf8_lossy(body)
        )
        .as_bytes(),
    );
    let machine_id = if creds.machine_id.is_empty() {
        derive_machine_id(&creds.user_id)
    } else {
        creds.machine_id.clone()
    };
    let pairs: [(&str, String); 19] = [
        ("authorization", format!("Bearer COSY.{payload_b64}.{sig}")),
        ("cosy-key", cosy_key_b64),
        ("cosy-user", creds.user_id.clone()),
        ("cosy-date", timestamp),
        ("cosy-version", "1.0.0".into()),
        ("cosy-machineid", machine_id.clone()),
        ("cosy-machinetoken", machine_id),
        ("cosy-machinetype", "5".into()),
        ("cosy-machineos", "x86_64_windows".into()),
        ("cosy-clienttype", "5".into()),
        ("cosy-clientip", "127.0.0.1".into()),
        ("cosy-bodyhash", crate::checkin::md5_hex(body)),
        ("cosy-bodylength", body.len().to_string()),
        ("cosy-sigpath", sig_path),
        ("cosy-data-policy", "disagree".into()),
        ("cosy-organization-id", String::new()),
        ("cosy-organization-tags", String::new()),
        ("login-version", "v2".into()),
        ("x-request-id", req_id),
    ];
    Ok(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// Display-name advertised id (Go `QoderAdvertisedID`):
/// lowercased, space/dash runs folded to `-`, only
/// `[a-z0-9._-]` survives, never the raw key itself.
pub(crate) fn advertised_id(display_name: &str, key: &str) -> String {
    let parts: Vec<&str> = display_name
        .split(|c: char| c.is_whitespace() || c == '-')
        .filter(|p| !p.is_empty())
        .collect();
    let id = parts.join("-").to_ascii_lowercase();
    if id.is_empty() || id.len() > 64 || id.eq_ignore_ascii_case(key) {
        return String::new();
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        || !id.chars().any(|c| c.is_ascii_alphanumeric())
    {
        return String::new();
    }
    id
}

fn int_or(v: &Value, fallback: i64) -> i64 {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
        .or_else(|| format!("{:.0}", num(v)).parse().ok())
        .filter(|n| *n > 0)
        .unwrap_or(fallback)
}

/// Parse one `{chat:[...]}` catalogue reply into models
/// (Go `fetchQoderCatalogModels`): every key advertised
/// (enable:false stays routable), plus its sanitized
/// display-name alias; caps from the entry itself.
fn parse_catalog(body: &Value, provider: &str) -> Result<Vec<crate::ModelDef>, String> {
    let chat = body["chat"]
        .as_array()
        .ok_or("Qoder model list carried no models")?;
    let mut entries: Vec<&Value> = chat
        .iter()
        .filter(|e| !text(e, &["key"]).is_empty())
        .collect();
    if entries.is_empty() {
        return Err("Qoder model list carried no models".into());
    }
    let model_of = |entry: &Value, id: &str| {
        let key = text(entry, &["key"]);
        let display = text(entry, &["display_name"]);
        crate::ModelDef {
            id: id.to_string(),
            name: if display.is_empty() { key } else { display },
            source: provider.to_string(),
            reasoning: entry["is_reasoning"].as_bool().unwrap_or(false),
            context_window: int_or(&entry["max_input_tokens"], 131_072),
            max_tokens: int_or(&entry["max_output_tokens"], 0),
            input: if entry["is_vl"].as_bool().unwrap_or(false) {
                vec!["text".into(), "image".into()]
            } else {
                vec!["text".into()]
            },
            supports_tools: Some(true),
            paid: !entry["is_free"].as_bool().unwrap_or(false),
            ..Default::default()
        }
    };
    let mut models = Vec::new();
    let mut used = std::collections::BTreeSet::new();
    for entry in &entries {
        let key = text(entry, &["key"]);
        used.insert(key.clone());
        models.push(model_of(entry, &key));
    }
    entries.sort_by_key(|e| text(e, &["key"]));
    for entry in entries {
        let key = text(entry, &["key"]);
        let id = advertised_id(&text(entry, &["display_name"]), &key);
        if id.is_empty() || !used.insert(id.clone()) {
            continue;
        }
        models.push(model_of(entry, &id));
    }
    Ok(models)
}

/// PAT (`pt-…`) cannot sign COSY: exchange for a job token
/// (Go `ExchangeQoderJobToken`).
pub(crate) async fn exchange_job_token(provider: &str, pat: &str) -> Result<String, String> {
    let url = format!("{}/api/v1/jobToken/exchange", openapi_base(provider));
    let resp = client()?
        .post(&url)
        .header("content-type", "application/json")
        .header("accept", "application/json")
        .header("user-agent", "qodercli/1.0.0")
        .header("cosy-version", "1.0.0")
        .header("cosy-clienttype", "5")
        .body(json!({"personal_token": pat}).to_string())
        .send()
        .await
        .map_err(|e| format!("qoder PAT exchange failed: {e}"))?;
    let (status, body) = crate::checkin::bounded_json(resp).await?;
    if !(200..300).contains(&status) {
        return Err(format!("qoder PAT exchange failed: {status}"));
    }
    let token = text(&body, &["token"]);
    if token.is_empty() {
        return Err("qoder PAT exchange returned no job token".into());
    }
    Ok(token)
}

async fn fetch_models_one(
    creds: &crate::providers::oauth::OAuthCredentials,
) -> Result<Vec<crate::ModelDef>, String> {
    let provider = creds.provider.as_str();
    let mut token = creds.access.trim().to_string();
    if token.is_empty() {
        return Err("Qoder credential is empty".into());
    }
    let mut user_id = crate::checkin::data_field(&creds.data, &["userId", "user_id", "id"]);
    if token.starts_with("pt-") {
        token = exchange_job_token(provider, &token).await?;
        if user_id.is_empty() {
            let url = format!("{}/api/v1/userinfo", openapi_base(provider));
            if let Ok((200, ui)) = get_json(&url, Some(&token)).await {
                user_id = id_text(&ui, &["id", "userId", "user_id"]);
            }
        }
    }
    let url = model_list_url(provider, &token);
    let headers = cosy_headers(
        url,
        &CosyCreds {
            user_id,
            token,
            name: crate::checkin::data_field(&creds.data, &["name", "displayName"]),
            email: creds.email.clone(),
            machine_id: crate::checkin::data_field(&creds.data, &["machineId", "machine_id"]),
        },
    )?;
    let mut req = client()?
        .get(url)
        .header("accept", "application/json")
        // gzip triggers signature validation on Qoder's CDN.
        .header("accept-encoding", "identity");
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("qoder model list: {e}"))?;
    let status = resp.status().as_u16();
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    if bytes.len() > 2 << 20 {
        return Err("qoder model list reply too large".into());
    }
    if !(200..300).contains(&status) {
        return Err(format!("Qoder model list returned {status}"));
    }
    let body: Value =
        serde_json::from_slice(&bytes).map_err(|_| "Qoder model list was not JSON".to_string())?;
    parse_catalog(&body, provider)
}

/// Per-account catalogue sync for one Qoder site: every
/// active connection fetches its own COSY-signed list; the
/// union lane aggregates them (MiniMax/Kiro pattern).
pub(crate) async fn fetch_models_all(
    state: &AppState,
    provider: &str,
) -> Vec<(String, Result<Vec<crate::ModelDef>, String>)> {
    let mut out = Vec::new();
    for creds in crate::checkin::active_accounts(state, &[provider]) {
        let result = fetch_models_one(&creds).await;
        out.push((creds.id.clone(), result));
    }
    out
}

pub(crate) fn has_active(state: &AppState, provider: &str) -> bool {
    !crate::checkin::active_accounts(state, &[provider]).is_empty()
}

/// Catalog prefix per site (`qd/` `qdcn/` `qdteam/`).
pub(crate) fn prefix(provider: &str) -> &'static str {
    match provider {
        "qoder-cn" => "qdcn",
        "qoder-team" => "qdteam",
        _ => "qd",
    }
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
    fn usage_view_personal_org_addon() {
        // Go TestFetchQoderUsage_ParsesAddOnQuota shape.
        let view = usage_view(&json!({
            "userQuota": {"total": 1000, "used": 200, "remaining": 800, "unit": "credits"},
            "orgResourcePackage": {"total": 5000, "used": 1000, "remaining": 4000},
            "addOnQuota": {"total": 2200, "used": 150, "remaining": 2050,
                           "unit": "credits", "detailUrl": "https://qoder.sh/user/wallet"},
            "totalUsagePercentage": 25, "isQuotaExceeded": false,
            "expiresAt": 1_767_225_600_000_i64,
        }));
        assert_eq!(view["quotas"]["user"]["remaining"], json!(800.0));
        assert_eq!(view["quotas"]["organization"]["total"], json!(5000.0));
        assert_eq!(view["quotas"]["organization"]["unit"], "credits");
        assert_eq!(view["quotas"]["user"]["resetAt"], "2026-01-01T00:00:00Z");
        assert_eq!(view["quotas"]["addOn"]["total"], json!(2200.0));
        assert_eq!(view["quotas"]["addOn"]["used"], json!(150.0));
        assert_eq!(
            view["quotas"]["addOn"]["detailUrl"],
            "https://qoder.sh/user/wallet"
        );
        assert_eq!(view["totalUsagePercentage"], json!(25.0));
        assert_eq!(view["isQuotaExceeded"], json!(false));
        // Zero add-on total omits the row (Go parity); no
        // expiry means empty resetAt, never invented.
        let view = usage_view(&json!({
            "userQuota": {"total": 100, "used": 10, "remaining": 90},
            "addOnQuota": {"total": 0, "used": 0, "remaining": 0},
        }));
        assert!(view["quotas"].get("addOn").is_none());
        assert_eq!(view["quotas"]["user"]["resetAt"], "");
        assert!(view["quotas"].get("organization").is_none());
        // Device shape: org total under `cap`, personal bucket
        // zeroed, year-9999 expiry sentinel. Org row must
        // survive, personal must not render 0/∞, and no
        // 2.9M-day reset may be invented.
        let view = usage_view(&json!({
            "userType": "free",
            "userQuota": {"total": 0, "used": 0, "remaining": 0},
            "orgResourcePackage": {"cap": 5000, "used": 1200, "remaining": 3800,
                                   "available": true, "unit": "credits"},
            "expiresAt": 253_402_300_799_999_i64,
        }));
        assert!(view["quotas"].get("user").is_none());
        assert_eq!(view["quotas"]["organization"]["total"], json!(5000.0));
        assert_eq!(view["quotas"]["organization"]["remaining"], json!(3800.0));
        assert_eq!(view["quotas"]["organization"]["resetAt"], "");
        assert!(view.get("expiresAt").is_none());
        assert_eq!(view["plan"], "free");
        // No bucket at all: named message, empty quotas.
        let view = usage_view(&json!({
            "userQuota": null, "addOnQuota": null,
            "expiresAt": 253_402_300_799_999_i64,
        }));
        assert_eq!(view["quotas"], json!({}));
        assert!(
            view["message"]
                .as_str()
                .is_some_and(|m| m.contains("No quota bucket"))
        );
        // Sash envelope, free plan: explicit zero pool is a
        // real 0-credit plan (magpie), not "no bucket"; the
        // dedicated package is its own named row.
        let view = usage_view(&json!({
            "displayMode": "qoder",
            "qoderUsage": {
                "userType": "personal_standard",
                "userQuota": {"total": 0, "used": 0, "remaining": 0, "unit": "credits"},
                "addOnQuota": {"total": 0, "used": 0, "remaining": 0},
                "dedicatedResourcePackages": [{
                    "name": "act-20261203-307",
                    "displayLabels": [{"dimension": "title",
                        "valueI18n": {"en-US": "SOTA Exclusive Credits"}}],
                    "total": 2000, "remaining": 1500,
                    "expiresAt": 1_767_225_600_000_i64,
                }],
                "expiresAt": 253_402_300_799_999_i64,
            },
        }));
        assert_eq!(view["plan"], "Free");
        assert_eq!(
            view["quotas"]["dedicated1"]["name"],
            "SOTA Exclusive Credits"
        );
        assert_eq!(view["quotas"]["dedicated1"]["used"], json!(500.0));
        assert_eq!(
            view["quotas"]["dedicated1"]["resetAt"],
            "2026-01-01T00:00:00Z"
        );
        assert!(view.get("message").is_none());
        // Zero pools alone still render the 0-left row.
        let view = usage_view(&json!({
            "displayMode": "qoder",
            "qoderUsage": {
                "user_type": "personal_standard",
                "user_quota": {"total": 0, "used": 0, "remaining": 0},
            },
        }));
        assert_eq!(view["plan"], "Free");
        assert_eq!(view["quotas"]["user"]["display"], "0 credits left");
        assert_eq!(view["quotas"]["user"]["zeroPool"], json!(true));
        assert!(view.get("message").is_none());
    }

    #[test]
    fn usage_host_per_site() {
        assert_eq!(openapi_base("qoder"), "https://openapi.qoder.sh");
        assert_eq!(openapi_base("qoder-cn"), "https://openapi.qoder.com.cn");
        assert_eq!(openapi_base("qoder-team"), "https://openapi.qoder.com.cn");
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
    #[test]
    fn catalog_parse_keys_aliases_caps() {
        let models = parse_catalog(
            &json!({"chat": [
                {"key": "qfmodel", "enable": true, "display_name": "Qwen3.8-Flash",
                 "max_input_tokens": 131_072, "max_output_tokens": 8192,
                 "is_vl": true, "is_reasoning": true, "is_free": true},
                {"key": "dmodel", "enable": false, "display_name": "Deep Seek  V4  Pro"},
                {"key": "auto", "enable": true, "display_name": "Auto"},
                {"key": "", "display_name": "Nope"},
            ]}),
            "qoder",
        )
        .expect("parse");
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "qfmodel",
                "dmodel",
                "auto",
                "deep-seek-v4-pro",
                "qwen3.8-flash"
            ]
        );
        let flash = &models[0];
        assert_eq!(flash.name, "Qwen3.8-Flash");
        assert_eq!(flash.context_window, 131_072);
        assert_eq!(flash.max_tokens, 8192);
        assert!(flash.reasoning && !flash.paid);
        assert_eq!(flash.input, ["text", "image"]);
        // enable:false stays advertised; missing caps default.
        assert_eq!(models[1].context_window, 131_072);
        assert!(models[1].paid);
        assert!(parse_catalog(&json!({"chat": []}), "qoder").is_err());
        assert!(parse_catalog(&json!({}), "qoder").is_err());
    }

    #[test]
    fn model_list_host_per_site_and_token() {
        assert_eq!(
            model_list_url("qoder", "dt-x"),
            "https://api3.qoder.sh/algo/api/v2/model/list"
        );
        assert_eq!(
            model_list_url("qoder", "jt-x"),
            "https://api2.qoder.sh/algo/api/v2/model/list"
        );
        for provider in ["qoder-cn", "qoder-team"] {
            assert_eq!(
                model_list_url(provider, "jt-x"),
                "https://gateway.qoder.com.cn/algo/api/v2/model/list"
            );
        }
        assert_eq!(prefix("qoder"), "qd");
        assert_eq!(prefix("qoder-cn"), "qdcn");
        assert_eq!(prefix("qoder-team"), "qdteam");
    }

    #[test]
    fn cosy_headers_shape_and_missing_uid() {
        let creds = CosyCreds {
            user_id: "u1".into(),
            token: "dt-secret".into(),
            name: "N".into(),
            email: "e@x".into(),
            machine_id: String::new(),
        };
        let headers = cosy_headers(model_list_url("qoder", "dt-secret"), &creds).expect("sign");
        let get = |k: &str| {
            headers
                .iter()
                .find(|(name, _)| name == k)
                .map_or_default(|(_, v)| v.clone())
        };
        assert!(get("authorization").starts_with("Bearer COSY."));
        assert_eq!(get("cosy-user"), "u1");
        assert_eq!(get("cosy-sigpath"), "/api/v2/model/list");
        assert_eq!(get("cosy-bodylength"), "0");
        assert_eq!(get("cosy-machineid"), derive_machine_id("u1"));
        assert_ne!(get("cosy-key"), "");
        let no_uid = CosyCreds {
            user_id: String::new(),
            ..CosyCreds {
                user_id: "u1".into(),
                token: "dt-secret".into(),
                name: String::new(),
                email: String::new(),
                machine_id: String::new(),
            }
        };
        assert!(
            cosy_headers(model_list_url("qoder", "dt-secret"), &no_uid)
                .unwrap_err()
                .contains("re-authorize")
        );
    }

    fn qoder_stub() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen_thread = seen.clone();
        std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept() else {
                    return;
                };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                // Read headers, then body per content-length.
                let mut body_at = None;
                loop {
                    let n = sock.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if body_at.is_none() {
                        body_at = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                    }
                    if let Some(at) = body_at {
                        let head = String::from_utf8_lossy(&buf[..at]).to_lowercase();
                        let len: usize = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse().ok())
                            .unwrap_or(0);
                        if buf.len() >= at + len {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf).into_owned();
                let is_list = req.contains("/model/list");
                seen_thread.lock().unwrap().push(req);
                let (ct, body) = if is_list {
                    (
                        "application/json",
                        json!({"chat":[{
                            "key":"qfmodel","display_name":"Qwen Flash",
                            "is_reasoning":false,"is_vl":false,"is_free":true,
                            "max_input_tokens":131_072,"max_output_tokens":8192,
                            "source":"system","format":"openai"
                        }]})
                        .to_string(),
                    )
                } else {
                    let inner = json!({
                        "id":"chatcmpl-1","object":"chat.completion.chunk",
                        "created":1,"model":"auto",
                        "choices":[{"index":0,"delta":{"role":"assistant","content":"hi"},
                                     "finish_reason":"stop"}],
                        "usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}
                    })
                    .to_string();
                    let frame = json!({
                        "headers":{},"body":inner,"statusCodeValue":200,"statusCode":"OK"
                    })
                    .to_string();
                    (
                        "text/event-stream",
                        format!("data: {frame}\n\ndata: [DONE]\n\n"),
                    )
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: {ct}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes());
            }
        });
        (base, seen)
    }

    #[tokio::test]
    async fn send_chat_stub_upstream_never_custom_502() {
        let (base, seen) = qoder_stub();
        let creds = crate::providers::oauth::OAuthCredentials {
            id: "c1".into(),
            provider: "qoder".into(),
            auth_type: "oauth".into(),
            email: "a@b.c".into(),
            access: "dt-secret".into(),
            refresh: String::new(),
            data: json!({"userId":"u1"}).to_string(),
            expires_at_ms: 0,
            active: true,
        };
        let model = crate::ModelDef {
            id: "qd/qfmodel".into(),
            source: "qoder".into(),
            ..Default::default()
        };
        let parsed = json!({
            "model":"qd/qfmodel","stream":false,
            "messages":[{"role":"user","content":"hello"}]
        });
        let capture = crate::new_provider_capture();
        let reply =
            match crate::qoder_chat::send_chat_at(Some(&base), &creds, &model, &parsed, &capture)
                .await
            {
                Ok(reply) => reply,
                Err(e) => panic!("qoder lane send: {} {}", e.status, e.message),
            };
        assert_eq!(reply.status, 200);
        let body = String::from_utf8_lossy(&reply.body).into_owned();
        assert!(body.contains("\"hi\""), "{body}");
        assert!(!body.contains("custom provider"), "{body}");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2, "{seen:?}");
        let chat = seen
            .iter()
            .find(|r| r.contains("agent_chat"))
            .expect("chat dial");
        let lower = chat.to_lowercase();
        assert!(lower.contains("authorization: bearer cosy."), "{chat}");
        assert!(lower.contains("x-model-key: qfmodel"), "{chat}");
        assert!(chat.contains("Encode=1"), "{chat}");
    }
}
