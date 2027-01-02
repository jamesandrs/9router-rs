//! Kiro chat translation (O2): `OpenAI` messages/tools ->
//! `conversationState`, eventstream events -> `OpenAI`
//! SSE / JSON. Metadata-only completion is a named
//! empty-response error, never silent success.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use router_providers::zen_catalog::ModelDef;
use serde_json::{Value, json};

use super::{
    KiroData, call_with_port, credential_ids_for_model, ensure_fresh, identity_headers,
    load_credentials_for, strip_variant, text, url,
};
use super::{eventstream, schema};
use crate::forward::auth::{
    ForwardError, ProviderCapture, UpstreamReply, capture_provider_request_pairs_url,
    capture_provider_response, forward_error_for,
};
use crate::{AppState, now_ms};

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str).map(str::to_string))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn images_of(content: &Value) -> Vec<Value> {
    let Value::Array(parts) = content else {
        return Vec::new();
    };
    parts
        .iter()
        .filter_map(|part| {
            let url = part
                .pointer("/image_url/url")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let (meta, data) = url.split_once(',')?;
            if !meta.starts_with("data:image/") || !meta.contains(";base64") {
                return None;
            }
            let format = meta
                .trim_start_matches("data:image/")
                .split(';')
                .next()
                .unwrap_or("png");
            Some(json!({
                "format": format,
                "source": { "bytes": data }
            }))
        })
        .collect()
}

// (role, text, images, tool uses, tool results)
type Turn = (String, String, Vec<Value>, Vec<Value>, Vec<Value>);

fn tool_uses_of(message: &Value) -> Vec<Value> {
    message
        .get("tool_calls")
        .and_then(Value::as_array)
        .map_or_default(|calls| {
            calls
                .iter()
                .map(|call| {
                    let args = call
                        .pointer("/function/arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}");
                    // Non-object / unparseable input stays
                    // Null: pairing flattens the call to
                    // text rather than shipping a
                    // malformed toolUse.
                    let input = serde_json::from_str::<Value>(args)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or(Value::Null);
                    json!({
                        "toolUseId": text(call, "id"),
                        "name": call.pointer("/function/name")
                            .and_then(Value::as_str).unwrap_or_default(),
                        "input": input
                    })
                })
                .collect()
        })
}

