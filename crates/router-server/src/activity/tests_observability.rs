//! Observability & storage-retention tests: persisted
//! settings enforcement (mode/days/rows/MB), header
//! redaction, caps/detail-field persistence, storage report.

use std::collections::BTreeMap;

use super::observability::RetentionSettings;
use super::tests::temp_dir;
use super::*;

fn real_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

fn write_config(dir: &std::path::Path, value: &serde_json::Value) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("config.json"), value.to_string()).unwrap();
}

fn input(status: &str) -> Input {
    Input {
        kind: "chat".to_string(),
        model: "gemini-3-flash".to_string(),
        requested_model: "gemini-3-flash".to_string(),
        upstream: "antigravity".to_string(),
        input_tokens: 10,
        output_tokens: 5,
        status: status.to_string(),
        ..Input::default()
    }
}

#[test]
fn retention_settings_defaults_and_clamps() {
    let empty = serde_json::Map::new();
    let settings = RetentionSettings::from_raw(&empty);
    assert_eq!(settings.mode, "full");
    assert_eq!(settings.retention_days, 30);
    assert_eq!(settings.max_rows, 1000);
    assert_eq!(settings.max_storage_mb, 0);
    let raw = serde_json::json!({
        "observabilityMode": "bogus",
        "retentionDays": -5,
        "maxRequestRecords": 999_999_999,
        "maxStorageMb": 64,
        "usageHistoryRetentionDays": 90,
    });
    let settings = RetentionSettings::from_raw(raw.as_object().unwrap());
    assert_eq!(settings.mode, "full", "typo never stops recording");
    assert_eq!(settings.retention_days, 30, "negative heals to default");
    assert_eq!(settings.max_rows, 1000);
    assert_eq!(settings.max_storage_mb, 64);
    assert_eq!(settings.usage_history_retention_days, 90);
    // Legacy persisted default 5000 heals to the 1000 maximum.
    let raw = serde_json::json!({ "maxRequestRecords": 5000 });
    assert_eq!(
        RetentionSettings::from_raw(raw.as_object().unwrap()).max_rows,
        1000
    );
    let raw = serde_json::json!({ "maxRequestRecords": 2500 });
    assert_eq!(
        RetentionSettings::from_raw(raw.as_object().unwrap()).max_rows,
        1000
    );
    // `0` was documented as unlimited; it heals to the
    // 1000 hard maximum, as do negative/non-integer.
    for value in [
        serde_json::json!(0),
        serde_json::json!(-1),
        serde_json::json!(1.5),
        serde_json::json!("500"),
    ] {
        let raw = serde_json::json!({ "maxRequestRecords": value });
        assert_eq!(
            RetentionSettings::from_raw(raw.as_object().unwrap()).max_rows,
            1000,
            "{value}"
        );
    }
    // A real smaller cap is kept.
    let raw = serde_json::json!({ "maxRequestRecords": 250 });
    assert_eq!(
        RetentionSettings::from_raw(raw.as_object().unwrap()).max_rows,
        250
    );
    let json = settings.to_json();
    assert_eq!(json["maxStorageMb"], serde_json::json!(64));
    assert_eq!(json["enableObservability"], serde_json::json!(true));
}

