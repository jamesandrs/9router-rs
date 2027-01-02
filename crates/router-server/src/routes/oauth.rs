//! `OAuth` core routes (O1): PKCE authorize/exchange,
//! callback-result relay, generic token import; every
//! other `/api/oauth/*` flow is a named 501 (O2/O3).
//! PKCE connects are ToS-ack gated (Kiro/Antigravity
//! parity); exchange/import backfill claude/gitlab
//! email best-effort after storing.

use std::sync::OnceLock;

use crate::oauth::{self, Relay};
use crate::providers::oauth::OAuthImport;
use crate::{HttpRequest, Response, State, Value, json, now_ms, reply_response, web};

fn relay() -> &'static Relay {
    static RELAY: OnceLock<Relay> = OnceLock::new();
    RELAY.get_or_init(Relay::default)
}

fn json_response(status: u16, body: &Value) -> Response {
    reply_response(
        status,
        Some("application/json"),
        body.to_string().into_bytes(),
    )
}

fn error_response(status: u16, message: &str) -> Response {
    json_response(status, &json!({ "error": { "message": message } }))
}

fn scheme_host(req: &HttpRequest) -> (String, String) {
    let header = |name: &str| {
        req.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .split(',')
            .next()
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    // Forwarded headers only from a loopback reverse proxy
    // (cookie_secure pattern): a LAN peer must not steer the
    // dashboard callback authority.
    let trusted_proxy = req
        .peer_addr()
        .is_some_and(|addr| crate::keys::is_loopback(addr.ip()));
    let proto = if trusted_proxy {
        header("x-forwarded-proto").to_ascii_lowercase()
    } else {
        String::new()
    };
    let scheme = if matches!(proto.as_str(), "http" | "https") {
        proto
    } else {
        "http".into()
    };
    let forwarded = if trusted_proxy {
        header("x-forwarded-host")
    } else {
        String::new()
    };
    let host = if forwarded.is_empty() {
        req.connection_info().host().to_string()
    } else {
        forwarded
    };
    (
        scheme,
        if oauth::valid_authority(&host) {
            host
        } else {
            "localhost:8080".into()
        },
    )
}

/// `GET /api/oauth/pkce/authorize?provider=…`
pub(crate) async fn api_oauth_pkce_authorize(req: HttpRequest) -> Response {
    let query = req.query_string().to_string();
    let get = |key: &str| crate::dashboard::query_get(Some(&query), key);
    let provider = get("provider");
    if provider == "chatgpt" {
        return error_response(501, oauth::OAUTH_GAP);
    }
    if let Some(gap) = oauth::shell_gap(&provider) {
        return error_response(501, &gap);
    }
    let Some(cfg) = oauth::pkce_config(&provider) else {
        return error_response(400, "unsupported provider (want claude|codex|xai|gitlab)");
    };
    if !oauth::ack_ok_query(&get) {
        return error_response(403, &oauth::ack_error(&provider));
    }
    let (scheme, host) = scheme_host(&req);
    match oauth::authorize_view(cfg, &get, &scheme, &host) {
        Ok(view) => json_response(200, &view),
        Err((status, message)) => error_response(status, &message),
    }
}

/// `POST /api/oauth/pkce/exchange`
pub(crate) async fn api_oauth_pkce_exchange(
    State(state): State,
    req: HttpRequest,
    body: String,
) -> Response {
    let payload = body_map(&body);
    let (scheme, host) = scheme_host(&req);
    let exchange = match oauth::resolve_exchange(&payload, &scheme, &host) {
        Ok(exchange) => exchange,
        Err((status, message)) => return error_response(status, &message),
    };
    if let Some(gap) = oauth::shell_gap(exchange.provider) {
        return error_response(501, &gap);
    }
    if !ack_ok(&payload) {
        return error_response(403, &oauth::ack_error(exchange.provider));
    }
    // Loopback stub seam (refresh parity): local smoke
    // only, env-gated to loopback http.
    let token_url = oauth::refresh::stub_base().map_or_else(
        || exchange.token_url.clone(),
        |base| format!("{base}/{}/token", exchange.provider),
    );
    // Custom GitLab base: DNS answers must clear the same
    // metadata/private rule as the literal host (rebinding
    // recheck; TOCTOU bound documented in providers).
    // Loopback http bases are the named self-hosted/stub
    // exception and skip it.
    if exchange.provider == "gitlab" && token_url.starts_with("https://") {
        let host = crate::dashboard::stub::http_url_host(&token_url).unwrap_or_default();
        if !matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1")
            && let Err(message) =
                crate::providers::check_base_url_dns(&token_url, false, false).await
        {
            return error_response(400, &message);
        }
    }
    let (request_body, content_type) = exchange.body();
    let tokens = match send_exchange(&token_url, request_body, content_type).await {
        Ok(tokens) => tokens,
        Err(response) => return *response,
    };
    let email = oauth::jwt_email(&tokens.id_token);
    let name = if exchange.name.is_empty() {
        if email.is_empty() {
            exchange.display.to_string()
        } else {
            email.clone()
        }
    } else {
        exchange.name.clone()
    };
    let expires_at_ms = if tokens.expires_in > 0 {
        now_ms().saturating_add(tokens.expires_in.saturating_mul(1000))
    } else {
        0
    };
    // Sealed provider data: Codex account claims, GitLab
    // operator client pair + base for refresh/userinfo.
    let data = oauth::refresh::connection_data(
        exchange.provider,
        &tokens.id_token,
        &exchange.client_id,
        &exchange.client_secret,
        &exchange.base_url,
    );
    let stored = store_import(
        &state,
        &OAuthImport {
            id_prefix: exchange.conn_prefix,
            provider: exchange.provider,
            auth_type: "oauth",
            name: &name,
            access: &tokens.access,
            refresh: &tokens.refresh,
            email: &email,
            machine_id: "",
            expires_at_ms,
            data: &data,
        },
    );
    match stored {
        Ok(id) => {
            // Claude/GitLab carry no id_token email:
            // best-effort userinfo backfill, fill-only,
            // never fails the exchange.
            let email = if email.is_empty() {
                backfill_stored_email(&state, &id).await.unwrap_or(email)
            } else {
                email
            };
            json_response(
                200,
                &json!({
                    "status": "authorized", "id": id, "connectionId": id,
                    "provider": exchange.provider, "name": name, "email": email,
                }),
            )
        }
        Err(response) => *response,
    }
}

/// Send the authorization-code grant: no redirect/proxy,
/// bounded body, 15s timeout.
async fn send_exchange(
    token_url: &str,
    request_body: String,
    content_type: &str,
) -> Result<oauth::Tokens, Box<Response>> {
    let Ok(client) = wreq::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .connect_timeout(std::time::Duration::from_secs(10))
        .redirect(wreq::redirect::Policy::none())
        .no_proxy()
        .build()
    else {
        return Err(Box::new(error_response(
            502,
            "token exchange client unavailable",
        )));
    };
    let sent = client
        .post(token_url)
        .header("content-type", content_type)
        .header("accept", "application/json")
        .body(request_body)
        .send()
        .await;
    let response = match sent {
        Ok(response) => response,
        Err(_error) => {
            // Host only: the full token URL can carry a
            // self-hosted base path the error need not echo.
            let host = crate::dashboard::stub::http_url_host(token_url)
                .unwrap_or_else(|| "provider".into());
            return Err(Box::new(error_response(
                502,
                &format!("token exchange to {host} failed"),
            )));
        }
    };
    let status = response.status().as_u16();
    if response
        .content_length()
        .is_some_and(|length| length > 64 << 10)
    {
        return Err(Box::new(error_response(502, "token response too large")));
    }
    let raw = match response.text().await {
        Ok(raw) if raw.len() <= 64 << 10 => raw,
        Ok(_) => return Err(Box::new(error_response(502, "token response too large"))),
        Err(_) => {
            return Err(Box::new(error_response(
                502,
                "failed to read token response",
            )));
        }
    };
    oauth::parse_tokens(status, &raw, token_url)
        .map_err(|(status, message)| Box::new(error_response(status, &message)))
}

fn store_import(
    state: &crate::AppState,
    import: &OAuthImport<'_>,
) -> Result<String, Box<Response>> {
    let Ok(mut guard) = state.providers.lock() else {
        return Err(Box::new(error_response(500, "providers store unavailable")));
    };
    let Some(store) = guard.as_mut() else {
        let message = state
            .providers_error
            .clone()
            .unwrap_or_else(|| "providers store unavailable".into());
        return Err(Box::new(error_response(500, &message)));
    };
    store
        .import_oauth(import, now_ms())
        .map_err(|error| Box::new(json_response(error.status, &error.body)))
}

/// Load a just-stored connection and backfill its email
/// from userinfo (claude/gitlab); `None` keeps the
/// caller's empty email. Best-effort throughout.
async fn backfill_stored_email(state: &crate::AppState, id: &str) -> Option<String> {
    let creds = {
        let guard = state.providers.lock().ok()?;
        guard.as_ref()?.oauth_credentials(id).ok().flatten()?
    };
    oauth::backfill_email(state, &creds).await
}

/// Optional import identity/refresh material: `id_token`
/// claims (codex account id/plan, email), `GitLab`
/// operator client pair + base, known expiry. All sealed
/// or fill-only downstream; absent = previous behavior.
/// Returns (email, sealed data, `expires_at_ms`).
fn import_identity(
    provider: &str,
    payload: &serde_json::Map<String, Value>,
) -> Result<(String, String, i64), Box<Response>> {
    let text = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    // Optional identity/refresh material: id_token claims
    // (codex account id/plan, email), GitLab operator
    // client pair + base, known expiry. All sealed or
    // fill-only downstream; absent = previous behavior.
    let id_token = text("idToken");
    let email = {
        let given = text("email");
        let email = if given.contains('@') {
            given
        } else {
            oauth::jwt_email(&id_token)
        };
        if email.contains('@') {
            email
        } else {
            String::new()
        }
    };
    let base_url = if provider == "gitlab" && !text("baseUrl").is_empty() {
        match oauth::gitlab_base(&text("baseUrl")) {
            Ok(base) => base,
            Err(message) => return Err(Box::new(error_response(400, &message))),
        }
    } else {
        String::new()
    };
    let data = oauth::refresh::connection_data(
        provider,
        &id_token,
        &text("clientId"),
        &text("clientSecret"),
        &base_url,
    );
    let expires_at_ms = payload
        .get("expiresAtMs")
        .and_then(Value::as_i64)
        .filter(|expiry| *expiry > 0)
        .map_or(0, |expiry| {
            expiry.min(now_ms() + 10 * 365 * 24 * 60 * 60 * 1000)
        });
    Ok((email, data, expires_at_ms))
}

/// `POST /api/oauth/{provider}/import` (Go `HandleOAuthImport`).
pub(crate) async fn api_oauth_import(
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    let provider = path.into_inner();
    let slug_ok = !provider.is_empty()
        && provider.len() <= 64
        && provider
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !provider.starts_with('-')
        && !provider.ends_with('-');
    if !slug_ok {
        return error_response(400, "invalid provider");
    }
    let payload: serde_json::Map<String, Value> = match serde_json::from_str::<Value>(&body) {
        Ok(Value::Object(map)) => map,
        _ => return error_response(400, "invalid JSON body"),
    };
    let text = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    // PKCE providers are ack-gated on import too; other
    // providers keep the generic ungated import.
    if oauth::ack_required(&provider) && !ack_ok(&payload) {
        return error_response(403, &oauth::ack_error(&provider));
    }
    for (key, cap) in [
        ("accessToken", 8192),
        ("apiKey", 8192),
        ("refreshToken", 8192),
        ("name", 256),
        ("machineId", 256),
        ("idToken", 8192),
        ("email", 320),
        ("clientId", 512),
        ("clientSecret", 512),
        ("baseUrl", 2048),
    ] {
        if text(key).len() > cap {
            return error_response(400, &format!("{key} parameter too long"));
        }
    }
    let (credential, auth_type) = {
        let access = text("accessToken");
        if access.is_empty() {
            (text("apiKey"), "apikey")
        } else {
            (access, "oauth")
        }
    };
    if credential.is_empty() {
        return error_response(400, "missing accessToken or apiKey");
    }
    let name = {
        let given = text("name");
        if given.is_empty() {
            format!("{provider} import")
        } else {
            given
        }
    };
    let refresh = text("refreshToken");
    let machine_id = text("machineId");
    let (email, data, expires_at_ms) = match import_identity(&provider, &payload) {
        Ok(identity) => identity,
        Err(response) => return *response,
    };
    match store_import(
        &state,
        &OAuthImport {
            id_prefix: &provider,
            provider: &provider,
            auth_type,
            name: &name,
            access: &credential,
            refresh: &refresh,
            email: &email,
            machine_id: &machine_id,
            expires_at_ms,
            data: &data,
        },
    ) {
        Ok(id) => {
            let email = if email.is_empty() && auth_type == "oauth" {
                backfill_stored_email(&state, &id).await.unwrap_or(email)
            } else {
                email
            };
            json_response(
                200,
                &json!({
                    "success": true, "id": id, "provider": provider,
                    "name": name, "connection": id, "email": email
                }),
            )
        }
        Err(response) => *response,
    }
}

/// `GET /api/oauth/callback-result?state=…` (pop-once).
pub(crate) async fn api_oauth_callback_result(req: HttpRequest) -> Response {
    let state = crate::dashboard::query_get(Some(req.query_string()), "state");
    let state = state.trim();
    if state.is_empty() {
        return error_response(400, "missing state");
    }
    match relay().take(state, now_ms()) {
        Some(entry) => json_response(
            200,
            &json!({
                "found": true, "state": state, "raw": entry.raw,
                "error": entry.error, "errorDesc": entry.error_desc,
            }),
        ),
        None => json_response(200, &json!({ "found": false })),
    }
}

/// Record a `/callback` hit into the relay (called by the
/// SPA callback route when `OAuth` params ride along).
pub(crate) fn record_callback(query: &str) {
    let get = |key: &str| crate::dashboard::query_get(Some(query), key);
    let state = get("state");
    let raw = [
        "code",
        "access_token",
        "token",
        "refreshToken",
        "refresh_token",
    ]
    .iter()
    .map(|key| get(key))
    .find(|value| !value.is_empty())
    .unwrap_or_default();
    relay().record(
        &state,
        &raw,
        &get("error"),
        &get("error_description"),
        now_ms(),
    );
}

/// Every other `OAuth` flow: named 501, never bare 404.
pub(crate) async fn api_oauth_gap() -> Response {
    error_response(501, oauth::OAUTH_GAP)
}

/// `OAuth` rows merged into `/api/connections`.
pub(crate) fn oauth_connection_rows(state: &crate::AppState) -> Vec<Value> {
    let Ok(guard) = state.providers.lock() else {
        return Vec::new();
    };
    guard
        .as_ref()
        .and_then(|store| store.oauth_rows(now_ms()).ok())
        .unwrap_or_default()
        .into_iter()
        // Removed-provider rows drop from views (never
        // dial; delete/revoke by id still works).
        .filter(|row| {
            !matches!(
                row["provider"].as_str(),
                Some("codebuddy-cn" | "codebuddy-intl")
            )
        })
        .collect()
}

fn body_map(body: &str) -> serde_json::Map<String, Value> {
    match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    }
}

