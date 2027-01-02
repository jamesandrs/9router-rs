//! Custom provider node routing (C2b): one `send_once`
//! attempt walks the node's active connections in priority
//! order. 429/5xx/network failures fail over to the next
//! connection (last error wins); other 4xx return at once.
//! Disable-fallback stops cross-provider/model fallback
//! only; the keys walk inside this provider always runs.
//! Per-connection cooldown is in-memory on the app state:
//! a 429/5xx parks the connection (Retry-After when sent,
//! else 60s) unless it ignores rate limits; cooling
//! connections are skipped unless every active connection
//! is cooling or ignores rate limits. Plain client only —
//! never the Zen identity, no operator override headers,
//! no caller headers forwarded.

use std::net::{IpAddr, SocketAddr};

use super::stream::{
    FIRST_FRAME_SECONDS_NO_FALLBACK, LiveReply, Peek, SendOutcome, connect_retry_delay,
    first_frame_deadline, is_connect_failure, peek_first_frame, transport_label, wreq_chunk_stream,
};
use crate::{
    AppState, BTreeMap, ForwardError, ModelDef, ProviderCapture, TtValue, UpstreamReply,
    auth_snapshot, capture_provider_request_url, endpoint, forward_error_for, hooks, now_ms,
};

const DEFAULT_COOLDOWN_MS: i64 = 60_000;
const MAX_COOLDOWN_MS: i64 = 15 * 60_000;
/// Stream first-byte bound (Harry Gemini 46s slow log):
/// headers/first frame must arrive inside this, else the
/// attempt fails over instead of holding the caller.
const STREAM_FIRST_BYTE_SECONDS: u64 = 20;

/// Media reply caps (bytes), enforced while reading —
/// never buffer-then-check. Sized to the lane's request
/// caps: embeddings 2048 items, images `n` <= 8
/// `b64_json`, speech the existing 32MiB bound, STT
/// verbose JSON for a 25MiB upload; rerank/moderations
/// replies are scores only. Oversize is a named 502 and
/// fails over like a 5xx, never a truncated reply.
const MAX_EMBEDDINGS_REPLY_BYTES: usize = 64 * 1024 * 1024;
const MAX_RERANK_REPLY_BYTES: usize = 16 * 1024 * 1024;
const MAX_MODERATIONS_REPLY_BYTES: usize = 8 * 1024 * 1024;
const MAX_IMAGES_REPLY_BYTES: usize = 64 * 1024 * 1024;
const MAX_SPEECH_REPLY_BYTES: usize = 32 * 1024 * 1024;
const MAX_STT_REPLY_BYTES: usize = 32 * 1024 * 1024;
const MAX_MEDIA_REPLY_BYTES: usize = 32 * 1024 * 1024;

fn media_reply_cap(path: &str) -> usize {
    match path {
        "embeddings" => MAX_EMBEDDINGS_REPLY_BYTES,
        "rerank" => MAX_RERANK_REPLY_BYTES,
        "moderations" => MAX_MODERATIONS_REPLY_BYTES,
        "images/generations" | "images/edits" => MAX_IMAGES_REPLY_BYTES,
        "audio/speech" => MAX_SPEECH_REPLY_BYTES,
        "audio/transcriptions" | "audio/translations" => MAX_STT_REPLY_BYTES,
        _ => MAX_MEDIA_REPLY_BYTES,
    }
}

/// Append one chunk under `cap`; `false` = would exceed
/// (nothing appended, so memory stays within the cap).
fn append_capped(body: &mut Vec<u8>, chunk: &[u8], cap: usize) -> bool {
    if chunk.len() > cap.saturating_sub(body.len()) {
        return false;
    }
    body.extend_from_slice(chunk);
    true
}

enum CappedReadError {
    TooLarge,
    Failed,
}

/// Read a media reply body chunk by chunk under `cap`:
/// a declared `content-length` over the cap refuses
/// before any read, and the stream aborts the moment
/// the running total would cross it.
async fn read_capped(response: wreq::Response, cap: usize) -> Result<Vec<u8>, CappedReadError> {
    if response
        .content_length()
        .is_some_and(|len| len > u64::try_from(cap).unwrap_or(u64::MAX))
    {
        return Err(CappedReadError::TooLarge);
    }
    let mut stream = wreq_chunk_stream(response);
    let mut body = Vec::new();
    loop {
        let next = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)).await;
        match next {
            Some(Ok(chunk)) => {
                if !append_capped(&mut body, &chunk, cap) {
                    return Err(CappedReadError::TooLarge);
                }
            }
            Some(Err(_)) => return Err(CappedReadError::Failed),
            None => return Ok(body),
        }
    }
}

