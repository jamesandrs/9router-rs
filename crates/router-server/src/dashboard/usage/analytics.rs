use std::collections::BTreeMap;

use router_core::convert::{float64_from_i64, float64_from_usize, saturating_int64};
use serde_json::{Map, Value, json};

use crate::activity::{Event, Tz};

use super::chart::{ChartKind, parse_chart_period};
use super::details::details_since;
use super::mapping::{HOUR_MS, num, provider_of, rfc3339_s};
use super::period::{StatsWindow, parse_views, resolve_analytics_window, resolve_stats_window};

// ---------- cache / compression empty states ----------

/// `GET /api/cache?period=&since=&trendHours=`: no semantic
/// cache and no prompt-cache ledger here, so the recorded
/// empty shape. The window name resolves exactly as the
/// handler resolves it (`period`, then `since`, then
/// `trendHours` capped at 720, default 24h) and echoes as
/// `promptCache.period`; `lastUpdated` is the read instant.
#[must_use]
pub fn cache_stats_view(
    period: Option<&str>,
    since: Option<&str>,
    trend_hours: Option<&str>,
    now_ms: i64,
    tz: &Tz,
) -> Value {
    let raw = match period.filter(|raw| !raw.is_empty()) {
        Some(raw) => raw.to_string(),
        None => {
            if let Some(raw) = since.filter(|raw| !raw.is_empty()) {
                raw.to_string()
            } else {
                let hours = trend_hours
                    .and_then(|raw| raw.parse::<i64>().ok())
                    .filter(|hours| *hours > 0)
                    .map_or(24, |hours| hours.min(720));
                format!("{hours}h")
            }
        }
    };
    let window = resolve_analytics_window(&raw, now_ms, tz);
    json!({
        "semanticCache": {
            "memoryEntries": 0,
            "dbEntries": 0,
            "hits": 0,
            "misses": 0,
            "hitRate": "0.0",
            "tokensSaved": 0,
        },
        "promptCache": {
            "totalRequests": 0,
            "requestsWithCacheControl": 0,
            "totalInputTokens": 0,
            "totalCachedTokens": 0,
            "totalCacheCreationTokens": 0,
            "tokensSaved": 0,
            "estimatedCostSaved": 0,
            "byProvider": {},
            "byModel": {},
            "lastUpdated": rfc3339_s(now_ms),
            "period": window.label(&raw),
            "truncatedProviders": 0,
            "truncatedModels": 0,
        },
        "trend": [],
        "idempotency": { "activeKeys": 0, "windowMs": 5000 },
        "config": { "semanticCacheEnabled": false },
    })
}

/// `GET /api/cache/entries?page=&limit=&search=&model=&sortBy=&sortOrder=`:
/// the empty page, with the handler's page/limit defaults
/// (page below 1 is 1, limit below 1 is 20, totalPages at
/// least 1). The filter parameters cannot match anything.
#[must_use]
pub fn cache_entries_view(page: Option<&str>, limit: Option<&str>) -> Value {
    let page = page
        .and_then(|raw| raw.parse::<i64>().ok())
        .filter(|page| *page >= 1)
        .unwrap_or(1);
    let limit = limit
        .and_then(|raw| raw.parse::<i64>().ok())
        .filter(|limit| *limit >= 1)
        .unwrap_or(20);
    json!({
        // A nil entry slice marshals as null, not [].
        "entries": [],
        "pagination": {
            "page": page,
            "limit": limit,
            "total": 0,
            "totalPages": 1,
        },
    })
}

