//! Chat <-> Anthropic conversion for anthropic-compatible
//! custom provider nodes (C2b): the chat-shaped body the
//! forward driver carries becomes an Anthropic Messages
//! request, and the buffered Anthropic reply (JSON or SSE)
//! becomes chat shape again, so `/v1/messages` and
//! `/v1/responses` callers ride the same path (lowered to
//! chat first, raised after). Basic mapping only: text,
//! images, tools/tool choice, tool results, thinking text;
//! effort (`reasoning_effort` / `reasoning.effort` /
//! `output_config.effort`) re-raises verbatim as
//! `output_config.effort` — `max`/`xhigh` preserved, the
//! compat upstream caps honestly if it must.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::json::value::Value;
use crate::responses::{get, is_arr, is_obj, items, mem, now_milli, obj, str_val};

/// `max_tokens` Anthropic requires but chat callers may omit.
pub const DEFAULT_MAX_TOKENS: i64 = 4096;

fn text_of(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_string();
    }
    if is_arr(content) {
        return items(content)
            .iter()
            .filter_map(|part| get(part, "text").as_str().map(str::to_string))
            .collect::<Vec<_>>()
            .join("\n");
    }
    String::new()
}

fn image_block(url: &str) -> Option<Value> {
    if let Some(rest) = url.strip_prefix("data:") {
        let (media_type, data) = rest.split_once(";base64,")?;
        return Some(obj(vec![
            mem("type", str_val("image")),
            mem(
                "source",
                obj(vec![
                    mem("type", str_val("base64")),
                    mem("media_type", str_val(media_type)),
                    mem("data", str_val(data)),
                ]),
            ),
        ]));
    }
    if url.starts_with("http://") || url.starts_with("https://") {
        return Some(obj(vec![
            mem("type", str_val("image")),
            mem(
                "source",
                obj(vec![mem("type", str_val("url")), mem("url", str_val(url))]),
            ),
        ]));
    }
    None
}

/// Chat content (string or parts) -> Anthropic blocks.
fn content_blocks(content: &Value) -> Vec<Value> {
    if let Some(s) = content.as_str() {
        if s.is_empty() {
            return Vec::new();
        }
        return vec![obj(vec![
            mem("type", str_val("text")),
            mem("text", str_val(s)),
        ])];
    }
    let mut blocks = Vec::new();
    if is_arr(content) {
        for part in items(content) {
            match get(&part, "type").as_str().unwrap_or_default() {
                "text" | "input_text" | "output_text" => {
                    let text = get(&part, "text");
                    if let Some(s) = text.as_str()
                        && !s.is_empty()
                    {
                        blocks.push(obj(vec![
                            mem("type", str_val("text")),
                            mem("text", str_val(s)),
                        ]));
                    }
                }
                "image_url" => {
                    let url = get(&get(&part, "image_url"), "url");
                    if let Some(block) = url.as_str().and_then(image_block) {
                        blocks.push(block);
                    }
                }
                "image" => {
                    // Already Anthropic-shaped (messages lowered
                    // then re-raised keeps blocks only via chat
                    // parts, but accept verbatim).
                    if is_obj(&get(&part, "source")) {
                        blocks.push(part.clone());
                    }
                }
                _ => {}
            }
        }
    }
    blocks
}

fn push_message(messages: &mut Vec<Value>, role: &str, blocks: Vec<Value>) {
    if blocks.is_empty() {
        return;
    }
    // Anthropic turns alternate; merge consecutive same-role
    // turns (tool results are user turns and often precede a
    // user follow-up).
    if let Some(last) = messages.last_mut()
        && get(last, "role").as_str() == Some(role)
        && let Value::Object(members) = last
        && let Some((_, Value::Array(existing))) =
            members.iter_mut().find(|(key, _)| key == "content")
    {
        existing.extend(blocks);
        return;
    }
    messages.push(obj(vec![
        mem("role", str_val(role)),
        mem("content", Value::Array(blocks)),
    ]));
}

