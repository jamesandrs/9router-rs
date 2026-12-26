use std::collections::{BTreeMap, BTreeSet, HashMap};

use router_core::convert::float64_from_i64;
use serde_json::{Map, Value, json};

use crate::activity::{Event, InFlight, Tz};

use super::mapping::{
    DAY_MS, cached_of, connection_name, connection_of, endpoint_of, is_ok, num, provider_of,
    rfc3339_s, round1, utc_day_key,
};
use super::period::{StatsWindow, add_local_days, parse_views, resolve_stats_window};

// ---------- GET /api/usage/stats ----------

#[derive(Default, Clone)]
pub(super) struct Bucket {
    pub(super) requests: i64,
    pub(super) errors: i64,
    pub(super) prompt_tokens: i64,
    pub(super) completion_tokens: i64,
    pub(super) cached_tokens: i64,
    pub(super) cost: f64,
    pub(super) last_used_ms: Option<i64>,
}

impl Bucket {
    pub(super) fn add_success(&mut self, event: &Event) {
        self.requests += 1;
        self.prompt_tokens += event.input_tokens;
        self.completion_tokens += event.output_tokens;
        self.cached_tokens += cached_of(event);
        self.cost += event.cost;
        self.last_used_ms = Some(
            self.last_used_ms
                .map_or(event.timestamp, |last| last.max(event.timestamp)),
        );
    }
}

/// The five breakdown maps plus the error total, folded the
/// way the Go handler folds its window.
#[derive(Default)]
struct StatsFold {
    by_provider: BTreeMap<String, Bucket>,
    by_model: BTreeMap<String, (String, String, Bucket)>,
    by_account: BTreeMap<String, (String, String, String, String, Bucket)>,
    by_api_key: BTreeMap<String, (String, String, String, String, String, Bucket)>,
    by_endpoint: BTreeMap<String, (String, String, String, Bucket)>,
    /// Daily byAccount label model per (UTC day, connection):
    /// the stored day row names its first success model, and
    /// the handler folds day rows by that label.
    daily_account_labels: BTreeMap<(i64, String), String>,
    total_errors: i64,
}

fn model_key(model: &str, provider: &str) -> String {
    if provider.is_empty() {
        model.to_string()
    } else {
        format!("{model} ({provider})")
    }
}

/// Fold one success event into the byAccount breakdown.
fn fold_account_success(fold: &mut StatsFold, event: &Event, provider: &str, daily: bool) {
    if let Some(connection_id) = connection_of(&event.upstream) {
        let account_name = connection_name(connection_id).unwrap_or(connection_id);
        if daily {
            // The stored day row's byAccount is keyed by
            // connection and names that day's first success
            // model; the handler folds day rows by the label,
            // so different days can split one connection into
            // several buckets. Events fold oldest-first.
            let day = event.timestamp.div_euclid(DAY_MS);
            let label_model = fold
                .daily_account_labels
                .entry((day, connection_id.to_string()))
                .or_insert_with(|| event.model.clone())
                .clone();
            let key = format!("{label_model} ({provider} - {account_name})");
            fold.by_account
                .entry(key)
                .or_insert_with(|| {
                    (
                        label_model,
                        provider.to_string(),
                        connection_id.to_string(),
                        account_name.to_string(),
                        Bucket::default(),
                    )
                })
                .4
                .add_success(event);
        } else {
            let key = format!("{} ({provider} - {account_name})", event.model);
            fold.by_account
                .entry(key)
                .or_insert_with(|| {
                    (
                        event.model.clone(),
                        provider.to_string(),
                        connection_id.to_string(),
                        account_name.to_string(),
                        Bucket::default(),
                    )
                })
                .4
                .add_success(event);
        }
    }
}

/// Fold one success event into the byApiKey breakdown.
fn fold_api_key_success(fold: &mut StatsFold, event: &Event, provider: &str) {
    // Per-client-key bucket (1a-ii): keyed events group by
    // key id with the serve-time name/display snapshot (a
    // deleted key keeps its label); no-key events are the
    // local bucket, byte-identical to the pre-1a-ii shape.
    let (bucket_id, masked, key_name) = if event.api_key_id.is_empty() {
        (
            "local-no-key".to_string(),
            "local-no-key".to_string(),
            "Local (No Key)".to_string(),
        )
    } else {
        (
            event.api_key_id.clone(),
            if event.api_key_display.is_empty() {
                event.api_key_id.clone()
            } else {
                event.api_key_display.clone()
            },
            if event.api_key_name.is_empty() {
                "Deleted key".to_string()
            } else {
                event.api_key_name.clone()
            },
        )
    };
    let key = format!("{bucket_id}|{}|{provider}", event.model);
    fold.by_api_key
        .entry(key)
        .or_insert_with(|| {
            (
                event.model.clone(),
                provider.to_string(),
                masked,
                key_name,
                bucket_id,
                Bucket::default(),
            )
        })
        .5
        .add_success(event);
}