/// Classify one dial address under the custom-node policy:
/// metadata/link-local/non-routable always blocked (hooks
/// classifier), private AND loopback only with the
/// per-connection opt-in plus dashboard auth on. The hooks
/// classifier allows loopback unconditionally (operator
/// hook dials), so loopback is judged here first.
fn classify_custom_ip(ip: IpAddr, allow_private: bool) -> Result<(), &'static str> {
    let loopback = match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        // Embedded forms too (compatible/NAT64/6to4/
        // Teredo): ::127.0.0.1 must not slip past the
        // opt-in gate via the hooks loopback allowance.
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || hooks::embedded_ipv4(v6)
                    .iter()
                    .any(std::net::Ipv4Addr::is_loopback)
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
    /// Committed live stream (first frame peeked good).
    Live(Box<LiveReply>),
    /// 200 with an error first frame: pre-commit
    /// failover to the next connection, no cooldown
    /// park (buffered stream-error parity); the last
    /// one returns buffered for model failover.
    ErrorFrame(UpstreamReply),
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
    /// Live-commit permission + disable-fallback
    /// policy (judged by the caller).
    policy: super::send::SendPolicy,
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
    // Disable-fallback: no next connection/model, so a
    // thinking upstream gets the long first-byte hold
    // instead of ending at 20s (TokenHarbor).
    let first_byte_seconds = if job.policy.disable_fallback {
        FIRST_FRAME_SECONDS_NO_FALLBACK
    } else {
        STREAM_FIRST_BYTE_SECONDS
    };
    let mut request = request;
    let mut attempt = 0usize;
    loop {
        let retry = request.try_clone();
        let sent = if job.stream && job.media_path.is_none() {
            match tokio::time::timeout(
                std::time::Duration::from_secs(first_byte_seconds),
                request.send(),
            )
            .await
            {
                Ok(sent) => sent,
                Err(_) => {
                    return Err(failed(format!(
                        "{} upstream first byte timeout after {}s (stream)",
                        job.node.prefix, first_byte_seconds
                    )));
                }
            }
        } else {
            request.send().await
        };
        match sent {
            Ok(response) => return Ok(response),
            // Pre-response connect failure on this
            // connection: redial the identical request
            // before walking to the next connection or
            // surfacing. Warp lanes rotate egress at
            // the hop layer instead.
            Err(e)
                if job.warp_port.is_none()
                    && is_connect_failure(&e)
                    && attempt < super::stream::connect_retries(job.policy.disable_fallback) =>
            {
                let Some(next) = retry else {
                    return Err(failed(format!(
                        "{} upstream request failed ({})",
                        job.node.prefix,
                        transport_label(&e)
                    )));
                };
                tracing::warn!(
                    prefix = %job.node.prefix,
                    attempt,
                    kind = transport_label(&e),
                    "custom connect failed; redialing"
                );
                tokio::time::sleep(connect_retry_delay(attempt)).await;
                attempt += 1;
                request = next;
            }
            Err(e) => {
                return Err(failed(format!(
                    "{} upstream request failed ({})",
                    job.node.prefix,
                    transport_label(&e)
                )));
            }
        }
    }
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
    // Cloudflare: locked template + this connection's
    // account id; a tampered node base or missing
    // account fails this connection, never dials.
    let base_url = match crate::providers::builtin::effective_base_url(job.node, conn) {
        Ok(base_url) => base_url,
        Err(message) => {
            return Attempt::Failed(forward_error_for(job.model, 502, message));
        }
    };
    let client = match pinned_client(
        &base_url,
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
        Some(path) => endpoint(&base_url, path),
        None if anthropic => endpoint(&base_url, "messages"),
        None => endpoint(&base_url, "chat/completions"),
    };
    let mut request = client.post(&url);
    if !(job.policy.live_stream && job.media_path.is_none()) {
        // Buffered bound only; live streams are
        // governed by producer idle/total, not cut
        // at 120s mid-generation.
        request = request.timeout(std::time::Duration::from_secs(120));
    }
    let mut provider_headers: BTreeMap<String, String> = BTreeMap::new();
    provider_headers.insert("content-type".to_string(), job.content_type.clone());
    provider_headers.insert(
        "accept".to_string(),
        if job.stream && job.media_path.is_none() {
            "text/event-stream".to_string()
        } else {
            "application/json".to_string()
        },
    );
    if anthropic {
        provider_headers.insert("anthropic-version".to_string(), "2023-06-01".to_string());
        if let Some(key) = &key {
            provider_headers.insert("x-api-key".to_string(), key.clone());
        }
    } else if let Some(key) = &key {
        provider_headers.insert("authorization".to_string(), format!("Bearer {key}"));
    }
    capture_provider_request_url(&job.policy.capture, &url, &job.payload, provider_headers);
    let mut request = request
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
    let dial_started = tokio::time::Instant::now();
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
    finish_attempt(
        job,
        &conn.id,
        anthropic,
        status,
        headers,
        dial_started,
        response,
    )
    .await
}

