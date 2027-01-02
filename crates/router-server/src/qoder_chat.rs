//! Qoder inference lane, ported from 9router-go
//! `internal/proxy/executor/qoder_{forward,request,request_normalize,
//! encoding,sse,catalog,aliases,endpoints}.go` (itself a port of
//! `decolua/9router` `open-sse` qoder executor + magpie plugin wire
//! contract). Buffered: Qoder only ever streams, so the envelope
//! `SSE` is read whole (10 `MiB` cap, Go `maxQoderSSEBytes`), unwrapped
//! to plain `OpenAI` `SSE`, and folded to one `chat.completion` when the
//! client did not ask to stream. Named gaps vs Go: no live
//! streaming commit, no queue-status polling/replay (10605 answers
//! an honest retryable 503), no attachment upload rewrite, no
//! context-tier or prompt-compat rewrites, catalog fetched per
//! request (no 1h cache).

use futures_core::Stream;
use serde_json::{Value, json};

use crate::qoder::{CosyCreds, advertised_id, cosy_headers, cosy_headers_body};
use crate::state::AppState;

const CHAT_SIG_PATH: &str = "/api/v2/service/pro/sse/agent_chat_generation";
const DEFAULT_MAX_TOKENS: i64 = 32_768;
const MAX_SSE_BYTES: usize = 10 << 20;

/// Streaming reply accumulator with a hard cap: an
/// over-cap chunk is rejected before buffering, so peak
/// memory stays at the cap, never the full upstream body.
struct CappedBody {
    buf: Vec<u8>,
    cap: usize,
}

