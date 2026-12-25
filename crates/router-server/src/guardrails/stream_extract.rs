//! Streaming verdict/frame types and segment extraction.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::Value;

use super::types::Decision;

/// Streaming verdict over a buffered SSE body (this router
/// buffers upstream replies whole, so the transform runs
/// frame-by-frame over the complete body and simulates the
/// wire commit point: frames released from the hold-back
/// before a block fires are `released`/`committed`, held
/// frames are dropped). `Pass` keeps the original reply
/// byte-identical (disabled/allow/`log_only`/warn/no
/// findings); `Masked` is the rewritten SSE body with only
/// touched frames re-encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamVerdict {
    Pass,
    Masked(String),
    Block { released: String, committed: bool },
}

pub(super) struct StreamAudit {
    pub(super) decision: Decision,
    pub(super) channel: String,
}

pub(super) struct StreamOutcome {
    pub(super) verdict: StreamVerdict,
    pub(super) audits: Vec<StreamAudit>,
    pub(super) fail_open: Vec<String>,
}

#[derive(Clone)]
pub(super) enum PathSeg {
    Key(&'static str),
    Idx(usize),
}

pub(super) struct StreamSegment {
    pub(super) channel: String,
    pub(super) path: Vec<PathSeg>,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) char_end: usize,
    pub(super) text: String,
}

pub(super) struct StreamFrame {
    pub(super) raw: String,
    pub(super) prefix: String,
    pub(super) payload: Option<Value>,
    pub(super) segments: Vec<StreamSegment>,
}

#[derive(Default)]
pub(super) struct ChannelState {
    /// Last <=512 chars already released, kept as scan
    /// context so a match crossing the release boundary is
    /// still judged whole. Never re-emitted.
    pub(super) tail: String,
    pub(super) tail_start: usize,
    /// Channel text in held frames, from `held_start`.
    pub(super) held: String,
    pub(super) held_start: usize,
    pub(super) total_chars: usize,
    /// Masked spans (absolute byte offsets + replacement)
    /// already applied or owed to held text.
    pub(super) masked: Vec<(usize, usize, String)>,
}

impl ChannelState {
    pub(super) fn total_bytes(&self) -> usize {
        self.held_start + self.held.len()
    }
}

/// Split an SSE body into events, preserving each event's
/// exact bytes (a trailing event with no blank line is a
/// final frame, Go `Close` parity).
pub(super) fn split_sse_events(body: &str) -> Vec<String> {
    let bytes = body.as_bytes();
    let mut events = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"\r\n\r\n") {
            events.push(body[start..i + 4].to_string());
            i += 4;
            start = i;
        } else if bytes[i..].starts_with(b"\n\n") {
            events.push(body[start..i + 2].to_string());
            i += 2;
            start = i;
        } else {
            i += 1;
        }
    }
    if start < body.len() {
        events.push(body[start..].to_string());
    }
    events
}

/// Event prefix (non-data lines, envelope kept for rebuild)
/// plus joined data fields, Go `splitEvent`/`ssePayload`.
pub(super) fn split_event(event: &str) -> (String, Option<String>) {
    let mut prefix = String::new();
    let mut fields: Vec<String> = Vec::new();
    for line in event.trim_end_matches(['\n', '\r']).split('\n') {
        let line = line.trim_end_matches('\r');
        if let Some(value) = line.strip_prefix("data:") {
            fields.push(value.strip_prefix(' ').unwrap_or(value).to_string());
        } else if !line.is_empty() {
            prefix.push_str(line);
            prefix.push('\n');
        }
    }
    let data = (!fields.is_empty()).then(|| fields.join("\n"));
    (prefix, data)
}

pub(super) type Extracted = Vec<(String, Vec<PathSeg>, String)>;

fn push_text(out: &mut Extracted, channel: String, path: Vec<PathSeg>, value: Option<&Value>) {
    if let Some(text) = value.and_then(Value::as_str)
        && !text.is_empty()
    {
        out.push((channel, path, text.to_string()));
    }
}