fn body_text(map: &serde_json::Map<String, Value>, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| map.get(*key).and_then(Value::as_str))
        .unwrap_or_default()
        .to_string()
}

/// ToS-risk acknowledgement gate (O2): Kiro connect calls
/// must carry the dashboard acknowledgement; a bare API
/// caller gets the warning, not a silent connect.
fn ack_ok(map: &serde_json::Map<String, Value>) -> bool {
    oauth::ack_ok_map(map)
}

const KIRO_ACK_ERROR: &str = "Kiro is a proprietary AWS product and routing it     through a third-party proxy may violate its terms; acknowledge the risk     (tosAck) to connect. Default off.";

fn kiro_result(result: Result<Value, (u16, String)>) -> Response {
    match result {
        Ok(view) => json_response(200, &view),
        Err((status, message)) => error_response(status, &message),
    }
}

/// `POST /api/oauth/device/start` (Kiro, `MiniMax` Code,
/// Qoder; other providers named 501).
pub(crate) async fn api_oauth_device_start(body: String) -> Response {
    let map = body_map(&body);
    let provider = body_text(&map, &["provider"]);
    if crate::checkin::MINIMAX_PROVIDERS.contains(&provider.as_str()) {
        if !ack_ok(&map) {
            return error_response(
                403,
                "MiniMax Code is a proprietary MiniMax product and routing it \
                 through a third-party proxy may violate its terms; acknowledge \
                 the risk (tosAck) to connect. Default off.",
            );
        }
        return kiro_result(crate::checkin::minimax_device_start(&provider).await);
    }
    if crate::qoder::PROVIDERS.contains(&provider.as_str()) {
        return kiro_result(crate::qoder::device_start(&provider));
    }
    if crate::buddy::is_provider(&provider) {
        return kiro_result(crate::buddy::auth::device_start(&provider).await);
    }
    if provider != "kiro" {
        return error_response(501, oauth::OAUTH_GAP);
    }
    if !ack_ok(&map) {
        return error_response(403, KIRO_ACK_ERROR);
    }
    kiro_result(
        crate::kiro::device_start(
            &body_text(&map, &["authMethod"]),
            &body_text(&map, &["startUrl"]),
            &body_text(&map, &["region"]),
        )
        .await,
    )
}