#[test]
fn observability_mode_gates_recording() {
    // (mode, ledger ok, ledger err, detail ok, detail err):
    // Request Logs show every request — the retired
    // `errors_only` value heals to `full`, successes
    // included, in ledger, analytics and detail rows.
    for (mode, ok_kept, err_kept, ok_detail, err_detail) in [
        ("off", 0, 0, 0, 0),
        ("errors_only", 1, 1, 1, 1),
        ("full", 1, 1, 1, 1),
    ] {
        let dir = temp_dir(&format!("obs-mode-{mode}"));
        write_config(&dir, &serde_json::json!({ "observabilityMode": mode }));
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        let now = real_now_ms();
        store.record(input("ok"), now);
        store.record(input("error"), now + 1);
        let events = store.get_all_events();
        assert_eq!(
            events.iter().filter(|e| e.status == "ok").count(),
            ok_kept,
            "{mode} ledger ok"
        );
        assert_eq!(
            events.iter().filter(|e| e.status == "error").count(),
            err_kept,
            "{mode} ledger err"
        );
        let details = store.get_detail_events();
        assert_eq!(
            details.iter().filter(|e| e.status == "ok").count(),
            ok_detail,
            "{mode} detail ok"
        );
        assert_eq!(
            details.iter().filter(|e| e.status == "error").count(),
            err_detail,
            "{mode} detail err"
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn errors_warnings_mode_keeps_degraded_and_errors_drops_clean() {
    let dir = temp_dir("obs-errors-warnings");
    write_config(
        &dir,
        &serde_json::json!({ "observabilityMode": "errors_warnings" }),
    );
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    assert_eq!(store.retention_settings().mode, "errors_warnings");
    let now = real_now_ms();
    // Clean success: ledger kept (billing/quota), detail
    // dropped; id still returned so a post-record client
    // failure can amend/resurrect the row as an error.
    let clean_id = store.record(input("ok"), now).expect("ledger id");
    // Warn: ok but degraded via failover / upstream error.
    let mut degraded = input("ok");
    degraded.failover_from = "kiro".to_string();
    assert!(store.record(degraded, now + 1).is_some());
    let mut upstream = input("ok");
    upstream.upstream_error = "rate limited, retried".to_string();
    assert!(store.record(upstream, now + 2).is_some());
    // Error kept.
    assert!(store.record(input("error"), now + 3).is_some());
    assert_eq!(store.get_all_events().len(), 4, "ledger always kept");
    let details = store.get_detail_events();
    assert_eq!(details.len(), 3, "clean success detail dropped");
    assert_eq!(details.iter().filter(|e| e.status == "ok").count(), 2);
    assert_eq!(details.iter().filter(|e| e.status == "error").count(), 1);
    // Post-record 502 on the clean row: error detail resurrects.
    store.update_client_outcome(clean_id, 502, "render failed");
    let details = store.get_detail_events();
    assert_eq!(details.len(), 4);
    assert_eq!(details.iter().filter(|e| e.status == "error").count(), 2);
    // Pending rows still register (outcome unknown at ingress).
    let flight = InFlight {
        timestamp: now + 4,
        model: "m".to_string(),
        ..InFlight::default()
    };
    assert_ne!(store.start_request(flight), 0);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn errors_warnings_resurrect_retains_all_payload_stages() {
    let dir = temp_dir("obs-resurrect-payloads");
    write_config(
        &dir,
        &serde_json::json!({ "observabilityMode": "errors_warnings" }),
    );
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let now = real_now_ms();
    let mut clean = input("ok");
    clean.request_payload = "req-stage".to_string();
    clean.response_payload = "resp-stage".to_string();
    clean.client_raw_request_payload = "client-raw-stage".to_string();
    clean.provider_request_payload = "provider-req-stage".to_string();
    clean.provider_response_payload = "provider-resp-stage".to_string();
    let id = store.record(clean, now).expect("ledger id");
    assert!(store.get_detail_events().is_empty(), "clean detail dropped");
    // Stamp order in forward/mod: client body first, then
    // the >=400 outcome amendment.
    store.update_client_response(id, "client-resp-stage");
    store.update_client_outcome(id, 502, "render failed");
    let detail = store
        .get_detail_event(now, "gemini-3-flash")
        .expect("resurrected detail");
    assert_eq!(detail.status, "error");
    assert_eq!(detail.request_payload, "req-stage");
    assert_eq!(detail.response_payload, "resp-stage");
    assert_eq!(detail.client_raw_request_payload, "client-raw-stage");
    assert_eq!(detail.client_response_payload, "client-resp-stage");
    assert_eq!(detail.provider_request_payload, "provider-req-stage");
    assert_eq!(detail.provider_response_payload, "provider-resp-stage");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn update_client_outcome_never_resurrects_cleaned_or_full_rows() {
    // Full mode: detail existed, operator cleaned it; a
    // late outcome stamp must not undo the clean.
    let dir = temp_dir("obs-no-resurrect-full");
    write_config(&dir, &serde_json::json!({ "observabilityMode": "full" }));
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let now = real_now_ms();
    let id = store.record(input("ok"), now).expect("id");
    assert_eq!(store.get_detail_events().len(), 1);
    store.clear_details().expect("clean");
    store.update_client_outcome(id, 502, "late failure");
    assert!(
        store.get_detail_events().is_empty(),
        "cleaned row stays gone"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
    // errors_warnings capture-dropped row, cleaned before
    // the outcome stamp: same, never resurrect.
    let dir = temp_dir("obs-no-resurrect-dropped");
    write_config(
        &dir,
        &serde_json::json!({ "observabilityMode": "errors_warnings" }),
    );
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let id = store.record(input("ok"), now).expect("id");
    store.clear_details().expect("clean");
    store.update_client_outcome(id, 502, "late failure");
    assert!(
        store.get_detail_events().is_empty(),
        "clean invalidates resurrect"
    );
    // Manual prune likewise invalidates a pending resurrect.
    let id = store.record(input("ok"), now + 1).expect("id");
    store.prune_details(now + 2, false).expect("prune");
    store.update_client_outcome(id, 502, "late failure");
    assert!(
        store.get_detail_events().is_empty(),
        "prune invalidates resurrect"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn errors_warnings_capture_uses_healed_failover_like_warn_filter() {
    let dir = temp_dir("obs-healed-failover");
    write_config(
        &dir,
        &serde_json::json!({ "observabilityMode": "errors_warnings" }),
    );
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let now = real_now_ms();
    // Bare-vs-published false positive: warn filter heals
    // it to direct, so capture must drop it as clean.
    let mut direct = input("ok");
    direct.requested_model = "agy/gemini-3-flash".to_string();
    direct.failover_from = "agy/gemini-3-flash".to_string();
    store.record(direct, now);
    assert!(
        store.get_detail_events().is_empty(),
        "healed failover is clean, detail dropped"
    );
    // Genuine account/lane marker stays a warn row.
    let mut degraded = input("ok");
    degraded.failover_from = "kiro".to_string();
    store.record(degraded, now + 1);
    assert_eq!(store.get_detail_events().len(), 1);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn update_client_outcome_db_error_is_not_missing_detail() {
    let dir = temp_dir("obs-resurrect-db-error");
    write_config(
        &dir,
        &serde_json::json!({ "observabilityMode": "errors_warnings" }),
    );
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let now = real_now_ms();
    let mut clean = input("ok");
    clean.request_payload = "req-stage".to_string();
    let id = store.record(clean, now).expect("id");
    // Break the detail table: presence is unknown, not
    // missing — the pending resurrect must not be
    // consumed/discarded as if the row were absent.
    store
        .db
        .as_ref()
        .expect("db")
        .execute("DROP TABLE requestDetails", [])
        .expect("drop");
    store.update_client_outcome(id, 502, "render failed");
    store
        .db
        .as_ref()
        .expect("db")
        .execute(
            "CREATE TABLE requestDetails (id TEXT PRIMARY KEY, timestamp TEXT,              provider TEXT, model TEXT, connectionId TEXT, status TEXT, data TEXT,              requestPayload TEXT, responsePayload TEXT, clientRawRequestPayload TEXT,              clientResponsePayload TEXT, providerRequestPayload TEXT,              providerResponsePayload TEXT)",
            [],
        )
        .expect("recreate");
    store.update_client_outcome(id, 502, "render failed");
    let detail = store
        .get_detail_event(now, "gemini-3-flash")
        .expect("resurrect survives transient DB error");
    assert_eq!(detail.request_payload, "req-stage");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn retention_days_and_max_rows_prune_details_only() {
    let dir = temp_dir("obs-retention");
    write_config(
        &dir,
        &serde_json::json!({ "retentionDays": 7, "maxRequestRecords": 3 }),
    );
    let now = real_now_ms();
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        // One 10d-old row (age-pruned) + five recent
        // (row-capped to 3): the count cap is enforced on
        // write, so the store is already at cap here.
        store.record(input("ok"), now - 10 * 86_400_000);
        for i in 0..5 {
            store.record(input("ok"), now - 1000 + i);
        }
        assert_eq!(store.db_report().detail_rows, 3);
    }
    // Reopen runs the retention pass with persisted settings.
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    let report = store.db_report();
    assert_eq!(report.detail_rows, 3, "{report:?}");
    assert_eq!(report.history_rows, 6, "ledger never auto-pruned");
    assert_eq!(store.get_all_events().len(), 6);
    assert_eq!(report.retention.retention_days, 7);
    assert_eq!(report.retention.max_rows, 3);
    assert!(report.size_bytes > 0);
    assert!(report.activity_dir_bytes >= report.size_bytes);
    assert!(report.used_bytes > 0);
    assert!(report.oldest_ms.is_some() && report.newest_ms.is_some());
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn retention_max_storage_mb_prunes_oldest_details() {
    let dir = temp_dir("obs-maxmb");
    let now = real_now_ms();
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        // ~8KB of (bounded) headers per row x 200 rows > 1MiB.
        let mut headers = BTreeMap::new();
        for i in 0..32 {
            headers.insert(format!("x-pad-{i}"), "a".repeat(256));
        }
        for i in 0..200 {
            let mut row = input("ok");
            row.request_headers = headers.clone();
            store.record(row, now - 200_000 + i * 1000);
        }
        assert_eq!(store.db_report().detail_rows, 200);
    }
    write_config(
        &dir,
        &serde_json::json!({ "retentionDays": 0, "maxRequestRecords": 0, "maxStorageMb": 1 }),
    );
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    let report = store.db_report();
    assert!(report.detail_rows < 200, "{report:?}");
    assert_eq!(report.history_rows, 200, "ledger kept under size cap");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn detail_fields_redacted_and_persisted() {
    let dir = temp_dir("obs-detail");
    let now = real_now_ms();
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        let mut row = input("error");
        row.status_code = Some(429);
        row.context_window = Some(1_048_576);
        row.max_output_tokens = Some(65_536);
        row.effort = "high".to_string();
        row.thinking = "on".to_string();
        row.upstream_error = "quota exceeded for project".to_string();
        row.request_headers = BTreeMap::from([
            (
                "Authorization".to_string(),
                "Bearer secret-value".to_string(),
            ),
            ("x-api-key".to_string(), "key-value".to_string()),
            ("Cookie".to_string(), "session=abc".to_string()),
            ("Content-Type".to_string(), "application/json".to_string()),
        ]);
        row.response_headers = BTreeMap::from([
            ("x-ratelimit-remaining".to_string(), "0".to_string()),
            ("set-cookie".to_string(), "id=abc".to_string()),
        ]);
        store.record(row, now);
    }
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    assert_eq!(store.get_all_events().len(), 1);
    // Payload stages load on the detail read only.
    let event = store
        .get_detail_event(now, "gemini-3-flash")
        .expect("detail row");
    let event = &event;
    assert_eq!(event.context_window, Some(1_048_576));
    assert_eq!(event.max_output_tokens, Some(65_536));
    assert_eq!(event.effort, "high");
    assert_eq!(event.thinking, "on");
    assert_eq!(event.upstream_error, "quota exceeded for project");
    assert_eq!(event.request_headers["authorization"], "[REDACTED]");
    assert_eq!(event.request_headers["x-api-key"], "[REDACTED]");
    assert_eq!(event.request_headers["cookie"], "[REDACTED]");
    assert_eq!(event.request_headers["content-type"], "application/json");
    assert_eq!(event.response_headers["set-cookie"], "[REDACTED]");
    assert_eq!(event.response_headers["x-ratelimit-remaining"], "0");
    // No credential value anywhere in the persisted event JSON.
    let text = serde_json::to_string(event).unwrap();
    assert!(!text.contains("secret-value"), "{text}");
    assert!(!text.contains("key-value"), "{text}");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manual_prune_details_honours_retention_and_keeps_ledger() {
    let dir = temp_dir("obs-manual-prune");
    let now = real_now_ms();
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    store.record(input("ok"), now - 10 * 86_400_000);
    for i in 0..5 {
        store.record(input("ok"), now - 1000 + i);
    }
    assert_eq!(store.db_report().detail_rows, 6);
    // Settings saved after open: the manual prune must
    // read them fresh, not the throttled record refresh.
    write_config(
        &dir,
        &serde_json::json!({ "retentionDays": 7, "maxRequestRecords": 3, "maxStorageMb": 0 }),
    );
    let dry = store.prune_details(now, true).unwrap();
    assert_eq!(
        (dry.by_age, dry.by_count, dry.by_size, dry.pruned),
        (1, 2, 0, 3)
    );
    assert_eq!(store.db_report().detail_rows, 6, "dry run deletes nothing");
    let done = store.prune_details(now, false).unwrap();
    assert_eq!(done, dry);
    let report = store.db_report();
    assert_eq!(report.detail_rows, 3);
    assert_eq!(report.history_rows, 6, "ledger untouched by detail prune");
    assert_eq!(report.last_pruned, 3);
    // Age/size bounds off (0) and the record cap healed
    // to 1000 (3 rows kept): nothing prunes.
    write_config(
        &dir,
        &serde_json::json!({ "retentionDays": 0, "maxRequestRecords": 0, "maxStorageMb": 0 }),
    );
    assert_eq!(store.prune_details(now, false).unwrap().pruned, 0);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn detailed_payloads_correlation_ttft_roundtrip_and_prune() {
    let dir = temp_dir("obs-payloads");
    let now = real_now_ms();
    let mut row = input("ok");
    row.correlation_id = "req-abc-1".to_string();
    row.connection_id = "antigravity-abc123".to_string();
    row.ttft_ms = Some(123);
    row.attempt_index = 2;
    row.started_at_ms = now - 2_000;
    row.provider_response_payload = r#"{"error":"rate limited"}"#.to_string();
    row.stream_chunks = Some(7);
    row.request_payload = r#"{"model":"m","api_key":"sk-live-1234567890abcdef","messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,/9j/4AAQSkZJRg"}}]}]}"#
        .to_string();
    row.response_payload =
        r#"{"choices":[{"message":{"role":"assistant","content":"hello"}}]}"#.to_string();
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        store.record(row, now);
    }
    // Reopen: columns read back, secrets/images never stored.
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    assert_eq!(store.get_all_events().len(), 1);
    let event = store
        .get_detail_event(now, "gemini-3-flash")
        .expect("detail row");
    let event = &event;
    assert_eq!(event.correlation_id, "req-abc-1");
    assert_eq!(event.connection_id, "antigravity-abc123");
    assert_eq!(event.ttft_ms, Some(123));
    assert_eq!(event.stream_chunks, Some(7));
    assert!(event.request_payload.contains("[REDACTED-IMAGE]"));
    assert!(!event.request_payload.contains("sk-live"));
    assert!(!event.request_payload.contains("/9j/"));
    assert!(event.response_payload.contains("hello"));
    assert_eq!(event.attempt_index, 2);
    assert_eq!(event.started_at_ms, now - 2_000);
    assert!(event.provider_response_payload.contains("rate limited"));
    // Import path redacts + stores the same fields.
    let mut imported = event.clone();
    imported.id = 99;
    imported.request_payload = r#"{"token":"tok-1234567890"}"#.to_string();
    assert_eq!(store.import_events(vec![imported], false).unwrap(), 1);
    let imported = store
        .get_detail_event(now, "gemini-3-flash")
        .expect("imported detail row");
    assert_eq!(imported.id, 99);
    let imported = &imported;
    assert!(!imported.request_payload.contains("tok-1234567890"));
    assert_eq!(imported.correlation_id, "req-abc-1");
    // Detail pruning drops payloads, keeps ledger facts.
    write_config(
        &dir,
        &serde_json::json!({ "retentionDays": 7, "maxRequestRecords": 0, "maxStorageMb": 0 }),
    );
    let report = store.prune_details(now + 8 * 86_400_000, false).unwrap();
    assert_eq!(report.pruned, 2);
    let events = store.get_all_events();
    assert_eq!(events.len(), 2, "ledger kept");
    assert!(events.iter().all(|e| e.request_payload.is_empty()));
    assert!(events.iter().all(|e| e.response_payload.is_empty()));
    assert!(
        events
            .iter()
            .all(|e| e.provider_response_payload.is_empty())
    );
    assert!(events.iter().all(|e| e.correlation_id == "req-abc-1"));
    assert!(
        events
            .iter()
            .all(|e| e.connection_id == "antigravity-abc123")
    );
    assert!(events.iter().all(|e| e.ttft_ms == Some(123)));
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn open_drains_over_cap_details_and_log_total_reflects_details() {
    // Device shape: stored rows far over a 1000 cap (2500 here, so
    // the overflow exceeds one 1000-row chunk). The
    // log total read the ledger, so it never fell; open also
    // pruned a single chunk. Seed both tables directly (2500
    // record() calls would mostly test rollup saving).
    let dir = temp_dir("obs-drain-2500");
    write_config(
        &dir,
        &serde_json::json!({ "retentionDays": 0, "maxRequestRecords": 0 }),
    );
    {
        let store = Store::open_with_tz(&dir, Tz::fixed(0));
        let conn = store.db.as_ref().unwrap();
        conn.execute_batch(
            "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 2500) \
             INSERT INTO usageHistory(id,timestamp,provider,model,status) \
             SELECT n,'2999-01-01T00:00:00.000Z','zen','m','ok' FROM seq; \
             WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 2500) \
             INSERT INTO requestDetails(id,timestamp,provider,model,status,data) \
             SELECT CAST(n AS TEXT),'2999-01-01T00:00:00.000Z','zen','m','ok','{}' FROM seq;",
        )
        .unwrap();
        assert_eq!(store.db_report().detail_rows, 2500);
    }
    // Legacy persisted 5000 default heals to 1000, so the
    // startup drain reaches the maximum on open.
    write_config(
        &dir,
        &serde_json::json!({ "retentionDays": 30, "maxRequestRecords": 5000 }),
    );
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    let report = store.db_report();
    assert_eq!(report.detail_rows, 1000, "cap drains on open: {report:?}");
    assert_eq!(report.history_rows, 2500, "ledger kept");
    assert_eq!(store.get_detail_events().len(), 1000);
    assert_eq!(store.get_all_events().len(), 2500);
    // Newest rows survive.
    assert_eq!(store.get_detail_events().first().unwrap().id, 1501);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lowered_cap_prunes_on_next_record_not_after_6h() {
    let dir = temp_dir("obs-lowered-cap");
    write_config(
        &dir,
        &serde_json::json!({ "retentionDays": 30, "maxRequestRecords": 5000 }),
    );
    let now = real_now_ms();
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    for i in 0..6 {
        store.record(input("ok"), now + i);
    }
    assert_eq!(store.db_report().detail_rows, 6);
    // Operator lowers the cap (or a stale 5000 default is
    // corrected to 1000): the next record past the 60s
    // settings-refresh throttle must enforce it.
    write_config(
        &dir,
        &serde_json::json!({ "retentionDays": 30, "maxRequestRecords": 3 }),
    );
    store.record(input("ok"), now + 61_000);
    let report = store.db_report();
    assert_eq!(report.detail_rows, 3, "{report:?}");
    assert_eq!(report.history_rows, 7, "ledger kept");
    assert_eq!(store.get_detail_events().len(), 3);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn count_cap_enforced_on_write_not_after_6h() {
    // Steady traffic past the cap: every write over
    // maxRequestRecords prunes the oldest detail row, so
    // the store never sits over cap until the 6h pass.
    // Error rows count and prune exactly like ok rows.
    let dir = temp_dir("obs-write-cap");
    write_config(
        &dir,
        &serde_json::json!({ "retentionDays": 30, "maxRequestRecords": 3 }),
    );
    let now = real_now_ms();
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    for i in 0..6 {
        store.record(input(if i % 2 == 0 { "ok" } else { "error" }), now + i);
        assert!(
            store.db_report().detail_rows <= 3,
            "over cap after write {i}: {:?}",
            store.db_report()
        );
    }
    let report = store.db_report();
    assert_eq!(report.detail_rows, 3);
    assert_eq!(report.history_rows, 6, "ledger kept");
    let details = store.get_detail_events();
    let history = store.get_all_events();
    assert_eq!(
        details.iter().map(|e| e.id).collect::<Vec<_>>(),
        history[3..].iter().map(|e| e.id).collect::<Vec<_>>(),
        "newest rows survive"
    );
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn in_flight_off_mode_registers_nothing_and_cap_bounds_leaks() {
    let dir = temp_dir("obs-inflight-off");
    write_config(&dir, &serde_json::json!({ "observabilityMode": "off" }));
    let now = real_now_ms();
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let flight = |ts: i64| InFlight {
        timestamp: ts,
        model: "m".to_string(),
        ..InFlight::default()
    };
    // Zero-trace: no pending row, id 0 ends harmlessly.
    assert_eq!(store.start_request(flight(now)), 0);
    store.end_request(0);
    assert_eq!(store.get_in_flight(now).len(), 0);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);

    // Leaked flights (never ended) stay bounded.
    let dir = temp_dir("obs-inflight-cap");
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    for i in 0..1500 {
        store.start_request(flight(now + i));
    }
    let live = store.get_in_flight(now + 1500);
    assert_eq!(live.len(), 1000);
    assert_eq!(live.first().unwrap().timestamp, now + 500, "oldest evicted");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bulk_reads_payload_free_detail_row_carries_stages() {
    let dir = temp_dir("obs-payload-free-reads");
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let now = real_now_ms();
    let mut row = input("ok");
    row.request_payload = "{\"messages\":[]}".to_string();
    row.client_raw_request_payload = "{\"raw\":true}".to_string();
    row.provider_request_payload = "{\"provider\":true}".to_string();
    store.record(row, now);
    // Stats/list/ring reads never carry payload stages.
    for events in [store.get_all_events(), store.get_detail_events()] {
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].request_payload, "");
        assert_eq!(events[0].client_raw_request_payload, "");
        assert_eq!(events[0].provider_request_payload, "");
        assert_eq!(events[0].input_tokens, 10, "counters intact");
    }
    assert!(
        store.recent[0].request_payload.is_empty(),
        "ring payload-free"
    );
    // The one opened detail row loads its stages.
    let detail = store
        .get_detail_event(now, "gemini-3-flash")
        .expect("detail row");
    assert_eq!(detail.request_payload, "{\"messages\":[]}");
    assert_eq!(detail.client_raw_request_payload, "{\"raw\":true}");
    assert_eq!(detail.provider_request_payload, "{\"provider\":true}");
    assert!(store.get_detail_event(now, "nope").is_none());
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}
