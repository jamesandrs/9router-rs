//! Outbound live pipeline: normalized chat SSE ->
//! guardrails hold-back -> privacy restore -> lane
//! encoder (chat passthrough, Anthropic messages,
//! Responses). Frames flow as they arrive; a
//! guardrail block drops held frames and appends the
//! lane terminal (buffered parity).

use std::sync::Arc;

use router_translator::stream::{
    AnthropicEncoder, PendingJson, PendingJsonRejoiner, ResponsesEncoder,
};
use router_translator::tools::caller::DeclaredTools;

use super::stream::{LivePipeline, PipelineOut};
use crate::{AppState, SseFrameSplitter, TtValue, frame_data, guardrails, now_ms};

/// Which client wire the live reply renders.
pub(crate) enum LiveLane {
    Chat,
    Anthropic {
        prompt_estimate: i64,
        seed: Option<router_core::pricing::PricingSeed>,
    },
    Responses {
        custom_tool_names: Vec<String>,
    },
}

/// Chat-lane SSE normalizer state. Custom OpenAI-compatible
/// upstreams (DeepSeek-shaped) end tool streams without a
/// `finish_reason` chunk, omit tool-call `index`/`type`, send
/// `arguments` as an object, or use singular `tool_call` —
/// pi/omp then report "stream ended with error / no valid
/// completion" and never execute the tool calls. Track the
/// stream and repair those shapes; well-formed frames pass
/// through byte-identical.
#[derive(Default)]
struct ChatState {
    flags: u8,
    id: String,
    model: String,
    /// Caller-declared tools for nameless-delta repair.
    tools: Option<DeclaredTools>,
    /// Tool-call identity tracked by delta index:
    /// (id, name) as first seen or synthesized.
    calls: std::collections::BTreeMap<i64, (String, String)>,
}

impl ChatState {
    fn with_tools(tools: Option<DeclaredTools>) -> Self {
        Self {
            tools,
            ..Self::default()
        }
    }
}

const SAW_DONE: u8 = 1;
const SAW_CHOICE: u8 = 2;
const SAW_FINISH: u8 = 4;
const SAW_TOOL: u8 = 8;
const SAW_ERROR: u8 = 16;

impl ChatState {
    fn saw(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
    fn mark(&mut self, flag: u8) {
        self.flags |= flag;
    }
}

impl ChatState {
    /// Normalize one frame; `None` drops it (malformed data).
    fn frame(&mut self, frame: &str) -> Option<String> {
        let Some(data) = frame_data(frame) else {
            // Keepalive/comment frame: pass through.
            return Some(ensure_frame_end(frame));
        };
        let data = data.trim();
        if data == "[DONE]" {
            self.mark(SAW_DONE);
            let mut out = self.terminal();
            out.push_str("data: [DONE]\n\n");
            return Some(out);
        }
        let Ok(mut chunk) = serde_json::from_str::<serde_json::Value>(data) else {
            return None;
        };
        if chunk.get("error").is_some_and(|e| !e.is_null()) {
            // Error after a valid finish (DeepSeek custom
            // shape: finish_reason=tool_calls, then
            // "provider did not return valid completion"):
            // the completion already happened — drop the
            // error, terminal/[DONE] still emit. A
            // completed tool stream never becomes a 502.
            if self.saw(SAW_FINISH) || self.saw(SAW_DONE) {
                return Some(String::new());
            }
            self.mark(SAW_ERROR);
            return Some(ensure_frame_end(frame));
        }
        if let Some(id) = chunk.get("id").and_then(serde_json::Value::as_str) {
            self.id = id.to_string();
        }
        if let Some(model) = chunk.get("model").and_then(serde_json::Value::as_str) {
            self.model = model.to_string();
        }
        let mut changed = false;
        if let Some(choices) = chunk
            .get_mut("choices")
            .and_then(serde_json::Value::as_array_mut)
        {
            for choice in choices.iter_mut() {
                self.mark(SAW_CHOICE);
                if let Some(reason) = choice
                    .get_mut("finish_reason")
                    .and_then(|v| v.as_str().map(str::to_string))
                {
                    self.mark(SAW_FINISH);
                    if reason == "tool_call" || reason == "function_call" {
                        choice["finish_reason"] = serde_json::json!("tool_calls");
                        changed = true;
                    }
                }
                let Some(calls) = choice
                    .pointer_mut("/delta/tool_calls")
                    .and_then(serde_json::Value::as_array_mut)
                else {
                    continue;
                };
                self.repair_tool_calls(calls, &mut changed);
            }
        }
        if changed {
            Some(format!("data: {chunk}\n\n"))
        } else {
            Some(ensure_frame_end(frame))
        }
    }

