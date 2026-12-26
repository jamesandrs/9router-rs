use crate::json::value::Value;
use crate::responses::{
    coalesce, get, go_int64, is_arr, is_num, is_obj, items, mem, num_val, obj, truthy,
};

// ---------- shared helpers ----------

pub(super) fn int_num(v: &Value) -> i64 {
    go_int64(num_val(v))
}

pub(super) fn first_choice(chunk: &Value) -> Option<Value> {
    let choices = get(chunk, "choices");
    if !is_arr(&choices) || items(&choices).is_empty() {
        return None;
    }
    let choice = items(&choices)[0].clone();
    truthy(&choice).then_some(choice)
}

pub(super) fn choice_delta(choice: &Value) -> Value {
    coalesce(get(choice, "delta"), obj(Vec::new()))
}

pub(super) fn apply_usage(chunk: &Value, input: &mut i64, output: &mut i64, saw: &mut bool) {
    let usage = get(chunk, "usage");
    if !truthy(&usage) {
        return;
    }
    if is_num(&get(&usage, "prompt_tokens")) {
        *input = int_num(&get(&usage, "prompt_tokens"));
        *saw = true;
    }
    if is_num(&get(&usage, "completion_tokens")) {
        *output = int_num(&get(&usage, "completion_tokens"));
        *saw = true;
    }
}

pub(super) fn usage_int(usage: &Value, key: &str) -> i64 {
    let v = get(usage, key);
    if is_num(&v) { int_num(&v) } else { 0 }
}

pub(super) fn usage_bool(usage: &Value, key: &str) -> Option<bool> {
    match get(usage, key) {
        Value::Bool(b) => Some(b),
        _ => None,
    }
}

/// Go `toResponsesUsage` (`responses_toolcall.go`) + `cacheWriteSource`
/// / `cacheCreationInPrompt` / `normalizeResponsesContextUsage`
/// (`cache_write.go`) @ `82f140b`: chat usage -> Responses usage with
/// cached/reasoning details and the cache-write fold. Field order and
/// the zero-valued `prompt_tokens`/`completion_tokens`/`cached_tokens`
/// /`cache_read_input_tokens` members mirror Go's `encoding/json/v2`
/// marshal of `ResponsesUsage` (its `omitempty` tags do not drop
/// zeros there), as recorded from the real Go function.
/// Go `cacheWriteSource` + `cacheCreationInPrompt`: resolve the
/// cache-write count and its inclusion marker from every container
/// shape. Returns `(creation, in_prompt)`.
pub(super) fn cache_write(
    source: &Value,
    prompt_details: &Value,
    input_details: &Value,
) -> (i64, Option<bool>) {
    // cacheWriteSource: flat, then named nested (prompt before
    // input), then alias nested, then flat alias; zeros are absent.
    let nonzero = |v: i64| (v != 0).then_some(v);
    let flat = nonzero(usage_int(source, "cache_creation_input_tokens"));
    let mut named = None;
    let mut alias = None;
    let mut nested_alias = false;
    let mut in_prompt = None;
    if is_obj(prompt_details) {
        named = nonzero(usage_int(prompt_details, "cache_creation_tokens"))
            .or_else(|| nonzero(usage_int(prompt_details, "cache_creation_input_tokens")));
        if let Some(v) = nonzero(usage_int(prompt_details, "cache_write_tokens")) {
            alias = Some(v);
            nested_alias = true;
        }
        in_prompt = usage_bool(prompt_details, "cache_creation_in_prompt");
    }
    if is_obj(input_details) {
        named = named
            .or_else(|| nonzero(usage_int(input_details, "cache_creation_tokens")))
            .or_else(|| nonzero(usage_int(input_details, "cache_creation_input_tokens")));
        if in_prompt.is_none() {
            in_prompt = usage_bool(input_details, "cache_creation_in_prompt");
        }
        if alias.is_none()
            && let Some(v) = nonzero(usage_int(input_details, "cache_write_tokens"))
        {
            alias = Some(v);
            nested_alias = true;
        }
    }
    if alias.is_none() {
        alias = nonzero(usage_int(source, "cache_write_tokens"));
    }
    let creation = flat.or(named).or(alias).unwrap_or(0);
    // cacheCreationInPrompt: explicit marker wins; a flat/named write
    // states no contract; only a nested alias implies inclusive.
    let in_prompt = if in_prompt.is_some() {
        in_prompt
    } else if flat.is_some() || named.is_some() {
        None
    } else if nested_alias {
        Some(true)
    } else {
        None
    };
    (creation, in_prompt)
}

pub(crate) fn responses_usage(input: i64, output: i64, source: &Value) -> Value {
    let prompt_details = get(source, "prompt_tokens_details");
    let input_details = get(source, "input_tokens_details");
    // GetCachedTokens: flat wins, then prompt details; the
    // input-details cached count is not read.
    let mut cached = usage_int(source, "cached_tokens");
    if cached <= 0 {
        cached = if is_obj(&prompt_details) {
            usage_int(&prompt_details, "cached_tokens")
        } else {
            0
        };
        if cached <= 0 {
            cached = 0;
        }
    }
    let (creation, mut in_prompt) = cache_write(source, &prompt_details, &input_details);
    let mut input = input;
    let mut total = input.wrapping_add(output);
    // normalizeResponsesContextUsage: fold an excluded write into
    // the context size exactly once.
    if (cached > 0 || creation != 0) && in_prompt == Some(false) && creation > 0 && input > 0 {
        input = input.wrapping_add(creation);
        total = total.wrapping_add(creation);
        in_prompt = Some(true);
    }
    let mut usage = obj(vec![
        mem("input_tokens", Value::from(input)),
        mem("output_tokens", Value::from(output)),
        mem("total_tokens", Value::from(total)),
        mem("prompt_tokens", Value::from(0_i64)),
        mem("completion_tokens", Value::from(0_i64)),
    ]);
    if cached > 0 || creation != 0 {
        let mut details = obj(vec![
            mem("cached_tokens", Value::from(cached)),
            mem("cache_creation_tokens", Value::from(creation)),
            mem("cache_write_tokens", Value::from(0_i64)),
        ]);
        // Go sets the marker only beside a nonzero write.
        if creation != 0
            && let Some(b) = in_prompt
        {
            details = details.with("cache_creation_in_prompt", Value::Bool(b));
        }
        details = details
            .with(
                "cache_creation_5m_input_tokens",
                Value::from(usage_int(source, "cache_creation_5m_input_tokens")),
            )
            .with(
                "cache_creation_1h_input_tokens",
                Value::from(usage_int(source, "cache_creation_1h_input_tokens")),
            );
        usage = usage.with("input_tokens_details", details);
    }
    let completion_details = get(source, "completion_tokens_details");
    let reasoning = if is_obj(&completion_details) {
        usage_int(&completion_details, "reasoning_tokens")
    } else {
        0
    };
    if reasoning > 0 {
        usage = usage.with(
            "output_tokens_details",
            obj(vec![mem("reasoning_tokens", Value::from(reasoning))]),
        );
    }
    usage
        .with("cached_tokens", Value::from(0_i64))
        .with("cache_read_input_tokens", Value::from(0_i64))
}
