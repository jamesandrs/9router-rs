//! `OAuth` core (O1): PKCE authorize/exchange configs for
//! claude/codex/xai/gitlab, callback relay, generic token
//! import. Hand-written from Go pin `82f140b`
//! (`internal/handlers/oauth/{pkce,redirect,callback,oauth}.go`)
//! plus decolua JS pin `44e0aa4` UI shapes; contract Go/UI,
//! security strongest (redirect/base allowlists, sealed
//! tokens, bounded relay). Generic refresh + userinfo
//! backfill for the PKCE providers live in [`refresh`]
//! (no inference lanes: those need a separate decision).
//! Provider-specific flows (Kiro/Gemini O2, rest O3)
//! stay named 501s.

use std::collections::HashMap;
use std::sync::Mutex;

use base64::Engine as _;
use serde_json::{Value, json};

pub mod refresh;

pub(crate) use refresh::{backfill_email, ensure_fresh};

/// Named gap for `OAuth` flows outside O1.
pub const OAUTH_GAP: &str =
    "this OAuth flow is not implemented yet (O1 core: pkce/import/callback-result)";

/// Connect-only PKCE shells: no inference/models/quota
/// lane yet, so new connects answer named 501 instead
/// of storing an uncallable connection. Existing rows
/// keep refresh/delete.
#[must_use]
pub fn shell_gap(provider: &str) -> Option<String> {
    pkce_config(provider).map(|cfg| {
        format!(
            "{} OAuth lane is not implemented yet (no models/inference/quota);              use the API-key provider or a custom node",
            cfg.display
        )
    })
}

#[derive(Debug, Clone, Copy)]
pub struct PkceConfig {
    pub provider: &'static str,
    pub client_id: &'static str,
    pub authorize_url: &'static str,
    pub token_url: &'static str,
    pub scope: &'static str,
    pub extra_auth: &'static [(&'static str, &'static str)],
    pub exchange_json: bool,
    pub include_state: bool,
    pub fixed_redirect: &'static str,
    pub conn_prefix: &'static str,
    pub display: &'static str,
}

const CONFIGS: &[PkceConfig] = &[
    PkceConfig {
        provider: "claude",
        client_id: "9d1c250a-e61b-44d9-88ed-5944d1962f5e",
        authorize_url: "https://claude.ai/oauth/authorize",
        token_url: "https://api.anthropic.com/v1/oauth/token",
        scope: "org:create_api_key user:profile user:inference",
        extra_auth: &[("code", "true")],
        exchange_json: true,
        include_state: true,
        fixed_redirect: "",
        conn_prefix: "claude-",
        display: "Claude",
    },
    PkceConfig {
        provider: "codex",
        client_id: "app_EMoamEEZ73f0CkXaXp7hrann",
        authorize_url: "https://auth.openai.com/oauth/authorize",
        token_url: "https://auth.openai.com/oauth/token",
        scope: "openid profile email offline_access",
        extra_auth: &[
            ("id_token_add_organizations", "true"),
            ("codex_cli_simplified_flow", "true"),
            ("originator", "codex_cli_rs"),
        ],
        exchange_json: false,
        include_state: false,
        fixed_redirect: "http://localhost:1455/auth/callback",
        conn_prefix: "cx-",
        display: "Codex",
    },
    PkceConfig {
        provider: "xai",
        client_id: "b1a00492-073a-47ea-816f-4c329264a828",
        authorize_url: "https://auth.x.ai/oauth2/authorize",
        token_url: "https://auth.x.ai/oauth2/token",
        scope: "openid profile email offline_access grok-cli:access api:access",
        extra_auth: &[("plan", "generic"), ("referrer", "cli-proxy-api")],
        exchange_json: false,
        include_state: false,
        fixed_redirect: "",
        conn_prefix: "xai-",
        display: "xAI",
    },
    PkceConfig {
        provider: "gitlab",
        client_id: "",
        authorize_url: "https://gitlab.com/oauth/authorize",
        token_url: "https://gitlab.com/oauth/token",
        scope: "api read_user",
        extra_auth: &[],
        exchange_json: false,
        include_state: false,
        fixed_redirect: "",
        conn_prefix: "gl-",
        display: "GitLab",
    },
];