/// The recorded empty compression shape for a window with
/// no compression savers.
fn empty_compression_view(period_label: &str) -> Value {
    json!({
        "totalRequests": 0,
        "totalTokensSaved": 0,
        "avgSavingsPct": 0,
        "avgDurationMs": 25,
        "byMode": {},
        "byProvider": {},
        "byModel": {},
        "trend": [],
        "totalSkipped": 0,
        "period": period_label,
        "truncatedProviders": 0,
        "truncatedModels": 0,
        "validationFallbacks": 0,
        "realUsage": {
            "requestsWithReceipts": 0,
            "promptTokens": 0,
            "completionTokens": 0,
            "totalTokens": 0,
            "cacheReadTokens": 0,
            "cacheWriteTokens": 0,
            "estimatedUsdSaved": 0,
            "bySource": {},
        },
        "roiTokensPerMs": 0,
        "recentRequests": [],
        "rtkGain": {
            "estimator": "bytes/4",
            "totalTokensSaved": 0,
            "runs": 0,
            "avgSavingsPct": 0,
            "byFilter": [],
            "discontinuity": RTK_DISCONTINUITY_NOTE,
        },
    })
}

/// One saver's savings percentage of its original tokens.
fn savings_pct(event: &Event) -> f64 {
    if event.rtk_original_tokens > 0 {
        float64_from_i64(event.tokens_saved) * 100.0 / float64_from_i64(event.rtk_original_tokens)
    } else {
        0.0
    }
}

/// Headline compression totals over the savers.
struct CompressionTotals {
    avg_pct: f64,
    avg_duration: i64,
    total_saved: i64,
}

fn compression_totals(savers: &[&Event]) -> CompressionTotals {
    let count_f = float64_from_usize(savers.len());
    let avg_pct = (savers.iter().map(|e| savings_pct(e)).sum::<f64>() / count_f).round();
    let avg_duration = saturating_int64(
        (float64_from_i64(savers.iter().map(|e| e.duration_ms).sum::<i64>()) / count_f).round(),
    );
    let total_saved: i64 = savers.iter().map(|e| e.tokens_saved).sum();
    CompressionTotals {
        avg_pct,
        avg_duration,
        total_saved,
    }
}

/// byProvider / byModel breakdown, Go cap 50 by saved desc:
/// the map, the truncated count, and whether any group has
/// a nonzero savings percentage.
fn savings_breakdown(
    savers: &[&Event],
    key: &dyn Fn(&Event) -> String,
) -> (Map<String, Value>, usize, bool) {
    let mut groups: BTreeMap<String, (i64, i64, f64)> = BTreeMap::new();
    for e in savers {
        let entry = groups.entry(key(e)).or_default();
        entry.0 += 1;
        entry.1 += e.tokens_saved;
        entry.2 += savings_pct(e);
    }
    let truncated = groups.len().saturating_sub(50);
    let mut ranked: Vec<(String, (i64, i64, f64))> = groups.into_iter().collect();
    ranked.sort_by(|a, b| b.1.1.cmp(&a.1.1).then(a.0.cmp(&b.0)));
    ranked.truncate(50);
    let with_pct = ranked.iter().any(|(_, (_, _, p))| *p != 0.0);
    let map = ranked
        .into_iter()
        .map(|(name, (count, saved, pct_sum))| {
            let mut item = Map::new();
            item.insert("count".into(), json!(count));
            item.insert("tokensSaved".into(), json!(saved));
            item.insert(
                "avgSavingsPct".into(),
                num((pct_sum / float64_from_i64(count)).round()),
            );
            (name, Value::Object(item))
        })
        .collect();
    (map, truncated, with_pct)
}

/// The `byProvider` breakdown and its truncated count; Go
/// provider stats carry no `avgSavingsPct`.
fn provider_breakdown(savers: &[&Event]) -> (Map<String, Value>, usize) {
    let (by_provider_full, truncated_providers, _) =
        savings_breakdown(savers, &|e: &Event| provider_of(&e.upstream).to_string());
    let by_provider: Map<String, Value> = by_provider_full
        .into_iter()
        .map(|(name, mut item)| {
            if let Value::Object(map) = &mut item {
                map.remove("avgSavingsPct");
            }
            (name, item)
        })
        .collect();
    (by_provider, truncated_providers)
}

/// The saver group a category belongs to: its own name
/// for dedup/compact/headroom, `rtk` for every real RTK
/// filter/handler category.
fn category_group(category: &str) -> &'static str {
    match category {
        "dedup" => "dedup",
        "compact" => "compact",
        "headroom" => "headroom",
        _ => "rtk",
    }
}

