//! Upstream reply translation back to the caller wire.

use router_core::convert::saturating_int64;

use crate::{
    AnthropicEncoder, ChatStreamDecoder, ChatToolCallFilter, DeclaredTools, PendingJson,
    PendingJsonRejoiner, Response, SseFrameSplitter, TtValue, UpstreamReply, frame_data,
    guardrails, json, now_ms, openai_completion_to_anthropic_message_priced, reply_response,
    to_chat_response,
};

// ---------- wire translation (translator sub-unit B) ----------

pub(crate) fn split_frames(body: &[u8]) -> Vec<String> {
    let mut splitter = SseFrameSplitter::new();
    let mut frames = splitter.push_bytes(body);
    if let Some(rest) = splitter.finish() {
        frames.push(rest);
    }
    frames
}

pub(crate) fn is_event_stream(content_type: Option<&str>) -> bool {
    content_type.is_some_and(|ct| ct.contains("text/event-stream"))
}

fn sse_chunk(
    id: &str,
    created: i64,
    model: &str,
    delta: Vec<(String, TtValue)>,
    finish: Option<&str>,
    usage: Option<TtValue>,
) -> String {
    let mut chunk = vec![
        ("id".to_string(), TtValue::from(id)),
        ("object".to_string(), TtValue::from("chat.completion.chunk")),
        ("created".to_string(), TtValue::from(created)),
        ("model".to_string(), TtValue::from(model)),
        (
            "choices".to_string(),
            TtValue::Array(vec![TtValue::Object(vec![
                ("index".to_string(), TtValue::from(0_i64)),
                ("delta".to_string(), TtValue::Object(delta)),
                (
                    "finish_reason".to_string(),
                    finish.map_or(TtValue::Null, TtValue::from),
                ),
            ])]),
        ),
    ];
    if let Some(usage) = usage {
        chunk.push(("usage".to_string(), usage));
    }
    format!("data: {}\n\n", TtValue::Object(chunk).to_json_string())
}

/// Raise a buffered chat completion JSON to chat SSE.
/// Root of Harry's omp report ("responding just like
/// plain json"): a stream request whose upstream
/// answered plain JSON (custom/Gemini/TokenHarbor/
/// Kiro/Antigravity/combo legs) passed the JSON through
/// untouched, so an SSE client saw no stream at all.
/// The wire is now always SSE when stream was asked;
/// delivery is still buffered-whole-body (named gap —
/// incremental upstream streaming is a separate unit),
/// never a fake word-by-word drip.
pub(crate) fn chat_completion_to_sse(
    completion: &TtValue,
    fallback_model: &str,
    include_usage: bool,
) -> Option<Vec<u8>> {
    let choice = match completion.get("choices") {
        Some(TtValue::Array(items)) => items.first()?,
        _ => return None,
    };
    let message = choice.get("message")?;
    let id = completion
        .get("id")
        .and_then(TtValue::as_str)
        .filter(|id| !id.is_empty())
        .map_or_else(
            || format!("chatcmpl-{}", now_ms() % 1_000_000_000_000),
            str::to_string,
        );
    let created = completion
        .get("created")
        .and_then(TtValue::as_f64)
        .map_or_else(|| now_ms() / 1000, saturating_int64);
    let model = completion
        .get("model")
        .and_then(TtValue::as_str)
        .filter(|model| !model.is_empty())
        .unwrap_or(fallback_model);
    let finish = choice
        .get("finish_reason")
        .and_then(TtValue::as_str)
        .filter(|finish| !finish.is_empty())
        .unwrap_or("stop");
    let mut out = sse_chunk(
        &id,
        created,
        model,
        vec![
            ("role".to_string(), TtValue::from("assistant")),
            ("content".to_string(), TtValue::from("")),
        ],
        None,
        None,
    );
    let reasoning = ["reasoning_content", "reasoning"]
        .iter()
        .find_map(|key| message.get(key).and_then(TtValue::as_str))
        .filter(|text| !text.is_empty());
    if let Some(reasoning) = reasoning {
        out.push_str(&sse_chunk(
            &id,
            created,
            model,
            vec![("reasoning_content".to_string(), TtValue::from(reasoning))],
            None,
            None,
        ));
    }
    let content = match message.get("content") {
        Some(TtValue::String(text)) => text.clone(),
        Some(TtValue::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(TtValue::as_str))
            .collect::<String>(),
        _ => String::new(),
    };
    if !content.is_empty() {
        out.push_str(&sse_chunk(
            &id,
            created,
            model,
            vec![("content".to_string(), TtValue::from(content.as_str()))],
            None,
            None,
        ));
    }
    let deltas = tool_call_deltas(message);
    if !deltas.is_empty() {
        out.push_str(&sse_chunk(
            &id,
            created,
            model,
            vec![("tool_calls".to_string(), TtValue::Array(deltas))],
            None,
            None,
        ));
    }
    let usage = if include_usage {
        completion
            .get("usage")
            .filter(|usage| **usage != TtValue::Null)
            .cloned()
    } else {
        None
    };
    out.push_str(&sse_chunk(
        &id,
        created,
        model,
        Vec::new(),
        Some(finish),
        usage,
    ));
    out.push_str("data: [DONE]\n\n");
    Some(out.into_bytes())
}

