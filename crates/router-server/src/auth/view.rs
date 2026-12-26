use serde_json::{Value, json};

use super::RESET_HINT;
use super::gate::classify;
use super::store::{SetupState, Snapshot, TotpState};

/// Recorded core for the rust-anything diff: pure auth
/// shapes (status / require-login / setup-get / login
/// failure / lockout rows / gate class) over one JSON
/// input, mirroring the Go handlers' response construction.
/// Crypto and storage are deliberately outside the
/// recording (Argon2id vs bcrypt is a tagged divergence).
#[must_use]
/// Recursively sort object keys (deterministic marshal).
fn sorted_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(
                keys.into_iter()
                    .map(|key| (key.clone(), sorted_json(&map[key])))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted_json).collect()),
        other => other.clone(),
    }
}

pub fn recorded_shapes(input: &str) -> String {
    let parsed: Value = match serde_json::from_str::<Value>(input) {
        Ok(value) if value.get("op").and_then(Value::as_str).is_some() => value,
        // Unparseable input: the Go wrapper answers status 0.
        _ => return json!({"status": 0}).to_string(),
    };
    let get = |key: &str| parsed.get(key).cloned().unwrap_or(Value::Null);
    let state = SetupState::parse(get("state").as_str().unwrap_or("undecided"));
    let snapshot = Snapshot {
        state,
        fresh: get("fresh").as_bool().unwrap_or(false),
        has_password: get("hasPassword").as_bool().unwrap_or(false),
        password_changed: get("passwordChanged").as_bool().unwrap_or(true),
        totp: TotpState::Disarmed,
    };
    let session = get("session").as_bool().unwrap_or(false);
    let local = get("requestIsLocal").as_bool().unwrap_or(false);
    let authenticated = session || snapshot.open_access();
    let op = get("op").as_str().unwrap_or("status").to_string();
    let body = match op.as_str() {
        "require-login" => json!({
            "requireLogin": snapshot.require_login(),
            "tunnelDashboardAccess": false,
            "tunnelUrl": "",
            "tailscaleUrl": "",
            "authenticated": authenticated,
        }),
        "setup-get" => json!({
            "status": state == SetupState::Undecided && snapshot.fresh,
            "databaseType": "sqlite",
            "requestIsLocal": local,
        }),
        "login-fail" => {
            let remaining = get("remaining").as_u64().unwrap_or(4);
            json!({
                "error": format!("Invalid password. {remaining} attempt(s) left before lockout."),
                "remainingBeforeLock": remaining,
            })
        }
        "login-locked" => {
            let retry = get("retryAfter").as_u64().unwrap_or(60);
            json!({
                "error": format!("Too many failed attempts. Try again in {retry}s. {RESET_HINT}"),
                "retryAfter": retry,
                "resetHint": RESET_HINT,
            })
        }
        "login-ok" => json!({"success": true, "mustChangePassword": false}),
        "logout" => json!({"success": true}),
        "totp-get" => json!({
            "enabled": get("totpEnabled").as_bool().unwrap_or(false),
            "backupCodesRemaining": get("backupCodesRemaining").as_u64().unwrap_or(0),
            "hasPendingSetup": get("hasPendingSetup").as_bool().unwrap_or(false),
        }),
        "totp-login-fail" => {
            let remaining = get("remaining").as_u64().unwrap_or(4);
            json!({
                "error": format!(
                    "Invalid authenticator code. {remaining} attempt(s) left before lockout."
                ),
                "remainingBeforeLock": remaining,
                "totpRequired": true,
            })
        }
        "totp-login-locked" => {
            let retry = get("retryAfter").as_u64().unwrap_or(60);
            json!({
                "error": format!("Too many failed attempts. Try again in {retry}s. {RESET_HINT}"),
                "retryAfter": retry,
                "resetHint": RESET_HINT,
                "totpRequired": true,
            })
        }
        "classify" => {
            let path_value = get("path");
            let path = path_value.as_str().unwrap_or("");
            json!({"class": format!("{:?}", classify(path))})
        }
        _ => status_view(snapshot, authenticated, local, &serde_json::Map::new()),
    };
    let status = match op.as_str() {
        "login-fail" | "totp-login-fail" => 401,
        "login-locked" | "totp-login-locked" => 429,
        _ => 200,
    };
    sorted_json(&json!({"status": status, "body": body})).to_string()
}

/// `GET /api/auth/status` body (Go field set; SSO fields
/// report the named gap honestly: password mode, nothing
/// configured).
#[must_use]
pub fn status_view(
    snapshot: Snapshot,
    authenticated: bool,
    request_is_local: bool,
    raw: &serde_json::Map<String, Value>,
) -> Value {
    let branding = |key: &str| {
        raw.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    json!({
        "requireLogin": snapshot.require_login(),
        "authMode": "password",
        "ssoType": "oidc",
        "oidcConfigured": false,
        "oidcLoginLabel": "Sign in with OIDC",
        "samlConfigured": false,
        "samlLoginLabel": "Sign in with SAML SSO",
        "hasPassword": snapshot.has_password,
        "defaultPassword": snapshot.default_password(),
        "requestIsLocal": request_is_local,
        "initialPasswordSet": false,
        "displayName": "Password user",
        "loginMethod": "Password",
        "authenticated": authenticated,
        "oidcName": Value::Null,
        "oidcEmail": Value::Null,
        "oidcLogin": false,
        "samlName": Value::Null,
        "samlEmail": Value::Null,
        "samlLogin": false,
        "appName": branding("appName"),
        "appTagline": branding("appTagline"),
        "loginLogo": branding("loginLogo"),
    })
}
