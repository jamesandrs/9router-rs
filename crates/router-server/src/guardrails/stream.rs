//! Streaming outbound enforcement: hold-back transform + tap.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::{Map, Value};

use super::audit::{audit_fail_open_dir, audit_row_dir};
use super::engine::Engine;
use super::policy::guardrails_enabled;
use super::resolver::{Target, resolve_engine};
use super::schema::ResponseSchema;
use super::store::Store;
use super::stream_extract::{
    ChannelState, Extracted, StreamAudit, StreamFrame, StreamOutcome, StreamSegment, StreamVerdict,
    extract_segments, set_payload_text, split_event, split_sse_events,
};
use super::types::{Decision, Finding, MAX_SCAN_BODY, MaskAllow, effective_action};

/// Streaming hold-back bound (Go `scanWindowChars`): frames
/// whose channel text is within the last this many chars
/// stay held under mask/block, so a value split across
/// deltas is judged whole before any of it is released.
/// The guarantee is bounded: a single match longer than
/// this (a full private-key block, an unbounded custom
/// regex) can have its head released before its tail
/// arrives — stated in PORTING, same bound as Go.
pub const STREAM_HOLDBACK_CHARS: usize = 512;

/// Go `BlockedMessage`: what a cut stream is told. Names no
/// detector and no matched value.
pub const STREAM_BLOCK_MESSAGE: &str = "Response blocked by a configured guardrail policy";

/// Go `sseStopTerminal` + `sseDoneFrame`: post-commit
/// OpenAI-lane block terminal (finish `stop`, then `[DONE]`).
pub const STREAM_STOP_TERMINAL: &str =
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
pub const STREAM_DONE_FRAME: &str = "data: [DONE]\n\n";
/// Go `claudeBlockFrame`: post-commit Anthropic terminal.
pub const CLAUDE_BLOCK_FRAME: &str = "data: {\"type\":\"message_stop\"}\n\n";
/// Go `responsesBlockFrames`: post-commit Responses
/// terminal, `response.failed` code `guardrail_blocked`.
pub const RESPONSES_BLOCK_FRAMES: &str = "event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"id\":\"guardrail\",\"status\":\"failed\",\"error\":{\"code\":\"guardrail_blocked\",\"message\":\"Response blocked by a configured guardrail policy\"}}}\n\n";

type ReleaseEnd = std::collections::HashMap<String, usize>;
type BlockFindings = Vec<(String, Finding)>;

struct StreamTransform<'a> {
    engine: &'a Engine,
    allow: &'a MaskAllow,
    action: String,
    holdback: usize,
    channels: std::collections::HashMap<String, ChannelState>,
    queue: Vec<StreamFrame>,
    output: String,
    audits: Vec<StreamAudit>,
    audited: std::collections::HashSet<(String, String)>,
    fail_open: Vec<String>,
    any_masked: bool,
}

impl<'a> StreamTransform<'a> {
    fn new(engine: &'a Engine, allow: &'a MaskAllow) -> Self {
        let action = effective_action(engine.configured_action()).to_string();
        let holdback = if matches!(action.as_str(), "mask" | "block") {
            STREAM_HOLDBACK_CHARS
        } else {
            0
        };
        Self {
            engine,
            allow,
            action,
            holdback,
            channels: std::collections::HashMap::new(),
            queue: Vec::new(),
            output: String::new(),
            audits: Vec::new(),
            audited: std::collections::HashSet::new(),
            fail_open: Vec::new(),
            any_masked: false,
        }
    }

    fn run(mut self, body: &str) -> StreamOutcome {
        for event in split_sse_events(body) {
            let (prefix, payload, extracted) = self.parse_event(&event);
            if let Some(block_findings) = self.judge_arrival(&extracted) {
                return self.block_outcome(block_findings);
            }
            self.queue_frame(event, prefix, payload, extracted);
            let count = self.settled_count();
            let emitted = self.release(count);
            self.output.push_str(&emitted);
        }
        let rest = self.queue.len();
        let emitted = self.release(rest);
        self.output.push_str(&emitted);
        self.finish()
    }

