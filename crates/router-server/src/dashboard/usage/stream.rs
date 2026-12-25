use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use crate::activity::{Event, InFlight};

use super::details::detail_id;
use super::mapping::{cached_of, is_ok, provider_of, rfc3339_s};
use super::stats::active_state;

// ---------- GET /api/usage/stream (payload) ----------

/// One SSE `data:` payload for `GET /api/usage/stream`
/// (`usagetracker.StreamPayload`): active requests, the
/// recent-completions ring (50 newest, zero-token rows
/// skipped, deduped on model|provider|tokens|minute, capped
/// at 20), the recent error provider, and pending counts.
/// The caller owns the SSE framing (`data: <json>\n\n`, a
/// `: ping` comment every 25s) and when to re-send.
#[must_use]
pub fn usage_stream_payload(events: &[Event], in_flight: &[InFlight], now_ms: i64) -> Value {
    let (active, pending, error_provider) = active_state(in_flight, events, now_ms);
    let mut ordered: Vec<&Event> = events.iter().collect();
    ordered.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then(b.id.cmp(&a.id)));
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut recent: Vec<Value> = Vec::new();
    for event in ordered.into_iter().take(50) {
        if event.input_tokens == 0 && event.output_tokens == 0 {
            continue;
        }
        let provider = provider_of(&event.upstream);
        let timestamp = rfc3339_s(event.timestamp);
        let key = format!(
            "{}|{provider}|{}|{}|{}",
            event.model,
            event.input_tokens,
            event.output_tokens,
            &timestamp[..16]
        );
        if !seen.insert(key) {
            continue;
        }
        let mut item = Map::new();
        item.insert("timestamp".to_string(), json!(timestamp));
        item.insert("model".to_string(), json!(event.model));
        item.insert("provider".to_string(), json!(provider));
        item.insert("promptTokens".to_string(), json!(event.input_tokens));
        item.insert("completionTokens".to_string(), json!(event.output_tokens));
        item.insert("cachedTokens".to_string(), json!(cached_of(event)));
        item.insert(
            "status".to_string(),
            json!(if is_ok(event) { "ok" } else { "error" }),
        );
        if !event.requested_model.is_empty() {
            item.insert("requestedModel".to_string(), json!(event.requested_model));
        }
        item.insert("latencyMs".to_string(), json!(event.duration_ms));
        item.insert("requestId".to_string(), json!(detail_id(event)));
        recent.push(Value::Object(item));
        if recent.len() >= 20 {
            break;
        }
    }
    json!({
        "activeRequests": active,
        "recentRequests": recent,
        "errorProvider": error_provider,
        "pending": pending,
    })
}