/// Fold one success event into the byEndpoint breakdown.
fn fold_endpoint_success(fold: &mut StatsFold, event: &Event, provider: &str) {
    let endpoint = endpoint_of(&event.kind);
    if !endpoint.is_empty() {
        let key = format!("{endpoint}|{}|{provider}", event.model);
        fold.by_endpoint
            .entry(key)
            .or_insert_with(|| {
                (
                    endpoint.to_string(),
                    event.model.clone(),
                    provider.to_string(),
                    Bucket::default(),
                )
            })
            .3
            .add_success(event);
    }
}

/// Fold one success event into every breakdown (the raw fold
/// and the daily success writer agree on these buckets, except
/// the daily byAccount bucket is keyed by connection alone —
/// see `fold_daily`).
fn fold_success(fold: &mut StatsFold, event: &Event, daily: bool) {
    let provider = provider_of(&event.upstream);
    if !provider.is_empty() {
        fold.by_provider
            .entry(provider.to_string())
            .or_default()
            .add_success(event);
    }
    let key = model_key(&event.model, provider);
    fold.by_model
        .entry(key)
        .or_insert_with(|| (event.model.clone(), provider.to_string(), Bucket::default()))
        .2
        .add_success(event);
    fold_account_success(fold, event, provider, daily);
    fold_api_key_success(fold, event, provider);
    fold_endpoint_success(fold, event, provider);
}

/// Fold one error event the daily way: `byProvider` and
/// `byModel` requests and errors both increment, nothing else.
fn fold_daily_error(fold: &mut StatsFold, event: &Event) {
    let provider = provider_of(&event.upstream);
    let bucket = fold.by_provider.entry(provider.to_string()).or_default();
    bucket.requests += 1;
    bucket.errors += 1;
    let key = model_key(&event.model, provider);
    let bucket = &mut fold
        .by_model
        .entry(key)
        .or_insert_with(|| (event.model.clone(), provider.to_string(), Bucket::default()))
        .2;
    bucket.requests += 1;
    bucket.errors += 1;
}

fn bucket_json(bucket: &Bucket, daily: bool, with_errors: bool) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("requests".to_string(), json!(bucket.requests));
    if with_errors {
        // `errors,omitempty` under encoding/json/v2 does not
        // drop a zero int; the field is always present.
        out.insert("errors".to_string(), json!(bucket.errors));
    }
    out.insert("promptTokens".to_string(), json!(bucket.prompt_tokens));
    out.insert(
        "completionTokens".to_string(),
        json!(bucket.completion_tokens),
    );
    out.insert("cachedTokens".to_string(), json!(bucket.cached_tokens));
    out.insert("cost".to_string(), num(bucket.cost));
    if !daily && let Some(last) = bucket.last_used_ms {
        out.insert("lastUsed".to_string(), json!(rfc3339_s(last)));
    }
    out
}

/// Per-model average throughput (`GetModelTPSSince` over the
/// success detail rows): output tokens over duration, rounded
/// to one decimal, keyed by `model (provider)` and by model.
fn model_tps(events: &[Event], cutoff_ms: i64) -> HashMap<String, f64> {
    let mut sums: HashMap<String, (i64, i64)> = HashMap::new();
    for event in events
        .iter()
        .filter(|e| is_ok(e) && e.timestamp >= cutoff_ms)
    {
        if event.duration_ms <= 0 || event.output_tokens <= 0 {
            continue;
        }
        let provider = provider_of(&event.upstream);
        for key in [event.model.clone(), model_key(&event.model, provider)] {
            let entry = sums.entry(key).or_default();
            entry.0 += event.output_tokens;
            entry.1 += event.duration_ms;
        }
    }
    sums.into_iter()
        .filter(|(_, (tokens, duration))| *tokens > 0 && *duration > 0)
        .map(|(key, (tokens, duration))| {
            let tps = round1(float64_from_i64(tokens) / (float64_from_i64(duration) / 1000.0));
            (key, tps)
        })
        .collect()
}

