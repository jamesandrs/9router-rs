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

struct StreamTransform {
    engine: Engine,
    allow: MaskAllow,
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

impl StreamTransform {
    fn new(engine: Engine, allow: MaskAllow) -> Self {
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
            if let Some(outcome) = self.push_event(event) {
                return outcome;
            }
        }
        let rest = self.queue.len();
        let emitted = self.release(rest);
        self.output.push_str(&emitted);
        self.finish()
    }

    /// Incremental step: judge + queue one complete
    /// SSE event, release settled frames into
    /// `output`. `Some(outcome)` only on block (the
    /// whole-body verdict shape; live callers read
    /// `output`/`blocked` instead).
    fn push_event(&mut self, event: String) -> Option<StreamOutcome> {
        let (prefix, payload, extracted) = self.parse_event(&event);
        if let Some(block_findings) = self.judge_arrival(&extracted) {
            self.record_block(block_findings);
            return Some(StreamOutcome {
                verdict: StreamVerdict::Block {
                    released: self.output.clone(),
                    committed: !self.output.is_empty(),
                },
                audits: std::mem::take(&mut self.audits),
                fail_open: std::mem::take(&mut self.fail_open),
            });
        }
        self.queue_frame(event, prefix, payload, extracted);
        let count = self.settled_count();
        let emitted = self.release(count);
        self.output.push_str(&emitted);
        None
    }