fn tool_use_block(call: &Value) -> Option<Value> {
    let function = get(call, "function");
    let name = get(&function, "name");
    let name = name.as_str().filter(|s| !s.is_empty())?;
    let arguments = get(&function, "arguments");
    let input = match arguments.as_str() {
        Some(raw) if !raw.trim().is_empty() => {
            Value::parse(raw).unwrap_or_else(|_| obj(vec![mem("raw", str_val(raw))]))
        }
        _ if is_obj(&arguments) => arguments.clone(),
        _ => obj(Vec::new()),
    };
    let id = get(call, "id");
    let id = id.as_str().filter(|s| !s.is_empty()).unwrap_or("call_0");
    Some(obj(vec![
        mem("type", str_val("tool_use")),
        mem("id", str_val(id)),
        mem("name", str_val(name)),
        mem("input", input),
    ]))
}

fn convert_tools(chat: &Value) -> Vec<Value> {
    let mut tools = Vec::new();
    for tool in items(&get(chat, "tools")) {
        let function = get(&tool, "function");
        let (name, description, parameters) = if is_obj(&function) {
            (
                get(&function, "name"),
                get(&function, "description"),
                get(&function, "parameters"),
            )
        } else {
            (
                get(&tool, "name"),
                get(&tool, "description"),
                get(&tool, "input_schema"),
            )
        };
        let Some(name) = name.as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let schema = if is_obj(&parameters) {
            parameters
        } else {
            obj(vec![
                mem("type", str_val("object")),
                mem("properties", obj(Vec::new())),
            ])
        };
        let mut members = vec![mem("name", str_val(name))];
        if let Some(description) = description.as_str().filter(|s| !s.is_empty()) {
            members.push(mem("description", str_val(description)));
        }
        members.push(mem("input_schema", schema));
        tools.push(obj(members));
    }
    tools
}

fn convert_tool_choice(chat: &Value) -> Option<Value> {
    let choice = get(chat, "tool_choice");
    let mut out = match choice.as_str() {
        Some("auto") => Some(obj(vec![mem("type", str_val("auto"))])),
        Some("none") => Some(obj(vec![mem("type", str_val("none"))])),
        Some("required") => Some(obj(vec![mem("type", str_val("any"))])),
        _ if is_obj(&choice) => {
            let name = get(&get(&choice, "function"), "name");
            let name = if name.as_str().is_some() {
                name
            } else {
                get(&choice, "name")
            };
            name.as_str().filter(|s| !s.is_empty()).map(|name| {
                obj(vec![
                    mem("type", str_val("tool")),
                    mem("name", str_val(name)),
                ])
            })
        }
        _ => None,
    };
    if get(chat, "parallel_tool_calls").as_bool() == Some(false) {
        let base = out
            .take()
            .unwrap_or_else(|| obj(vec![mem("type", str_val("auto"))]));
        if let Value::Object(mut members) = base {
            members.push(mem("disable_parallel_tool_use", Value::Bool(true)));
            out = Some(Value::Object(members));
        }
    }
    out
}

fn positive_int(value: &Value) -> Option<Value> {
    let n = value.as_f64()?;
    (n > 0.0 && n.fract() == 0.0 && n <= f64::from(i32::MAX)).then(|| value.clone())
}