fn custom_reply(
    job: &Job<'_>,
    connection_id: &str,
    status: u16,
    content_type: Option<String>,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
) -> UpstreamReply {
    UpstreamReply {
        status,
        content_type,
        headers,
        body,
        model_id: job.model.id.clone(),
        source: job.model.source.clone(),
        connection_id: connection_id.to_string(),
        responses_wire: false,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
        warp: crate::WarpMark::new(false, false),
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: std::collections::BTreeMap::new(),
        provider_response_payload: String::new(),
    }
}

/// Media replies read under a per-lane cap (named 502,
/// fail over); chat keeps whole-body buffering.
async fn read_attempt_body(
    job: &Job<'_>,
    response: wreq::Response,
) -> Result<Vec<u8>, Box<Attempt>> {
    let failed = |message: String| {
        Err(Box::new(Attempt::Failed(forward_error_for(
            job.model, 502, message,
        ))))
    };
    if let Some(path) = job.media_path {
        let cap = media_reply_cap(path);
        match read_capped(response, cap).await {
            Ok(body) => Ok(body),
            Err(CappedReadError::TooLarge) => failed(format!(
                "{} {path} reply exceeds {cap} byte cap",
                job.node.prefix
            )),
            Err(CappedReadError::Failed) => {
                failed(format!("{} upstream response read failed", job.node.prefix))
            }
        }
    } else {
        match response.bytes().await {
            Ok(bytes) => Ok(bytes.to_vec()),
            Err(_) => failed(format!("{} upstream response read failed", job.node.prefix)),
        }
    }
}

/// Whole-body read; live-policy error bodies keep a
/// 30s bound (request total timeout is off for live).
async fn read_attempt_bounded(
    job: &Job<'_>,
    status: u16,
    response: wreq::Response,
) -> Result<Vec<u8>, Box<Attempt>> {
    if job.policy.live_stream && status >= 400 {
        match tokio::time::timeout(
            std::time::Duration::from_secs(30),
            read_attempt_body(job, response),
        )
        .await
        {
            Ok(read) => read,
            Err(_) => Err(Box::new(Attempt::Failed(forward_error_for(
                job.model,
                502,
                format!("{} upstream error body read timeout", job.node.prefix),
            )))),
        }
    } else {
        read_attempt_body(job, response).await
    }
}