/// Recent requests for the stats body: the 60 newest success
/// rows, zero-token rows skipped, deduped on
/// model|provider|tokens|status|minute, capped at 20. `null`
/// when none survive (the Go slice stays nil).
fn stats_recent(events: &[Event]) -> Value {
    let mut successes: Vec<&Event> = events.iter().filter(|e| is_ok(e)).collect();
    successes.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then(b.id.cmp(&a.id)));
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out: Vec<Value> = Vec::new();
    for event in successes.into_iter().take(60) {
        if event.input_tokens == 0 && event.output_tokens == 0 {
            continue;
        }
        let provider = provider_of(&event.upstream);
        let timestamp = rfc3339_s(event.timestamp);
        let key = format!(
            "{}|{provider}|{}|{}|ok|{}",
            event.model,
            event.input_tokens,
            event.output_tokens,
            &timestamp[..16]
        );
        if !seen.insert(key) {
            continue;
        }
        out.push(json!({
            "timestamp": timestamp,
            "model": event.model,
            "provider": provider,
            "promptTokens": event.input_tokens,
            "completionTokens": event.output_tokens,
            "cachedTokens": cached_of(event),
            "status": "ok",
            "latencyMs": 0,
        }));
        if out.len() >= 20 {
            break;
        }
    }
    Value::Array(out)
}

/// Active/pending/error-provider state shared by the stats
/// body and the stream payload (`usagetracker.StreamPayload`
/// minus its recent ring).
pub(super) fn active_state(
    in_flight: &[InFlight],
    events: &[Event],
    now_ms: i64,
) -> (Value, Value, String) {
    // Group by (connection, model key) as the tracker does.
    // (model, provider, requested model, pending count) per key.
    type AccountModels = BTreeMap<String, BTreeMap<String, (String, String, String, i64)>>;
    let mut by_account: AccountModels = BTreeMap::new();
    let mut pending_by_model: BTreeMap<String, i64> = BTreeMap::new();
    for flight in in_flight {
        let provider = provider_of(&flight.upstream);
        let model_key = if provider.is_empty() {
            flight.model.clone()
        } else {
            format!("{} ({provider})", flight.model)
        };
        *pending_by_model.entry(model_key.clone()).or_default() += 1;
        let connection_id = connection_of(&flight.upstream).unwrap_or("__direct__");
        let entry = by_account
            .entry(connection_id.to_string())
            .or_default()
            .entry(model_key)
            .or_insert_with(|| {
                (
                    flight.model.clone(),
                    // The tracker reports an empty provider as
                    // "unknown" in active rows (pending keys
                    // still use the bare model).
                    if provider.is_empty() {
                        "unknown".to_string()
                    } else {
                        provider.to_string()
                    },
                    flight.requested_model.clone(),
                    0,
                )
            });
        // The tracker's requested-by-key map is overwritten by
        // each new pending request: last write wins.
        entry.2.clone_from(&flight.requested_model);
        entry.3 += 1;
    }
    let mut active: Vec<Value> = Vec::new();
    let mut pending_by_account = Map::new();
    for (connection_id, models) in &by_account {
        let account = if connection_id == "__direct__" {
            "Public / Direct".to_string()
        } else {
            connection_name(connection_id)
                .map_or_else(|| format!("Account {connection_id}"), str::to_string)
        };
        let mut inner = Map::new();
        for (model_key, (model, provider, requested, count)) in models {
            inner.insert(model_key.clone(), json!(count));
            let mut item = Map::new();
            item.insert("model".to_string(), json!(model));
            item.insert("provider".to_string(), json!(provider));
            item.insert("account".to_string(), json!(account));
            item.insert("count".to_string(), json!(count));
            if !requested.is_empty() {
                item.insert("requestedModel".to_string(), json!(requested));
            }
            active.push(Value::Object(item));
        }
        pending_by_account.insert(connection_id.clone(), Value::Object(inner));
    }
    let pending = json!({
        "byModel": pending_by_model,
        "byAccount": pending_by_account,
    });
    // The tracker reports the last error's provider for 10s.
    let error_provider = events
        .iter()
        .filter(|e| !is_ok(e) && now_ms - e.timestamp < 10_000)
        .max_by(|a, b| a.timestamp.cmp(&b.timestamp).then(a.id.cmp(&b.id)))
        .map_or_else(String::new, |e| provider_of(&e.upstream).to_string());
    let active = Value::Array(active);
    (active, pending, error_provider)
}