/// System text + alternating Anthropic turns.
fn convert_messages(chat: &Value) -> (Vec<String>, Vec<Value>) {
    let mut system_parts: Vec<String> = Vec::new();
    let mut messages: Vec<Value> = Vec::new();
    for message in items(&get(chat, "messages")) {
        let role = get(&message, "role");
        let content = get(&message, "content");
        match role.as_str().unwrap_or_default() {
            "system" | "developer" => {
                let text = text_of(&content);
                if !text.is_empty() {
                    system_parts.push(text);
                }
            }
            "tool" | "function" => {
                let id = get(&message, "tool_call_id");
                let id = id.as_str().filter(|s| !s.is_empty()).unwrap_or("call_0");
                let blocks = content_blocks(&content);
                let result_content =
                    if blocks.len() == 1 && get(&blocks[0], "type").as_str() == Some("text") {
                        get(&blocks[0], "text")
                    } else {
                        Value::Array(blocks)
                    };
                push_message(
                    &mut messages,
                    "user",
                    vec![obj(vec![
                        mem("type", str_val("tool_result")),
                        mem("tool_use_id", str_val(id)),
                        mem("content", result_content),
                    ])],
                );
            }
            "assistant" => {
                let mut blocks = Vec::new();
                let reasoning = get(&message, "reasoning_content");
                let reasoning = if reasoning.as_str().is_some() {
                    reasoning
                } else {
                    get(&message, "reasoning")
                };
                if let Some(text) = reasoning.as_str().filter(|s| !s.is_empty()) {
                    blocks.push(obj(vec![
                        mem("type", str_val("thinking")),
                        mem("thinking", str_val(text)),
                    ]));
                }
                blocks.extend(content_blocks(&content));
                for call in items(&get(&message, "tool_calls")) {
                    if let Some(block) = tool_use_block(&call) {
                        blocks.push(block);
                    }
                }
                push_message(&mut messages, "assistant", blocks);
            }
            _ => push_message(&mut messages, "user", content_blocks(&content)),
        }
    }
    if messages.is_empty() {
        messages.push(obj(vec![
            mem("role", str_val("user")),
            mem(
                "content",
                Value::Array(vec![obj(vec![
                    mem("type", str_val("text")),
                    mem("text", str_val("")),
                ])]),
            ),
        ]));
    }
    (system_parts, messages)
}

/// Chat request -> Anthropic Messages request for `model`
/// (the bare upstream id). `stream` mirrors the caller.
#[must_use]
pub fn chat_request_to_anthropic(chat: &Value, model: &str) -> Value {
    let (system_parts, messages) = convert_messages(chat);
    let max_tokens = positive_int(&get(chat, "max_tokens"))
        .or_else(|| positive_int(&get(chat, "max_completion_tokens")))
        .unwrap_or_else(|| Value::from(DEFAULT_MAX_TOKENS));
    let mut members = vec![
        mem("model", str_val(model)),
        mem("max_tokens", max_tokens),
        mem("messages", Value::Array(messages)),
    ];
    if !system_parts.is_empty() {
        members.push(mem("system", str_val(&system_parts.join("\n"))));
    }
    for key in ["temperature", "top_p"] {
        let value = get(chat, key);
        if value.as_f64().is_some() {
            members.push(mem(key, value));
        }
    }
    let stop = get(chat, "stop");
    let sequences: Vec<Value> = if let Some(s) = stop.as_str() {
        if s.is_empty() {
            Vec::new()
        } else {
            vec![str_val(s)]
        }
    } else {
        items(&stop)
            .into_iter()
            .filter(|item| item.as_str().is_some_and(|s| !s.is_empty()))
            .collect()
    };
    if !sequences.is_empty() {
        members.push(mem("stop_sequences", Value::Array(sequences)));
    }
    let tools = convert_tools(chat);
    if !tools.is_empty() {
        members.push(mem("tools", Value::Array(tools)));
        if let Some(choice) = convert_tool_choice(chat) {
            members.push(mem("tool_choice", choice));
        }
    }
    if let Some(stream) = get(chat, "stream").as_bool() {
        members.push(mem("stream", Value::Bool(stream)));
    }
    // Effort preservation: any spelling -> output_config
    // verbatim (max stays max); none/off -> thinking
    // disabled; an explicit thinking budget passes
    // through, raising max_tokens above it (Anthropic
    // requires budget < max_tokens).
    let effort = [
        get(chat, "reasoning_effort"),
        get(&get(chat, "reasoning"), "effort"),
        get(&get(chat, "output_config"), "effort"),
    ]
    .iter()
    .filter_map(|value| value.as_str())
    .map(|level| level.trim().to_ascii_lowercase())
    .find(|level| !level.is_empty())
    .unwrap_or_default();
    let thinking = get(chat, "thinking");
    let budget = get(&thinking, "budget_tokens")
        .as_f64()
        .map(router_core::convert::saturating_int64)
        .filter(|budget| *budget > 0);
    if matches!(effort.as_str(), "none" | "off" | "disabled")
        || get(&thinking, "type").as_str() == Some("disabled")
    {
        members.push(mem("thinking", obj(vec![mem("type", str_val("disabled"))])));
    } else if let Some(budget) = budget {
        let max_now = members
            .iter()
            .find(|(key, _)| key == "max_tokens")
            .and_then(|(_, value)| value.as_f64())
            .map_or(DEFAULT_MAX_TOKENS, router_core::convert::saturating_int64);
        if budget >= max_now
            && let Some((_, slot)) = members.iter_mut().find(|(key, _)| key == "max_tokens")
        {
            *slot = Value::from(budget + 4096);
        }
        members.push(mem(
            "thinking",
            obj(vec![
                mem("type", str_val("enabled")),
                mem("budget_tokens", Value::from(budget)),
            ]),
        ));
        if !effort.is_empty() {
            members.push(mem(
                "output_config",
                obj(vec![mem("effort", str_val(&effort))]),
            ));
        }
    } else if matches!(
        effort.as_str(),
        "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    ) {
        members.push(mem(
            "output_config",
            obj(vec![mem("effort", str_val(&effort))]),
        ));
    }
    obj(members)
}