/// Judge a dialed response: live peek/commit when the
/// attempt may stream, else whole-body buffering with
/// anthropic-to-chat conversion on success.
async fn finish_attempt(
    job: &Job<'_>,
    connection_id: &str,
    anthropic: bool,
    status: u16,
    headers: BTreeMap<String, String>,
    dial_started: tokio::time::Instant,
    response: wreq::Response,
) -> Attempt {
    let anthropic_sse = !anthropic
        || headers
            .get("content-type")
            .is_some_and(|ct| ct.contains("text/event-stream"));
    if job.policy.live_stream && anthropic_sse && (200..300).contains(&status) {
        // Pre-commit peek (see forward::stream): error
        // frame fails over to the next connection,
        // transport/first-frame failure parks like a
        // network failure, non-SSE buffers whole.
        let content_type = headers.get("content-type").cloned();
        let deadline = first_frame_deadline(dial_started, job.policy.disable_fallback);
        let reply = |body: Vec<u8>| {
            custom_reply(
                job,
                connection_id,
                status,
                content_type.clone(),
                headers.clone(),
                body,
            )
        };
        let raw = crate::forward::stream::capture_stream(
            wreq_chunk_stream(response),
            job.policy.capture.clone(),
        );
        let normalized = if anthropic {
            crate::forward::stream::transform_stream(
                raw,
                Box::new(crate::forward::reply::AnthropicUpstreamTransform::new(
                    &job.model.id,
                )),
            )
        } else {
            raw
        };
        let peek_content_type = if anthropic {
            Some("text/event-stream".to_string())
        } else {
            content_type.clone()
        };
        return match peek_first_frame(normalized, peek_content_type.as_deref(), deadline).await {
            Peek::Live { prefix, body } => Attempt::Live(Box::new(LiveReply {
                status,
                content_type,
                headers,
                prefix,
                prefix_out: Vec::new(),
                prefix_pipelined: false,
                model_id: job.model.id.clone(),
                source: job.model.source.clone(),
                connection_id: connection_id.to_string(),
                body,
                extra_activity: Vec::new(),
                warp_routed: false,
                egress: crate::EgressAttribution::default(),
                provider_request_payload: String::new(),
                provider_request_headers: std::collections::BTreeMap::new(),
                provider_capture: None,
            })),
            Peek::Buffered(body) => Attempt::Reply(reply(body)),
            Peek::ErrorFrame(body) => Attempt::ErrorFrame(reply(body)),
            Peek::Failed(message) => Attempt::Failed(forward_error_for(
                job.model,
                502,
                format!("{} {message}", job.node.prefix),
            )),
        };
    }
    let body = match read_attempt_bounded(job, status, response).await {
        Ok(body) => body,
        Err(attempt) => return *attempt,
    };
    crate::capture_provider_response(&job.policy.capture, &body);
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
    // Activity/pricing identity: catalog id + prefix,
    // matching requested_model and the /v1/models id.
    Attempt::Reply(custom_reply(
        job,
        connection_id,
        status,
        content_type,
        headers,
        body,
    ))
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

/// Drop the top-level thinking controls `OVHcloud`
/// rejects (`preserve_thinking`,
/// `chat_template_kwargs`, `enable_thinking`).
fn strip_ovh_thinking_fields(parsed: &mut TtValue) {
    if let TtValue::Object(members) = parsed {
        members.retain(|(key, _)| {
            !matches!(
                key.as_str(),
                "preserve_thinking" | "chat_template_kwargs" | "enable_thinking"
            )
        });
    }
}

/// Clamp declared output budget down to the catalog cap
/// (chat only). Clients size `max_tokens` from the
/// advertised output cap; when that was wrong (Adaption
/// rows advertised 1M out) or stale-cached, the declared
/// budget alone can exceed a per-user TPM window
/// (Adaption Free: 250k TPM) and 429 on first use while
/// the playground's small `maxTokens` works. Never raises
/// the budget (no reasoning headroom inflation).
fn clamp_custom_output(parsed: &TtValue, max_tokens: i64) -> TtValue {
    if max_tokens <= 0 {
        return parsed.clone();
    }
    let mut out = parsed.clone();
    for field in ["max_tokens", "max_completion_tokens", "max_output_tokens"] {
        if let Some(value) = out.get(field).and_then(TtValue::as_f64)
            && value > router_core::convert::float64_from_i64(max_tokens)
        {
            out = out.with(field, TtValue::from(max_tokens));
        }
    }
    out
}

/// Route one chat-shaped attempt to a custom node (source =
/// node prefix, id = `{prefix}/{bare}`).
pub(crate) async fn send_custom(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    parsed: &TtValue,
    budget: &super::send::WarpHopBudget,
    policy: super::send::SendPolicy,
) -> Result<SendOutcome, Box<ForwardError>> {
    send_custom_path_live(state, model, parsed, None, budget, policy).await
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
    disable_fallback: bool,
    capture: &ProviderCapture,
) -> Result<UpstreamReply, Box<ForwardError>> {
    // Media lanes always buffer whole-body.
    match send_custom_path_live(
        state,
        model,
        parsed,
        media_path,
        budget,
        super::send::SendPolicy {
            live_stream: false,
            disable_fallback,
            capture: capture.clone(),
        },
    )
    .await
    {
        Ok(outcome) => outcome.drain_buffered().await,
        Err(error) => Err(error),
    }
}

async fn send_custom_path_live(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    parsed: &TtValue,
    media_path: Option<&str>,
    budget: &super::send::WarpHopBudget,
    policy: super::send::SendPolicy,
) -> Result<SendOutcome, Box<ForwardError>> {
    let super::send::SendPolicy {
        live_stream,
        disable_fallback,
        capture,
    } = policy;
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
        // Compat-layer wire shape: effort ladder +
        // output ceiling (see normalize_gemini_body);
        // chat only, media bodies stay opaque.
        if media_path.is_none() {
            crate::normalize_gemini_body(&mut parsed, &bare);
        }
    }
    if media_path.is_none() && node.prefix == "ovh" {
        // OVHcloud is strict: vLLM/OMP thinking
        // controls 400 there (bansos openai-chat
        // UNSUPPORTED_TOP_LEVEL_FIELDS).
        strip_ovh_thinking_fields(&mut parsed);
    }
    if media_path.is_none() {
        parsed = clamp_custom_output(&parsed, model.max_tokens);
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
        // Chat streams live on both node types
        // (anthropic-compatible normalizes
        // incrementally); media stays buffered.
        policy: super::send::SendPolicy {
            live_stream: live_stream && stream && media_path.is_none(),
            disable_fallback,
            capture,
        },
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
    disable_fallback: bool,
    capture: &ProviderCapture,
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
        policy: super::send::SendPolicy {
            live_stream: false,
            disable_fallback,
            capture: capture.clone(),
        },
    };
    match walk_connections(state, model, &node, &connections, job, budget).await {
        Ok(outcome) => outcome.drain_buffered().await,
        Err(error) => Err(error),
    }
}

