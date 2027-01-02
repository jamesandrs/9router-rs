//! Buddy inference lanes: forced-stream chat with
//! intra-provider account failover only (never
//! cross-provider; `disableFallback` does not stop the
//! same-provider walk, matching the Qoder/MiniMax
//! correction). `CodeBuddy` transform/headers/errors port
//! Go `proxy/executor/codebuddy.go`; `WorkBuddy` body
//! repair + attribution port `provider_workbuddy.go` +
//! `workbuddy_{headers,history,schema}.go`. Buffered:
//! the upstream stream is read whole (10 `MiB` cap),
//! re-emitted for stream clients and folded to one
//! `chat.completion` otherwise.

use futures_core::Stream;
use serde_json::{Map, Value, json};

use super::auth::{fresh_token, refresh};
use super::wb_history::{repair_history, sanitize_body};
use super::{Spec, base_url, client_timeout, spec, text, workbuddy};
use crate::providers::oauth::OAuthCredentials;
use crate::state::AppState;

const MAX_SSE_BYTES: usize = 10 << 20;
const CODEBUDDY_SYSTEM: &str = "You are CodeBuddy Code.";
const CHANNEL_MARKERS: [&str; 3] = [
    "You are Claude Code, Anthropic's official CLI for Claude.",
    "x-anthropic-billing-header",
    "Main branch (you will usually use this for PRs):",
];

/// Bare wire model id: strip this lane's published
/// prefix spellings only.
pub(crate) fn bare_model(provider: &str, id: &str) -> String {
    let spellings: &[&str] = match provider {
        "workbuddy" => &["wb/", "workbuddy/"],
        "codebuddy-cn" => &["cbcn/", "codebuddy-cn/"],
        "codebuddy-intl" => &["cbai/", "codebuddy-intl/"],
        _ => &[],
    };
    for spelling in spellings {
        if let Some(rest) = id.strip_prefix(spelling) {
            return rest.to_string();
        }
    }
    id.to_string()
}

fn channel_regex() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)you are claude code|claude.?code.+official.+cli|anthropic.+official.+cli|anxthxropic.+official.+cli|you are (?:cursor|windsurf|cline|aider|continue|copilot|cody)|you are an? (?:ai )?(?:coding |code )?agent|cc_entrypoint\s*=\s*(?:cli|vscode|jetbrains|gui)|claude.?code.+issues|give feedback.+claude.?code|you are .{0,30}(?:powerful )?ai agent|orchestration capabilities|OhMyOpenCode|<agent-identity>|<Role>|<Behavior_Instructions>",
        )
        .expect("static channel-marker regex")
    })
}

fn sanitize_channel_markers(text: &str) -> String {
    let mut result = text.to_string();
    for marker in CHANNEL_MARKERS {
        if result.contains(marker) {
            result = result.replace(marker, "[external-client-identity]");
        }
    }
    channel_regex()
        .replace_all(&result, "[external-client-identity]")
        .into_owned()
}

