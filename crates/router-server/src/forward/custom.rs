//! Custom provider node routing (C2b): one `send_once`
//! attempt walks the node's active connections in priority
//! order. 429/5xx/network failures fail over to the next
//! connection (last error wins); other 4xx return at once.
//! Per-connection cooldown is in-memory on the app state:
//! a 429/5xx parks the connection (Retry-After when sent,
//! else 60s) unless it ignores rate limits; cooling
//! connections are skipped unless every active connection
//! is cooling or ignores rate limits. Plain client only —
//! never the Zen identity, no operator override headers,
//! no caller headers forwarded.

use std::net::{IpAddr, SocketAddr};

use crate::{
    AppState, BTreeMap, ForwardError, ModelDef, TtValue, UpstreamReply, auth_snapshot, endpoint,
    forward_error_for, hooks, now_ms,
};

const DEFAULT_COOLDOWN_MS: i64 = 60_000;
const MAX_COOLDOWN_MS: i64 = 15 * 60_000;
/// Stream first-byte bound (Harry Gemini 46s slow log):
/// headers/first frame must arrive inside this, else the
/// attempt fails over instead of holding the caller.
const STREAM_FIRST_BYTE_SECONDS: u64 = 20;

/// Classify one dial address under the custom-node policy:
/// metadata/link-local/non-routable always blocked (hooks
/// classifier), private AND loopback only with the
/// per-connection opt-in plus dashboard auth on. The hooks
/// classifier allows loopback unconditionally (operator
/// hook dials), so loopback is judged here first.
fn classify_custom_ip(ip: IpAddr, allow_private: bool) -> Result<(), &'static str> {
    let loopback = match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    };
    if loopback && !allow_private {
        return Err("loopback address blocked");
    }
    hooks::classify_ip(ip, allow_private)
}

/// Authority pieces of a base URL: `(host, port)`. Userinfo
/// is refused (a credential in the URL would ride logs and
/// the dial); scheme must be http(s).
fn base_authority(base_url: &str) -> Result<(String, u16), String> {
    let host = crate::dashboard::stub::http_url_host(base_url)
        .ok_or_else(|| "Invalid URL format".to_string())?;
    let (scheme, rest) = base_url
        .split_once("://")
        .ok_or_else(|| "Invalid URL format".to_string())?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err("URL not allowed: userinfo in base URL".to_string());
    }
    let default_port = if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        80
    };
    let port = if let Some(stripped) = authority.strip_prefix('[') {
        match stripped.split_once(']') {
            Some((_, tail)) => match tail.strip_prefix(':') {
                Some(p) => p
                    .parse::<u16>()
                    .map_err(|_| "Invalid URL format".to_string())?,
                None if tail.is_empty() => default_port,
                None => return Err("Invalid URL format".to_string()),
            },
            None => return Err("Invalid URL format".to_string()),
        }
    } else if let Some((_, p)) = authority.rsplit_once(':') {
        p.parse::<u16>()
            .map_err(|_| "Invalid URL format".to_string())?
    } else {
        default_port
    };
    Ok((host, port))
}

