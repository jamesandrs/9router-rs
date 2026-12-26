//! Chat completion -> Responses response object (`RenderResponse`).

use std::sync::atomic::{AtomicI64, Ordering};

use router_core::convert::float64_from_i64;

use super::response::extract_reasoning_text;
use super::value::{
    base36_of, base36_rand, coalesce, get, go_int64, is_arr, items, mem, now_milli, obj, str_or,
    str_val,
};
use crate::json::value::Value;

static RESP_SEQ: AtomicI64 = AtomicI64::new(0);

/// The shared `respSeq` counter (`RenderResponse` and the Responses
/// stream encoder mint `resp_…` ids from it).
pub(crate) fn next_resp_seq() -> i64 {
    RESP_SEQ.fetch_add(1, Ordering::Relaxed) + 1
}

/// Render a chat completion as a Responses response object.
#[must_use]
pub fn render_response(chat_json: &Value, model: &str) -> Value {
    let choices = get(chat_json, "choices");
    let choice = if is_arr(&choices) && !items(&choices).is_empty() {
        coalesce(items(&choices)[0].clone(), obj(Vec::new()))
    } else {
        obj(Vec::new())
    };
    let message = coalesce(get(&choice, "message"), obj(Vec::new()));
    let direct = str_or(&get(&message, "content"), "").to_string();
    let tool_calls = if is_arr(&get(&message, "tool_calls")) {
        items(&get(&message, "tool_calls"))
    } else {
        Vec::new()
    };
    let text = if direct.is_empty() && tool_calls.is_empty() {
        extract_reasoning_text(&message)
    } else {
        direct
    };
    let output = output_items(&text, &tool_calls);
    // Usage twin: Go ChatResponseToResponses replays through the
    // stream translator, so non-stream usage is the stream
    // toResponsesUsage shape (details, cache-write fold, zero
    // prompt/completion/cached members), not a bare triple.
    let usage = coalesce(get(chat_json, "usage"), obj(Vec::new()));
    let in_tok = go_int64(get(&usage, "prompt_tokens").as_f64().unwrap_or(0.0));
    let out_tok = go_int64(get(&usage, "completion_tokens").as_f64().unwrap_or(0.0));
    let usage = crate::stream::responses_usage(in_tok, out_tok, &usage);
    let seq = next_resp_seq();
    let id = format!("resp_{}{}", base36_of(now_milli()), base36_of(seq));
    let created_at = go_int64(float64_from_i64(now_milli()) / 1000.0);
    // Go applyFinishReasonIncomplete: length/content_filter
    // turns are incomplete, not completed.
    let finish_val = get(&choice, "finish_reason");
    let finish = str_or(&finish_val, "");
    let incomplete_reason = match finish {
        "length" => Some("max_output_tokens"),
        "content_filter" => Some("content_filter"),
        _ => None,
    };
    let mut members = vec![
        mem("id", str_val(&id)),
        mem("object", str_val("response")),
        mem("created_at", Value::from(created_at)),
        mem("model", str_val(model)),
        mem(
            "status",
            str_val(if incomplete_reason.is_some() {
                "incomplete"
            } else {
                "completed"
            }),
        ),
    ];
    if let Some(reason) = incomplete_reason {
        members.push(mem(
            "incomplete_details",
            obj(vec![mem("reason", str_val(reason))]),
        ));
    }
    members.push(mem("output", Value::Array(output)));
    members.push(mem("parallel_tool_calls", Value::Bool(true)));
    members.push(mem("usage", usage));
    obj(members)
}

fn output_items(text: &str, tool_calls: &[Value]) -> Vec<Value> {
    let mut output: Vec<Value> = Vec::new();
    if !text.is_empty() {
        output.push(obj(vec![
            mem("type", str_val("message")),
            mem("status", str_val("completed")),
            mem("id", str_val(&format!("msg_{}", base36_rand(8)))),
            mem("role", str_val("assistant")),
            mem(
                "content",
                Value::Array(vec![obj(vec![
                    mem("type", str_val("output_text")),
                    mem("text", str_val(text)),
                    mem("annotations", Value::Array(Vec::new())),
                ])]),
            ),
        ]));
    }
    for tc in tool_calls {
        output.push(obj(vec![
            mem("type", str_val("function_call")),
            mem("status", str_val("completed")),
            mem("id", str_val(&format!("fc_{}", base36_rand(8)))),
            mem(
                "call_id",
                coalesce(get(tc, "id"), str_val(&format!("call_{}", base36_rand(8)))),
            ),
            mem(
                "name",
                coalesce(get(&get(tc, "function"), "name"), str_val("tool")),
            ),
            mem(
                "arguments",
                coalesce(get(&get(tc, "function"), "arguments"), str_val("{}")),
            ),
        ]));
    }
    output
}
