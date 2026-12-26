use std::collections::{BTreeMap, BTreeSet, HashMap};

use router_core::convert::{float64_from_i64, saturating_int64};
use serde_json::{Map, Value, json};

use crate::activity::{Event, Tz, civil_from_days, days_from_civil};

use super::mapping::{DAY_MS, cached_of, is_ok, num, provider_of, rfc3339_s, round1, utc_day_key};
use super::period::add_local_days;

// ---------- GET /api/usage/dashboard ----------

#[derive(Default)]
struct PerfAgg {
    sum: i64,
    count: i64,
    tokens_sum: i64,
    duration_sum: i64,
}

impl PerfAgg {
    /// `foldPerf` with no TTFT sample (activity events carry
    /// only total duration): latency is the total, speed is
    /// output tokens over the total.
    fn fold(&mut self, event: &Event) {
        if event.duration_ms <= 0 {
            return;
        }
        self.sum += event.duration_ms;
        self.count += 1;
        if event.output_tokens <= 0 {
            return;
        }
        let duration = event.duration_ms;
        if duration >= 50 {
            self.tokens_sum += event.output_tokens;
            self.duration_sum += duration;
        }
    }

    fn avg_latency(&self) -> Option<i64> {
        (self.count > 0).then(|| self.sum / self.count)
    }

    fn avg_speed(&self) -> Option<f64> {
        if self.duration_sum == 0 || self.tokens_sum == 0 {
            return None;
        }
        Some(round1(
            float64_from_i64(self.tokens_sum) / (float64_from_i64(self.duration_sum) / 1000.0),
        ))
    }
}

fn latency_score(avg_ms: i64) -> i64 {
    if avg_ms < 2000 {
        100
    } else if avg_ms < 5000 {
        80
    } else if avg_ms < 10_000 {
        60
    } else if avg_ms < 20_000 {
        40
    } else {
        20
    }
}

fn speed_score(tps: f64) -> i64 {
    if tps >= 80.0 {
        100
    } else if tps >= 50.0 {
        80
    } else if tps >= 25.0 {
        60
    } else if tps >= 10.0 {
        40
    } else {
        20
    }
}

/// `computeScore`: success 60%, latency 20%, speed 20%; a
/// missing axis takes a neutral 50.
fn compute_score(success_rate: f64, latency: Option<i64>, speed: Option<i64>) -> i64 {
    let ls = latency.unwrap_or(50);
    let ss = speed.unwrap_or(50);
    let score =
        (success_rate * 0.6 + float64_from_i64(ls) * 0.2 + float64_from_i64(ss) * 0.2).round();
    saturating_int64(score)
}

#[derive(Default, Clone)]
struct GroupRow {
    provider: String,
    model: String,
    requests: i64,
    errors: i64,
    prompt_tokens: i64,
    completion_tokens: i64,
    cost: f64,
    last_used_ms: Option<i64>,
}