/// Fold the resolved stats window into the breakdowns:
/// the fold, whether it is the daily rollup, the TPS cutoff,
/// and the tokens saved inside the window.
fn fold_stats_window(
    events: &[Event],
    window: &StatsWindow,
    now_ms: i64,
    tz: &Tz,
) -> (StatsFold, bool, i64, i64) {
    let mut fold = StatsFold::default();
    let (daily, tps_cutoff, total_tokens_saved) = match *window {
        StatsWindow::Since(since_ms) => {
            // The history cutoff is formatted at second
            // precision; the error count at millisecond.
            let history_since = since_ms.div_euclid(1000) * 1000;
            let mut ordered: Vec<&Event> = events
                .iter()
                .filter(|e| e.timestamp >= history_since)
                .collect();
            ordered.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then(a.id.cmp(&b.id)));
            for event in ordered {
                if is_ok(event) {
                    fold_success(&mut fold, event, false);
                }
            }
            fold.total_errors = i64::try_from(
                events
                    .iter()
                    .filter(|e| !is_ok(e) && e.timestamp >= since_ms)
                    .count(),
            )
            .unwrap_or(i64::MAX);
            let saved: i64 = events
                .iter()
                .filter(|e| e.timestamp >= history_since)
                .map(|e| e.tokens_saved)
                .sum();
            (false, since_ms, saved)
        }
        StatsWindow::Daily(days) => {
            // The most recent `days` UTC day-rows with data.
            let mut day_keys: Vec<String> =
                events.iter().map(|e| utc_day_key(e.timestamp)).collect();
            day_keys.sort();
            day_keys.dedup();
            let keep: BTreeSet<String> = day_keys
                .into_iter()
                .rev()
                .take(usize::try_from(days).unwrap_or(usize::MAX))
                .collect();
            let mut ordered: Vec<&Event> = events
                .iter()
                .filter(|e| keep.contains(&utc_day_key(e.timestamp)))
                .collect();
            ordered.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then(a.id.cmp(&b.id)));
            for event in ordered {
                if is_ok(event) {
                    fold_success(&mut fold, event, true);
                } else {
                    fold_daily_error(&mut fold, event);
                }
            }
            fold.total_errors = fold.by_provider.values().map(|b| b.errors).sum();
            let saved: i64 = events
                .iter()
                .filter(|e| keep.contains(&utc_day_key(e.timestamp)))
                .map(|e| e.tokens_saved)
                .sum();
            (true, add_local_days(tz, now_ms, -days), saved)
        }
    };
    (fold, daily, tps_cutoff, total_tokens_saved)
}

/// The `byProvider` breakdown object.
fn by_provider_json(fold: &StatsFold, daily: bool) -> Map<String, Value> {
    fold.by_provider
        .iter()
        .map(|(provider, bucket)| {
            (
                provider.clone(),
                Value::Object(bucket_json(bucket, daily, true)),
            )
        })
        .collect()
}

/// The `byModel` breakdown object, with per-model TPS.
fn by_model_json(fold: &StatsFold, daily: bool, tps: &HashMap<String, f64>) -> Map<String, Value> {
    fold.by_model
        .iter()
        .map(|(key, (raw_model, provider, bucket))| {
            let mut item = bucket_json(bucket, daily, false);
            // Daily buckets carry an empty lastUsed string;
            // raw buckets carry the timestamp (bucket_json
            // already inserted it, after cost).
            let last_used = item.remove("lastUsed").unwrap_or_else(|| json!(""));
            item.insert("rawModel".to_string(), json!(raw_model));
            item.insert("provider".to_string(), json!(provider));
            item.insert("lastUsed".to_string(), last_used);
            if let Some(speed) = tps.get(key).or_else(|| tps.get(raw_model))
                && *speed > 0.0
            {
                item.insert("avgTps".to_string(), num(*speed));
                item.insert("avgSpeed".to_string(), num(*speed));
            }
            (key.clone(), Value::Object(item))
        })
        .collect()
}

/// The `byAccount` breakdown object.
fn by_account_json(fold: &StatsFold, daily: bool) -> Map<String, Value> {
    fold.by_account
        .values()
        .map(
            |(raw_model, provider, connection_id, account_name, bucket)| {
                let mut item = bucket_json(bucket, daily, false);
                let last_used = item.remove("lastUsed").unwrap_or_else(|| json!(""));
                item.insert("rawModel".to_string(), json!(raw_model));
                item.insert("provider".to_string(), json!(provider));
                item.insert("connectionId".to_string(), json!(connection_id));
                item.insert("accountName".to_string(), json!(account_name));
                item.insert("lastUsed".to_string(), last_used);
                (
                    format!("{raw_model} ({provider} - {account_name})"),
                    Value::Object(item),
                )
            },
        )
        .collect()
}