/// Category counts summed over the savers, RTK filters
/// only — dedup/compact/headroom are excluded so the RTK
/// gain summary and `byRtkCategory` never claim them.
fn rtk_category_totals(
    savers: &[&Event],
) -> BTreeMap<String, crate::tokensaver::rtk::CategoryCount> {
    let mut by_category: BTreeMap<String, crate::tokensaver::rtk::CategoryCount> = BTreeMap::new();
    for e in savers {
        for (filter, count) in &e.rtk_category_counts {
            if category_group(filter) != "rtk" {
                continue;
            }
            let entry = by_category.entry(filter.clone()).or_default();
            entry.count += count.count;
            entry.tokens_saved += count.tokens_saved;
            entry.compressed_outputs += count.compressed_outputs;
        }
    }
    by_category
}

/// `byMode` split by saver group (rtk / dedup / compact /
/// headroom): a mixed request counts once per group it
/// contributed to, with that group's category tokens —
/// never the whole request labelled RTK. A saver with no
/// category attribution (legacy rows) is `unattributed`,
/// not silently RTK.
fn by_mode_json(savers: &[&Event]) -> Map<String, Value> {
    // group -> (contributing requests, category tokens, pct sum)
    let mut groups: BTreeMap<&str, (i64, i64, f64)> = BTreeMap::new();
    for e in savers {
        let mut per_group: BTreeMap<&str, i64> = BTreeMap::new();
        for (filter, count) in &e.rtk_category_counts {
            *per_group.entry(category_group(filter)).or_default() += count.tokens_saved;
        }
        if per_group.is_empty() {
            per_group.insert("unattributed", e.tokens_saved);
        }
        for (group, saved) in per_group {
            let entry = groups.entry(group).or_default();
            entry.0 += 1;
            entry.1 += saved;
            entry.2 += savings_pct(e);
        }
    }
    groups
        .into_iter()
        .map(|(group, (count, saved, pct_sum))| {
            (
                group.to_string(),
                json!({
                    "count": count,
                    "tokensSaved": saved,
                    "avgSavingsPct": num((pct_sum / float64_from_i64(count)).round()),
                }),
            )
        })
        .collect()
}

/// One request's mode label: the single saver group that
/// contributed, `mixed` when several did, `unattributed`
/// for legacy rows with no category counts.
fn mode_of(event: &Event) -> &'static str {
    let mut groups: Vec<&str> = Vec::new();
    for filter in event.rtk_category_counts.keys() {
        let group = category_group(filter);
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    match groups.as_slice() {
        [] => "unattributed",
        [only] => only,
        _ => "mixed",
    }
}

/// Hourly UTC trend; an unbounded window returns none (Go).
fn hourly_trend(savers: &[&Event], bounded: bool) -> Vec<Value> {
    if bounded {
        let mut hours: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
        for e in savers {
            let hour = e.timestamp.div_euclid(HOUR_MS) * HOUR_MS;
            let entry = hours.entry(hour).or_default();
            entry.0 += 1;
            entry.1 += e.tokens_saved;
        }
        hours
            .into_iter()
            .map(|(hour, (count, saved))| {
                json!({
                    "hour": rfc3339_s(hour),
                    "count": count,
                    "tokensSaved": saved,
                })
            })
            .collect()
    } else {
        Vec::new()
    }
}