fn collect_turns(parsed: &Value) -> Vec<Turn> {
    let messages = parsed
        .get("messages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut system = String::new();
    let mut turns: Vec<Turn> = Vec::new();
    let mut pending_results: Vec<Value> = Vec::new();
    for message in &messages {
        let role = text(message, "role");
        match role.as_str() {
            "system" | "developer" => {
                let text = content_text(message.get("content").unwrap_or(&Value::Null));
                if !text.is_empty() {
                    if !system.is_empty() {
                        system.push_str("\n\n");
                    }
                    system.push_str(&text);
                }
            }
            "tool" => {
                pending_results.push(json!({
                    "toolUseId": text(message, "tool_call_id"),
                    "content": [{
                        "text": content_text(message.get("content").unwrap_or(&Value::Null))
                    }],
                    "status": if message.get("is_error").and_then(Value::as_bool) == Some(true) {
                        "error"
                    } else {
                        "success"
                    }
                }));
            }
            "assistant" => {
                // Flush orphaned results as their own user
                // turn before the assistant turn so pairing
                // can flatten them instead of misattaching.
                if !pending_results.is_empty() {
                    turns.push((
                        "user".into(),
                        String::new(),
                        Vec::new(),
                        Vec::new(),
                        std::mem::take(&mut pending_results),
                    ));
                }
                let tool_uses = tool_uses_of(message);
                turns.push((
                    "assistant".into(),
                    content_text(message.get("content").unwrap_or(&Value::Null)),
                    Vec::new(),
                    tool_uses,
                    Vec::new(),
                ));
            }
            _ => {
                let content = message.get("content").unwrap_or(&Value::Null);
                turns.push((
                    "user".into(),
                    content_text(content),
                    images_of(content),
                    Vec::new(),
                    std::mem::take(&mut pending_results),
                ));
            }
        }
    }
    if !pending_results.is_empty() {
        turns.push((
            "user".into(),
            String::new(),
            Vec::new(),
            Vec::new(),
            pending_results,
        ));
    }
    // The gateway rejects a top-level `systemPrompt`
    // (400 REQUEST_BODY_INVALID): system text rides the
    // first user turn as instructions.
    if !system.is_empty() {
        let prefix = format!("<instructions>\n{system}\n</instructions>");
        if let Some(first) = turns.iter_mut().find(|turn| turn.0 == "user") {
            first.1 = if first.1.is_empty() {
                prefix
            } else {
                format!("{prefix}\n\n{}", first.1)
            };
        } else {
            turns.insert(
                0,
                ("user".into(), prefix, Vec::new(), Vec::new(), Vec::new()),
            );
        }
    }
    turns
}

fn append_text(target: &mut String, extra: &str) {
    if extra.is_empty() {
        return;
    }
    if !target.is_empty() {
        target.push_str("\n\n");
    }
    target.push_str(extra);
}

fn prepend_text(target: &mut String, extra: &str) {
    if extra.is_empty() {
        return;
    }
    *target = if target.is_empty() {
        extra.to_string()
    } else {
        format!("{extra}\n\n{target}")
    };
}

fn result_text(result: &Value) -> String {
    let content =
        result
            .get("content")
            .and_then(Value::as_array)
            .map_or_else(String::new, |parts| {
                parts
                    .iter()
                    .filter_map(|part| part.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            });
    if text(result, "status") == "error" {
        format!("[Tool result (error): {content}]")
    } else {
        format!("[Tool result: {content}]")
    }
}

/// Strict Kiro conversation: alternating merged turns,
/// current user last, tool use/result one-to-one pairs
/// with specs present; anything unpaired or unspecced
/// flattens to text instead of 400ing the request.
fn merge_turns(turns: Vec<Turn>) -> Vec<Turn> {
    let mut merged: Vec<Turn> = Vec::new();
    for turn in turns {
        if let Some(prev) = merged
            .last_mut()
            .filter(|prev: &&mut Turn| prev.0 == turn.0)
        {
            append_text(&mut prev.1, &turn.1);
            prev.2.extend(turn.2);
            prev.3.extend(turn.3);
            prev.4.extend(turn.4);
        } else {
            merged.push(turn);
        }
    }
    merged
}

fn canonicalize(turns: Vec<Turn>, specs: &[Value], parsed: &Value) -> Vec<Turn> {
    let (_, reverse) = schema::tool_specs(parsed);
    let forward = schema::forward_name_map(specs, &reverse);
    let spec_names: BTreeSet<String> = specs
        .iter()
        .filter_map(|spec| spec.pointer("/toolSpecification/name")?.as_str())
        .map(str::to_string)
        .collect();
    let mut merged = merge_turns(turns);
    if merged.first().is_none_or(|turn| turn.0 != "user") {
        merged.insert(
            0,
            (
                "user".into(),
                "continue".into(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            ),
        );
    }
    if merged.last().is_none_or(|turn| turn.0 != "user") {
        merged.push((
            "user".into(),
            "continue".into(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ));
    }
    // Leading user results are always orphans.
    if let Some(first) = merged.first_mut() {
        for result in std::mem::take(&mut first.4) {
            prepend_text(&mut first.1, &result_text(&result));
        }
    }
    let mut used_ids: BTreeSet<String> = BTreeSet::new();
    let mut index = 1;
    while index + 1 < merged.len() {
        // Assistant at `index`, answering user at +1.
        let calls = std::mem::take(&mut merged[index].3);
        let results = std::mem::take(&mut merged[index + 1].4);
        let mut pool: Vec<Option<Value>> = results.into_iter().map(Some).collect();
        let mut kept_calls = Vec::new();
        let mut kept_results = Vec::new();
        for (call_index, call) in calls.iter().enumerate() {
            let raw_name = text(call, "name");
            let safe_name = forward.get(&raw_name).cloned().unwrap_or_default();
            let input_ok = call.get("input").is_some_and(Value::is_object);
            let slot = pool.iter().position(|result| {
                result
                    .as_ref()
                    .is_some_and(|r| text(r, "toolUseId") == text(call, "toolUseId"))
            });
            if spec_names.contains(&safe_name)
                && input_ok
                && let Some(slot) = slot
            {
                let id = schema::reserve_id(
                    &text(call, "toolUseId"),
                    index,
                    call_index,
                    &safe_name,
                    &mut used_ids,
                );
                kept_calls.push(json!({
                    "toolUseId": id,
                    "name": safe_name,
                    "input": call["input"].clone(),
                }));
                let mut result = pool[slot].take().expect("present");
                result["toolUseId"] = json!(id);
                kept_results.push(result);
            } else {
                append_text(
                    &mut merged[index].1,
                    &format!(
                        "[Tool call: {}({})]",
                        if raw_name.is_empty() {
                            "unknown"
                        } else {
                            &raw_name
                        },
                        call.get("input")
                            .map_or_else(|| "{}".into(), Value::to_string)
                    ),
                );
                if let Some(result) = slot.and_then(|slot| pool[slot].take()) {
                    prepend_text(&mut merged[index + 1].1, &result_text(&result));
                }
            }
        }
        for orphan in pool.into_iter().flatten() {
            prepend_text(&mut merged[index + 1].1, &result_text(&orphan));
        }
        merged[index].3 = kept_calls;
        merged[index + 1].4 = kept_results;
        index += 2;
    }
    fill_placeholders(&mut merged);
    merged
}

fn fill_placeholders(merged: &mut [Turn]) {
    for turn in merged {
        if turn.1.trim().is_empty() {
            turn.1 = if turn.0 != "user" {
                "...".into()
            } else if turn.4.is_empty() {
                "continue".into()
            } else {
                "Tool results provided.".into()
            };
        }
    }
}

/// Build the `generateAssistantResponse` body: system
/// inside the first user turn (never top-level
/// `systemPrompt`), canonical alternating history,
/// sanitized tool specs on the current message only.
#[must_use]
pub fn build_request(parsed: &Value, model_id: &str, profile_arn: &str) -> Value {
    let upstream_model = strip_variant(model_id)
        .strip_prefix("kr/")
        .unwrap_or_else(|| strip_variant(model_id));
    let (tools, _) = schema::tool_specs(parsed);
    let turns = canonicalize(collect_turns(parsed), &tools, parsed);
    let user_message = |turn: &Turn, with_tools: bool| {
        let mut context = json!({});
        if with_tools && !tools.is_empty() {
            context["tools"] = json!(tools);
        }
        if !turn.4.is_empty() {
            context["toolResults"] = json!(turn.4);
        }
        let mut message = json!({
            "content": turn.1,
            "modelId": upstream_model,
            "origin": "AI_EDITOR",
        });
        if !context.as_object().is_none_or(serde_json::Map::is_empty) {
            message["userInputMessageContext"] = context;
        }
        if !turn.2.is_empty() {
            message["images"] = json!(turn.2);
        }
        json!({ "userInputMessage": message })
    };
    let (current, history_turns) = turns.split_last().expect("turns non-empty");
    let history: Vec<Value> = history_turns
        .iter()
        .map(|turn| {
            if turn.0 == "assistant" {
                let mut message = json!({ "content": turn.1 });
                if !turn.3.is_empty() {
                    message["toolUses"] = json!(turn.3);
                }
                json!({ "assistantResponseMessage": message })
            } else {
                user_message(turn, false)
            }
        })
        .collect();
    let stamp = now_ms().unsigned_abs();
    let conversation_id = format!(
        "{:08x}-{:04x}-4{:03x}-a{:03x}-{:012x}",
        stamp & 0xffff_ffff,
        (stamp >> 32) & 0xffff,
        (stamp >> 48) & 0xfff,
        stamp & 0xfff,
        stamp.wrapping_mul(0x9e37_79b9_7f4a_7c15) & 0xffff_ffff_ffff
    );
    let max_tokens = parsed
        .get("max_tokens")
        .or_else(|| parsed.get("max_completion_tokens"))
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .map_or(32_000, |value| value.min(32_000));
    let mut inference = json!({ "maxTokens": max_tokens });
    if let Some(temperature) = parsed.get("temperature").and_then(Value::as_f64) {
        inference["temperature"] = json!(temperature);
    }
    if let Some(top_p) = parsed.get("top_p").and_then(Value::as_f64) {
        inference["topP"] = json!(top_p);
    }
    let mut body = json!({
        "conversationState": {
            "chatTriggerType": "MANUAL",
            "conversationId": conversation_id,
            "currentMessage": user_message(current, true),
            "history": history,
        },
        "inferenceConfig": inference,
    });
    if !profile_arn.is_empty() {
        body["profileArn"] = json!(profile_arn);
    }
    // Effort: Kiro/Claude takes model fields alongside
    // inferenceConfig; preserve the level verbatim
    // (`max` stays `max`) plus the budget ladder.
    // Upstream acceptance is not device-proven yet.
    let effort = crate::forward::log_detail::effort_level_serde(parsed);
    if matches!(effort.as_str(), "none" | "off" | "disabled") {
        body["additionalModelRequestFields"] = json!({"thinking": {"type": "disabled"}});
    } else if let Some(budget) = crate::forward::log_detail::effort_budget(&effort) {
        body["additionalModelRequestFields"] = json!({
            "thinking": {"type": "enabled", "budget_tokens": budget},
            "output_config": {"effort": effort},
        });
    }
    body
}

struct Decoded {
    content: String,
    reasoning: String,
    tool_calls: Vec<Value>,
    credits: f64,
    context_pct: f64,
}

/// Fold eventstream events into one completion.
///
/// # Errors
/// Named upstream error / empty response.
pub fn decode_events(bytes: &[u8]) -> Result<(String, String, Vec<Value>, f64, f64), String> {
    let events = eventstream::decode(bytes)?;
    let mut decoded = Decoded {
        content: String::new(),
        reasoning: String::new(),
        tool_calls: Vec::new(),
        credits: 0.0,
        context_pct: 0.0,
    };
    // toolUseId -> (name, input chunks)
    let mut pending_tools: BTreeMap<String, (String, String)> = BTreeMap::new();
    let mut tool_order: Vec<String> = Vec::new();
    for event in events {
        let payload: Value = serde_json::from_slice(&event.payload).unwrap_or(Value::Null);
        if event.message_type == "error" || event.message_type == "exception" {
            let message = text(&payload, "message");
            return Err(format!(
                "kiro upstream error: {}",
                if message.is_empty() {
                    event.kind.clone()
                } else {
                    message
                }
            ));
        }
        match event.kind.as_str() {
            "assistantResponseEvent" => {
                decoded.content.push_str(&text(&payload, "content"));
            }
            "reasoningContentEvent" => {
                let chunk = text(&payload, "text");
                if chunk.is_empty() {
                    decoded.reasoning.push_str(&text(&payload, "content"));
                } else {
                    decoded.reasoning.push_str(&chunk);
                }
            }
            "toolUseEvent" => {
                let id = text(&payload, "toolUseId");
                let entry = pending_tools.entry(id.clone()).or_insert_with(|| {
                    tool_order.push(id.clone());
                    (String::new(), String::new())
                });
                let name = text(&payload, "name");
                if !name.is_empty() {
                    entry.0 = name;
                }
                match payload.get("input") {
                    Some(Value::String(chunk)) => entry.1.push_str(chunk),
                    Some(other) if !other.is_null() => {
                        entry.1 = other.to_string();
                    }
                    _ => {}
                }
            }
            "meteringEvent" => {
                decoded.credits = payload
                    .get("usage")
                    .and_then(Value::as_f64)
                    .unwrap_or(decoded.credits);
            }
            "contextUsageEvent" => {
                decoded.context_pct = payload
                    .get("contextUsagePercentage")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
            }
            _ => {}
        }
    }
    for id in tool_order {
        if let Some((name, input)) = pending_tools.remove(&id) {
            decoded.tool_calls.push(json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": if input.is_empty() { "{}".to_string() } else { input }
                }
            }));
        }
    }
    if decoded.content.is_empty() && decoded.tool_calls.is_empty() {
        return Err("kiro returned an empty response (metadata only)".into());
    }
    Ok((
        decoded.content,
        decoded.reasoning,
        decoded.tool_calls,
        decoded.credits,
        decoded.context_pct,
    ))
}

/// Honest Kiro usage: upstream sends credits +
/// context-usage percentage, no token counts. Prompt
/// derives from percentage x known context window
/// (0 when window unknown, never invented);
/// completion is a chars/4 estimate, labelled.
#[cfg(test)]
fn kiro_usage(context_window: i64, context_pct: f64, credits: f64, output: &str) -> Value {
    kiro_usage_chars(context_window, context_pct, credits, output.chars().count())
}

fn kiro_usage_chars(
    context_window: i64,
    context_pct: f64,
    credits: f64,
    output_chars: usize,
) -> Value {
    // Basis-point integer math, no float casts.
    let bps = if context_pct > 0.0 {
        format!("{:.0}", context_pct.min(100.0) * 100.0)
            .parse()
            .unwrap_or(0)
    } else {
        0
    };
    let prompt = if context_window > 0 {
        context_window.saturating_mul(bps) / 10_000
    } else {
        0
    };
    let completion = i64::try_from(output_chars.div_ceil(4)).unwrap_or(0);
    json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": prompt + completion,
        "kiro_credits": credits,
        "kiro_context_usage_percentage": context_pct,
        "kiro_usage_estimated": true
    })
}

