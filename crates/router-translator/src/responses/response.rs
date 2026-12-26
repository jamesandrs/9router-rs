//! Responses -> chat decode (`ResponsesToChatJson`,
//! `ToChatResponse`, `ExtractReasoningText`).

use router_core::convert::float64_from_i64;

use super::request::text_of;
use super::usage::usage_total;
use super::value::{
    as_str, coalesce, get, go_int64, is_arr, is_num, is_obj, items, js_trim, mem, now_milli, obj,
    random_id, str_or, str_val, with,
};
use crate::json::value::Value;

/// Decode a Responses response body into a chat completion.
#[must_use]
pub fn to_chat_json(resp: &Value, model_id: &str) -> Value {
    let output = if is_arr(&get(resp, "output")) {
        items(&get(resp, "output"))
    } else {
        Vec::new()
    };
    let mut text = String::new();
    let mut tool_calls: Vec<Value> = Vec::new();
    for item in &output {
        match str_or(&get(item, "type"), "") {
            "message" => text.push_str(&text_of(&get(item, "content"))),
            "function_call" => {
                let args = match as_str(&get(item, "arguments")) {
                    Some(s) => str_val(s),
                    None => str_val("{}"),
                };
                tool_calls.push(obj(vec![
                    mem(
                        "id",
                        coalesce(
                            coalesce(get(item, "call_id"), get(item, "id")),
                            str_val(&random_id("call")),
                        ),
                    ),
                    mem("type", str_val("function")),
                    mem(
                        "function",
                        obj(vec![
                            mem("name", coalesce(get(item, "name"), str_val("tool"))),
                            mem("arguments", args),
                        ]),
                    ),
                ]));
            }
            _ => {}
        }
    }
    let finish = if !tool_calls.is_empty() {
        "tool_calls"
    } else if str_or(&get(resp, "status"), "") == "incomplete" {
        "length"
    } else {
        "stop"
    };
    let usage = coalesce(get(resp, "usage"), obj(Vec::new()));
    let cached = coalesce(
        get(&get(&usage, "input_tokens_details"), "cached_tokens"),
        get(&get(&usage, "prompt_tokens_details"), "cached_tokens"),
    );
    let mut message = obj(vec![
        mem("role", str_val("assistant")),
        mem("content", str_val(&text)),
    ]);
    if !tool_calls.is_empty() {
        message = with(&message, "tool_calls", Value::Array(tool_calls));
    }
    let in_tok = coalesce(get(&usage, "input_tokens"), Value::from(0_i64));
    let out_tok = coalesce(get(&usage, "output_tokens"), Value::from(0_i64));
    let total = usage_total(&usage, &in_tok, &out_tok);
    let mut usage_out = obj(vec![
        mem("prompt_tokens", in_tok),
        mem("completion_tokens", out_tok),
        mem("total_tokens", total),
    ]);
    if is_num(&cached) {
        usage_out = with(
            &usage_out,
            "prompt_tokens_details",
            obj(vec![mem("cached_tokens", cached)]),
        );
    }
    let created = coalesce(
        get(resp, "created_at"),
        Value::from(go_int64(float64_from_i64(now_milli()) / 1000.0)),
    );
    obj(vec![
        mem(
            "id",
            coalesce(get(resp, "id"), str_val(&random_id("chatcmpl"))),
        ),
        mem("object", str_val("chat.completion")),
        mem("created", created),
        mem("model", str_val(model_id)),
        mem(
            "choices",
            Value::Array(vec![obj(vec![
                mem("index", Value::from(0_i64)),
                mem("message", message),
                mem("finish_reason", str_val(finish)),
            ])]),
        ),
        mem("usage", usage_out),
    ])
}

/// Re-shape a non-streaming upstream Responses JSON body into the
/// chat completion the daemon expects (`ToChatResponse`).
#[must_use]
pub fn to_chat_response(resp: &Value, model: &str) -> Value {
    to_chat_json(resp, model)
}

// ---------- responses ----------

/// Pull the usable answer text out of a message's reasoning fields:
/// text after an answer marker when present, else the last
/// paragraph.
#[must_use]
pub fn extract_reasoning_text(message: &Value) -> String {
    if !is_obj(message) {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(s) = as_str(&get(message, "reasoning"))
        && !s.is_empty()
    {
        parts.push(s.to_string());
    }
    let details = get(message, "reasoning_details");
    if is_arr(&details) {
        for detail in items(&details) {
            if let Some(s) = as_str(&get(&detail, "text"))
                && !s.is_empty()
            {
                parts.push(s.to_string());
            }
        }
    }
    let raw = js_trim(&parts.join("\n\n")).to_string();
    if raw.is_empty() {
        return String::new();
    }
    let markers = [
        "\nanswer:",
        "answer is",
        "\njawaban:",
        "the answer is",
        "answear is",
        "conclusion:",
        "\nfinal answer",
    ];
    let lower = raw.to_lowercase();
    for marker in markers {
        if let Some(idx) = lower.find(marker) {
            // Byte index into the lowercased text, applied to the
            // original exactly as the Go original does; lossy
            // conversion stands in for Go's invalid-UTF-8 bytes when
            // lowercasing changed byte lengths before the marker.
            let rest = raw.as_bytes().get(idx + marker.len()..).unwrap_or(&[]);
            let slice = js_trim(&String::from_utf8_lossy(rest)).to_string();
            if !slice.is_empty() {
                return slice;
            }
        }
    }
    let paragraphs: Vec<&str> = split_paragraphs(&raw)
        .into_iter()
        .map(js_trim)
        .filter(|p| !p.is_empty())
        .collect();
    match paragraphs.last() {
        Some(last) => (*last).to_string(),
        None => raw,
    }
}

/// Split on the Go regexp `\n\s*\n` (`\s` = `[\t\n\f\r ]`).
fn split_paragraphs(raw: &str) -> Vec<&str> {
    let bytes = raw.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            // Greedy `\n\s*\n`: the match runs from this newline
            // through the last newline of the whitespace run.
            let mut j = i + 1;
            let mut last_newline = None;
            while j < bytes.len() && matches!(bytes[j], b'\t' | b'\n' | b'\x0c' | b'\r' | b' ') {
                if bytes[j] == b'\n' {
                    last_newline = Some(j);
                }
                j += 1;
            }
            if let Some(end) = last_newline {
                parts.push(&raw[start..i]);
                start = end + 1;
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    parts.push(&raw[start..]);
    parts
}