impl CappedBody {
    fn new(cap: usize) -> Self {
        Self {
            buf: Vec::new(),
            cap,
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Result<(), ()> {
        if self.buf.len() + chunk.len() > self.cap {
            return Err(());
        }
        self.buf.extend_from_slice(chunk);
        Ok(())
    }

    fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

const ALIASES: [(&str, &str); 9] = [
    ("qwen3.8-flash", "qfmodel"),
    ("qwen3.8-max", "qmodel_38max"),
    ("qwen3.7-max", "qmodel_latest"),
    ("qwen3.7-plus", "qmodel"),
    ("deepseek-v4-pro", "dmodel"),
    ("deepseek-v4-flash", "dfmodel"),
    ("glm-5.2", "gm51model"),
    ("kimi-k2.7", "kmodel"),
    ("minimax-m3", "mmodel"),
];

/// Loopback stub override for local smoke only (Kiro pattern):
/// never a dashboard-steerable SSRF seam.
fn stub_base() -> Option<String> {
    let base = std::env::var("QODER_UPSTREAM_BASE").ok()?;
    let rest = base.strip_prefix("http://")?;
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        Some(base.trim_end_matches('/').to_string())
    } else {
        None
    }
}

fn is_cn(provider: &str) -> bool {
    matches!(provider, "qoder-cn" | "qoder-team")
}

/// Chat host per site/token kind (Go `qoderInferenceHost`):
/// intl job tokens (`jt-`) api2, device tokens api3, CN one
/// gateway for every kind.
fn chat_url(base: Option<&str>, provider: &str, token: &str) -> String {
    let root = match base {
        Some(base) => format!("{base}/algo"),
        None if is_cn(provider) => "https://gateway.qoder.com.cn/algo".into(),
        None if token.trim().starts_with("jt-") => "https://api2.qoder.sh/algo".into(),
        None => "https://api3.qoder.sh/algo".into(),
    };
    format!("{root}{CHAT_SIG_PATH}?FetchKeys=llm_model_result&AgentId=agent_common&Encode=1")
}

fn list_url(base: Option<&str>, provider: &str, token: &str) -> String {
    match base {
        Some(base) => format!("{base}/algo/api/v2/model/list"),
        None => crate::qoder::model_list_url(provider, token).to_string(),
    }
}

/// Resolve signing identity for one connection (Go
/// `qoderResolveCredential`): PAT (`pt-`) exchanges for a job
/// token and recovers the user id; device/job tokens pass.
async fn resolve_creds(
    base: Option<&str>,
    creds: &crate::providers::oauth::OAuthCredentials,
) -> Result<CosyCreds, String> {
    let provider = creds.provider.as_str();
    let mut token = creds.access.trim().to_string();
    if token.is_empty() {
        return Err("qoder credential is missing accessToken; reconnect the account".into());
    }
    let mut user_id = crate::checkin::data_field(&creds.data, &["userId", "user_id", "id"]);
    if token.starts_with("pt-") && base.is_none() {
        token = crate::qoder::exchange_job_token(provider, &token).await?;
        if user_id.is_empty() {
            // Best-effort userinfo recovery (Go FetchQoderUserID).
            let url = format!(
                "{}/api/v1/userinfo",
                if is_cn(provider) {
                    "https://openapi.qoder.com.cn"
                } else {
                    "https://openapi.qoder.sh"
                }
            );
            if let Ok(resp) = crate::qoder::client_timeout(20)?
                .get(&url)
                .header("authorization", format!("Bearer {token}"))
                .header("accept", "application/json")
                .header("user-agent", "qodercli/1.0.0")
                .send()
                .await
                && let Ok(bytes) = resp.bytes().await
                && let Ok(ui) = serde_json::from_slice::<Value>(&bytes)
            {
                user_id = ["id", "userId", "user_id"]
                    .iter()
                    .find_map(|k| ui[*k].as_str().map(str::trim).filter(|s| !s.is_empty()))
                    .unwrap_or_default()
                    .to_string();
            }
        }
    }
    if user_id.is_empty() {
        return Err("qoder credential is missing userId; reconnect the account".into());
    }
    Ok(CosyCreds {
        user_id,
        token,
        name: crate::checkin::data_field(&creds.data, &["name", "displayName"]),
        email: creds.email.clone(),
        machine_id: crate::checkin::data_field(&creds.data, &["machineId", "machine_id"]),
    })
}

/// Raw catalogue entries for one account (Go
/// `qoderFetchCatalogOnce`): `model_config` is echoed from here,
/// so chat fetches it itself rather than depending on a prior
/// dashboard sync.
async fn fetch_catalog(
    base: Option<&str>,
    provider: &str,
    creds: &CosyCreds,
) -> Result<Vec<Value>, String> {
    let url = list_url(base, provider, &creds.token);
    let headers = cosy_headers(&url, creds)?;
    let mut req = crate::qoder::client_timeout(30)?
        .get(&url)
        .header("accept", "application/json")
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
        return Err(format!("qoder model list returned {status}"));
    }
    let body: Value =
        serde_json::from_slice(&bytes).map_err(|_| "qoder model list was not JSON".to_string())?;
    let chat = body["chat"]
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or("qoder model list carried no models")?;
    Ok(chat.clone())
}

/// Bare key for a wire id (Go `qoderModelKey` + alias table +
/// catalogue display names): `qd/qfmodel`, `qoder/qwen3.8-flash`
/// and the display-name id all land on the raw key.
fn resolve_key(catalog: &[Value], wire: &str) -> String {
    let bare = wire
        .trim()
        .split_once('/')
        .filter(|(p, _)| {
            matches!(
                *p,
                "qd" | "qoder" | "qdcn" | "qoder-cn" | "qdteam" | "qoder-team"
            )
        })
        .map_or(wire.trim(), |(_, rest)| rest)
        .to_string();
    for entry in catalog {
        let key = entry["key"].as_str().unwrap_or_default();
        if key == bare
            || advertised_id(entry["display_name"].as_str().unwrap_or_default(), key) == bare
        {
            return key.to_string();
        }
    }
    ALIASES
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&bare))
        .map_or(bare, |(_, key)| (*key).to_string())
}

