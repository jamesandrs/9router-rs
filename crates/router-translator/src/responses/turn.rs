//! `ParseResponsesTurn`: Responses request -> internal turn.

use super::input::{
    SKIPPED_INPUT_ITEMS, collect_custom_tool_names, last_member, mark_custom_tool,
    reasoning_item_text, resp_blocks_to_text, responses_content, responses_effort,
    responses_instructions, responses_item_lacks_role, responses_tools_to_internal,
};
use super::value::{
    as_str, coalesce, err_result, get, has, is_arr, is_num, is_obj, items, js_stringify, mem,
    nullish, obj, str_or, str_val, with,
};
use crate::json::value::Value;

/// Go `consumeItems` result: lowered messages, the raw
/// `additional_tools` declarations the input carried (appended
/// after body tools by `applyTools`), and the custom tool names
/// history marked (`custom_tool_call`, or a `functions.`-prefixed
/// `function_call`).
struct ResponsesInputLowering {
    messages: Vec<Value>,
    additional_tools: Vec<Value>,
    custom_tool_names: Vec<String>,
}

/// Go `normalizeResponsesInput` shape gate @`82f140b`, fail-closed:
/// Go decodes array items into the typed `ResponsesInputItem`
/// struct and, on any shape error (input neither string nor
/// array, non-object item, non-string typed field, malformed
/// `summary`/`tools`), returns the original body unconverted —
/// the fail-open remainder. Here the same shapes reject locally
/// (400 via the handler) and are never forwarded unconverted,
/// the missing-role slice's documented divergence pattern.
/// `null` decodes to Go's zero value everywhere, so it passes;
/// duplicate keys are last-wins, as in Go's decode.
fn responses_input_shape_error(input: &Value) -> Option<String> {
    fn string_field(item: &Value, i: usize, field: &str) -> Option<String> {
        match last_member(item, field) {
            Some(value) if !matches!(value, Value::Null | Value::String(_)) => {
                Some(format!("responses input[{i}].{field} must be a string"))
            }
            _ => None,
        }
    }
    let Value::Array(items) = input else {
        return match input {
            Value::String(_) => None,
            _ => Some("responses input must be a string or array".to_string()),
        };
    };
    for (i, item) in items.iter().enumerate() {
        match item {
            Value::Null => continue,
            Value::Object(_) => {}
            _ => return Some(format!("responses input[{i}] must be an object")),
        }
        for field in [
            "type",
            "role",
            "name",
            "call_id",
            "arguments",
            "encrypted_content",
        ] {
            if let Some(err) = string_field(item, i, field) {
                return Some(err);
            }
        }
        if let Some(summary) = last_member(item, "summary")
            && !matches!(summary, Value::Null)
        {
            let Value::Array(parts) = summary else {
                return Some(format!("responses input[{i}].summary must be an array"));
            };
            for (j, part) in parts.iter().enumerate() {
                match part {
                    Value::Null => continue,
                    Value::Object(_) => {}
                    _ => {
                        return Some(format!(
                            "responses input[{i}].summary[{j}] must be an object"
                        ));
                    }
                }
                for field in ["type", "text"] {
                    if let Some(value) = last_member(part, field)
                        && !matches!(value, Value::Null | Value::String(_))
                    {
                        return Some(format!(
                            "responses input[{i}].summary[{j}].{field} must be a string"
                        ));
                    }
                }
            }
        }
        if let Some(tools) = last_member(item, "tools")
            && !matches!(tools, Value::Null)
        {
            let Value::Array(declared) = tools else {
                return Some(format!("responses input[{i}].tools must be an array"));
            };
            for (j, tool) in declared.iter().enumerate() {
                if !matches!(tool, Value::Null | Value::Object(_)) {
                    return Some(format!("responses input[{i}].tools[{j}] must be an object"));
                }
            }
        }
    }
    None
}