#[must_use]
pub fn pkce_config(provider: &str) -> Option<&'static PkceConfig> {
    CONFIGS.iter().find(|cfg| cfg.provider == provider)
}

/// ToS-risk acknowledgement gate (mirrors Kiro/
/// Antigravity): every PKCE provider connect — authorize,
/// exchange, token import — must carry the dashboard
/// acknowledgement; a bare API caller gets the named
/// warning, not a silent connect. Default off.
#[must_use]
pub fn ack_required(provider: &str) -> bool {
    pkce_config(provider).is_some()
}

/// Named 403 body for a missing acknowledgement.
#[must_use]
pub fn ack_error(provider: &str) -> String {
    let display = pkce_config(provider).map_or(provider, |cfg| cfg.display);
    format!(
        "{display} routing through a third-party proxy may violate the \
         provider's terms; acknowledge the risk (tosAck) to connect. \
         Default off."
    )
}

/// Body acknowledgement (`tosAck` / `acknowledgeRisk`).
#[must_use]
pub fn ack_ok_map(map: &serde_json::Map<String, Value>) -> bool {
    map.get("tosAck").and_then(Value::as_bool) == Some(true)
        || map.get("acknowledgeRisk").and_then(Value::as_bool) == Some(true)
}

/// Query acknowledgement for the GET authorize leg
/// (`ack=1` / `tosAck=true`, Antigravity GET parity).
#[must_use]
pub fn ack_ok_query(get: &dyn Fn(&str) -> String) -> bool {
    get("ack") == "1" || get("tosAck") == "true" || get("acknowledgeRisk") == "true"
}

fn random_bytes(n: usize) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut buf = vec![0u8; n];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .ok()?;
    Some(buf)
}

/// Go `randomString`: alnum, modulo-mapped crypto bytes.
#[must_use]
pub fn random_string(n: usize) -> Option<String> {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    random_bytes(n).map(|bytes| {
        bytes
            .iter()
            .map(|b| LETTERS[usize::from(*b) % LETTERS.len()] as char)
            .collect()
    })
}

/// Go `pkceVerifier`: 48 random bytes, base64url no pad.
#[must_use]
pub fn pkce_verifier() -> Option<String> {
    random_bytes(48).map(|b| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b))
}

/// S256 challenge: base64url(sha256(verifier)), no pad.
#[must_use]
pub fn pkce_challenge(verifier: &str) -> String {
    let hex = router_core::sha256::hex_digest(verifier.as_bytes());
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Authority (`host[:port]`, bracketed `IPv6` allowed) with no
/// userinfo; port, when present, must be a usable u16.
pub(crate) fn valid_authority(authority: &str) -> bool {
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, tail)) = rest.split_once(']') else {
            return false;
        };
        match tail.strip_prefix(':') {
            Some(port) => (host, Some(port)),
            None if tail.is_empty() => (host, None),
            None => return false,
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') => (host, Some(port)),
            _ => (authority, None),
        }
    };
    !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | ':'))
        && port.is_none_or(|port| {
            !port.is_empty()
                && port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|port| port > 0)
        })
}

#[must_use]
pub fn valid_redirect_uri(value: &str) -> bool {
    if value.len() > 2048
        || value.contains(['#', '\\'])
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    let Some((scheme, rest)) = value.split_once("://") else {
        return false;
    };
    if !matches!(scheme, "http" | "https") {
        return false;
    }
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    valid_authority(authority)
}

pub(crate) fn encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

