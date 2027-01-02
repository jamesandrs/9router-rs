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
    /// Exact caller JSON before guardrail masking,
    /// dialect translation, or context trim
    /// (`OmniRoute` `clientRawRequest`), bounded here and
    /// redacted by the store. Empty on internal lanes.
    pub(crate) client_raw_request_payload: String,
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
/// Effort level from a serde chat body, every spelling:
/// `reasoning_effort`, `reasoning.effort`,
/// `output_config.effort`. Lowercased; empty = unset.
/// `max`/`xhigh` survive verbatim — lanes clamp only
/// where their upstream honestly caps.
pub(crate) fn effort_level_serde(body: &serde_json::Value) -> String {
    for value in [
        body.get("reasoning_effort"),
        body.pointer("/reasoning/effort"),
        body.pointer("/output_config/effort"),
    ] {
        if let Some(level) = value.and_then(serde_json::Value::as_str) {
            let level = level.trim().to_ascii_lowercase();
            if !level.is_empty() {
                return level;
            }
        }
    }
    String::new()
}

/// Thinking budget ladder for lanes whose upstream takes
/// `budget_tokens` instead of an effort level.
pub(crate) fn effort_budget(level: &str) -> Option<i64> {
    Some(match level {
        "minimal" => 1024,
        "low" => 4096,
        "medium" => 8192,
        "high" => 16_384,
        "xhigh" => 32_768,
        "max" => 65_536,
        _ => return None,
    })
}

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

/// Capture bounds: the store redacts/truncates again,
/// but ingress must not clone/serialize unbounded
/// caller data per request.
const MAX_HEADERS: usize = 32;
const MAX_HEADER_VALUE_CHARS: usize = 512;
const MAX_LABEL_CHARS: usize = 64;
/// Above the store's 1 Mi bound so the store's
/// truncation marker (not a silent ingress cut)
/// marks an over-bound payload.
const MAX_PAYLOAD_CHARS: usize = 1_100_000;

/// Bounded copy of the exact caller body for the
/// raw-client stage; routes snapshot this before any
/// guardrail/translation stage rewrites the body.
pub(crate) fn bounded_raw_capture(text: &str) -> String {
    bounded(text.to_string(), MAX_PAYLOAD_CHARS)
}

fn bounded(text: String, max_chars: usize) -> String {
    if text.chars().count() > max_chars {
        text.chars().take(max_chars).collect()
    } else {
        text
    }
}

impl LogDetail {
    /// Capture gated by observability mode: `off`
    /// records nothing, so only the correlation id is
    /// resolved (no header clone, no payload
    /// serialization — inline images included).
    /// `full` captures bounded detail for every request;
    /// the outcome is not known at ingress.
    pub(crate) fn capture_gated(
        caller_headers: &CallerHeaders,
        parsed: &TtValue,
        mode: &str,
    ) -> Self {
        Self::capture_gated_raw(caller_headers, parsed, mode, "")
    }

    pub(crate) fn capture_gated_raw(
        caller_headers: &CallerHeaders,
        parsed: &TtValue,
        mode: &str,
        raw_client_request: &str,
    ) -> Self {
        if mode == "off" {
            let mut correlation_headers: BTreeMap<String, String> = BTreeMap::new();
            for (name, value) in caller_headers.iter() {
                let name = name.as_str().to_ascii_lowercase();
                if (name == "x-request-id" || name == "x-correlation-id")
                    && let Ok(value) = value.to_str()
                {
                    correlation_headers.insert(name, value.to_string());
                }
            }
            return Self {
                correlation_id: correlation_of(&correlation_headers),
                ..Self::default()
            };
        }
        let mut detail = Self::capture(caller_headers, parsed);
        detail.client_raw_request_payload = bounded_raw_capture(raw_client_request);
        detail
    }

    /// Capture from the caller headers + parsed body.
    /// Duplicate headers join with `, `; non-UTF8
    /// values are skipped (the store bounds/redacts).
    pub(crate) fn capture(caller_headers: &CallerHeaders, parsed: &TtValue) -> Self {
        let mut request_headers: BTreeMap<String, String> = BTreeMap::new();
        for (name, value) in caller_headers.iter() {
            if request_headers.len() >= MAX_HEADERS {
                break;
            }
            if let Ok(value) = value.to_str() {
                let entry = request_headers
                    .entry(name.as_str().to_ascii_lowercase())
                    .or_default();
                if !entry.is_empty() {
                    entry.push_str(", ");
                }
                entry.push_str(value);
                let bounded_entry = bounded(std::mem::take(entry), MAX_HEADER_VALUE_CHARS);
                *entry = bounded_entry;
            }
        }
        let correlation_id = correlation_of(&request_headers);
        Self {
            effort: bounded(effort_of(parsed), MAX_LABEL_CHARS),
            thinking: bounded(thinking_of(parsed), MAX_LABEL_CHARS),
            request_headers,
            correlation_id,
            request_payload: bounded(parsed.to_json_string(), MAX_PAYLOAD_CHARS),
            client_raw_request_payload: String::new(),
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

    #[test]
    fn capture_gated_off_skips_payload_and_bounds_apply() {
        let body = parse(&format!(
            "{{\"reasoning_effort\":\"{}\",\"messages\":[]}}",
            "x".repeat(200)
        ));
        let off =
            LogDetail::capture_gated(&crate::CallerHeaders(crate::HeaderMap::new()), &body, "off");
        assert_eq!(off.request_payload, "");
        assert_eq!(off.request_headers.len(), 0);
        assert!(off.correlation_id.starts_with("req-"));
        let full = LogDetail::capture_gated(
            &crate::CallerHeaders(crate::HeaderMap::new()),
            &body,
            "full",
        );
        assert_eq!(full.effort.chars().count(), 64);
    }
}