/// The `byApiKey` breakdown object.
fn by_api_key_json(fold: &StatsFold, daily: bool) -> Map<String, Value> {
    fold.by_api_key
        .iter()
        .map(
            |(key, (raw_model, provider, masked, key_name, bucket_id, bucket))| {
                let mut item = bucket_json(bucket, daily, false);
                let last_used = item.remove("lastUsed").unwrap_or_else(|| json!(""));
                item.insert("rawModel".to_string(), json!(raw_model));
                item.insert("provider".to_string(), json!(provider));
                item.insert("apiKeyMasked".to_string(), json!(masked));
                item.insert("keyName".to_string(), json!(key_name));
                item.insert("apiKeyKey".to_string(), json!(bucket_id));
                item.insert("lastUsed".to_string(), last_used);
                (key.clone(), Value::Object(item))
            },
        )
        .collect()
}

/// The `byEndpoint` breakdown object.
fn by_endpoint_json(fold: &StatsFold, daily: bool) -> Map<String, Value> {
    fold.by_endpoint
        .iter()
        .map(|(key, (endpoint, raw_model, provider, bucket))| {
            let mut item = bucket_json(bucket, daily, false);
            let last_used = item.remove("lastUsed").unwrap_or_else(|| json!(""));
            item.insert("endpoint".to_string(), json!(endpoint));
            item.insert("rawModel".to_string(), json!(raw_model));
            item.insert("provider".to_string(), json!(provider));
            item.insert("lastUsed".to_string(), last_used);
            (key.clone(), Value::Object(item))
        })
        .collect()
}

/// `GET /api/usage/stats?period=&views=`.
#[must_use]
pub fn view(
    events: &[Event],
    in_flight: &[InFlight],
    period: &str,
    views: Option<&str>,
    now_ms: i64,
    tz: &Tz,
) -> Value {
    let views = parse_views(views);
    let window = resolve_stats_window(period, now_ms, tz);
    let (fold, daily, tps_cutoff, total_tokens_saved) =
        fold_stats_window(events, &window, now_ms, tz);
    let by_provider = by_provider_json(&fold, daily);
    let tps = if views.model() && !fold.by_model.is_empty() {
        model_tps(events, tps_cutoff)
    } else {
        HashMap::new()
    };
    let by_model = if views.model() {
        by_model_json(&fold, daily, &tps)
    } else {
        Map::new()
    };
    let by_account = if views.account() {
        by_account_json(&fold, daily)
    } else {
        Map::new()
    };
    let by_api_key = if views.api_key() {
        by_api_key_json(&fold, daily)
    } else {
        Map::new()
    };
    let by_endpoint = if views.endpoint() {
        by_endpoint_json(&fold, daily)
    } else {
        Map::new()
    };

    // Totals are summed from byProvider (`applyUsageStatsTotals`).
    let successful: i64 = fold.by_provider.values().map(|b| b.requests).sum();
    let total_requests = successful + fold.total_errors;
    let success_rate = if total_requests > 0 {
        let rate = (float64_from_i64(successful) / float64_from_i64(total_requests) * 1000.0)
            .round()
            / 10.0;
        num(rate)
    } else {
        Value::Null
    };
    let (active, pending, error_provider) = active_state(in_flight, events, now_ms);
    let mut view = json!({
        "totalRequests": total_requests,
        "totalErrors": fold.total_errors,
        "successRate": success_rate,
        "totalPromptTokens": fold.by_provider.values().map(|b| b.prompt_tokens).sum::<i64>(),
        "totalCompletionTokens": fold.by_provider.values().map(|b| b.completion_tokens).sum::<i64>(),
        "totalCachedTokens": fold.by_provider.values().map(|b| b.cached_tokens).sum::<i64>(),
        "totalCost": num(fold.by_provider.values().map(|b| b.cost).sum()),
        "byProvider": by_provider,
        "byModel": by_model,
        "byAccount": by_account,
        "byApiKey": by_api_key,
        "byEndpoint": by_endpoint,
        "activeRequests": active,
        "recentRequests": stats_recent(events),
        "errorProvider": error_provider,
        "pending": pending,
    });
    if total_tokens_saved > 0 {
        view["totalTokensSaved"] = json!(total_tokens_saved);
    }
    view
}