/// Send-time SSRF gate + DNS pin (C2b): static
/// `check_base_url`, then every resolved answer classified
/// (a mixed public/private answer is a rebinding attempt,
/// refused whole), dial pinned to the first answer while
/// Host/SNI keep the URL hostname. IP literals are judged
/// statically and dialed as written (no pin needed).
async fn pinned_client(
    base_url: &str,
    allow_private: bool,
    auth_on: bool,
    warp_port: Option<u16>,
) -> Result<wreq::Client, String> {
    crate::providers::check_base_url(base_url, allow_private, auth_on)?;
    let (host, port) = base_authority(base_url)?;
    if matches!(host.as_str(), "metadata" | "instance-data") {
        return Err("URL not allowed".to_string());
    }
    // Built-in registry host (TokenHarbor/Gemini default):
    // fake-IP DNS answers are not SSRF (see providers).
    let effective =
        (allow_private && auth_on) || crate::providers::builtin_registry_host(base_url, &host);
    // Warp lane: DNS resolves via DoH inside the tunnel
    // (SOCKS5h), so no host DNS pin; SSRF classification
    // still applies to IP literals, and private targets
    // are unreachable through warp egress (fail-closed
    // at dial). Domain rebinding to private space is
    // judged by the tunnel-side resolver result only —
    // named W2 gap for custom lanes.
    let pin: Option<SocketAddr> = if warp_port.is_some() {
        if let Ok(ip) = host.parse::<IpAddr>() {
            classify_custom_ip(ip, false).map_err(str::to_string)?;
        }
        None
    } else if let Ok(ip) = host.parse::<IpAddr>() {
        classify_custom_ip(ip, effective).map_err(str::to_string)?;
        None
    } else {
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|_| "DNS lookup failed - check the URL".to_string())?
            .collect();
        if addrs.is_empty() {
            return Err("DNS lookup failed - check the URL".to_string());
        }
        for addr in &addrs {
            classify_custom_ip(addr.ip(), effective).map_err(|_| "URL not allowed".to_string())?;
        }
        Some(addrs[0])
    };
    let mut builder = wreq::Client::builder()
        .redirect(wreq::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(std::time::Duration::from_secs(10));
    if let Some(port) = warp_port {
        let proxy = wreq::Proxy::all(format!("socks5h://127.0.0.1:{port}"))
            .map_err(|_| "warp proxy build failed".to_string())?;
        builder = builder.proxy(proxy);
    }
    if let Some(addr) = pin {
        builder = builder.resolve(host, addr);
    }
    builder
        .build()
        .map_err(|_| "custom provider client build failed".to_string())
}

fn cooldown_ms(headers: &BTreeMap<String, String>) -> i64 {
    if let Some(secs) = headers
        .get("retry-after")
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|secs| *secs > 0)
    {
        return (secs.saturating_mul(1000)).clamp(1000, MAX_COOLDOWN_MS);
    }
    DEFAULT_COOLDOWN_MS
}

fn is_cooling(state: &AppState, connection_id: &str, now: i64) -> bool {
    state
        .custom_cooldowns
        .lock()
        .is_ok_and(|mut map| match map.get(connection_id) {
            Some(until) if *until > now => true,
            Some(_) => {
                map.remove(connection_id);
                false
            }
            None => false,
        })
}

fn mark_cooling(state: &AppState, connection_id: &str, until: i64) {
    if let Ok(mut map) = state.custom_cooldowns.lock() {
        map.insert(connection_id.to_string(), until);
    }
}

/// One connection attempt outcome: a reply to judge for
/// failover, or a named pre-dial failure (SSRF/key/client).
enum Attempt {
    Reply(UpstreamReply),
    Failed(Box<ForwardError>),
}

struct Job<'a> {
    state: &'a AppState,
    model: &'a ModelDef,
    node: &'a crate::providers::Node,
    bare: &'a str,
    payload: Vec<u8>,
    stream: bool,
    auth_on: bool,
    content_type: String,
    /// Media lane path (`embeddings`/`rerank`/`moderations`):
    /// OpenAI-shaped Bearer passthrough, no chat conversion
    /// even on an anthropic-compatible node. `None` = chat.
    media_path: Option<&'a str>,
    warp_port: Option<u16>,
}

/// Send one attempt. Error strings name the prefix only:
/// a wreq error would embed the operator-private base
/// URL. Stream requests get a first-byte (response
/// header) bound: a thinking upstream that sends
/// nothing for 46s (Harry Gemini log) fails over to the
/// next connection/model instead of holding the caller.
/// Non-stream keeps the 120s total bound — a long think
/// is legitimate there.
async fn send_attempt(
    request: wreq::RequestBuilder,
    job: &Job<'_>,
) -> Result<wreq::Response, Box<Attempt>> {
    let failed =
        |message: String| Box::new(Attempt::Failed(forward_error_for(job.model, 502, message)));
    let sent = if job.stream && job.media_path.is_none() {
        match tokio::time::timeout(
            std::time::Duration::from_secs(STREAM_FIRST_BYTE_SECONDS),
            request.send(),
        )
        .await
        {
            Ok(sent) => sent,
            Err(_) => {
                return Err(failed(format!(
                    "{} upstream first byte timeout after {}s (stream)",
                    job.node.prefix, STREAM_FIRST_BYTE_SECONDS
                )));
            }
        }
    } else {
        request.send().await
    };
    sent.map_err(|_| failed(format!("{} upstream request failed", job.node.prefix)))
}