/// One custom-lane Warp hop: rotate egress scoped to
/// this model; `None` = rotation exhausted (caller
/// surfaces its verbatim reply/error).
async fn custom_warp_hop(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    config: &router_core::config_store::WarpConfig,
    budget: &super::send::WarpHopBudget,
    burn: bool,
    reset_unix: Option<i64>,
    warp_epoch: Option<u64>,
) -> Option<(u16, Option<u64>)> {
    let scope_lane = format!("{}:{}", model.source, model.id);
    super::send::warp_rotate_reactive(
        state,
        config,
        burn,
        if burn { "reactive" } else { "connect-retry" },
        budget,
        &scope_lane,
        (reset_unix, warp_epoch),
    )
    .await
    .ok()
}

/// Warp lane setup (W2): custom providers opt in by
/// slug in warp.lanes; reactive 429/tunnel rotates
/// egress within the per-request GLOBAL hop budget
/// (W3), shared with every outer retry/failover layer.
/// Stamps the job's initial SOCKS port; returns the
/// lane config, reactive flag and egress epoch.
async fn custom_warp_setup(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    job: &mut Job<'_>,
    budget: &super::send::WarpHopBudget,
) -> Result<
    (
        Option<(u16, router_core::config_store::WarpConfig)>,
        bool,
        Option<u64>,
    ),
    Box<ForwardError>,
