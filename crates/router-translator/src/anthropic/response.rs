use super::usage::anthropic_usage;
use crate::json::value::Value;
use crate::responses::{
    as_str, coalesce, extract_reasoning_text, get, is_arr, items, js_template, mem, now_milli,
    nullish, obj, parse_json, str_or, str_val,
};
use crate::tools::dsml::extract_dsml_tool_calls;
use crate::tools::sanitize::clean_tool_args;
use crate::tools::sanitize::normalize_go_map;
use crate::tools::sanitize::repair_truncated_json;
use router_core::pricing::PricingSeed;

/// Chat `finish_reason` -> Anthropic `stop_reason`.
#[must_use]
pub fn map_stop(reason: &str) -> &'static str {
    match reason {
        "length" => "max_tokens",
        "tool_calls" => "tool_use",
        "content_filter" => "refusal",
        _ => "end_turn",
    }
}

/// Reshape a non-streaming chat completion into an Anthropic message
/// object. The minted `msg_<millis>` id (when the completion carries
/// no id) is nondeterministic in the original; recording normalized
/// it.
#[must_use]
pub fn openai_completion_to_anthropic_message(resp: &Value, _model: &str) -> Value {
    openai_completion_to_anthropic_message_priced(resp, &PricingSeed::default())
}

/// [`openai_completion_to_anthropic_message`] with the serving
/// provider/model pricing seed (Go `TranslateOpenAIToClaude`
/// seed): the usage block stamps the same cost the activity
/// ledger records. The echoed model still comes from the
/// upstream response, never the seed.
#[must_use]
pub fn openai_completion_to_anthropic_message_priced(resp: &Value, seed: &PricingSeed) -> Value {
    let choices = get(resp, "choices");
    let choice = if is_arr(&choices) && !items(&choices).is_empty() {
        coalesce(items(&choices)[0].clone(), obj(Vec::new()))
    } else {
        obj(Vec::new())
    };
    let message = coalesce(get(&choice, "message"), obj(Vec::new()));
    let mut content: Vec<Value> = Vec::new();
    let mut text = String::new();
    if let Some(s) = as_str(&get(&message, "content"))
        && !s.is_empty()
    {
        text = s.to_string();
    }
    if text.is_empty() && is_arr(&get(&message, "content")) {
        // Go extractContentString: text parts joined " ".
        let parts: Vec<String> = items(&get(&message, "content"))
            .iter()
            .filter_map(|b| as_str(&get(b, "text")).map(str::to_string))
            .collect();
        text = parts.join(" ");
    }
    // Go DSML: strip inline DSML markup from prose, promote
    // invokes to tool_use blocks after structured tool_calls.
    let (cleaned_text, dsml_calls) = if text.is_empty() {
        (text, Vec::new())
    } else {
        extract_dsml_tool_calls(&text)
    };
    let text = cleaned_text;
    // Go: reasoning_content becomes a thinking block whether
    // or not text is present.
    let mut reasoning = as_str(&get(&message, "reasoning_content"))
        .unwrap_or("")
        .to_string();
    if reasoning.is_empty() {
        reasoning = extract_reasoning_text(&message);
    }
    if !reasoning.is_empty() {
        content.push(obj(vec![
            mem("type", str_val("thinking")),
            mem("thinking", str_val(&reasoning)),
        ]));
    }
    if !text.is_empty() {
        content.push(obj(vec![
            mem("type", str_val("text")),
            mem("text", str_val(&text)),
        ]));
    }
    append_tool_calls(&message, &dsml_calls, &mut content);
    let usage = coalesce(get(resp, "usage"), obj(Vec::new()));
    let id_val = get(resp, "id");
    let raw_id = if nullish(&id_val) {
        String::new()
    } else {
        js_template(&id_val)
    };
    let stripped = raw_id.strip_prefix("chatcmpl-").unwrap_or(&raw_id);
    let id_str = if stripped.is_empty() || stripped == "chat" {
        format!("msg_{}", now_milli())
    } else {
        stripped.to_string()
    };
    let finish = coalesce(get(&choice, "finish_reason"), str_val("stop"));
    // Model echo (Go `modelName`): upstream resp.model wins;
    // empty falls back to claude-3-5-sonnet (JS MODEL_FALLBACK
    // is "unknown" — Go wins). The caller-resolved id is not
    // echoed over the upstream's own name.
    let resp_model_val = get(resp, "model");
    let resp_model = str_or(&resp_model_val, "");
    let model = if resp_model.is_empty() {
        "claude-3-5-sonnet"
    } else {
        resp_model
    };
    obj(vec![
        mem("id", str_val(&id_str)),
        mem("type", str_val("message")),
        mem("role", str_val("assistant")),
        mem("model", str_val(model)),
        mem("stop_reason", str_val(map_stop(&js_template(&finish)))),
        mem("stop_sequence", Value::Null),
        mem("content", Value::Array(content)),
        mem("usage", anthropic_usage(&usage, seed)),
    ])
}

fn append_tool_calls(
    message: &Value,
    dsml_calls: &[crate::tools::dsml::ToolRequest],
    content: &mut Vec<Value>,
) {
    let tcs = get(message, "tool_calls");
    if is_arr(&tcs) {
        for tc in items(&tcs) {
            if str_or(&get(&get(&tc, "function"), "name"), "").is_empty() {
                continue;
            }
            let mut input = obj(Vec::new());
            let raw_args = coalesce(get(&get(&tc, "function"), "arguments"), str_val("{}"));
            // Go `sanitizeToolArgs` before `SafeToolCallInput`.
            let args = match as_str(&raw_args) {
                Some(s) => str_val(&clean_tool_args(
                    str_or(&get(&get(&tc, "function"), "name"), ""),
                    s,
                )),
                None => raw_args,
            };
            if let Some(s) = as_str(&args) {
                if let Some(v) = parse_json(s) {
                    input = v;
                } else if let Some(v) = parse_json(&repair_truncated_json(s)) {
                    input = v;
                } else if !s.trim().is_empty() {
                    input = obj(vec![mem("raw", str_val(s))]);
                }
            } else if let Some(v) = parse_json(&js_template(&args)) {
                // JSON.parse(non-string) coerces to string first
                input = v;
            }
            // Go strips the `proxy_` prefix from the emitted
            // name and re-marshals input as a Go map (sorted
            // keys, float64 numbers).
            let raw_name = str_or(&get(&get(&tc, "function"), "name"), "").to_string();
            let name = raw_name.strip_prefix("proxy_").unwrap_or(&raw_name);
            content.push(obj(vec![
                mem("type", str_val("tool_use")),
                mem("id", get(&tc, "id")),
                mem("name", str_val(name)),
                mem("input", normalize_go_map(&input)),
            ]));
        }
    }
    for call in dsml_calls {
        // Go: SafeToolCallInput(arguments), id "" (no minting),
        // name as-is (no sanitizeToolArgs / proxy_ strip).
        let mut input = obj(Vec::new());
        if let Some(v) = parse_json(&call.arguments) {
            input = v;
        } else if let Some(v) = parse_json(&repair_truncated_json(&call.arguments)) {
            input = v;
        } else if !call.arguments.trim().is_empty() {
            input = obj(vec![mem("raw", str_val(&call.arguments))]);
        }
        content.push(obj(vec![
            mem("type", str_val("tool_use")),
            mem("id", str_val("")),
            mem("name", str_val(&call.name)),
            mem("input", normalize_go_map(&input)),
        ]));
    }
}