/// Tool calls of a completion message as stream deltas.
fn tool_call_deltas(message: &TtValue) -> Vec<TtValue> {
    let Some(TtValue::Array(calls)) = message.get("tool_calls") else {
        return Vec::new();
    };
    calls
        .iter()
        .enumerate()
        .map(|(index, call)| {
            let function = call.get("function");
            TtValue::Object(vec![
                (
                    "index".to_string(),
                    TtValue::from(i64::try_from(index).unwrap_or(i64::MAX)),
                ),
                (
                    "id".to_string(),
                    call.get("id").cloned().unwrap_or(TtValue::Null),
                ),
                ("type".to_string(), TtValue::from("function")),
                (
                    "function".to_string(),
                    TtValue::Object(vec![
                        (
                            "name".to_string(),
                            function
                                .and_then(|f| f.get("name"))
                                .cloned()
                                .unwrap_or(TtValue::Null),
                        ),
                        (
                            "arguments".to_string(),
                            function
                                .and_then(|f| f.get("arguments"))
                                .cloned()
                                .unwrap_or_else(|| TtValue::from("")),
                        ),
                    ]),
                ),
            ])
        })
        .collect()
}

fn include_usage(request: &TtValue) -> bool {
    request
        .get("stream_options")
        .and_then(|options| options.get("include_usage"))
        .and_then(TtValue::as_bool)
        .unwrap_or(false)
}

/// Decode a responses-wire reply back to chat shape: JSON via
/// `to_chat_response` (raised to SSE when stream was asked),
/// SSE via the chat stream decoder. `None` when the body
/// does not parse (caller passes it through).
pub(crate) fn decode_responses_reply(
    reply: &UpstreamReply,
    stream_requested: bool,
) -> Option<(String, Vec<u8>)> {
    let content_type = reply.content_type.as_deref().unwrap_or("");
    if !stream_requested || content_type.contains("json") {
        let parsed = TtValue::parse_bytes(&reply.body).ok()?;
        let chat = to_chat_response(&parsed, &reply.model_id);
        if stream_requested {
            let sse = chat_completion_to_sse(&chat, &reply.model_id, true)?;
            return Some(("text/event-stream".to_string(), sse));
        }
        return Some((
            "application/json".to_string(),
            chat.to_json_string().into_bytes(),
        ));
    }
    let mut decoder = ChatStreamDecoder::new(&reply.model_id);
    let mut out = String::new();
    {
        use std::fmt::Write as _;
        for frame in split_frames(&reply.body) {
            for chunk in decoder.push(&frame) {
                let _ = write!(out, "data: {}\n\n", chunk.to_json_string());
            }
        }
        for chunk in decoder.finish() {
            let _ = write!(out, "data: {}\n\n", chunk.to_json_string());
        }
    }
    out.push_str("data: [DONE]\n\n");
    Some(("text/event-stream".to_string(), out.into_bytes()))
}

/// Run a chat SSE body through the injected-tool-call filter,
/// guaranteeing a terminating `[DONE]`.
pub(crate) fn filter_chat_sse(body: &[u8], request: &TtValue) -> Vec<u8> {
    let tools = DeclaredTools::from_body(request);
    let mut filter = ChatToolCallFilter::new(tools);
    let mut out = String::new();
    let mut saw_done = false;
    for frame in split_frames(body) {
        if frame_data(&frame).as_deref() == Some("[DONE]") {
            saw_done = true;
        }
        let rewritten = filter.rewrite_frame(&frame);
        out.push_str(&rewritten);
        if !rewritten.ends_with("\n\n") {
            out.push('\n');
        }
    }
    let tail = filter.flush();
    if !tail.is_empty() {
        out.push_str(&tail);
    }
    if !saw_done {
        out.push_str("\ndata: [DONE]\n\n");
    }
    out.into_bytes()
}