/// Output chars counted identically buffered + stream:
/// reasoning + content + tool-call arguments.
fn kiro_output_chars(reasoning: &str, content: &str, tool_calls: &[Value]) -> usize {
    reasoning.chars().count()
        + content.chars().count()
        + tool_calls
            .iter()
            .map(|call| {
                call["function"]["arguments"]
                    .as_str()
                    .map_or(0, |args| args.chars().count())
            })
            .sum::<usize>()
}

fn completion_json(
    model_id: &str,
    content: &str,
    reasoning: &str,
    tool_calls: &[Value],
    usage: &Value,
) -> Value {
    let mut message = json!({ "role": "assistant", "content": content });
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !tool_calls.is_empty() {
        message["tool_calls"] = json!(tool_calls);
    }
    json!({
        "id": format!("chatcmpl-kiro-{}", now_ms()),
        "object": "chat.completion",
        "created": now_ms() / 1000,
        "model": model_id,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": if tool_calls.is_empty() { "stop" } else { "tool_calls" }
        }],
        "usage": usage
    })
}

fn completion_sse(
    model_id: &str,
    content: &str,
    reasoning: &str,
    tool_calls: &[Value],
    usage: &Value,
) -> Vec<u8> {
    let id = format!("chatcmpl-kiro-{}", now_ms());
    let created = now_ms() / 1000;
    let mut out = String::new();
    let mut frame = |delta: Value, finish: Value| {
        let chunk = json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": model_id,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }]
        });
        let _ = write!(out, "data: {chunk}\n\n");
    };
    frame(json!({ "role": "assistant" }), Value::Null);
    if !reasoning.is_empty() {
        frame(json!({ "reasoning_content": reasoning }), Value::Null);
    }
    if !content.is_empty() {
        frame(json!({ "content": content }), Value::Null);
    }
    for (index, call) in tool_calls.iter().enumerate() {
        let mut delta_call = call.clone();
        delta_call["index"] = json!(index);
        frame(json!({ "tool_calls": [delta_call] }), Value::Null);
    }
    frame(
        json!({}),
        json!(if tool_calls.is_empty() {
            "stop"
        } else {
            "tool_calls"
        }),
    );
    let usage = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model_id,
        "choices": [],
        "usage": usage
    });
    let _ = write!(out, "data: {usage}\n\n");
    out.push_str("data: [DONE]\n\n");
    out.into_bytes()
}

