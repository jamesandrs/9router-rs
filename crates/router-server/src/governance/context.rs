//! Per-key context ceiling (Governance V2): trim-then-refuse.
//!
//! Hand-written against 9router-go
//! `internal/handlers/chat/key_context_limit.go` +
//! `capacity_adapter_history.go` + `tool_pairing.go`
//! @`82f140b` (read via GitHub connector; no rust-anything
//! recording executed for this slice, declared in
//! `docs/PORTING.md`). decolua/9router JS has no client-key
//! governance surface.
//!
//! The ceiling is a total: input plus the answer it may
//! produce. The declared/model output allowance is reserved
//! first and the input gets what is left; a reserve that
//! would leave no input room is given back (output clamped
//! to the room the input leaves). History is trimmed rather
//! than refused: system/developer messages and the trailing
//! non-assistant run (the current turn) are preserved, the
//! first six older turns are kept verbatim, and the middle
//! is dropped (head turns then drop from the end closest to
//! the middle). Orphaned tool results left by the trim are
//! removed. A request still over the input budget after
//! trimming is refused (400, Go message verbatim); every
//! declared output-budget spelling is clamped to the room
//! left. Zero/absent limit returns `None` — the caller
//! forwards the original body byte-identical.

use router_translator::value::Value;

use super::{Denial, denial};

/// Older turns kept verbatim before the middle drops
/// (Go `headKeep`).
const HEAD_KEEP: usize = 6;
/// Fraction of the window the history budget targets
/// (Go `historyBudgetFraction`).
const HISTORY_BUDGET_FRACTION: f64 = 0.8;
/// Characters per estimated token (Go `charsPerToken`).
const CHARS_PER_TOKEN: f64 = 4.0;

/// Output-budget spellings across dialects (Go
/// `outputBudgetFields`): every one present is clamped.
const OUTPUT_BUDGET_FIELDS: [&str; 3] =
    ["max_tokens", "max_completion_tokens", "max_output_tokens"];

/// Split a window into `(window, max_input, reserved_output)`
/// (Go `contextAllowance`): window is the smaller of the key
/// ceiling and the model window (0 = unknown); the output
/// reserve is the smaller declared/model allowance; a
/// reserve leaving no input room is given back whole.
fn context_allowance(
    limit: i64,
    model_window: i64,
    model_max_output: i64,
    declared_output: i64,
) -> (i64, i64, i64) {
    let mut window = model_window;
    if limit > 0 && (window == 0 || limit < window) {
        window = limit;
    }
    let mut reserved = model_max_output;
    if declared_output > 0 && (reserved == 0 || declared_output < reserved) {
        reserved = declared_output;
    }
    if reserved > window {
        reserved = window;
    }
    let mut max_input = window - reserved;
    if max_input <= 0 {
        reserved = 0;
        max_input = window;
    }
    (window, max_input, reserved)
}

fn number_field(req: &Value, field: &str) -> Option<i64> {
    req.get(field)
        .and_then(Value::as_f64)
        .map(router_core::convert::saturating_int64)
}

fn declared_output(req: &Value) -> i64 {
    OUTPUT_BUDGET_FIELDS
        .iter()
        .find_map(|field| number_field(req, field))
        .unwrap_or(0)
}

fn role_of(item: &Value) -> &str {
    item.get("role").and_then(Value::as_str).unwrap_or("")
}

/// Estimated character length of one message's content
/// carrier (Go `blockLen` over `itemContent`): string
/// length, block text lengths, 50 per non-text block.
fn block_len(content: Option<&Value>) -> i64 {
    match content {
        Some(Value::String(s)) => i64::try_from(s.len()).unwrap_or(i64::MAX),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .map(|block| match block.get("text").and_then(Value::as_str) {
                Some(text) if !text.is_empty() => i64::try_from(text.len()).unwrap_or(i64::MAX),
                _ => 50,
            })
            .sum(),
        _ => 0,
    }
}

fn item_len(item: &Value) -> i64 {
    block_len(item.get("content").or_else(|| item.get("parts")))
}

fn content_len(items: &[Value]) -> i64 {
    items.iter().map(item_len).sum()
}

/// The conversation array key (`messages`/`input`/`contents`,
/// Go `historyArray`).
fn history_key(req: &Value) -> Option<&'static str> {
    ["messages", "input", "contents"]
        .into_iter()
        .find(|key| matches!(req.get(key), Some(Value::Array(_))))
}

fn history_items(req: &Value) -> Option<(&'static str, Vec<Value>)> {
    let key = history_key(req)?;
    match req.get(key) {
        Some(Value::Array(items)) => Some((key, items.clone())),
        _ => None,
    }
}