/// `POST /api/oauth/device/poll` (Kiro, `MiniMax` Code, Qoder).
pub(crate) async fn api_oauth_device_poll(State(state): State, body: String) -> Response {
    let map = body_map(&body);
    let session = body_text(&map, &["session", "deviceCode", "device_code"]);
    if crate::checkin::MINIMAX_PROVIDERS.contains(&body_text(&map, &["provider"]).as_str()) {
        return kiro_result(crate::checkin::minimax_device_poll(&state, &session).await);
    }
    if crate::qoder::PROVIDERS.contains(&body_text(&map, &["provider"]).as_str()) {
        return kiro_result(crate::qoder::device_poll(&state, &session).await);
    }
    if crate::buddy::is_provider(&body_text(&map, &["provider"])) {
        return kiro_result(crate::buddy::auth::device_poll(&state, &session).await);
    }
    if body_text(&map, &["provider"]) != "kiro" {
        return error_response(501, oauth::OAUTH_GAP);
    }
    kiro_result(crate::kiro::device_poll(&state, &session).await)
}

/// `POST /api/oauth/kiro/import` (refresh-token import).
pub(crate) async fn api_kiro_import(State(state): State, body: String) -> Response {
    let map = body_map(&body);
    if !ack_ok(&map) {
        return error_response(403, KIRO_ACK_ERROR);
    }
    kiro_result(
        crate::kiro::import_refresh(
            &state,
            &body_text(&map, &["refreshToken", "token"]),
            &body_text(&map, &["region"]),
        )
        .await,
    )
}