> {
    let warp = super::send::warp_lane_port_budget(
        state,
        &model.source,
        budget,
        job.policy.disable_fallback,
    )
    .await?;
    // Same-model egress rotation: disable-fallback
    // (cross-provider only) never gates Warp hops.
    let reactive = warp.as_ref().is_some_and(|(_, config)| config.reactive());
    let snapshot = if warp.is_some() {
        state.warp.active_snapshot().await
    } else {
        None
    };
    job.warp_port = snapshot
        .map(|(port, _)| port)
        .or_else(|| warp.as_ref().map(|(port, _)| *port));
    Ok((warp, reactive, snapshot.map(|(_, epoch)| epoch)))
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
) -> Result<SendOutcome, Box<ForwardError>> {
    let (warp, reactive, mut warp_epoch) =
        custom_warp_setup(state, model, &mut job, budget).await?;
    // providerStrategies round-robin start offset
    // (sticky), once per request — warp hops reuse it.
    let mut ordered: Vec<crate::providers::Connection> = connections.to_vec();
    super::send::provider_strategy_rotate(
        state,
        &[&node.prefix, &node.id, &model.source],
        &mut ordered,
        job.policy.disable_fallback,
    );
    let connections: &[crate::providers::Connection] = &ordered;
    let mut hop = 0usize;
    let mut hop_legs: Vec<crate::ActivityLeg> = Vec::new();
    loop {
        let reply = walk_once(state, model, node, connections, &job).await;
        // Classify before claiming a hop: custom 429s
        // used to burn provider-wide unconditionally —
        // transient/policy 429s must not burn the /64,
        // and quota burns scope to this model.
        let decision = match &reply {
            Ok(SendOutcome::Buffered(reply)) if reactive => {
                Some(router_providers::zen_executor::warp_retry_decision(
                    reply.status,
                    true,
                    &reply.headers,
                    &reply.body,
                ))
            }
            _ => None,
        };
        match reply {
            Ok(SendOutcome::Buffered(mut reply))
                if matches!(reply.status, 403 | 429 | 500 | 502 | 503 | 504)
                    && reactive
                    && !matches!(
                        decision,
                        Some(router_providers::zen_executor::Warp429Decision::Surface(_))
                    )
                    && budget.claim() =>
            {
                let (_, config) = warp.as_ref().expect("warp hop implies warp");
                let burn = matches!(
                    decision,
                    Some(router_providers::zen_executor::Warp429Decision::BurnHop)
                );
                let reset = router_providers::zen_executor::warp_429_reset_unix(
                    crate::warp::now_unix(),
                    &reply.headers,
                    &reply.body,
                );
                if let Some((port, epoch)) =
                    custom_warp_hop(state, model, config, budget, burn, reset, warp_epoch).await
                {
                    super::send::record_failed_hop_reply(&mut hop_legs, &reply);
                    job.warp_port = Some(port);
                    warp_epoch = epoch;
                } else {
                    // Rotation exhausted: verbatim terminal
                    // 429, not a synthetic 502.
                    reply.warp = crate::WarpMark::Terminal429;
                    return super::send::outcome_with_legs(
                        Ok(SendOutcome::Buffered(reply)),
                        hop_legs,
                    );
                }
                hop += 1;
                tracing::info!(hop, "custom 429: warp egress rotated");
            }
            Ok(SendOutcome::Buffered(mut reply))
                if reply.status == 429 && reactive && budget.active() =>
            {
                // Budget exhausted: verbatim terminal 429.
                reply.warp = crate::WarpMark::Terminal429;
                return super::send::outcome_with_legs(Ok(SendOutcome::Buffered(reply)), hop_legs);
            }
            // SOCKS/ProxyConnect tunnel failure arrives as
            // Err, never a buffered reply (TokenHarbor
            // device: routed through Warp, 502, no
            // rotation): rebuild/resample egress inside
            // this request, no burn, same keys walk.
            Err(error)
                if super::send::warp_socks_hop_worthy(reactive, warp.is_some(), &error.message)
                    && budget.claim() =>
            {
                let (_, config) = warp.as_ref().expect("warp hop implies warp");
                let Some((port, epoch)) =
                    custom_warp_hop(state, model, config, budget, false, None, warp_epoch).await
                else {
                    // Rotation exhausted: original tunnel
                    // error, not a synthetic replacement.
                    return super::send::outcome_with_legs(Err(error), hop_legs);
                };
                super::send::record_failed_hop_error(
                    &mut hop_legs,
                    &model.id,
                    &model.source,
                    &error,
                );
                job.warp_port = Some(port);
                warp_epoch = epoch;
                hop += 1;
                tracing::info!(hop, "custom socks failure: warp egress rotated");
            }
            other => return super::send::outcome_with_legs(other, hop_legs),
        }
    }
}

/// Connection candidates for one walk: all active in
/// priority order. Intra-provider failover is never
/// truncated by disable-fallback (cross-provider only).
fn walk_candidates<T>(connections: &[T], _disable_fallback: bool) -> &[T] {
    connections
}