    /// Repair tool-call deltas in place; returns via
    /// `changed` whether the chunk must re-serialize.
    fn repair_tool_calls(&mut self, calls: &mut [serde_json::Value], changed: &mut bool) {
        for (position, call) in calls.iter_mut().enumerate() {
            self.mark(SAW_TOOL);
            let index = call
                .get("index")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or_else(|| i64::try_from(position).unwrap_or(0));
            if call.get("index").is_none() {
                call["index"] = serde_json::json!(index);
                *changed = true;
            }
            if call.get("type").is_none() {
                call["type"] = serde_json::json!("function");
                *changed = true;
            }
            if call.get("function").is_none() {
                call["function"] = serde_json::json!({});
                *changed = true;
            }
            if let Some(arguments) = call.pointer_mut("/function/arguments")
                && !arguments.is_string()
                && !arguments.is_null()
            {
                *arguments = serde_json::json!(arguments.to_string());
                *changed = true;
            }
            // Identity tracking/synthesis: DeepSeek
            // deltas may carry index/type/arguments
            // with no id/name delta ever (omp then
            // rejects the call). Reuse the tracked
            // identity for this index; synthesize
            // `call_{index}` and infer the name from
            // the declared tools + argument keys.
            let tracked = self.calls.entry(index).or_default();
            let seen_id = call
                .get("id")
                .and_then(serde_json::Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string);
            if let Some(id) = seen_id {
                tracked.0 = id;
            } else {
                if tracked.0.is_empty() {
                    tracked.0 = format!("call_{index}");
                }
                call["id"] = serde_json::json!(tracked.0);
                *changed = true;
            }
            let seen_name = call
                .pointer("/function/name")
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_string);
            if let Some(name) = seen_name {
                tracked.1 = name;
            } else {
                if tracked.1.is_empty() {
                    let arguments = call
                        .pointer("/function/arguments")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    if let Some(inferred) = self
                        .tools
                        .as_ref()
                        .and_then(|tools| tools.infer_name(arguments))
                    {
                        tracked.1 = inferred;
                    }
                }
                if !tracked.1.is_empty() {
                    call["function"]["name"] = serde_json::json!(tracked.1);
                    *changed = true;
                }
            }
        }
    }

    /// Terminal chunk owed before `[DONE]`: synthesized
    /// finish when upstream never sent one, named error
    /// when no valid choice ever arrived. An upstream
    /// error frame already surfaced; no fake finish.
    fn terminal(&mut self) -> String {
        if self.saw(SAW_ERROR) || self.saw(SAW_FINISH) {
            return String::new();
        }
        self.mark(SAW_FINISH);
        if !self.saw(SAW_CHOICE) {
            self.mark(SAW_ERROR);
            return "data: {\"error\":{\"message\":\"upstream stream ended without a valid completion\",\"type\":\"upstream_error\"}}\n\n"
                .to_string();
        }
        let reason = if self.saw(SAW_TOOL) {
            "tool_calls"
        } else {
            "stop"
        };
        let chunk = serde_json::json!({
            "id": if self.id.is_empty() { "chatcmpl-9router".to_string() } else { self.id.clone() },
            "object": "chat.completion.chunk",
            "model": self.model,
            "choices": [{"index": 0, "delta": {}, "finish_reason": reason}],
        });
        format!("data: {chunk}\n\n")
    }
}

