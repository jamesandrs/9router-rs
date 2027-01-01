//! S5 Headroom external client.
//!
//! Ported from 9router-go @ `82f140b`
//! (`internal/headroom/{client,client_validate,guard,
//! detect}.go`, external engine only): when
//! `headroomEnabled` is on and `headroomEngine` is
//! `external`, the chat-shaped body (after REA, RTK,
//! dedup, compact and the style savers — Go order, last)
//! is posted as `{messages, model, config:{mode:
//! "lossy_inline"}}` to `{headroomUrl}/v1/compress`
//! (default `http://localhost:8787`, `headroomTimeoutMs`
//! default 3000). Every failure fails open: the original
//! body routes unchanged.
//!
//! Guards, Go parity: a body carrying an error tool
//! result or a protected/unknown tool result is never
//! sent; the reply must be 200, unskipped, free of CCR
//! markers/hashes, report positive savings when it
//! reports any, preserve message count/roles/tool-call
//! ids/signatures/thinking/image blocks verbatim, and
//! shrink the whole body by more than 5% (byte-gain).
//!
//! SSRF: the dial reuses the operator-hook guard —
//! resolve, classify EVERY answer, pin the dial, no
//! proxy, no redirects, userinfo refused. Loopback is
//! allowed (the default proxy is a local service the
//! operator explicitly enabled and pointed at — Jayden
//! S5 localhost allowance); metadata/link-local are
//! always blocked; private LAN needs
//! `ALLOW_PRIVATE_NETWORKING=1` like hooks. The client
//! is plain: no Zen fingerprint, no caller headers, no
//! credentials forwarded.
//!
//! Built-in engine: in-process deterministic lossy
//! compression of large known-command tool results
//! (blank/duplicate-line collapse, head/tail elision),
//! same unsafe-body guard and >5% byte-gain rule as
//! external. Process management (start/stop/restart/
//! extras install) stays a named 501 at the dashboard
//! routes; no proxy process is ever spawned.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::Duration;

use router_translator::value::Value;
use serde_json::{Map, Value as Json};

use crate::hooks::{allow_private_from_env, parse_hook_url, resolve_pinned};

use super::rtk::{estimate_tokens, saved_tokens};

/// Go `DefaultURL`.
pub const DEFAULT_URL: &str = "http://localhost:8787";
/// Go `DefaultTimeoutMs`.
pub const DEFAULT_TIMEOUT_MS: u64 = 3_000;
const MIN_TIMEOUT_MS: u64 = 100;
const MAX_TIMEOUT_MS: u64 = 30_000;
/// Status probe bound (Go `healthTimeout` 1500ms).
const PROBE_TIMEOUT_MS: u64 = 1_500;
/// Reply cap for compress/proxy bodies (Go reads
/// unbounded; capped here, stated divergence).
const MAX_REPLY_BYTES: usize = 8 * 1024 * 1024;

/// Built-in engine has no dashboard to proxy.
pub const BUILTIN_GAP: &str = "headroom built-in engine runs in-process and has no \
     dashboard; set headroomEngine to \"external\" for the proxy dashboard";
/// Named gap: proxy process management not implemented.
pub const PROCESS_GAP: &str = "headroom proxy process management (start/stop/restart/extras) \
     is not implemented in 9router-rs; run the headroom proxy yourself";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Builtin,
    External,
}

impl Engine {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::External => "external",
        }
    }
}

/// Operator headroom settings from the raw config map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub enabled: bool,
    pub engine: Engine,
    pub url: String,
    pub timeout_ms: u64,
}

impl Config {
    /// Go settings parity: engine unset/unknown resolves
    /// to builtin, URL unset to the localhost default,
    /// timeout unset/non-positive to 3000 (clamped here
    /// to 100..=30000 so a stored typo cannot hang or
    /// instant-fail every request).
    #[must_use]
    pub fn from_raw(raw: &Map<String, Json>) -> Self {
        let url = raw
            .get("headroomUrl")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(DEFAULT_URL)
            .trim_end_matches('/')
            .to_string();
        let timeout_ms = raw
            .get("headroomTimeoutMs")
            .and_then(Json::as_u64)
            .filter(|v| *v > 0)
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
        Self {
            enabled: raw
                .get("headroomEnabled")
                .and_then(Json::as_bool)
                .unwrap_or(false),
            engine: match raw.get("headroomEngine").and_then(Json::as_str) {
                Some("external") => Engine::External,
                _ => Engine::Builtin,
            },
            url,
            timeout_ms,
        }
    }

