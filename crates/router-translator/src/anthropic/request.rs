use super::content::normalize_text;
use super::messages::{convert_message, drop_argumentless, repair_tool_history};
use super::tools::{apply_inline_tool_edits, convert_tool_choice, convert_tools};
use crate::json::value::Value;
use crate::responses::{
    as_str, err_result, get, is_arr, is_num, is_obj, items, mem, obj, str_or, str_val, with,
};

/// Go thinking -> `reasoning_effort` (`BudgetToLevel` midpoints).
fn reasoning_effort(body: &Value) -> Option<String> {
    let effort_of = |raw: &str| {
        let eff = raw.to_ascii_lowercase();
        // xhigh/max survive; downstream lanes clamp only
        // where their upstream honestly caps.
        if eff == "auto" {
            "high".to_string()
        } else {
            eff
        }
    };
    let thinking = get(body, "thinking");
    if is_obj(&thinking) {
        match str_or(&get(&thinking, "type"), "") {
            "enabled" => {
                let budget = get(&thinking, "budget_tokens").as_f64().unwrap_or(0.0);
                let level = if budget <= 0.0 {
                    "medium"
                } else if budget <= 768.0 {
                    "minimal"
                } else if budget <= 4096.0 {
                    "low"
                } else if budget <= 16384.0 {
                    "medium"
                } else if budget <= 28672.0 {
                    "high"
                } else if budget <= 80384.0 {
                    "xhigh"
                } else {
                    "max"
                };
                return Some(level.to_string());
            }
            "disabled" => return Some("none".to_string()),
            "adaptive" => {
                let eff_val = get(&get(body, "output_config"), "effort");
                let eff = str_or(&eff_val, "");
                return Some(if eff.is_empty() {
                    "high".to_string()
                } else {
                    effort_of(eff)
                });
            }
            _ => {}
        }
    }
    let eff_val = get(&get(body, "output_config"), "effort");
    let eff = str_or(&eff_val, "");
    (!eff.is_empty()).then(|| effort_of(eff))
}

/// Parse a `/v1/messages` body into the `{ok, value|error}` envelope;
/// `value` is `{model, stream, chatBody}` with the chat body lowered
/// to `OpenAI` shape.
#[must_use]
pub fn parse_anthropic_request(body: &Value) -> Value {
    if !is_obj(body) && !is_arr(body) {
        return err_result("request body must be a json object");
    }
    let model = str_or(&get(body, "model"), "").to_string();
    if model.is_empty() {
        return err_result("missing required field: model");
    }
    if !is_arr(&get(body, "messages")) {
        return err_result("missing required field: messages");
    }
    let mut out: Vec<Value> = Vec::new();
    if let Some(system) = normalize_text(&get(body, "system")) {
        out.push(obj(vec![
            mem("role", str_val("system")),
            mem("content", str_val(&system)),
        ]));
    }
    // Go order: argumentless drop, then inline tool edits.
    let (messages, edited_tools) = apply_inline_tool_edits(
        drop_argumentless(items(&get(body, "messages"))),
        &get(body, "tools"),
    );
    for m in &messages {
        let Some(conv) = convert_message(m) else {
            return err_result("unsupported message content");
        };
        out.extend(conv);
    }
    // Go: `fixMissingToolResponsesOpenAI` on the converted
    // history, system turn included in the index.
    let out = repair_tool_history(out);
    let stream = get(body, "stream").as_bool().unwrap_or(false);
    let mut chat_body = obj(vec![
        mem("model", str_val(&model)),
        mem("messages", Value::Array(out)),
        mem("stream", Value::Bool(stream)),
    ]);
    // Go claudePositiveInt: whole number > 0 only; invalid or
    // absent max_tokens is omitted (upstream default), never
    // forwarded verbatim and never a translator 400.
    if let Some(n) = get(body, "max_tokens").as_f64()
        && n > 0.0
        && n.fract() == 0.0
        && n <= f64::from(i32::MAX)
    {
        chat_body = with(&chat_body, "max_tokens", get(body, "max_tokens"));
    }
    if let Some(effort) = reasoning_effort(body) {
        chat_body = with(&chat_body, "reasoning_effort", str_val(&effort));
    }
    if is_num(&get(body, "temperature")) {
        chat_body = with(&chat_body, "temperature", get(body, "temperature"));
    }
    if is_num(&get(body, "top_p")) {
        chat_body = with(&chat_body, "top_p", get(body, "top_p"));
    }
    // Go claudeStopSequences: string -> [string]; array ->
    // non-empty string members only.
    let ss = get(body, "stop_sequences");
    let stop: Vec<Value> = if let Some(s) = as_str(&ss) {
        if s.is_empty() {
            Vec::new()
        } else {
            vec![str_val(s)]
        }
    } else if is_arr(&ss) {
        items(&ss)
            .into_iter()
            .filter(|item| as_str(item).is_some_and(|s| !s.is_empty()))
            .collect()
    } else {
        Vec::new()
    };
    if !stop.is_empty() {
        chat_body = with(&chat_body, "stop", Value::Array(stop));
    }
    if get(&get(body, "tool_choice"), "disable_parallel_tool_use").as_bool() == Some(true) {
        chat_body = with(&chat_body, "parallel_tool_calls", Value::Bool(false));
    }
    if let Some(tools) = edited_tools.as_ref().and_then(convert_tools) {
        chat_body = with(&chat_body, "tools", tools);
    }
    if let Some(tc) = convert_tool_choice(&get(body, "tool_choice")) {
        chat_body = with(&chat_body, "tool_choice", tc);
    }
    if stream {
        chat_body = with(
            &chat_body,
            "stream_options",
            obj(vec![mem("include_usage", Value::Bool(true))]),
        );
    }
    obj(vec![
        mem("ok", Value::Bool(true)),
        mem(
            "value",
            obj(vec![
                mem("model", str_val(&model)),
                mem("stream", Value::Bool(stream)),
                mem("chatBody", chat_body),
            ]),
        ),
    ])
}