/// `POST /api/oauth/kiro/api-key`.
pub(crate) async fn api_kiro_api_key(State(state): State, body: String) -> Response {
    let map = body_map(&body);
    if !ack_ok(&map) {
        return error_response(403, KIRO_ACK_ERROR);
    }
    kiro_result(
        crate::kiro::api_key_connect(
            &state,
            &body_text(&map, &["apiKey", "key"]),
            &body_text(&map, &["region"]),
        )
        .await,
    )
}

/// `GET /api/oauth/kiro/social-authorize?provider=…`.
pub(crate) async fn api_kiro_social_authorize(req: HttpRequest) -> Response {
    let provider = crate::dashboard::query_get(Some(req.query_string()), "provider");
    kiro_result(crate::kiro::social_authorize(&provider).await)
}

/// `POST /api/oauth/kiro/social-exchange`.
pub(crate) async fn api_kiro_social_exchange(State(state): State, body: String) -> Response {
    let map = body_map(&body);
    if !ack_ok(&map) {
        return error_response(403, KIRO_ACK_ERROR);
    }
    let device = body_text(&map, &["deviceCode", "session"]);
    if !device.is_empty() && body_text(&map, &["code"]).is_empty() {
        return kiro_result(
            crate::kiro::social_poll(&state, &device, &body_text(&map, &["state"])).await,
        );
    }
    kiro_result(
        crate::kiro::social_exchange(
            &state,
            &body_text(&map, &["code"]),
            &body_text(&map, &["codeVerifier", "verifier"]),
            &body_text(&map, &["provider"]),
            &body_text(&map, &["state"]),
        )
        .await,
    )
}