    fn finish(self) -> StreamOutcome {
        let verdict = if self.any_masked {
            StreamVerdict::Masked(self.output)
        } else {
            StreamVerdict::Pass
        };
        StreamOutcome {
            verdict,
            audits: self.audits,
            fail_open: self.fail_open,
        }
    }

    fn block_outcome(mut self, block_findings: BlockFindings) -> StreamOutcome {
        // One audit row, findings deduped by
        // detector+span, channel of the first.
        let mut seen = std::collections::HashSet::new();
        let mut findings = Vec::new();
        let mut first_channel = String::new();
        for (channel, finding) in block_findings {
            if first_channel.is_empty() {
                first_channel.clone_from(&channel);
            }
            if seen.insert((finding.detector.clone(), finding.start, finding.end)) {
                findings.push(finding);
            }
        }
        self.audits.push(StreamAudit {
            decision: Decision {
                action: self.action.clone(),
                configured_action: self.engine.configured_action().to_string(),
                findings,
            },
            channel: first_channel,
        });
        let committed = !self.output.is_empty();
        StreamOutcome {
            verdict: StreamVerdict::Block {
                released: self.output,
                committed,
            },
            audits: self.audits,
            fail_open: self.fail_open,
        }
    }

    fn parse_event(&mut self, event: &str) -> (String, Option<Value>, Extracted) {
        let (prefix, data) = split_event(event);
        let mut payload: Option<Value> = None;
        let mut extracted: Extracted = Vec::new();
        if let Some(data) = data.as_deref()
            && data != "[DONE]"
        {
            match serde_json::from_str::<Value>(data) {
                Ok(value) if value.is_object() => {
                    // Upstream error frames pass unscanned
                    // (non-stream outbound parity).
                    if value.get("error").is_none() {
                        extracted = extract_segments(&value);
                    }
                    payload = Some(value);
                }
                _ => {
                    // Fail-open: an unparseable frame relays
                    // raw, audited once, never matched text.
                    if !self.fail_open.iter().any(|r| r == "streaming frame parse") {
                        self.fail_open.push("streaming frame parse".to_string());
                    }
                }
            }
        }
        (prefix, payload, extracted)
    }

    // Block/warn/log are judged on arrival over
    // tail+held+new per touched channel, before the new
    // frame can settle anything.
    fn judge_arrival(&mut self, extracted: &Extracted) -> Option<BlockFindings> {
        if self.action == "mask" || extracted.is_empty() {
            return None;
        }
        let mut by_channel: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for (channel, _, text) in extracted {
            by_channel
                .entry(channel.clone())
                .or_default()
                .push_str(text);
        }
        let mut block_findings: Vec<(String, Finding)> = Vec::new();
        for (channel, new_text) in &by_channel {
            let (tail, tail_start, held, held_start) = self.channels.get(channel).map_or_else(
                || (String::new(), 0, String::new(), 0),
                |s| (s.tail.clone(), s.tail_start, s.held.clone(), s.held_start),
            );
            let context = format!("{tail}{held}{new_text}");
            for finding in self.engine.scan_allow(&context, Some(self.allow)).findings {
                let start = tail_start + finding.start;
                let stop = tail_start + finding.end;
                if stop <= held_start {
                    continue; // already settled in the tail
                }
                let finding = Finding {
                    start,
                    end: stop,
                    ..finding
                };
                if self.action == "block" {
                    block_findings.push((channel.clone(), finding));
                } else if self
                    .audited
                    .insert((finding.detector.clone(), channel.clone()))
                {
                    self.audits.push(StreamAudit {
                        decision: Decision {
                            action: self.action.clone(),
                            configured_action: self.engine.configured_action().to_string(),
                            findings: vec![finding],
                        },
                        channel: channel.clone(),
                    });
                }
            }
        }
        (self.action == "block" && !block_findings.is_empty()).then_some(block_findings)
    }