/// `model_config` for a key: live catalogue wins; static
/// Sonus/Cantus blocks are the last resort (Go
/// `qoderStaticModelConfigs`); unknown keys fail named.
fn model_config(catalog: &[Value], key: &str) -> Option<Value> {
    if let Some(entry) = catalog.iter().find(|e| e["key"].as_str() == Some(key)) {
        let mut config = entry.clone();
        config["key"] = json!(key);
        return Some(config);
    }
    let display = match key {
        "smodel" => "Sonus",
        "cmodel" => "Cantus",
        _ => return None,
    };
    Some(json!({
        "model": "", "format": "openai", "source": "system", "url": "",
        "key": key, "display_name": display,
        "is_vl": true, "is_reasoning": true, "max_input_tokens": 180_000,
    }))
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Content shaping (Go `qoderNormalizeContent`): text-only
/// flattens to a string; images stay `OpenAI` `image_url` parts.
fn normalize_content(content: &Value) -> Value {
    let Value::Array(blocks) = content else {
        return json!(text_of(content));
    };
    let mut out: Vec<Value> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    let mut has_image = false;
    for block in blocks {
        let image_url = match block["type"].as_str() {
            Some("image_url") => block["image_url"]["url"]
                .as_str()
                .or_else(|| block["image_url"].as_str())
                .map(str::to_string),
            Some("image") => {
                let source = &block["source"];
                if source["type"].as_str() == Some("base64") {
                    source["data"].as_str().map(|data| {
                        format!(
                            "data:{};base64,{data}",
                            source["media_type"].as_str().unwrap_or("image/png")
                        )
                    })
                } else {
                    source["url"].as_str().map(str::to_string)
                }
            }
            _ => None,
        };
        if let Some(url) = image_url {
            out.push(json!({"type":"image_url","image_url":{"url":url}}));
            has_image = true;
        } else if let Some(text) = block["text"].as_str().filter(|t| !t.is_empty()) {
            if has_image {
                out.push(json!({"type":"text","text":text}));
            } else {
                texts.push(text.to_string());
            }
        }
    }
    if !has_image {
        return json!(texts.join("\n"));
    }
    if !texts.is_empty() {
        out.insert(0, json!({"type":"text","text":texts.join("\n")}));
    }
    Value::Array(out)
}

/// System/developer merge + content normalize (Go
/// `qoderNormalizedMessages`).
fn normalized_messages(parsed: &Value) -> (Vec<Value>, String) {
    let mut system_parts = Vec::new();
    let mut out = Vec::new();
    for msg in parsed["messages"].as_array().map_or(&[][..], Vec::as_slice) {
        if matches!(msg["role"].as_str(), Some("system" | "developer")) {
            let text = text_of(&msg["content"]);
            if !text.is_empty() {
                system_parts.push(text);
            }
        } else {
            let mut cloned = msg.clone();
            cloned["content"] = normalize_content(&msg["content"]);
            out.push(cloned);
        }
    }
    (out, system_parts.join("\n\n"))
}

fn stable_hash(prefix: &str, parts: &[&str]) -> String {
    let mut buf = prefix.as_bytes().to_vec();
    for part in parts {
        buf.push(0);
        buf.extend_from_slice(part.as_bytes());
    }
    router_core::sha256::hex_digest(&buf)[..16].to_string()
}

fn positive_int(v: &Value) -> i64 {
    v.as_i64().filter(|n| *n > 0).unwrap_or(0)
}

/// `OpenAI` body -> Qoder payload (Go
/// `buildQoderChatRequestWithAttachments`, minus attachments/
/// tier/prompt-compat): forwarding the `OpenAI` body verbatim
/// earns 400 "flow nodes found for router `agent_router`".
fn build_payload(parsed: &Value, key: &str, config: &Value, user_id: &str) -> Value {
    let (messages, system) = normalized_messages(parsed);
    let mut wire = Vec::new();
    if !system.is_empty() {
        wire.push(json!({"role":"system","content":system}));
    }
    wire.extend(messages.iter().cloned());
    let tools = parsed["tools"].as_array().cloned().unwrap_or_default();
    let mut max_tokens = positive_int(&config["max_output_tokens"]);
    if max_tokens == 0 {
        max_tokens = DEFAULT_MAX_TOKENS;
    }
    for field in ["max_tokens", "max_completion_tokens"] {
        let requested = positive_int(&parsed[field]);
        if requested > 0 && requested < max_tokens {
            max_tokens = requested;
        }
    }
    let last_user = messages
        .iter()
        .rev()
        .find(|m| m["role"].as_str() == Some("user"))
        .map_or_else(String::new, |m| text_of(&m["content"]));
    let session_id = stable_hash("qoder-session", &[user_id, key]);
    let record_id = {
        let mut parts: Vec<String> = vec![key.to_string()];
        for msg in &wire {
            if let Some(role) = msg["role"].as_str().filter(|r| !r.is_empty()) {
                parts.push(role.to_string());
            }
            match &msg["content"] {
                Value::String(s) if !s.is_empty() => parts.push(s.clone()),
                Value::Array(_) => parts.push(msg["content"].to_string()),
                _ => {}
            }
        }
        if !tools.is_empty() {
            parts.push(Value::Array(tools.clone()).to_string());
        }
        parts.push(format!("mt={max_tokens}"));
        let refs: Vec<&str> = parts.iter().map(String::as_str).collect();
        stable_hash("qoder-record", &refs)
    };
    // model_config echoed minus `source` (Go
    // qoderChatModelConfig: source:"system" lands in the
    // managed queue lane); header keeps reporting it.
    let mut chat_config = config.clone();
    if let Some(obj) = chat_config.as_object_mut() {
        obj.remove("source");
    }
    let name: String = last_user.chars().take(30).collect();
    let mut parameters = json!({"max_tokens": max_tokens});
    let effort = crate::forward::log_detail::effort_level_serde(parsed);
    if crate::forward::log_detail::effort_budget(&effort).is_some() {
        // Preserve verbatim (`max` stays `max`) in the
        // OpenAI-shaped parameters bag.
        parameters["reasoning_effort"] = json!(effort);
    }
    json!({
        "request_id": crate::qoder::uuid().unwrap_or_default(),
        "request_set_id": record_id,
        "chat_record_id": record_id,
        "session_id": session_id,
        "stream": true,
        "chat_task": "FREE_INPUT",
        "is_reply": true,
        "is_retry": false,
        "source": 1,
        "version": "3",
        "session_type": "qodercli",
        "agent_id": "agent_common",
        "task_id": "common",
        "code_language": "",
        "chat_prompt": "",
        "image_urls": null,
        "aliyun_user_type": "",
        "system": system,
        "messages": wire,
        "tools": tools,
        "parameters": parameters,
        "chat_context": {
            "chatPrompt": "",
            "imageUrls": null,
            "extra": {
                "context": [],
                "modelConfig": {
                    "key": key,
                    "is_reasoning": config["is_reasoning"].as_bool().unwrap_or(false),
                },
                "originalContent": last_user,
            },
            "features": [],
            "text": last_user,
        },
        "model_config": chat_config,
        "business": {
            "product": "cli", "version": "1.0.0", "type": "agent",
            "stage": "start",
            "id": crate::qoder::uuid().unwrap_or_default(),
            "name": if last_user.chars().count() > 30 { format!("{name}...") } else { name },
            "begin_at": crate::now_ms(),
        },
    })
}

/// WAF body encoding (Go `QoderEncodeBody`): base64, thirds
/// rotated [tail][mid][head], custom-alphabet substitution.
/// COSY signs these encoded bytes, not the plaintext.
fn encode_body(plaintext: &[u8]) -> Vec<u8> {
    use base64::Engine as _;
    const STD: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    const CUSTOM: &[u8] = b"_doRTgHZBKcGVjlvpC,@aFSx#DPuNJme&i*MzLOEn)sUrthbf%Y^w.(kIQyXqWA!";
    let std = base64::engine::general_purpose::STANDARD.encode(plaintext);
    let bytes = std.as_bytes();
    let n = bytes.len();
    if n == 0 {
        return Vec::new();
    }
    let third = n / 3;
    let mut out = Vec::with_capacity(n);
    out.extend_from_slice(&bytes[n - third..]);
    out.extend_from_slice(&bytes[third..n - third]);
    out.extend_from_slice(&bytes[..third]);
    for byte in &mut out {
        if *byte == b'=' {
            *byte = b'$';
        } else if let Some(i) = STD.iter().position(|c| c == byte) {
            *byte = CUSTOM[i];
        }
    }
    out
}

fn is_billing_block(inner: &str) -> bool {
    let lower = inner.to_lowercase();
    if lower.contains("pricingurl") || lower.contains("pricing_url") {
        return true;
    }
    serde_json::from_str::<Value>(inner).is_ok_and(|v| {
        matches!(v["code"].as_str(), Some("110" | "112"))
            || matches!(v["code"].as_i64(), Some(110 | 112))
    })
}

/// Clear billing verdict from Qoder's envelope (Go
/// `qoderIsBillingBlock`: 110 daily count, 112 quota
/// exhausted, pricingUrl = plan/credits required for
/// this model; free models on the account keep working).
/// Never surface the raw nested-JSON message.
fn billing_message(inner: &str) -> String {
    let parsed = serde_json::from_str::<Value>(inner).unwrap_or(Value::Null);
    let code = parsed["code"]
        .as_str()
        .map(str::to_string)
        .or_else(|| parsed["code"].as_i64().map(|c| c.to_string()));
    // message may itself be JSON carrying pricingUrl.
    let raw_message = parsed["message"].as_str().unwrap_or_default();
    let nested = serde_json::from_str::<Value>(raw_message).unwrap_or(Value::Null);
    let pricing = nested["pricingUrl"]
        .as_str()
        .or_else(|| parsed["pricingUrl"].as_str())
        .unwrap_or_default();
    let detail = if nested.is_object() { "" } else { raw_message };
    let head = match code.as_deref() {
        Some("110") => "Qoder daily request limit reached for this model (code 110)".to_string(),
        Some("112") => "Qoder quota exhausted for this model (code 112)".to_string(),
        Some(other) => format!("Qoder plan/credits required for this model (code {other})"),
        None => "Qoder plan/credits required for this model".to_string(),
    };
    let mut out = head;
    if !detail.is_empty() && !out.contains(detail) {
        out.push_str(": ");
        out.push_str(detail);
    }
    if !pricing.is_empty() {
        out.push_str("; pricingUrl: ");
        out.push_str(pricing);
    }
    out
}

fn is_queued(inner: &str) -> bool {
    serde_json::from_str::<Value>(inner).is_ok_and(|v| {
        v["code"].as_i64() == Some(10605)
            || v["code"].as_str() == Some("10605")
            || v["isQueued"].as_bool() == Some(true)
            || inner.contains("RESOURCE_LIMIT")
    })
}

fn error_reply(
    model: &crate::ModelDef,
    connection_id: &str,
    status: u16,
    message: &str,
) -> crate::UpstreamReply {
    crate::UpstreamReply {
        status,
        content_type: Some("application/json".into()),
        headers: std::collections::BTreeMap::new(),
        body: json!({"error":{"message":message,"type":if status == 403 && message.contains("Qoder") && (message.contains("quota") || message.contains("plan/credits") || message.contains("daily")) { "insufficient_quota" } else { "upstream_error" },"code":status}})
            .to_string()
            .into_bytes(),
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

/// Unwrap envelope SSE to inner chunks (Go coalescer core):
/// each frame's `body` holds the real chunk as a JSON string.
/// Returns (status, message) on a non-200 envelope.
fn unwrap_sse(body: &[u8]) -> Result<Vec<Value>, (u16, String)> {
    let text = String::from_utf8_lossy(body);
    let mut chunks = Vec::new();
    for line in text.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(envelope) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        // Plain (non-envelope) chunk passes through.
        if envelope.get("statusCodeValue").is_none() && envelope.get("body").is_none() {
            chunks.push(envelope);
            continue;
        }
        let status = envelope["statusCodeValue"].as_i64().unwrap_or(200);
        let inner = match &envelope["body"] {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        if status != 200 {
            if is_billing_block(&inner) {
                return Err((403, billing_message(&inner)));
            }
            if is_queued(&inner) {
                return Err((
                    503,
                    "qoder model is still queued (queueType=RESOURCE_LIMIT); retry shortly".into(),
                ));
            }
            let status = u16::try_from(status).unwrap_or(502);
            let status = if (400..=599).contains(&status) {
                status
            } else {
                502
            };
            return Err((status, inner));
        }
        if inner.is_empty() || inner == "[DONE]" {
            continue;
        }
        if let Ok(chunk) = serde_json::from_str::<Value>(&inner) {
            if let Some(err) = chunk.get("error").filter(|e| !e.is_null()) {
                let message = err["message"].as_str().unwrap_or("qoder billing block");
                let message = if is_billing_block(message) || is_billing_block(&err.to_string()) {
                    billing_message(&err.to_string())
                } else {
                    message.to_string()
                };
                return Err((403, message));
            }
            chunks.push(chunk);
        }
    }
    Ok(chunks)
}

/// Fold inner chunks to one `chat.completion` (non-stream) or
/// re-emit plain `OpenAI` `SSE` (stream), usage/finish coalesced
/// onto the terminal chunk (Go coalescer).
fn fold_chunks(chunks: &[Value], model_id: &str, stream: bool) -> Vec<u8> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut tool_calls: Vec<Value> = Vec::new();
    let mut finish = String::new();
    let mut usage = Value::Null;
    let mut id = String::new();
    let mut created = 0_i64;
    for chunk in chunks {
        if let Some(v) = chunk["id"].as_str().filter(|s| !s.is_empty()) {
            id = v.to_string();
        }
        created = chunk["created"].as_i64().unwrap_or(created);
        if !chunk["usage"].is_null() {
            usage = chunk["usage"].clone();
        }
        if let Some(choice) = chunk["choices"].as_array().and_then(|c| c.first()) {
            let delta = &choice["delta"];
            if let Some(s) = delta["content"].as_str() {
                content.push_str(s);
            }
            if let Some(s) = delta["reasoning_content"].as_str() {
                reasoning.push_str(s);
            }
            if let Some(calls) = delta["tool_calls"].as_array() {
                tool_calls.extend(calls.iter().cloned());
            }
            let fr = choice["finish_reason"]
                .as_str()
                .or_else(|| delta["finish_reason"].as_str())
                .unwrap_or_default();
            if !fr.is_empty() {
                finish = fr.to_string();
            }
        }
    }
    if finish.is_empty() {
        finish = "stop".into();
    }
    if stream {
        use std::fmt::Write as _;
        let mut out = String::new();
        for chunk in chunks {
            let mut chunk = chunk.clone();
            chunk["model"] = json!(model_id);
            let _ = write!(out, "data: {chunk}\n\n");
        }
        out.push_str("data: [DONE]\n\n");
        return out.into_bytes();
    }
    let mut message = json!({"role":"assistant","content":content});
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = Value::Array(tool_calls);
    }
    let mut completion = json!({
        "id": if id.is_empty() { "chatcmpl-qoder".into() } else { id },
        "object": "chat.completion",
        "created": created,
        "model": model_id,
        "choices": [{"index":0,"message":message,"finish_reason":finish}],
    });
    if !usage.is_null() {
        completion["usage"] = usage;
    }
    completion.to_string().into_bytes()
}

/// One account's buffered send. `base` is the loopback stub
/// seam; production passes `stub_base()`.
pub(crate) async fn send_chat_at(
    base: Option<&str>,
    creds: &crate::providers::oauth::OAuthCredentials,
    model: &crate::ModelDef,
    parsed: &Value,
    capture: &crate::ProviderCapture,
) -> Result<crate::UpstreamReply, Box<crate::ForwardError>> {
    let provider = model.source.as_str();
    let signing = resolve_creds(base, creds)
        .await
        .map_err(|e| crate::forward_error(401, e))?;
    let catalog = fetch_catalog(base, provider, &signing)
        .await
        .map_err(|e| crate::forward_error(502, e))?;
    let key = resolve_key(&catalog, &model.id);
    let Some(config) = model_config(&catalog, &key) else {
        return Err(crate::forward_error(
            502,
            format!(
                "qoder: model_config for {key:?} not yet known (run a model list fetch or check upstream connectivity)"
            ),
        ));
    };
    let payload = build_payload(parsed, &key, &config, &signing.user_id);
    let plain = payload.to_string().into_bytes();
    let encoded = encode_body(&plain);
    let url = chat_url(base, provider, &signing.token);
    let headers =
        cosy_headers_body(&url, &signing, &encoded).map_err(|e| crate::forward_error(401, e))?;
    crate::capture_provider_request_url(capture, &url, &plain, headers.iter().cloned().collect());
    let mut req = crate::qoder::client_timeout(180)
        .map_err(|e| crate::forward_error(502, e))?
        .post(&url)
        .header("content-type", "application/json")
        .header("accept", "text/event-stream")
        .header("cache-control", "no-cache")
        .header("user-agent", "qodercli/1.0.0")
        .header("x-model-key", &key)
        .header(
            "x-model-source",
            config["source"].as_str().unwrap_or("system"),
        )
        .header("accept-encoding", "identity");
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let resp =
        req.body(encoded).send().await.map_err(|e| {
            crate::forward_error(502, format!("qoder upstream request failed: {e}"))
        })?;
    let status = resp.status().as_u16();
    // Stream under the cap: abort as soon as the reply
    // exceeds it instead of buffering the whole body first.
    let mut stream = crate::forward::stream::wreq_chunk_stream(resp);
    let mut capped = CappedBody::new(MAX_SSE_BYTES);
    while let Some(chunk) =
        std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_next(cx)).await
    {
        let chunk = chunk
            .map_err(|e| crate::forward_error(502, format!("qoder upstream read failed: {e}")))?;
        capped
            .push(&chunk)
            .map_err(|()| crate::forward_error(502, "qoder reply too large".into()))?;
    }
    let bytes = capped.into_bytes();
    crate::capture_provider_response(capture, &bytes);
    if !(200..300).contains(&status) {
        let message = String::from_utf8_lossy(&bytes).into_owned();
        if is_billing_block(&message) {
            return Ok(error_reply(
                model,
                &creds.id,
                403,
                &billing_message(&message),
            ));
        }
        return Ok(error_reply(model, &creds.id, status, &message));
    }
    Ok(qoder_reply(
        model,
        &creds.id,
        provider,
        parsed["stream"].as_bool().unwrap_or(false),
        &bytes,
    ))
}