async fn walk_once(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    node: &crate::providers::Node,
    connections: &[crate::providers::Connection],
    job: &Job<'_>,
) -> Result<SendOutcome, Box<ForwardError>> {
    let connections = walk_candidates(connections, job.policy.disable_fallback);
    // Skip cooling connections unless every active one is
    // cooling or ignores rate limits (then try them all).
    let now = now_ms();
    let any_ready = connections
        .iter()
        .any(|conn| conn.ignore_rate_limit || !is_cooling(state, &conn.id, now));
    let mut last_reply: Option<UpstreamReply> = None;
    let mut last_error: Option<Box<ForwardError>> = None;
    // Failed-connection legs ride the final outcome:
    // intra-provider failover dials stay in Request
    // Logs, not just the last key's result.
    let mut legs: Vec<crate::ActivityLeg> = Vec::new();
    let mut last_reply_leg: Option<usize> = None;
    let warp = job.warp_port.is_some();
    for conn in connections {
        if any_ready && !conn.ignore_rate_limit && is_cooling(state, &conn.id, now_ms()) {
            continue;
        }
        match attempt_connection(job, conn).await {
            Attempt::Live(mut live) => {
                let mut all = legs;
                all.append(&mut live.extra_activity);
                live.extra_activity = all;
                return Ok(SendOutcome::Live(live));
            }
            Attempt::ErrorFrame(reply) => {
                if !conn.ignore_rate_limit {
                    mark_cooling(state, &conn.id, now_ms() + cooldown_ms(&reply.headers));
                }
                tracing::warn!(
                    model = %model.id,
                    "custom connection error frame, trying next"
                );
                legs.push(super::send::failed_reply_leg(&reply, warp));
                last_reply_leg = Some(legs.len() - 1);
                last_reply = Some(reply);
            }
            Attempt::Reply(mut reply) => {
                // This key's rejection/quota/limit (incl.
                // 402 credits, quota-shaped 400, 200 error
                // envelope): next active connection gets
                // the request (disabled never in the walk).
                // Plain request-shaped 4xx is terminal.
                if crate::failover::connection_retryable(
                    reply.status,
                    &reply.body,
                    reply.content_type.as_deref(),
                ) {
                    if !conn.ignore_rate_limit {
                        mark_cooling(state, &conn.id, now_ms() + cooldown_ms(&reply.headers));
                    }
                    tracing::warn!(
                        model = %model.id,
                        status = reply.status,
                        "custom connection failed, trying next"
                    );
                    legs.push(super::send::failed_reply_leg(&reply, warp));
                    last_reply_leg = Some(legs.len() - 1);
                    last_reply = Some(reply);
                    continue;
                }
                // Success and non-retryable 4xx return at once.
                let mut all = legs;
                all.append(&mut reply.extra_activity);
                reply.extra_activity = all;
                return Ok(SendOutcome::Buffered(Box::new(reply)));
            }
            Attempt::Failed(mut error) => {
                // Warp SOCKS tunnel failure is the egress,
                // not this key: never park it, and
                // short-circuit the walk on the first one
                // — every remaining key shares the dead
                // tunnel. The hop layer rotates and
                // re-walks; prior failed legs ride along.
                if super::send::warp_tunnel_failure(warp, &error.message) {
                    let mut all = legs;
                    all.extend(std::mem::take(&mut error.extra_activity).into_vec());
                    error.extra_activity = all.into_boxed_slice();
                    return Err(error);
                }
                // Network/SSRF/key failure on this connection:
                // park it like a 5xx (except ignore-rate-limit)
                // and try the next; last error wins.
                if !conn.ignore_rate_limit {
                    mark_cooling(state, &conn.id, now_ms() + DEFAULT_COOLDOWN_MS);
                }
                legs.push(super::send::failed_error_leg(
                    &model.id,
                    &model.source,
                    &error,
                    warp,
                ));
                last_error = Some(error);
            }
        }
    }
    if let Some(mut reply) = last_reply {
        // Main row is this reply; its own leg duplicates it.
        if let Some(index) = last_reply_leg {
            legs.remove(index);
        }
        let mut all = legs;
        all.append(&mut reply.extra_activity);
        reply.extra_activity = all;
        return Ok(SendOutcome::Buffered(Box::new(reply)));
    }
    let mut error = last_error.unwrap_or_else(|| {
        forward_error_for(
            model,
            502,
            format!("{}: no connection available", node.prefix),
        )
    });
    // Main row is the last error; its leg (last pushed)
    // duplicates it. No-connection error has no leg.
    legs.pop();
    let mut all = legs;
    all.extend(std::mem::take(&mut error.extra_activity).into_vec());
    error.extra_activity = all.into_boxed_slice();
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_custom_output_only_down() {
        let body = TtValue::parse(
            r#"{"max_tokens":1000000,"max_completion_tokens":64,"max_output_tokens":999999}"#,
        )
        .expect("parse");
        let clamped = clamp_custom_output(&body, 32_768);
        assert_eq!(
            clamped.get("max_tokens").and_then(TtValue::as_f64),
            Some(32_768.0)
        );
        assert_eq!(
            clamped
                .get("max_completion_tokens")
                .and_then(TtValue::as_f64),
            Some(64.0),
            "small declared budget untouched"
        );
        assert_eq!(
            clamped.get("max_output_tokens").and_then(TtValue::as_f64),
            Some(32_768.0)
        );
        // Unknown cap (0): verbatim.
        assert_eq!(
            clamp_custom_output(&body, 0)
                .get("max_tokens")
                .and_then(TtValue::as_f64),
            Some(1_000_000.0)
        );
    }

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
        // Embedded loopback (compatible/NAT64/6to4) is
        // gated like plain loopback; reserved v4 and
        // embedded metadata stay blocked even allowed.
        for private in ["::7f00:1", "64:ff9b::7f00:1", "2002:7f00:1::"] {
            assert!(classify_custom_ip(ip(private), false).is_err(), "{private}");
            assert!(classify_custom_ip(ip(private), true).is_ok(), "{private}");
        }
        for blocked in ["0.0.0.1", "192.0.0.1", "240.0.0.1", "64:ff9b::a9fe:a9fe"] {
            assert!(classify_custom_ip(ip(blocked), true).is_err(), "{blocked}");
        }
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

    #[test]
    fn disable_fallback_still_walks_intra_provider_keys() {
        // disableFallback stops cross-provider/model
        // fallback only; keys inside this provider
        // still fail over in priority order.
        let connections = vec!["first", "second"];
        assert_eq!(walk_candidates(&connections, true), ["first", "second"]);
        assert_eq!(walk_candidates(&connections, false), ["first", "second"]);
        assert_eq!(walk_candidates::<&str>(&[], true).len(), 0);
    }

    #[test]
    fn ovh_thinking_fields_stripped() {
        let mut body = TtValue::parse(
            r#"{"model":"ovh/x","preserve_thinking":true,"chat_template_kwargs":{"a":1},"enable_thinking":false,"temperature":0.5}"#,
        )
        .expect("parse");
        strip_ovh_thinking_fields(&mut body);
        for key in [
            "preserve_thinking",
            "chat_template_kwargs",
            "enable_thinking",
        ] {
            assert!(body.get(key).is_none(), "{key} stripped");
        }
        assert_eq!(body.get("temperature").and_then(TtValue::as_f64), Some(0.5));
    }

    #[test]
    fn retry_after_parks_connection() {
        // 429 park (OVHcloud included): Retry-After
        // seconds win, clamped; absent/garbled = 60s.
        let headers = BTreeMap::from([("retry-after".to_string(), "120".to_string())]);
        assert_eq!(cooldown_ms(&headers), 120_000);
        let headers = BTreeMap::from([("retry-after".to_string(), "99999".to_string())]);
        assert_eq!(cooldown_ms(&headers), MAX_COOLDOWN_MS);
        assert_eq!(cooldown_ms(&BTreeMap::new()), DEFAULT_COOLDOWN_MS);
    }

    #[test]
    fn media_reply_caps_named_per_lane() {
        assert_eq!(media_reply_cap("embeddings"), 64 * 1024 * 1024);
        assert_eq!(media_reply_cap("rerank"), 16 * 1024 * 1024);
        assert_eq!(media_reply_cap("moderations"), 8 * 1024 * 1024);
        assert_eq!(media_reply_cap("images/generations"), 64 * 1024 * 1024);
        assert_eq!(media_reply_cap("images/edits"), 64 * 1024 * 1024);
        assert_eq!(media_reply_cap("audio/speech"), 32 * 1024 * 1024);
        assert_eq!(media_reply_cap("audio/transcriptions"), 32 * 1024 * 1024);
        assert_eq!(media_reply_cap("audio/translations"), 32 * 1024 * 1024);
        assert_eq!(media_reply_cap("unknown"), MAX_MEDIA_REPLY_BYTES);
        // Append boundary: exactly at cap ok, one byte
        // over refused with nothing appended.
        let mut body = Vec::new();
        assert!(append_capped(&mut body, b"abcd", 4));
        assert_eq!(body, b"abcd");
        assert!(!append_capped(&mut body, b"e", 4));
        assert_eq!(body, b"abcd", "oversize chunk not appended");
        let mut body = Vec::new();
        assert!(!append_capped(&mut body, b"abcde", 4));
        assert_eq!(body, [] as [u8; 0]);
    }
}