/// `buildDashboardNodes`: rows under `min_requests` drop out,
/// unscored rows (no latency sample) sort last.
fn dashboard_nodes(
    rows: &[GroupRow],
    perf: &HashMap<String, PerfAgg>,
    min_requests: i64,
    as_model: bool,
) -> Value {
    let mut scored: Vec<(i64, Value)> = Vec::new();
    for row in rows.iter().filter(|row| row.requests >= min_requests) {
        let key = if as_model {
            format!("{}|{}", row.provider, row.model)
        } else {
            row.provider.clone()
        };
        let success_rate = if row.requests > 0 {
            round1(
                float64_from_i64(row.requests - row.errors) / float64_from_i64(row.requests)
                    * 100.0,
            )
        } else {
            0.0
        };
        let agg = perf.get(&key);
        let avg_latency = agg.and_then(PerfAgg::avg_latency);
        let avg_speed = agg.and_then(PerfAgg::avg_speed);
        let score = avg_latency.map(|latency| {
            compute_score(
                success_rate,
                Some(latency_score(latency)),
                avg_speed.map(speed_score),
            )
        });
        let mut item = Map::new();
        if as_model {
            item.insert("model".to_string(), json!(row.model));
        } else {
            item.insert("name".to_string(), json!(row.provider));
        }
        item.insert("provider".to_string(), json!(row.provider));
        item.insert("requests".to_string(), json!(row.requests));
        item.insert("errors".to_string(), json!(row.errors));
        item.insert("successRate".to_string(), num(success_rate));
        item.insert(
            "avgLatencyMs".to_string(),
            avg_latency.map_or(Value::Null, |v| json!(v)),
        );
        // No TTFT is recorded here, so no TTFT average exists.
        item.insert("avgTtftMs".to_string(), Value::Null);
        item.insert("avgSpeed".to_string(), avg_speed.map_or(Value::Null, num));
        item.insert("hasPerfData".to_string(), json!(avg_latency.is_some()));
        item.insert("score".to_string(), score.map_or(Value::Null, |v| json!(v)));
        item.insert("promptTokens".to_string(), json!(row.prompt_tokens));
        item.insert("completionTokens".to_string(), json!(row.completion_tokens));
        item.insert("cost".to_string(), num(row.cost));
        item.insert(
            "lastUsed".to_string(),
            json!(row.last_used_ms.map_or_else(String::new, rfc3339_s)),
        );
        scored.push((score.unwrap_or(-1), Value::Object(item)));
    }
    // Stable sort by score descending, as in Go.
    scored.sort_by_key(|item| std::cmp::Reverse(item.0));
    Value::Array(scored.into_iter().map(|(_, item)| item).collect())
}

/// One UTC day of dashboard activity: requests include
/// errors, tokens are the success tokens.
#[derive(Default)]
struct DayRow {
    requests: i64,
    errors: i64,
    prompt_tokens: i64,
    completion_tokens: i64,
    cost: f64,
}

/// Daily rows (UTC keys) folded from every event.
fn daily_rows(events: &[Event]) -> BTreeMap<String, DayRow> {
    let mut days: BTreeMap<String, DayRow> = BTreeMap::new();
    for event in events {
        let row = days.entry(utc_day_key(event.timestamp)).or_default();
        row.requests += 1;
        if is_ok(event) {
            row.prompt_tokens += event.input_tokens;
            row.completion_tokens += event.output_tokens;
            row.cost += event.cost;
        } else {
            row.errors += 1;
        }
    }
    days
}

/// Lifetime cards folded from the daily rows.
struct LifetimeTotals {
    total_requests: i64,
    total_tokens: i64,
    total_errors: i64,
    peak_tokens: i64,
    peak_date: String,
    current_streak: i64,
    longest_streak: i64,
}

/// Lifetime totals, peak day, and streaks over the daily
/// rows (newest first), with the current streak counted
/// back from `today` (UTC day number).
fn lifetime_totals(days: &BTreeMap<String, DayRow>, today: i64) -> LifetimeTotals {
    let mut total_requests: i64 = 0;
    let mut total_tokens: i64 = 0;
    let mut total_errors: i64 = 0;
    let mut peak_tokens: i64 = 0;
    let mut peak_date = String::new();
    let mut longest_streak: i64 = 0;
    let mut streak: i64 = 0;
    let mut prev_day: Option<i64> = None;
    let mut active: BTreeSet<i64> = BTreeSet::new();
    for (key, row) in days.iter().rev() {
        let tokens = row.prompt_tokens + row.completion_tokens;
        total_requests += row.requests;
        total_tokens += tokens;
        total_errors += row.errors;
        if tokens > peak_tokens {
            peak_tokens = tokens;
            peak_date.clone_from(key);
        }
        let day_number = {
            let mut parts = key.split('-');
            let year: i64 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(1970);
            let month: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(1);
            let day: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(1);
            days_from_civil(year, month, day)
        };
        if row.requests > 0 {
            active.insert(day_number);
            streak = if prev_day.is_some_and(|prev| prev - day_number == 1) {
                streak + 1
            } else {
                1
            };
            longest_streak = longest_streak.max(streak);
        } else {
            streak = 0;
        }
        prev_day = Some(day_number);
    }
    let mut cursor = if active.contains(&today) {
        today
    } else {
        today - 1
    };
    let mut current_streak: i64 = 0;
    while active.contains(&cursor) {
        current_streak += 1;
        cursor -= 1;
    }
    LifetimeTotals {
        total_requests,
        total_tokens,
        total_errors,
        peak_tokens,
        peak_date,
        current_streak,
        longest_streak,
    }
}