    #[must_use]
    pub fn active_external(&self) -> bool {
        self.enabled && self.engine == Engine::External
    }

    #[must_use]
    pub fn active_builtin(&self) -> bool {
        self.enabled && self.engine == Engine::Builtin
    }
}

/// One accepted external compression.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub body: Value,
    pub tokens_saved: i64,
    pub original_tokens: i64,
}

/// Compress `body` through the external proxy, or
/// `None` to route the original (disabled, builtin,
/// unsafe body, any transport/guard failure — fail-open
/// exactly like Go).
pub async fn compress_external(body: &Value, model: &str, cfg: &Config) -> Option<Outcome> {
    if !cfg.active_external() {
        return None;
    }
    let messages = match body.get("messages") {
        Some(Value::Array(items)) if !items.is_empty() => items.clone(),
        _ => return None,
    };
    if unsafe_for_compression(body) {
        return None;
    }
    let model = if model.is_empty() {
        body.get("model").and_then(Value::as_str).unwrap_or("")
    } else {
        model
    };
    let payload = Value::Object(vec![
        ("messages".into(), Value::Array(messages.clone())),
        ("model".into(), Value::from(model)),
        (
            "config".into(),
            Value::Object(vec![("mode".into(), Value::from("lossy_inline"))]),
        ),
    ])
    .to_json_string()
    .into_bytes();
    let url = format!("{}/v1/compress", cfg.url);
    let (status, _, _, reply) = fetch(&url, true, Some(payload), cfg.timeout_ms)
        .await
        .ok()?;
    if status != 200 {
        return None;
    }
    accept_reply(body, &messages, &reply)
}

/// Pure reply guards (Go `callCompress` tail + byte
/// gain), split out for fixture tests.
fn accept_reply(body: &Value, messages: &[Value], reply: &[u8]) -> Option<Outcome> {
    if reply.len() > MAX_REPLY_BYTES || reply.windows(6).any(|w| w == b"<<ccr:") {
        return None;
    }
    let parsed = Value::parse_bytes(reply).ok()?;
    if parsed.get("compression_skipped").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    if let Some(Value::Array(hashes)) = parsed.get("ccr_hashes")
        && !hashes.is_empty()
    {
        return None;
    }
    let reported = parsed.get("tokens_saved").and_then(number_value);
    if reported.is_some_and(|saved| saved <= 0.0) {
        return None;
    }
    let next_messages = match parsed.get("messages") {
        Some(Value::Array(items)) if !items.is_empty() => items.clone(),
        _ => return None,
    };
    if !validate_messages_preserved(messages, &next_messages) {
        return None;
    }
    let next = body.with("messages", Value::Array(next_messages));
    let before = body.to_json_string().len();
    let after = next.to_json_string().len();
    // Byte-gain: not meaningfully smaller is not worth a
    // lossy round trip (Go: reject at >= 95% of before).
    if after * 100 >= before * 95 {
        return None;
    }
    let tokens_saved = reported
        .map(router_core::convert::saturating_int64)
        .filter(|saved| *saved > 0)
        .unwrap_or_else(|| saved_tokens(before, after));
    Some(Outcome {
        body: next,
        tokens_saved,
        original_tokens: estimate_tokens(before),
    })
}

