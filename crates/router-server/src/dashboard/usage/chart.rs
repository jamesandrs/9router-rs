use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use crate::activity::{Event, Tz, civil_from_days, day_start_of, local_civil};

use super::mapping::{ALL_USAGE_DAYS, DAY_MS, HOUR_MS, is_ok, num};
use super::period::period_count;

// ---------- GET /api/usage/chart ----------

const CODENAME_FAMILIES: [(&str, &str); 11] = [
    ("qmodel", "qwen"),
    ("qfmodel", "qwen"),
    ("qwq", "qwen"),
    ("dmodel", "deepseek"),
    ("dfmodel", "deepseek"),
    ("kmodel", "kimi"),
    ("gmodel", "glm"),
    ("gfm", "glm"),
    ("mmodel", "minimax"),
    ("ultimate", "claude"),
    ("performance", "claude"),
];

fn has_hex_prefix(s: &str, n: usize) -> bool {
    let mut count = 0;
    for c in s.chars() {
        if count == n {
            return true;
        }
        if !c.is_ascii_hexdigit() || c.is_ascii_uppercase() {
            // Go checks the lowercased string for [0-9a-f].
            if !(c.is_ascii_digit() || ('a'..='f').contains(&c)) {
                return false;
            }
        }
        count += 1;
    }
    count == n
}

fn trim_trailing_version(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut i = bytes.len();
    while i > 0 && (bytes[i - 1].is_ascii_digit() || bytes[i - 1] == b'.') {
        i -= 1;
    }
    if i == 0 { s } else { &s[..i] }
}

/// `modelFamilyName`: strip the provider prefix, fold known
/// codenames, drop a trailing version run from the first
/// hyphen segment, classify uuid-like prefixes as `other`.
pub(super) fn model_family_name(model: &str) -> String {
    let raw = model.trim();
    if raw.is_empty() {
        return "unknown".to_string();
    }
    let raw = raw.rsplit('/').next().unwrap_or(raw);
    let lower = raw.to_lowercase();
    if has_hex_prefix(&lower, 8) {
        return "other".to_string();
    }
    for (name, family) in CODENAME_FAMILIES {
        if lower.starts_with(name) {
            return family.to_string();
        }
    }
    let first = lower.split('-').next().unwrap_or("");
    if first.is_empty() {
        return "other".to_string();
    }
    let stripped = trim_trailing_version(first);
    let stripped = if stripped.is_empty() { first } else { stripped };
    if stripped == "stepaudio" {
        return "step".to_string();
    }
    stripped.to_string()
}

struct ChartBucket {
    label: String,
    tokens: i64,
    cost: f64,
    by_model: BTreeMap<String, i64>,
}

impl ChartBucket {
    fn new(label: String) -> Self {
        Self {
            label,
            tokens: 0,
            cost: 0.0,
            by_model: BTreeMap::new(),
        }
    }

    fn add(&mut self, event: &Event) {
        let tokens = event.input_tokens + event.output_tokens;
        self.tokens += tokens;
        self.cost += event.cost;
        if tokens != 0 {
            *self
                .by_model
                .entry(model_family_name(&event.model))
                .or_default() += tokens;
        }
    }
}

/// `finalizeChartBuckets`: keep the top 7 families by period
/// total, fold the rest into `other`. Go sorts with unstable
/// `sort.Slice`, so ties are unspecified there; ties break by
/// family name here for a stable legend.
fn finalize_chart_buckets(buckets: &mut [ChartBucket]) {
    let mut totals: BTreeMap<String, i64> = BTreeMap::new();
    for bucket in buckets.iter() {
        for (family, tokens) in &bucket.by_model {
            *totals.entry(family.clone()).or_default() += tokens;
        }
    }
    let mut ranked: Vec<(String, i64)> = totals.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let top: BTreeSet<String> = ranked
        .into_iter()
        .take(7)
        .map(|(family, _)| family)
        .collect();
    for bucket in buckets {
        let mut merged: BTreeMap<String, i64> = BTreeMap::new();
        for (family, tokens) in std::mem::take(&mut bucket.by_model) {
            let key = if top.contains(&family) {
                family
            } else {
                "other".to_string()
            };
            *merged.entry(key).or_default() += tokens;
        }
        bucket.by_model = merged;
    }
}