fn reply(
    model: &ModelDef,
    stream: bool,
    content: &str,
    reasoning: &str,
    tool_calls: &[Value],
    metering: (f64, f64),
    connection_id: &str,
) -> UpstreamReply {
    let usage = kiro_usage_chars(
        model.context_window,
        metering.1,
        metering.0,
        kiro_output_chars(reasoning, content, tool_calls),
    );
    let (body, content_type) = if stream {
        (
            completion_sse(&model.id, content, reasoning, tool_calls, &usage),
            "text/event-stream",
        )
    } else {
        (
            completion_json(&model.id, content, reasoning, tool_calls, &usage)
                .to_string()
                .into_bytes(),
            "application/json",
        )
    };
    UpstreamReply {
        status: 200,
        content_type: Some(content_type.into()),
        headers: BTreeMap::new(),
        body,
        model_id: model.id.clone(),
        source: "kiro".into(),
        connection_id: connection_id.to_string(),
        responses_wire: false,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
        warp: crate::WarpMark::new(false, false),
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: std::collections::BTreeMap::new(),
        provider_response_payload: String::new(),
    }
}

/// Verbatim terminal 429 for a Warp-lane inference:
/// Kiro 429 is account quota, not egress IP — no
/// burn, no reactive rotation, no endpoint/connect
/// retry, and `warp_429_terminal` stops the outer
/// attempt driver redialing. Body + Retry-After kept.
fn terminal_429(
    model: &ModelDef,
    body: Vec<u8>,
    retry_after: Option<u64>,
    connection_id: &str,
    warp: bool,
) -> UpstreamReply {
    let mut headers = BTreeMap::new();
    if let Some(secs) = retry_after {
        headers.insert("retry-after".to_string(), secs.to_string());
    }
    UpstreamReply {
        status: 429,
        content_type: Some("application/json".into()),
        headers,
        body,
        model_id: model.id.clone(),
        source: "kiro".into(),
        connection_id: connection_id.to_string(),
        responses_wire: false,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
        // Only a Warp-lane 429 is terminal for the outer
        // driver; direct 429 must still combo-failover
        // after the account walk exhausts.
        warp: crate::WarpMark::new(warp, false),
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: std::collections::BTreeMap::new(),
        provider_response_payload: String::new(),
    }
}

async fn prepare_account(
    state: &AppState,
    model: &ModelDef,
    connection_id: &str,
) -> Result<crate::providers::oauth::OAuthCredentials, Box<ForwardError>> {
    let creds = load_credentials_for(state, Some(connection_id))
        .map_err(|message| forward_error_for(model, 401, message))?;
    ensure_fresh(state, creds, false)
        .await
        .map_err(|message| forward_error_for(model, 401, message))
}

/// Endpoint candidates under the fallback policy: all
/// surfaces in order, or only the first under
/// disable-fallback (one endpoint, no refresh redial;
/// pre-dial refresh-if-due still runs).
fn endpoint_kinds(disable_fallback: bool) -> &'static [&'static str] {
    if disable_fallback {
        &["q"]
    } else {
        &["q", "codewhisperer", "runtime"]
    }
}

/// Chat via Kiro: refresh-if-due, endpoint failover
/// (runtime -> codewhisperer -> q on network/5xx), one
/// forced-refresh retry on 401.
///
/// # Errors
/// Forward error with model identity for failover layers.
pub async fn send_chat(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
    disable_fallback: bool,
    capture: &ProviderCapture,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let mut ids = credential_ids_for_model(state, &model.id);
    crate::forward::send::provider_strategy_rotate(state, &["kiro"], &mut ids, disable_fallback);
    // Intra-provider account walk always runs;
    // disable-fallback is cross-provider/model only.
    let ids = state.walk_ids(ids);
    let ids: &[String] = &ids;
    if ids.is_empty() {
        return Err(forward_error_for(
            model,
            401,
            "no active Kiro connection; connect first".into(),
        ));
    }
    let mut legs: Vec<crate::ActivityLeg> = Vec::new();
    for (index, id) in ids.iter().enumerate() {
        let mut result = send_chat_account(
            state,
            model,
            parsed,
            warp_port,
            disable_fallback,
            id,
            capture,
        )
        .await;
        // Warp tunnel failure: short-circuit the account
        // walk on the first one (shared dead egress);
        // hop layer rotates. Prior legs ride along.
        let tunnel = matches!(&result, Err(error)
            if crate::forward::send::warp_tunnel_failure(warp_port.is_some(), &error.message));
        let failover = !tunnel
            && match &result {
                Ok(reply) => crate::failover::connection_retryable(
                    reply.status,
                    &reply.body,
                    reply.content_type.as_deref(),
                ),
                Err(error) => {
                    matches!(error.status, 401 | 402 | 403 | 404 | 408 | 429) || error.status >= 500
                }
            };
        if failover {
            let (status, msg) = match &result {
                Ok(reply) => (
                    reply.status,
                    String::from_utf8_lossy(&reply.body).into_owned(),
                ),
                Err(e) => (u16::try_from(e.status).unwrap_or(502), e.message.clone()),
            };
            if crate::failover::banned_signal(&msg) {
                state.mark_banned(id, &msg);
            } else {
                state.park_connection(id, status, None, false);
            }
        } else {
            state.clear_banned(id);
        }
        if failover && index + 1 < ids.len() {
            match &result {
                Ok(reply) => {
                    legs.extend(reply.extra_activity.iter().cloned());
                    legs.push(crate::forward::send::failed_reply_leg(
                        reply,
                        warp_port.is_some(),
                    ));
                }
                Err(error) => {
                    legs.extend(error.extra_activity.iter().cloned());
                    legs.push(crate::forward::send::failed_error_leg(
                        &model.id,
                        "kiro",
                        error,
                        warp_port.is_some(),
                    ));
                }
            }
            continue;
        }
        match &mut result {
            Ok(reply) => {
                let mut all = legs;
                all.append(&mut reply.extra_activity);
                reply.extra_activity = all;
            }
            Err(error) => {
                let mut all = legs;
                all.extend(std::mem::take(&mut error.extra_activity).into_vec());
                error.extra_activity = all.into_boxed_slice();
            }
        }
        return result;
    }
    unreachable!("at least one candidate returns in the walk")
}