fn usage_int(usage: &Value, key: &str) -> i64 {
    get(usage, key)
        .as_f64()
        .map_or(0, |n| router_core::convert::saturating_int64(n).max(0))
}

/// Anthropic usage -> chat usage (prompt includes cache
/// read/creation, split kept for pricing/activity).
fn chat_usage(usage: &Value) -> Value {
    let input = usage_int(usage, "input_tokens");
    let output = usage_int(usage, "output_tokens");
    let cache_read = usage_int(usage, "cache_read_input_tokens");
    let cache_creation = usage_int(usage, "cache_creation_input_tokens");
    let prompt = input + cache_read + cache_creation;
    let mut members = vec![
        mem("prompt_tokens", Value::from(prompt)),
        mem("completion_tokens", Value::from(output)),
        mem("total_tokens", Value::from(prompt + output)),
        mem(
            "prompt_tokens_details",
            obj(vec![mem("cached_tokens", Value::from(cache_read))]),
        ),
    ];
    if cache_creation > 0 {
        members.push(mem(
            "cache_creation_input_tokens",
            Value::from(cache_creation),
        ));
        let hour = usage_int(&get(usage, "cache_creation"), "ephemeral_1h_input_tokens");
        if hour > 0 {
            members.push(mem("cache_creation_1h_input_tokens", Value::from(hour)));
        }
    }
    obj(members)
}

fn finish_reason(stop_reason: &str) -> &'static str {
    match stop_reason {
        "max_tokens" => "length",
        "tool_use" => "tool_calls",
        "refusal" => "content_filter",
        _ => "stop",
    }
}