fn number_value(value: &Value) -> Option<f64> {
    match value {
        Value::Number(_) => value.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Built-in in-process compression: large tool-result
/// text only (same unsafe guard as external), blank-run
/// and duplicate-line collapse plus head/tail elision
/// past 12k chars. Accepted only on >5% whole-body
/// byte gain; savings measured, never claimed.
#[must_use]
pub fn compress_builtin(body: &Value, cfg: &Config) -> Option<Outcome> {
    if !cfg.active_builtin() || unsafe_for_compression(body) {
        return None;
    }
    let Some(Value::Array(messages)) = body.get("messages") else {
        return None;
    };
    let mut changed = false;
    let next_messages: Vec<Value> = messages
        .iter()
        .map(|message| {
            if message.get("role").and_then(Value::as_str) != Some("tool") {
                return message.clone();
            }
            match message.get("content") {
                Some(Value::String(text)) => match compress_text(text) {
                    Some(next) => {
                        changed = true;
                        message.with("content", Value::from(next))
                    }
                    None => message.clone(),
                },
                Some(Value::Array(blocks)) => {
                    let next_blocks: Vec<Value> = blocks
                        .iter()
                        .map(|block| {
                            if block_type(block) != "text" {
                                return block.clone();
                            }
                            match block
                                .get("text")
                                .and_then(Value::as_str)
                                .and_then(compress_text)
                            {
                                Some(next) => {
                                    changed = true;
                                    block.with("text", Value::from(next))
                                }
                                None => block.clone(),
                            }
                        })
                        .collect();
                    message.with("content", Value::Array(next_blocks))
                }
                _ => message.clone(),
            }
        })
        .collect();
    if !changed {
        return None;
    }
    let next = body.with("messages", Value::Array(next_messages));
    let before = body.to_json_string().len();
    let after = next.to_json_string().len();
    if after * 100 >= before * 95 {
        return None;
    }
    Some(Outcome {
        body: next,
        tokens_saved: saved_tokens(before, after),
        original_tokens: estimate_tokens(before),
    })
}

fn compress_text(text: &str) -> Option<String> {
    if text.len() <= 2_000 {
        return None;
    }
    let mut out: Vec<String> = Vec::new();
    let mut blank_run = 0_usize;
    let mut dup_run = 0_usize;
    let mut prev: Option<&str> = None;
    for raw in text.lines() {
        let line = raw.trim_end();
        if line.is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        if prev == Some(line) && !line.is_empty() {
            dup_run += 1;
            continue;
        }
        if dup_run > 0 {
            out.push(format!(
                "[headroom builtin: previous line repeated {dup_run} more times]"
            ));
            dup_run = 0;
        }
        prev = Some(line);
        out.push(line.to_string());
    }
    if dup_run > 0 {
        out.push(format!(
            "[headroom builtin: previous line repeated {dup_run} more times]"
        ));
    }
    let mut joined = out.join("\n");
    if joined.len() > 12_000 {
        let head_end = joined.floor_char_boundary(6_000);
        let tail_start = joined.ceil_char_boundary(joined.len() - 3_000);
        let elided = tail_start - head_end;
        joined = format!(
            "{}\n[headroom builtin elided {elided} chars]\n{}",
            &joined[..head_end],
            &joined[tail_start..]
        );
    }
    (joined.len() < text.len()).then_some(joined)
}

/// Go `ProbeProxyRunning`: GET `{url}/health`, 2xx is
/// running. SSRF-guarded like the compress dial; a
/// blocked/unreachable proxy simply reads not running.
pub async fn probe_running(cfg: &Config) -> bool {
    let url = format!("{}/health", cfg.url);
    matches!(
        fetch(&url, false, None, PROBE_TIMEOUT_MS).await,
        Ok((200..300, _, _, _))
    )
}

/// Whether the configured URL host is loopback (Go
/// `IsLoopbackHeadroomUrl` set, for the status shape).
#[must_use]
pub fn is_loopback_url(url: &str) -> bool {
    parse_hook_url(url).is_ok_and(|parsed| {
        matches!(
            parsed.host.to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1" | "::1" | "0.0.0.0"
        )
    })
}

/// One proxied dashboard reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyReply {
    pub status: u16,
    pub content_type: Option<String>,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

/// GET `{url}/{suffix}` for the dashboard proxy route.
/// No caller headers or credentials are forwarded; the
/// SSRF guard and reply cap match the compress dial.
///
/// # Errors
/// A static category (SSRF refusal, timeout, transport,
/// oversized reply) — never the URL.
pub async fn proxy_get(
    cfg: &Config,
    suffix: &str,
    query: Option<&str>,
) -> Result<ProxyReply, &'static str> {
    let mut url = format!("{}/{}", cfg.url, suffix.trim_start_matches('/'));
    if let Some(query) = query.filter(|q| !q.is_empty()) {
        url.push('?');
        url.push_str(query);
    }
    let (status, content_type, location, body) = fetch(&url, false, None, MAX_TIMEOUT_MS).await?;
    Ok(ProxyReply {
        status,
        content_type,
        location,
        body,
    })
}

/// Pinned, SSRF-classified plain-client fetch (the hook
/// dial shape): resolve + classify every answer + pin,
/// no proxy, no auto-redirect.
async fn fetch(
    url_text: &str,
    post: bool,
    payload: Option<Vec<u8>>,
    timeout_ms: u64,
) -> Result<(u16, Option<String>, Option<String>, Vec<u8>), &'static str> {
    let timeout = Duration::from_millis(timeout_ms);
    let url = parse_hook_url(url_text)?;
    let pinned = tokio::time::timeout(timeout, resolve_pinned(&url, allow_private_from_env()))
        .await
        .map_err(|_| "headroom timed out")??;
    let mut builder = wreq::Client::builder()
        .redirect(wreq::redirect::Policy::none())
        .no_proxy()
        .http1_only()
        .connect_timeout(timeout)
        .timeout(timeout);
    if url.host.parse::<IpAddr>().is_err() {
        builder = builder.resolve(url.host.clone(), pinned);
    }
    let client = builder
        .build()
        .map_err(|_| "headroom client build failed")?;
    let request = if post {
        client
            .post(&url.full)
            .header("content-type", "application/json")
            .body(payload.unwrap_or_default())
    } else {
        client.get(&url.full)
    };
    let response = request
        .timeout(timeout)
        .send()
        .await
        .map_err(|_| "headroom call failed")?;
    let status = response.status().as_u16();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let content_type = header("content-type");
    let location = header("location");
    let body = response
        .bytes()
        .await
        .map_err(|_| "headroom response read failed")?
        .to_vec();
    if body.len() > MAX_REPLY_BYTES {
        return Err("headroom response too large");
    }
    Ok((status, content_type, location, body))
}