fn ensure_frame_end(frame: &str) -> String {
    if frame.ends_with("\n\n") {
        frame.to_string()
    } else if frame.ends_with('\n') {
        format!("{frame}\n")
    } else {
        format!("{frame}\n\n")
    }
}

/// Whole-body form of the chat normalizer for buffered
/// replies (same terminal/quirks repair as the live lane).
/// Normalize a buffered chat SSE body, with the caller
/// request for declared-tool name inference on nameless
/// deltas.
pub(crate) fn normalize_chat_sse_for(body: &[u8], request: Option<&TtValue>) -> Vec<u8> {
    let mut splitter = SseFrameSplitter::new();
    let mut state = ChatState::with_tools(request.and_then(DeclaredTools::from_body));
    let mut out = String::new();
    let mut frames = splitter.push_bytes(body);
    if let Some(rest) = splitter.finish() {
        frames.push(rest);
    }
    for frame in &frames {
        if let Some(normalized) = state.frame(frame) {
            out.push_str(&normalized);
        }
    }
    if !state.saw(SAW_DONE) {
        out.push_str(&state.terminal());
        out.push_str("data: [DONE]\n\n");
    }
    out.into_bytes()
}

fn chunk_finished(chunk: &TtValue) -> bool {
    chunk
        .get("choices")
        .and_then(|choices| match choices {
            TtValue::Array(items) => items.first(),
            _ => None,
        })
        .and_then(|choice| choice.get("finish_reason"))
        .and_then(|v| v.as_str())
        .is_some_and(|reason| !reason.is_empty())
}

enum LaneEncoder {
    Chat(ChatState),
    Anthropic {
        encoder: AnthropicEncoder,
        started: bool,
        failed: Option<String>,
        finished: bool,
    },
    Responses {
        encoder: ResponsesEncoder,
        failed: Option<String>,
        finished: bool,
    },
}

impl LaneEncoder {
    fn new(lane: LiveLane, model_id: &str, source: &str, request: &TtValue) -> Self {
        let tools = if source == "zen" {
            DeclaredTools::from_body(request)
        } else {
            None
        };
        match lane {
            LiveLane::Chat => Self::Chat(ChatState::with_tools(DeclaredTools::from_body(request))),
            LiveLane::Anthropic {
                prompt_estimate,
                seed,
            } => {
                let mut encoder = AnthropicEncoder::new(model_id, tools);
                encoder.set_prompt_estimate(prompt_estimate);
                if let Some(seed) = seed {
                    encoder.set_pricing_seed(seed);
                }
                Self::Anthropic {
                    encoder,
                    started: false,
                    failed: None,
                    finished: false,
                }
            }
            LiveLane::Responses { custom_tool_names } => {
                let mut encoder = ResponsesEncoder::new(model_id, tools);
                encoder.set_custom_tool_names(&custom_tool_names);
                Self::Responses {
                    encoder,
                    failed: None,
                    finished: false,
                }
            }
        }
    }