/// Trailing-year heatmap points, oldest first; days with no
/// requests are omitted.
fn heatmap_daily(days: &BTreeMap<String, DayRow>, today: i64) -> Value {
    let mut points: Vec<Value> = Vec::new();
    for i in (0..365).rev() {
        let day_number = today - i;
        let (year, month, day) = civil_from_days(day_number);
        let key = format!("{year:04}-{month:02}-{day:02}");
        if let Some(row) = days.get(&key)
            && row.requests > 0
        {
            points.push(json!({
                "date": key,
                "requests": row.requests,
                "tokens": row.prompt_tokens + row.completion_tokens,
                "cost": num(row.cost),
            }));
        }
    }
    Value::Array(points)
}

/// Trailing-7-day success rows grouped by provider+model,
/// with the cache-hit totals over the same rows.
fn week_model_rows(events: &[Event], now_ms: i64, tz: &Tz) -> (Vec<GroupRow>, i64, i64) {
    // Trailing 7 days of success rows, grouped by
    // provider+model; provider rows fold from the model rows.
    let week_ago = add_local_days(tz, now_ms, -6);
    let week_since = week_ago.div_euclid(1000) * 1000;
    let mut model_rows: BTreeMap<(String, String), GroupRow> = BTreeMap::new();
    let mut cache_hit: i64 = 0;
    let mut cache_total: i64 = 0;
    for event in events
        .iter()
        .filter(|e| is_ok(e) && e.timestamp >= week_since)
    {
        let provider = provider_of(&event.upstream).to_string();
        let row = model_rows
            .entry((provider.clone(), event.model.clone()))
            .or_insert_with(|| GroupRow {
                provider,
                model: event.model.clone(),
                ..GroupRow::default()
            });
        row.requests += 1;
        row.prompt_tokens += event.input_tokens;
        row.completion_tokens += event.output_tokens;
        row.cost += event.cost;
        row.last_used_ms = Some(
            row.last_used_ms
                .map_or(event.timestamp, |last| last.max(event.timestamp)),
        );
        // Cache-hit totals (`GetUsageCacheHitTotalsSince` with
        // no cache-creation counter): only rows with both a
        // cached part and a prompt, excluding whole-prompt
        // cache reads.
        let cached = cached_of(event);
        if cached > 0 && event.input_tokens > 0 && cached != event.input_tokens {
            cache_hit += cached;
            cache_total += event.input_tokens.max(cached);
        }
    }
    let model_rows: Vec<GroupRow> = model_rows.into_values().collect();
    (model_rows, cache_hit, cache_total)
}

/// Provider rows folded from the model rows.
fn provider_rows_from(model_rows: &[GroupRow]) -> Vec<GroupRow> {
    let mut provider_rows: Vec<GroupRow> = Vec::new();
    for row in model_rows {
        if let Some(agg) = provider_rows
            .iter_mut()
            .find(|agg| agg.provider == row.provider)
        {
            agg.requests += row.requests;
            agg.errors += row.errors;
            agg.prompt_tokens += row.prompt_tokens;
            agg.completion_tokens += row.completion_tokens;
            agg.cost += row.cost;
            agg.last_used_ms = match (agg.last_used_ms, row.last_used_ms) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
        } else {
            provider_rows.push(GroupRow {
                model: String::new(),
                ..row.clone()
            });
        }
    }
    provider_rows
}

