//! Smart-router cores: state extraction, choice
//! parsing/ordering, threshold, sticky pins, session id.

use std::collections::BTreeMap;

use router_translator::value::Value;

use super::body::obj_members;

/// Default System One router model (Go/JS default).
pub const SMART_DEFAULT_ROUTER: &str = "oc/jev-1.13-free";
/// System One evaluation bound (ms).
pub const SMART_TIMEOUT_MS: u64 = 8_000;
/// Prompt text cap sent to the classifier (chars, Go bytes
/// after trim — see `truncate_smart_state`).
pub const SMART_MAX_STATE: usize = 2_000;
/// Session pin idle TTL (ms).
pub const SMART_STICKY_TTL_MS: i64 = 2 * 60 * 60 * 1_000;
/// Sticky store ceiling; oldest quarter pruned past it.
pub const SMART_MAX_STICKY: usize = 5_000;
/// Smart Switch confidence floor default.
pub const SMART_DEFAULT_THRESHOLD: f64 = 0.8;

/// Text of a smart-state content value (Go `smartTextOf`).
fn smart_text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| match part {
                Value::String(text) => Some(text.clone()),
                Value::Object(_) => {
                    let kind = part.get("type").and_then(Value::as_str).unwrap_or("");
                    if matches!(kind, "text" | "input_text" | "output_text") {
                        part.get("text").and_then(Value::as_str).map(str::to_string)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

/// Go `truncateSmartState`: trim, then cap. Go caps bytes
/// (can split UTF-8); Rust caps on a char boundary at or
/// below the cap — classified divergence, classifier input
/// only.
#[must_use]
pub fn truncate_smart_state(text: &str) -> String {
    let text = text.trim();
    if text.len() <= SMART_MAX_STATE {
        return text.to_string();
    }
    let mut end = SMART_MAX_STATE;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// Go `extractSmartPromptState`: latest user turn from
/// `messages[]` / `input[]` / string `prompt` / string
/// `input`, truncated to the classifier cap. Only this
/// latest turn leaves the router (privacy bound, Pax).
#[must_use]
pub fn extract_smart_state(body: &Value) -> String {
    if let Some(Value::Array(messages)) = body.get("messages")
        && !messages.is_empty()
    {
        for msg in messages.iter().rev() {
            if obj_members(msg).is_none() {
                continue;
            }
            let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
            let has_role_no_content = !role.is_empty() && msg.get("content").is_none();
            if role == "user" || !has_role_no_content {
                let text = smart_text_of(msg.get("content"));
                if !text.trim().is_empty() {
                    return truncate_smart_state(&text);
                }
            }
        }
        return truncate_smart_state(&smart_text_of(last_content(messages)));
    }
    if let Some(Value::Array(input)) = body.get("input")
        && !input.is_empty()
    {
        for msg in input.iter().rev() {
            if obj_members(msg).is_none() {
                continue;
            }
            if msg.get("type").and_then(Value::as_str) == Some("message") {
                let text = smart_text_of(msg.get("content"));
                if !text.trim().is_empty() {
                    return truncate_smart_state(&text);
                }
            }
        }
        return truncate_smart_state(&smart_text_of(last_content(input)));
    }
    if let Some(prompt) = body.get("prompt").and_then(Value::as_str)
        && !prompt.trim().is_empty()
    {
        return truncate_smart_state(prompt);
    }
    if let Some(input) = body.get("input").and_then(Value::as_str)
        && !input.trim().is_empty()
    {
        return truncate_smart_state(input);
    }
    String::new()
}

fn last_content(messages: &[Value]) -> Option<&Value> {
    let last = messages.last()?;
    if obj_members(last).is_some() {
        if let Some(content) = last.get("content") {
            return Some(content);
        }
        return last.get("text");
    }
    None
}

/// Go `buildSmartCriteria`: member ids as choice keys with
/// null descriptions, trimmed, empties dropped.
#[must_use]
pub fn build_smart_criteria(models: &[String]) -> Value {
    let mut members: Vec<(String, Value)> = Vec::new();
    for model in models {
        let trimmed = model.trim();
        if !trimmed.is_empty() && !members.iter().any(|(k, _)| k == trimmed) {
            members.push((trimmed.to_string(), Value::Null));
        }
    }
    Value::Object(members)
}

/// One parsed System One routing decision.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartChoice {
    pub choice: String,
    pub confidence: Option<f64>,
    pub probabilities: BTreeMap<String, f64>,
}

/// Go `parseSmartRouteAnswer`: `answers.route` choice /
/// confidence / probabilities; empty choice is no decision.
#[must_use]
pub fn parse_smart_answer(body: &[u8]) -> Option<SmartChoice> {
    let value = Value::parse(&String::from_utf8_lossy(body)).ok()?;
    let route = value.get("answers")?.get("route")?;
    let choice = route.get("choice").and_then(Value::as_str)?.trim();
    if choice.is_empty() {
        return None;
    }
    let confidence = route.get("confidence").and_then(Value::as_f64);
    let mut probabilities = BTreeMap::new();
    if let Some(Value::Object(probs)) = route.get("probabilities") {
        for (key, prob) in probs {
            if let Some(n) = prob.as_f64() {
                probabilities.insert(key.clone(), n);
            }
        }
    }
    Some(SmartChoice {
        choice: choice.to_string(),
        confidence,
        probabilities,
    })
}

/// Go `orderModelsBySmartChoice`: choice first, rest by
/// probability descending, stable on ties and on missing
/// probabilities; choice outside the combo changes nothing.
#[must_use]
pub fn order_by_smart_choice(models: &[String], choice: Option<&SmartChoice>) -> Vec<String> {
    let out = models.to_vec();
    let Some(choice) = choice else {
        return out;
    };
    if out.len() <= 1 || !out.contains(&choice.choice) {
        return out;
    }
    let mut others: Vec<String> = out
        .iter()
        .filter(|m| *m != &choice.choice)
        .cloned()
        .collect();
    if !choice.probabilities.is_empty() {
        // Insertion sort, Go parity: ties keep relative order.
        for i in 1..others.len() {
            let mut j = i;
            while j > 0
                && choice.probabilities.get(&others[j]).copied().unwrap_or(0.0)
                    > choice
                        .probabilities
                        .get(&others[j - 1])
                        .copied()
                        .unwrap_or(0.0)
            {
                others.swap(j, j - 1);
                j -= 1;
            }
        }
    }
    let mut ordered = vec![choice.choice.clone()];
    ordered.extend(others);
    ordered
}

/// Go `smartSwitchThreshold` ladder.
#[must_use]
pub fn smart_threshold(policy: &str, custom: Option<f64>) -> f64 {
    let policy = policy.trim().to_lowercase();
    let threshold = custom.unwrap_or(0.0);
    match policy.as_str() {
        "custom" => {
            if threshold > 0.0 {
                return threshold;
            }
        }
        "smart-switch-70" => return 0.7,
        "smart-switch-90" => return 0.9,
        _ => {
            if (policy.starts_with("smart-switch") || policy == "smart" || policy.is_empty())
                && threshold > 0.0
            {
                return threshold;
            }
        }
    }
    SMART_DEFAULT_THRESHOLD
}

/// Session pin store (Go `smart_router_sticky.go`): key
/// `combo:session`, TTL 2h, cap 5000, prune expired then
/// oldest quarter. Clock injected.
#[derive(Debug, Default)]
pub struct SmartSticky {
    pub(super) entries: BTreeMap<String, (String, i64)>,
}

impl SmartSticky {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn key(combo: &str, session: &str) -> String {
        format!("{combo}:{session}")
    }

    /// Pinned model when live and still a combo member;
    /// expired or departed pins are dropped. Refreshes
    /// last-used on hit (Go parity).
    pub fn get(&mut self, combo: &str, session: &str, models: &[String], now_ms: i64) -> String {
        if combo.is_empty() || session.is_empty() || models.is_empty() {
            return String::new();
        }
        let key = Self::key(combo, session);
        let Some((model, last_used)) = self.entries.get(&key).cloned() else {
            return String::new();
        };
        if now_ms - last_used > SMART_STICKY_TTL_MS || !models.contains(&model) {
            self.entries.remove(&key);
            return String::new();
        }
        self.entries.insert(key, (model.clone(), now_ms));
        model
    }

    pub fn set(&mut self, combo: &str, session: &str, model: &str, now_ms: i64) {
        if combo.is_empty() || session.is_empty() || model.is_empty() {
            return;
        }
        self.prune(now_ms);
        self.entries
            .insert(Self::key(combo, session), (model.to_string(), now_ms));
    }

    /// Drop one session's pin, or every pin of a combo when
    /// `session` is empty; empty combo clears all (Go).
    pub fn clear(&mut self, combo: &str, session: &str) {
        if combo.is_empty() {
            self.entries.clear();
            return;
        }
        if !session.is_empty() {
            self.entries.remove(&Self::key(combo, session));
            return;
        }
        let prefix = format!("{combo}:");
        self.entries.retain(|key, _| !key.starts_with(&prefix));
    }

    fn prune(&mut self, now_ms: i64) {
        if self.entries.len() < SMART_MAX_STICKY {
            return;
        }
        self.entries
            .retain(|_, (_, last_used)| now_ms - *last_used <= SMART_STICKY_TTL_MS);
        if self.entries.len() < SMART_MAX_STICKY {
            return;
        }
        let mut aged: Vec<(String, i64)> = self
            .entries
            .iter()
            .map(|(key, (_, last_used))| (key.clone(), *last_used))
            .collect();
        aged.sort_by_key(|(_, last_used)| *last_used);
        let drop = aged.len() / 4;
        for (key, _) in aged.into_iter().take(drop) {
            self.entries.remove(&key);
        }
    }

    /// Raw insert with explicit last-used, for recording
    /// replay and prune fixtures.
    #[doc(hidden)]
    pub fn insert_raw(&mut self, combo: &str, session: &str, model: &str, last_used_ms: i64) {
        self.entries
            .insert(Self::key(combo, session), (model.to_string(), last_used_ms));
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Caller session id: Go `SessionHeaderKeys` priority,
/// trimmed, then body `metadata.session_id`, then Claude
/// `metadata.user_id` session extraction.
#[must_use]
pub fn session_id(headers: &BTreeMap<String, String>, body: &Value) -> String {
    for key in [
        "commandcode-session-id",
        "x-claude-code-session-id",
        "x-session-id",
        "session-id",
        "session_id",
        "x-amp-thread-id",
        "x-opencode-session",
        "x-opencode-session-id",
        "x-session-affinity",
        "x-deepseek-harness-session-id",
        "agent-session-id",
    ] {
        if let Some(value) = headers.get(key) {
            let value = value.trim();
            if !value.is_empty() {
                return value.to_string();
            }
        }
    }
    if let Some(metadata) = body.get("metadata") {
        if let Some(sid) = metadata.get("session_id").and_then(Value::as_str)
            && !sid.is_empty()
        {
            return sid.to_string();
        }
        if let Some(user_id) = metadata.get("user_id").and_then(Value::as_str) {
            return claude_session_from_user_id(user_id);
        }
    }
    String::new()
}

/// Claude Code `metadata.user_id` carries a JSON object
/// with `session_id`, or a bare id; a `claude:` prefix
/// (any case) is stripped and the result trimmed (Go
/// `extractClaudeSessionIdFromUserId`).
fn claude_session_from_user_id(user_id: &str) -> String {
    if user_id.is_empty() {
        return String::new();
    }
    if user_id.starts_with('{') {
        return match Value::parse(user_id) {
            Ok(value) => clean_claude_session(
                value
                    .get("session_id")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            ),
            Err(_) => String::new(),
        };
    }
    clean_claude_session(user_id)
}

fn clean_claude_session(session_id: &str) -> String {
    let stripped = if session_id.len() >= 7 && session_id[..7].eq_ignore_ascii_case("claude:") {
        &session_id[7..]
    } else {
        session_id
    };
    stripped.trim().to_string()
}
