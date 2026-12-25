use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::activity::{Event, Tz};

use super::mapping::{is_ok, num, rfc3339_s, usage_error_view};
use super::period::resolve_analytics_window;
use super::stats::Bucket;

// ---------- GET /api/usage/api-keys ----------

/// `GET /api/usage/api-keys?period=` (Go
/// `HandleGetUsageByAPIKey`): per-client-key buckets over the
/// analytics window, grouped by the event's `apiKeyId`.
/// `live` is the current key table `(id, name, display,
/// active)`; a bucket whose id is no longer live is a deleted
/// key and keeps its serve-time name/display snapshot with
/// `active: false` (Go reports "Deleted key"; the snapshot
/// name is kept here so the bucket stays identifiable — a
/// stated superset). No-key events are Go's "No client key"
/// bucket. Error events count requests+errors with no tokens,
/// matching the daily fold. Sorted by cost, then requests
/// (Go `sortUsageByAPIKey`).
#[allow(clippy::too_many_lines)] // Go item shape
pub fn usage_api_keys_view(
    events: &[Event],
    live: &[(String, String, String, bool)],
    period: &str,
    now_ms: i64,
    tz: &Tz,
) -> Value {
    let window = resolve_analytics_window(period, now_ms, tz);
    let cutoff = window.cutoff_ms.unwrap_or(i64::MIN);
    #[allow(clippy::items_after_statements)]
    #[derive(Default)]
    struct Row {
        name: String,
        display: String,
        bucket: Bucket,
    }
    let mut rows: BTreeMap<String, Row> = BTreeMap::new();
    for event in events.iter().filter(|e| e.timestamp >= cutoff) {
        let row = rows.entry(event.api_key_id.clone()).or_default();
        if row.name.is_empty() && !event.api_key_name.is_empty() {
            row.name.clone_from(&event.api_key_name);
        }
        if row.display.is_empty() && !event.api_key_display.is_empty() {
            row.display.clone_from(&event.api_key_display);
        }
        if is_ok(event) {
            row.bucket.add_success(event);
        } else {
            row.bucket.requests += 1;
            row.bucket.errors += 1;
            row.bucket.last_used_ms = Some(
                row.bucket
                    .last_used_ms
                    .map_or(event.timestamp, |last| last.max(event.timestamp)),
            );
        }
    }
    let mut keys: Vec<Value> = rows
        .into_iter()
        .map(|(id, row)| {
            let live_row = live.iter().find(|(live_id, _, _, _)| *live_id == id);
            let (name, key, display, active) = if id.is_empty() {
                (
                    "No client key".to_string(),
                    "***".to_string(),
                    String::new(),
                    false,
                )
            } else if let Some((_, live_name, live_display, live_active)) = live_row {
                (
                    if live_name.is_empty() {
                        row.name.clone()
                    } else {
                        live_name.clone()
                    },
                    row.display.clone(),
                    live_display.clone(),
                    *live_active,
                )
            } else {
                (
                    if row.name.is_empty() {
                        "Deleted key".to_string()
                    } else {
                        row.name.clone()
                    },
                    row.display.clone(),
                    row.display.clone(),
                    false,
                )
            };
            json!({
                "id": id,
                "name": name,
                "key": key,
                "keyDisplay": display,
                "active": active,
                "requests": row.bucket.requests,
                "errors": row.bucket.errors,
                "promptTokens": row.bucket.prompt_tokens,
                "completionTokens": row.bucket.completion_tokens,
                "cachedTokens": row.bucket.cached_tokens,
                "cost": num(row.bucket.cost),
                "lastUsed": row.bucket.last_used_ms.map_or_else(String::new, rfc3339_s),
            })
        })
        .collect();
    keys.sort_by(|a, b| {
        let cost = |v: &Value| v["cost"].as_f64().unwrap_or(0.0);
        let requests = |v: &Value| v["requests"].as_i64().unwrap_or(0);
        cost(b)
            .partial_cmp(&cost(a))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(requests(b).cmp(&requests(a)))
    });
    let total = |field: &str| -> i64 { keys.iter().filter_map(|k| k[field].as_i64()).sum() };
    json!({
        "period": window.label(period),
        "keys": keys,
        "totals": {
            "requests": total("requests"),
            "errors": total("errors"),
            "promptTokens": total("promptTokens"),
            "completionTokens": total("completionTokens"),
            "cachedTokens": total("cachedTokens"),
            "cost": num(keys.iter().filter_map(|k| k["cost"].as_f64()).sum()),
        },
    })
}

// ---------- GET /api/usage/{connectionId} ----------

/// `GET /api/usage/{connectionId}` for the two synthetic
/// connections. Neither provider has a live quota fetcher in
/// 9router-go (`opencode` free and `kilocode` are not in the
/// dispatch table), so both answer the lock-free fallback
/// `{plan, quotas: {}}`. An empty id is the Go 400 and any
/// other id the Go 404. `force` is accepted by the UI and
/// ignored by the Go handler.
pub fn connection_usage_view(connection_id: &str) -> (u16, Value) {
    match connection_id {
        "" => (400, usage_error_view(400, "missing connectionId")),
        "opencode" | "kilocode" => (200, json!({ "plan": connection_id, "quotas": {} })),
        _ => (404, usage_error_view(404, "connection not found")),
    }
}