/// `GET /api/oauth/kiro/usage` (credits quota).
pub(crate) async fn api_kiro_usage(State(state): State) -> Response {
    match crate::kiro::usage(&state).await {
        Ok(view) => json_response(200, &view),
        Err(message) => error_response(502, &message),
    }
}

const AG_ACK_ERROR: &str = "Antigravity is a proprietary Google product and routing it \
    through a third-party proxy may violate its terms; acknowledge the risk \
    (tosAck) to connect. Default off.";

/// `GET /api/oauth/antigravity/authorize?redirect_uri=…&ack=1`
pub(crate) async fn api_antigravity_authorize(req: HttpRequest) -> Response {
    let query = req.query_string().to_string();
    let get = |key: &str| crate::dashboard::query_get(Some(&query), key);
    if get("ack") != "1" && get("tosAck") != "true" {
        return error_response(403, AG_ACK_ERROR);
    }
    kiro_result(crate::antigravity::authorize(&get("redirect_uri")))
}

/// `POST /api/oauth/antigravity/authorize` — dialog-supplied
/// client pair in body (never query), ack-gated.
pub(crate) async fn api_antigravity_authorize_post(body: String) -> Response {
    let map = body_map(&body);
    if !ack_ok(&map) {
        return error_response(403, AG_ACK_ERROR);
    }
    kiro_result(crate::antigravity::authorize_with(
        &body_text(&map, &["redirectUri", "redirect_uri"]),
        &body_text(&map, &["clientId"]),
        &body_text(&map, &["clientSecret"]),
        &body_text(&map, &["projectId", "project"]),
    ))
}

