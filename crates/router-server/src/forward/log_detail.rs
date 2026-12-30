//! Per-request detail captured at ingress for the
//! detailed request log: requested reasoning
//! effort / thinking mode, the caller's headers, the
//! correlation id and the client request payload.
//! Caps are resolved at record time from the served
//! model (failover/combo may serve another model);
//! headers and payload are redacted+bounded by the
//! activity store on record, never stored verbatim.

use std::collections::BTreeMap;

use router_translator::value::Value as TtValue;

use crate::CallerHeaders;

/// Ingress detail snapshot carried to the record stage
/// (buffered, live-stream and media lanes).
#[derive(Clone, Default)]
pub(crate) struct LogDetail {
    pub(crate) effort: String,
    pub(crate) thinking: String,
    pub(crate) request_headers: BTreeMap<String, String>,
    /// Caller `x-request-id` / `x-correlation-id`, else
    /// generated; combo/fusion legs inherit it.
    pub(crate) correlation_id: String,
    /// Parsed client body serialized; the store redacts
    /// (secret keys, inline images) and bounds it.
    pub(crate) request_payload: String,
}

/// Generated correlation id when the caller sent none:
/// `req-<millis hex>-<sequence hex>`, unique per process
/// turn without a UUID dependency.
fn generated_correlation_id() -> String {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
    format!("req-{now_ms:x}-{seq:x}")
}

fn correlation_of(headers: &BTreeMap<String, String>) -> String {
    for name in ["x-request-id", "x-correlation-id"] {
        if let Some(value) = headers.get(name) {
            let value = value.trim();
            if !value.is_empty() {
                return value.chars().take(128).collect();
            }
        }
    }
    generated_correlation_id()
}

fn str_field(body: &TtValue, key: &str) -> String {
    body.get(key)
        .and_then(TtValue::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Effort from every lane shape: chat
/// `reasoning_effort`, responses `reasoning.effort`,
/// Anthropic `output_config.effort`.
fn effort_of(body: &TtValue) -> String {
    let direct = str_field(body, "reasoning_effort");
    if !direct.is_empty() {
        return direct;
    }
    if let Some(reasoning) = body.get("reasoning") {
        let effort = str_field(reasoning, "effort");
        if !effort.is_empty() {
            return effort;
        }
    }
    body.get("output_config")
        .map_or_else(String::new, |config| str_field(config, "effort"))
}

/// Thinking label: Anthropic/playground
/// `thinking: {type, budget_tokens}`, a plain string,
/// or a boolean toggle. Bounded label only — never
/// thinking content.
fn thinking_of(body: &TtValue) -> String {
    match body.get("thinking") {
        Some(TtValue::String(text)) => text.trim().to_string(),
        Some(TtValue::Bool(on)) => {
            if *on {
                "enabled".to_string()
            } else {
                "disabled".to_string()
            }
        }
        Some(thinking) => {
            let kind = str_field(thinking, "type");
            let budget = thinking
                .get("budget_tokens")
                .map(TtValue::text_or_empty)
                .and_then(|text| text.parse::<i64>().ok())
                .filter(|budget| *budget > 0);
            match (kind.is_empty(), budget) {
                (false, Some(budget)) => format!("{kind}:{budget}"),
                (false, None) => kind,
                (true, Some(budget)) => format!("budget:{budget}"),
                (true, None) => String::new(),
            }
        }
        None => String::new(),
    }
}

impl LogDetail {
    /// Capture from the caller headers + parsed body.
    /// Duplicate headers join with `, `; non-UTF8
    /// values are skipped (the store bounds/redacts).
    pub(crate) fn capture(caller_headers: &CallerHeaders, parsed: &TtValue) -> Self {
        let mut request_headers: BTreeMap<String, String> = BTreeMap::new();
        for (name, value) in caller_headers.iter() {
            if let Ok(value) = value.to_str() {
                let entry = request_headers
                    .entry(name.as_str().to_ascii_lowercase())
                    .or_default();
                if !entry.is_empty() {
                    entry.push_str(", ");
                }
                entry.push_str(value);
            }
        }
        let correlation_id = correlation_of(&request_headers);
        Self {
            effort: effort_of(parsed),
            thinking: thinking_of(parsed),
            request_headers,
            correlation_id,
            request_payload: parsed.to_json_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{LogDetail, correlation_of, effort_of, thinking_of};
    use router_translator::value::Value as TtValue;

    fn parse(text: &str) -> TtValue {
        TtValue::parse(text).expect("json")
    }

    #[test]
    fn effort_and_thinking_lane_shapes() {
        assert_eq!(effort_of(&parse(r#"{"reasoning_effort":"high"}"#)), "high");
        assert_eq!(
            effort_of(&parse(r#"{"reasoning":{"effort":"xhigh"}}"#)),
            "xhigh"
        );
        assert_eq!(
            effort_of(&parse(r#"{"output_config":{"effort":"max"}}"#)),
            "max"
        );
        assert_eq!(effort_of(&parse("{}")), "");
        assert_eq!(
            thinking_of(&parse(
                r#"{"thinking":{"type":"enabled","budget_tokens":8192}}"#
            )),
            "enabled:8192"
        );
        assert_eq!(
            thinking_of(&parse(r#"{"thinking":"adaptive"}"#)),
            "adaptive"
        );
        assert_eq!(thinking_of(&parse(r#"{"thinking":true}"#)), "enabled");
        assert_eq!(thinking_of(&parse("{}")), "");
    }

    #[test]
    fn correlation_capture_and_generated() {
        let headers = BTreeMap::from([
            ("x-correlation-id".to_string(), "corr-2".to_string()),
            ("x-request-id".to_string(), "req-1".to_string()),
        ]);
        // x-request-id wins over x-correlation-id.
        assert_eq!(correlation_of(&headers), "req-1");
        let only_corr = BTreeMap::from([("x-correlation-id".to_string(), " corr-2 ".to_string())]);
        assert_eq!(correlation_of(&only_corr), "corr-2");
        let generated = correlation_of(&BTreeMap::new());
        assert!(generated.starts_with("req-"), "{generated}");
        assert_ne!(generated, correlation_of(&BTreeMap::new()));
        // Capture carries correlation + serialized payload.
        let detail = LogDetail::capture(
            &crate::CallerHeaders(crate::HeaderMap::new()),
            &parse(r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#),
        );
        assert!(detail.correlation_id.starts_with("req-"));
        assert!(detail.request_payload.contains("\"messages\""));
    }
}