// ---------- unsafe-body guard (Go guard.go) ----------

/// Same protected set as RTK (`rtk::integration`): file
/// reads/edits and search output the model asked for
/// verbatim. `read_file`/`write_file` are protected here
/// exactly as in RTK — they were previously listed as
/// known command tools, so a body carrying their results
/// was sent to the lossy compressor.
const PROTECTED_TOOLS: [&str; 13] = [
    "read",
    "read_file",
    "readfile",
    "read_file_v2",
    "view_file",
    "grep",
    "edit",
    "write",
    "patch",
    "anchor",
    "glob",
    "view",
    "list_dir",
];
const KNOWN_COMMAND_TOOLS: [&str; 11] = [
    "bash",
    "sh",
    "terminal",
    "shell",
    "exec",
    "cmd",
    "powershell",
    "command_runner",
    "run_terminal_cmd",
    "execute_command",
    "f",
];

fn tool_name_unsafe(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || name == "unknown" || name == "unknown_tool" {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    PROTECTED_TOOLS.contains(&lower.as_str()) || !KNOWN_COMMAND_TOOLS.contains(&lower.as_str())
}

fn blocks(content: Option<&Value>) -> Vec<&Value> {
    match content {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(object @ Value::Object(_)) => vec![object],
        _ => Vec::new(),
    }
}

fn block_type(block: &Value) -> &str {
    block.get("type").and_then(Value::as_str).unwrap_or("")
}

fn is_error_result(value: &Value) -> bool {
    value.get("is_error").and_then(Value::as_bool) == Some(true)
        || value
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("error"))
}

fn first_str<'a>(values: &[Option<&'a str>]) -> &'a str {
    values
        .iter()
        .flatten()
        .find(|s| !s.is_empty())
        .copied()
        .unwrap_or("")
}

fn tool_call_names(body: &Value) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    let mut record = |id: &str, name: &str| {
        if !id.is_empty() && !name.is_empty() {
            names.insert(id.to_string(), name.to_string());
        }
    };
    if let Some(Value::Array(messages)) = body.get("messages") {
        for message in messages {
            if let Some(Value::Array(calls)) = message.get("tool_calls") {
                for call in calls {
                    let name = first_str(&[
                        call.get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str),
                        call.get("name").and_then(Value::as_str),
                    ]);
                    record(call.get("id").and_then(Value::as_str).unwrap_or(""), name);
                }
            }
            if let Some(call) = message.get("function_call") {
                record(
                    call.get("id").and_then(Value::as_str).unwrap_or(""),
                    call.get("name").and_then(Value::as_str).unwrap_or(""),
                );
            }
            for block in blocks(message.get("content")) {
                if block_type(block) == "tool_use" {
                    record(
                        block.get("id").and_then(Value::as_str).unwrap_or(""),
                        block.get("name").and_then(Value::as_str).unwrap_or(""),
                    );
                }
            }
        }
    }
    names
}