/// Caller-tools bridging/filtering is bansos Zen-gate logic:
/// scoped to Zen attempts only (T0). Kilo replies keep their
/// tool calls untouched.
pub(crate) fn zen_caller_tools(reply: &UpstreamReply, request: &TtValue) -> Option<DeclaredTools> {
    if reply.source == "zen" {
        DeclaredTools::from_body(request)
    } else {
        None
    }
}

/// Fold tool handling: Zen bridges/filters onto caller tools;
/// Kilo (non-Zen) passes calls through verbatim. Distinct from
/// `None` caller tools, which on Zen drops injected calls.
#[derive(Clone, Copy)]
pub(crate) enum FoldTools<'a> {
    Zen(Option<&'a DeclaredTools>),
    Passthrough,
}

pub(crate) fn fold_tools<'a>(
    reply: &UpstreamReply,
    tools: Option<&'a DeclaredTools>,
) -> FoldTools<'a> {
    if reply.source == "zen" {
        FoldTools::Zen(tools)
    } else {
        FoldTools::Passthrough
    }
}

/// Fold a forced-stream chat SSE body into one chat completion
/// (the original's `streamToChatResponse`): content/reasoning
/// concatenated, tool calls accumulated by index and bridged onto
/// caller tools (unbridgeable injected calls dropped), usage and
/// finish reason from the last chunk that carried them.
#[derive(Default)]
pub(crate) struct FoldCall {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) args: String,
}

#[derive(Default)]
struct FoldState {
    content: String,
    reasoning: String,
    finish: String,
    usage: Option<TtValue>,
    stream_err: String,
    calls: std::collections::BTreeMap<i64, FoldCall>,
}

impl FoldState {
    fn absorb_chunk(&mut self, chunk: &TtValue) {
        // Error after a valid finish is dropped (completed
        // tool stream, DeepSeek custom shape).
        if self.finish.is_empty()
            && self.stream_err.is_empty()
            && let Some(message) = chunk
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
        {
            self.stream_err = message.to_string();
        }
        if let Some(u) = chunk.get("usage")
            && *u != TtValue::Null
        {
            self.usage = Some(u.clone());
        }
        let Some(choice) = chunk.get("choices").and_then(|c| match c {
            TtValue::Array(items) => items.first().cloned(),
            _ => None,
        }) else {
            return;
        };
        if let Some(fr) = choice.get("finish_reason").and_then(|f| f.as_str())
            && !fr.is_empty()
        {
            self.finish = fr.to_string();
        }
        let Some(delta) = choice.get("delta").cloned() else {
            return;
        };
        if let Some(c) = delta.get("content").and_then(|c| c.as_str()) {
            self.content.push_str(c);
        }
        if let Some(r) = delta.get("reasoning").and_then(|r| r.as_str())
            && !r.is_empty()
        {
            self.reasoning.push_str(r);
        } else if let Some(r) = delta.get("reasoning_content").and_then(|r| r.as_str()) {
            self.reasoning.push_str(r);
        }
        if let Some(TtValue::Array(tcs)) = delta.get("tool_calls") {
            for tc in tcs {
                let index = tc
                    .get("index")
                    .and_then(TtValue::as_f64)
                    .map_or(0, saturating_int64);
                let slot = self.calls.entry(index).or_default();
                if let Some(id) = tc.get("id").and_then(|i| i.as_str()) {
                    slot.id = id.to_string();
                }
                if let Some(function) = tc.get("function") {
                    if let Some(name) = function.get("name").and_then(|n| n.as_str()) {
                        slot.name = name.to_string();
                    }
                    if let Some(args) = function.get("arguments").and_then(|a| a.as_str()) {
                        slot.args.push_str(args);
                    }
                }
            }
        }
    }

