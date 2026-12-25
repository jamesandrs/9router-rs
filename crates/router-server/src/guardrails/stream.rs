//! Streaming outbound enforcement: hold-back transform + tap.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::{Map, Value};

use super::audit::{audit_fail_open_dir, audit_row_dir};
use super::engine::Engine;
use super::policy::guardrails_enabled;
use super::resolver::{Target, resolve_engine};
use super::store::Store;
use super::stream_extract::{
    ChannelState, Extracted, StreamAudit, StreamFrame, StreamOutcome, StreamSegment, StreamVerdict,
    extract_segments, set_payload_text, split_event, split_sse_events,
};
use super::types::{Decision, Finding, MAX_SCAN_BODY, effective_action};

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
#[allow(clippy::too_many_lines)] // one stream pass
pub(super) fn stream_transform(engine: &Engine, body: &str) -> StreamOutcome {
    let pass = |audits, fail_open| StreamOutcome {
        verdict: StreamVerdict::Pass,
        audits,
        fail_open,
    };
    if !engine.enabled() {
        return pass(Vec::new(), Vec::new());
    }
    let action = effective_action(engine.configured_action()).to_string();
    let holdback = if matches!(action.as_str(), "mask" | "block") {
        STREAM_HOLDBACK_CHARS
    } else {
        0
    };
    let mut channels: std::collections::HashMap<String, ChannelState> =
        std::collections::HashMap::new();
    let mut queue: Vec<StreamFrame> = Vec::new();
    let mut output = String::new();
    let mut audits: Vec<StreamAudit> = Vec::new();
    let mut audited: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    let mut fail_open: Vec<String> = Vec::new();
    let mut any_masked = false;

    // Release the first `count` queued frames, masking under
    // a mask policy. Returns the emitted bytes.
    macro_rules! release {
        ($count:expr) => {{
            let count: usize = $count;
            let mut emitted = String::new();
            if count > 0 {
                let frames: Vec<StreamFrame> = queue.drain(..count).collect();
                // Per-channel release end (last released segment).
                let mut release_end: std::collections::HashMap<String, usize> =
                    std::collections::HashMap::new();
                for frame in &frames {
                    for seg in &frame.segments {
                        release_end.insert(seg.channel.clone(), seg.end);
                    }
                }
                if action == "mask" {
                    for (channel, end) in &release_end {
                        let Some(state) = channels.get_mut(channel) else {
                            continue;
                        };
                        let context = format!("{}{}", state.tail, state.held);
                        let decision = engine.scan(&context);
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
                            if audited.insert((finding.detector.clone(), channel.clone())) {
                                audits.push(StreamAudit {
                                    decision: Decision {
                                        action: action.clone(),
                                        configured_action: engine.configured_action().to_string(),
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
                for mut frame in frames {
                    let mut touched = false;
                    if action == "mask" {
                        for seg in &frame.segments {
                            let Some(state) = channels.get(&seg.channel) else {
                                continue;
                            };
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
                                        &seg.text[cursor - seg.start
                                            ..(*span_start).min(seg.end) - seg.start],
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
                            if rewritten != seg.text {
                                if let Some(payload) = frame.payload.as_mut() {
                                    set_payload_text(payload, &seg.path, &rewritten);
                                }
                                touched = true;
                            }
                        }
                    }
                    if touched {
                        any_masked = true;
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
                // Settle released channel text into the tail.
                for (channel, end) in release_end {
                    let Some(state) = channels.get_mut(&channel) else {
                        continue;
                    };
                    let drain = end.saturating_sub(state.held_start);
                    let drained: String = state.held.drain(..drain).collect();
                    state.held_start = end;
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
            emitted
        }};
    }

    for event in split_sse_events(body) {
        let (prefix, data) = split_event(&event);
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
                    if !fail_open.iter().any(|r| r == "streaming frame parse") {
                        fail_open.push("streaming frame parse".to_string());
                    }
                }
            }
        }
        // Block/warn/log are judged on arrival over
        // tail+held+new per touched channel, before the new
        // frame can settle anything.
        if action != "mask" && !extracted.is_empty() {
            let mut by_channel: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();
            for (channel, _, text) in &extracted {
                by_channel
                    .entry(channel.clone())
                    .or_default()
                    .push_str(text);
            }
            let mut block_findings: Vec<(String, Finding)> = Vec::new();
            for (channel, new_text) in &by_channel {
                let (tail, tail_start, held, held_start) = channels.get(channel).map_or_else(
                    || (String::new(), 0, String::new(), 0),
                    |s| (s.tail.clone(), s.tail_start, s.held.clone(), s.held_start),
                );
                let context = format!("{tail}{held}{new_text}");
                for finding in engine.scan(&context).findings {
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
                    if action == "block" {
                        block_findings.push((channel.clone(), finding));
                    } else if audited.insert((finding.detector.clone(), channel.clone())) {
                        audits.push(StreamAudit {
                            decision: Decision {
                                action: action.clone(),
                                configured_action: engine.configured_action().to_string(),
                                findings: vec![finding],
                            },
                            channel: channel.clone(),
                        });
                    }
                }
            }
            if action == "block" && !block_findings.is_empty() {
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
                audits.push(StreamAudit {
                    decision: Decision {
                        action: action.clone(),
                        configured_action: engine.configured_action().to_string(),
                        findings,
                    },
                    channel: first_channel,
                });
                let committed = !output.is_empty();
                return StreamOutcome {
                    verdict: StreamVerdict::Block {
                        released: output,
                        committed,
                    },
                    audits,
                    fail_open,
                };
            }
        }
        // Queue the frame with absolute channel offsets.
        let mut segments = Vec::new();
        for (channel, path, text) in extracted {
            let state = channels.entry(channel.clone()).or_default();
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
        queue.push(StreamFrame {
            raw: event,
            prefix,
            payload,
            segments,
        });
        // Release settled frames from the front, in order.
        let mut count = 0usize;
        for frame in &queue {
            let settled = frame.segments.iter().all(|seg| {
                channels
                    .get(&seg.channel)
                    .is_some_and(|s| s.total_chars - seg.char_end >= holdback)
            });
            if !settled {
                break;
            }
            count += 1;
        }
        let emitted = release!(count);
        output.push_str(&emitted);
    }
    let rest = queue.len();
    let emitted = release!(rest);
    output.push_str(&emitted);
    if any_masked {
        StreamOutcome {
            verdict: StreamVerdict::Masked(output),
            audits,
            fail_open,
        }
    } else {
        pass(audits, fail_open)
    }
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
pub fn outbound_stream_scan(
    store: &Store,
    raw_settings: &Map<String, Value>,
    api_key_id: &str,
    provider: &str,
    requested_model: &str,
    body: &str,
    now_ms: i64,
) -> StreamVerdict {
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
    let target = Target {
        provider: provider.to_string(),
        model: requested_model.to_string(),
        api_key_id: api_key_id.to_string(),
    };
    let Some(resolved) = resolve_engine(&policies, &target) else {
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
    let outcome = stream_transform(engine, body);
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