fn message_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| match b {
                Value::String(s) => Some(s.clone()),
                _ => b.get("text").and_then(Value::as_str).map(str::to_string),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Normalize every effort spelling to `reasoning_effort`
/// verbatim (`max` stays `max`); alternate keys removed
/// so they cannot conflict upstream; none/off drops it.
fn normalize_buddy_effort(body: &mut serde_json::Map<String, Value>) {
    let effort = crate::forward::log_detail::effort_level_serde(&Value::Object(body.clone()));
    body.remove("output_config");
    if let Some(reasoning) = body.get_mut("reasoning").and_then(Value::as_object_mut) {
        reasoning.remove("effort");
    }
    if effort.is_empty() || matches!(effort.as_str(), "none" | "off" | "disabled") {
        body.remove("reasoning_effort");
    } else {
        body.insert("reasoning_effort".into(), json!(effort));
    }
}

/// `CodeBuddy` body transform (Go `transformCodebuddyBody`):
/// force stream, reasoning opt-in, one leading system
/// message with channel markers neutralized, user
/// content as typed blocks, `reasoning_content` renamed.
pub(crate) fn transform_codebuddy_body(parsed: &Value, bare: &str) -> Value {
    let mut body = parsed.as_object().cloned().unwrap_or_default();
    body.insert("model".into(), json!(bare));
    body.insert("stream".into(), json!(true));
    normalize_buddy_effort(&mut body);
    if body.contains_key("reasoning_effort") {
        body.insert("reasoning_summary".into(), json!("auto"));
    }
    let input = body
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut system_parts = vec![CODEBUDDY_SYSTEM.to_string()];
    let mut others: Vec<Value> = Vec::new();
    for raw in &input {
        let Some(message) = raw.as_object() else {
            continue;
        };
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match role {
            "system" | "developer" => {
                let cleaned = sanitize_channel_markers(&message_text(message.get("content")));
                let cleaned = cleaned.trim();
                if !cleaned.is_empty() && cleaned != CODEBUDDY_SYSTEM {
                    system_parts.push(cleaned.to_string());
                }
            }
            "user" => {
                let mut copy = message.clone();
                rename_reasoning(&mut copy);
                if let Some(Value::String(s)) = copy.get("content").cloned() {
                    copy.insert("content".into(), json!([{"type": "text", "text": s}]));
                }
                others.push(Value::Object(copy));
            }
            "assistant" => {
                let mut copy = message.clone();
                rename_reasoning(&mut copy);
                match copy.get("content").cloned() {
                    Some(Value::String(s)) => {
                        copy.insert("content".into(), json!(sanitize_channel_markers(&s)));
                    }
                    Some(Value::Array(blocks)) => {
                        let blocks = blocks
                            .into_iter()
                            .map(|mut block| {
                                if let Value::Object(map) = &mut block
                                    && let Some(t) =
                                        map.get("text").and_then(Value::as_str).map(str::to_string)
                                {
                                    map.insert("text".into(), json!(sanitize_channel_markers(&t)));
                                }
                                block
                            })
                            .collect();
                        copy.insert("content".into(), Value::Array(blocks));
                    }
                    _ => {}
                }
                others.push(Value::Object(copy));
            }
            _ => others.push(raw.clone()),
        }
    }
    let mut messages = vec![json!({
        "role": "system",
        "content": system_parts.join("\n\n"),
    })];
    messages.extend(others);
    body.insert("messages".into(), Value::Array(messages));
    Value::Object(body)
}

fn rename_reasoning(message: &mut Map<String, Value>) {
    if let Some(rc) = message
        .get("reasoning_content")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    {
        message.insert("reasoning".into(), json!(rc));
        message.remove("reasoning_content");
    }
}

/// `WorkBuddy` body transform: sanitize, repair history,
/// force stream (Go `ForwardWorkBuddy`).
pub(crate) fn transform_workbuddy_body(parsed: &Value, bare: &str) -> Value {
    let mut body = parsed.as_object().cloned().unwrap_or_default();
    body.insert("model".into(), json!(bare));
    normalize_buddy_effort(&mut body);
    sanitize_body(&mut body);
    repair_history(&mut body);
    body.insert("stream".into(), json!(true));
    Value::Object(body)
}

fn random_hex_id() -> String {
    crate::qoder::uuid().unwrap_or_default().replace('-', "")
}

/// RFC-4122-v5-shaped UUID from SHA-1 (Go
/// `stableConversationUUID`, JS executor parity).
pub(crate) fn stable_conversation_uuid(key: &str) -> String {
    use sha1::Digest as _;
    let sum = sha1::Sha1::digest(key.as_bytes());
    let mut b = [0_u8; 16];
    b.copy_from_slice(&sum[..16]);
    b[6] = (b[6] & 0x0f) | 0x50;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

fn first_user_text(body: &Value) -> String {
    for message in body
        .get("messages")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        if message.get("role").and_then(Value::as_str) == Some("user") {
            return message_text(message.get("content"));
        }
    }
    String::new()
}

/// `CodeBuddy` chat headers (Go `codebuddyHeaders`): CN
/// tracks the current Tencent CLI build, intl keeps its
/// own; `ck_` API keys take the `WorkBuddy`-runtime
/// identity block; intl `OAuth` adds trace/model ids.
pub(crate) fn codebuddy_headers(spec: &Spec, token: &str, body: &Value) -> Vec<(String, String)> {
    let request_id = random_hex_id();
    let conversation_request_id = random_hex_id();
    let cli_version = if spec.provider == "codebuddy-cn" {
        "2.133.1"
    } else {
        "2.108.1"
    };
    let session_key = ["session_id", "prompt_cache_key"]
        .iter()
        .find_map(|k| {
            body.get(*k)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .map_or_else(|| first_user_text(body), str::to_string);
    let conversation_id = if session_key.is_empty() {
        crate::qoder::uuid().unwrap_or_default()
    } else {
        stable_conversation_uuid(&format!("codebuddy:{session_key}"))
    };
    let domain = if spec.provider == "codebuddy-cn" {
        "www.codebuddy.cn"
    } else {
        "www.codebuddy.ai"
    };
    let mut headers: Vec<(String, String)> = vec![
        (
            "content-type".into(),
            "application/json; charset=utf-8".into(),
        ),
        (
            "user-agent".into(),
            format!("CLI/{cli_version} CodeBuddy/{cli_version}"),
        ),
        ("x-product".into(), "SaaS".into()),
        ("x-app".into(), "cli".into()),
        ("x-ide-type".into(), "CLI".into()),
        ("x-ide-name".into(), "CLI".into()),
        ("x-ide-version".into(), cli_version.into()),
        ("x-private-data".into(), "false".into()),
        ("x-requested-with".into(), "XMLHttpRequest".into()),
        ("x-codebuddy-request".into(), "1".into()),
        ("x-domain".into(), domain.into()),
        ("x-stainless-runtime".into(), "node".into()),
        ("x-stainless-runtime-version".into(), "v24.11.1".into()),
        ("x-stainless-lang".into(), "js".into()),
        ("x-stainless-arch".into(), "x64".into()),
        ("x-stainless-os".into(), "Windows".into()),
        ("x-stainless-package-version".into(), "6.25.0".into()),
        ("x-stainless-helper-method".into(), "stream".into()),
        ("x-stainless-retry-count".into(), "0".into()),
        ("x-request-id".into(), request_id.clone()),
        ("x-conversation-id".into(), conversation_id),
        ("x-conversation-request-id".into(), conversation_request_id),
        ("x-conversation-message-id".into(), request_id),
        ("x-agent-intent".into(), "craft".into()),
        ("x-agent-purpose".into(), "conversation".into()),
    ];
    if spec.provider == "codebuddy-intl" && !token.starts_with("ck_") {
        headers.push(("x-trace-id".into(), random_hex_id()));
        if let Some(model) = body.get("model").and_then(Value::as_str)
            && !model.is_empty()
        {
            headers.push(("x-model-id".into(), model.to_string()));
        }
    }
    if token.starts_with("ck_") {
        headers.retain(|(k, _)| k != "x-domain" && k != "x-ide-type");
        // Last 8 chars, not bytes: a non-ASCII suffix
        // byte-sliced mid-char and panicked.
        let last8: String = token
            .chars()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        headers.push(("x-api-key".into(), token.to_string()));
        headers.push(("x-user-id".into(), format!("anonymous_{last8}")));
        headers.push(("x-ide-type".into(), "WorkBuddy".into()));
        headers.push(("x-agent-runtime".into(), "local-agent".into()));
    }
    headers
}

/// `CodeBuddy` frequency-limit verdict (Go
/// `isCodebuddyRateLimit`): code 6004 or the limit
/// wording in any message field.
pub(crate) fn is_rate_limit(body: &[u8]) -> bool {
    let Ok(data) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    if super::code_of(&data) == 6004 {
        return true;
    }
    let msg = text(&data, &["msg", "message"]);
    let msg = if msg.is_empty() {
        text(&data["error"], &["message"])
    } else {
        msg
    };
    let lower = msg.to_lowercase();
    msg.contains("超出频率限制") || msg.contains("限额") || lower.contains("frequency limit")
}

/// Empty `finish_reason`/`stop_reason` becomes null
/// (Go `NormalizeEmptyFinishReason`): `CodeBuddy` pads
/// per-choice frames with `""` and closes with a bare
/// `[DONE]`.
pub(crate) fn normalize_empty_finish(body: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(body);
    let mut out = text.into_owned();
    for field in ["finish_reason", "stop_reason"] {
        for spelling in [format!("\"{field}\":\"\""), format!("\"{field}\": \"\"")] {
            out = out.replace(&spelling, &format!("\"{field}\":null"));
        }
    }
    out.into_bytes()
}

fn error_message(body: &[u8]) -> String {
    let parsed: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let msg = text(&parsed["error"], &["message"]);
    let msg = if msg.is_empty() {
        text(&parsed, &["msg", "message", "error"])
    } else {
        msg
    };
    if msg.is_empty() {
        String::from_utf8_lossy(body)
            .trim()
            .chars()
            .take(500)
            .collect()
    } else {
        msg
    }
}

fn reply(
    model: &crate::ModelDef,
    connection_id: &str,
    status: u16,
    content_type: &str,
    body: Vec<u8>,
) -> crate::UpstreamReply {
    crate::UpstreamReply {
        status,
        content_type: Some(content_type.into()),
        headers: std::collections::BTreeMap::new(),
        body,
        model_id: model.id.clone(),
        source: model.source.clone(),
        connection_id: connection_id.to_string(),
        responses_wire: false,
        extra_activity: vec![],
        guardrail_stream_block: false,
        warp: crate::WarpMark::new(false, false),
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: std::collections::BTreeMap::new(),
        provider_response_payload: String::new(),
    }
}

fn error_reply(
    model: &crate::ModelDef,
    connection_id: &str,
    status: u16,
    message: &str,
) -> crate::UpstreamReply {
    reply(
        model,
        connection_id,
        status,
        "application/json",
        json!({"error": {"message": message, "type": "upstream_error", "code": status}})
            .to_string()
            .into_bytes(),
    )
}

/// In-band SSE error frame (HTTP 200 stream carrying an
/// `error` object), if any.
fn inband_error(body: &[u8]) -> Option<(u16, String)> {
    for line in String::from_utf8_lossy(body).lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if let Some(error) = chunk.get("error").filter(|e| !e.is_null()) {
            if is_rate_limit(data.as_bytes()) {
                return Some((429, "CodeBuddy frequency limit (6004)".into()));
            }
            let message = text(error, &["message"]);
            return Some((
                502,
                if message.is_empty() {
                    "upstream event stream carried an error".into()
                } else {
                    format!("upstream event stream carried an error: {message}")
                },
            ));
        }
        if super::code_of(&chunk) == 6004 {
            return Some((429, "CodeBuddy frequency limit (6004)".into()));
        }
    }
    None
}

/// Fold/normalize one 2xx upstream body for the client.
fn success_reply(
    model: &crate::ModelDef,
    connection_id: &str,
    stream: bool,
    content_type: Option<&str>,
    body: &[u8],
) -> crate::UpstreamReply {
    if let Some((status, message)) = inband_error(body) {
        return error_reply(model, connection_id, status, &message);
    }
    let looks_sse = crate::looks_like_sse(body, content_type);
    if !looks_sse {
        // Plain JSON completion (or a rate-limit envelope
        // wearing 200): pass through, 6004 still maps.
        if is_rate_limit(body) {
            return error_reply(
                model,
                connection_id,
                429,
                "CodeBuddy frequency limit (6004)",
            );
        }
        return reply(model, connection_id, 200, "application/json", body.to_vec());
    }
    let normalized = normalize_empty_finish(body);
    if stream {
        return reply(model, connection_id, 200, "text/event-stream", normalized);
    }
    match crate::fold_chat_sse(
        &normalized,
        &model.id,
        crate::forward::reply::FoldTools::Passthrough,
    ) {
        Ok(completion) => reply(
            model,
            connection_id,
            200,
            "application/json",
            completion.to_json_string().into_bytes(),
        ),
        Err(message) => error_reply(model, connection_id, 502, &message),
    }
}

async fn dial(
    spec: &Spec,
    base: Option<&str>,
    token: &str,
    body: &Value,
    capture: &crate::ProviderCapture,
) -> Result<(u16, Option<String>, Vec<u8>), String> {
    let url = format!(
        "{}/v2/chat/completions",
        base.map_or_else(|| base_url(spec), str::to_string)
    );
    let payload = body.to_string().into_bytes();
    let headers: Vec<(String, String)> = if spec.provider == "workbuddy" {
        let mut headers = workbuddy::client_headers();
        if let Value::Object(map) = body {
            headers.extend(workbuddy::headers(map));
        }
        headers.push(("content-type".into(), "application/json".into()));
        headers
    } else {
        codebuddy_headers(spec, token, body)
    };
    crate::capture_provider_request_url(capture, &url, &payload, headers.iter().cloned().collect());
    let mut req = client_timeout(180)?
        .post(&url)
        .header("authorization", format!("Bearer {token}"))
        .header("accept", "text/event-stream");
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let resp = req
        .body(payload)
        .send()
        .await
        .map_err(|e| format!("{} upstream request failed: {e}", spec.name))?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    // Stream under the cap: abort as soon as the reply
    // exceeds it (Qoder pattern).
    let mut stream = crate::forward::stream::wreq_chunk_stream(resp);
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(chunk) =
        std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_next(cx)).await
    {
        let chunk = chunk.map_err(|e| format!("{} upstream read failed: {e}", spec.name))?;
        if bytes.len() + chunk.len() > MAX_SSE_BYTES {
            return Err(format!("{} reply too large", spec.name));
        }
        bytes.extend_from_slice(&chunk);
    }
    crate::capture_provider_response(capture, &bytes);
    Ok((status, content_type, bytes))
}

async fn send_one(
    state: &AppState,
    spec: &Spec,
    base: Option<&str>,
    creds: &OAuthCredentials,
    model: &crate::ModelDef,
    parsed: &Value,
    capture: &crate::ProviderCapture,
) -> crate::UpstreamReply {
    let bare_id = bare_model(spec.provider, &model.id);
    let body = if spec.provider == "workbuddy" {
        transform_workbuddy_body(parsed, &bare_id)
    } else {
        transform_codebuddy_body(parsed, &bare_id)
    };
    let stream = parsed["stream"].as_bool().unwrap_or(false);
    let mut token = fresh_token(state, creds).await;
    for attempt in 0..2 {
        match dial(spec, base, &token, &body, capture).await {
            Ok((status, content_type, bytes)) => {
                if status == 401
                    && attempt == 0
                    && creds.auth_type == "oauth"
                    && let Ok(new) = refresh(state, creds).await
                {
                    token = new;
                    continue;
                }
                if (200..300).contains(&status) {
                    return success_reply(
                        model,
                        &creds.id,
                        stream,
                        content_type.as_deref(),
                        &bytes,
                    );
                }
                if is_rate_limit(&bytes) {
                    return error_reply(model, &creds.id, 429, "CodeBuddy frequency limit (6004)");
                }
                return error_reply(model, &creds.id, status, &error_message(&bytes));
            }
            Err(message) => return error_reply(model, &creds.id, 502, &message),
        }
    }
    error_reply(model, &creds.id, 502, "unreachable")
}

/// Buffered chat send across this lane's active
/// accounts: priority order, first success wins.
/// Intra-provider only — accounts of another lane are
/// never dialed, and `disable_fallback` (cross-provider)
/// does not pin the first account.
pub(crate) async fn send_chat(
    state: &AppState,
    model: &crate::ModelDef,
    parsed: &Value,
    disable_fallback: bool,
    capture: &crate::ProviderCapture,
) -> Result<crate::UpstreamReply, Box<crate::ForwardError>> {
    send_chat_at(state, None, model, parsed, disable_fallback, capture).await
}

/// [`send_chat`] with an explicit gateway base (loopback
/// stub seam for tests; production passes `None`).
pub(crate) async fn send_chat_at(
    state: &AppState,
    base: Option<&str>,
    model: &crate::ModelDef,
    parsed: &Value,
    disable_fallback: bool,
    capture: &crate::ProviderCapture,
) -> Result<crate::UpstreamReply, Box<crate::ForwardError>> {
    let provider = model.source.clone();
    let spec = spec(&provider)
        .ok_or_else(|| crate::forward_error(400, format!("unknown buddy provider {provider}")))?;
    let accounts: Vec<OAuthCredentials> = crate::forward::send::strategy_ordered(
        state,
        &provider,
        crate::checkin::active_accounts(state, &[&provider])
            .into_iter()
            .filter(|c| !c.access.trim().is_empty())
            .collect(),
        disable_fallback,
    );
    if accounts.is_empty() {
        return Err(crate::forward_error(
            401,
            format!("no active {provider} connection; connect first"),
        ));
    }
    let mut last: Option<crate::UpstreamReply> = None;
    for creds in &accounts {
        let reply = send_one(state, &spec, base, creds, model, parsed, capture).await;
        if (200..300).contains(&reply.status) {
            return Ok(reply);
        }
        // Plain request-shaped 4xx is terminal: do not
        // dial every account with the same bad request.
        if !crate::failover::connection_retryable(
            reply.status,
            &reply.body,
            reply.content_type.as_deref(),
        ) {
            return Ok(reply);
        }
        last = Some(reply);
    }
    Ok(last.expect("at least one account"))
}

#[cfg(test)]
mod tests;