type DecodedReply = (String, String, Vec<Value>, f64, f64);

fn decode_reply(
    model: &ModelDef,
    parsed: &Value,
    bytes: &[u8],
) -> Result<DecodedReply, Box<ForwardError>> {
    let (content, reasoning, mut tool_calls, credits, context_pct) =
        decode_events(bytes).map_err(|message| forward_error_for(model, 502, message))?;
    let (_, reverse) = schema::tool_specs(parsed);
    for call in &mut tool_calls {
        if let Some(raw) = call
            .pointer("/function/name")
            .and_then(Value::as_str)
            .and_then(|safe| reverse.get(safe))
        {
            call["function"]["name"] = json!(raw);
        }
    }
    Ok((content, reasoning, tool_calls, credits, context_pct))
}

/// Parsed credential data + wire body + auth shape
/// for one account attempt.
fn account_body(
    parsed: &Value,
    model: &ModelDef,
    creds: &crate::providers::oauth::OAuthCredentials,
) -> (KiroData, Value, bool) {
    let data = KiroData::parse(&creds.data);
    let api_key = data.auth_method == "api-key";
    let profile = if api_key {
        ""
    } else {
        data.profile_arn.as_str()
    };
    let body = build_request(parsed, &model.id, profile);
    (data, body, api_key)
}

async fn send_chat_account(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
    disable_fallback: bool,
    connection_id: &str,
    capture: &ProviderCapture,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let stream = parsed
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut creds = prepare_account(state, model, connection_id).await?;
    let mut refreshed = false;
    loop {
        let (data, body, api_key) = account_body(parsed, model, &creds);
        let mut last_error = String::new();
        let mut unauthorized = false;
        for kind in endpoint_kinds(disable_fallback) {
            let target = url(kind, data.region(), "/generateAssistantResponse");
            let headers = inference_headers(&creds.access, api_key);
            capture_provider_request_pairs_url(
                capture,
                &target,
                body.to_string().as_bytes(),
                &headers,
            );
            // Inference POST only through Warp;
            // ensure_fresh above stayed direct.
            match call_with_port(
                "POST",
                &target,
                &headers,
                Some(body.to_string().into_bytes()),
                warp_port,
                disable_fallback,
            )
            .await
            {
                Ok((status, bytes, _)) if status < 400 => {
                    capture_provider_response(capture, &bytes);
                    let (content, reasoning, tool_calls, credits, context_pct) =
                        decode_reply(model, parsed, &bytes)?;
                    return Ok(reply(
                        model,
                        stream,
                        &content,
                        &reasoning,
                        &tool_calls,
                        (credits, context_pct),
                        &creds.id,
                    ));
                }
                Ok((401 | 403, bytes, _)) => {
                    // Auth/profile rejection: next endpoint
                    // before spending a token refresh.
                    unauthorized = true;
                    let detail: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                    last_error = format!("kiro {kind} failed (401): {}", text(&detail, "message"));
                }
                Ok((429, bytes, retry_after)) => {
                    return Ok(terminal_429(
                        model,
                        bytes,
                        retry_after,
                        &creds.id,
                        warp_port.is_some(),
                    ));
                }
                Ok((status, bytes, _)) => {
                    let detail: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                    let message = text(&detail, "message");
                    last_error = kiro_leg_error(kind, status, &message);
                    if status < 500 && status != 429 && status != 400 && status != 404 {
                        return Err(forward_error_for(model, i64::from(status), last_error));
                    }
                    // 400/404: surfaces accept different
                    // payloads — next endpoint, not failure.
                }
                // First Warp tunnel failure ends the
                // endpoint walk (shared dead egress).
                Err(error)
                    if crate::forward::send::warp_tunnel_failure(warp_port.is_some(), &error) =>
                {
                    return Err(forward_error_for(model, 502, error));
                }
                Err(error) => last_error = error,
            }
        }
        if !disable_fallback && unauthorized && !refreshed && !api_key {
            refreshed = true;
            creds = ensure_fresh(state, creds, true)
                .await
                .map_err(|message| forward_error_for(model, 401, message))?;
            continue;
        }
        if unauthorized {
            return Err(forward_error_for(
                model,
                401,
                "kiro credential rejected; reconnect Kiro".into(),
            ));
        }
        return Err(forward_error_for(model, 502, last_error));
    }
}

/// Incremental eventstream -> chat SSE transform:
/// content/reasoning/tool-input deltas emit as events
/// arrive; finish emits finish + usage + `[DONE]`.
/// Metadata-only / error events become an error
/// frame (peek fails over pre-commit when first).
pub(crate) struct KiroStreamTransform {
    model_id: String,
    id: String,
    created: i64,
    buffer: Vec<u8>,
    // flags: role_sent | saw_content | saw_tool | errored
    flags: u8,
    credits: f64,
    context_pct: f64,
    context_window: i64,
    output_chars: usize,
    tool_index: BTreeMap<String, usize>,
    name_map: BTreeMap<String, String>,
}

impl KiroStreamTransform {
    pub(crate) fn new(model_id: &str) -> Self {
        Self {
            model_id: model_id.to_string(),
            id: format!("chatcmpl-kiro-{}", now_ms()),
            created: now_ms() / 1000,
            buffer: Vec::new(),
            flags: 0,
            credits: 0.0,
            context_pct: 0.0,
            context_window: 0,
            output_chars: 0,
            tool_index: BTreeMap::new(),
            name_map: BTreeMap::new(),
        }
    }

    pub(crate) fn with_context_window(mut self, context_window: i64) -> Self {
        self.context_window = context_window;
        self
    }

    pub(crate) fn with_name_map(mut self, name_map: BTreeMap<String, String>) -> Self {
        self.name_map = name_map;
        self
    }

