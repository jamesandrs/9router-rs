//! Fusion panel cores: body shaping, judge prompt,
//! answer extraction, quorum collection.

use router_translator::value::Value;

use super::body::{message, obj_members, without_keys};

/// Panel cap (Jayden 2026-12-23): first 5 resolved members
/// in stored order, plus the judge.
pub const PANEL_CAP: usize = 5;
/// Answers needed before stragglers get a grace window.
pub const FUSION_MIN_PANEL: usize = 2;
/// Grace for stragglers once quorum is reached (ms).
pub const FUSION_GRACE_MS: i64 = 8_000;
/// Absolute panel cap (ms).
pub const FUSION_HARD_MS: i64 = 90_000;

/// Go `flattenToolHistory`: tool turns become user prose,
/// assistant `tool_calls` inline as `[Call tool name(args)]`.
/// Non-object entries and other turns pass through verbatim.
#[must_use]
pub fn flatten_tool_history(messages: &[Value]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len());
    for msg in messages {
        if obj_members(msg).is_none() {
            out.push(msg.clone());
            continue;
        }
        let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
        let content_owned = content_text(msg.get("content"));
        let content = content_owned.as_str();
        if role == "tool" {
            out.push(message("user", &format!("[Tool result]\n{content}")));
            continue;
        }
        if role == "assistant"
            && let Some(Value::Array(calls)) = msg.get("tool_calls")
            && !calls.is_empty()
        {
            let mut text = String::new();
            if !content.is_empty() {
                text.push_str(content);
                text.push('\n');
            }
            for call in calls {
                let function = call.get("function");
                let name = function
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let args_owned = match function.and_then(|f| f.get("arguments")) {
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_json_string(),
                    None => String::new(),
                };
                let args = args_owned.as_str();
                let _ = std::fmt::Write::write_fmt(
                    &mut text,
                    format_args!("[Call tool {name}({args})]"),
                );
            }
            out.push(message("assistant", text.trim()));
            continue;
        }
        out.push(msg.clone());
    }
    out
}

/// Panel body: tools stripped, forced non-streaming, tool
/// history flattened to prose. `stream_options` strip and
/// `input[]` flatten are the JS adoptions over Go.
#[must_use]
pub fn panel_body(body: &Value) -> Value {
    let mut out = without_keys(
        body,
        &[
            "tools",
            "tool_choice",
            "stream_options",
            "functions",
            "function_call",
            "parallel_tool_calls",
        ],
    );
    if let Some(Value::Array(messages)) = out.get("messages").cloned() {
        out = out.with("messages", Value::Array(flatten_tool_history(&messages)));
    } else if let Some(Value::Array(input)) = out.get("input").cloned() {
        out = out.with("input", Value::Array(flatten_tool_history(&input)));
    }
    out.with("stream", Value::Bool(false))
}

/// Go `buildJudgePrompt`, byte-exact: anonymized
/// `[Source N]` panel, judge analyzes then answers.
#[must_use]
pub fn build_judge_prompt(answers: &[(String, String)]) -> String {
    let mut panel = String::new();
    for (i, (_, text)) in answers.iter().enumerate() {
        let _ =
            std::fmt::Write::write_fmt(&mut panel, format_args!("[Source {}]\n{text}\n\n", i + 1));
    }
    format!(
        "You are the JUDGE in a model-fusion panel. {} expert models independently answered the user's most recent request. Their responses are below, anonymized by source.\n\nDo NOT mention that multiple models were used, and do NOT refer to the sources. Produce ONE authoritative final answer addressed directly to the user.\n\nFirst, internally analyze the panel along these dimensions: consensus (points most sources agree on — treat as higher-confidence), contradictions (where they disagree — resolve with your own judgment), partial coverage, unique insights only one source surfaced, and blind spots every source missed. Then write the best possible final answer grounded in that analysis — more complete and correct than any single response, with no filler.\n\n=== PANEL RESPONSES ===\n{panel}=== END PANEL RESPONSES ===\n\nNow write the final answer to the user's original request.",
        answers.len()
    )
}

/// Go `appendUserTurn`: append to `messages[]`, else
/// `input[]`, else a fresh `messages[]`.
#[must_use]
pub fn append_user_turn(body: &Value, content: &str) -> Value {
    let turn = message("user", content);
    if let Some(Value::Array(messages)) = body.get("messages").cloned() {
        let mut messages = messages;
        messages.push(turn);
        return body.with("messages", Value::Array(messages));
    }
    if let Some(Value::Array(input)) = body.get("input").cloned() {
        let mut input = input;
        input.push(turn);
        return body.with("input", Value::Array(input));
    }
    body.with("messages", Value::Array(vec![turn]))
}

