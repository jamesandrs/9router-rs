use std::collections::BTreeMap;

use router_core::convert::saturating_int64;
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

/// `GET /api/analytics/compression?period=&since=`: RTK
/// savings aggregated from activity events (Go
/// `compressionAnalytics` summary formulas over its rows;
/// here the activity event is the row, recorded once per
/// request on the main/judge leg so fusion cannot double
/// count). Scope is RTK only — caveman input compression is
/// unmeasured in Go too, and dedup/compact/headroom are not
/// implemented here. Counts only: no sample/content stored.
/// Empty window serves the recorded empty shape unchanged
/// (incl. `avgDurationMs: 25`); `byRtkCategory` is omitted
/// when empty (Go `omitempty`).
#[allow(clippy::too_many_lines)] // Go summary shape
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
        return json!({
            "totalRequests": 0,
            "totalTokensSaved": 0,
            "avgSavingsPct": 0,
            "avgDurationMs": 25,
            "byMode": {},
            "byProvider": {},
            "byModel": {},
            "trend": [],
            "totalSkipped": 0,
            "period": window.label(raw),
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
            "topSavers": [],
            "rtkGain": {
                "estimator": "bytes/4",
                "totalTokensSaved": 0,
                "runs": 0,
                "avgSavingsPct": 0,
                "byFilter": [],
                "discontinuity": RTK_DISCONTINUITY_NOTE,
            },
        });
    }
    let pct = |e: &Event| -> f64 {
        if e.rtk_original_tokens > 0 {
            #[allow(clippy::cast_precision_loss)] // Go float64 estimator parity
            let value = e.tokens_saved as f64 * 100.0 / e.rtk_original_tokens as f64;
            value
        } else {
            0.0
        }
    };
    #[allow(clippy::cast_precision_loss)]
    let count_f = savers.len() as f64;
    let avg_pct = (savers.iter().map(|e| pct(e)).sum::<f64>() / count_f).round();
    #[allow(clippy::cast_precision_loss)]
    let avg_duration = saturating_int64(
        (savers.iter().map(|e| e.duration_ms).sum::<i64>() as f64 / count_f).round(),
    );
    let total_saved: i64 = savers.iter().map(|e| e.tokens_saved).sum();

    // byProvider / byModel, Go cap 50 by saved desc.
    let breakdown = |key: &dyn Fn(&Event) -> String| -> (Map<String, Value>, usize, bool) {
        let mut groups: BTreeMap<String, (i64, i64, f64)> = BTreeMap::new();
        for e in &savers {
            let entry = groups.entry(key(e)).or_default();
            entry.0 += 1;
            entry.1 += e.tokens_saved;
            entry.2 += pct(e);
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
                #[allow(clippy::cast_precision_loss)]
                item.insert(
                    "avgSavingsPct".into(),
                    num((pct_sum / count as f64).round()),
                );
                (name, Value::Object(item))
            })
            .collect();
        (map, truncated, with_pct)
    };
    let (by_provider_full, truncated_providers, _) =
        breakdown(&|e: &Event| provider_of(&e.upstream).to_string());
    // Go provider stats carry no avgSavingsPct.
    let by_provider: Map<String, Value> = by_provider_full
        .into_iter()
        .map(|(name, mut item)| {
            if let Value::Object(map) = &mut item {
                map.remove("avgSavingsPct");
            }
            (name, item)
        })
        .collect();
    let (by_model, truncated_models, _) = breakdown(&|e: &Event| e.model.clone());

    let mut by_category: BTreeMap<String, crate::tokensaver::rtk::CategoryCount> = BTreeMap::new();
    for e in &savers {
        for (filter, count) in &e.rtk_category_counts {
            let entry = by_category.entry(filter.clone()).or_default();
            entry.count += count.count;
            entry.tokens_saved += count.tokens_saved;
            entry.compressed_outputs += count.compressed_outputs;
        }
    }

    // Hourly UTC trend; unbounded window returns none (Go).
    let trend: Vec<Value> = if window.cutoff_ms.is_none() {
        Vec::new()
    } else {
        let mut hours: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
        for e in &savers {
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
    };

    let mut top: Vec<&Event> = savers.clone();
    top.sort_by(|a, b| {
        b.tokens_saved
            .cmp(&a.tokens_saved)
            .then(b.timestamp.cmp(&a.timestamp))
            .then(b.id.cmp(&a.id))
    });
    top.truncate(10);
    let top_savers: Vec<Value> = top
        .into_iter()
        .map(|e| {
            json!({
                "requestId": e.id.to_string(),
                "timestamp": rfc3339_s(e.timestamp),
                "provider": provider_of(&e.upstream),
                "model": e.model,
                "mode": "rtk",
                "originalTokens": e.rtk_original_tokens,
                "compressedTokens": (e.rtk_original_tokens - e.tokens_saved).max(0),
                "tokensSaved": e.tokens_saved,
                "savingsPct": num(pct(e)),
                "durationMs": e.duration_ms,
                "estimatedUsd": 0,
            })
        })
        .collect();

    let mut out = json!({
        "totalRequests": savers.len(),
        "totalTokensSaved": total_saved,
        "avgSavingsPct": num(avg_pct),
        "avgDurationMs": avg_duration,
        "byMode": {
            "rtk": {
                "count": savers.len(),
                "tokensSaved": total_saved,
                "avgSavingsPct": num(avg_pct),
            }
        },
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
        "topSavers": top_savers,
    });
    // R7 gain-style summary (original `rtk gain`
    // equivalent): totals preserved across the R6
    // estimator break, discontinuity stated, top
    // filters by saved tokens. Counts only.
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
    out["rtkGain"] = json!({
        "estimator": "bytes/4",
        "totalTokensSaved": total_saved,
        "runs": savers.len(),
        "avgSavingsPct": num(avg_pct),
        "byFilter": by_filter,
        "discontinuity": RTK_DISCONTINUITY_NOTE,
    });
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
/// `porting/README.md` (the views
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