    fn frame(&mut self, out: &mut String, delta: &Value, finish: &Value) {
        if self.flags & 1 == 0 {
            self.flags |= 1;
            let role = json!({
                "id": self.id, "object": "chat.completion.chunk",
                "created": self.created, "model": self.model_id,
                "choices": [{ "index": 0, "delta": { "role": "assistant" }, "finish_reason": null }]
            });
            let _ = write!(out, "data: {role}\n\n");
        }
        let chunk = json!({
            "id": self.id, "object": "chat.completion.chunk",
            "created": self.created, "model": self.model_id,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }]
        });
        let _ = write!(out, "data: {chunk}\n\n");
    }

    fn error_frame(&mut self, out: &mut String, message: &str) {
        self.flags |= 8;
        let chunk = json!({ "error": { "message": message, "type": "api_error" } });
        let _ = write!(out, "data: {chunk}\n\n");
    }

    fn event(&mut self, event: &eventstream::Event, out: &mut String) {
        let payload: Value = serde_json::from_slice(&event.payload).unwrap_or(Value::Null);
        if event.message_type == "error" || event.message_type == "exception" {
            let message = text(&payload, "message");
            self.error_frame(
                out,
                &format!(
                    "kiro upstream error: {}",
                    if message.is_empty() {
                        event.kind.clone()
                    } else {
                        message
                    }
                ),
            );
            return;
        }
        match event.kind.as_str() {
            "assistantResponseEvent" => {
                let content = text(&payload, "content");
                self.output_chars += content.chars().count();
                if !content.is_empty() {
                    self.flags |= 2;
                    self.frame(out, &json!({ "content": content }), &Value::Null);
                }
            }
            "reasoningContentEvent" => {
                let mut chunk = text(&payload, "text");
                if chunk.is_empty() {
                    chunk = text(&payload, "content");
                }
                self.output_chars += chunk.chars().count();
                if !chunk.is_empty() {
                    self.frame(out, &json!({ "reasoning_content": chunk }), &Value::Null);
                }
            }
            "toolUseEvent" => {
                self.flags |= 4;
                let id = text(&payload, "toolUseId");
                let next = self.tool_index.len();
                let index = *self.tool_index.entry(id.clone()).or_insert(next);
                let name = self
                    .name_map
                    .get(&text(&payload, "name"))
                    .cloned()
                    .unwrap_or_else(|| text(&payload, "name"));
                let input = match payload.get("input") {
                    Some(Value::String(chunk)) => chunk.clone(),
                    Some(other) if !other.is_null() => other.to_string(),
                    _ => String::new(),
                };
                self.output_chars += input.chars().count();
                let mut call = json!({
                    "index": index,
                    "function": { "arguments": input }
                });
                if index == next {
                    call["id"] = json!(id);
                    call["type"] = json!("function");
                    call["function"]["name"] = json!(name);
                } else if !name.is_empty() {
                    call["function"]["name"] = json!(name);
                }
                self.frame(out, &json!({ "tool_calls": [call] }), &Value::Null);
            }
            "meteringEvent" => {
                self.credits = payload
                    .get("usage")
                    .and_then(Value::as_f64)
                    .unwrap_or(self.credits);
            }
            "contextUsageEvent" => {
                self.context_pct = payload
                    .get("contextUsagePercentage")
                    .and_then(Value::as_f64)
                    .unwrap_or(self.context_pct);
            }
            _ => {}
        }
    }
}

impl crate::forward::stream::ByteTransform for KiroStreamTransform {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.buffer.extend_from_slice(bytes);
        let (events, consumed) = eventstream::decode_partial(&self.buffer)?;
        self.buffer.drain(..consumed);
        let mut out = String::new();
        for event in &events {
            self.event(event, &mut out);
        }
        Ok(out.into_bytes())
    }

    fn finish(&mut self) -> Result<Vec<u8>, String> {
        let mut out = String::new();
        if !self.buffer.is_empty() {
            // Trailing partial frame: corrupt/truncated.
            let rest = std::mem::take(&mut self.buffer);
            match eventstream::decode(&rest) {
                Ok(events) => {
                    for event in &events {
                        self.event(event, &mut out);
                    }
                }
                Err(message) => self.error_frame(&mut out, &message),
            }
        }
        if self.flags & 8 != 0 {
            out.push_str("data: [DONE]\n\n");
            return Ok(out.into_bytes());
        }
        if self.flags & 6 == 0 {
            self.error_frame(&mut out, "kiro returned an empty response (metadata only)");
            out.push_str("data: [DONE]\n\n");
            return Ok(out.into_bytes());
        }
        let finish = if self.flags & 4 != 0 {
            "tool_calls"
        } else {
            "stop"
        };
        self.frame(&mut out, &json!({}), &json!(finish));
        let usage = json!({
            "id": self.id, "object": "chat.completion.chunk",
            "created": self.created, "model": self.model_id,
            "choices": [],
            "usage": kiro_usage_chars(
                self.context_window,
                self.context_pct,
                self.credits,
                self.output_chars,
            )
        });
        let _ = write!(out, "data: {usage}\n\n");
        out.push_str("data: [DONE]\n\n");
        Ok(out.into_bytes())
    }
}

fn inference_headers(access: &str, api_key: bool) -> Vec<(String, String)> {
    let mut headers = identity_headers(access, "codewhispererstreaming");
    headers.push(("authorization".into(), format!("Bearer {access}")));
    headers.push(("content-type".into(), "application/json".into()));
    headers.push(("accept".into(), "application/vnd.amazon.eventstream".into()));
    if api_key {
        headers.push(("tokentype".into(), "API_KEY".into()));
    }
    headers
}