/// Anthropic message -> chat completion. `fallback_model`
/// (bare upstream id) echoes only when the reply omits one.
#[must_use]
pub fn anthropic_response_to_chat(resp: &Value, fallback_model: &str) -> Value {
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut tool_calls: Vec<Value> = Vec::new();
    for block in items(&get(resp, "content")) {
        match get(&block, "type").as_str().unwrap_or_default() {
            "text" => {
                if let Some(s) = get(&block, "text").as_str() {
                    text.push_str(s);
                }
            }
            "thinking" => {
                if let Some(s) = get(&block, "thinking").as_str() {
                    reasoning.push_str(s);
                }
            }
            "tool_use" => {
                let input = get(&block, "input");
                let arguments = if is_obj(&input) || is_arr(&input) {
                    input.to_json_string()
                } else {
                    "{}".to_string()
                };
                tool_calls.push(obj(vec![
                    mem("id", get(&block, "id")),
                    mem("type", str_val("function")),
                    mem(
                        "function",
                        obj(vec![
                            mem("name", get(&block, "name")),
                            mem("arguments", str_val(&arguments)),
                        ]),
                    ),
                ]));
            }
            _ => {}
        }
    }
    let mut message = vec![
        mem("role", str_val("assistant")),
        mem("content", str_val(&text)),
    ];
    if !reasoning.is_empty() {
        message.push(mem("reasoning_content", str_val(&reasoning)));
    }
    if !tool_calls.is_empty() {
        message.push(mem("tool_calls", Value::Array(tool_calls)));
    }
    let id = get(resp, "id");
    let id = id
        .as_str()
        .filter(|s| !s.is_empty())
        .map_or_else(|| format!("chatcmpl-{}", now_milli()), str::to_string);
    let model = get(resp, "model");
    let model = model
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_model);
    let stop = get(resp, "stop_reason");
    obj(vec![
        mem("id", str_val(&id)),
        mem("object", str_val("chat.completion")),
        mem("created", Value::from(now_milli() / 1000)),
        mem("model", str_val(model)),
        mem(
            "choices",
            Value::Array(vec![obj(vec![
                mem("index", Value::from(0_i64)),
                mem("message", obj(message)),
                mem(
                    "finish_reason",
                    str_val(finish_reason(stop.as_str().unwrap_or_default())),
                ),
            ])]),
        ),
        mem("usage", chat_usage(&get(resp, "usage"))),
    ])
}

struct SseState {
    id: String,
    model: String,
    created: i64,
    input_usage: Value,
    tool_ordinals: BTreeMap<i64, i64>,
    next_tool: i64,
    finished: bool,
}

impl SseState {
    fn chunk(&self, delta: Value, finish: Option<&str>, usage: Option<Value>) -> String {
        let mut members = vec![
            mem("id", str_val(&self.id)),
            mem("object", str_val("chat.completion.chunk")),
            mem("created", Value::from(self.created)),
            mem("model", str_val(&self.model)),
            mem(
                "choices",
                Value::Array(vec![obj(vec![
                    mem("index", Value::from(0_i64)),
                    mem("delta", delta),
                    mem("finish_reason", finish.map_or(Value::Null, str_val)),
                ])]),
            ),
        ];
        if let Some(usage) = usage {
            members.push(mem("usage", usage));
        }
        format!("data: {}\n\n", obj(members).to_json_string())
    }
}

fn block_index(event: &Value) -> i64 {
    get(event, "index")
        .as_f64()
        .map_or(0, router_core::convert::saturating_int64)
}

fn sse_delta(state: &mut SseState, event: &Value, out: &mut String) {
    let delta = get(event, "delta");
    match get(&delta, "type").as_str().unwrap_or_default() {
        "text_delta" => {
            if let Some(text) = get(&delta, "text").as_str().filter(|s| !s.is_empty()) {
                out.push_str(&state.chunk(obj(vec![mem("content", str_val(text))]), None, None));
            }
        }
        "thinking_delta" => {
            if let Some(text) = get(&delta, "thinking").as_str().filter(|s| !s.is_empty()) {
                out.push_str(&state.chunk(
                    obj(vec![mem("reasoning_content", str_val(text))]),
                    None,
                    None,
                ));
            }
        }
        "input_json_delta" => {
            if let Some(partial) = get(&delta, "partial_json").as_str()
                && let Some(ordinal) = state.tool_ordinals.get(&block_index(event))
            {
                let delta = obj(vec![mem(
                    "tool_calls",
                    Value::Array(vec![obj(vec![
                        mem("index", Value::from(*ordinal)),
                        mem("function", obj(vec![mem("arguments", str_val(partial))])),
                    ])]),
                )]);
                out.push_str(&state.chunk(delta, None, None));
            }
        }
        _ => {}
    }
}