/// Latest 20 savers, newest first (timestamp, then id) —
/// recent activity, not a biggest-savers ranking. Each
/// row carries its per-filter `filters[]` from the
/// recorded category counts, biggest filter first.
fn recent_requests_json(savers: &[&Event]) -> Vec<Value> {
    let mut recent: Vec<&Event> = savers.to_vec();
    recent.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then(b.id.cmp(&a.id)));
    recent.truncate(20);
    recent
        .into_iter()
        .map(|e| {
            let mut filters: Vec<Value> = e
                .rtk_category_counts
                .iter()
                .map(|(filter, count)| {
                    json!({
                        "filter": filter,
                        "count": count.count,
                        "tokensSaved": count.tokens_saved,
                        "compressedOutputs": count.compressed_outputs,
                    })
                })
                .collect();
            filters.sort_by(|a, b| {
                b["tokensSaved"]
                    .as_i64()
                    .cmp(&a["tokensSaved"].as_i64())
                    .then(a["filter"].as_str().cmp(&b["filter"].as_str()))
            });
            json!({
                "requestId": e.id.to_string(),
                "timestamp": rfc3339_s(e.timestamp),
                "provider": provider_of(&e.upstream),
                "model": e.model,
                "mode": mode_of(e),
                "filters": filters,
                "originalTokens": e.rtk_original_tokens,
                "compressedTokens": (e.rtk_original_tokens - e.tokens_saved).max(0),
                "tokensSaved": e.tokens_saved,
                "savingsPct": num(savings_pct(e)),
                "durationMs": e.duration_ms,
                "estimatedUsd": 0,
            })
        })
        .collect()
}

fn rtk_gain_json(
    by_category: &BTreeMap<String, crate::tokensaver::rtk::CategoryCount>,
    total_saved: i64,
    runs: usize,
    avg_pct: f64,
) -> Value {
    let mut by_filter: Vec<Value> = by_category
        .iter()
        .map(|(filter, count)| {
            json!({
                "filter": filter,
                "count": count.count,
                "tokensSaved": count.tokens_saved,
                "compressedOutputs": count.compressed_outputs,
            })
        })
        .collect();
    by_filter.sort_by(|a, b| {
        b["tokensSaved"]
            .as_i64()
            .cmp(&a["tokensSaved"].as_i64())
            .then(a["filter"].as_str().cmp(&b["filter"].as_str()))
    });
    by_filter.truncate(10);
    json!({
        "estimator": "bytes/4",
        "totalTokensSaved": total_saved,
        "runs": runs,
        "avgSavingsPct": num(avg_pct),
        "byFilter": by_filter,
        "discontinuity": RTK_DISCONTINUITY_NOTE,
    })
}

/// `GET /api/analytics/compression?period=&since=`:
/// compression savings aggregated from activity events
/// (Go `compressionAnalytics` summary formulas over its
/// rows; here the activity event is the row, recorded
/// once per request on the main/judge leg so fusion
/// cannot double count). Caveman input compression is
/// unmeasured in Go too. Dedup/compact/headroom savings
/// ride the same category map but are reported under
/// their own mode labels; only real RTK categories feed
/// `byRtkCategory`/`rtkGain`. `recentRequests` is the
/// latest 20 savers, newest first. Counts only: no
/// sample/content stored.
/// Empty window serves the recorded empty shape unchanged
/// (incl. `avgDurationMs: 25`); `byRtkCategory` is omitted
/// when empty (Go `omitempty`).
#[must_use]
pub fn compression_analytics_view(
    events: &[Event],
    period: Option<&str>,
    since: Option<&str>,
    now_ms: i64,
    tz: &Tz,
) -> Value {
    let raw = period
        .filter(|raw| !raw.is_empty())
        .or_else(|| since.filter(|raw| !raw.is_empty()))
        .unwrap_or("");
    let window = resolve_analytics_window(raw, now_ms, tz);
    let savers: Vec<&Event> = events
        .iter()
        .filter(|e| e.tokens_saved > 0)
        .filter(|e| window.cutoff_ms.is_none_or(|cutoff| e.timestamp >= cutoff))
        .collect();
    if savers.is_empty() {
        return empty_compression_view(&window.label(raw));
    }
    let totals = compression_totals(&savers);
    let (by_provider, truncated_providers) = provider_breakdown(&savers);
    let (by_model, truncated_models, _) = savings_breakdown(&savers, &|e: &Event| e.model.clone());
    let by_category = rtk_category_totals(&savers);
    let trend = hourly_trend(&savers, window.cutoff_ms.is_some());
    let recent_requests = recent_requests_json(&savers);
    // RTK gain totals are the RTK categories' own sums and
    // the requests that contributed an RTK category —
    // dedup/compact/headroom savings never inflate them.
    let rtk_saved: i64 = by_category.values().map(|count| count.tokens_saved).sum();
    let rtk_savers: Vec<&&Event> = savers
        .iter()
        .filter(|e| {
            e.rtk_category_counts
                .keys()
                .any(|filter| category_group(filter) == "rtk")
        })
        .collect();
    let rtk_avg_pct = if rtk_savers.is_empty() {
        0.0
    } else {
        (rtk_savers.iter().map(|e| savings_pct(e)).sum::<f64>()
            / float64_from_usize(rtk_savers.len()))
        .round()
    };

    let mut out = json!({
        "totalRequests": savers.len(),
        "totalTokensSaved": totals.total_saved,
        "avgSavingsPct": num(totals.avg_pct),
        "avgDurationMs": totals.avg_duration,
        "byMode": by_mode_json(&savers),
        "byProvider": by_provider,
        "byModel": by_model,
        "trend": trend,
        "totalSkipped": 0,
        "period": window.label(raw),
        "truncatedProviders": truncated_providers,
        "truncatedModels": truncated_models,
        "validationFallbacks": 0,
        "realUsage": {
            "requestsWithReceipts": 0,
            "promptTokens": 0,
            "completionTokens": 0,
            "totalTokens": 0,
            "cacheReadTokens": 0,
            "cacheWriteTokens": 0,
            "estimatedUsdSaved": 0,
            "bySource": {},
        },
        "roiTokensPerMs": 0,
        "recentRequests": recent_requests,
    });
    // R7 gain-style summary (original `rtk gain`
    // equivalent): totals preserved across the R6
    // estimator break, discontinuity stated, top
    // filters by saved tokens. Counts only.
    out["rtkGain"] = rtk_gain_json(&by_category, rtk_saved, rtk_savers.len(), rtk_avg_pct);
    if !by_category.is_empty() {
        out["byRtkCategory"] = serde_json::to_value(by_category).unwrap_or_else(|_| json!({}));
    }
    out
}