    fn block_terminal(&self) -> &'static str {
        match self {
            Self::Chat { .. } => guardrails::STREAM_STOP_TERMINAL,
            Self::Anthropic { .. } => guardrails::CLAUDE_BLOCK_FRAME,
            Self::Responses { .. } => guardrails::RESPONSES_BLOCK_FRAMES,
        }
    }

    /// Encode complete chat SSE frames.
    fn encode_frames(&mut self, frames: &[String], rejoiner: &mut PendingJsonRejoiner) -> String {
        let mut out = String::new();
        for frame in frames {
            match self {
                Self::Chat(state) => {
                    if let Some(normalized) = state.frame(frame) {
                        out.push_str(&normalized);
                    }
                }
                Self::Anthropic {
                    encoder,
                    started,
                    failed,
                    finished,
                } => {
                    if failed.is_some() {
                        continue;
                    }
                    let Some(data) = frame_data(frame) else {
                        continue;
                    };
                    if data == "[DONE]" {
                        continue;
                    }
                    let PendingJson::Complete(data) = rejoiner.push(&data) else {
                        continue;
                    };
                    let Ok(chunk) = TtValue::parse(&data) else {
                        continue;
                    };
                    if !*started {
                        *started = true;
                        for frame in encoder.start() {
                            out.push_str(&frame);
                        }
                    }
                    *finished |= chunk_finished(&chunk);
                    if !*finished
                        && let Some(message) = chunk
                            .get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(|m| m.as_str())
                    {
                        *failed = Some(message.to_string());
                        continue;
                    }
                    for frame in encoder.push(&chunk) {
                        out.push_str(&frame);
                    }
                }
                Self::Responses {
                    encoder,
                    failed,
                    finished,
                } => {
                    if failed.is_some() {
                        continue;
                    }
                    let Some(data) = frame_data(frame) else {
                        continue;
                    };
                    if data == "[DONE]" {
                        continue;
                    }
                    let PendingJson::Complete(data) = rejoiner.push(&data) else {
                        continue;
                    };
                    let Ok(chunk) = TtValue::parse(&data) else {
                        continue;
                    };
                    *finished |= chunk_finished(&chunk);
                    let message = chunk
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                        .unwrap_or_default();
                    if !*finished && !message.is_empty() {
                        *failed = Some(message.to_string());
                        continue;
                    }
                    for frame in encoder.push(&chunk) {
                        out.push_str(&frame);
                    }
                }
            }
        }
        out
    }

    fn finish(&mut self) -> String {
        let mut out = String::new();
        match self {
            Self::Chat(state) => {
                if !state.saw(SAW_DONE) {
                    out.push_str(&state.terminal());
                    out.push_str("data: [DONE]\n\n");
                    state.mark(SAW_DONE);
                }
            }
            Self::Anthropic {
                encoder,
                started,
                failed,
                ..
            } => {
                if !*started {
                    *started = true;
                    for frame in encoder.start() {
                        out.push_str(&frame);
                    }
                }
                let tail = match failed.take() {
                    Some(message) => encoder.fail(&message),
                    None => encoder.finish(),
                };
                for frame in tail {
                    out.push_str(&frame);
                }
            }
            Self::Responses {
                encoder, failed, ..
            } => {
                let tail = match failed.take() {
                    Some(message) => encoder.fail(&message),
                    None => encoder.finish(),
                };
                for frame in tail {
                    out.push_str(&frame);
                }
            }
        }
        out
    }

    fn fail(&mut self, message: &str) -> String {
        match self {
            Self::Chat(state) => {
                state.mark(SAW_DONE);
                format!(
                    "data: {{\"error\":{{\"message\":\"{message}\",\"type\":\"api_error\"}}}}\n\ndata: [DONE]\n\n"
                )
            }
            Self::Anthropic {
                encoder, started, ..
            } => {
                let mut out = String::new();
                if !*started {
                    *started = true;
                    for frame in encoder.start() {
                        out.push_str(&frame);
                    }
                }
                for frame in encoder.fail(message) {
                    out.push_str(&frame);
                }
                out
            }
            Self::Responses { encoder, .. } => encoder.fail(message).concat(),
        }
    }
}

/// The full outbound pipeline for one committed live
/// reply. Guard audits flush against the state store
/// at block/finish.
pub(crate) struct ForwardPipeline {
    guard: Option<guardrails::LiveGuard>,
    privacy: Option<guardrails::PrivacyStreamRestorer>,
    encoder: LaneEncoder,
    splitter: SseFrameSplitter,
    rejoiner: PendingJsonRejoiner,
    state: Arc<AppState>,
    blocked: bool,
}

impl ForwardPipeline {
    pub(crate) fn new(
        state: Arc<AppState>,
        guard: Option<guardrails::LiveGuard>,
        privacy: Option<guardrails::PrivacyMasker>,
        lane: LiveLane,
        model_id: &str,
        source: &str,
        request: &TtValue,
    ) -> Self {
        Self {
            guard,
            privacy: privacy.map(guardrails::PrivacyStreamRestorer::new),
            encoder: LaneEncoder::new(lane, model_id, source, request),
            splitter: SseFrameSplitter::new(),
            rejoiner: PendingJsonRejoiner::new(),
            state,
            blocked: false,
        }
    }

