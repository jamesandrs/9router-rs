use crate::json::value::Value;
use crate::responses::{
    as_str, get, is_arr, is_obj, items, js_stringify, js_template, js_trim, mem, nullish, obj,
    str_or, str_val, truthy,
};

/// Go `stripAnthropicBillingHeader`: leading
/// `x-anthropic-billing-header:…` line (case-insensitive)
/// removed per system block; it changes every Claude Code
/// turn and splits the cached prefix.
fn strip_billing_header(text: &str) -> &str {
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("x-anthropic-billing-header:") {
        match text.find('\n') {
            Some(i) => &text[i + 1..],
            None => "",
        }
    } else {
        text
    }
}

pub(super) fn normalize_text(x: &Value) -> Option<String> {
    if nullish(x) {
        return None;
    }
    if let Some(s) = as_str(x) {
        let t = strip_billing_header(s);
        return (!js_trim(t).is_empty()).then(|| t.to_string());
    }
    if is_arr(x) {
        let mut parts: Vec<String> = Vec::new();
        for b in items(x) {
            if !is_obj(&b) {
                continue;
            }
            if let Some(t) = as_str(&get(&b, "text")) {
                let t = strip_billing_header(t);
                if !t.is_empty() {
                    parts.push(t.to_string());
                }
            }
        }
        let t = parts.join("\n");
        return (!js_trim(&t).is_empty()).then_some(t);
    }
    None
}

pub(super) fn blocks_to_text(blocks: &[Value]) -> String {
    let mut texts: Vec<String> = Vec::new();
    for b in blocks {
        if is_obj(b)
            && let Some(t) = as_str(&get(b, "text"))
            && !t.is_empty()
        {
            texts.push(t.to_string());
        }
    }
    texts.join("\n")
}

/// `OpenAI` text part; Go `omitempty` drops an empty `text`.
pub(super) fn text_part(text: &str) -> Value {
    if text.is_empty() {
        obj(vec![mem("type", str_val("text"))])
    } else {
        obj(vec![
            mem("type", str_val("text")),
            mem("text", str_val(text)),
        ])
    }
}

/// Anthropic image block -> `OpenAI` `image_url` part, or `null` when
/// the block is not a usable image. Base64 sources emit even with an
/// empty media type/data (Go `request_message.go` / JS
/// `claude-to-openai.js:197`); a `url` source is retained as a
/// deliberate improvement over Go/JS, which drop it.
#[must_use]
pub fn image_to_open_ai(block: &Value) -> Value {
    if !is_obj(block) || str_or(&get(block, "type"), "") != "image" {
        return Value::Null;
    }
    let source = get(block, "source");
    if !is_obj(&source) {
        return Value::Null;
    }
    if str_or(&get(&source, "type"), "") == "base64" {
        let url = format!(
            "data:{};base64,{}",
            js_template(&get(&source, "media_type")),
            js_template(&get(&source, "data"))
        );
        return obj(vec![
            mem("type", str_val("image_url")),
            mem("image_url", obj(vec![mem("url", str_val(&url))])),
        ]);
    }
    if str_or(&get(&source, "type"), "") == "url" && truthy(&get(&source, "url")) {
        return obj(vec![
            mem("type", str_val("image_url")),
            mem("image_url", obj(vec![mem("url", get(&source, "url"))])),
        ]);
    }
    Value::Null
}

/// Anthropic document block -> `OpenAI` `file` part (Go
/// `request_message.go:95`): base64 source only, `file_data` data
/// URI; url/text sources drop, as in Go (JS has no document case).
pub(super) fn document_to_open_ai(block: &Value) -> Value {
    if !is_obj(block) || str_or(&get(block, "type"), "") != "document" {
        return Value::Null;
    }
    let source = get(block, "source");
    if !is_obj(&source) || str_or(&get(&source, "type"), "") != "base64" {
        return Value::Null;
    }
    let url = format!(
        "data:{};base64,{}",
        js_template(&get(&source, "media_type")),
        js_template(&get(&source, "data"))
    );
    obj(vec![
        mem("type", str_val("file")),
        mem("file", obj(vec![mem("file_data", str_val(&url))])),
    ])
}

/// Tool-result content split Go-style: text parts joined `\n`
/// (empty text parts kept), base64 images lifted out for the
/// following user turn (media type defaults `image/png`), and a
/// non-string/non-array content stringified raw.
pub(super) fn tool_result_content(content: &Value) -> (String, Vec<Value>) {
    if let Some(s) = as_str(content) {
        return (s.to_string(), Vec::new());
    }
    if is_arr(content) {
        let mut parts: Vec<String> = Vec::new();
        let mut images: Vec<Value> = Vec::new();
        for b in items(content) {
            if !is_obj(&b) {
                continue;
            }
            match str_or(&get(&b, "type"), "") {
                "text" => parts.push(str_or(&get(&b, "text"), "").to_string()),
                "image" => {
                    let source = get(&b, "source");
                    if is_obj(&source) && str_or(&get(&source, "type"), "") == "base64" {
                        let media_owned = str_or(&get(&source, "media_type"), "").to_string();
                        let media = if media_owned.is_empty() {
                            "image/png"
                        } else {
                            &media_owned
                        };
                        let url =
                            format!("data:{media};base64,{}", js_template(&get(&source, "data")));
                        images.push(obj(vec![
                            mem("type", str_val("image_url")),
                            mem("image_url", obj(vec![mem("url", str_val(&url))])),
                        ]));
                    }
                }
                _ => {}
            }
        }
        return (parts.join("\n"), images);
    }
    if nullish(content) {
        return (String::new(), Vec::new());
    }
    (js_stringify(content), Vec::new())
}

/// Go `emptyToolInput`: nil, empty object, or blank/`{}`/`null`
/// string carries no arguments.
pub(super) fn empty_tool_input(input: &Value) -> bool {
    match input {
        Value::Null | Value::Undefined => true,
        Value::Object(members) => members.is_empty(),
        Value::String(text) => matches!(js_trim(text), "" | "{}" | "null"),
        _ => false,
    }
}
