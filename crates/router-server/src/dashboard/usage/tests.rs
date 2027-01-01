use serde_json::{Value, json};

use crate::activity::{Event, InFlight, Tz, days_from_civil};

use super::chart::model_family_name;
use super::mapping::{DAY_MS, HOUR_MS};
use super::{
    DetailsQuery, cache_entries_view, cache_stats_view, chart_view, compression_analytics_view,
    connection_usage_view, dashboard_view, pending_detail_view, request_detail_view,
    request_details_view, request_details_with_pending, stats_view, stream_payload,
    usage_api_keys_view,
};

/// 2026-12-22T10:00:00Z.
fn now() -> i64 {
    days_from_civil(2026, 12, 22) * DAY_MS + 10 * HOUR_MS
}

fn event(id: i64, ts: i64, upstream: &str, model: &str, status: &str) -> Event {
    Event {
        id,
        timestamp: ts,
        kind: "chat".to_string(),
        model: model.to_string(),
        requested_model: model.to_string(),
        upstream: upstream.to_string(),
        input_tokens: 100,
        output_tokens: 50,
        cached_tokens: Some(10),
        duration_ms: 1000,
        status: status.to_string(),
        ..Event::default()
    }
}

/// Multi-day, multi-model, ok+error seed: today (UTC) two
/// zen ok + one kilo ok + one zen error, yesterday one zen
/// ok, three days ago one kilo error.
fn seeded() -> Vec<Event> {
    let n = now();
    vec![
        event(1, n - 3 * DAY_MS, "kilo", "kilo-auto/free", "error"),
        event(2, n - DAY_MS, "zen", "big-pickle", "ok"),
        event(3, n - 2 * HOUR_MS, "zen", "big-pickle", "ok"),
        event(4, n - HOUR_MS, "zen", "gpt-5-codex", "ok"),
        event(5, n - 30 * 60_000, "kilo", "kilo-auto/free", "ok"),
        event(6, n - 10 * 60_000, "zen", "big-pickle", "error"),
    ]
}

#[test]
fn stats_raw_window_totals_and_breakdowns() {
    let tz = Tz::fixed(0);
    let view = stats_view(&seeded(), &[], "today", None, now(), &tz);
    // 3 ok + 1 error today, counted once each.
    assert_eq!(view["totalRequests"], json!(4));
    assert_eq!(view["totalErrors"], json!(1));
    assert_eq!(view["successRate"], json!(75));
    assert_eq!(view["totalPromptTokens"], json!(300));
    assert_eq!(view["totalCompletionTokens"], json!(150));
    assert_eq!(view["totalCachedTokens"], json!(30));
    assert_eq!(view["totalCost"], json!(0));
    let zen = &view["byProvider"]["opencode"];
    assert_eq!(zen["requests"], json!(2));
    assert_eq!(zen["errors"], json!(0));
    assert_eq!(zen["lastUsed"], json!("2026-12-22T09:00:00Z"));
    assert_eq!(view["byProvider"]["kilocode"]["requests"], json!(1));
    let model = &view["byModel"]["big-pickle (opencode)"];
    assert_eq!(model["rawModel"], json!("big-pickle"));
    assert_eq!(model["provider"], json!("opencode"));
    assert_eq!(model["avgTps"], json!(50));
    assert_eq!(model["avgSpeed"], json!(50));
    let account = &view["byAccount"]["big-pickle (opencode - OpenCode Free)"];
    assert_eq!(account["connectionId"], json!("opencode"));
    assert_eq!(account["accountName"], json!("OpenCode Free"));
    let key = &view["byApiKey"]["local-no-key|big-pickle|opencode"];
    assert_eq!(key["keyName"], json!("Local (No Key)"));
    assert_eq!(key["apiKeyMasked"], json!("local-no-key"));
    let endpoint = &view["byEndpoint"]["/v1/chat/completions|big-pickle|opencode"];
    assert_eq!(endpoint["endpoint"], json!("/v1/chat/completions"));
    // Recent: newest success first, error row excluded.
    let recent = view["recentRequests"].as_array().unwrap();
    assert_eq!(recent[0]["model"], json!("kilo-auto/free"));
    assert_eq!(recent[0]["status"], json!("ok"));
    assert_eq!(view["activeRequests"], json!([]));
    assert_eq!(view["pending"], json!({"byModel": {}, "byAccount": {}}));
    // The error 10 minutes ago is outside the 10s window.
    assert_eq!(view["errorProvider"], json!(""));
}

#[test]
fn stats_daily_window_double_counts_errors_like_go() {
    let tz = Tz::fixed(0);
    // 7d daily: three day-rows exist, all included. Daily
    // requests include errors (4 ok + 2 error = 6) and the
    // handler adds totalErrors again: 6 + 2 = 8.
    let view = stats_view(&seeded(), &[], "7d", None, now(), &tz);
    assert_eq!(view["totalRequests"], json!(8));
    assert_eq!(view["totalErrors"], json!(2));
    assert_eq!(view["successRate"], json!(75));
    assert_eq!(view["totalPromptTokens"], json!(400));
    let zen = &view["byProvider"]["opencode"];
    assert_eq!(zen["requests"], json!(4));
    assert_eq!(zen["errors"], json!(1));
    assert!(zen.get("lastUsed").is_none());
    assert_eq!(
        view["byModel"]["big-pickle (opencode)"]["lastUsed"],
        json!("")
    );
    // Daily byAccount is per connection: first model wins.
    let account = &view["byAccount"]["big-pickle (opencode - OpenCode Free)"];
    assert_eq!(account["requests"], json!(3));
    // Error-only day still creates provider/model buckets.
    assert_eq!(view["byProvider"]["kilocode"]["requests"], json!(2));
    assert_eq!(view["byProvider"]["kilocode"]["errors"], json!(1));
}