    fn translate_calls(&self, tools: FoldTools<'_>) -> Vec<TtValue> {
        let mut tool_calls: Vec<TtValue> = Vec::new();
        for call in self.calls.values() {
            if call.name.is_empty() {
                continue;
            }
            let id = if call.id.is_empty() {
                format!("call_{}", now_ms() % 1_000_000_000)
            } else {
                call.id.clone()
            };
            let args = if call.args.is_empty() {
                "{}".to_string()
            } else {
                call.args.clone()
            };
            let translated = match tools {
                FoldTools::Passthrough => Some(router_translator::caller_tools::TranslatedCall {
                    name: call.name.clone(),
                    arguments: args,
                }),
                FoldTools::Zen(Some(tools)) if tools.has(&call.name) => {
                    Some(tools.own_args(&call.name, &args).unwrap_or(
                        router_translator::caller_tools::TranslatedCall {
                            name: call.name.clone(),
                            arguments: args,
                        },
                    ))
                }
                FoldTools::Zen(Some(tools)) => tools.bridge(&call.name, &args, &id),
                FoldTools::Zen(None) => None,
            };
            let Some(translated) = translated else {
                continue;
            };
            tool_calls.push(TtValue::Object(vec![
                ("id".to_string(), TtValue::from(id.as_str())),
                ("type".to_string(), TtValue::from("function")),
                (
                    "function".to_string(),
                    TtValue::Object(vec![
                        ("name".to_string(), TtValue::from(translated.name.as_str())),
                        (
                            "arguments".to_string(),
                            TtValue::from(translated.arguments.as_str()),
                        ),
                    ]),
                ),
            ]));
        }
        tool_calls
    }

    fn assemble(
        self,
        model_id: &str,
        mut finish: String,
        tool_calls: Vec<TtValue>,
    ) -> Result<TtValue, String> {
        if tool_calls.is_empty() && finish == "tool_calls" {
            finish = "stop".to_string();
        }
        if !self.stream_err.is_empty()
            && self.content.is_empty()
            && self.reasoning.is_empty()
            && tool_calls.is_empty()
        {
            return Err(self.stream_err);
        }
        let mut message = vec![
            ("role".to_string(), TtValue::from("assistant")),
            ("content".to_string(), TtValue::from(self.content.as_str())),
        ];
        if !self.reasoning.is_empty() {
            // self.reasoning_self.content when some calls were filtered out.
            let key = if tool_calls.len() < self.calls.len() {
                "reasoning_content"
            } else {
                "reasoning"
            };
            message.push((key.to_string(), TtValue::from(self.reasoning.as_str())));
        }
        if !tool_calls.is_empty() {
            message.push(("tool_calls".to_string(), TtValue::Array(tool_calls)));
        }
        let mut out = vec![
            (
                "id".to_string(),
                TtValue::from(format!("chatcmpl-{}", now_ms() % 1_000_000_000_000).as_str()),
            ),
            ("object".to_string(), TtValue::from("chat.completion")),
            ("created".to_string(), TtValue::from(now_ms() / 1000)),
            ("model".to_string(), TtValue::from(model_id)),
            (
                "choices".to_string(),
                TtValue::Array(vec![TtValue::Object(vec![
                    ("index".to_string(), TtValue::from(0_i64)),
                    ("message".to_string(), TtValue::Object(message)),
                    ("finish_reason".to_string(), TtValue::from(finish.as_str())),
                ])]),
            ),
        ];
        if let Some(usage) = self.usage {
            out.push(("usage".to_string(), usage));
        }
        Ok(TtValue::Object(out))
    }
}

pub(crate) fn fold_chat_sse(
    body: &[u8],
    model_id: &str,
    tools: FoldTools<'_>,
) -> Result<TtValue, String> {
    fold_chat_sse_for(body, model_id, tools, None)
}

/// [`fold_chat_sse`] with the caller request: nameless
/// tool deltas (index/type/arguments only) get a
/// synthesized `call_{index}` id and a name inferred
/// from the declared tools, instead of being dropped
/// into a `finish_reason=stop` / stream-error 502.
pub(crate) fn fold_chat_sse_for(
    body: &[u8],
    model_id: &str,
    tools: FoldTools<'_>,
    request: Option<&TtValue>,
) -> Result<TtValue, String> {
    let mut state = FoldState {
        finish: "stop".to_string(),
        ..FoldState::default()
    };
    let mut rejoiner = PendingJsonRejoiner::new();
    for frame in split_frames(body) {
        let Some(data) = frame_data(&frame) else {
            continue;
        };
        if data == "[DONE]" {
            break;
        }
        let PendingJson::Complete(data) = rejoiner.push(&data) else {
            continue;
        };
        let Ok(chunk) = TtValue::parse(&data) else {
            continue;
        };
        state.absorb_chunk(&chunk);
    }
    if let Some(declared) =
        request.and_then(router_translator::tools::caller::DeclaredTools::from_body)
    {
        for (index, call) in &mut state.calls {
            if call.id.is_empty() {
                call.id = format!("call_{index}");
            }
            if call.name.is_empty()
                && let Some(inferred) = declared.infer_name(&call.args)
            {
                call.name = inferred;
            }
        }
    }
    let tool_calls = state.translate_calls(tools);
    let finish = state.finish.clone();
    state.assemble(model_id, finish, tool_calls)
}