/// Fold one account's SSE reply (or its envelope error) into
/// the gateway reply shape.
fn qoder_reply(
    model: &crate::ModelDef,
    connection_id: &str,
    provider: &str,
    stream: bool,
    bytes: &[u8],
) -> crate::UpstreamReply {
    match unwrap_sse(bytes) {
        Ok(chunks) if !chunks.is_empty() => crate::UpstreamReply {
            status: 200,
            content_type: Some(
                if stream {
                    "text/event-stream"
                } else {
                    "application/json"
                }
                .into(),
            ),
            headers: std::collections::BTreeMap::new(),
            body: fold_chunks(&chunks, &model.id, stream),
            model_id: model.id.clone(),
            source: provider.to_string(),
            connection_id: connection_id.to_string(),
            responses_wire: false,
            extra_activity: vec![],
            guardrail_stream_block: false,
            warp: crate::WarpMark::new(false, false),
            egress: crate::EgressAttribution::default(),
            provider_request_payload: String::new(),
            provider_request_headers: std::collections::BTreeMap::new(),
            provider_response_payload: String::new(),
        },
        Ok(_) => error_reply(
            model,
            connection_id,
            502,
            "qoder upstream returned no completion",
        ),
        Err((status, message)) => error_reply(model, connection_id, status, &message),
    }
}