#[test]
fn stats_views_none_and_subset() {
    let tz = Tz::fixed(0);
    let none = stats_view(&seeded(), &[], "today", Some("none"), now(), &tz);
    assert_eq!(none["byModel"], json!({}));
    assert_eq!(none["byAccount"], json!({}));
    assert!(!none["byProvider"].as_object().unwrap().is_empty());
    let subset = stats_view(&seeded(), &[], "today", Some("model, bogus"), now(), &tz);
    assert!(!subset["byModel"].as_object().unwrap().is_empty());
    assert_eq!(subset["byEndpoint"], json!({}));
}

#[test]
fn stats_period_fallbacks() {
    let tz = Tz::fixed(7 * 3600);
    // Unknown period is the 7d daily window; empty is today
    // (local midnight, so the 03:00Z event is today in WIB).
    let unknown = stats_view(&seeded(), &[], "last-tuesday", None, now(), &tz);
    assert_eq!(unknown["totalErrors"], json!(2));
    let empty = stats_view(&seeded(), &[], "", None, now(), &tz);
    assert_eq!(empty["totalRequests"], json!(4));
    let month = stats_view(&seeded(), &[], "month", None, now(), &tz);
    assert_eq!(month["totalRequests"], json!(6));
    assert_eq!(month["totalErrors"], json!(2));
}

#[test]
fn chart_buckets_sum_to_stats() {
    let tz = Tz::fixed(0);
    let events = seeded();
    let chart = chart_view(&events, "7d", now(), &tz);
    let buckets = chart.as_array().unwrap();
    assert_eq!(buckets.len(), 7);
    assert_eq!(buckets[6]["label"], json!("Dec 22"));
    let chart_tokens: i64 = buckets.iter().map(|b| b["tokens"].as_i64().unwrap()).sum();
    let stats = stats_view(&events, &[], "7d", None, now(), &tz);
    let stats_tokens = stats["totalPromptTokens"].as_i64().unwrap()
        + stats["totalCompletionTokens"].as_i64().unwrap();
    assert_eq!(chart_tokens, stats_tokens);
    // Family split sums to the bucket total.
    for bucket in buckets {
        let split: i64 = bucket["byModel"]
            .as_object()
            .unwrap()
            .values()
            .map(|v| v.as_i64().unwrap())
            .sum();
        assert_eq!(split, bucket["tokens"].as_i64().unwrap());
    }
    let today = chart_view(&events, "today", now(), &tz);
    let hours = today.as_array().unwrap();
    assert_eq!(hours.len(), 24);
    assert_eq!(hours[0]["label"], json!("00:00"));
    assert_eq!(hours[8]["tokens"], json!(150));
    assert_eq!(hours[9]["tokens"], json!(300));
    let all = chart_view(&events, "all", now(), &tz);
    assert_eq!(all.as_array().unwrap().len(), 4);
    assert_eq!(chart_view(&[], "all", now(), &tz), json!([]));
    assert_eq!(
        chart_view(&[], "24h", now(), &tz).as_array().unwrap().len(),
        24
    );
}

#[test]
fn model_families() {
    assert_eq!(model_family_name("gpt-5.6-sol"), "gpt");
    assert_eq!(model_family_name("oc/big-pickle"), "big");
    assert_eq!(model_family_name("qwen3.8-max"), "qwen");
    assert_eq!(model_family_name("qfmodel"), "qwen");
    assert_eq!(model_family_name("85d2a64e-1234"), "other");
    assert_eq!(model_family_name(""), "unknown");
    assert_eq!(model_family_name("stepaudio-2"), "step");
    assert_eq!(model_family_name("-free"), "other");
}

#[test]
fn dashboard_lifetime_and_nodes() {
    let tz = Tz::fixed(0);
    let view = dashboard_view(&seeded(), now(), &tz);
    let lifetime = &view["lifetime"];
    assert_eq!(lifetime["totalRequests"], json!(6));
    assert_eq!(lifetime["totalTokens"], json!(600));
    assert_eq!(lifetime["peakTokens"], json!(450));
    assert_eq!(lifetime["peakDate"], json!("2026-12-22"));
    assert_eq!(lifetime["currentStreak"], json!(2));
    assert_eq!(lifetime["longestStreak"], json!(2));
    assert_eq!(lifetime["successRate"], json!(66.7));
    assert_eq!(lifetime["topModel"]["model"], json!("big-pickle"));
    assert_eq!(lifetime["topModel"]["tokens"], json!(300));
    // cached 10 of prompt 100 on every success row.
    assert_eq!(lifetime["cacheHitRate"], json!(10));
    let daily = view["daily"].as_array().unwrap();
    assert_eq!(daily.len(), 3);
    assert_eq!(daily[2]["date"], json!("2026-12-22"));
    assert_eq!(daily[2]["requests"], json!(4));
    // Under the 50/10 request floors: no node rows.
    assert_eq!(view["nodes"], json!([]));
    assert_eq!(view["models"], json!([]));
}