pub(crate) fn looks_like_sse(body: &[u8], content_type: Option<&str>) -> bool {
    if is_event_stream(content_type) {
        return true;
    }
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim_start();
    trimmed.starts_with("data:") || trimmed.starts_with("event:")
}

/// Translate a buffered upstream reply for `/v1/chat/completions`:
/// responses-wire decode first, then the tool-call filter on
/// streamed replies. Error replies pass through untouched.
pub(crate) fn transform_chat_reply(
    reply: UpstreamReply,
    request: &TtValue,
) -> (u16, Option<String>, Vec<u8>) {
    if !(200..300).contains(&reply.status) {
        return (reply.status, reply.content_type, reply.body);
    }
    let stream_requested = request
        .get("stream")
        .and_then(TtValue::as_bool)
        .unwrap_or(false);
    let (content_type, body) = if reply.responses_wire {
        match decode_responses_reply(&reply, stream_requested) {
            Some(decoded) => (Some(decoded.0), decoded.1),
            None => (reply.content_type.clone(), reply.body.clone()),
        }
    } else {
        (reply.content_type.clone(), reply.body.clone())
    };
    if stream_requested && is_event_stream(content_type.as_deref()) && reply.source == "zen" {
        let mut filtered = filter_chat_sse(&body, request);
        if reply.guardrail_stream_block {
            // Zen filter guarantees a trailing [DONE]; the
            // block terminal replaces it (stop, then [DONE]).
            let text = String::from_utf8_lossy(&filtered);
            let trimmed = text.trim_end();
            let stripped = trimmed.strip_suffix("data: [DONE]").unwrap_or(trimmed);
            filtered = format!(
                "{}\n\n{}{}",
                stripped.trim_end(),
                guardrails::STREAM_STOP_TERMINAL,
                guardrails::STREAM_DONE_FRAME
            )
            .into_bytes();
        }
        return (reply.status, content_type, filtered);
    }
    if stream_requested && reply.guardrail_stream_block {
        let mut out = body;
        out.extend_from_slice(guardrails::STREAM_STOP_TERMINAL.as_bytes());
        out.extend_from_slice(guardrails::STREAM_DONE_FRAME.as_bytes());
        return (reply.status, Some("text/event-stream".to_string()), out);
    }
    if stream_requested && looks_like_sse(&body, content_type.as_deref()) {
        // Normalize custom-provider SSE (missing finish
        // chunk, DeepSeek tool-delta quirks, malformed
        // frames) and guarantee the [DONE] terminator,
        // whatever content-type the upstream claimed.
        let out = super::pipeline::normalize_chat_sse_for(&body, Some(request));
        return (reply.status, Some("text/event-stream".to_string()), out);
    }
    if stream_requested {
        // Plain-JSON completion answering a stream request
        // (Harry omp): raise to SSE, never pass JSON to an
        // SSE client. Unparseable bodies pass through as-is.
        if let Ok(completion) = TtValue::parse_bytes(&body)
            && let Some(sse) =
                chat_completion_to_sse(&completion, &reply.model_id, include_usage(request))
        {
            return (reply.status, Some("text/event-stream".to_string()), sse);
        }
    }
    if !stream_requested && looks_like_sse(&body, content_type.as_deref()) {
        // The Zen transform forces upstream streaming; fold the
        // chunks back into one completion for a non-stream caller.
        let tools = zen_caller_tools(&reply, request);
        return match fold_chat_sse_for(
            &body,
            &reply.model_id,
            fold_tools(&reply, tools.as_ref()),
            Some(request),
        ) {
            Ok(completion) => (
                reply.status,
                Some("application/json".to_string()),
                completion.to_json_string().into_bytes(),
            ),
            Err(message) => (
                502,
                Some("application/json".to_string()),
                json!({"error": {"message": message, "type": "upstream_error"}})
                    .to_string()
                    .into_bytes(),
            ),
        };
    }
    (reply.status, content_type, body)
}