    fn queue_frame(
        &mut self,
        event: String,
        prefix: String,
        payload: Option<Value>,
        extracted: Extracted,
    ) {
        // Queue the frame with absolute channel offsets.
        let mut segments = Vec::new();
        for (channel, path, text) in extracted {
            let state = self.channels.entry(channel.clone()).or_default();
            let start = state.total_bytes();
            let end = start + text.len();
            state.total_chars += text.chars().count();
            let char_end = state.total_chars;
            state.held.push_str(&text);
            segments.push(StreamSegment {
                channel,
                path,
                start,
                end,
                char_end,
                text,
            });
        }
        self.queue.push(StreamFrame {
            raw: event,
            prefix,
            payload,
            segments,
        });
    }

    // Release settled frames from the front, in order.
    fn settled_count(&self) -> usize {
        let mut count = 0usize;
        for frame in &self.queue {
            let settled = frame.segments.iter().all(|seg| {
                self.channels
                    .get(&seg.channel)
                    .is_some_and(|s| s.total_chars - seg.char_end >= self.holdback)
            });
            if !settled {
                break;
            }
            count += 1;
        }
        count
    }

    // Release the first `count` queued frames, masking under
    // a mask policy. Returns the emitted bytes.
    fn release(&mut self, count: usize) -> String {
        if count == 0 {
            return String::new();
        }
        let frames: Vec<StreamFrame> = self.queue.drain(..count).collect();
        // Per-channel release end (last released segment).
        let mut release_end = ReleaseEnd::new();
        for frame in &frames {
            for seg in &frame.segments {
                release_end.insert(seg.channel.clone(), seg.end);
            }
        }
        self.scan_release_mask(&release_end);
        let emitted = self.emit_frames(frames);
        self.settle_release(&release_end);
        emitted
    }

    fn scan_release_mask(&mut self, release_end: &ReleaseEnd) {
        if self.action == "mask" {
            for (channel, end) in release_end {
                let Some(state) = self.channels.get_mut(channel) else {
                    continue;
                };
                let context = format!("{}{}", state.tail, state.held);
                let decision = self.engine.scan_allow(&context, Some(self.allow));
                for finding in decision.findings {
                    let start = state.tail_start + finding.start;
                    let stop = state.tail_start + finding.end;
                    if stop <= state.held_start || start >= *end {
                        continue;
                    }
                    if state.masked.iter().any(|(s, e, _)| start < *e && *s < stop) {
                        continue;
                    }
                    state.masked.push((start, stop, finding.redacted.clone()));
                    if self
                        .audited
                        .insert((finding.detector.clone(), channel.clone()))
                    {
                        self.audits.push(StreamAudit {
                            decision: Decision {
                                action: self.action.clone(),
                                configured_action: self.engine.configured_action().to_string(),
                                findings: vec![Finding {
                                    start,
                                    end: stop,
                                    ..finding
                                }],
                            },
                            channel: channel.clone(),
                        });
                    }
                }
            }
        }
    }

    fn emit_frames(&mut self, frames: Vec<StreamFrame>) -> String {
        let mut emitted = String::new();
        for mut frame in frames {
            let mut touched = false;
            if self.action == "mask" {
                for seg in &frame.segments {
                    if let Some(rewritten) = self.masked_segment_text(seg) {
                        if let Some(payload) = frame.payload.as_mut() {
                            set_payload_text(payload, &seg.path, &rewritten);
                        }
                        touched = true;
                    }
                }
            }
            if touched {
                self.any_masked = true;
                let payload = frame
                    .payload
                    .as_ref()
                    .map_or_else(|| "null".to_string(), Value::to_string);
                emitted.push_str(&frame.prefix);
                emitted.push_str("data: ");
                emitted.push_str(&payload);
                emitted.push_str("\n\n");
            } else {
                emitted.push_str(&frame.raw);
            }
        }
        emitted
    }

    fn masked_segment_text(&self, seg: &StreamSegment) -> Option<String> {
        let state = self.channels.get(&seg.channel)?;
        let mut rewritten = String::new();
        let mut cursor = seg.start;
        let mut spans: Vec<&(usize, usize, String)> = state
            .masked
            .iter()
            .filter(|(s, e, _)| *s < seg.end && seg.start < *e)
            .collect();
        spans.sort_by_key(|(s, _, _)| *s);
        for (span_start, span_end, replacement) in spans {
            if *span_start > cursor {
                rewritten.push_str(
                    &seg.text[cursor - seg.start..(*span_start).min(seg.end) - seg.start],
                );
            }
            if *span_start >= seg.start && *span_start < seg.end {
                rewritten.push_str(replacement);
            }
            cursor = cursor.max(*span_end);
        }
        if cursor < seg.end {
            rewritten.push_str(&seg.text[cursor - seg.start..]);
        }
        (rewritten != seg.text).then_some(rewritten)
    }

