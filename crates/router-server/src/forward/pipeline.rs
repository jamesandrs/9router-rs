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

enum LaneEncoder {
    Chat {
        saw_done: bool,
    },
    Anthropic {
        encoder: AnthropicEncoder,
        started: bool,
        failed: Option<String>,
    },
    Responses {
        encoder: ResponsesEncoder,
        failed: Option<String>,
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
            LiveLane::Chat => Self::Chat { saw_done: false },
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
                }
            }
            LiveLane::Responses { custom_tool_names } => {
                let mut encoder = ResponsesEncoder::new(model_id, tools);
                encoder.set_custom_tool_names(&custom_tool_names);
                Self::Responses {
                    encoder,
                    failed: None,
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
                Self::Chat { saw_done } => {
                    if frame_data(frame).as_deref() == Some("[DONE]") {
                        *saw_done = true;
                    }
                    out.push_str(frame);
                    if !frame.ends_with("\n\n") {
                        out.push('\n');
                    }
                }
                Self::Anthropic {
                    encoder,
                    started,
                    failed,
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
                    if let Some(message) = chunk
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
                Self::Responses { encoder, failed } => {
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
                    let message = chunk
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                        .unwrap_or_default();
                    if !message.is_empty() {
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
            Self::Chat { saw_done } => {
                if !*saw_done {
                    out.push_str("data: [DONE]\n\n");
                    *saw_done = true;
                }
            }
            Self::Anthropic {
                encoder,
                started,
                failed,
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
            Self::Responses { encoder, failed } => {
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
            Self::Chat { saw_done } => {
                *saw_done = true;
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