fn set_history(req: &mut Value, key: &str, items: Vec<Value>) {
    if let Value::Object(members) = req {
        for (name, value) in members.iter_mut() {
            if name == key {
                *value = Value::Array(items);
                return;
            }
        }
    }
}

/// Drop the conversation's middle to fit `context_window`
/// (Go `stripHistoryForContext`): system/developer first,
/// then up to [`HEAD_KEEP`] older turns, then the trailing
/// non-assistant run. Returns `None` when nothing drops.
fn strip_history(req: &Value, context_window: i64) -> Option<Value> {
    let (key, arr) = history_items(req)?;
    if arr.is_empty() {
        return None;
    }
    let (mut system, mut rest): (Vec<Value>, Vec<Value>) = (Vec::new(), Vec::new());
    for item in arr {
        if matches!(role_of(&item), "system" | "developer") {
            system.push(item);
        } else {
            rest.push(item);
        }
    }
    if rest.is_empty() {
        return None;
    }
    // Trailing run after the last assistant/model entry.
    let tail_start = rest
        .iter()
        .rposition(|item| matches!(role_of(item), "assistant" | "model"))
        .map_or(0, |index| index + 1);
    let tail: Vec<Value> = rest.split_off(tail_start);
    let older = rest;
    if older.is_empty() {
        return None;
    }
    let window = if context_window <= 0 {
        200_000
    } else {
        context_window
    };
    let budget = router_core::convert::saturating_int64(
        router_core::convert::float64_from_i64(window) * HISTORY_BUDGET_FRACTION * CHARS_PER_TOKEN,
    );
    let keep = HEAD_KEEP.min(older.len());
    let mut head: Vec<Value> = older[..keep].to_vec();
    let mut total = content_len(&system) + content_len(&head) + content_len(&tail);
    while total > budget && !head.is_empty() {
        total -= item_len(&head[head.len() - 1]);
        head.pop();
    }
    if head.len() == older.len() {
        return None;
    }
    let mut trimmed = system;
    trimmed.extend(head);
    trimmed.extend(tail);
    let mut out = req.clone();
    set_history(&mut out, key, trimmed);
    Some(repair_tool_pairing(out))
}

fn tool_call_ids(msg: &Value, into: &mut std::collections::HashSet<String>) {
    if let Some(Value::Array(blocks)) = msg.get("content") {
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("tool_use")
                && let Some(id) = block
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
            {
                into.insert(id.to_string());
            }
        }
    }
    if let Some(Value::Array(calls)) = msg.get("tool_calls") {
        for call in calls {
            if let Some(id) = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                into.insert(id.to_string());
            }
        }
    }
}