pub(crate) fn anthropic_error_type(status: u16) -> &'static str {
    match status {
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        503 | 529 => "overloaded_error",
        500.. => "api_error",
        _ => "invalid_request_error",
    }
}

pub(crate) fn anthropic_error_response(status: u16, message: &str) -> Response {
    let body = json!({
        "type": "error",
        "error": { "type": anthropic_error_type(status), "message": message },
    });
    reply_response(
        status,
        Some("application/json"),
        body.to_string().into_bytes(),
    )
}

/// Plain-JSON completion answering a stream request:
/// raise to chat SSE so encoders emit real frames
/// instead of an empty tail.
fn raise_json_to_sse(body: Vec<u8>, content_type: &str, model_id: &str) -> Vec<u8> {
    if looks_like_sse(&body, Some(content_type)) {
        return body;
    }
    TtValue::parse_bytes(&body)
        .ok()
        .and_then(|completion| chat_completion_to_sse(&completion, model_id, true))
        .unwrap_or(body)
}

/// Raise a buffered chat reply to Anthropic shape: message JSON for
/// non-streaming, encoder SSE for streaming. A responses-wire reply
/// is decoded to chat first. `Err((status, message))` for an
/// upstream error reply or an unparseable body.
fn reply_error_message(reply: &UpstreamReply) -> String {
    TtValue::parse_bytes(&reply.body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "upstream error".to_string())
}

fn chat_shaped_body(reply: &UpstreamReply, stream: bool) -> (String, Vec<u8>) {
    if reply.responses_wire
        && let Some(decoded) = decode_responses_reply(reply, stream)
    {
        return decoded;
    }
    (
        reply.content_type.clone().unwrap_or_default(),
        reply.body.clone(),
    )
}

pub(crate) fn transform_anthropic_reply(
    reply: &UpstreamReply,
    chat_body: &TtValue,
    stream: bool,
    prompt_estimate: i64,
    seed: &router_core::pricing::PricingSeed,
) -> Result<(String, Vec<u8>), (u16, String)> {
    if !(200..300).contains(&reply.status) {
        return Err((reply.status, reply_error_message(reply)));
    }
    let (content_type, body) = chat_shaped_body(reply, stream);
    if !stream {
        let parsed = if looks_like_sse(&body, Some(&content_type)) {
            let tools = zen_caller_tools(reply, chat_body);
            fold_chat_sse_for(
                &body,
                &reply.model_id,
                fold_tools(reply, tools.as_ref()),
                Some(chat_body),
            )
            .map_err(|message| (502, message))?
        } else {
            TtValue::parse_bytes(&body)
                .map_err(|_| (502, "invalid upstream response".to_string()))?
        };
        let message = openai_completion_to_anthropic_message_priced(&parsed, seed);
        return Ok((
            "application/json".to_string(),
            message.to_json_string().into_bytes(),
        ));
    }
    let body = raise_json_to_sse(body, &content_type, &reply.model_id);
    let tools = zen_caller_tools(reply, chat_body);
    let mut encoder = AnthropicEncoder::new(&reply.model_id, tools);
    encoder.set_prompt_estimate(prompt_estimate);
    encoder.set_pricing_seed(seed.clone());
    let mut out = String::new();
    let mut started = false;
    let mut finished = false;
    let mut failed: Option<String> = None;
    let mut rejoiner = PendingJsonRejoiner::new();
    for frame in split_frames(&body) {
        let Some(data) = frame_data(&frame) else {
            continue;
        };
        if data == "[DONE]" {
            break;
        }
        let PendingJson::Complete(data) = rejoiner.push(&data) else {
            continue;
        };
        let Ok(chunk) = TtValue::parse(&data) else {
            continue;
        };
        if !started {
            started = true;
            for frame in encoder.start() {
                out.push_str(&frame);
            }
        }
        if chunk
            .get("choices")
            .and_then(|choices| match choices {
                TtValue::Array(items) => items.first(),
                _ => None,
            })
            .and_then(|choice| choice.get("finish_reason"))
            .and_then(|v| v.as_str())
            .is_some_and(|reason| !reason.is_empty())
        {
            finished = true;
        }
        if !finished
            && let Some(message) = chunk
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
        {
            failed = Some(message.to_string());
            break;
        }
        for frame in encoder.push(&chunk) {
            out.push_str(&frame);
        }
    }
    let _ = content_type;
    let tail = if reply.guardrail_stream_block {
        // Post-commit block: Go claude terminal only; held
        // frames never reached the encoder.
        vec![guardrails::CLAUDE_BLOCK_FRAME.to_string()]
    } else {
        match failed {
            Some(message) => encoder.fail(&message),
            None => encoder.finish(),
        }
    };
    for frame in tail {
        out.push_str(&frame);
    }
    Ok(("text/event-stream".to_string(), out.into_bytes()))
}

