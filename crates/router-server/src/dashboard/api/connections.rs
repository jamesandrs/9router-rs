//! Connection sanitizing + synthetic lane connections.

use serde_json::{Map, Value, json};

use super::version::parse_rfc3339_ms;

// ---------- connections ----------

/// One connection row before sanitizing (`models.
/// ProviderConnection`): `data` is the parsed data blob
/// (`Null`/non-object when absent or unparsable, which the Go
/// sanitizer answers with the bare safe fields).
pub struct ConnectionInput {
    pub id: String,
    pub provider: String,
    pub auth_type: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub priority: Option<i64>,
    pub is_active: i64,
    pub created_at: String,
    pub updated_at: String,
    pub data: Value,
    pub expires_at: Option<String>,
    pub expiry_type: String,
    pub alert_days: Option<i64>,
    pub last_checked: Option<String>,
    pub note: Option<String>,
}

/// `data` fields the dashboard may see; secret keys
/// (`apiKey`/`accessToken`/...) stay dropped.
const CONNECTION_DATA_FIELDS: [&str; 21] = [
    "displayName",
    "defaultModel",
    "testStatus",
    "lastError",
    "lastErrorAt",
    "errorCode",
    "expiresAt",
    "lastUsedAt",
    "consecutiveUseCount",
    "globalPriority",
    "plan",
    "message",
    "backoffLevel",
    "rateLimitedUntil",
    "rateLimit",
    "rateLimitsByModel",
    "ignoreRateLimit",
    "freebuffModel",
    "assignedModel",
    "freebucks",
    "allowPrivateNetworking",
];

/// `providerSpecificData` fields the dashboard may see.
const PROVIDER_SPECIFIC_FIELDS: [&str; 30] = [
    "baseUrl",
    "azureEndpoint",
    "deployment",
    "apiVersion",
    "accountId",
    "vertexApiVersion",
    "region",
    "projectId",
    "resourceUrl",
    "proxyPoolId",
    "connectionProxyEnabled",
    "connectionProxyUrl",
    "connectionNoProxy",
    "githubLogin",
    "githubName",
    "githubEmail",
    "githubUserId",
    "username",
    "firstName",
    "lastName",
    "authMethod",
    "authKind",
    "profileArn",
    "accessKeyId",
    "profile",
    "disabledKinds",
    "mediaEnabled",
    "isMediaActive",
    "enabledModels",
    "chatgptPlanType",
];