fn responses_input_to_messages(input: &Value) -> Result<ResponsesInputLowering, String> {
    if let Some(err) = responses_input_shape_error(input) {
        return Err(err);
    }
    // Go `rejectResponsesMissingRole`: array form only, first
    // offending index named, before any conversion.
    if let Value::Array(input_items) = input {
        for (i, item) in input_items.iter().enumerate() {
            if responses_item_lacks_role(item) {
                return Err(format!(
                    "missing message role: Missing required parameter: 'input[{i}].role'"
                ));
            }
        }
    }
    let input_items: Vec<Value> = if let Some(s) = as_str(input) {
        // Go: blank input becomes "..." (upstream rejects empty).
        let text = if s.trim().is_empty() { "..." } else { s };
        vec![obj(vec![
            mem("role", str_val("user")),
            mem("content", str_val(text)),
        ])]
    } else if is_arr(input) {
        let items = items(input);
        if items.is_empty() {
            vec![obj(vec![
                mem("role", str_val("user")),
                mem("content", str_val("...")),
            ])]
        } else {
            items
        }
    } else {
        vec![input.clone()]
    };

    let mut state = LoweringState {
        messages: Vec::new(),
        additional_tools: Vec::new(),
        custom_tool_names: Vec::new(),
        // Reasoning items precede the assistant output they belong to;
        // the encrypted blob rides along as continuity data (Go
        // `reasoningEnc`, last non-empty wins), never as visible text.
        thinking: String::new(),
        encrypted: String::new(),
    };
    for item in &input_items {
        lower_item(item, &mut state)?;
    }
    Ok(ResponsesInputLowering {
        messages: state.messages,
        additional_tools: state.additional_tools,
        custom_tool_names: state.custom_tool_names,
    })
}

struct LoweringState {
    messages: Vec<Value>,
    additional_tools: Vec<Value>,
    custom_tool_names: Vec<String>,
    thinking: String,
    encrypted: String,
}

fn lower_item(item: &Value, state: &mut LoweringState) -> Result<(), String> {
    // Go: a null item decodes to the zero item and matches
    // no consumeItems case — skipped, not refused.
    if matches!(item, Value::Null) {
        return Ok(());
    }
    if !is_obj(item) && !is_arr(item) {
        return Err("unsupported responses input item".to_string());
    }
    let item_type = str_or(&get(item, "type"), "").to_string();
    if SKIPPED_INPUT_ITEMS.contains(&item_type.as_str()) {
        return Ok(());
    }
    // Go consumeItems: a typeless item with neither role nor
    // content matches no case and is skipped, not refused.
    if matches!(item, Value::Object(_))
        && (!has(item, "type") || matches!(get(item, "type"), Value::Null))
        && !has(item, "content")
        && matches!(as_str(&get(item, "role")), None | Some(""))
    {
        return Ok(());
    }
    if item_type == "additional_tools" {
        // Go appends item.Tools verbatim; conversion (and
        // nameless/hosted drops) happens with body tools.
        if is_arr(&get(item, "tools")) {
            state.additional_tools.extend(items(&get(item, "tools")));
        }
        return Ok(());
    }
    if item_type == "reasoning" {
        if let Some(blob) = as_str(&get(item, "encrypted_content"))
            && !blob.is_empty()
        {
            state.encrypted = blob.to_string();
        }
        let text = reasoning_item_text(item);
        if !text.is_empty() {
            if state.thinking.is_empty() {
                state.thinking = text;
            } else {
                state.thinking.push('\n');
                state.thinking.push_str(&text);
            }
        }
        return Ok(());
    }
    if item_type == "function_call_output" || item_type == "custom_tool_call_output" {
        let call_id = as_str(&get(item, "call_id")).unwrap_or("").to_string();
        let content = match as_str(&get(item, "output")) {
            Some(s) => s.to_string(),
            None if nullish(&get(item, "output")) => String::new(),
            None => js_stringify(&get(item, "output")),
        };
        state.messages.push(obj(vec![
            mem("role", str_val("tool")),
            mem("toolCallId", str_val(&call_id)),
            mem("content", str_val(&content)),
        ]));
        return Ok(());
    }
    let item_type = str_or(&get(item, "type"), "").to_string();
    if item_type == "function_call" || item_type == "custom_tool_call" {
        lower_tool_call(item, &item_type, state);
        return Ok(());
    }
    lower_message_item(item, state)
}