#[test]
fn dashboard_node_scoring() {
    let tz = Tz::fixed(0);
    let events: Vec<Event> = (0..60)
        .map(|i| event(i, now() - i * 60_000, "zen", "big-pickle", "ok"))
        .collect();
    let view = dashboard_view(&events, now(), &tz);
    let nodes = view["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0]["name"], json!("opencode"));
    assert_eq!(nodes[0]["requests"], json!(60));
    assert_eq!(nodes[0]["successRate"], json!(100));
    assert_eq!(nodes[0]["avgLatencyMs"], json!(1000));
    assert_eq!(nodes[0]["avgTtftMs"], Value::Null);
    assert_eq!(nodes[0]["avgSpeed"], json!(50));
    assert_eq!(nodes[0]["hasPerfData"], json!(true));
    // 100*0.6 + 100*0.2 + 80*0.2 = 96.
    assert_eq!(nodes[0]["score"], json!(96));
    let models = view["models"].as_array().unwrap();
    assert_eq!(models[0]["model"], json!("big-pickle"));
}

#[test]
fn details_paging_and_id_roundtrip() {
    let tz = Tz::fixed(0);
    let events = seeded();
    let page = request_details_view(&events, Some("2"), Some("1"), "", now(), &tz);
    assert_eq!(page["total"], json!(6));
    assert_eq!(page["limit"], json!(2));
    assert_eq!(page["offset"], json!(1));
    let rows = page["details"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    // Newest first: the error row, then the kilo success.
    assert_eq!(rows[0]["status"], json!("success"));
    assert_eq!(rows[0]["provider"], json!("kilocode"));
    assert_eq!(rows[0]["connectionId"], json!("kilocode"));
    assert_eq!(rows[0]["account"], json!("Kilo Code"));
    assert_eq!(rows[0]["protocol"], json!("OpenAI-Chat"));
    assert_eq!(rows[0]["cost"], json!(0));
    let id = rows[0]["id"].as_str().unwrap().to_string();
    let (status, detail) = request_detail_view(&events, &id);
    assert_eq!(status, 200);
    assert_eq!(detail["detail"]["id"], json!(id));
    assert_eq!(detail["detail"]["status"], json!("success"));
    assert_eq!(
        detail["detail"]["request"],
        json!({"messages": [], "headers": {}})
    );
    assert_eq!(detail["detail"]["caps"]["contextWindow"], Value::Null);
    assert_eq!(detail["detail"]["response"], json!({"content": ""}));
    assert_eq!(
        detail["detail"]["cacheSource"],
        json!("Upstream (Provider)")
    );
    // Period window and limit clamping.
    let today = request_details_view(&events, Some("500"), None, "today", now(), &tz);
    assert_eq!(today["total"], json!(4));
    assert_eq!(today["limit"], json!(50));
    let (status, body) = request_detail_view(&events, "123-nope");
    assert_eq!(status, 404);
    assert_eq!(body["error"]["message"], json!("request detail not found"));
    assert_eq!(body["error"]["code"], json!("model_not_found"));
}

#[test]
fn detail_error_shape() {
    let mut failed = event(9, now(), "zen", "big-pickle", "error");
    failed.status_code = Some(429);
    let (status, body) = request_detail_view(&[failed], &format!("{}-big-pickle", now()));
    assert_eq!(status, 200);
    assert_eq!(body["detail"]["status"], json!("error"));
    assert_eq!(body["detail"]["response"]["status"], json!(429));
    assert_eq!(body["detail"]["response"]["error"], json!("request failed"));
}

#[test]
fn empty_store_shapes() {
    let tz = Tz::fixed(0);
    let stats = stats_view(&[], &[], "today", None, now(), &tz);
    assert_eq!(stats["totalRequests"], json!(0));
    assert_eq!(stats["successRate"], Value::Null);
    assert_eq!(stats["byProvider"], json!({}));
    assert_eq!(stats["recentRequests"], json!([]));
    let dashboard = dashboard_view(&[], now(), &tz);
    assert_eq!(dashboard["daily"], json!([]));
    assert_eq!(dashboard["lifetime"]["topModel"], Value::Null);
    assert_eq!(dashboard["lifetime"]["successRate"], Value::Null);
    assert_eq!(dashboard["lifetime"]["peakDate"], json!(""));
    let details = request_details_view(&[], None, None, "", now(), &tz);
    assert_eq!(
        details,
        json!({"details": [], "total": 0, "limit": 50, "offset": 0, "pending": 0})
    );
    let stream = stream_payload(&[], &[], now());
    assert_eq!(stream["activeRequests"], json!([]));
    assert_eq!(stream["recentRequests"], json!([]));
    assert_eq!(stream["errorProvider"], json!(""));
}

#[test]
fn stream_payload_active_recent_pending() {
    let flight = InFlight {
        id: 1,
        timestamp: now(),
        client: "curl".to_string(),
        model: "big-pickle".to_string(),
        requested_model: "combo/fast".to_string(),
        upstream: "zen".to_string(),
        ..InFlight::default()
    };
    let mut recent_error = event(7, now() - 1000, "kilo", "kilo-auto/free", "error");
    recent_error.input_tokens = 10;
    recent_error.output_tokens = 0;
    let payload = stream_payload(&[recent_error], &[flight], now());
    let active = payload["activeRequests"].as_array().unwrap();
    assert_eq!(active[0]["account"], json!("OpenCode Free"));
    assert_eq!(active[0]["requestedModel"], json!("combo/fast"));
    assert_eq!(active[0]["count"], json!(1));
    assert_eq!(
        payload["pending"]["byAccount"]["opencode"]["big-pickle (opencode)"],
        json!(1)
    );
    assert_eq!(payload["errorProvider"], json!("kilocode"));
    let recent = payload["recentRequests"].as_array().unwrap();
    assert_eq!(recent[0]["status"], json!("error"));
    assert_eq!(recent[0]["latencyMs"], json!(1000));
    assert!(
        recent[0]["requestId"]
            .as_str()
            .unwrap()
            .ends_with("-kilo-auto/free")
    );
}

#[test]
fn connection_usage_and_empty_analytics() {
    let tz = Tz::fixed(0);
    let (status, zen) = connection_usage_view("opencode");
    assert_eq!(status, 200);
    assert_eq!(zen["provider"], json!("zen"));
    assert_eq!(zen["quotaWindow"]["windowSeconds"], json!(86_400));
    assert_eq!(zen["quotaWindow"]["scope"], json!("per-ip-utc-day"));
    assert_eq!(
        zen["quotas"]["per_ip_cooldown"]["name"],
        json!("Per-IP cooldown (UTC-day)")
    );
    let (status, kilo) = connection_usage_view("kilocode");
    assert_eq!(status, 200);
    assert_eq!(kilo["provider"], json!("kilo"));
    assert_eq!(kilo["quotaWindow"]["windowSeconds"], json!(3_600));
    assert_eq!(kilo["quotaWindow"]["scope"], json!("per-ip-hour"));
    assert_eq!(connection_usage_view("").0, 400);
    // Unknown/non-quota provider: 200 empty named, no 404 spam.
    let (status, view) = connection_usage_view("b0b0-gemini");
    assert_eq!(status, 200);
    assert_eq!(view["quotas"], json!({}));
    assert!(
        view["message"]
            .as_str()
            .unwrap()
            .contains("no quota tracker")
    );

    let keys = usage_api_keys_view(&[], &[], "7d", now(), &tz);
    assert_eq!(keys["period"], json!("7d"));
    assert_eq!(keys["keys"], json!([]));
    assert_eq!(
        usage_api_keys_view(&[], &[], "all", now(), &tz)["period"],
        json!("all")
    );
    assert_eq!(
        usage_api_keys_view(&[], &[], "", now(), &tz)["period"],
        json!("")
    );

    let cache = cache_stats_view(Some("30d"), None, None, now(), &tz);
    assert_eq!(cache["promptCache"]["period"], json!("30d"));
    assert_eq!(cache["semanticCache"]["hitRate"], json!("0.0"));
    assert_eq!(cache["trend"], json!([]));
    assert_eq!(cache["config"]["semanticCacheEnabled"], json!(false));
    let cache_default = cache_stats_view(None, None, Some("9999"), now(), &tz);
    assert_eq!(cache_default["promptCache"]["period"], json!("720h"));

    let entries = cache_entries_view(Some("0"), Some("-1"));
    assert_eq!(entries["entries"], json!([]));
    assert_eq!(entries["pagination"]["page"], json!(1));
    assert_eq!(entries["pagination"]["limit"], json!(20));
    assert_eq!(entries["pagination"]["totalPages"], json!(1));

    let compression = compression_analytics_view(&[], Some("24h"), None, now(), &tz);
    assert_eq!(compression["period"], json!("24h"));
    assert_eq!(compression["byMode"], json!({}));
    assert_eq!(compression["trend"], json!([]));
    assert_eq!(compression["realUsage"]["bySource"], json!({}));
    assert!(compression.get("bySkipReason").is_none());
    let legacy = compression_analytics_view(&[], None, Some("all"), now(), &tz);
    assert_eq!(legacy["period"], json!("all"));
}
#[test]
fn compression_analytics_aggregates_rtk_events() {
    let tz = Tz::fixed(0);
    let mut a = event(1, now() - HOUR_MS, "zen", "big-pickle", "ok");
    a.tokens_saved = 200;
    a.rtk_original_tokens = 1000;
    a.duration_ms = 100;
    a.rtk_category_counts.insert(
        "git-status".to_string(),
        crate::tokensaver::rtk::CategoryCount {
            count: 2,
            tokens_saved: 180,
            compressed_outputs: 2,
        },
    );
    let mut b = event(2, now(), "kilo", "kilo-auto/free", "error");
    b.tokens_saved = 50;
    b.rtk_original_tokens = 500;
    b.duration_ms = 300;
    b.rtk_category_counts.insert(
        "git-status".to_string(),
        crate::tokensaver::rtk::CategoryCount {
            count: 1,
            tokens_saved: 40,
            compressed_outputs: 1,
        },
    );
    let plain = event(3, now(), "zen", "big-pickle", "ok");
    let events = vec![a, b, plain];
    let view = compression_analytics_view(&events, Some("24h"), None, now(), &tz);
    // R7 gain summary: RTK category sums only (220, not
    // the 250 request total), top filter, discontinuity
    // stated.
    assert_eq!(view["rtkGain"]["totalTokensSaved"], json!(220));
    assert_eq!(view["rtkGain"]["runs"], json!(2));
    assert_eq!(view["rtkGain"]["estimator"], json!("bytes/4"));
    assert_eq!(
        view["rtkGain"]["byFilter"][0]["filter"],
        json!("git-status")
    );
    assert_eq!(view["rtkGain"]["byFilter"][0]["tokensSaved"], json!(220));
    assert!(
        view["rtkGain"]["discontinuity"]
            .as_str()
            .is_some_and(|note| note.contains("bytes/4"))
    );
    assert_eq!(view["totalRequests"], json!(2));
    assert_eq!(view["totalTokensSaved"], json!(250));
    // Go avg: round(mean(20, 10)) = 15; duration mean 200.
    assert_eq!(view["avgSavingsPct"], json!(15));
    assert_eq!(view["avgDurationMs"], json!(200));
    assert_eq!(view["byMode"]["rtk"]["count"], json!(2));
    assert_eq!(view["byMode"]["rtk"]["tokensSaved"], json!(220));
    assert_eq!(view["byProvider"]["opencode"]["tokensSaved"], json!(200));
    assert!(
        view["byProvider"]["opencode"]
            .get("avgSavingsPct")
            .is_none()
    );
    assert_eq!(view["byModel"]["big-pickle"]["avgSavingsPct"], json!(20));
    assert_eq!(view["byRtkCategory"]["git-status"]["count"], json!(3));
    assert_eq!(
        view["byRtkCategory"]["git-status"]["tokensSaved"],
        json!(220)
    );
    assert_eq!(
        view["byRtkCategory"]["git-status"]["compressedOutputs"],
        json!(3)
    );
    assert_eq!(view["trend"].as_array().unwrap().len(), 2);
    // Recent requests: newest first, even though the
    // newest saved less (50 < 200) — not a biggest list.
    assert!(view.get("topSavers").is_none());
    assert_eq!(view["recentRequests"][0]["requestId"], json!("2"));
    assert_eq!(view["recentRequests"][0]["tokensSaved"], json!(50));
    assert_eq!(view["recentRequests"][1]["requestId"], json!("1"));
    assert_eq!(view["recentRequests"][1]["compressedTokens"], json!(800));
    assert_eq!(view["recentRequests"][1]["mode"], json!("rtk"));
    assert_eq!(
        view["recentRequests"][1]["filters"][0]["filter"],
        json!("git-status")
    );
    assert_eq!(
        view["recentRequests"][1]["filters"][0]["tokensSaved"],
        json!(180)
    );
    // Unbounded: no trend (Go), totals kept.
    let all = compression_analytics_view(&events, Some("all"), None, now(), &tz);
    assert_eq!(all["trend"], json!([]));
    assert_eq!(all["totalTokensSaved"], json!(250));
    // Usage stats carries the total only when nonzero.
    let stats = stats_view(&events, &[], "24h", None, now(), &tz);
    assert_eq!(stats["totalTokensSaved"], json!(250));
    let none = stats_view(&events[2..], &[], "24h", None, now(), &tz);
    assert!(none.get("totalTokensSaved").is_none());
}

#[test]
fn compression_modes_separate_non_rtk_savers() {
    let tz = Tz::fixed(0);
    let cat = |saved: i64| crate::tokensaver::rtk::CategoryCount {
        count: 1,
        tokens_saved: saved,
        compressed_outputs: 1,
    };
    // Dedup-only and headroom-only savers must not be
    // labelled RTK anywhere: byMode, row mode, rtkGain,
    // or byRtkCategory.
    let mut dedup = event(1, now() - 2000, "zen", "big-pickle", "ok");
    dedup.tokens_saved = 90;
    dedup.rtk_original_tokens = 900;
    dedup
        .rtk_category_counts
        .insert("dedup".to_string(), cat(90));
    let mut headroom = event(2, now() - 1000, "zen", "big-pickle", "ok");
    headroom.tokens_saved = 70;
    headroom.rtk_original_tokens = 700;
    headroom
        .rtk_category_counts
        .insert("headroom".to_string(), cat(70));
    let mut mixed = event(3, now(), "zen", "big-pickle", "ok");
    mixed.tokens_saved = 100;
    mixed.rtk_original_tokens = 1000;
    mixed
        .rtk_category_counts
        .insert("git-status".to_string(), cat(60));
    mixed
        .rtk_category_counts
        .insert("compact".to_string(), cat(40));
    let view = compression_analytics_view(&[dedup, headroom, mixed], Some("24h"), None, now(), &tz);
    assert_eq!(view["byMode"]["dedup"]["tokensSaved"], json!(90));
    assert_eq!(view["byMode"]["headroom"]["tokensSaved"], json!(70));
    assert_eq!(view["byMode"]["compact"]["tokensSaved"], json!(40));
    assert_eq!(view["byMode"]["rtk"]["count"], json!(1));
    assert_eq!(view["byMode"]["rtk"]["tokensSaved"], json!(60));
    assert_eq!(view["rtkGain"]["totalTokensSaved"], json!(60));
    assert_eq!(view["rtkGain"]["runs"], json!(1));
    assert!(view["byRtkCategory"].get("dedup").is_none());
    assert!(view["byRtkCategory"].get("headroom").is_none());
    assert!(view["byRtkCategory"].get("compact").is_none());
    // Newest first: mixed, headroom, dedup.
    let modes: Vec<&str> = view["recentRequests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["mode"].as_str().unwrap())
        .collect();
    assert_eq!(modes, ["mixed", "headroom", "dedup"]);
    assert_eq!(
        view["recentRequests"][0]["filters"][0]["filter"],
        json!("git-status")
    );
    assert_eq!(
        view["recentRequests"][0]["filters"][1]["filter"],
        json!("compact")
    );
}

#[test]
fn usage_by_key_buckets_live_deleted_and_local() {
    let tz = Tz::fixed(0);
    let mut keyed = event(1, now(), "zen", "big-pickle", "ok");
    keyed.api_key_id = "key-1".to_string();
    keyed.api_key_name = "Buyer A".to_string();
    keyed.api_key_display = "sk-a•••1234".to_string();
    keyed.cost = 0.5;
    let mut deleted = event(2, now(), "zen", "big-pickle", "ok");
    deleted.api_key_id = "key-gone".to_string();
    deleted.api_key_name = "Buyer Gone".to_string();
    deleted.api_key_display = "sk-g•••9999".to_string();
    let local = event(3, now(), "zen", "big-pickle", "ok");
    let mut failed = event(4, now(), "zen", "big-pickle", "error");
    failed.api_key_id = "key-1".to_string();
    let events = vec![keyed, deleted, local, failed];
    let live = vec![(
        "key-1".to_string(),
        "Buyer A".to_string(),
        "sk-a•••1234".to_string(),
        true,
    )];
    let view = usage_api_keys_view(&events, &live, "all", now(), &tz);
    let keys = view["keys"].as_array().expect("keys");
    assert_eq!(keys.len(), 3, "{view}");
    let by_id = |id: &str| keys.iter().find(|k| k["id"] == id).expect("bucket");
    assert_eq!(by_id("key-1")["requests"], json!(2));
    assert_eq!(by_id("key-1")["errors"], json!(1));
    assert_eq!(by_id("key-1")["active"], json!(true));
    assert_eq!(by_id("key-1")["name"], json!("Buyer A"));
    // Deleted key: history retained, snapshot label, inactive.
    assert_eq!(by_id("key-gone")["name"], json!("Buyer Gone"));
    assert_eq!(by_id("key-gone")["active"], json!(false));
    assert_eq!(by_id("key-gone")["keyDisplay"], json!("sk-g•••9999"));
    assert_eq!(by_id("")["name"], json!("No client key"));
    assert_eq!(view["totals"]["requests"], json!(4));
    // Stats byApiKey: keyed bucket keyed by id, local intact.
    let stats = stats_view(&events, &[], "24h", None, now(), &tz);
    let by_key = &stats["byApiKey"];
    assert_eq!(
        by_key["key-1|big-pickle|opencode"]["keyName"],
        json!("Buyer A"),
        "{by_key}"
    );
    assert_eq!(
        by_key["local-no-key|big-pickle|opencode"]["apiKeyMasked"],
        json!("local-no-key")
    );
}

#[test]
fn detail_caps_headers_and_upstream_error_fields() {
    use std::collections::BTreeMap;
    let tz = Tz::fixed(0);
    let mut failed = event(11, now(), "antigravity", "gemini-3-flash", "error");
    failed.status_code = Some(429);
    failed.context_window = Some(1_048_576);
    failed.max_output_tokens = Some(65_536);
    failed.effort = "high".to_string();
    failed.thinking = "on".to_string();
    failed.upstream_error = "quota exceeded".to_string();
    failed.connection_id = "antigravity-abc123".to_string();
    // Even an unredacted legacy row must not serve credentials.
    failed.request_headers = BTreeMap::from([
        ("authorization".to_string(), "Bearer nope".to_string()),
        ("content-type".to_string(), "application/json".to_string()),
    ]);
    failed.response_headers = BTreeMap::from([("x-request-id".to_string(), "req-1".to_string())]);
    let page = request_details_view(std::slice::from_ref(&failed), None, None, "", now(), &tz);
    let row = &page["details"][0];
    assert_eq!(row["provider"], json!("antigravity"));
    assert_eq!(row["caps"]["contextWindow"], json!(1_048_576));
    assert_eq!(row["caps"]["maxOutputTokens"], json!(65_536));
    assert_eq!(row["caps"]["effort"], json!("high"));
    assert_eq!(row["statusCode"], json!(429));
    assert_eq!(row["upstreamError"], json!("quota exceeded"));
    // Detailed log names the selected account (was
    // anonymous "Default" for OAuth lanes).
    assert_eq!(row["connectionId"], json!("antigravity-abc123"));
    assert_eq!(row["account"], json!("antigravity-abc123"));
    let (status, body) = request_detail_view(&[failed], &format!("{}-gemini-3-flash", now()));
    assert_eq!(status, 200);
    let detail = &body["detail"];
    assert_eq!(detail["caps"]["thinking"], json!("on"));
    assert_eq!(
        detail["request"]["headers"]["authorization"],
        json!("[REDACTED]")
    );
    assert_eq!(
        detail["request"]["headers"]["content-type"],
        json!("application/json")
    );
    assert_eq!(detail["responseHeaders"]["x-request-id"], json!("req-1"));
    assert_eq!(detail["response"]["error"], json!("quota exceeded"));
    assert_eq!(detail["connectionId"], json!("antigravity-abc123"));
    assert_eq!(detail["account"], json!("antigravity-abc123"));
    assert!(!body.to_string().contains("Bearer nope"));
}

#[test]
fn observability_status_view_shape() {
    let mut report = crate::activity::DbReport {
        size_bytes: 4096,
        wal_bytes: 1024,
        detail_rows: 7,
        history_rows: 9,
        used_bytes: 3000,
        oldest_ms: Some(now() - DAY_MS),
        last_retention_ms: now(),
        last_pruned: 2,
        ..Default::default()
    };
    report.retention.max_storage_mb = 64;
    let view = super::observability_status_view(&report);
    assert_eq!(view["databaseSizeBytes"], json!(4096));
    assert_eq!(view["walSizeBytes"], json!(1024));
    assert_eq!(view["requestDetailsCount"], json!(7));
    assert_eq!(view["usageHistoryCount"], json!(9));
    assert_eq!(view["maxStorageMb"], json!(64));
    assert_eq!(view["retentionDays"], json!(30));
    assert_eq!(view["maxRequestRecords"], json!(1000));
    assert_eq!(view["observabilityMode"], json!("full"));
    assert_eq!(view["lastPruned"], json!(2));
    assert!(view["usageHistoryOldestTimestamp"].is_string());
    assert!(view["lastRetentionAt"].is_string());
}

#[test]
fn detail_payloads_ttft_tps_columns() {
    let tz = Tz::fixed(0);
    let mut row = event(7, now(), "zen", "big-pickle", "ok");
    row.correlation_id = "req-xyz".to_string();
    row.ttft_ms = Some(250);
    row.stream_chunks = Some(4);
    row.client = "omp".to_string();
    row.api_key_name = "main".to_string();
    row.request_payload =
        r#"{"model":"big-pickle","api_key":"sk-live-1234567890","messages":[{"role":"user","content":"hi"}]}"#
            .to_string();
    row.response_payload =
        "data: {\"choices\":[{\"delta\":{\"content\":\"hel\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\ndata: [DONE]\n"
            .to_string();
    let page = request_details_view(std::slice::from_ref(&row), None, None, "", now(), &tz);
    let item = &page["details"][0];
    assert_eq!(item["correlationId"], json!("req-xyz"));
    assert_eq!(item["ttftMs"], json!(250));
    assert_eq!(item["latency"]["ttft"], json!(250));
    assert_eq!(item["tps"], json!(50.0));
    assert_eq!(item["streamChunks"], json!(4));
    assert_eq!(item["cacheSource"], json!("Upstream (Provider)"));
    assert_eq!(item["client"], json!("omp"));
    assert_eq!(item["apiKeyName"], json!("main"));
    let (status, detail) = request_detail_view(&[row], &format!("{}-big-pickle", now()));
    assert_eq!(status, 200);
    let detail = &detail["detail"];
    assert_eq!(detail["correlationId"], json!("req-xyz"));
    assert_eq!(detail["ttftMs"], json!(250));
    assert_eq!(detail["tps"], json!(50.0));
    assert_eq!(detail["streamChunks"], json!(4));
    assert_eq!(
        detail["pipelinePayloads"]["clientRequest"]["messages"][0]["content"],
        json!("hi")
    );
    // Re-redacted on exposure even for an unredacted row.
    assert_eq!(
        detail["pipelinePayloads"]["clientRequest"]["api_key"],
        json!("[REDACTED]")
    );
    assert!(
        detail["pipelinePayloads"]["clientResponse"]
            .as_str()
            .unwrap()
            .contains("[DONE]")
    );
    assert_eq!(detail["request"]["messages"][0]["content"], json!("hi"));
    assert_eq!(detail["response"]["content"], json!("hello"));
}

#[test]
fn request_logs_pending_rows_merge_filter_and_detail() {
    let tz = Tz::fixed(0);
    let flight = InFlight {
        id: 9,
        timestamp: now() - 5_000,
        client: "omp".to_string(),
        model: "big-pickle".to_string(),
        requested_model: "combo/fast".to_string(),
        upstream: "zen".to_string(),
        kind: "chat".to_string(),
        context_window: Some(1_048_576),
        max_output_tokens: Some(65_536),
        effort: "high".to_string(),
        thinking: "on".to_string(),
        correlation_id: "corr-pending".to_string(),
        request_headers: [("user-agent".to_string(), "omp".to_string())]
            .into_iter()
            .collect(),
        client_raw_request_payload:
            r#"{"system":"raw in","messages":[{"role":"user","content":"hi"}]}"#.to_string(),
        request_payload:
            r#"{"messages":[{"role":"system","content":"raw in"},{"role":"user","content":"hi"}]}"#
                .to_string(),
        ..InFlight::default()
    };
    let query = |status: &'static str| DetailsQuery {
        limit: None,
        offset: None,
        period: "all",
        q: "",
        status,
    };
    let view = request_details_with_pending(
        &seeded(),
        std::slice::from_ref(&flight),
        &query(""),
        now(),
        &tz,
    );
    assert_eq!(view["pending"], json!(1));
    assert_eq!(view["total"], json!(7));
    let first = &view["details"][0];
    assert_eq!(first["status"], json!("pending"));
    assert_eq!(first["pending"], json!(true));
    assert_eq!(first["elapsedMs"], json!(5_000));
    assert_eq!(first["client"], json!("omp"));
    // Status filters: pending isolates, ok/error exclude.
    let only = request_details_with_pending(
        &seeded(),
        std::slice::from_ref(&flight),
        &query("pending"),
        now(),
        &tz,
    );
    assert_eq!(only["total"], json!(1));
    let ok = request_details_with_pending(
        &seeded(),
        std::slice::from_ref(&flight),
        &query("ok"),
        now(),
        &tz,
    );
    assert!(
        ok["details"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] != "pending")
    );
    // By-id pending detail answers live, not 404.
    let detail = pending_detail_view(&[flight], "pending-9-big-pickle", now()).unwrap();
    assert_eq!(detail["detail"]["status"], json!("pending"));
    assert_eq!(detail["detail"]["elapsedMs"], json!(5_000));
    // Pending rows carry the ingress caps snapshot, not
    // "caps not recorded" (device 2027-01-01).
    assert_eq!(first["caps"]["contextWindow"], json!(1_048_576));
    assert_eq!(first["caps"]["maxOutputTokens"], json!(65_536));
    assert_eq!(detail["detail"]["caps"]["effort"], json!("high"));
    assert_eq!(detail["detail"]["caps"]["thinking"], json!("on"));
    // Pending detail shows JSON in + caller headers live;
    // later stages stay null until complete/failed.
    assert_eq!(first["correlationId"], json!("corr-pending"));
    assert_eq!(
        detail["detail"]["pipelinePayloads"]["clientRawRequest"]["system"],
        json!("raw in")
    );
    assert_eq!(
        detail["detail"]["pipelinePayloads"]["openaiRequest"]["messages"][0]["role"],
        json!("system")
    );
    assert_eq!(
        detail["detail"]["pipelinePayloads"]["providerRequest"],
        Value::Null
    );
    assert_eq!(
        detail["detail"]["requestHeaders"]["user-agent"],
        json!("omp")
    );
    assert_eq!(
        detail["detail"]["request"]["headers"]["user-agent"],
        json!("omp")
    );
}

#[test]
fn request_logs_provider_attempt_fields() {
    let mut leg = event(11, now(), "zen", "big-pickle", "error");
    leg.leg = true;
    leg.attempt_index = 1;
    leg.started_at_ms = now() - 2_000;
    leg.connection_id = "opencode".to_string();
    leg.upstream_error = "HTTP 429".to_string();
    leg.provider_response_payload = r#"{"error":"rate limited"}"#.to_string();
    let (status, view) = request_detail_view(&[leg], &format!("{}-big-pickle", now()));
    assert_eq!(status, 200);
    let detail = &view["detail"];
    assert_eq!(detail["attemptIndex"], json!(1));
    assert_eq!(detail["leg"], json!(true));
    assert_eq!(
        detail["pipelinePayloads"]["providerResponse"],
        json!({"error": "rate limited"})
    );
    // Not captured stays null, never the client payload.
    assert_eq!(detail["pipelinePayloads"]["providerRequest"], Value::Null);
    assert_eq!(detail["pipelinePayloads"]["clientRequest"], Value::Null);
}

#[test]
fn request_logs_warp_marker_and_full_in_out() {
    let tz = Tz::fixed(0);
    let mut row = event(21, now(), "zen", "big-pickle", "ok");
    row.warp_routed = true;
    row.request_payload = r#"{"messages":[{"role":"user","content":"client in"}]}"#.to_string();
    row.response_payload = r#"{"choices":[{"message":{"content":"client out"}}]}"#.to_string();
    row.provider_request_payload =
        r#"{"model":"big-pickle","messages":[{"role":"user","content":"provider in"}]}"#
            .to_string();
    row.provider_response_payload =
        r#"{"choices":[{"message":{"content":"provider out"}}]}"#.to_string();
    row.provider_request_headers
        .insert("authorization".to_string(), "[REDACTED]".to_string());
    let mut direct = event(22, now() - 1000, "kilo", "kilo-auto/free", "ok");
    direct.warp_routed = false;
    // List row carries the marker; q=warp matches only routed rows.
    let query = DetailsQuery {
        limit: None,
        offset: None,
        period: "all",
        q: "warp",
        status: "",
    };
    let page = request_details_with_pending(&[row.clone(), direct], &[], &query, now(), &tz);
    assert_eq!(page["total"], json!(1));
    assert_eq!(page["details"][0]["warpRouted"], json!(true));
    // Detail: marker + all four pipeline payloads (full in/out).
    let (status, view) = request_detail_view(&[row], &format!("{}-big-pickle", now()));
    assert_eq!(status, 200);
    let detail = &view["detail"];
    assert_eq!(detail["warpRouted"], json!(true));
    assert_eq!(
        detail["pipelinePayloads"]["clientRequest"]["messages"][0]["content"],
        json!("client in")
    );
    assert_eq!(
        detail["pipelinePayloads"]["providerRequest"]["messages"][0]["content"],
        json!("provider in")
    );
    assert_eq!(
        detail["pipelinePayloads"]["providerResponse"]["choices"][0]["message"]["content"],
        json!("provider out")
    );
    assert_eq!(
        detail["pipelinePayloads"]["clientResponse"]["choices"][0]["message"]["content"],
        json!("client out")
    );
    assert_eq!(
        detail["providerRequestHeaders"]["authorization"],
        json!("[REDACTED]")
    );
}

#[test]
fn request_logs_failed_row_complete_stage_separation() {
    // Every stage distinct: raw Anthropic JSON in,
    // translated OpenAI, provider JSON sent, raw provider
    // error, normalized error, exact client error sent.
    let mut row = event(31, now(), "antigravity", "agy/gemini-helium-high", "error");
    row.kind = "anthropic".to_string();
    row.status_code = Some(429);
    row.upstream_error = "usage limit reached".to_string();
    row.client_raw_request_payload =
        r#"{"system":"raw","messages":[{"role":"user","content":"hi"}]}"#.to_string();
    row.request_payload =
        r#"{"messages":[{"role":"system","content":"raw"},{"role":"user","content":"hi"}]}"#
            .to_string();
    row.provider_request_payload = r#"{"request":{"contents":[]}}"#.to_string();
    row.provider_response_payload = r#"{"error":{"code":429,"message":"quota"}}"#.to_string();
    row.response_payload = "usage limit reached".to_string();
    row.client_response_payload =
        r#"{"type":"error","error":{"type":"rate_limit_error","message":"usage limit reached"}}"#
            .to_string();
    row.request_headers
        .insert("x-api-key".to_string(), "sk-secret".to_string());
    let (status, view) = request_detail_view(&[row], &format!("{}-agy/gemini-helium-high", now()));
    assert_eq!(status, 200);
    let detail = &view["detail"];
    let stages = &detail["pipelinePayloads"];
    assert_eq!(stages["clientRawRequest"]["system"], json!("raw"));
    assert_eq!(
        stages["openaiRequest"]["messages"][0]["role"],
        json!("system")
    );
    assert!(stages["providerRequest"].get("request").is_some());
    assert_eq!(stages["providerResponse"]["error"]["code"], json!(429));
    assert_eq!(stages["openaiResponse"], json!("usage limit reached"));
    assert_eq!(
        stages["clientResponse"]["error"]["type"],
        json!("rate_limit_error")
    );
    assert_eq!(stages["error"]["status"], json!(429));
    assert_eq!(detail["requestHeaders"]["x-api-key"], json!("[REDACTED]"));
}

#[test]
fn details_heals_stored_false_failover_bare_vs_prefixed() {
    // Stored before the record-side fix: bare requested,
    // published prefixed served, failover_from = requested.
    let tz = Tz::fixed(0);
    let mut false_row = event(20, now() - 60_000, "kilo", "kc/kilo-auto/free", "ok");
    false_row.requested_model = "kilo-auto/free".to_string();
    false_row.failover_from = "kilo-auto/free".to_string();
    let mut genuine = event(21, now() - 50_000, "zen", "oc/kilo-auto/free", "ok");
    genuine.requested_model = "kc/kilo-auto/free".to_string();
    genuine.failover_from = "kc/kilo-auto/free".to_string();
    let events = vec![false_row, genuine];
    let query = |status: &'static str| DetailsQuery {
        limit: None,
        offset: None,
        period: "all",
        q: "",
        status,
    };
    let all = request_details_with_pending(&events, &[], &query("all"), now(), &tz);
    let rows = all["details"].as_array().expect("rows");
    let healed = rows
        .iter()
        .find(|r| r["model"] == json!("kc/kilo-auto/free"))
        .expect("healed row");
    assert_eq!(healed["failoverFrom"], json!(""), "{all}");
    let failover = request_details_with_pending(&events, &[], &query("failover"), now(), &tz);
    assert_eq!(failover["total"], json!(1), "{failover}");
    let warn = request_details_with_pending(&events, &[], &query("warn"), now(), &tz);
    assert_eq!(warn["total"], json!(1), "{warn}");
}

#[test]
fn details_warn_and_error_warn_status_filters() {
    let tz = Tz::fixed(0);
    let mut degraded = event(10, now() - 60_000, "zen", "m", "ok");
    degraded.failover_from = "kiro".to_string();
    let clean = event(11, now() - 50_000, "zen", "m", "ok");
    let failed = event(12, now() - 40_000, "zen", "m", "error");
    let events = vec![degraded, clean, failed];
    let query = |status: &'static str| DetailsQuery {
        limit: None,
        offset: None,
        period: "all",
        q: "",
        status,
    };
    let warn = request_details_with_pending(&events, &[], &query("warn"), now(), &tz);
    assert_eq!(warn["total"], json!(1), "{warn}");
    let both = request_details_with_pending(&events, &[], &query("error-warn"), now(), &tz);
    assert_eq!(both["total"], json!(2), "{both}");
}