/// Port of `sanitizeProviderConnection`: only safe fields
/// leave the server, the credential (if any) only as
/// `apiKeyMasked`, plus derived expiry/media/effective
/// status. `now_ms` is injected for the cooldown/expiry
/// derivations Go reads from the wall clock.
pub fn sanitize_connection(conn: &ConnectionInput, now_ms: i64) -> Value {
    let mut safe = Map::new();
    safe.insert("id".to_string(), json!(conn.id));
    safe.insert("provider".to_string(), json!(conn.provider));
    safe.insert("authType".to_string(), json!(conn.auth_type));
    safe.insert("isActive".to_string(), json!(conn.is_active));
    safe.insert("createdAt".to_string(), json!(conn.created_at));
    safe.insert("updatedAt".to_string(), json!(conn.updated_at));
    if let Some(name) = &conn.name {
        safe.insert("name".to_string(), json!(mask_connection_name(name)));
    }
    if let Some(email) = &conn.email {
        safe.insert("email".to_string(), json!(email));
    }
    if let Some(priority) = conn.priority {
        safe.insert("priority".to_string(), json!(priority));
    }
    let Some(data) = conn.data.as_object() else {
        return Value::Object(safe);
    };
    if let Some(secret) = connection_secret_hint(data) {
        safe.insert(
            "apiKeyMasked".to_string(),
            json!(mask_connection_secret(secret)),
        );
    }
    for field in CONNECTION_DATA_FIELDS {
        let Some(value) = data.get(field).filter(|v| !v.is_null()) else {
            continue;
        };
        if field == "lastError" {
            insert_last_error(&mut safe, value);
        } else {
            safe.insert(field.to_string(), value.clone());
        }
    }
    for (key, value) in data {
        if key.starts_with("modelLock_") && !value.is_null() {
            safe.insert(key.clone(), value.clone());
        }
    }
    // Registry expiry wins over the blob's own expiresAt.
    if let Some(expires_at) = conn.expires_at.as_deref().filter(|s| !s.is_empty()) {
        safe.insert("expiresAt".to_string(), json!(expires_at));
    }
    if !conn.expiry_type.is_empty() {
        safe.insert("expiryType".to_string(), json!(conn.expiry_type));
    }
    if let Some(alert_days) = conn.alert_days {
        safe.insert("alertDays".to_string(), json!(alert_days));
    }
    if let Some(last_checked) = conn.last_checked.as_deref().filter(|s| !s.is_empty()) {
        safe.insert("lastChecked".to_string(), json!(last_checked));
    }
    if let Some(note) = conn.note.as_deref().filter(|s| !s.is_empty()) {
        safe.insert("note".to_string(), json!(note));
    }
    safe.insert(
        "expiryStatus".to_string(),
        json!(connection_expiry_status(
            conn.expires_at.as_deref(),
            conn.alert_days,
            now_ms,
        )),
    );
    if let Some(psd) = data.get("providerSpecificData").and_then(Value::as_object) {
        let out: Map<String, Value> = PROVIDER_SPECIFIC_FIELDS
            .iter()
            .filter_map(|field| {
                psd.get(*field)
                    .filter(|v| !v.is_null())
                    .map(|v| ((*field).to_string(), v.clone()))
            })
            .collect();
        if !out.is_empty() {
            safe.insert("providerSpecificData".to_string(), Value::Object(out));
        }
    }
    let media = is_connection_media_active(data);
    safe.insert("mediaEnabled".to_string(), json!(media));
    safe.insert("isMediaActive".to_string(), json!(media));
    let test_status = safe
        .get("testStatus")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let last_error = safe
        .get("lastError")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let cooldown = has_active_cooldown(data, now_ms);
    let effective = effective_status(conn.is_active, test_status, cooldown, last_error);
    safe.insert(
        "isEffectivelyActive".to_string(),
        json!(matches!(effective.as_str(), "active" | "success")),
    );
    safe.insert(
        "statusVariant".to_string(),
        json!(status_variant(conn.is_active, &effective)),
    );
    safe.insert("effectiveStatus".to_string(), json!(effective));
    Value::Object(safe)
}

/// `lastError` flattens to text: a map's `message`, else its
/// `error`, else the Go-marshaled map (sorted keys); model /
/// source ride along when present.
fn insert_last_error(safe: &mut Map<String, Value>, value: &Value) {
    if let Some(map) = value.as_object() {
        let text = ["message", "error"]
            .iter()
            .find_map(|key| {
                map.get(*key)
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            })
            .map_or_else(|| go_marshal_sorted(value), str::to_string);
        safe.insert("lastError".to_string(), json!(text));
        for (from, to) in [("model", "lastErrorModel"), ("source", "lastErrorSource")] {
            if let Some(text) = map
                .get(from)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                safe.insert(to.to_string(), json!(text));
            }
        }
    } else if let Some(text) = value.as_str() {
        safe.insert("lastError".to_string(), json!(text));
    } else {
        safe.insert("lastError".to_string(), json!(go_value_string(value)));
    }
}

/// Go `fmt.Sprintf("%v", v)` for the scalar shapes a stored
/// `lastError` can carry.
fn go_value_string(value: &Value) -> String {
    match value {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), |f| format!("{f}")),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(go_value_string)
                .collect::<Vec<_>>()
                .join(" ")
        ),
        _ => go_marshal_sorted(value),
    }
}

/// `json.Marshal` of a decoded map: keys sorted at every
/// level (Go maps marshal sorted; serde preserves order).
fn go_marshal_sorted(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            let body: Vec<String> = entries
                .iter()
                .map(|(key, item)| {
                    format!(
                        "{}:{}",
                        Value::String((*key).clone()),
                        go_marshal_sorted(item)
                    )
                })
                .collect();
            format!("{{{}}}", body.join(","))
        }
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(go_marshal_sorted)
                .collect::<Vec<_>>()
                .join(",")
        ),
        other => other.to_string(),
    }
}

