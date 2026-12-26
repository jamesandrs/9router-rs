use crate::json::value::Value;
use crate::responses::{as_str, get, is_arr, items, members, parse_json, str_or};

pub(super) fn hold_markdown_boundary(text: &str) -> (&str, &str) {
    const MAX_MARKDOWN_HOLD: usize = 32;
    if text.is_empty() {
        return ("", "");
    }
    // Only the final line can end mid-opener: ```<info> with no
    // backtick/CR/LF in the info run.
    let line_start = text.rfind('\n').map_or(0, |i| i + 1);
    let final_line = &text[line_start..];
    if let Some(info) = final_line.strip_prefix("```")
        && !info.is_empty()
        && !info.contains(['`', '\r', '\n'])
    {
        if text.len() - line_start <= MAX_MARKDOWN_HOLD {
            return (&text[..line_start], final_line);
        }
        return (text, "");
    }
    let opener_context = |start: usize| {
        start == 0
            || !text[..start]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    for (marker, max_run) in [('`', 2), ('*', 3)] {
        let run = text.chars().rev().take_while(|c| *c == marker).count();
        if (1..=max_run).contains(&run) {
            let start = text.len() - run;
            if opener_context(start) {
                return (&text[..start], &text[start..]);
            }
        }
    }
    (text, "")
}

pub(super) fn extract_thinking_text(part: &Value) -> String {
    let thinking = get(part, "thinking");
    if let Some(s) = as_str(&thinking) {
        return s.to_string();
    }
    if is_arr(&thinking) {
        let mut out = String::new();
        for entry in items(&thinking) {
            if let Some(s) = as_str(&entry) {
                out.push_str(s);
            } else if let Some(s) = as_str(&get(&entry, "text")) {
                out.push_str(s);
            }
        }
        return out;
    }
    str_or(&get(part, "text"), "").to_string()
}

/// Go `extractContentParts` @`82f140b`: split a delta `content`
/// value into (visible text, thinking text). A string is all
/// visible; an array contributes its `text` parts to the visible
/// side and its `thinking` parts to the thinking side, in order;
/// every other shape contributes nothing.
pub(super) fn content_parts(content: &Value) -> (String, String) {
    if let Some(s) = as_str(content) {
        return (s.to_string(), String::new());
    }
    let (mut text, mut think) = (String::new(), String::new());
    if is_arr(content) {
        for part in items(content) {
            match str_or(&get(&part, "type"), "") {
                "thinking" => think.push_str(&extract_thinking_text(&part)),
                "text" => text.push_str(str_or(&get(&part, "text"), "")),
                _ => {}
            }
        }
    }
    (text, think)
}

/// Go `extractReasoningText` (`response_usage.go`) @`82f140b`:
/// first non-empty of `reasoning_content`, `reason_result`,
/// `reasoning`, `reasoning_details` (per entry `text` else
/// `content`; a bare string entry is its text), then thinking
/// parts inside an array `content`. Exactly one source wins;
/// sources never concatenate.
pub(super) fn extract_reasoning_text(delta: &Value) -> String {
    for key in ["reasoning_content", "reason_result", "reasoning"] {
        if let Some(value) = as_str(&get(delta, key))
            && !value.is_empty()
        {
            return value.to_string();
        }
    }
    let details = get(delta, "reasoning_details");
    if is_arr(&details) {
        let mut out = String::new();
        for detail in items(&details) {
            if let Some(s) = as_str(&detail) {
                out.push_str(s);
            } else if let Some(text) = as_str(&get(&detail, "text"))
                && !text.is_empty()
            {
                out.push_str(text);
            } else if let Some(content) = as_str(&get(&detail, "content")) {
                out.push_str(content);
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    content_parts(&get(delta, "content")).1
}

/// Go `extractCustomToolInput` @`82f140b`: unwrap the
/// `{"input":"..."}` chat envelope a custom tool's freeform
/// argument rides in; anything else (unparseable, non-object, or
/// a non-string `input`) passes through verbatim. Duplicate keys
/// are last-wins, as in Go's decoded maps.
pub(super) fn extract_custom_tool_input(arguments: &str) -> String {
    if let Some(parsed @ Value::Object(_)) = parse_json(arguments)
        && let Some(input) = members(&parsed)
            .into_iter()
            .rev()
            .find(|(key, _)| key == "input")
            .and_then(|(_, value)| as_str(&value).map(str::to_string))
    {
        return input;
    }
    arguments.to_string()
}