/// Vault key for one connection; sealed-unopenable is a
/// named error with no key material.
fn connection_key(
    job: &Job<'_>,
    conn: &crate::providers::Connection,
) -> Result<Option<String>, Box<Attempt>> {
    let failed = |status: i64, message: String| {
        Box::new(Attempt::Failed(forward_error_for(
            job.model, status, message,
        )))
    };
    let guard = job
        .state
        .providers
        .lock()
        .map_err(|_| failed(500, "providers store unavailable".to_string()))?;
    let store = guard.as_ref().ok_or_else(|| {
        failed(
            500,
            job.state
                .providers_error
                .clone()
                .unwrap_or_else(|| "providers store unavailable".to_string()),
        )
    })?;
    store.connection_key(&conn.id).map_err(|error| {
        let message = error
            .body
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("stored provider key cannot be opened")
            .to_string();
        failed(i64::from(error.status), message)
    })
}

async fn attempt_connection(job: &Job<'_>, conn: &crate::providers::Connection) -> Attempt {
    let key = match connection_key(job, conn) {
        Ok(key) => key,
        Err(attempt) => return *attempt,
    };
    let client = match pinned_client(
        &job.node.base_url,
        conn.allow_private_networking,
        job.auth_on,
        job.warp_port,
    )
    .await
    {
        Ok(client) => client,
        Err(message) => {
            return Attempt::Failed(forward_error_for(job.model, 502, message));
        }
    };
    let anthropic = job.media_path.is_none() && job.node.node_type == "anthropic-compatible";
    let url = match job.media_path {
        Some(path) => endpoint(&job.node.base_url, path),
        None if anthropic => endpoint(&job.node.base_url, "messages"),
        None => endpoint(&job.node.base_url, "chat/completions"),
    };
    let mut request = client
        .post(&url)
        .timeout(std::time::Duration::from_secs(120))
        .header("content-type", job.content_type.clone())
        // Ask for the wire the caller asked for: `*/*`
        // let Gemini answer a stream request with plain
        // JSON after a long buffered think (Harry omp +
        // 46s slow log).
        .header(
            "accept",
            if job.stream && job.media_path.is_none() {
                "text/event-stream"
            } else {
                "application/json"
            },
        )
        .body(job.payload.clone());
    if anthropic {
        request = request.header("anthropic-version", "2023-06-01");
        if let Some(key) = &key {
            request = request.header("x-api-key", key);
        }
    } else if let Some(key) = &key {
        request = request.header("authorization", format!("Bearer {key}"));
    }
    let response = match send_attempt(request, job).await {
        Ok(response) => response,
        Err(attempt) => return *attempt,
    };
    let status = response.status().as_u16();
    let headers: BTreeMap<String, String> = response
        .headers()
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|v| (k.as_str().to_lowercase(), v.to_string()))
        })
        .collect();
    let body = match response.bytes().await {
        Ok(bytes) => bytes.to_vec(),
        Err(_) => {
            return Attempt::Failed(forward_error_for(
                job.model,
                502,
                format!("{} upstream response read failed", job.node.prefix),
            ));
        }
    };
    let mut content_type = headers.get("content-type").cloned();
    let mut body = body;
    if anthropic && (200..300).contains(&status) {
        // Anthropic reply -> chat shape, so every caller lane
        // (chat/messages/responses) renders from chat as usual.
        let sse = content_type
            .as_deref()
            .is_some_and(|ct| ct.contains("text/event-stream"))
            || (job.stream && crate::looks_like_sse(&body, content_type.as_deref()));
        if sse {
            body = router_translator::anthropic::anthropic_sse_to_chat_sse(&body, job.bare);
            content_type = Some("text/event-stream".to_string());
        } else if let Ok(parsed) = TtValue::parse_bytes(&body) {
            body = router_translator::anthropic::anthropic_response_to_chat(&parsed, job.bare)
                .to_json_string()
                .into_bytes();
            content_type = Some("application/json".to_string());
        }
    }
    Attempt::Reply(UpstreamReply {
        status,
        content_type,
        headers,
        body,
        // Activity/pricing identity: catalog id + prefix,
        // matching requested_model and the /v1/models id.
        // Unknown pricing estimates None -> $0 recorded.
        model_id: job.model.id.clone(),
        source: job.model.source.clone(),
        responses_wire: false,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
        warp_429_terminal: false,
    })
}