/// Long token-like names truncate (`maskName`): over 16
/// runes and containing a 32+ char token run.
fn mask_connection_name(name: &str) -> String {
    let token_run = name
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .any(|run| run.chars().count() >= 32);
    if name.chars().count() > 16 && token_run {
        format!("{}***", name.chars().take(8).collect::<String>())
    } else {
        name.to_string()
    }
}

/// Credential hint: `OAuth` access token first, then `apiKey`.
fn connection_secret_hint(data: &Map<String, Value>) -> Option<&str> {
    ["accessToken", "apiKey"].iter().find_map(|field| {
        data.get(*field)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    })
}

/// Mask keeping the exact rune length: first 6, bullets,
/// last 4; 12 or fewer runes is just `***`.
fn mask_connection_secret(secret: &str) -> String {
    let runes: Vec<char> = secret.chars().collect();
    if runes.len() <= 12 {
        return "***".to_string();
    }
    let prefix: String = runes[..6].iter().collect();
    let suffix: String = runes[runes.len() - 4..].iter().collect();
    format!("{prefix}{}{suffix}", "•".repeat(runes.len() - 10))
}

/// `ConnectionExpiryStatus`: unset/unparseable is `unknown`,
/// past is `expired`, inside the alert window (default 7
/// days) `expiring_soon`, else `active`.
fn connection_expiry_status(
    expires_at: Option<&str>,
    alert_days: Option<i64>,
    now_ms: i64,
) -> &'static str {
    let Some(expiry_ms) = expires_at
        .filter(|s| !s.is_empty())
        .and_then(parse_rfc3339_ms)
    else {
        return "unknown";
    };
    if now_ms >= expiry_ms {
        return "expired";
    }
    let days = alert_days.unwrap_or(7);
    if expiry_ms - now_ms <= days.saturating_mul(24 * 60 * 60 * 1000) {
        return "expiring_soon";
    }
    "active"
}

/// `IsConnectionMediaActive` (no service kind): false only
/// when a media flag is explicitly false or `disabledKinds`
/// carries `media`, at the top level or in
/// `providerSpecificData`.
fn is_connection_media_active(data: &Map<String, Value>) -> bool {
    fn flag_off(map: &Map<String, Value>) -> bool {
        ["mediaEnabled", "isMediaActive"].iter().any(|field| {
            map.get(*field)
                .and_then(parse_media_bool)
                .is_some_and(|enabled| !enabled)
        }) || kind_disabled(map.get("disabledKinds"))
    }
    if flag_off(data) {
        return false;
    }
    !data
        .get("providerSpecificData")
        .and_then(Value::as_object)
        .is_some_and(flag_off)
}

pub(crate) fn parse_media_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_f64().map(|f| f != 0.0),
        Value::String(s) => match s.trim().to_lowercase().as_str() {
            "false" | "0" => Some(false),
            "true" | "1" => Some(true),
            _ => None,
        },
        _ => None,
    }
}

fn kind_disabled(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_array)
        .is_some_and(|kinds| kinds.iter().any(|k| k.as_str() == Some("media")))
}

/// Any unexpired `modelLock_*` / `rateLimitedUntil` stamp.
#[must_use]
pub fn has_active_cooldown(data: &Map<String, Value>, now_ms: i64) -> bool {
    data.iter().any(|(key, value)| {
        (key == "rateLimitedUntil" || key.starts_with("modelLock_"))
            && value
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .and_then(parse_rfc3339_ms)
                .is_some_and(|until| now_ms < until)
    })
}