/// Judged strings of one SSE payload, per channel, in
/// document order. Chat shape is the production path (the
/// reply normalizes to chat SSE in `forward_chat` before
/// lanes render wire shape, so masked text/tool/thinking
/// propagates into Anthropic/Responses encoders and their
/// done/full-text frames are assembled from masked deltas).
/// Anthropic and Responses wire shapes are extracted too
/// (Go `payloadText` parity, extended): Jayden's
/// tool/thinking inclusion adds chat `tool_calls` argument
/// deltas and `reasoning_content`/`thinking` deltas, which
/// Go does not judge, plus Responses done/full-text fields
/// (`text`/`arguments`/item content) that Go leaves as a
/// leak after masked deltas. Structural fields (ids, model,
/// finish reasons, signatures, tool names) are never judged.
#[allow(clippy::too_many_lines)] // one extractor, three wire shapes
pub(super) fn extract_segments(payload: &Value) -> Extracted {
    let mut out: Extracted = Vec::new();
    // Chat Completions chunks.
    if let Some(choices) = payload.get("choices").and_then(Value::as_array) {
        for (ci, choice) in choices.iter().enumerate() {
            for container in ["delta", "message"] {
                let Some(delta) = choice.get(container) else {
                    continue;
                };
                let base = vec![
                    PathSeg::Key("choices"),
                    PathSeg::Idx(ci),
                    PathSeg::Key(container),
                ];
                let mut path = base.clone();
                path.push(PathSeg::Key("content"));
                match delta.get("content") {
                    Some(Value::String(_)) => {
                        push_text(&mut out, format!("text:{ci}"), path, delta.get("content"));
                    }
                    Some(Value::Array(parts)) => {
                        for (pi, part) in parts.iter().enumerate() {
                            let mut p = path.clone();
                            p.push(PathSeg::Idx(pi));
                            p.push(PathSeg::Key("text"));
                            push_text(&mut out, format!("text:{ci}"), p, part.get("text"));
                        }
                    }
                    _ => {}
                }
                for field in ["reasoning_content", "reasoning", "thinking"] {
                    let mut p = base.clone();
                    p.push(PathSeg::Key(field));
                    push_text(&mut out, format!("thinking:{ci}"), p, delta.get(field));
                }
                // OpenRouter-style duplicate reasoning:
                // `reasoning_details[].text`/`summary` repeats
                // the `reasoning` delta verbatim on the wire,
                // so leaving it unjudged leaks exactly what
                // the thinking channel masked (device-found
                // 2026-12-24). Separate channel per entry:
                // the duplicate is judged/masked on its own
                // offsets, not appended to `thinking:{ci}`.
                if let Some(details) = delta.get("reasoning_details").and_then(Value::as_array) {
                    for (di, entry) in details.iter().enumerate() {
                        for field in ["text", "summary"] {
                            let mut p = base.clone();
                            p.push(PathSeg::Key("reasoning_details"));
                            p.push(PathSeg::Idx(di));
                            p.push(PathSeg::Key(field));
                            push_text(
                                &mut out,
                                format!("thinking:{ci}:details:{di}:{field}"),
                                p,
                                entry.get(field),
                            );
                        }
                    }
                }
                let mut p = base.clone();
                p.push(PathSeg::Key("refusal"));
                push_text(&mut out, format!("text:{ci}"), p, delta.get("refusal"));
                if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    for (ti, call) in calls.iter().enumerate() {
                        let index = call
                            .get("index")
                            .and_then(Value::as_u64)
                            .map_or(ti, |n| usize::try_from(n).unwrap_or(ti));
                        let mut p = base.clone();
                        p.push(PathSeg::Key("tool_calls"));
                        p.push(PathSeg::Idx(ti));
                        p.push(PathSeg::Key("function"));
                        p.push(PathSeg::Key("arguments"));
                        push_text(
                            &mut out,
                            format!("tool:{ci}:{index}"),
                            p,
                            call.get("function").and_then(|f| f.get("arguments")),
                        );
                    }
                }
                let mut p = base;
                p.push(PathSeg::Key("function_call"));
                p.push(PathSeg::Key("arguments"));
                push_text(
                    &mut out,
                    format!("tool:{ci}:fn"),
                    p,
                    delta.get("function_call").and_then(|f| f.get("arguments")),
                );
            }
        }
    }
    // Anthropic Messages events.
    if let Some(delta) = payload.get("delta").filter(|d| d.is_object()) {
        let index = payload
            .get("index")
            .and_then(Value::as_u64)
            .map_or(0, |n| usize::try_from(n).unwrap_or(0));
        for (field, channel) in [
            ("text", "text:0".to_string()),
            ("thinking", "thinking:0".to_string()),
            ("partial_json", format!("tool:0:{index}")),
        ] {
            push_text(
                &mut out,
                channel,
                vec![PathSeg::Key("delta"), PathSeg::Key(field)],
                delta.get(field),
            );
        }
    }
    if let Some(block) = payload.get("content_block") {
        for (field, channel) in [("text", "text:0"), ("thinking", "thinking:0")] {
            push_text(
                &mut out,
                channel.to_string(),
                vec![PathSeg::Key("content_block"), PathSeg::Key(field)],
                block.get(field),
            );
        }
    }
    // Responses events.
    let event_type = payload.get("type").and_then(Value::as_str).unwrap_or("");
    if event_type.starts_with("response.") {
        let index = payload
            .get("output_index")
            .and_then(Value::as_u64)
            .map_or(0, |n| usize::try_from(n).unwrap_or(0));
        if event_type.rsplit('.').next() == Some("delta") {
            let channel = if event_type.contains("reasoning") {
                format!("thinking:{index}")
            } else if event_type.contains("function_call_arguments")
                || event_type.contains("custom_tool_call")
            {
                format!("tool:0:{index}")
            } else {
                format!("text:{index}")
            };
            push_text(
                &mut out,
                channel,
                vec![PathSeg::Key("delta")],
                payload.get("delta"),
            );
        }
        if event_type.rsplit('.').next() == Some("done") {
            push_text(
                &mut out,
                format!("text-done:{index}"),
                vec![PathSeg::Key("text")],
                payload.get("text"),
            );
            push_text(
                &mut out,
                format!("tool-done:{index}"),
                vec![PathSeg::Key("arguments")],
                payload.get("arguments"),
            );
            if let Some(item) = payload.get("item") {
                if let Some(parts) = item.get("content").and_then(Value::as_array) {
                    for (pi, part) in parts.iter().enumerate() {
                        push_text(
                            &mut out,
                            format!("text-done:{index}"),
                            vec![
                                PathSeg::Key("item"),
                                PathSeg::Key("content"),
                                PathSeg::Idx(pi),
                                PathSeg::Key("text"),
                            ],
                            part.get("text"),
                        );
                    }
                }
                if let Some(parts) = item.get("summary").and_then(Value::as_array) {
                    for (pi, part) in parts.iter().enumerate() {
                        push_text(
                            &mut out,
                            format!("thinking-done:{index}"),
                            vec![
                                PathSeg::Key("item"),
                                PathSeg::Key("summary"),
                                PathSeg::Idx(pi),
                                PathSeg::Key("text"),
                            ],
                            part.get("text"),
                        );
                    }
                }
                push_text(
                    &mut out,
                    format!("tool-done:{index}"),
                    vec![PathSeg::Key("item"), PathSeg::Key("arguments")],
                    item.get("arguments"),
                );
            }
        }
    }
    out
}

pub(super) fn set_payload_text(payload: &mut Value, path: &[PathSeg], text: &str) {
    let mut current = payload;
    for seg in path {
        let next = match seg {
            PathSeg::Key(key) => current.get_mut(*key),
            PathSeg::Idx(index) => current.get_mut(*index),
        };
        let Some(next) = next else {
            return;
        };
        current = next;
    }
    if current.is_string() {
        *current = Value::String(text.to_string());
    }
}