/// Live chat via Kiro: same auth/endpoint failover as
/// [`send_chat`], eventstream normalized incrementally
/// and peeked pre-commit. Error statuses drain bounded.
///
/// # Errors
/// Forward error with model identity.
pub async fn send_chat_live(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
    disable_fallback: bool,
    capture: &ProviderCapture,
) -> Result<crate::forward::stream::SendOutcome, Box<ForwardError>> {
    let mut ids = credential_ids_for_model(state, &model.id);
    crate::forward::send::provider_strategy_rotate(state, &["kiro"], &mut ids, disable_fallback);
    // Intra-provider account walk always runs;
    // disable-fallback is cross-provider/model only.
    let ids = state.walk_ids(ids);
    let ids: &[String] = &ids;
    if ids.is_empty() {
        return Err(forward_error_for(
            model,
            401,
            "no active Kiro connection; connect first".into(),
        ));
    }
    let mut legs: Vec<crate::ActivityLeg> = Vec::new();
    for (index, id) in ids.iter().enumerate() {
        let mut result = send_chat_live_account(
            state,
            model,
            parsed,
            warp_port,
            disable_fallback,
            id,
            capture,
        )
        .await;
        let tunnel = matches!(&result, Err(error)
            if crate::forward::send::warp_tunnel_failure(warp_port.is_some(), &error.message));
        let failover = !tunnel
            && match &result {
                Ok(crate::forward::stream::SendOutcome::Buffered(reply)) => {
                    crate::failover::connection_retryable(
                        reply.status,
                        &reply.body,
                        reply.content_type.as_deref(),
                    )
                }
                Ok(crate::forward::stream::SendOutcome::Live(_)) => false,
                Err(error) => {
                    matches!(error.status, 401 | 402 | 403 | 404 | 408 | 429) || error.status >= 500
                }
            };
        if failover {
            let (status, msg) = match &result {
                Ok(crate::forward::stream::SendOutcome::Buffered(reply)) => (
                    reply.status,
                    String::from_utf8_lossy(&reply.body).into_owned(),
                ),
                Ok(crate::forward::stream::SendOutcome::Live(_)) => (200, String::new()),
                Err(e) => (u16::try_from(e.status).unwrap_or(502), e.message.clone()),
            };
            if crate::failover::banned_signal(&msg) {
                state.mark_banned(id, &msg);
            } else {
                state.park_connection(id, status, None, false);
            }
        } else {
            state.clear_banned(id);
        }
        if failover && index + 1 < ids.len() {
            match &result {
                Ok(crate::forward::stream::SendOutcome::Buffered(reply)) => {
                    legs.extend(reply.extra_activity.iter().cloned());
                    legs.push(crate::forward::send::failed_reply_leg(
                        reply,
                        warp_port.is_some(),
                    ));
                }
                Ok(crate::forward::stream::SendOutcome::Live(_)) => {}
                Err(error) => {
                    legs.extend(error.extra_activity.iter().cloned());
                    legs.push(crate::forward::send::failed_error_leg(
                        &model.id,
                        "kiro",
                        error,
                        warp_port.is_some(),
                    ));
                }
            }
            continue;
        }
        crate::forward::send::attach_failed_legs(&mut result, legs);
        return result;
    }
    unreachable!("at least one candidate returns in the walk")
}

fn kiro_leg_error(kind: &str, status: u16, message: &str) -> String {
    if message.is_empty() {
        format!("kiro {kind} failed ({status})")
    } else {
        format!("kiro {kind} failed ({status}): {message}")
    }
}

