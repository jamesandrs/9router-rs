use std::sync::OnceLock;

use regex::Regex;
use router_translator::value::Value;

// ---------- caveman input compression + auto-clarity ----------

fn regex(slot: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    slot.get_or_init(|| Regex::new(pattern).expect("static pattern"))
}

fn destructive_cmd() -> &'static Regex {
    static SLOT: OnceLock<Regex> = OnceLock::new();
    regex(
        &SLOT,
        concat!(
            r"(?i)(?:rm\s+(-[a-zA-Z]*r[a-zA-Z]*f|-[a-zA-Z]*f[a-zA-Z]*r|\-rf|",
            r"\-fr)\s+|DROP\s+(?:TABLE|DATABASE|SCHEMA|VIEW)|TRUNCATE\s+TABLE|",
            r"DELETE\s+FROM\s+\w+|format\s+[a-zA-Z]:|mkfs(?:\.\w+)?\s+|",
            r"dd\s+if=.*of=|fdisk\s+|parted\s+|shutdown\s+|reboot\s+|",
            r"init\s+[06]|chmod\s+-R\s+777)",
        ),
    )
}

fn security_risk() -> &'static Regex {
    static SLOT: OnceLock<Regex> = OnceLock::new();
    regex(
        &SLOT,
        concat!(
            r"(?i)(?:security\s+(?:warning|alert|vulnerability|issue|flaw|",
            r"incident)|cve-\d{4}-\d{4,}|privilege\s+escalation|",
            r"remote\s+code\s+execution|sql\s+injection|cross-site\s+scripting|",
            r"zero-day|0-day|ransomware|peringatan\s+keamanan|",
            r"kerentanan\s+keamanan|kebocoran\s+data)",
        ),
    )
}

fn detailed_request() -> &'static Regex {
    static SLOT: OnceLock<Regex> = OnceLock::new();
    regex(
        &SLOT,
        concat!(
            r"(?i)(?:(?:explain|clarify|elaborate|walk\s+me\s+through|",
            r"break\s+down)\s+in\s+detail|detailed\s+(?:explanation|analysis|",
            r"breakdown|guide|steps|walkthrough)|explain\s+(?:thoroughly|",
            r"comprehensively|deeply|step\s+by\s+step)|",
            r"step\s+by\s+step\s+explanation|comprehensive\s+analysis|",
            r"deep\s+dive|jelaskan\s+(?:secara\s+detail|secara\s+rinci|",
            r"dengan\s+jelas|langkah\s+demi\s+langkah)|analisis\s+(?:mendalam|",
            r"lengkap|komprehensif)|uraikan\s+secara\s+detail)",
        ),
    )
}

fn bypass_text(text: &str) -> bool {
    destructive_cmd().is_match(text)
        || security_risk().is_match(text)
        || detailed_request().is_match(text)
}

/// Go `ShouldBypassCaveman` over a request body: the last
/// three `messages[]`/`input[]` turns' string or block text;
/// with neither array, the raw body text (here the body's
/// serialization, the shape this lane holds).
#[must_use]
pub fn should_bypass_caveman(body: &Value) -> bool {
    for key in ["messages", "input"] {
        if let Some(Value::Array(items)) = body.get(key) {
            let start = items.len().saturating_sub(3);
            return items[start..].iter().any(|item| match item.get("content") {
                Some(Value::String(text)) => bypass_text(text),
                Some(Value::Array(blocks)) => blocks.iter().any(|block| {
                    block
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(bypass_text)
                }),
                _ => false,
            });
        }
    }
    bypass_text(&body.to_json_string())
}

fn greeting_lead() -> &'static Regex {
    static SLOT: OnceLock<Regex> = OnceLock::new();
    regex(
        &SLOT,
        concat!(
            r"(?i)^(?:hello|hi|hey(?:\s+there)?|good\s+(?:morning|afternoon|",
            r"evening)|halo|hai|selamat\s+(?:pagi|siang|sore|malam))[\s,!.-]+",
        ),
    )
}