    fn settle_release(&mut self, release_end: &ReleaseEnd) {
        // Settle released channel text into the tail.
        for (channel, end) in release_end {
            let Some(state) = self.channels.get_mut(channel) else {
                continue;
            };
            let drain = (*end).saturating_sub(state.held_start);
            let drained: String = state.held.drain(..drain).collect();
            state.held_start = *end;
            state.tail.push_str(&drained);
            // Keep the last STREAM_HOLDBACK_CHARS chars.
            let excess = state
                .tail
                .chars()
                .count()
                .saturating_sub(STREAM_HOLDBACK_CHARS);
            if excess > 0 {
                let cut = state
                    .tail
                    .char_indices()
                    .nth(excess)
                    .map_or(state.tail.len(), |(i, _)| i);
                state.tail.drain(..cut);
            }
            state.tail_start = state.held_start - state.tail.len();
            state.masked.retain(|(_, e, _)| *e > state.held_start);
        }
    }
}

/// Streaming transform core (pure): per-channel bounded
/// hold-back over SSE frames. Warn/`log_only` release frames
/// immediately (zero hold-back, byte-identical) and audit
/// deduped per stream+detector+channel; mask/block hold
/// frames covering the last [`STREAM_HOLDBACK_CHARS`] chars
/// of each channel. Block is judged on tail+held+new text
/// at every frame arrival, so a split value is caught
/// before its head frame can settle; held frames drop,
/// already-released frames are the committed prefix. Mask
/// is judged at release over tail+held lookahead, so a
/// match crossing the release boundary is redacted once
/// (replacement whole in the frame it starts in, held
/// remainder stripped when it settles) — Go's released-
/// window-only scan leaks that crossing tail. Clean frames
/// relay raw bytes; only touched frames re-encode.
#[cfg(test)]
pub(super) fn stream_transform(engine: &Engine, body: &str) -> StreamOutcome {
    stream_transform_allow(engine, body, &MaskAllow::default())
}

pub(super) fn stream_transform_allow(
    engine: &Engine,
    body: &str,
    allow: &MaskAllow,
) -> StreamOutcome {
    if !engine.enabled() {
        return StreamOutcome {
            verdict: StreamVerdict::Pass,
            audits: Vec::new(),
            fail_open: Vec::new(),
        };
    }
    StreamTransform::new(engine, allow).run(body)
}

/// Outbound streaming tap: resolve global -> provider ->
/// model -> apikey (same target as buffered outbound,
/// actual final provider), run the
/// per-channel hold-back transform over the normalized
/// chat-shape SSE body, audit deduped firings with
/// direction `outbound` and the channel named in `reason`
/// (never matched text). Fail-open: oversize / store error
/// forward unscanned, audited where possible; unparseable
/// frames relay raw with a named fail-open audit. Disabled
/// switch / no policy / allow answer `Pass` with no scan
/// and no hold-back.
///
/// G1 response-schema: with a resolved engine (Go builds
/// its stream tap only then), the joined text channel is
/// judged at stream end, audit-only — the bytes are
/// already on the wire, so even a `json_schema`+`block`
/// policy only records the verdict. A stream the
/// detector scan blocked skips the schema check (Go
/// `Close` parity).
pub fn outbound_stream_scan(
    store: &Store,
    raw_settings: &Map<String, Value>,
    target: &Target,
    body: &str,
    schema: Option<&ResponseSchema>,
    now_ms: i64,
) -> StreamVerdict {
    outbound_stream_scan_allow(
        store,
        raw_settings,
        target,
        body,
        schema,
        &MaskAllow::default(),
        now_ms,
    )
}