/// Stated on every gain summary: R6 unified the
/// estimator on original bytes/4, so totals spanning
/// the break are preserved but not directly
/// comparable per-run (marker in config, R7).
const RTK_DISCONTINUITY_NOTE: &str = "estimator unified to bytes/4 at R6;     totals preserved, pre-marker runs may use the legacy dual estimator";

/// The period resolvers' combined answer, exposed for the
/// recording evidence in
/// `docs/PORTING.md` (the views
/// above are the public surface).
#[doc(hidden)]
pub fn period_resolution(period: &str, views: Option<&str>, now_ms: i64, tz: &Tz) -> Value {
    let (daily, days, since_ms) = match resolve_stats_window(period, now_ms, tz) {
        StatsWindow::Since(since_ms) => (false, 0, json!(since_ms)),
        StatsWindow::Daily(days) => (true, days, Value::Null),
    };
    let (chart_kind, chart_count) = match parse_chart_period(period) {
        ChartKind::Today => ("today", 24),
        ChartKind::Hourly(count) if period == "24h" => ("24h", count),
        ChartKind::Hourly(count) => ("hourly", count),
        ChartKind::Month => ("month", 0),
        ChartKind::Daily(count) => ("daily", count),
        ChartKind::All => ("all", 0),
    };
    let views = parse_views(views);
    let analytics = resolve_analytics_window(period, now_ms, tz);
    json!({
        "daily": daily,
        "days": days,
        "sinceMs": since_ms,
        "chartKind": chart_kind,
        "chartCount": chart_count,
        "detailsSince": details_since(period, now_ms, tz)
            .map_or_else(String::new, rfc3339_s),
        "views": {
            "provider": true,
            "model": views.model(),
            "account": views.account(),
            "apiKey": views.api_key(),
            "endpoint": views.endpoint(),
        },
        "analytics": {
            "cutoffMs": analytics.cutoff_ms.map_or(Value::Null, |ms| json!(ms)),
            "hours": analytics.hours(now_ms),
            "unbounded": analytics.cutoff_ms.is_none(),
            "label": analytics.label(period),
        },
    })
}