/// Panel answer text from a buffered leg reply: chat JSON
/// `choices[0].message.content` (string or text parts),
/// Responses `output[].content[].output_text`, or SSE
/// frames (`choices[].delta.content` accumulated, last
/// complete message wins). Empty when unparseable — the
/// leg then counts as no answer, as Go.
#[must_use]
pub fn extract_panel_text(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    if let Ok(value) = Value::parse(&text) {
        let extracted = extract_from_value(&value);
        if !extracted.is_empty() {
            return extracted;
        }
    }
    let mut streamed = String::new();
    for line in text.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(value) = Value::parse(data) else {
            continue;
        };
        if let Some(Value::Array(choices)) = value.get("choices") {
            for choice in choices {
                if let Some(delta) = choice.get("delta")
                    && let Some(part) = delta.get("content").and_then(Value::as_str)
                {
                    streamed.push_str(part);
                }
                if let Some(msg) = choice.get("message") {
                    let whole = content_text(msg.get("content"));
                    if !whole.is_empty() {
                        streamed = whole;
                    }
                }
            }
        }
        if value.get("type").and_then(Value::as_str) == Some("response.output_text.delta")
            && let Some(part) = value.get("delta").and_then(Value::as_str)
        {
            streamed.push_str(part);
        }
    }
    streamed
}

fn content_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.as_str())
                    .map(str::to_string)
                    .or_else(|| match part.get("type").and_then(Value::as_str) {
                        Some("tool_result") => Some(format!(
                            "[Tool result]\n{}",
                            content_text(part.get("content"))
                        )),
                        Some("image" | "image_url" | "input_image") => Some("[Image]".to_string()),
                        Some("tool_use") => Some(format!(
                            "[Call tool {}({})]",
                            part.get("name").and_then(Value::as_str).unwrap_or(""),
                            part.get("input")
                                .map_or_else(String::new, Value::to_json_string)
                        )),
                        _ => None,
                    })
            })
            .collect::<String>(),
        _ => String::new(),
    }
}

fn extract_from_value(value: &Value) -> String {
    if let Some(Value::Array(choices)) = value.get("choices")
        && let Some(first) = choices.first()
    {
        return content_text(first.get("message").and_then(|m| m.get("content")));
    }
    if let Some(Value::Array(output)) = value.get("output") {
        let mut text = String::new();
        for item in output {
            if let Some(Value::Array(parts)) = item.get("content") {
                for part in parts {
                    if part.get("type").and_then(Value::as_str) == Some("output_text")
                        && let Some(part_text) = part.get("text").and_then(Value::as_str)
                    {
                        text.push_str(part_text);
                    }
                }
            }
        }
        return text;
    }
    String::new()
}

/// Cap selection: first `cap` in stored order run, the rest
/// are returned for the driver's named skip log.
#[must_use]
pub fn select_panel<T: Clone>(members: &[T], cap: usize) -> (Vec<T>, Vec<T>) {
    let split = cap.min(members.len());
    (members[..split].to_vec(), members[split..].to_vec())
}

/// Quorum-grace collection state machine (Go `collectPanel`
/// / JS `collectPanel`), fake-clock driven: the async
/// driver feeds settle events and timer expiries, this core
/// decides when collection is done. Quorum clamps to panel
/// size (JS).
#[derive(Debug, Clone)]
pub struct PanelCollector {
    total: usize,
    min_panel: usize,
    grace_ms: i64,
    hard_deadline: i64,
    settled: usize,
    ok: usize,
    grace_deadline: Option<i64>,
}

impl PanelCollector {
    #[must_use]
    pub fn new(total: usize, min_panel: usize, grace_ms: i64, hard_ms: i64, start_ms: i64) -> Self {
        Self {
            total,
            min_panel: min_panel.max(1).min(total.max(1)),
            grace_ms,
            hard_deadline: start_ms + hard_ms,
            settled: 0,
            ok: 0,
            grace_deadline: None,
        }
    }

    /// One leg settled at `now_ms`; true when collection is
    /// complete (all settled).
    pub fn on_settled(&mut self, ok: bool, now_ms: i64) -> bool {
        self.settled += 1;
        if ok {
            self.ok += 1;
            if self.ok >= self.min_panel && self.grace_deadline.is_none() {
                self.grace_deadline = Some(now_ms + self.grace_ms);
            }
        }
        self.settled >= self.total
    }

    /// Next timer expiry the driver must wake for.
    #[must_use]
    pub fn next_deadline(&self) -> i64 {
        match self.grace_deadline {
            Some(grace) => grace.min(self.hard_deadline),
            None => self.hard_deadline,
        }
    }

    /// True when grace or hard timeout has fired by `now_ms`.
    #[must_use]
    pub fn expired(&self, now_ms: i64) -> bool {
        now_ms >= self.next_deadline()
    }

    #[must_use]
    pub fn ok_count(&self) -> usize {
        self.ok
    }
}