/// Node + active connections snapshot (priority order).
fn snapshot(
    state: &AppState,
    model: &ModelDef,
) -> Result<(crate::providers::Node, Vec<crate::providers::Connection>), Box<ForwardError>> {
    let (node, connections) = {
        let guard = state.providers.lock().map_err(|_| {
            forward_error_for(model, 500, "providers store unavailable".to_string())
        })?;
        let store = guard.as_ref().ok_or_else(|| {
            forward_error_for(
                model,
                500,
                state
                    .providers_error
                    .clone()
                    .unwrap_or_else(|| "providers store unavailable".to_string()),
            )
        })?;
        let nodes = store.nodes().map_err(|error| {
            forward_error_for(model, i64::from(error.status), error.body.to_string())
        })?;
        let node = nodes
            .into_iter()
            .find(|node| node.prefix == model.source)
            .ok_or_else(|| {
                forward_error_for(
                    model,
                    502,
                    format!("custom provider {} is not configured", model.source),
                )
            })?;
        // connections() is priority-ordered.
        let connections: Vec<crate::providers::Connection> = store
            .connections()
            .map_err(|error| {
                forward_error_for(model, i64::from(error.status), error.body.to_string())
            })?
            .into_iter()
            .filter(|conn| conn.node_id == node.id && conn.is_active)
            .collect();
        (node, connections)
    };
    Ok((node, connections))
}

/// Route one chat-shaped attempt to a custom node (source =
/// node prefix, id = `{prefix}/{bare}`).
pub(crate) async fn send_custom(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    parsed: &TtValue,
    budget: &super::send::WarpHopBudget,
) -> Result<UpstreamReply, Box<ForwardError>> {
    send_custom_path(state, model, parsed, None, budget).await
}

/// Media variant (M1): same connection walk, cooldown,
/// SSRF pin and vault key; body is opaque JSON with only
/// `model` rewritten to the bare upstream id.
pub(crate) async fn send_custom_path(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    parsed: &TtValue,
    media_path: Option<&str>,
    budget: &super::send::WarpHopBudget,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let bare = model
        .id
        .strip_prefix(&format!("{}/", model.source))
        .unwrap_or(&model.id)
        .to_string();
    let (node, connections) = snapshot(state, model)?;
    if connections.is_empty() {
        return Err(forward_error_for(
            model,
            502,
            format!("{}: no active connection", node.prefix),
        ));
    }
    let stream = parsed
        .get("stream")
        .and_then(TtValue::as_bool)
        .unwrap_or(false);
    let mut parsed = parsed.clone();
    crate::strip_reasoning_details_history(&mut parsed);
    if node.prefix == "gemini"
        || node.prefix == "google"
        || node.base_url.contains("generativelanguage.googleapis.com")
    {
        crate::ensure_gemini_thought_signatures(&mut parsed);
    }
    let payload = if media_path.is_none() && node.node_type == "anthropic-compatible" {
        router_translator::anthropic::chat_request_to_anthropic(&parsed, &bare)
            .to_json_string()
            .into_bytes()
    } else {
        router_translator::ordered::marshal(&parsed.with("model", TtValue::from(bare.as_str())))
    };
    let job = Job {
        state,
        model,
        node: &node,
        bare: &bare,
        payload,
        stream,
        auth_on: auth_snapshot(state).is_ok_and(crate::auth::Snapshot::gate_requires_session),
        content_type: "application/json".to_string(),
        media_path,
        warp_port: None,
    };
    walk_connections(state, model, &node, &connections, job, budget).await
}