async fn send_chat_live_account(
    state: &AppState,
    model: &ModelDef,
    parsed: &Value,
    warp_port: Option<u16>,
    disable_fallback: bool,
    connection_id: &str,
    capture: &ProviderCapture,
) -> Result<crate::forward::stream::SendOutcome, Box<ForwardError>> {
    use crate::forward::stream::{SendOutcome, first_frame_deadline, transform_stream};
    let mut creds = prepare_account(state, model, connection_id).await?;
    let mut refreshed = false;
    loop {
        let (data, body, api_key) = account_body(parsed, model, &creds);
        let mut last_error = String::new();
        let mut unauthorized = false;
        for kind in endpoint_kinds(disable_fallback) {
            let target = url(kind, data.region(), "/generateAssistantResponse");
            let headers = inference_headers(&creds.access, api_key);
            capture_provider_request_pairs_url(
                capture,
                &target,
                body.to_string().as_bytes(),
                &headers,
            );
            let dial_started = tokio::time::Instant::now();
            match super::stream_call_with_port(
                &target,
                &headers,
                body.to_string().into_bytes(),
                warp_port,
                disable_fallback,
            )
            .await
            {
                Ok((status, raw, _)) if status < 400 => {
                    let (_, reverse) = schema::tool_specs(parsed);
                    let raw = crate::forward::stream::capture_stream(raw, capture.clone());
                    let transform = KiroStreamTransform::new(&model.id)
                        .with_name_map(reverse)
                        .with_context_window(model.context_window);
                    let normalized = transform_stream(raw, Box::new(transform));
                    let deadline = first_frame_deadline(dial_started, disable_fallback);
                    return crate::forward::stream::peek_live_outcome(
                        normalized,
                        status,
                        BTreeMap::new(),
                        &model.id,
                        "kiro",
                        &creds.id,
                        deadline,
                    )
                    .await
                    .map_err(|message| forward_error_for(model, 502, message));
                }
                Ok((401 | 403, raw, _)) => {
                    unauthorized = true;
                    let bytes = crate::forward::stream::drain_bounded(raw, 1 << 20).await;
                    let detail: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                    last_error = format!("kiro {kind} failed (401): {}", text(&detail, "message"));
                }
                Ok((429, raw, retry_after)) => {
                    let bytes = crate::forward::stream::drain_bounded(raw, 1 << 20).await;
                    return Ok(SendOutcome::Buffered(Box::new(terminal_429(
                        model,
                        bytes,
                        retry_after,
                        &creds.id,
                        warp_port.is_some(),
                    ))));
                }
                Ok((status, raw, _)) => {
                    let bytes = crate::forward::stream::drain_bounded(raw, 1 << 20).await;
                    let detail: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                    let message = text(&detail, "message");
                    last_error = kiro_leg_error(kind, status, &message);
                    if status < 500 && status != 429 && status != 400 && status != 404 {
                        return Err(forward_error_for(model, i64::from(status), last_error));
                    }
                    // 400/404: the legacy runtime surface
                    // rejects modern payloads the Q /
                    // CodeWhisperer surfaces accept (and
                    // vice versa) — fall through to the
                    // next endpoint instead of failing.
                }
                // First Warp tunnel failure ends the
                // endpoint walk (shared dead egress).
                Err(error)
                    if crate::forward::send::warp_tunnel_failure(warp_port.is_some(), &error) =>
                {
                    return Err(forward_error_for(model, 502, error));
                }
                Err(error) => last_error = error,
            }
        }
        if !disable_fallback && unauthorized && !refreshed && !api_key {
            refreshed = true;
            creds = ensure_fresh(state, creds, true)
                .await
                .map_err(|message| forward_error_for(model, 401, message))?;
            continue;
        }
        if unauthorized {
            return Err(forward_error_for(
                model,
                401,
                "kiro credential rejected; reconnect Kiro".into(),
            ));
        }
        return Err(forward_error_for(model, 502, last_error));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_max_preserved_in_model_fields() {
        let parsed = json!({"messages":[{"role":"user","content":"hi"}],
            "reasoning_effort":"max"});
        let body = build_request(&parsed, "kr/claude", "");
        assert_eq!(
            body["additionalModelRequestFields"]["output_config"]["effort"],
            "max"
        );
        assert_eq!(
            body["additionalModelRequestFields"]["thinking"]["budget_tokens"],
            65_536
        );
    }

    #[test]
    fn kiro_usage_from_context_pct() {
        let usage = kiro_usage(200_000, 25.0, 1.5, "hello world!");
        assert_eq!(usage["prompt_tokens"], 50_000);
        assert_eq!(usage["completion_tokens"], 3);
        assert_eq!(usage["total_tokens"], 50_003);
        assert_eq!(usage["kiro_credits"], 1.5);
        assert_eq!(usage["kiro_context_usage_percentage"], 25.0);
        // Unknown window: honest zero prompt, never invented.
        assert_eq!(kiro_usage(0, 25.0, 0.0, "")["prompt_tokens"], 0);
    }

    #[test]
    fn kiro_estimate_consistent_buffered_stream() {
        // reasoning 8 + content 4 + tool args 4 = 16 chars.
        let calls = vec![json!({"function": {"arguments": "abcd"}})];
        assert_eq!(kiro_output_chars("reason12", "body", &calls), 16);
        let buffered = kiro_usage_chars(0, 0.0, 0.0, kiro_output_chars("reason12", "body", &calls));
        assert_eq!(buffered["completion_tokens"], 4);
    }

    #[test]
    fn disable_fallback_first_endpoint_only() {
        assert_eq!(endpoint_kinds(true), ["q"]);
        assert_eq!(endpoint_kinds(false), ["q", "codewhisperer", "runtime"]);
    }

    #[test]
    fn warp_429_terminal_verbatim() {
        let model = ModelDef {
            id: "kr/auto".into(),
            source: "kiro".into(),
            ..ModelDef::default()
        };
        let reply = terminal_429(
            &model,
            br#"{"message":"quota"}"#.to_vec(),
            Some(42),
            "kiro-abc",
            true,
        );
        assert_eq!(reply.status, 429);
        assert!(reply.warp_429_terminal());
        assert_eq!(reply.body, br#"{"message":"quota"}"#);
        assert_eq!(reply.headers["retry-after"], "42");
    }

    #[test]
    fn request_translation() {
        let parsed = json!({
            "messages": [
                {"role": "system", "content": "Be terse"},
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "",
                 "tool_calls": [{"id": "t1", "type": "function",
                    "function": {"name": "read", "arguments": "{\"p\":1}"}}]},
                {"role": "tool", "tool_call_id": "t1", "content": "file body"},
                {"role": "user", "content": "summarize"}
            ],
            "tools": [{"type": "function", "function": {
                "name": "read", "description": "read file",
                "parameters": {"type": "object"}}}]
        });
        let body = build_request(&parsed, "kr/claude-sonnet-4.5-thinking", "arn:aws:x");
        // Gateway rejects top-level systemPrompt: system
        // rides the first user turn as instructions.
        assert!(body.get("systemPrompt").is_none());
        assert!(
            body["conversationState"]["history"][0]["userInputMessage"]["content"]
                .as_str()
                .unwrap()
                .contains("<instructions>\nBe terse\n</instructions>")
        );
        assert_eq!(body["profileArn"], "arn:aws:x");
        let state = &body["conversationState"];
        assert_eq!(
            state["currentMessage"]["userInputMessage"]["modelId"],
            "claude-sonnet-4.5"
        );
        assert_eq!(
            state["currentMessage"]["userInputMessage"]["content"],
            "summarize"
        );
        let history = state["history"].as_array().unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(
            history[1]["assistantResponseMessage"]["toolUses"][0]["name"],
            "read"
        );
        // Tool result attaches to the next user turn (current).
        assert_eq!(
            state["currentMessage"]["userInputMessage"]["userInputMessageContext"]["toolResults"]
                [0]["toolUseId"],
            "t1"
        );
    }

    #[test]
    fn canonical_flattens_orphans_and_tool_history_without_specs() {
        // Consecutive users merge, orphan result and
        // unspecced tool history flatten to text, turns
        // alternate user-first.
        let parsed = json!({
            "messages": [
                {"role": "user", "content": "one"},
                {"role": "user", "content": "two"},
                {"role": "assistant", "content": "",
                 "tool_calls": [{"id": "x1", "type": "function",
                    "function": {"name": "gone", "arguments": "{}"}}]},
                {"role": "tool", "tool_call_id": "x1", "content": "out"},
                {"role": "tool", "tool_call_id": "orphan", "content": "lost"},
                {"role": "user", "content": "next"}
            ]
        });
        let body = build_request(&parsed, "kr/auto", "");
        let state = &body["conversationState"];
        let history = state["history"].as_array().unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0]["userInputMessage"]["content"], "one\n\ntwo");
        let assistant = history[1]["assistantResponseMessage"]["content"]
            .as_str()
            .unwrap();
        assert!(assistant.contains("[Tool call: gone({})]"), "{assistant}");
        assert!(
            history[1]["assistantResponseMessage"]
                .get("toolUses")
                .is_none()
        );
        let current = state["currentMessage"]["userInputMessage"]["content"]
            .as_str()
            .unwrap();
        assert!(current.contains("[Tool result: out]"), "{current}");
        assert!(current.contains("[Tool result: lost]"), "{current}");
        assert!(current.ends_with("next"), "{current}");
        assert!(
            state["currentMessage"]["userInputMessage"]
                .get("userInputMessageContext")
                .is_none()
        );
        assert_eq!(body["inferenceConfig"]["maxTokens"], 32_000);
    }

    #[test]
    fn eventstream_to_completion() {
        let mut bytes = eventstream::encode("reasoningContentEvent", br#"{"text":"thinking"}"#);
        bytes.extend(eventstream::encode(
            "assistantResponseEvent",
            br#"{"content":"Hel"}"#,
        ));
        bytes.extend(eventstream::encode(
            "assistantResponseEvent",
            br#"{"content":"lo"}"#,
        ));
        bytes.extend(eventstream::encode(
            "toolUseEvent",
            br#"{"toolUseId":"t1","name":"read","input":"{\"p\":"}"#,
        ));
        bytes.extend(eventstream::encode(
            "toolUseEvent",
            br#"{"toolUseId":"t1","input":"1}"}"#,
        ));
        bytes.extend(eventstream::encode("meteringEvent", br#"{"usage":1.3}"#));
        let (content, reasoning, tools, credits, _pct) = decode_events(&bytes).expect("decode");
        assert_eq!(content, "Hello");
        assert_eq!(reasoning, "thinking");
        assert_eq!(tools[0]["function"]["arguments"], "{\"p\":1}");
        assert!((credits - 1.3).abs() < f64::EPSILON);
        // Metadata-only = named empty error.
        let empty = eventstream::encode("metadataEvent", b"{}");
        assert!(decode_events(&empty).unwrap_err().contains("empty"));
    }
}