fn top_model_json(model_rows: &[GroupRow]) -> Value {
    // Top model by tokens; ties break on provider, then model.
    model_rows
        .iter()
        .max_by(|a, b| {
            let tokens_a = a.prompt_tokens + a.completion_tokens;
            let tokens_b = b.prompt_tokens + b.completion_tokens;
            tokens_a
                .cmp(&tokens_b)
                .then(b.provider.cmp(&a.provider))
                .then(b.model.cmp(&a.model))
        })
        .map_or(Value::Null, |row| {
            let mut item = Map::new();
            item.insert("model".to_string(), json!(row.model));
            if !row.provider.is_empty() {
                item.insert("provider".to_string(), json!(row.provider));
            }
            item.insert(
                "tokens".to_string(),
                json!(row.prompt_tokens + row.completion_tokens),
            );
            Value::Object(item)
        })
}

/// Perf aggregates by provider and by provider|model over
/// every retained detail row (success and error).
fn perf_maps(events: &[Event]) -> (HashMap<String, PerfAgg>, HashMap<String, PerfAgg>) {
    // Perf over every retained detail row (success and error).
    let mut node_perf: HashMap<String, PerfAgg> = HashMap::new();
    let mut model_perf: HashMap<String, PerfAgg> = HashMap::new();
    for event in events {
        let provider = provider_of(&event.upstream);
        node_perf
            .entry(provider.to_string())
            .or_default()
            .fold(event);
        model_perf
            .entry(format!("{provider}|{}", event.model))
            .or_default()
            .fold(event);
    }
    (node_perf, model_perf)
}

/// `GET /api/usage/dashboard`: trailing-year heatmap, lifetime
/// cards, and trailing-7-day node health.
#[must_use]
pub fn dashboard_view(events: &[Event], now_ms: i64, tz: &Tz) -> Value {
    let days = daily_rows(events);
    let today = now_ms.div_euclid(DAY_MS);
    let lifetime = lifetime_totals(&days, today);
    let daily = heatmap_daily(&days, today);
    let (model_rows, cache_hit, cache_total) = week_model_rows(events, now_ms, tz);
    let provider_rows = provider_rows_from(&model_rows);
    let top_model = top_model_json(&model_rows);
    let (node_perf, model_perf) = perf_maps(events);

    let success_rate = if lifetime.total_requests > 0 {
        num(round1(
            float64_from_i64(lifetime.total_requests - lifetime.total_errors)
                / float64_from_i64(lifetime.total_requests)
                * 100.0,
        ))
    } else {
        Value::Null
    };
    let cache_hit_rate = if cache_total > 0 {
        num(round1(
            float64_from_i64(cache_hit) / float64_from_i64(cache_total) * 100.0,
        ))
    } else {
        Value::Null
    };

    json!({
        "daily": daily,
        "nodes": dashboard_nodes(&provider_rows, &node_perf, 50, false),
        "models": dashboard_nodes(&model_rows, &model_perf, 10, true),
        "lifetime": {
            "totalRequests": lifetime.total_requests,
            "totalTokens": lifetime.total_tokens,
            "peakTokens": lifetime.peak_tokens,
            "peakDate": lifetime.peak_date,
            "currentStreak": lifetime.current_streak,
            "longestStreak": lifetime.longest_streak,
            "topModel": top_model,
            "cacheHitRate": cache_hit_rate,
            "successRate": success_rate,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::{PerfAgg, compute_score};

    #[test]
    fn stats_rounding_snapshot() {
        // Recorded f64 ratio + round1 outputs (W8: bit-exact
        // int->f64 conversion must not move these).
        let speed = |tokens_sum: i64, duration_sum: i64| {
            PerfAgg {
                tokens_sum,
                duration_sum,
                ..PerfAgg::default()
            }
            .avg_speed()
        };
        assert_eq!(speed(1000, 3000), Some(333.3));
        assert_eq!(speed(1, 3), Some(333.3));
        assert_eq!(speed(12_345, 6789), Some(1818.4));
        assert_eq!(speed(999, 1000), Some(999.0));
        assert_eq!(speed(0, 1000), None);
        assert_eq!(compute_score(100.0, Some(100), Some(100)), 100);
        assert_eq!(compute_score(33.3, Some(50), Some(50)), 40);
        assert_eq!(compute_score(0.0, Some(0), Some(0)), 0);
        assert_eq!(compute_score(99.9, Some(80), Some(60)), 88);
        assert_eq!(compute_score(50.0, None, None), 50);
    }
}
