//! `WorkBuddy` conversation-attribution headers (Go
//! `workbuddy_headers.go`): derived ids keep one
//! conversation / unanswered turn stable across retries,
//! so a retried turn reads as the same turn.

use std::fmt::Write as _;

use serde_json::{Map, Value};

const UA_TAG: &str = "WorkBuddy/5.5.6";

/// First 32 hex chars of `sha256("<UA>|<kind>|<key>")`
/// (upstream `idFor`).
pub(crate) fn attribution_id(kind: &str, key: &str) -> String {
    let digest = router_core::sha256::hex_digest(format!("{UA_TAG}|{kind}|{key}").as_bytes());
    digest[..32].to_string()
}

fn random_hex() -> String {
    // 16 random bytes as hex (upstream randomBytes(16)).
    match crate::oauth::random_string(32) {
        Some(s) => s
            .bytes()
            .map(|b| b"0123456789abcdef"[usize::from(b) % 16] as char)
            .collect(),
        None => format!("{:032x}", crate::now_ms()),
    }
}

fn session_of(body: &Map<String, Value>) -> String {
    for key in ["session_id", "prompt_cache_key"] {
        if let Some(s) = body.get(key).and_then(Value::as_str)
            && !s.is_empty()
        {
            return s.to_string();
        }
    }
    String::new()
}

/// Content signature: text verbatim, a short hash for
/// every non-text, non-tool-result part.
fn signature_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => {
            let mut out = String::new();
            for part in parts {
                let Some(map) = part.as_object() else {
                    continue;
                };
                let kind = map.get("type").and_then(Value::as_str).unwrap_or_default();
                match kind {
                    "" | "text" => {
                        if let Some(text) = map.get("text").and_then(Value::as_str) {
                            out.push_str(text);
                        }
                    }
                    "tool_result" | "tool-result" => {}
                    other => {
                        let digest = router_core::sha256::hex_digest(part.to_string().as_bytes());
                        let _ = write!(out, "[{other}:{}]", &digest[..8]);
                    }
                }
            }
            out
        }
        _ => String::new(),
    }
}

fn messages(body: &Map<String, Value>) -> &[Value] {
    body.get("messages")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn conversation_key(body: &Map<String, Value>) -> String {
    let session = session_of(body);
    if !session.is_empty() {
        return format!("session:{session}");
    }
    for message in messages(body) {
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let sig = signature_of(message.get("content"));
        if !sig.is_empty() {
            return format!("first:{sig}");
        }
    }
    String::new()
}

fn answered_before(messages: &[Value], index: usize) -> bool {
    if index == 0 {
        return false;
    }
    let previous = &messages[index - 1];
    match previous.get("role").and_then(Value::as_str) {
        Some("tool") => true,
        Some("assistant") => previous
            .get("tool_calls")
            .and_then(Value::as_array)
            .is_some_and(|calls| !calls.is_empty()),
        _ => false,
    }
}

fn turn_key(body: &Map<String, Value>) -> String {
    let messages = messages(body);
    for index in (0..messages.len()).rev() {
        let message = &messages[index];
        if message.get("role").and_then(Value::as_str) != Some("user")
            || answered_before(messages, index)
        {
            continue;
        }
        let sig = signature_of(message.get("content"));
        if sig.is_empty() {
            return String::new();
        }
        return format!("u{index}:{sig}");
    }
    String::new()
}

/// Attribution headers for one chat request (upstream
/// `withWorkbuddyHeaders`).
pub(crate) fn headers(body: &Map<String, Value>) -> Vec<(String, String)> {
    let message_id = random_hex();
    let conv = conversation_key(body);
    let turn = turn_key(body);
    let mut out = vec![
        ("x-conversation-message-id".into(), message_id.clone()),
        ("x-request-id".into(), message_id.clone()),
    ];
    if turn.is_empty() {
        out.push(("x-conversation-request-id".into(), message_id));
    } else {
        out.push((
            "x-conversation-request-id".into(),
            attribution_id("turn", &format!("{conv}|{turn}")),
        ));
    }
    if !conv.is_empty() {
        out.push((
            "x-conversation-id".into(),
            attribution_id("conversation", &conv),
        ));
    }
    out
}

/// Static client headers riding every `WorkBuddy` route.
pub(crate) fn client_headers() -> Vec<(String, String)> {
    vec![
        ("user-agent".into(), UA_TAG.into()),
        ("x-product".into(), "SaaS".into()),
        ("x-ide-type".into(), "WorkBuddy".into()),
        ("x-ide-name".into(), "WorkBuddy".into()),
        ("x-ide-version".into(), "5.5.6".into()),
        ("x-requested-with".into(), "XMLHttpRequest".into()),
        ("x-domain".into(), "www.workbuddy.ai".into()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(v: &Value) -> Map<String, Value> {
        v.as_object().cloned().expect("object")
    }

    #[test]
    fn attribution_derivation_stable() {
        let body = map(&json!({"messages":[
            {"role":"system","content":"s"},
            {"role":"user","content":"hello"}
        ]}));
        let headers = headers(&body);
        let get = |name: &str| {
            headers
                .iter()
                .find(|(k, _)| k == name)
                .map_or_default(|(_, v)| v.clone())
        };
        assert_eq!(
            get("x-conversation-id"),
            attribution_id("conversation", "first:hello")
        );
        assert_eq!(
            get("x-conversation-request-id"),
            attribution_id("turn", "first:hello|u1:hello")
        );
        assert_eq!(get("x-request-id"), get("x-conversation-message-id"));
        assert_eq!(get("x-request-id").len(), 32);
        // Session pin wins over first-user signature.
        let body = map(&json!({"session_id":"sess-9","messages":[
            {"role":"user","content":"hello"}
        ]}));
        let headers = super::headers(&body);
        assert!(headers.contains(&(
            "x-conversation-id".into(),
            attribution_id("conversation", "session:sess-9")
        )));
        // Answered last turn (tool result before user)
        // falls back to the earlier unanswered user turn,
        // exactly like Go workbuddyTurnKey.
        let body = map(&json!({"messages":[
            {"role":"user","content":"hello"},
            {"role":"assistant","content":"","tool_calls":[{"id":"c1"}]},
            {"role":"tool","tool_call_id":"c1","content":"done"},
            {"role":"user","content":"next"}
        ]}));
        let headers = super::headers(&body);
        let get = |name: &str| {
            headers
                .iter()
                .find(|(k, _)| k == name)
                .map_or_default(|(_, v)| v.clone())
        };
        assert_eq!(
            get("x-conversation-request-id"),
            attribution_id("turn", "first:hello|u0:hello")
        );
    }
}