    pub(crate) fn guard_released_any(&self) -> bool {
        self.guard
            .as_ref()
            .is_none_or(guardrails::LiveGuard::released_any)
    }

    fn flush_guard_audits(&mut self) {
        if let Some(guard) = &mut self.guard
            && let Ok(store) = self.state.guardrails.lock()
            && let Some(store) = store.as_ref()
        {
            guard.flush_audits(store, now_ms());
        }
    }

    /// Guard + privacy + encode one released text
    /// segment; appends the lane block terminal when
    /// `blocked`.
    fn render(&mut self, released: &str, blocked: bool) -> PipelineOut {
        let frames = self.splitter.push_bytes(released.as_bytes());
        let frames: Vec<String> = match &mut self.privacy {
            Some(restorer) => frames
                .iter()
                .map(|frame| restorer.push(frame))
                .filter(|frame| !frame.is_empty())
                .collect(),
            None => frames,
        };
        let mut out = self.encoder.encode_frames(&frames, &mut self.rejoiner);
        if blocked {
            out.push_str(self.encoder.block_terminal());
        }
        PipelineOut {
            bytes: out.into_bytes(),
            blocked,
        }
    }
}

impl LivePipeline for ForwardPipeline {
    fn push(&mut self, bytes: &[u8]) -> PipelineOut {
        if self.blocked {
            return PipelineOut {
                bytes: Vec::new(),
                blocked: true,
            };
        }
        let text = String::from_utf8_lossy(bytes);
        let (released, blocked) = match &mut self.guard {
            Some(guard) => guard.push(&text),
            None => (text.into_owned(), false),
        };
        if blocked {
            self.blocked = true;
            self.flush_guard_audits();
        }
        self.render(&released, blocked)
    }

    fn finish(&mut self) -> PipelineOut {
        if self.blocked {
            return PipelineOut {
                bytes: Vec::new(),
                blocked: true,
            };
        }
        let (released, blocked) = match &mut self.guard {
            Some(guard) => match self.state.guardrails.lock() {
                Ok(store) => match store.as_ref() {
                    Some(store) => guard.finish(store, now_ms()),
                    None => guard.finish_detached(),
                },
                Err(_) => guard.finish_detached(),
            },
            None => (String::new(), false),
        };
        if blocked {
            self.blocked = true;
            return self.render(&released, true);
        }
        let mut out = self.render(&released, false).bytes;
        // Flush splitter rest + privacy hold, then the
        // encoder terminal.
        let mut tail_frames: Vec<String> = Vec::new();
        if let Some(rest) = self.splitter.finish() {
            tail_frames.push(rest);
        }
        if let Some(restorer) = &mut self.privacy {
            let held = restorer.finish();
            if !held.is_empty() {
                tail_frames.push(held);
            }
        }
        let encoded = self.encoder.encode_frames(&tail_frames, &mut self.rejoiner);
        out.extend_from_slice(encoded.as_bytes());
        out.extend_from_slice(self.encoder.finish().as_bytes());
        PipelineOut::pass(out)
    }