/// One multipart part, rebuilt per attempt (M4): the
/// `model` field is rewritten to the bare upstream id,
/// filename/content-type and opaque bytes preserved.
pub(crate) struct MultipartPart {
    pub(crate) name: String,
    pub(crate) filename: Option<String>,
    pub(crate) content_type: Option<String>,
    pub(crate) data: Vec<u8>,
}

fn disposition_value(value: &str) -> String {
    value.replace(['"', '\r', '\n'], "")
}

/// Multipart variant (M4): same connection walk, cooldown,
/// SSRF pin and vault key; body rebuilt with a fresh
/// boundary and the bare model id.
pub(crate) async fn send_custom_multipart(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    parts: &[MultipartPart],
    media_path: &str,
    budget: &super::send::WarpHopBudget,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let bare = model
        .id
        .strip_prefix(&format!("{}/", model.source))
        .unwrap_or(&model.id)
        .to_string();
    let (node, connections) = snapshot(state, model)?;
    if connections.is_empty() {
        return Err(forward_error_for(
            model,
            502,
            format!("{}: no active connection", node.prefix),
        ));
    }
    let mut boundary = format!("----9router-{}-{}", now_ms(), std::process::id());
    while parts.iter().any(|part| {
        part.data
            .windows(boundary.len())
            .any(|w| w == boundary.as_bytes())
    }) {
        boundary.push('x');
    }
    let mut payload = Vec::new();
    for part in parts {
        payload.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        let mut disposition = format!(
            "content-disposition: form-data; name=\"{}\"",
            disposition_value(&part.name)
        );
        if let Some(filename) = &part.filename {
            use std::fmt::Write as _;
            let _ = write!(
                disposition,
                "; filename=\"{}\"",
                disposition_value(filename)
            );
        }
        payload.extend_from_slice(disposition.as_bytes());
        payload.extend_from_slice(b"\r\n");
        if let Some(content_type) = &part.content_type {
            payload.extend_from_slice(
                format!("content-type: {}\r\n", disposition_value(content_type)).as_bytes(),
            );
        }
        payload.extend_from_slice(b"\r\n");
        if part.name == "model" {
            payload.extend_from_slice(bare.as_bytes());
        } else {
            payload.extend_from_slice(&part.data);
        }
        payload.extend_from_slice(b"\r\n");
    }
    payload.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let job = Job {
        state,
        model,
        node: &node,
        bare: &bare,
        payload,
        stream: false,
        auth_on: auth_snapshot(state).is_ok_and(crate::auth::Snapshot::gate_requires_session),
        content_type: format!("multipart/form-data; boundary={boundary}"),
        media_path: Some(media_path),
        warp_port: None,
    };
    walk_connections(state, model, &node, &connections, job, budget).await
}