/// `POST /api/oauth/antigravity/exchange`
pub(crate) async fn api_antigravity_exchange(State(state): State, body: String) -> Response {
    let map = body_map(&body);
    if !ack_ok(&map) {
        return error_response(403, AG_ACK_ERROR);
    }
    kiro_result(
        crate::antigravity::exchange(
            &state,
            &body_text(&map, &["code"]),
            &body_text(&map, &["redirectUri", "redirect_uri"]),
            &body_text(&map, &["state"]),
        )
        .await,
    )
}

/// `POST /api/oauth/antigravity/import` (refresh + client pair)
pub(crate) async fn api_antigravity_import(State(state): State, body: String) -> Response {
    let map = body_map(&body);
    if !ack_ok(&map) {
        return error_response(403, AG_ACK_ERROR);
    }
    kiro_result(
        crate::antigravity::import_refresh(
            &state,
            &body_text(&map, &["refreshToken", "token"]),
            &body_text(&map, &["clientId"]),
            &body_text(&map, &["clientSecret"]),
            &body_text(&map, &["projectId", "project"]),
        )
        .await,
    )
}

/// `POST /api/oauth/antigravity/project` — manual project
/// id on an existing connection (onboard 429 escape).
pub(crate) async fn api_antigravity_project(State(state): State, body: String) -> Response {
    let map = body_map(&body);
    if !ack_ok(&map) {
        return error_response(403, AG_ACK_ERROR);
    }
    kiro_result(crate::antigravity::set_project(
        &state,
        &body_text(&map, &["connectionId", "id"]),
        &body_text(&map, &["projectId", "project"]),
    ))
}

/// `GET /api/oauth/antigravity/usage` (5h/weekly quota)
pub(crate) async fn api_antigravity_usage(State(state): State) -> Response {
    match crate::antigravity::usage(&state).await {
        Ok(view) => json_response(200, &view),
        Err(message) => error_response(502, &message),
    }
}

/// `POST /api/oauth/revoke` — best-effort upstream revoke
/// (Google token revoke for `Antigravity`), then local
/// sealed row delete. Local delete always runs.
pub(crate) async fn api_oauth_revoke(State(state): State, body: String) -> Response {
    let map = body_map(&body);
    let id = body_text(&map, &["connectionId", "id"]);
    if id.is_empty() {
        return error_response(400, "connectionId required");
    }
    let (provider, token) = {
        let Ok(guard) = state.providers.lock() else {
            return error_response(503, "providers store unavailable");
        };
        let Some(store) = guard.as_ref() else {
            return error_response(503, "providers store unavailable");
        };
        let provider = store.oauth_provider(&id).ok().flatten().unwrap_or_default();
        let token = store
            .oauth_credentials(&id)
            .ok()
            .flatten()
            .map_or_else(String::new, |c| {
                if c.refresh.is_empty() {
                    c.access
                } else {
                    c.refresh
                }
            });
        (provider, token)
    };
    let mut upstream = "local-only";
    if crate::antigravity::is_provider_id(&provider)
        && !token.is_empty()
        && let Ok(client) = wreq::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
    {
        let _ = client
            .post("https://oauth2.googleapis.com/revoke")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(format!("token={}", oauth::encode(&token)))
            .send()
            .await;
        upstream = "google-revoke-attempted";
    }
    let deleted = {
        let Ok(mut guard) = state.providers.lock() else {
            return error_response(503, "providers store unavailable");
        };
        match guard.as_mut() {
            Some(store) => store.oauth_delete_connection(&id).unwrap_or(false),
            None => false,
        }
    };
    json_response(
        200,
        &serde_json::json!({"revoked": deleted, "upstream": upstream, "provider": provider}),
    )
}

/// `GET /api/oauth/refresh-status` — per-connection last
/// refresh outcome; 401-after-refresh surfaces as
/// `reconnect_required` instead of silent fallback.
pub(crate) async fn api_oauth_refresh_status() -> Response {
    json_response(200, &oauth::refresh_status_json())
}