fn lower_tool_call(item: &Value, item_type: &str, state: &mut LoweringState) {
    let call_id = as_str(&get(item, "call_id")).unwrap_or("").to_string();
    let raw_name = as_str(&get(item, "name")).unwrap_or("").to_string();
    let raw_name = raw_name.as_str();
    let name = raw_name
        .strip_prefix("functions.")
        .unwrap_or(raw_name)
        .to_string();
    // Go consumeToolCall: a blank name is skipped, and a
    // custom call (or `functions.`-prefixed function call)
    // marks the name custom for the reply conversion.
    if name.trim().is_empty() {
        return;
    }
    if item_type == "custom_tool_call" || raw_name.starts_with("functions.") {
        mark_custom_tool(&mut state.custom_tool_names, &name);
    }
    let arguments = if item_type == "custom_tool_call" {
        // Go wraps custom input as {"input": …}.
        let input = get(item, "input");
        if let Some(s) = as_str(&input) {
            js_stringify(&obj(vec![mem("input", str_val(s))]))
        } else {
            js_stringify(&obj(vec![mem("input", input)]))
        }
    } else if let Some(s) = as_str(&get(item, "arguments")) {
        s.to_string()
    } else {
        js_stringify(&coalesce(get(item, "arguments"), obj(Vec::new())))
    };
    let call = obj(vec![
        mem("id", str_val(&call_id)),
        mem("name", str_val(&name)),
        mem("arguments", str_val(&arguments)),
    ]);
    // Go flushAssistant: consecutive calls collapse into
    // one assistant turn, but a call after an assistant
    // message starts a new turn.
    let merge = state.messages.last().is_some_and(|last| {
        str_or(&get(last, "role"), "") == "assistant" && is_arr(&get(last, "toolCalls"))
    });
    if merge {
        let last = state.messages.last().cloned().unwrap_or(Value::Null);
        let mut existing = if is_arr(&get(&last, "toolCalls")) {
            items(&get(&last, "toolCalls"))
        } else {
            Vec::new()
        };
        existing.push(call);
        let idx = state.messages.len() - 1;
        state.messages[idx] = with(&last, "toolCalls", Value::Array(existing));
    } else {
        state.messages.push(obj(vec![
            mem("role", str_val("assistant")),
            mem("toolCalls", Value::Array(vec![call])),
            mem("content", str_val("")),
        ]));
    }
    if !merge {
        // Go attachReasoning runs only when the assistant
        // turn is created; reasoning between calls of one
        // turn stays buffered for the next assistant turn.
        claim_thinking(
            &mut state.messages,
            &mut state.thinking,
            &mut state.encrypted,
        );
    }
}

fn lower_message_item(item: &Value, state: &mut LoweringState) -> Result<(), String> {
    let Some(role) = as_str(&get(item, "role")).map(str::to_string) else {
        return Err("responses input item missing role".to_string());
    };
    let content = responses_content(&get(item, "content"));
    if role == "tool" {
        state.thinking.clear();
        state.encrypted.clear();
        let call_id = as_str(&get(item, "tool_call_id"))
            .unwrap_or("unknown")
            .to_string();
        let text = match &content {
            Value::String(s) => s.clone(),
            Value::Array(blocks) => resp_blocks_to_text(blocks),
            Value::Null => String::new(),
            other => js_stringify(other),
        };
        state.messages.push(obj(vec![
            mem("role", str_val("tool")),
            mem("toolCallId", str_val(&call_id)),
            mem("content", str_val(&text)),
        ]));
        return Ok(());
    }
    let is_assistant = role == "assistant";
    state.messages.push(obj(vec![
        mem("role", str_val(&role)),
        mem("content", content),
    ]));
    if is_assistant {
        claim_thinking(
            &mut state.messages,
            &mut state.thinking,
            &mut state.encrypted,
        );
    } else {
        // Go discardReasoning: a non-assistant turn drops the
        // buffered reasoning instead of inheriting it later.
        state.thinking.clear();
        state.encrypted.clear();
    }
    Ok(())
}

fn claim_thinking(messages: &mut [Value], thinking: &mut String, encrypted: &mut String) {
    if thinking.is_empty() && encrypted.is_empty() {
        return;
    }
    let idx = messages.len() - 1;
    if !thinking.is_empty() {
        let claimed = match as_str(&get(&messages[idx], "thinking")) {
            Some(existing) if !existing.is_empty() => format!("{existing}\n{thinking}"),
            _ => thinking.clone(),
        };
        messages[idx] = with(&messages[idx].clone(), "thinking", str_val(&claimed));
        thinking.clear();
    }
    if !encrypted.is_empty() {
        messages[idx] = with(
            &messages[idx].clone(),
            "encryptedContent",
            str_val(encrypted),
        );
        encrypted.clear();
    }
}