fn sse_event(state: &mut SseState, event: &Value, out: &mut String) {
    match get(event, "type").as_str().unwrap_or_default() {
        "message_start" => {
            let message = get(event, "message");
            if let Some(id) = get(&message, "id").as_str().filter(|s| !s.is_empty()) {
                state.id = id.to_string();
            }
            if let Some(model) = get(&message, "model").as_str().filter(|s| !s.is_empty()) {
                state.model = model.to_string();
            }
            state.input_usage = get(&message, "usage");
            out.push_str(&state.chunk(
                obj(vec![
                    mem("role", str_val("assistant")),
                    mem("content", str_val("")),
                ]),
                None,
                None,
            ));
        }
        "content_block_start" => {
            let block = get(event, "content_block");
            if get(&block, "type").as_str() == Some("tool_use") {
                let ordinal = state.next_tool;
                state.next_tool += 1;
                state.tool_ordinals.insert(block_index(event), ordinal);
                let delta = obj(vec![mem(
                    "tool_calls",
                    Value::Array(vec![obj(vec![
                        mem("index", Value::from(ordinal)),
                        mem("id", get(&block, "id")),
                        mem("type", str_val("function")),
                        mem(
                            "function",
                            obj(vec![
                                mem("name", get(&block, "name")),
                                mem("arguments", str_val("")),
                            ]),
                        ),
                    ])]),
                )]);
                out.push_str(&state.chunk(delta, None, None));
            }
        }
        "content_block_delta" => sse_delta(state, event, out),
        "message_delta" => {
            let stop = get(&get(event, "delta"), "stop_reason");
            // Merge start input counts with delta output count.
            let mut usage = get(event, "usage");
            if is_obj(&state.input_usage) {
                for key in [
                    "input_tokens",
                    "cache_read_input_tokens",
                    "cache_creation_input_tokens",
                    "cache_creation",
                ] {
                    let value = get(&state.input_usage, key);
                    if value.as_f64().is_some() || is_obj(&value) {
                        usage = usage.with(key, value);
                    }
                }
            }
            state.finished = true;
            out.push_str(&state.chunk(
                obj(Vec::new()),
                Some(finish_reason(stop.as_str().unwrap_or_default())),
                Some(chat_usage(&usage)),
            ));
        }
        "error" => {
            let message = get(&get(event, "error"), "message");
            let message = message.as_str().unwrap_or("upstream error");
            let _ = write!(
                out,
                "data: {}\n\n",
                obj(vec![mem(
                    "error",
                    obj(vec![
                        mem("message", str_val(message)),
                        mem("type", str_val("upstream_error")),
                    ]),
                )])
                .to_json_string()
            );
        }
        _ => {}
    }
}

/// Incremental Anthropic SSE -> chat SSE decoder:
/// feed raw bytes as they arrive, complete frames
/// convert immediately; `finish` flushes the closing
/// chunk + `[DONE]` (buffered parity).
pub struct AnthropicSseDecoder {
    state: SseState,
    partial: String,
}

impl AnthropicSseDecoder {
    #[must_use]
    pub fn new(fallback_model: &str) -> Self {
        Self {
            state: SseState {
                id: format!("chatcmpl-{}", now_milli()),
                model: fallback_model.to_string(),
                created: now_milli() / 1000,
                input_usage: Value::Null,
                tool_ordinals: BTreeMap::new(),
                next_tool: 0,
                finished: false,
            },
            partial: String::new(),
        }
    }

    fn convert_frame(&mut self, frame: &str, out: &mut String) {
        let data: Vec<&str> = frame
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(str::trim)
            .collect();
        if data.is_empty() {
            return;
        }
        let joined = data.join("\n");
        if joined == "[DONE]" {
            return;
        }
        if let Ok(event) = Value::parse(&joined) {
            sse_event(&mut self.state, &event, out);
        }
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.partial.push_str(&String::from_utf8_lossy(bytes));
        let mut out = String::new();
        while let Some(at) = self.partial.find("\n\n") {
            let frame: String = self.partial.drain(..at + 2).collect();
            self.convert_frame(&frame, &mut out);
        }
        out.into_bytes()
    }