    fn fail(&mut self, message: &str) -> Vec<u8> {
        self.flush_guard_audits();
        self.encoder.fail(message).into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat_out(frames: &[&str]) -> String {
        let mut encoder = LaneEncoder::Chat(ChatState::default());
        let mut rejoiner = PendingJsonRejoiner::new();
        let owned: Vec<String> = frames.iter().map(ToString::to_string).collect();
        let mut out = encoder.encode_frames(&owned, &mut rejoiner);
        out.push_str(&encoder.finish());
        out
    }

    #[test]
    fn deepseek_index1_nameless_tool_then_error_after_finish() {
        // Exact custom-502 fixture: tool_calls delta at
        // index 1, type=function, arguments only (no id,
        // no name delta ever), finish_reason=tool_calls,
        // then an error chunk claiming no valid completion.
        // The completed tool stream must survive: synthesize
        // id/name (sole declared tool), drop the post-finish
        // error, emit [DONE] — never a client 502.
        let request = TtValue::parse(
            r#"{"tools":[{"type":"function","function":{"name":"read","parameters":{"type":"object","properties":{"path":{"type":"string"}}}}}]}"#,
        )
        .unwrap();
        let body = concat!(
            "data: {\"id\":\"c1\",\"model\":\"deepseek\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"type\":\"function\",\"function\":{\"arguments\":\"{\\\"path\\\":\\\"x\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"error\":{\"message\":\"provider did not return valid completion\",\"type\":\"upstream_error\"}}\n\n",
        );
        let out =
            String::from_utf8(normalize_chat_sse_for(body.as_bytes(), Some(&request))).unwrap();
        assert!(out.contains(r#""id":"call_1""#), "{out}");
        assert!(out.contains(r#""name":"read""#), "{out}");
        assert!(out.contains(r#""finish_reason":"tool_calls""#), "{out}");
        assert!(!out.contains("did not return valid completion"), "{out}");
        assert!(out.trim_end().ends_with("data: [DONE]"), "{out}");
    }

    #[test]
    fn tool_call_stream_without_finish_gets_tool_calls_terminal() {
        // AdaptionLabs/DeepSeek shape: tool deltas, usage-only
        // final chunk, [DONE] — no finish_reason anywhere.
        let out = chat_out(&[
            "data: {\"id\":\"c1\",\"model\":\"DeepSeek-V4.1-Flash-1017\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"x\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"c1\",\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
            "data: [DONE]\n\n",
        ]);
        assert!(out.contains("\"finish_reason\":\"tool_calls\""), "{out}");
        assert!(out.find("tool_calls").unwrap() < out.rfind("[DONE]").unwrap());
        assert!(out.contains("call_1"), "{out}");
    }

    #[test]
    fn text_stream_without_finish_gets_stop_terminal() {
        let out = chat_out(&[
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
        ]);
        assert!(out.contains("\"finish_reason\":\"stop\""), "{out}");
        assert!(out.trim_end().ends_with("data: [DONE]"), "{out}");
    }

    #[test]
    fn deepseek_tool_delta_quirks_normalize() {
        // Missing index/type, arguments as object, singular
        // finish_reason — pi/omp reject all three.
        let out = chat_out(&[
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"id\":\"call_9\",\"function\":{\"name\":\"bash\",\"arguments\":{\"command\":\"ls\"}}}]},\"finish_reason\":\"tool_call\"}]}\n\n",
            "data: [DONE]\n\n",
        ]);
        assert!(out.contains("\"index\":0"), "{out}");
        assert!(out.contains("\"type\":\"function\""), "{out}");
        assert!(out.contains("\\\"command\\\":\\\"ls\\\""), "{out}");
        assert!(out.contains("\"finish_reason\":\"tool_calls\""), "{out}");
        assert!(!out.contains("\"tool_call\""), "{out}");
    }

    #[test]
    fn keepalive_and_malformed_frames_do_not_break_stream() {
        let out = chat_out(&[
            ": keepalive\n\n",
            "data: not-json\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"think\",\"content\":\"\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        ]);
        assert!(out.contains("reasoning_content"), "{out}");
        assert!(!out.contains("not-json"), "{out}");
        assert_eq!(out.matches("finish_reason").count(), 2, "{out}");
    }

    #[test]
    fn upstream_error_mid_stream_surfaces_no_fake_finish() {
        let out = chat_out(&[
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
            "data: {\"error\":{\"message\":\"provider exploded\",\"type\":\"api_error\"}}\n\n",
        ]);
        assert!(out.contains("provider exploded"), "{out}");
        assert!(!out.contains("\"finish_reason\":\"stop\""), "{out}");
    }

    #[test]
    fn empty_stream_is_named_error_not_empty_completion() {
        let out = chat_out(&[": keepalive\n\n", "data: [DONE]\n\n"]);
        assert!(out.contains("without a valid completion"), "{out}");
    }
}