    /// Release every held frame raw (oversize
    /// fail-open: forwarding unscanned from here).
    fn release_raw_all(&mut self) -> String {
        let frames: Vec<StreamFrame> = std::mem::take(&mut self.queue);
        let mut out = String::new();
        for frame in frames {
            out.push_str(&frame.raw);
        }
        self.output.push_str(&out);
        out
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

    fn record_block(&mut self, block_findings: BlockFindings) {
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
            for finding in self.engine.scan_allow(&context, Some(&self.allow)).findings {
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
                let decision = self.engine.scan_allow(&context, Some(&self.allow));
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
    StreamTransform::new(engine.clone(), allow.clone()).run(body)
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

/// Incremental outbound guard for a committed live
/// stream: same per-channel hold-back transform as
/// the buffered scan, fed complete SSE events as
/// they arrive. Released frames flow immediately;
/// a block drops held frames and reports `blocked`
/// (the caller sends the lane terminal). Audits and
/// the stream-end schema check flush through
/// [`LiveGuard::flush_audits`] / [`LiveGuard::finish`].
pub struct LiveGuard {
    transform: StreamTransform,
    partial: String,
    schema: Option<ResponseSchema>,
    scope: &'static str,
    scope_id: String,
    target: Target,
    joined: String,
    blocked: bool,
    total_bytes: usize,
    oversize: bool,
    released_len: usize,
}

/// Resolve a live guard, or `None` when guardrails
/// are off / no policy resolves / engine disabled
/// (stream forwards unscanned, buffered parity).
#[must_use]
pub fn live_guard(
    store: &Store,
    raw_settings: &Map<String, Value>,
    target: &Target,
    schema: Option<ResponseSchema>,
    allow: &MaskAllow,
) -> Option<LiveGuard> {
    if !guardrails_enabled(raw_settings) {
        return None;
    }
    let policies = store.all_enabled_policies().ok()?;
    let resolved = resolve_engine(&policies, target)?;
    if !resolved.engine.enabled() {
        return None;
    }
    Some(LiveGuard {
        transform: StreamTransform::new(resolved.engine, allow.clone()),
        partial: String::new(),
        schema,
        scope: resolved.scope,
        scope_id: resolved.scope_id,
        target: target.clone(),
        joined: String::new(),
        blocked: false,
        total_bytes: 0,
        oversize: false,
        released_len: 0,
    })
}

impl LiveGuard {
    /// Feed normalized chat SSE bytes; returns
    /// `(released, blocked)`. Partial events and
    /// hold-back frames stay queued.
    pub fn push(&mut self, text: &str) -> (String, bool) {
        if self.blocked {
            return (String::new(), true);
        }
        self.total_bytes += text.len();
        if self.oversize {
            self.released_len += text.len();
            return (text.to_string(), false);
        }
        if self.total_bytes > MAX_SCAN_BODY {
            // Fail-open oversize (buffered parity):
            // release held frames raw, pass the rest.
            self.oversize = true;
            if !self
                .transform
                .fail_open
                .iter()
                .any(|r| r == "oversize stream")
            {
                self.transform.fail_open.push("oversize stream".to_string());
            }
            let mut out = self.transform.release_raw_all();
            out.push_str(&self.partial);
            self.partial.clear();
            out.push_str(text);
            self.released_len += out.len();
            return (out, false);
        }
        self.partial.push_str(text);
        let events = split_sse_events(&self.partial);
        // Last event may be partial (no blank line):
        // hold it unless it ends with a blank line.
        let complete = if self.partial.ends_with("\n\n") || self.partial.ends_with("\r\n\r\n") {
            events.len()
        } else {
            events.len().saturating_sub(1)
        };
        let mut released = String::new();
        let mut consumed = 0usize;
        for event in events.into_iter().take(complete) {
            consumed += event.len();
            self.track_joined(&event);
            let before = self.transform.output.len();
            if self.transform.push_event(event).is_some() {
                self.blocked = true;
                released.push_str(&self.transform.output[before..]);
                break;
            }
            released.push_str(&self.transform.output[before..]);
        }
        self.partial.drain(..consumed);
        // Bound memory: output is only the committed
        // check + block prefix; live released bytes
        // already went to the caller.
        if self.transform.output.len() > MAX_SCAN_BODY {
            let keep_from = self.transform.output.len() - 1024;
            self.transform.output.drain(..keep_from);
        }
        self.released_len += released.len();
        (released, self.blocked)
    }

    fn track_joined(&mut self, event: &str) {
        let (_, data) = split_event(event);
        let Some(data) = data.as_deref().filter(|data| *data != "[DONE]") else {
            return;
        };
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            return;
        };
        if value.get("error").is_some() {
            return;
        }
        for (channel, _, text) in extract_segments(&value) {
            if channel.starts_with("text:") {
                self.joined.push_str(&text);
            }
        }
    }

    /// Stream end: release held frames, flush audits
    /// + schema audit. Returns `(released, blocked)`.
    pub fn finish(&mut self, store: &Store, now_ms: i64) -> (String, bool) {
        if self.blocked {
            self.flush_audits(store, now_ms);
            return (String::new(), true);
        }
        let mut released = String::new();
        if self.oversize {
            released.push_str(&self.partial);
            self.partial.clear();
        } else {
            if !self.partial.is_empty() {
                let event = std::mem::take(&mut self.partial);
                self.track_joined(&event);
                let before = self.transform.output.len();
                if self.transform.push_event(event).is_some() {
                    self.blocked = true;
                    released.push_str(&self.transform.output[before..]);
                    self.flush_audits(store, now_ms);
                    return (released, true);
                }
                released.push_str(&self.transform.output[before..]);
            }
            let rest = self.transform.queue.len();
            let emitted = self.transform.release(rest);
            self.transform.output.push_str(&emitted);
            released.push_str(&emitted);
        }
        self.flush_audits(store, now_ms);
        if let Some(schema) = &self.schema
            && let Some((decision, reason)) =
                schema.check_stream(Some(&self.transform.engine), &self.joined)
        {
            let mut row = audit_row_dir(
                &decision,
                &self.target.api_key_id,
                &self.target.model,
                &self.target.provider,
                "outbound",
                Some((self.scope, &self.scope_id)),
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
        (released, false)
    }

    /// Finish without a store (audits dropped, only
    /// when the store lock/option is unavailable).
    pub fn finish_detached(&mut self) -> (String, bool) {
        if self.blocked {
            return (String::new(), true);
        }
        let mut released = String::new();
        if self.oversize {
            released.push_str(&self.partial);
            self.partial.clear();
            return (released, false);
        }
        if !self.partial.is_empty() {
            let event = std::mem::take(&mut self.partial);
            let before = self.transform.output.len();
            if self.transform.push_event(event).is_some() {
                self.blocked = true;
                released.push_str(&self.transform.output[before..]);
                return (released, true);
            }
            released.push_str(&self.transform.output[before..]);
        }
        let rest = self.transform.queue.len();
        let emitted = self.transform.release(rest);
        released.push_str(&emitted);
        (released, false)
    }

    /// Write deduped audits + fail-open rows.
    pub fn flush_audits(&mut self, store: &Store, now_ms: i64) {
        for audit in std::mem::take(&mut self.transform.audits) {
            let mut row = audit_row_dir(
                &audit.decision,
                &self.target.api_key_id,
                &self.target.model,
                &self.target.provider,
                "outbound",
                Some((self.scope, &self.scope_id)),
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
        for reason in std::mem::take(&mut self.transform.fail_open) {
            audit_fail_open_dir(
                store,
                &self.target.api_key_id,
                &self.target.model,
                &self.target.provider,
                "outbound",
                &reason,
                now_ms,
            );
        }
    }

    #[must_use]
    pub fn blocked(&self) -> bool {
        self.blocked
    }

    #[must_use]
    pub fn released_any(&self) -> bool {
        self.released_len > 0
    }
}