    pub fn finish(&mut self) -> Vec<u8> {
        let mut out = String::new();
        if !self.partial.is_empty() {
            let frame = std::mem::take(&mut self.partial);
            self.convert_frame(&frame, &mut out);
        }
        if !self.state.finished && !out.contains("\"error\"") {
            out.push_str(&self.state.chunk(obj(Vec::new()), Some("stop"), None));
        }
        out.push_str("data: [DONE]\n\n");
        out.into_bytes()
    }
}

/// Buffered Anthropic SSE -> chat SSE (`[DONE]` appended).
#[must_use]
pub fn anthropic_sse_to_chat_sse(body: &[u8], fallback_model: &str) -> Vec<u8> {
    let text = String::from_utf8_lossy(body);
    let mut state = SseState {
        id: format!("chatcmpl-{}", now_milli()),
        model: fallback_model.to_string(),
        created: now_milli() / 1000,
        input_usage: Value::Null,
        tool_ordinals: BTreeMap::new(),
        next_tool: 0,
        finished: false,
    };
    let mut out = String::new();
    for frame in text.split("\n\n") {
        let data: Vec<&str> = frame
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .map(str::trim)
            .collect();
        if data.is_empty() {
            continue;
        }
        let joined = data.join("\n");
        if joined == "[DONE]" {
            continue;
        }
        if let Ok(event) = Value::parse(&joined) {
            sse_event(&mut state, &event, &mut out);
        }
    }
    if !state.finished && !out.contains("\"error\"") {
        out.push_str(&state.chunk(obj(Vec::new()), Some("stop"), None));
    }
    out.push_str("data: [DONE]\n\n");
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Value {
        Value::parse(text).expect("json")
    }

    #[test]
    fn chat_to_anthropic_maps_system_tools_and_results() {
        let chat = parse(
            r#"{"model":"mine/claude-x","stream":true,"temperature":0.5,
            "stop":"END","tool_choice":"required","parallel_tool_calls":false,
            "tools":[{"type":"function","function":{"name":"lookup",
              "description":"look","parameters":{"type":"object",
              "properties":{"q":{"type":"string"}}}}}],
            "messages":[
              {"role":"system","content":"be terse"},
              {"role":"user","content":[{"type":"text","text":"hi"},
                {"type":"image_url","image_url":
                  {"url":"data:image/png;base64,AAA="}}]},
              {"role":"assistant","content":"","tool_calls":[
                {"id":"call_1","type":"function","function":
                  {"name":"lookup","arguments":"{\"q\":\"x\"}"}}]},
              {"role":"tool","tool_call_id":"call_1","content":"found"},
              {"role":"user","content":"thanks"}]}"#,
        );
        let out = chat_request_to_anthropic(&chat, "claude-x");
        assert_eq!(get(&out, "model").as_str(), Some("claude-x"));
        assert_eq!(get(&out, "max_tokens").as_f64(), Some(4096.0));
        assert_eq!(get(&out, "system").as_str(), Some("be terse"));
        assert_eq!(get(&out, "stream").as_bool(), Some(true));
        assert_eq!(get(&get(&out, "tool_choice"), "type").as_str(), Some("any"));
        assert_eq!(
            get(&get(&out, "tool_choice"), "disable_parallel_tool_use").as_bool(),
            Some(true)
        );
        let tools = items(&get(&out, "tools"));
        assert_eq!(get(&tools[0], "name").as_str(), Some("lookup"));
        assert!(is_obj(&get(&tools[0], "input_schema")));
        let messages = items(&get(&out, "messages"));
        // user, assistant(tool_use), user(tool_result+thanks merged)
        assert_eq!(messages.len(), 3);
        let user_blocks = items(&get(&messages[0], "content"));
        assert_eq!(get(&user_blocks[1], "type").as_str(), Some("image"));
        assert_eq!(
            get(&get(&user_blocks[1], "source"), "media_type").as_str(),
            Some("image/png")
        );
        let assistant_blocks = items(&get(&messages[1], "content"));
        assert_eq!(get(&assistant_blocks[0], "type").as_str(), Some("tool_use"));
        assert_eq!(
            get(&get(&assistant_blocks[0], "input"), "q").as_str(),
            Some("x")
        );
        let last_blocks = items(&get(&messages[2], "content"));
        assert_eq!(get(&last_blocks[0], "type").as_str(), Some("tool_result"));
        assert_eq!(get(&last_blocks[0], "content").as_str(), Some("found"));
        assert_eq!(get(&last_blocks[1], "text").as_str(), Some("thanks"));
        // Explicit max_tokens wins over the default.
        let chat = parse(r#"{"max_completion_tokens":77,"messages":[]}"#);
        let out = chat_request_to_anthropic(&chat, "m");
        assert_eq!(get(&out, "max_tokens").as_f64(), Some(77.0));
    }

    #[test]
    fn anthropic_response_and_sse_to_chat() {
        let resp = parse(
            r#"{"id":"msg_1","type":"message","role":"assistant",
            "model":"claude-x","stop_reason":"tool_use",
            "content":[{"type":"thinking","thinking":"hm"},
              {"type":"text","text":"hi"},
              {"type":"tool_use","id":"toolu_1","name":"lookup",
               "input":{"q":"x"}}],
            "usage":{"input_tokens":10,"output_tokens":5,
              "cache_read_input_tokens":3,
              "cache_creation_input_tokens":2}}"#,
        );
        let chat = anthropic_response_to_chat(&resp, "fallback");
        let choice = items(&get(&chat, "choices"))[0].clone();
        assert_eq!(get(&choice, "finish_reason").as_str(), Some("tool_calls"));
        let message = get(&choice, "message");
        assert_eq!(get(&message, "content").as_str(), Some("hi"));
        assert_eq!(get(&message, "reasoning_content").as_str(), Some("hm"));
        let calls = items(&get(&message, "tool_calls"));
        assert_eq!(
            get(&get(&calls[0], "function"), "arguments").as_str(),
            Some(r#"{"q":"x"}"#)
        );
        let usage = get(&chat, "usage");
        assert_eq!(get(&usage, "prompt_tokens").as_f64(), Some(15.0));
        assert_eq!(get(&usage, "completion_tokens").as_f64(), Some(5.0));
        assert_eq!(
            get(&get(&usage, "prompt_tokens_details"), "cached_tokens").as_f64(),
            Some(3.0)
        );

        let sse = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",",
            "\"model\":\"claude-x\",\"usage\":{\"input_tokens\":7}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"index\":0,",
            "\"delta\":{\"type\":\"text_delta\",\"text\":\"yo\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"delta\":",
            "{\"stop_reason\":\"max_tokens\"},\"usage\":{\"output_tokens\":4}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        let out = String::from_utf8(anthropic_sse_to_chat_sse(sse.as_bytes(), "fb")).expect("utf8");
        assert!(out.contains(r#""content":"yo""#), "{out}");
        assert!(out.contains(r#""finish_reason":"length""#), "{out}");
        assert!(out.contains(r#""prompt_tokens":7"#), "{out}");
        assert!(out.contains(r#""completion_tokens":4"#), "{out}");
        assert!(out.ends_with("data: [DONE]\n\n"), "{out}");
    }
}

#[cfg(test)]
mod effort_tests {
    use super::*;

    #[test]
    fn effort_max_preserved_anthropic_compat() {
        let chat = Value::parse(
            r#"{"model":"m","max_tokens":8192,"reasoning_effort":"max",
                "messages":[{"role":"user","content":"hi"}]}"#,
        )
        .expect("parse");
        let out = chat_request_to_anthropic(&chat, "m").to_json_string();
        assert!(out.contains(r#""output_config":{"effort":"max"}"#), "{out}");
        let chat = Value::parse(
            r#"{"model":"m","max_tokens":8192,"reasoning":{"effort":"xhigh"},
                "messages":[{"role":"user","content":"hi"}]}"#,
        )
        .expect("parse");
        let out = chat_request_to_anthropic(&chat, "m").to_json_string();
        assert!(out.contains(r#""effort":"xhigh""#), "{out}");
    }
}
