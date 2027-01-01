use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::activity::{Event, Tz};

use super::mapping::{error_view, is_ok, num, rfc3339_s};
use super::period::resolve_analytics_window;
use super::stats::Bucket;

// ---------- GET /api/usage/api-keys ----------

/// One client key's folded usage row: serve-time
/// name/display snapshot plus the bucket.
#[derive(Default)]
struct KeyUsageRow {
    name: String,
    display: String,
    bucket: Bucket,
}

/// Per-client-key rows over the window, grouped by the
/// event's `apiKeyId`; error events count requests+errors
/// with no tokens, matching the daily fold.
fn key_usage_rows(events: &[Event], cutoff: i64) -> BTreeMap<String, KeyUsageRow> {
    let mut rows: BTreeMap<String, KeyUsageRow> = BTreeMap::new();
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
    rows
}

/// One key's item in the Go shape: a live key reports its
/// current name/display/active, a deleted key keeps its
/// serve-time snapshot, and no-key events are the
/// "No client key" bucket.
fn key_item_json(id: &str, row: &KeyUsageRow, live: &[(String, String, String, bool)]) -> Value {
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
}

/// Sorted by cost, then requests (Go `sortUsageByAPIKey`).
fn sort_usage_keys(keys: &mut [Value]) {
    keys.sort_by(|a, b| {
        let cost = |v: &Value| v["cost"].as_f64().unwrap_or(0.0);
        let requests = |v: &Value| v["requests"].as_i64().unwrap_or(0);
        cost(b)
            .partial_cmp(&cost(a))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(requests(b).cmp(&requests(a)))
    });
}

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
#[must_use]
pub fn usage_api_keys_view(
    events: &[Event],
    live: &[(String, String, String, bool)],
    period: &str,
    now_ms: i64,
    tz: &Tz,
) -> Value {
    let window = resolve_analytics_window(period, now_ms, tz);
    let cutoff = window.cutoff_ms.unwrap_or(i64::MIN);
    let rows = key_usage_rows(events, cutoff);
    let mut keys: Vec<Value> = rows
        .into_iter()
        .map(|(id, row)| key_item_json(&id, &row, live))
        .collect();
    sort_usage_keys(&mut keys);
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

/// Live-quota failure body for `GET /api/usage/{id}`:
/// named message, empty quotas — never a fabricated 0%.
#[must_use]
pub fn connection_usage_error_view(message: &str) -> Value {
    json!({ "error": message, "message": message, "quotas": {} })
}

/// `GET /api/usage/{connectionId}` fallback for the two
/// synthetic connections (live `OAuth` quota — Kiro /
/// Antigravity — is dispatched in the route before this).
/// OpenCode/Zen and Kilo have no account quota API;
/// their free limit is per IP (Zen UTC-day, Kilo
/// rolling hour; exact upstream reset stored per
/// burnt egress), tracked separately per provider in
/// the Warp burnt ledger. The card shows that window and
/// the earliest live cooldown reset, never a
/// fabricated used/total. An empty id is the Go 400.
#[must_use]
pub fn connection_usage_view(connection_id: &str) -> (u16, Value) {
    connection_usage_view_with_window(connection_id, None)
}

#[must_use]
pub fn connection_usage_view_with_window(
    connection_id: &str,
    window: Option<&Value>,
) -> (u16, Value) {
    match connection_id {
        "" => (400, error_view(400, "missing connectionId")),
        "opencode" | "kilocode" => {
            let provider = if connection_id == "opencode" {
                "zen"
            } else {
                "kilo"
            };
            let burnt = window.and_then(|w| w["burntCount"].as_u64()).unwrap_or(0);
            let reset_unix = window
                .and_then(|w| w["nextResetUnix"].as_i64())
                .unwrap_or(0);
            let reset_at = if reset_unix > 0 {
                Value::String(rfc3339_s(reset_unix * 1_000))
            } else {
                Value::Null
            };
            let window_label = if provider == "zen" {
                "UTC-day"
            } else {
                "hourly"
            };
            let message = if burnt > 0 {
                format!(
                    "Per-IP {window_label} cooldown: {burnt} burnt egress entr{} for {provider}; earliest exact reset shown. Other provider unaffected.",
                    if burnt == 1 { "y" } else { "ies" }
                )
            } else {
                format!(
                    "Per-IP {window_label} cooldown window for {provider}; no burnt egress right now (not account usage)."
                )
            };
            (
                200,
                json!({
                    "plan": connection_id,
                    "provider": provider,
                    "quotaWindow": window.cloned().unwrap_or_else(|| json!({
                        "provider": provider,
                        "scope": if provider == "zen" { "per-ip-utc-day" } else { "per-ip-hour" },
                        "windowSeconds": if provider == "zen" { 86_400 } else { 3_600 },
                        "burntCount": 0,
                        "nextResetUnix": 0,
                        "resetInSeconds": 0,
                    })),
                    "quotas": {
                        "per_ip_cooldown": {
                            "name": format!("Per-IP cooldown ({window_label})"),
                            "displayName": format!("Per-IP cooldown ({window_label})"),
                            "used": 0,
                            "total": 0,
                            "resetAt": reset_at,
                            "emptyMessage": message,
                        }
                    },
                    "message": message,
                }),
            )
        }
        // Unknown/non-quota provider (Gemini/TokenHarbor/
        // custom connection id): 200 empty named, never
        // 404 spam in logs on every quota poll (Harry:
        // usage 404 id b0b0... repeated, gemini sync 75).
        _ => (
            200,
            json!({
                "plan": connection_id,
                "quotas": {},
                "message": "no quota tracker for this provider; \
                    usage is not exposed upstream (not zero usage)",
            }),
        ),
    }
}