/// Connection walk shared by chat/JSON-media/multipart:
/// skip cooling unless all cooling, 429/5xx/network fail
/// over, last reply/error wins.
async fn walk_connections(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    node: &crate::providers::Node,
    connections: &[crate::providers::Connection],
    mut job: Job<'_>,
    budget: &super::send::WarpHopBudget,
) -> Result<UpstreamReply, Box<ForwardError>> {
    // Warp lane (W2): custom providers opt in by slug in
    // warp.lanes; reactive 429 rotates egress within the
    // per-request GLOBAL hop budget (W3), shared with
    // every outer retry/failover layer.
    let warp = super::send::warp_lane_port(state, &model.source).await?;
    let reactive = warp.as_ref().is_some_and(|(_, config)| config.reactive());
    job.warp_port = warp.as_ref().map(|(port, _)| *port);
    let mut hop = 0usize;
    loop {
        let reply = walk_once(state, model, node, connections, &job).await;
        match reply {
            Ok(mut reply) if reply.status == 429 && reactive && budget.claim() => {
                let (_, config) = warp.as_ref().expect("warp hop implies warp");
                if let Ok(port) = super::send::warp_rotate_reactive(
                    state,
                    config,
                    true,
                    "reactive",
                    budget,
                    &model.source,
                )
                .await
                {
                    job.warp_port = Some(port);
                } else {
                    // Rotation exhausted: verbatim terminal
                    // 429, not a synthetic 502.
                    reply.warp_429_terminal = true;
                    return Ok(reply);
                }
                hop += 1;
                tracing::info!(hop, "custom 429: warp egress rotated");
            }
            Ok(mut reply) if reply.status == 429 && reactive && budget.active() => {
                // Budget exhausted: verbatim terminal 429.
                reply.warp_429_terminal = true;
                return Ok(reply);
            }
            other => return other,
        }
    }
}

async fn walk_once(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    node: &crate::providers::Node,
    connections: &[crate::providers::Connection],
    job: &Job<'_>,
) -> Result<UpstreamReply, Box<ForwardError>> {
    // Skip cooling connections unless every active one is
    // cooling or ignores rate limits (then try them all).
    let now = now_ms();
    let any_ready = connections
        .iter()
        .any(|conn| conn.ignore_rate_limit || !is_cooling(state, &conn.id, now));
    let mut last_reply: Option<UpstreamReply> = None;
    let mut last_error: Option<Box<ForwardError>> = None;
    for conn in connections {
        if any_ready && !conn.ignore_rate_limit && is_cooling(state, &conn.id, now_ms()) {
            continue;
        }
        match attempt_connection(job, conn).await {
            Attempt::Reply(reply) => {
                if reply.status == 429 || reply.status >= 500 {
                    if !conn.ignore_rate_limit {
                        mark_cooling(state, &conn.id, now_ms() + cooldown_ms(&reply.headers));
                    }
                    tracing::warn!(
                        model = %model.id,
                        status = reply.status,
                        "custom connection failed, trying next"
                    );
                    last_reply = Some(reply);
                    continue;
                }
                // Success and non-retryable 4xx return at once.
                return Ok(reply);
            }
            Attempt::Failed(error) => {
                // Network/SSRF/key failure on this connection:
                // park it like a 5xx (except ignore-rate-limit)
                // and try the next; last error wins.
                if !conn.ignore_rate_limit {
                    mark_cooling(state, &conn.id, now_ms() + DEFAULT_COOLDOWN_MS);
                }
                last_error = Some(error);
            }
        }
    }
    if let Some(reply) = last_reply {
        return Ok(reply);
    }
    Err(last_error.unwrap_or_else(|| {
        forward_error_for(
            model,
            502,
            format!("{}: no connection available", node.prefix),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_custom_ip_policy() {
        let ip = |s: &str| s.parse::<IpAddr>().expect("ip");
        // Metadata/link-local always blocked.
        for blocked in ["169.254.169.254", "169.254.1.1", "fe80::1", "fd00:ec2::254"] {
            assert!(classify_custom_ip(ip(blocked), true).is_err(), "{blocked}");
        }
        // Private/loopback only with effective allow.
        for private in [
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "10.0.0.1",
            "192.168.1.1",
        ] {
            assert!(classify_custom_ip(ip(private), false).is_err(), "{private}");
            assert!(classify_custom_ip(ip(private), true).is_ok(), "{private}");
        }
        assert!(classify_custom_ip(ip("8.8.8.8"), false).is_ok());
        // Authority parse: ports, v6, userinfo refused.
        assert_eq!(
            base_authority("http://127.0.0.1:11434/v1").expect("authority"),
            ("127.0.0.1".to_string(), 11434)
        );
        assert_eq!(
            base_authority("https://example.com/v1").expect("authority"),
            ("example.com".to_string(), 443)
        );
        assert!(base_authority("https://user@example.com/v1").is_err());
    }
}
