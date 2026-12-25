use crate::dashboard::writes::{WriteOutcome, error};
use serde_json::{Value, json};

/// Named-gap refusal message for custom/key provider work.
pub const CUSTOM_GAP: &str =
    "custom and key-based providers are not in the Zen/Kilo-free scope of this router";
/// Named-gap refusal message for proxy-pool work.
pub const PROXY_GAP: &str = "proxy pools are not in the Zen/Kilo-free scope of this router";
/// Named-gap refusal message for tunnel work.
pub const TUNNEL_GAP: &str = "tunnel infrastructure is not implemented yet";

/// Named-gap refusal message for self-update/shutdown.
pub const VERSION_GAP: &str = "self-update and remote shutdown are not implemented yet";

/// Explicit named-gap refusal (501, Go error envelope).
#[must_use]
pub fn gap(message: &str) -> WriteOutcome {
    error(501, message)
}

// ---------- proxy pools / jailbreak catalog / tunnel ----------

/// `GET /api/proxy-pools[?includeUsage=true]`: empty shape.
#[must_use]
pub fn proxy_pools_view() -> Value {
    json!({ "proxyPools": [] })
}

/// `GET /api/jailbreak/models/catalog`: sorted routable ids
/// (`{models: [...]}`), no jailbreak features behind it.
#[must_use]
pub fn jailbreak_catalog_view(mut ids: Vec<String>) -> Value {
    ids.retain(|id| !id.is_empty());
    ids.sort();
    ids.dedup();
    json!({ "models": ids })
}

/// `GET /api/tunnel/status`: disabled shape, no stored
/// tunnel credentials echoed (auth is off).
#[must_use]
pub fn tunnel_status_view() -> Value {
    json!({
        "tunnel": {
            "enabled": false,
            "settingsEnabled": false,
            "tunnelUrl": "",
            "shortId": "",
            "publicUrl": "",
            "running": false,
            "mode": "quick",
            "customDomain": "",
            "workerUrl": "",
            "previousUrl": "",
            "rotatedAt": "0001-01-01T00:00:00Z",
            "state": "off",
            "reconnecting": false,
            "token": "",
            "cfApiToken": "",
        },
        "tailscale": {
            "enabled": false,
            "settingsEnabled": false,
            "tunnelUrl": "",
            "running": false,
            "loggedIn": false,
            "authKey": "",
        },
        "download": { "downloading": false, "progress": 0 },
    })
}

/// `GET /api/tunnel/tailscale-check`: not-installed shape.
#[must_use]
pub fn tailscale_check_view(os: &str) -> Value {
    json!({
        "installed": false,
        "loggedIn": false,
        "platform": match os {
            "macos" => "darwin",
            other => other,
        },
        "brewAvailable": false,
        "daemonRunning": false,
    })
}