/// `EffectiveStatusWithError`: the toggle wins; an unprobed
/// (`""`/`unknown`) connection is active unless its stored
/// error/cooldown proves otherwise; error wording classifies
/// quota/throttle/permanent before the stale-marker recovery.
fn effective_status(is_active: i64, test_status: &str, cooldown: bool, last_error: &str) -> String {
    if is_active != 1 {
        return "disabled".to_string();
    }
    let mut status = test_status.trim().to_lowercase();
    if status == "unknown" {
        status.clear();
    }
    if status.is_empty() {
        if cooldown && looks_like(last_error, THROTTLE_WINDOW_PATTERNS) {
            return "rate_limited".to_string();
        }
        if looks_like(last_error, QUOTA_EXHAUSTED_PATTERNS) {
            return "quota_exhausted".to_string();
        }
        if cooldown && looks_like(last_error, RATE_LIMIT_PATTERNS) {
            return "rate_limited".to_string();
        }
        if looks_like(last_error, PERMANENT_FAILURE_PATTERNS) {
            return "unavailable".to_string();
        }
        if cooldown {
            return "unavailable".to_string();
        }
        return "active".to_string();
    }
    if cooldown && looks_like(last_error, THROTTLE_WINDOW_PATTERNS) {
        return "rate_limited".to_string();
    }
    if looks_like(last_error, QUOTA_EXHAUSTED_PATTERNS) {
        return "quota_exhausted".to_string();
    }
    if cooldown && looks_like(last_error, RATE_LIMIT_PATTERNS) {
        return "rate_limited".to_string();
    }
    if looks_like(last_error, PERMANENT_FAILURE_PATTERNS) {
        return "unavailable".to_string();
    }
    if status == "unavailable" && !cooldown {
        return "active".to_string();
    }
    // Any other stored status passes through verbatim.
    status
}

/// `StatusVariant`: success / warn (throttle) / error /
/// default buckets.
fn status_variant(is_active: i64, effective: &str) -> &'static str {
    if is_active != 1 {
        return "default";
    }
    match effective {
        "active" | "success" => "success",
        "rate_limited" => "warn",
        "error" | "expired" | "unavailable" | "quota_exhausted" | "reauth_required" => "error",
        _ => "default",
    }
}

fn looks_like(error_text: &str, patterns: &[&str]) -> bool {
    if error_text.is_empty() {
        return false;
    }
    let lower = error_text.to_lowercase();
    patterns.iter().any(|pattern| lower.contains(pattern))
}

const QUOTA_EXHAUSTED_PATTERNS: &[&str] = &[
    "monthly limit",
    "monthly quota",
    "per month limit",
    "per-month limit",
    "quota exceeded",
    "exceeded quota",
    "exceed quota",
    "exceeded your current quota",
    "insufficient quota",
    "insufficient balance",
    "insufficient credit",
    "billing cap",
    "credit exhausted",
    "credits exhausted",
    "out of credits",
    "no remaining credit",
    "hard limit",
    "plan limit",
    "resource exhausted",
    "individual quota reached",
    "enable overages",
    "billing required",
    "payment required",
    "balance=0",
    "frequency limit",
];

const RATE_LIMIT_PATTERNS: &[&str] = &[
    "rate limit",
    "rate_limit",
    "ratelimit",
    "too many requests",
    "resource_exhausted",
    "resource has been exhausted",
    "requests per minute",
    "rpm limit",
    "tpm limit",
    "tokens per minute",
    "requests per day",
    "rpd limit",
    "429",
];

const PERMANENT_FAILURE_PATTERNS: &[&str] = &[
    "invalid api key",
    "invalid_api_key",
    "invalid key",
    "apikey is invalid",
    "incorrect api key",
    "unauthorized",
    "authentication_error",
    "authentication failed",
    "permission denied",
    "access denied",
    "not authorized",
    "invalid_grant",
    "invalid_token",
    "token expired",
    "token has expired",
    "revoked",
    "no credentials",
    "account suspended",
    "account disabled",
    "not found",
    "this service has been disabled in this account",
    "tos_violation",
];

const THROTTLE_WINDOW_PATTERNS: &[&str] = &[
    "per minute",
    "per-minute",
    "per second",
    "per-second",
    "per hour",
    "requests per minute",
    "requests per second",
    "tokens per minute",
    "tokens per second",
    "rpm limit",
    "tpm limit",
    "rps limit",
    "too many requests",
];