/// Incremental Zen normalization to chat SSE:
/// responses-wire frames decode through
/// `ChatStreamDecoder`; chat-wire frames run the
/// injected-tool-call filter. Either way frames emit
/// as they arrive and `[DONE]` terminates.
pub(crate) struct ZenStreamTransform {
    kind: ZenTransformKind,
    splitter: SseFrameSplitter,
    saw_done: bool,
}

enum ZenTransformKind {
    Responses(Box<ChatStreamDecoder>),
    Filter(Box<ChatToolCallFilter>),
}

impl ZenStreamTransform {
    pub(crate) fn new(model_id: &str, responses_wire: bool, request: &TtValue) -> Self {
        let kind = if responses_wire {
            ZenTransformKind::Responses(Box::new(ChatStreamDecoder::new(model_id)))
        } else {
            ZenTransformKind::Filter(Box::new(ChatToolCallFilter::new(DeclaredTools::from_body(
                request,
            ))))
        };
        Self {
            kind,
            splitter: SseFrameSplitter::new(),
            saw_done: false,
        }
    }

    fn frame(&mut self, frame: &str, out: &mut String) {
        use std::fmt::Write as _;
        if frame_data(frame).as_deref() == Some("[DONE]") {
            self.saw_done = true;
            if let ZenTransformKind::Filter(filter) = &mut self.kind {
                out.push_str(&filter.flush());
            }
            out.push_str("data: [DONE]\n\n");
            return;
        }
        match &mut self.kind {
            ZenTransformKind::Responses(decoder) => {
                for chunk in decoder.push(frame) {
                    let _ = write!(out, "data: {}\n\n", chunk.to_json_string());
                }
            }
            ZenTransformKind::Filter(filter) => {
                let rewritten = filter.rewrite_frame(frame);
                out.push_str(&rewritten);
                if !rewritten.is_empty() && !rewritten.ends_with("\n\n") {
                    out.push('\n');
                }
            }
        }
    }
}

impl super::stream::ByteTransform for ZenStreamTransform {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = String::new();
        for frame in self.splitter.push_bytes(bytes) {
            self.frame(&frame, &mut out);
        }
        Ok(out.into_bytes())
    }

    fn finish(&mut self) -> Result<Vec<u8>, String> {
        use std::fmt::Write as _;
        let mut out = String::new();
        if let Some(rest) = self.splitter.finish() {
            self.frame(&rest, &mut out);
        }
        match &mut self.kind {
            ZenTransformKind::Responses(decoder) => {
                for chunk in decoder.finish() {
                    let _ = write!(out, "data: {}\n\n", chunk.to_json_string());
                }
            }
            ZenTransformKind::Filter(filter) => {
                if !self.saw_done {
                    out.push_str(&filter.flush());
                }
            }
        }
        if !self.saw_done {
            out.push_str("data: [DONE]\n\n");
            self.saw_done = true;
        }
        Ok(out.into_bytes())
    }
}

/// Incremental anthropic-compatible upstream
/// normalization to chat SSE.
pub(crate) struct AnthropicUpstreamTransform {
    decoder: router_translator::anthropic::AnthropicSseDecoder,
}

impl AnthropicUpstreamTransform {
    pub(crate) fn new(model_id: &str) -> Self {
        Self {
            decoder: router_translator::anthropic::AnthropicSseDecoder::new(model_id),
        }
    }
}

impl super::stream::ByteTransform for AnthropicUpstreamTransform {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        Ok(self.decoder.push(bytes))
    }

    fn finish(&mut self) -> Result<Vec<u8>, String> {
        Ok(self.decoder.finish())
    }
}