fn request_lead() -> &'static Regex {
    static SLOT: OnceLock<Regex> = OnceLock::new();
    regex(
        &SLOT,
        concat!(
            r"(?i)^(?:can\s+you\s+please\s+help\s+me\s+to|",
            r"could\s+you\s+please\s+help\s+me\s+to|please\s+help\s+me\s+to|",
            r"can\s+you\s+please\s+help\s+me|could\s+you\s+please\s+help\s+me|",
            r"please\s+help\s+me|can\s+you\s+please|could\s+you\s+please|",
            r"would\s+you\s+please|would\s+you\s+mind|please\s+kindly|please|",
            r"kindly|bisa\s+tolong\s+bantu\s+saya\s+untuk|",
            r"tolong\s+bantu\s+saya\s+untuk|bisa\s+tolong\s+bantu\s+saya|",
            r"tolong\s+bantu\s+saya|bisa\s+tolong|tolong|mohon|",
            r"i\s+want\s+you\s+to|i\s+would\s+like\s+you\s+to|",
            r"i\s+need\s+you\s+to|i'd\s+like\s+you\s+to|bantu\s+saya\s+untuk|",
            r"can\s+you|could\s+you)[\s,]+",
        ),
    )
}

fn pleasant_tail() -> &'static Regex {
    static SLOT: OnceLock<Regex> = OnceLock::new();
    regex(
        &SLOT,
        concat!(
            r"(?i)[\s,!.-]*(?:thank\s+you\s+(?:so\s+much|very\s+much|",
            r"in\s+advance)|thank\s+you|thanks\s+a\s+lot|many\s+thanks|thanks|",
            r"terima\s+kasih\s+banyak|terima\s+kasih|makasih)[\s,!.-]*$",
        ),
    )
}

/// Go `CompressInputPrompt`: strip greeting/request leads and
/// pleasant tails (English + Indonesian), unless the matched
/// span contains a preserve keyword (comma list, trimmed,
/// lower-cased). Empty result falls back to the trimmed input.
#[must_use]
pub fn compress_input_prompt(text: &str, preserve_keywords: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let preserved: Vec<String> = preserve_keywords
        .split(',')
        .map(|kw| kw.trim().to_lowercase())
        .filter(|kw| !kw.is_empty())
        .collect();
    let is_preserved = |span: &str| {
        let lower = span.to_lowercase();
        preserved.iter().any(|kw| lower.contains(kw.as_str()))
    };
    let mut current = trimmed.to_string();
    if let Some(found) = greeting_lead().find(&current)
        && !is_preserved(found.as_str())
    {
        current = current[found.end()..].trim().to_string();
    }
    if let Some(found) = request_lead().find(&current)
        && !is_preserved(found.as_str())
    {
        current = current[found.end()..].trim().to_string();
    }
    if let Some(found) = pleasant_tail().find(&current)
        && !is_preserved(found.as_str())
    {
        current = current[..found.start()].trim().to_string();
    }
    let current = current.trim_start_matches([',', ';', ':', '-', ' ']);
    if current.is_empty() {
        trimmed.to_string()
    } else {
        current.to_string()
    }
}

/// Go `CompressInputMessages`: compress user turns in
/// `messages[]` (else `input[]`); string content and
/// `type:"text"` blocks only.
#[must_use]
pub fn compress_input_messages(body: &Value, preserve_keywords: &str) -> (Value, bool) {
    let (key, items) = match body.get("messages") {
        Some(Value::Array(items)) => ("messages", items),
        _ => match body.get("input") {
            Some(Value::Array(items)) => ("input", items),
            _ => return (body.clone(), false),
        },
    };
    if items.is_empty() {
        return (body.clone(), false);
    }
    let mut items = items.clone();
    let mut modified = false;
    for item in &mut items {
        if item.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        match item.get("content").cloned() {
            Some(Value::String(text)) if !text.is_empty() => {
                let compressed = compress_input_prompt(&text, preserve_keywords);
                if compressed != text && !compressed.is_empty() {
                    *item = item.with("content", Value::from(compressed));
                    modified = true;
                }
            }
            Some(Value::Array(blocks)) => {
                let mut blocks = blocks;
                for block in &mut blocks {
                    if block.get("type").and_then(Value::as_str) != Some("text") {
                        continue;
                    }
                    if let Some(text) = block.get("text").and_then(Value::as_str)
                        && !text.is_empty()
                    {
                        let compressed = compress_input_prompt(text, preserve_keywords);
                        if compressed != text && !compressed.is_empty() {
                            *block = block.with("text", Value::from(compressed));
                            modified = true;
                        }
                    }
                }
                *item = item.with("content", Value::Array(blocks));
            }
            _ => {}
        }
    }
    if modified {
        (body.with(key, Value::Array(items)), true)
    } else {
        (body.clone(), false)
    }
}