/// Authorize URL + UI shape (Go `HandlePKCEAuthorize`).
/// `host`/`scheme` derive the dashboard callback when no
/// valid explicit redirect rides along; fixed-redirect
/// providers (codex) always win. `GitLab` base/clientId
/// overrides apply; xAI nonce minted (OIDC discovery is a
/// named remainder: static endpoints are Go's fallback).
///
/// # Errors
/// `(status, message)`: invalid `GitLab` base/clientId (400)
/// or random source unavailable (500).
pub fn authorize_view(
    cfg: &PkceConfig,
    query: &dyn Fn(&str) -> String,
    scheme: &str,
    host: &str,
) -> Result<Value, (u16, String)> {
    let random_err = || (500, "random source unavailable".to_string());
    let redirect = if cfg.fixed_redirect.is_empty() {
        let explicit = query("redirect_uri");
        let explicit = explicit.trim();
        if valid_redirect_uri(explicit) {
            explicit.to_string()
        } else {
            format!("{scheme}://{host}/callback")
        }
    } else {
        cfg.fixed_redirect.to_string()
    };
    let state = {
        let given = query("state");
        if given.is_empty() {
            random_string(32).ok_or_else(random_err)?
        } else if given.len() > 512 {
            return Err((400, "state parameter too long".into()));
        } else {
            given
        }
    };
    let verifier = pkce_verifier().ok_or_else(random_err)?;
    let challenge = pkce_challenge(&verifier);
    let mut client_id = cfg.client_id.to_string();
    let mut authorize_url = cfg.authorize_url.to_string();
    if cfg.provider == "gitlab" {
        let base = gitlab_base(&query("baseUrl")).map_err(|e| (400, e))?;
        authorize_url = format!("{base}/oauth/authorize");
        let cid = query("clientId");
        if cid.trim().is_empty() {
            return Err((400, "missing clientId parameter".into()));
        }
        client_id = cid;
    }
    let nonce = if cfg.provider == "xai" {
        random_bytes(16)
            .map(|b| {
                b.iter().fold(String::new(), |mut out, byte| {
                    use std::fmt::Write as _;
                    let _ = write!(out, "{byte:02x}");
                    out
                })
            })
            .ok_or_else(random_err)?
    } else {
        String::new()
    };
    let mut params: Vec<(&str, String)> = vec![
        ("response_type", "code".into()),
        ("client_id", client_id.clone()),
        ("redirect_uri", redirect.clone()),
        ("scope", cfg.scope.into()),
        ("code_challenge", challenge.clone()),
        ("code_challenge_method", "S256".into()),
        ("state", state.clone()),
    ];
    if !nonce.is_empty() {
        params.push(("nonce", nonce.clone()));
    }
    for (key, value) in cfg.extra_auth {
        params.push((key, (*value).into()));
    }
    let qs = params
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let url = format!("{authorize_url}?{qs}");
    Ok(json!({
        "url": url, "authUrl": url, "state": state,
        "codeVerifier": verifier, "codeChallenge": challenge,
        "redirectUri": redirect,
        "flowType": "authorization_code_pkce",
        "provider": cfg.provider, "nonce": nonce,
    }))
}

/// `GitLab` base guard: https public, or http loopback only
/// (self-hosted/stub); metadata/private refused.
///
/// # Errors
/// Named refusal for invalid/blocked base URLs.
pub fn gitlab_base(raw: &str) -> Result<String, String> {
    let base = raw.trim().trim_end_matches('/');
    if base.is_empty() {
        return Ok("https://gitlab.com".into());
    }
    // No userinfo/query/fragment/backslash: the base is
    // concatenated into authorize/token URLs, so anything
    // that could smuggle a second authority or parameters
    // into that concatenation is refused outright.
    if base.len() > 2048
        || base.contains(['?', '#', '\\'])
        || base.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("Invalid URL format".into());
    }
    let Some((_, rest)) = base.split_once("://") else {
        return Err("Invalid URL format".into());
    };
    let authority = rest.split('/').next().unwrap_or_default();
    if !valid_authority(authority) {
        return Err("Invalid URL format".into());
    }
    let Some(host) = crate::dashboard::stub::http_url_host(base) else {
        return Err("Invalid URL format".into());
    };
    if crate::dashboard::stub::is_cloud_metadata_host(&host) {
        return Err("URL not allowed".into());
    }
    let loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1");
    if base.starts_with("https://") {
        if crate::dashboard::stub::is_private_host(&host) && !loopback {
            return Err("URL not allowed".into());
        }
        Ok(base.to_string())
    } else if base.starts_with("http://") && loopback {
        Ok(base.to_string())
    } else {
        Err("URL not allowed".into())
    }
}