/// Remove tool results whose call was trimmed away (Go
/// `repairToolPairing`): `OpenAI` `role: "tool"` messages and
/// Anthropic `tool_result` blocks, walked in order so a
/// result survives only when its call was already seen.
fn repair_tool_pairing(req: Value) -> Value {
    let Some((key, arr)) = history_items(&req) else {
        return req;
    };
    if arr.is_empty() {
        return req;
    }
    let mut known: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut changed = false;
    let mut out: Vec<Value> = Vec::with_capacity(arr.len());
    for msg in arr {
        if role_of(&msg) == "tool"
            && let Some(id) = msg
                .get("tool_call_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            && !known.contains(id)
        {
            changed = true;
            continue;
        }
        if let Some(Value::Array(blocks)) = msg.get("content") {
            let kept: Vec<Value> = blocks
                .iter()
                .filter(|block| {
                    !(block.get("type").and_then(Value::as_str) == Some("tool_result")
                        && block
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .is_some_and(|id| !id.is_empty() && !known.contains(id)))
                })
                .cloned()
                .collect();
            if kept.len() != blocks.len() {
                changed = true;
                if kept.is_empty() {
                    continue;
                }
                let mut cloned = msg.clone();
                if let Value::Object(members) = &mut cloned {
                    for (name, value) in members.iter_mut() {
                        if name == "content" {
                            *value = Value::Array(kept.clone());
                        }
                    }
                }
                tool_call_ids(&cloned, &mut known);
                out.push(cloned);
                continue;
            }
        }
        tool_call_ids(&msg, &mut known);
        out.push(msg);
    }
    if !changed {
        return req;
    }
    let mut repaired = req;
    set_history(&mut repaired, key, out);
    repaired
}

/// Trim history toward `budget_tokens` input tokens (Go
/// `trimToContextBudget`): repeated middle-drops at halving
/// windows until the estimate fits or nothing more drops.
fn trim_to_budget(req: &Value, budget_tokens: i64) -> Value {
    let mut trimmed = req.clone();
    let mut used = estimate_prompt_tokens_map(&trimmed);
    let mut window = budget_tokens;
    while window > 0 && used > budget_tokens {
        let Some(candidate) = strip_history(&trimmed, window) else {
            break;
        };
        let candidate = repair_tool_pairing(candidate);
        let candidate_used = estimate_prompt_tokens_map(&candidate);
        if candidate_used >= used {
            break;
        }
        trimmed = candidate;
        used = candidate_used;
        window /= 2;
    }
    trimmed
}

/// Apply one key's context ceiling to a parsed request
/// (Go `applyKeyContextLimitMap`). `Ok(None)` = unchanged
/// (no ceiling, or already fits with no clamp needed);
/// `Ok(Some(body))` = trimmed/clamped body to forward;
/// `Err` = still over after trimming, refuse pre-dial.
///
/// # Errors
/// 400 `context_limit_exceeded` with Go's message when the
/// trimmed request still exceeds the input budget.
pub fn apply_context_limit(
    parsed: &Value,
    limit: i64,
    model_window: i64,
    model_max_output: i64,
) -> Result<Option<Value>, Denial> {
    if limit <= 0 {
        return Ok(None);
    }
    let (window, max_input, _) = context_allowance(
        limit,
        model_window,
        model_max_output,
        declared_output(parsed),
    );
    let mut req = parsed.clone();
    let mut used = estimate_prompt_tokens_map(&req);
    let mut trimmed = false;
    if used > max_input {
        req = trim_to_budget(&req, max_input);
        used = estimate_prompt_tokens_map(&req);
        if used > max_input {
            return Err(denial(
                400,
                format!(
                    "request context is {used} tokens, above this API key's \
                     {window}-token context limit"
                ),
                "context_limit_exceeded",
                None,
            ));
        }
        trimmed = true;
    }
    // The answer may not push the request past the ceiling:
    // clamp every declared spelling to the room left.
    let room = (window - used).max(1);
    for field in OUTPUT_BUDGET_FIELDS {
        if let Some(value) = number_field(&req, field)
            && value > room
            && let Value::Object(members) = &mut req
        {
            for (name, slot) in members.iter_mut() {
                if name == field {
                    *slot = Value::from(room);
                }
            }
            trimmed = true;
        }
    }
    Ok(trimmed.then_some(req))
}

/// Prompt-token estimate for the TPM charge, Go
/// `estimatePromptTokens` @`82f140b`: walk
/// messages/system/tools/input/contents (else `prompt`),
/// count string bytes + object key bytes, 4 per
/// number/bool/null, four chars per token, floor 1.
/// Nothing recognised falls back to raw body bytes /4.
#[must_use]
pub fn estimate_prompt_tokens(parsed: &router_translator::value::Value) -> i64 {
    let total = prompt_chars(parsed);
    if total == 0 {
        let raw = i64::try_from(parsed.to_json_string().len()).unwrap_or(i64::MAX);
        return (raw + 3) / 4;
    }
    ((total + 3) / 4).max(1)
}

/// Recognised prompt characters (Go `valueChars` walk over
/// messages/system/tools/input/contents, else `prompt`).
fn prompt_chars(parsed: &router_translator::value::Value) -> i64 {
    use router_translator::value::Value;
    fn chars(value: &Value) -> i64 {
        match value {
            Value::String(s) => i64::try_from(s.len()).unwrap_or(i64::MAX),
            Value::Number(_) | Value::Bool(_) | Value::Null | Value::Undefined => 4,
            Value::Array(items) => items.iter().map(chars).sum(),
            Value::Object(members) => members
                .iter()
                .map(|(key, item)| i64::try_from(key.len()).unwrap_or(i64::MAX) + chars(item))
                .sum(),
        }
    }
    let mut total: i64 = ["messages", "system", "tools", "input", "contents"]
        .iter()
        .filter_map(|key| parsed.get(key))
        .map(chars)
        .sum();
    if total == 0
        && let Some(prompt) = parsed.get("prompt")
    {
        total = chars(prompt);
    }
    total
}

/// Go `EstimatePromptTokensFromMap`: the context ceiling's
/// ruler. Nothing recognised measures 0 (no raw-body
/// fallback), so an atypical request is not trimmed on a
/// guess; the output clamp still binds it.
#[must_use]
pub fn estimate_prompt_tokens_map(parsed: &router_translator::value::Value) -> i64 {
    let total = prompt_chars(parsed);
    if total == 0 {
        return 0;
    }
    ((total + 3) / 4).max(1)
}