/// Buffered chat send across active accounts (`MiniMax` shape):
/// priority order, first success wins. Intra-provider
/// walk always runs; disable-fallback is cross-provider.
pub(crate) async fn send_chat(
    state: &AppState,
    model: &crate::ModelDef,
    parsed: &Value,
    disable_fallback: bool,
    capture: &crate::ProviderCapture,
) -> Result<crate::UpstreamReply, Box<crate::ForwardError>> {
    let provider = model.source.clone();
    let accounts: Vec<_> = crate::forward::send::strategy_ordered(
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
    let base = stub_base();
    let tries = accounts.len();
    let mut last: Option<crate::UpstreamReply> = None;
    let accounts = state.ordered_accounts(accounts, |c| &c.id);
    for creds in accounts.iter().take(tries) {
        match send_chat_at(base.as_deref(), creds, model, parsed, capture).await {
            Ok(reply)
                if (200..300).contains(&reply.status)
                    && !crate::failover::connection_retryable(
                        reply.status,
                        &reply.body,
                        reply.content_type.as_deref(),
                    ) =>
            {
                state.clear_banned(&creds.id);
                return Ok(reply);
            }
            Ok(reply) => {
                // Plain request-shaped 4xx is terminal:
                // do not dial every account with it.
                if !crate::failover::connection_retryable(
                    reply.status,
                    &reply.body,
                    reply.content_type.as_deref(),
                ) {
                    return Ok(reply);
                }
                state.park_reply(
                    &creds.id,
                    reply.status,
                    &reply.body,
                    reply
                        .headers
                        .get("retry-after")
                        .and_then(|v| v.parse().ok()),
                );
                last = Some(reply);
            }
            Err(e) => {
                let status = u16::try_from(e.status).unwrap_or(502);
                let reply = error_reply(model, &creds.id, status, &e.message);
                if !crate::failover::connection_retryable(
                    reply.status,
                    &reply.body,
                    reply.content_type.as_deref(),
                ) {
                    return Ok(reply);
                }
                state.park_reply(
                    &creds.id,
                    reply.status,
                    &reply.body,
                    reply
                        .headers
                        .get("retry-after")
                        .and_then(|v| v.parse().ok()),
                );
                last = Some(reply);
            }
        }
    }
    Ok(last.expect("at least one account"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_max_preserved_in_parameters() {
        let parsed = json!({"messages":[{"role":"user","content":"hi"}],
            "output_config":{"effort":"max"}});
        let payload = build_payload(&parsed, "k", &json!({}), "u");
        assert_eq!(payload["parameters"]["reasoning_effort"], "max");
    }

    #[test]
    fn code112_pricing_envelope_is_clear_quota_error() {
        // Device fixture: nested JSON message, pricingUrl only.
        let inner = r#"{"code":"112","message":"{\"pricingUrl\":\"https://qoder.com/pricing?client=qoder\"}"}"#;
        let body = format!(
            "data: {}\n\n",
            json!({"statusCodeValue": 403, "body": inner})
        );
        let (status, message) = unwrap_sse(body.as_bytes()).unwrap_err();
        assert_eq!(status, 403);
        assert!(message.contains("quota exhausted"), "{message}");
        assert!(message.contains("code 112"), "{message}");
        assert!(
            message.contains("https://qoder.com/pricing?client=qoder"),
            "{message}"
        );
        assert!(!message.contains("\\\""), "no raw nested JSON: {message}");
        // 110 = daily count, named distinctly.
        let message = billing_message(r#"{"code":"110","message":"daily limit"}"#);
        assert!(message.contains("daily"), "{message}");
    }

    #[test]
    fn capped_body_rejects_over_cap_without_buffering_it() {
        let mut body = CappedBody::new(8);
        body.push(b"1234").expect("under cap");
        body.push(b"5678").expect("at cap");
        assert!(body.push(b"9").is_err(), "over cap rejected");
        assert_eq!(
            body.into_bytes(),
            b"12345678",
            "over-cap chunk never buffered"
        );
        let mut body = CappedBody::new(4);
        assert!(
            body.push(b"12345").is_err(),
            "single oversize chunk rejected"
        );
        assert_eq!(body.into_bytes(), [] as [u8; 0]);
    }
}