/// Resolved token-exchange request (pure; handler sends).
#[derive(Debug)]
pub struct Exchange {
    pub provider: &'static str,
    pub token_url: String,
    pub json_body: bool,
    pub fields: Vec<(&'static str, String)>,
    pub name: String,
    pub display: &'static str,
    pub conn_prefix: &'static str,
    /// Resolved client id (embedded, or `GitLab` operator
    /// pair) — persisted sealed for the refresh grant.
    pub client_id: String,
    pub client_secret: String,
    /// `GitLab` base (empty for embedded providers);
    /// refresh/userinfo derive their URLs from it.
    pub base_url: String,
}

/// # Errors
/// `(status, message)` validation failure.
pub fn resolve_exchange(
    body: &serde_json::Map<String, Value>,
    scheme: &str,
    host: &str,
) -> Result<Exchange, (u16, String)> {
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let provider = text("provider");
    if provider == "chatgpt" {
        // SIWC loopback flow is a named O3 remainder, never
        // a bare unsupported-provider 400 the UI cannot read.
        return Err((501, OAUTH_GAP.into()));
    }
    let Some(cfg) = pkce_config(&provider) else {
        return Err((
            400,
            "unsupported provider (want claude|codex|xai|gitlab)".into(),
        ));
    };
    for (key, cap) in [
        ("code", 8192),
        ("codeVerifier", 512),
        ("state", 512),
        ("name", 256),
        ("clientId", 512),
        ("clientSecret", 512),
    ] {
        if text(key).len() > cap {
            return Err((400, format!("{key} parameter too long")));
        }
    }
    let code = text("code");
    let code = code.split('#').next().unwrap_or_default().to_string();
    if code.is_empty() {
        return Err((400, "missing code parameter".into()));
    }
    let verifier = text("codeVerifier");
    if verifier.is_empty() {
        return Err((400, "missing codeVerifier parameter".into()));
    }
    let redirect = if cfg.fixed_redirect.is_empty() {
        let given = [text("redirectUri"), text("redirect_uri")]
            .into_iter()
            .find(|v| !v.trim().is_empty());
        match given {
            Some(given) if valid_redirect_uri(given.trim()) => given.trim().to_string(),
            Some(_) => return Err((400, "invalid redirectUri parameter".into())),
            None => format!("{scheme}://{host}/callback"),
        }
    } else {
        cfg.fixed_redirect.to_string()
    };
    let mut client_id = cfg.client_id.to_string();
    let mut token_url = cfg.token_url.to_string();
    let mut base_url = String::new();
    if cfg.provider == "gitlab" {
        let base = gitlab_base(&text("baseUrl")).map_err(|e| (400, e))?;
        token_url = format!("{base}/oauth/token");
        let cid = text("clientId");
        if cid.trim().is_empty() {
            return Err((400, "missing clientId parameter".into()));
        }
        client_id = cid;
        base_url = base;
    }
    let mut fields = vec![
        ("grant_type", "authorization_code".into()),
        ("client_id", client_id.clone()),
        ("code", code),
        ("redirect_uri", redirect),
        ("code_verifier", verifier),
    ];
    if cfg.include_state {
        fields.push(("state", text("state")));
    }
    let secret = text("clientSecret");
    if !secret.is_empty() && !cfg.exchange_json {
        fields.push(("client_secret", secret.clone()));
    }
    Ok(Exchange {
        provider: cfg.provider,
        token_url,
        json_body: cfg.exchange_json,
        fields,
        name: text("name"),
        display: cfg.display,
        conn_prefix: cfg.conn_prefix,
        client_id,
        // Only the operator-pair provider persists a
        // secret; embedded clients have none to store.
        client_secret: if cfg.provider == "gitlab" {
            secret
        } else {
            String::new()
        },
        base_url,
    })
}

impl Exchange {
    #[must_use]
    pub fn body(&self) -> (String, &'static str) {
        if self.json_body {
            let map: serde_json::Map<String, Value> = self
                .fields
                .iter()
                .map(|(k, v)| ((*k).to_string(), json!(v)))
                .collect();
            (Value::Object(map).to_string(), "application/json")
        } else {
            (
                self.fields
                    .iter()
                    .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
                    .collect::<Vec<_>>()
                    .join("&"),
                "application/x-www-form-urlencoded",
            )
        }
    }
}

/// Token endpoint reply, normalized.
#[derive(Debug, Default)]
pub struct Tokens {
    pub access: String,
    pub refresh: String,
    pub expires_in: i64,
    pub id_token: String,
}

/// # Errors
/// `(502, message)` token-endpoint failure.
pub fn parse_tokens(status: u16, raw: &str, token_url: &str) -> Result<Tokens, (u16, String)> {
    parse_tokens_named(status, raw, token_url, "token exchange")
}

/// [`parse_tokens`] with the grant named in errors
/// (refresh must not report an exchange failure).
///
/// # Errors
/// `(502, message)` token-endpoint failure.
pub fn parse_tokens_named(
    status: u16,
    raw: &str,
    token_url: &str,
    grant: &str,
) -> Result<Tokens, (u16, String)> {
    if raw.len() > 64 << 10 {
        return Err((502, "token response too large".into()));
    }
    // Char-boundary-safe cap: a multibyte body crossing the
    // byte cap must shape an error, never panic the handler.
    let mut cap = raw.len().min(8 << 10);
    while cap > 0 && !raw.is_char_boundary(cap) {
        cap -= 1;
    }
    let capped = &raw[..cap];
    if status != 200 {
        let detail = serde_json::from_str::<Value>(capped).ok().and_then(|v| {
            let get = |k: &str| {
                v.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let (err, desc) = (get("error"), {
                let d = get("error_description");
                if d.is_empty() { get("message") } else { d }
            });
            if !desc.is_empty() && !err.is_empty() && err != desc {
                Some(format!("{desc} ({err})"))
            } else if !desc.is_empty() {
                Some(desc)
            } else if !err.is_empty() {
                Some(err)
            } else {
                None
            }
        });
        let detail = detail.unwrap_or_else(|| {
            let host = crate::dashboard::stub::http_url_host(token_url)
                .unwrap_or_else(|| token_url.to_string());
            format!(
                "non-JSON body from {host}: a proxy or CDN between this host and \
                 the provider failed the request — check this host's egress proxy"
            )
        });
        let detail: String = detail.split_whitespace().collect::<Vec<_>>().join(" ");
        let detail = detail.chars().take(300).collect::<String>();
        return Err((502, format!("{grant} returned status {status}: {detail}")));
    }
    let value: Value = serde_json::from_str(raw)
        .map_err(|_| (502, "failed to decode token response".to_string()))?;
    let get = |k: &str| {
        value
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let access = get("access_token");
    if access.is_empty() {
        return Err((502, "missing access_token in token response".into()));
    }
    if access.len() > 8192 || get("refresh_token").len() > 8192 {
        return Err((502, "token response too large".into()));
    }
    Ok(Tokens {
        access,
        refresh: get("refresh_token"),
        // Clamp: a hostile/huge expires_in must not overflow
        // the expiry arithmetic downstream.
        expires_in: value
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 10 * 365 * 24 * 60 * 60),
        id_token: get("id_token"),
    })
}

fn jwt_payload(id_token: &str) -> Option<Value> {
    let payload = id_token.split('.').nth(1)?;
    if payload.len() > 16 << 10 {
        return None;
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    serde_json::from_slice::<Value>(&bytes).ok()
}

/// Email claim from an `id_token` payload (unverified, display
/// only — Go `extractEmailFromJWT` parity).
#[must_use]
pub fn jwt_email(id_token: &str) -> String {
    jwt_payload(id_token)
        .and_then(|v| v.get("email").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

/// Codex account claims from an `id_token` payload
/// (unverified; routing identity only, never a credential):
/// `chatgpt_account_id` + `chatgpt_plan_type` under the
/// `https://api.openai.com/auth` claim. Either may be
/// empty when the claim omits it.
#[must_use]
pub fn codex_claims(id_token: &str) -> (String, String) {
    let clean = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .filter(|v| {
                !v.is_empty()
                    && v.len() <= 256
                    && !v.chars().any(|c| c.is_whitespace() || c.is_control())
            })
            .unwrap_or_default()
            .to_string()
    };
    let auth = jwt_payload(id_token)
        .and_then(|v| v.get("https://api.openai.com/auth").cloned())
        .unwrap_or(Value::Null);
    (
        clean(auth.get("chatgpt_account_id")),
        clean(auth.get("chatgpt_plan_type")),
    )
}

/// Merge Codex claims into the sealed provider-data blob,
/// preserving unrelated keys. `None` when the token
/// carries no claims or nothing changed (caller then
/// keeps the stored blob untouched).
#[must_use]
pub fn merge_codex_data(existing: &str, id_token: &str) -> Option<String> {
    let (account_id, plan_type) = codex_claims(id_token);
    if account_id.is_empty() && plan_type.is_empty() {
        return None;
    }
    let mut data = serde_json::from_str::<Value>(existing)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let mut changed = false;
    for (key, value) in [
        ("chatgptAccountId", account_id),
        ("chatgptPlanType", plan_type),
    ] {
        if !value.is_empty() && data.get(key).and_then(Value::as_str) != Some(value.as_str()) {
            data.insert(key.into(), json!(value));
            changed = true;
        }
    }
    changed.then(|| Value::Object(data).to_string())
}

// ---------- callback relay (Go callback.go bounds) ----------

const RELAY_TTL_MS: i64 = 5 * 60 * 1000;
const RELAY_MAX: usize = 64;
const RELAY_MAX_LEN: usize = 4096;

#[derive(Clone)]
pub struct RelayEntry {
    pub raw: String,
    pub error: String,
    pub error_desc: String,
    at_ms: i64,
}

#[derive(Default)]
pub struct Relay {
    entries: Mutex<HashMap<String, RelayEntry>>,
}

impl Relay {
    pub fn record(&self, state: &str, raw: &str, error: &str, desc: &str, now_ms: i64) {
        if state.is_empty() || (raw.is_empty() && error.is_empty()) {
            return;
        }
        if [state, raw, error, desc]
            .iter()
            .any(|v| v.len() > RELAY_MAX_LEN)
        {
            return;
        }
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        entries.retain(|_, e| now_ms - e.at_ms <= RELAY_TTL_MS);
        if !entries.contains_key(state)
            && entries.len() >= RELAY_MAX
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, e)| e.at_ms)
                .map(|(k, _)| k.clone())
        {
            entries.remove(&oldest);
        }
        entries.insert(
            state.to_string(),
            RelayEntry {
                raw: raw.into(),
                error: error.into(),
                error_desc: desc.into(),
                at_ms: now_ms,
            },
        );
    }

    pub fn take(&self, state: &str, now_ms: i64) -> Option<RelayEntry> {
        let mut entries = self.entries.lock().ok()?;
        entries.retain(|_, e| now_ms - e.at_ms <= RELAY_TTL_MS);
        entries.remove(state)
    }
}

#[cfg(test)]
mod tests;

/// Per-connection refresh outcome registry (U10): last
/// success/failure so UI can show reconnect-required
/// instead of silent 401 fallback. In-memory only.
static REFRESH_STATUS: Mutex<Option<HashMap<String, Value>>> = Mutex::new(None);

pub fn record_refresh_status(connection_id: &str, ok: bool, detail: &str) {
    if let Ok(mut guard) = REFRESH_STATUS.lock() {
        let map = guard.get_or_insert_with(HashMap::new);
        map.insert(
            connection_id.to_string(),
            json!({
                "connectionId": connection_id,
                "state": if ok { "ok" } else { "reconnect_required" },
                "detail": detail.chars().take(200).collect::<String>(),
            }),
        );
    }
}

#[must_use]
pub fn refresh_status_json() -> Value {
    let rows: Vec<Value> = REFRESH_STATUS
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|m| m.values().cloned().collect()))
        .unwrap_or_default();
    json!({"connections": rows})
}

/// Canonical provider id: `AntigravityCLI` is
/// `antigravity-cli` everywhere; legacy stored
/// `antigravity` rows and the `ag` model prefix fold to it.
#[must_use]
pub fn canonical_provider(id: &str) -> &str {
    match id {
        "antigravity" | "ag" | "agy" => "antigravity-cli",
        other => other,
    }
}