/// Validate a Responses request turn and convert its input to
/// internal messages: `{ok, value:{model, system?, messages, tools?,
/// customToolNames?, maxTokens?, reasoningEffort?, stream}}` or
/// `{ok:false, error}`. `customToolNames` is translator-only
/// threading for the reply encoder; it never reaches a provider.
#[must_use]
pub fn parse_responses_turn(body: &Value) -> Value {
    if !is_obj(body) && !is_arr(body) {
        return err_result("request body must be a JSON object");
    }
    let model = str_or(&get(body, "model"), "").to_string();
    if model.is_empty() {
        return err_result("missing required field: model");
    }
    if !has(body, "input") {
        return err_result("missing required field: input");
    }
    let ResponsesInputLowering {
        messages,
        additional_tools,
        mut custom_tool_names,
    } = match responses_input_to_messages(&get(body, "input")) {
        Ok(lowering) => lowering,
        Err(msg) => return err_result(&msg),
    };
    // Go CustomToolNames threading: declarations mark after
    // history, body tools before additional_tools, and the
    // allowed_tools filter below cannot unmark a name. The names
    // travel on the turn only — never into the provider body.
    if let Value::Array(declared) = get(body, "tools") {
        collect_custom_tool_names(&declared, &mut custom_tool_names);
    }
    collect_custom_tool_names(&additional_tools, &mut custom_tool_names);
    let mut value = obj(vec![mem("model", str_val(&model))]);
    if let Some(system) = responses_instructions(&get(body, "instructions")) {
        value = with(&value, "system", str_val(&system));
    }
    value = with(&value, "messages", Value::Array(messages));
    // Go applyTools: body tools first, then additional_tools,
    // converted together before the allowed_tools filter.
    let mut tools = responses_tools_to_internal(&get(body, "tools"));
    if !additional_tools.is_empty()
        && let Some(extra) = responses_tools_to_internal(&Value::Array(additional_tools))
    {
        let mut merged = tools.as_ref().map_or_default(items);
        merged.extend(items(&extra));
        tools = Some(Value::Array(merged));
    }
    let (tools, tool_choice) = match filter_allowed_tools(body, tools) {
        Ok(pair) => pair,
        Err(err) => return err,
    };
    if let Some(tools) = tools {
        value = with(&value, "tools", tools);
    }
    if !custom_tool_names.is_empty() {
        value = with(
            &value,
            "customToolNames",
            Value::Array(custom_tool_names.iter().map(|name| str_val(name)).collect()),
        );
    }
    if let Some(tc) = tool_choice {
        value = with(&value, "toolChoice", tc);
    }
    // Chat-safe envelope passthrough (Go spreads envelope;
    // store/previous_response_id/metadata stripped here so
    // they cannot leak into the Zen gate transform).
    let mut passthrough: Vec<(String, Value)> = Vec::new();
    for key in [
        "temperature",
        "top_p",
        "parallel_tool_calls",
        "text",
        "service_tier",
        "max_completion_tokens",
    ] {
        if has(body, key) {
            passthrough.push(mem(key, get(body, key)));
        }
    }
    if !passthrough.is_empty() {
        value = with(&value, "passthrough", obj(passthrough));
    }
    if is_num(&get(body, "max_output_tokens")) {
        value = with(&value, "maxTokens", get(body, "max_output_tokens"));
    }
    if let Some(effort) = responses_effort(&get(body, "reasoning")) {
        value = with(&value, "reasoningEffort", str_val(&effort));
    }
    let stream = get(body, "stream").as_bool() == Some(true);
    value = with(&value, "stream", Value::Bool(stream));
    obj(vec![mem("ok", Value::Bool(true)), mem("value", value)])
}

fn filter_allowed_tools(
    body: &Value,
    mut tools: Option<Value>,
) -> Result<(Option<Value>, Option<Value>), Value> {
    // Go allowed_tools: fail-closed filter + mode mapping.
    let choice = get(body, "tool_choice");
    let mut tool_choice: Option<Value> = None;
    if is_obj(&choice) && str_or(&get(&choice, "type"), "") == "allowed_tools" {
        let allowed: Vec<String> = items(&get(&choice, "tools"))
            .iter()
            .filter_map(|t| as_str(&get(t, "name")).map(str::to_string))
            .collect();
        let kept: Vec<Value> = tools
            .as_ref()
            .map_or_default(items)
            .into_iter()
            .filter(|t| allowed.iter().any(|a| a == str_or(&get(t, "name"), "")))
            .collect();
        if kept.is_empty() {
            return Err(err_result("allowed_tools matched no declared tool"));
        }
        tools = Some(Value::Array(kept));
        tool_choice = Some(str_val(match str_or(&get(&choice, "mode"), "") {
            "none" => "none",
            "any" | "required" => "required",
            _ => "auto",
        }));
    } else if has(body, "tool_choice") {
        // Hosted pin relaxes to auto; others pass through.
        let hosted = is_obj(&choice)
            && !matches!(
                str_or(&get(&choice, "type"), ""),
                "function" | "auto" | "none" | "required" | ""
            );
        tool_choice = Some(if hosted {
            str_val("auto")
        } else {
            choice.clone()
        });
    }
    Ok((tools, tool_choice))
}
