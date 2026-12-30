//! Per-request detail captured at ingress for the
//! detailed request log: requested reasoning
//! effort / thinking mode and the caller's headers.
//! Caps are resolved at record time from the served
//! model (failover/combo may serve another model);
//! headers are redacted+bounded by the activity store
//! on record, never stored verbatim.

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
        Self {
            effort: effort_of(parsed),
            thinking: thinking_of(parsed),
            request_headers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{effort_of, thinking_of};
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
}