pub(super) enum ChartKind {
    Today,
    Hourly(i64),
    Month,
    Daily(i64),
    All,
}

/// `parseChartPeriod`: anything unrecognized falls back to 7d.
pub(super) fn parse_chart_period(raw: &str) -> ChartKind {
    match raw {
        "today" => return ChartKind::Today,
        "24h" => return ChartKind::Hourly(24),
        "all" => return ChartKind::All,
        "month" => return ChartKind::Month,
        "30d" => return ChartKind::Daily(30),
        "60d" => return ChartKind::Daily(60),
        _ => {}
    }
    if let Some(n) = period_count(raw, 'd') {
        return ChartKind::Daily(n.min(ALL_USAGE_DAYS));
    }
    if let Some(n) = period_count(raw, 'h') {
        return ChartKind::Hourly(n.min(168));
    }
    ChartKind::Daily(7)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn hourly_buckets(events: &[Event], start_ms: i64, count: i64, tz: &Tz) -> Vec<ChartBucket> {
    let count_usize = usize::try_from(count).unwrap_or(0);
    let mut buckets: Vec<ChartBucket> = (0..count)
        .map(|i| {
            let at = start_ms + i * HOUR_MS;
            let local_ms = at + tz.offset_at(at) * 1000;
            let day_ms = local_ms.rem_euclid(DAY_MS);
            ChartBucket::new(format!(
                "{:02}:{:02}",
                day_ms / HOUR_MS,
                (day_ms / 60_000) % 60
            ))
        })
        .collect();
    for event in events.iter().filter(|e| is_ok(e)) {
        let idx = (event.timestamp - start_ms).div_euclid(HOUR_MS);
        if idx >= 0
            && let Some(bucket) = buckets.get_mut(usize::try_from(idx).unwrap_or(usize::MAX))
        {
            bucket.add(event);
        }
    }
    debug_assert_eq!(buckets.len(), count_usize);
    buckets
}

/// Daily buckets on the UTC calendar ending today (the daily
/// rollup is UTC-keyed), `count` of them.
fn daily_buckets(events: &[Event], now_ms: i64, count: i64) -> Vec<ChartBucket> {
    let today = now_ms.div_euclid(DAY_MS);
    let first = today - (count - 1);
    let mut buckets: Vec<ChartBucket> = (0..count)
        .map(|i| {
            let (_, month, day) = civil_from_days(first + i);
            ChartBucket::new(format!(
                "{} {day}",
                MONTHS[usize::try_from(month - 1).unwrap_or(0)]
            ))
        })
        .collect();
    for event in events.iter().filter(|e| is_ok(e)) {
        let idx = event.timestamp.div_euclid(DAY_MS) - first;
        if idx >= 0
            && let Some(bucket) = buckets.get_mut(usize::try_from(idx).unwrap_or(usize::MAX))
        {
            bucket.add(event);
        }
    }
    buckets
}

/// `GET /api/usage/chart?period=`. An empty `all` window is
/// `[]`; fixed windows always
/// return their full bucket count, zero buckets included.
#[must_use]
pub fn usage_chart_view(events: &[Event], period: &str, now_ms: i64, tz: &Tz) -> Value {
    let mut buckets = match parse_chart_period(period) {
        ChartKind::Today => hourly_buckets(events, day_start_of(tz, now_ms), 24, tz),
        ChartKind::Hourly(count) => hourly_buckets(events, now_ms - count * HOUR_MS, count, tz),
        // One bucket per day elapsed in the local calendar
        // month, on the UTC bucket calendar.
        ChartKind::Month => daily_buckets(events, now_ms, i64::from(local_civil(tz, now_ms).2)),
        ChartKind::Daily(count) => daily_buckets(events, now_ms, count),
        ChartKind::All => {
            let Some(earliest) = events.iter().map(|e| e.timestamp.div_euclid(DAY_MS)).min() else {
                return json!([]);
            };
            let count = (now_ms.div_euclid(DAY_MS) - earliest + 1).max(1);
            daily_buckets(events, now_ms, count)
        }
    };
    finalize_chart_buckets(&mut buckets);
    Value::Array(
        buckets
            .into_iter()
            .map(|bucket| {
                json!({
                    "label": bucket.label,
                    "tokens": bucket.tokens,
                    "cost": num(bucket.cost),
                    "byModel": bucket.by_model,
                })
            })
            .collect(),
    )
}