/// Error results and protected/unknown tool results
/// keep the whole body away from the lossy compressor.
fn unsafe_for_compression(body: &Value) -> bool {
    let names = tool_call_names(body);
    let Some(Value::Array(messages)) = body.get("messages") else {
        return false;
    };
    for message in messages {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        let content_blocks = blocks(message.get("content"));
        let has_tool_result = content_blocks
            .iter()
            .any(|b| block_type(b) == "tool_result");
        if is_error_result(message) && (role == "tool" || has_tool_result) {
            return true;
        }
        if role == "tool" {
            let name = first_str(&[
                message.get("name").and_then(Value::as_str),
                message
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .and_then(|id| names.get(id).map(String::as_str)),
            ]);
            if tool_name_unsafe(name) {
                return true;
            }
        }
        for block in content_blocks {
            if block_type(block) != "tool_result" {
                continue;
            }
            if is_error_result(block) {
                return true;
            }
            let name = first_str(&[
                block.get("name").and_then(Value::as_str),
                block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .and_then(|id| names.get(id).map(String::as_str)),
            ]);
            if tool_name_unsafe(name) {
                return true;
            }
        }
    }
    false
}

// ---------- reply preservation (Go client_validate.go) ----------

fn same_field(src: &Value, cand: &Value, key: &str) -> bool {
    src.get(key) == cand.get(key)
}

fn validate_messages_preserved(src: &[Value], cand: &[Value]) -> bool {
    if src.len() != cand.len() {
        return false;
    }
    src.iter().zip(cand).all(|(src, cand)| {
        if !matches!(src, Value::Object(_)) || !matches!(cand, Value::Object(_)) {
            return false;
        }
        if !same_field(src, cand, "role") || !same_field(src, cand, "tool_call_id") {
            return false;
        }
        let src_calls = match src.get("tool_calls") {
            Some(Value::Array(items)) => Some(items),
            _ => None,
        };
        let cand_calls = match cand.get("tool_calls") {
            Some(Value::Array(items)) => Some(items),
            _ => None,
        };
        match (src_calls, cand_calls) {
            (None, None) => {}
            (Some(src_calls), Some(cand_calls)) if src_calls.len() == cand_calls.len() => {
                for (src_call, cand_call) in src_calls.iter().zip(cand_calls) {
                    if !same_field(src_call, cand_call, "id")
                        || !same_field(src_call, cand_call, "type")
                    {
                        return false;
                    }
                    let (Some(src_fn), Some(cand_fn)) =
                        (src_call.get("function"), cand_call.get("function"))
                    else {
                        return false;
                    };
                    if !same_field(src_fn, cand_fn, "name")
                        || !same_field(src_fn, cand_fn, "arguments")
                    {
                        return false;
                    }
                }
            }
            _ => return false,
        }
        for key in [
            "reasoning_content",
            "thought",
            "thought_signature",
            "thoughtSignature",
        ] {
            if !same_field(src, cand, key) {
                return false;
            }
        }
        validate_content(src.get("content"), cand.get("content"))
    })
}

fn validate_content(src: Option<&Value>, cand: Option<&Value>) -> bool {
    match (src, cand) {
        (None, None) | (Some(Value::String(_)), Some(Value::String(_))) => true,
        (None, Some(Value::String(text))) => text.is_empty(),
        (Some(Value::Array(src_blocks)), Some(Value::Array(cand_blocks))) => {
            src_blocks.len() == cand_blocks.len()
                && src_blocks
                    .iter()
                    .zip(cand_blocks)
                    .all(|(src, cand)| validate_block(src, cand))
        }
        (Some(src), Some(cand)) => src == cand,
        (None, Some(_)) | (Some(_), None) => false,
    }
}

fn validate_block(src: &Value, cand: &Value) -> bool {
    if !matches!(src, Value::Object(_)) || !matches!(cand, Value::Object(_)) {
        return src == cand;
    }
    let kind = block_type(src);
    if kind != block_type(cand) {
        return false;
    }
    match kind {
        "thinking" | "redacted_thinking" | "image" | "image_url" | "document" | "inlineData" => {
            src == cand
        }
        "tool_use" => {
            same_field(src, cand, "id")
                && same_field(src, cand, "name")
                && same_field(src, cand, "input")
        }
        "tool_result" => {
            same_field(src, cand, "tool_use_id")
                && same_field(src, cand, "is_error")
                && validate_content(src.get("content"), cand.get("content"))
        }
        "text" => {
            let src_text = src.get("text").and_then(Value::as_str).unwrap_or("");
            let cand_text = cand.get("text").and_then(Value::as_str).unwrap_or("");
            src_text.is_empty() || !cand_text.is_empty()
        }
        _ => src == cand,
    }
}

#[cfg(test)]
mod tests;