/// G3: streaming outbound with the inbound restore set.
pub fn outbound_stream_scan_allow(
    store: &Store,
    raw_settings: &Map<String, Value>,
    target: &Target,
    body: &str,
    schema: Option<&ResponseSchema>,
    allow: &MaskAllow,
    now_ms: i64,
) -> StreamVerdict {
    let (api_key_id, provider, requested_model) = (
        target.api_key_id.as_str(),
        target.provider.as_str(),
        target.model.as_str(),
    );
    if !guardrails_enabled(raw_settings) || body.is_empty() {
        return StreamVerdict::Pass;
    }
    let policies = match store.all_enabled_policies() {
        Ok(policies) => policies,
        Err(error) => {
            tracing::warn!(
                target: "router_server::guardrails",
                %error,
                "guardrails policy load failed; forwarding stream unscanned (fail-open)"
            );
            audit_fail_open_dir(
                store,
                api_key_id,
                requested_model,
                provider,
                "outbound",
                "policy store error",
                now_ms,
            );
            return StreamVerdict::Pass;
        }
    };
    let Some(resolved) = resolve_engine(&policies, target) else {
        return StreamVerdict::Pass;
    };
    let engine = &resolved.engine;
    if !engine.enabled() {
        return StreamVerdict::Pass;
    }
    if body.len() > MAX_SCAN_BODY {
        audit_fail_open_dir(
            store,
            api_key_id,
            requested_model,
            provider,
            "outbound",
            "oversize stream",
            now_ms,
        );
        return StreamVerdict::Pass;
    }
    let outcome = stream_transform_allow(engine, body, allow);
    for audit in &outcome.audits {
        let mut row = audit_row_dir(
            &audit.decision,
            api_key_id,
            requested_model,
            provider,
            "outbound",
            Some((resolved.scope, &resolved.scope_id)),
        );
        let kind = audit.channel.split(':').next().unwrap_or("text");
        row.reason = format!("streaming {kind} channel; {}", row.reason);
        if let Err(error) = store.insert_log(&mut row, now_ms) {
            tracing::warn!(
                target: "router_server::guardrails",
                %error,
                "guardrails streaming audit write failed"
            );
        }
    }
    if let Some(schema) = schema
        && !matches!(outcome.verdict, StreamVerdict::Block { .. })
    {
        audit_stream_schema(store, schema, engine, &resolved, target, body, now_ms);
    }
    for reason in &outcome.fail_open {
        audit_fail_open_dir(
            store,
            api_key_id,
            requested_model,
            provider,
            "outbound",
            reason,
            now_ms,
        );
    }
    outcome.verdict
}

/// G1 stream-end schema audit: joined text-channel
/// segments (text-done repeats excluded — they restate
/// the same text for Responses lanes) judged as one
/// document, audit row only.
fn audit_stream_schema(
    store: &Store,
    schema: &ResponseSchema,
    engine: &Engine,
    resolved: &super::resolver::ResolvedEngine,
    target: &Target,
    body: &str,
    now_ms: i64,
) {
    // Joined model text: text-channel segments in wire
    // order (text-done repeats excluded — they restate
    // the same text for Responses lanes).
    let mut joined = String::new();
    for event in split_sse_events(body) {
        let (_, data) = split_event(&event);
        let Some(data) = data.as_deref().filter(|data| *data != "[DONE]") else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if value.get("error").is_some() {
            continue;
        }
        for (channel, _, text) in extract_segments(&value) {
            if channel.starts_with("text:") {
                joined.push_str(&text);
            }
        }
    }
    if let Some((decision, reason)) = schema.check_stream(Some(engine), &joined) {
        let mut row = audit_row_dir(
            &decision,
            target.api_key_id.as_str(),
            target.model.as_str(),
            target.provider.as_str(),
            "outbound",
            Some((resolved.scope, &resolved.scope_id)),
        );
        row.reason = format!("streaming text channel; {reason}; {}", row.reason);
        if let Err(error) = store.insert_log(&mut row, now_ms) {
            tracing::warn!(
                target: "router_server::guardrails",
                %error,
                "guardrails schema audit write failed"
            );
        }
    }
}