/// The two synthetic keyless-lane connections, unsanitized.
/// `enabledModels` carries the lane's current catalog ids;
/// no credential is placed in `data`.
#[must_use]
pub fn synthetic_connections(zen_ids: &[String], kilo_ids: &[String]) -> Vec<ConnectionInput> {
    let synthetic = |id: &str, name: &str, priority: i64, models: &[String]| ConnectionInput {
        id: id.to_string(),
        provider: id.to_string(),
        auth_type: "none".to_string(),
        name: Some(name.to_string()),
        email: None,
        priority: Some(priority),
        is_active: 1,
        created_at: String::new(),
        updated_at: String::new(),
        data: json!({
            "displayName": name,
            "providerSpecificData": { "enabledModels": models },
        }),
        expires_at: None,
        expiry_type: String::new(),
        alert_days: None,
        last_checked: None,
        note: None,
    };
    vec![
        synthetic("opencode", "OpenCode Free", 1, zen_ids),
        synthetic("kilocode", "Kilo Code", 2, kilo_ids),
    ]
}

/// `GET /api/connections`: bare array of sanitized rows.
#[must_use]
pub fn connections_view(zen_ids: &[String], kilo_ids: &[String], now_ms: i64) -> Value {
    connections_view_state(&Map::new(), zen_ids, kilo_ids, now_ms)
}

/// Synthetic connections with persisted operator state
/// (raw `connectionState`, stub sweep) applied: isActive,
/// priority (list order follows it), name, note, expiry
/// registry, and the safe data fields a probe/update wrote.
pub fn synthetic_connections_state(
    raw: &Map<String, Value>,
    zen_ids: &[String],
    kilo_ids: &[String],
) -> Vec<ConnectionInput> {
    let mut connections = synthetic_connections(zen_ids, kilo_ids);
    for conn in &mut connections {
        let Some(state) = raw
            .get("connectionState")
            .and_then(Value::as_object)
            .and_then(|all| all.get(&conn.id))
            .and_then(Value::as_object)
        else {
            continue;
        };
        if let Some(active) = state.get("isActive").and_then(parse_media_bool) {
            conn.is_active = i64::from(active);
        }
        if let Some(priority) = state.get("priority").and_then(Value::as_i64) {
            conn.priority = Some(priority);
        }
        if let Some(name) = state
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
        {
            conn.name = Some(name.to_string());
        }
        if let Some(note) = state.get("note").and_then(Value::as_str) {
            conn.note = Some(note.to_string());
        }
        if let Some(kind) = state.get("expiryType").and_then(Value::as_str) {
            conn.expiry_type = kind.to_string();
        }
        if let Some(stamp) = state.get("expiresAt").and_then(Value::as_str) {
            conn.expires_at = Some(stamp.to_string());
        }
        if let Some(days) = state.get("alertDays").and_then(Value::as_i64) {
            conn.alert_days = Some(days);
        }
        if let Some(stamp) = state.get("lastChecked").and_then(Value::as_str) {
            conn.last_checked = Some(stamp.to_string());
        }
        if let Some(data) = conn.data.as_object_mut() {
            for field in [
                "displayName",
                "defaultModel",
                "testStatus",
                "lastError",
                "lastErrorAt",
                "assignedModel",
                "ignoreRateLimit",
                "allowPrivateNetworking",
            ] {
                if let Some(value) = state.get(field) {
                    data.insert(field.to_string(), value.clone());
                }
            }
            let psd = data
                .entry("providerSpecificData".to_string())
                .or_insert_with(|| json!({}));
            if let Some(psd) = psd.as_object_mut() {
                for field in ["mediaEnabled", "isMediaActive", "disabledKinds"] {
                    if let Some(value) = state.get(field) {
                        psd.insert(field.to_string(), value.clone());
                    }
                }
            }
            for field in ["mediaEnabled", "isMediaActive", "disabledKinds"] {
                if let Some(value) = state.get(field) {
                    data.insert(field.to_string(), value.clone());
                }
            }
        }
    }
    connections.sort_by_key(|conn| conn.priority.unwrap_or(i64::MAX));
    connections
}

/// `GET /api/connections` with operator state applied.
#[must_use]
pub fn connections_view_state(
    raw: &Map<String, Value>,
    zen_ids: &[String],
    kilo_ids: &[String],
    now_ms: i64,
) -> Value {
    Value::Array(
        synthetic_connections_state(raw, zen_ids, kilo_ids)
            .iter()
            .map(|conn| sanitize_connection(conn, now_ms))
            .collect(),
    )
}
