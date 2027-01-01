use super::jsonl::go_marshal;
use super::tz::day_key_of;
use serde_json::Value;
use std::path::PathBuf;

use super::tz::parse_posix_tz;
use super::*;

pub(super) fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("activity-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

pub(super) fn event(id: i64, timestamp: i64, status: &str) -> Event {
    Event {
        id,
        timestamp,
        kind: "chat".to_string(),
        model: "big-pickle".to_string(),
        requested_model: "big-pickle".to_string(),
        upstream: "zen".to_string(),
        input_tokens: 10,
        output_tokens: 5,
        cached_tokens: Some(2),
        duration_ms: 100,
        status: status.to_string(),
        ..Event::default()
    }
}

#[test]
fn civil_round_trip_and_windows() {
    for (y, m, d) in [(1970, 1, 1), (2026, 12, 22), (2000, 2, 29), (1900, 3, 1)] {
        assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
    }
    let tz = Tz::fixed(7 * 3600);
    // 2026-12-22T03:00Z is 10:00 in WIB; today starts 17:00Z prior.
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 3 * 3_600_000;
    assert_eq!(day_key_of(&tz, now), "2026-12-22");
    assert_eq!(
        window_start(&tz, "today", now),
        days_from_civil(2026, 12, 21) * 86_400_000 + 17 * 3_600_000
    );
    assert_eq!(window_start(&tz, "all", now), 0);
    assert_eq!(
        window_start(&tz, "bogus", now),
        window_start(&tz, "60d", now)
    );
}

#[test]
fn usage_for_key_main_row_only() {
    let dir = temp_dir("gov-usage");
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let base = Input {
        kind: "chat".to_string(),
        model: "big-pickle".to_string(),
        requested_model: "big-pickle".to_string(),
        upstream: "zen".to_string(),
        status: "ok".to_string(),
        api_key_id: "key-1".to_string(),
        ..Input::default()
    };
    // Main row: 100+50 tokens, $0.25. Fusion leg: same
    // key, must not count. Other key + pre-window rows
    // must not count either.
    store.record(
        Input {
            input_tokens: 100,
            output_tokens: 50,
            cached_tokens: Some(40),
            reasoning_tokens: Some(10),
            cost: 0.25,
            ..base.clone()
        },
        10_000,
    );
    store.record(
        Input {
            input_tokens: 999,
            output_tokens: 999,
            cost: 9.99,
            leg: true,
            ..base.clone()
        },
        11_000,
    );
    store.record(
        Input {
            input_tokens: 7,
            output_tokens: 7,
            cost: 1.0,
            api_key_id: "key-2".to_string(),
            ..base.clone()
        },
        12_000,
    );
    store.record(
        Input {
            input_tokens: 5,
            output_tokens: 5,
            cost: 2.0,
            ..base
        },
        1_000,
    );
    // Since 5000: main row only, cached/reasoning not
    // added again (subsets of input/output).
    assert_eq!(store.usage_for_key("key-1", 5_000), (150, 250_000));
    // Since 0: pre-window main row joins.
    assert_eq!(store.usage_for_key("key-1", 0), (160, 2_250_000));
    assert_eq!(store.usage_for_key("nobody", 0), (0, 0));
    // Leg marker survives reopen (SQLite meta).
    drop(store);
    let reopened = Store::open_with_tz(&dir, Tz::fixed(0));
    assert_eq!(reopened.usage_for_key("key-1", 5_000), (150, 250_000));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn usage_reset_marker_same_timestamp() {
    // Device race: pre-reset row, reset, post-reset row
    // all inside one second (here: identical ms). The
    // sequence marker must exclude the first and count
    // the second; a second reset excludes both.
    let dir = temp_dir("gov-reset-race");
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let base = Input {
        kind: "chat".to_string(),
        model: "big-pickle".to_string(),
        requested_model: "big-pickle".to_string(),
        upstream: "zen".to_string(),
        status: "ok".to_string(),
        api_key_id: "key-1".to_string(),
        input_tokens: 100,
        output_tokens: 50,
        ..Input::default()
    };
    store.record(base.clone(), 10_500);
    let head = store.max_event_id();
    assert_eq!(store.usage_for_key_after("key-1", 0, head, 10_500), (0, 0));
    store.record(base.clone(), 10_500);
    assert_eq!(
        store.usage_for_key_after("key-1", 0, head, 10_500),
        (150, 0)
    );
    let head2 = store.max_event_id();
    assert!(head2 > head);
    assert_eq!(store.usage_for_key_after("key-1", 0, head2, 10_500), (0, 0));
    // Pre-fix timestamp-only marker fallback: strictly
    // after the stamped ms counts, at/before does not.
    assert_eq!(store.usage_for_key_after("key-1", 0, 0, 10_500), (0, 0));
    store.record(base, 10_501);
    assert_eq!(store.usage_for_key_after("key-1", 0, 0, 10_500), (150, 0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn record_stats_events_and_reopen() {
    let dir = temp_dir("record");
    let tz = Tz::fixed(0);
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 3_600_000;
    {
        let mut store = Store::open_with_tz(&dir, tz.clone());
        store.record(
            Input {
                kind: "chat".to_string(),
                model: "big-pickle".to_string(),
                requested_model: "combo/fast".to_string(),
                upstream: "zen".to_string(),
                input_tokens: 10,
                output_tokens: 5,
                cached_tokens: Some(0),
                duration_ms: 120,
                status: "ok".to_string(),
                failover_from: "combo/fast".to_string(),
                client: "curl".to_string(),
                ..Input::default()
            },
            now,
        );
        store.record(
            Input {
                kind: "chat".to_string(),
                model: "kilo-auto/free".to_string(),
                requested_model: "kilo-auto/free".to_string(),
                upstream: "kilo".to_string(),
                duration_ms: 80,
                status: "error".to_string(),
                status_code: Some(429),
                ..Input::default()
            },
            now + 1000,
        );
        let stats = store.stats("all", now + 2000);
        assert_eq!(stats.total_requests, 2);
        assert_eq!(stats.ok_requests, 1);
        assert_eq!(stats.error_requests, 1);
        assert_eq!(stats.failover_count, 1);
        assert_eq!(stats.avg_duration_ms, 100);
        assert_eq!(stats.per_model["big-pickle"].input_tokens, 10);
        let events = store.get_events(10, "all", now + 2000);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].upstream, "kilo");
        assert_eq!(events[1].cached_tokens, Some(0));
    }
    // Reopen: rollups + recent survive.
    let store = Store::open_with_tz(&dir, tz);
    assert_eq!(store.stats("all", now).total_requests, 2);
    assert_eq!(store.get_events(10, "all", now).len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rtk_tokens_saved_round_trip_and_defaults_absent() {
    let dir = temp_dir("rtk-stats");
    let tz = Tz::fixed(0);
    let now = days_from_civil(2026, 12, 22) * 86_400_000;
    let mut categories = crate::tokensaver::rtk::CategoryCounts::new();
    categories.insert(
        "git-status".to_string(),
        crate::tokensaver::rtk::CategoryCount {
            count: 2,
            tokens_saved: 180,
            compressed_outputs: 2,
        },
    );
    {
        let mut store = Store::open_with_tz(&dir, tz.clone());
        store.record(
            Input {
                kind: "chat".to_string(),
                model: "big-pickle".to_string(),
                requested_model: "big-pickle".to_string(),
                upstream: "zen".to_string(),
                status: "ok".to_string(),
                tokens_saved: 200,
                rtk_original_tokens: 1000,
                rtk_category_counts: categories.clone(),
                ..Input::default()
            },
            now,
        );
        store.record(
            Input {
                kind: "chat".to_string(),
                model: "big-pickle".to_string(),
                requested_model: "big-pickle".to_string(),
                upstream: "zen".to_string(),
                status: "ok".to_string(),
                ..Input::default()
            },
            now + 1000,
        );
        assert_eq!(store.stats("all", now + 2000).total_tokens_saved, 200);
    }
    // J1: no JSONL month file is ever written.
    assert!(
        !dir.join("activity")
            .read_dir()
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().ends_with(".jsonl")),
        "JSONL writer removed"
    );
    // Reopen: SQLite primary read reconstructs both.
    let store = Store::open_with_tz(&dir, tz);
    let events = store.get_all_events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].tokens_saved, 200);
    assert_eq!(events[0].rtk_original_tokens, 1000);
    assert_eq!(events[0].rtk_category_counts, categories);
    assert_eq!(events[1].tokens_saved, 0);
    assert!(events[1].rtk_category_counts.is_empty());
    assert!(doctor_line(&dir).contains("rtk tokensSaved 200 [git-status:180]"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn import_dedupes_and_clears_cached_zero() {
    let dir = temp_dir("import");
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let now = days_from_civil(2026, 12, 22) * 86_400_000;
    let mut first = event(1, now, "ok");
    first.cached_tokens = Some(0);
    assert_eq!(store.import_events(vec![first.clone()], false).unwrap(), 1);
    assert_eq!(store.import_events(vec![first], false).unwrap(), 0);
    let events = store.get_events(10, "all", now);
    assert_eq!(events[0].cached_tokens, None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn in_flight_prunes_after_ttl() {
    let dir = temp_dir("flight");
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let id = store.start_request(InFlight {
        timestamp: 1000,
        client: "curl".to_string(),
        model: "m".to_string(),
        requested_model: "m".to_string(),
        upstream: "zen".to_string(),
        ..InFlight::default()
    });
    assert_eq!(id, 1);
    // A running request never vanishes at 120s; only the
    // 1h leak guard prunes.
    assert_eq!(store.get_in_flight(1000 + 120_001).len(), 1);
    assert_eq!(store.get_in_flight(1000 + 3_600_000).len(), 1);
    assert_eq!(store.get_in_flight(1000 + 3_600_001).len(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn j1_jsonl_migrates_once_renamed_corrupt_preserved() {
    let dir = temp_dir("a1-backfill");
    let activity = dir.join("activity");
    std::fs::create_dir_all(&activity).unwrap();
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 3_600_000;
    let line = |id: i64| go_marshal(&event(id, now + id * 1000, "ok")).unwrap();
    std::fs::write(
        activity.join("events-2026-12.jsonl"),
        format!("{}\nnot json\n{}\n", line(1), line(2)),
    )
    .unwrap();
    {
        let store = Store::open_with_tz(&dir, Tz::fixed(0));
        let report = store.db_report();
        assert!(report.state.starts_with("sqlite"), "{}", report.state);
        assert_eq!(report.read_source, "sqlite");
        assert_eq!(report.history_rows, 2);
        assert_eq!(report.detail_rows, 2);
        assert_eq!(report.migrated_events, 2);
        assert_eq!(report.corrupt_lines, 1);
        assert!(report.reconciled, "{report:?}");
        assert_eq!(report.backups, 1);
        assert_ne!(report.sqlite_version, "");
        // Month file renamed .migrated, never deleted;
        // corrupt line preserved inside it.
        assert!(!activity.join("events-2026-12.jsonl").exists());
        let text = std::fs::read_to_string(activity.join("events-2026-12.jsonl.migrated")).unwrap();
        assert!(text.contains("not json"));
    }
    // Reopen: migration does not run again, no dup rows,
    // no second backup set.
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    let report = store.db_report();
    assert_eq!(report.history_rows, 2);
    assert_eq!(report.migrated_events, 0);
    assert!(report.reconciled);
    assert_eq!(report.backups, 1);
    let doctor = doctor_line(&dir);
    assert!(doctor.contains("sqlite only"), "{doctor}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn j1_record_prune_vacuum_db_only() {
    let dir = temp_dir("a1-record");
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 3_600_000;
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    for offset in [0, 1000] {
        store.record(
            Input {
                kind: "chat".to_string(),
                model: "big-pickle".to_string(),
                requested_model: "big-pickle".to_string(),
                upstream: "zen".to_string(),
                input_tokens: 10,
                output_tokens: 5,
                status: "ok".to_string(),
                ..Input::default()
            },
            now + offset,
        );
    }
    let report = store.db_report();
    assert_eq!(report.history_rows, 2);
    assert_eq!(report.daily_rows, 1);
    assert!(report.reconciled, "{report:?}");
    let (pruned, carried) = store.prune_before(now + 500, false).unwrap();
    assert_eq!((pruned, carried), (1, 15));
    let report = store.db_report();
    assert_eq!(report.history_rows, 1);
    assert!(report.reconciled, "{report:?}");
    let (size, reclaimable, vacuum_ok) = store.vacuum_db();
    assert!(vacuum_ok);
    assert!(size > 0);
    assert_eq!(reclaimable, 0);
    // Clear empties the DB; recording continues.
    store.clear().unwrap();
    assert_eq!(store.db_report().history_rows, 0);
    store.record(
        Input {
            kind: "chat".to_string(),
            model: "m".to_string(),
            upstream: "zen".to_string(),
            status: "ok".to_string(),
            ..Input::default()
        },
        now + 2000,
    );
    assert_eq!(store.db_report().history_rows, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prune_usage_compacts_db_instead_of_growing_wal() {
    // Regression (device 111 MB -> 115 MB): a delete-only
    // prune in WAL mode appends WAL frames and leaves
    // freed pages in the main file, so the on-disk total
    // grows. Manual prune must VACUUM + truncate the WAL.
    let dir = temp_dir("prune-compact");
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 3_600_000;
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    let payload = "x".repeat(20_000);
    let events: Vec<Event> = (1..=300)
        .map(|id| Event {
            request_payload: payload.clone(),
            ..event(id, now + id * 1000, "ok")
        })
        .collect();
    assert_eq!(store.import_events(events, false).unwrap(), 300);
    // Baseline: compacted, WAL truncated.
    assert!(store.vacuum_db().2);
    let before = store.db_report();
    assert_eq!(before.wal_bytes, 0, "{before:?}");
    let before_total = before.size_bytes + before.wal_bytes;
    assert!(before_total > 3_000_000, "{before:?}");

    let (pruned, _) = store.prune_before(now + 291_000, false).unwrap();
    assert_eq!(pruned, 290);
    let after = store.db_report();
    assert_eq!(after.history_rows, 10);
    assert_eq!(after.wal_bytes, 0, "{after:?}");
    assert_eq!(after.reclaimable_bytes, 0, "{after:?}");
    assert!(
        after.size_bytes + after.wal_bytes < before_total / 2,
        "prune must shrink on-disk total: before {before_total}, after {:?}",
        after.size_bytes + after.wal_bytes
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a1_locked_db_bounds_record_stall_and_counts_failure() {
    let dir = temp_dir("a1-locked");
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 3_600_000;
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    // A second connection holds an exclusive write lock, as
    // a stuck external writer would.
    let locker = rusqlite::Connection::open(store.db_file()).unwrap();
    locker.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let started = std::time::Instant::now();
    store.record(
        Input {
            kind: "chat".to_string(),
            model: "big-pickle".to_string(),
            upstream: "zen".to_string(),
            input_tokens: 10,
            output_tokens: 5,
            status: "ok".to_string(),
            ..Input::default()
        },
        now,
    );
    let elapsed = started.elapsed();
    // Bounded by DB_BUSY_TIMEOUT_MS, nowhere near Go's 5s:
    // the DB insert is the counted loss; the event stays in
    // the recent ring/rollups only.
    assert!(
        elapsed < std::time::Duration::from_millis(1500),
        "record stalled {elapsed:?} behind locked DB"
    );
    assert_eq!(store.get_all_events().len(), 0);
    assert_eq!(store.stats("all", now).total_requests, 1);
    let report = store.db_report();
    assert_eq!(report.migrated_events, 0);
    assert_eq!(report.history_rows, 0);
    assert_eq!(report.write_failures, 1);
    locker.execute_batch("ROLLBACK").unwrap();
    drop(locker);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn j1_locked_db_prune_clear_import_abort_before_memory() {
    // DB delete/insert is first/one-tx and aborts on a
    // locked DB before any memory change.
    let dir = temp_dir("a1-locked-destructive");
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 3_600_000;
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    for offset in [0, 1000] {
        store.record(
            Input {
                kind: "chat".to_string(),
                model: "big-pickle".to_string(),
                upstream: "zen".to_string(),
                input_tokens: 10,
                output_tokens: 5,
                status: "ok".to_string(),
                ..Input::default()
            },
            now + offset,
        );
    }
    assert_eq!(store.db_report().history_rows, 2);

    let locker = rusqlite::Connection::open(store.db_file()).unwrap();
    locker.execute_batch("BEGIN EXCLUSIVE").unwrap();
    // Prune aborts: counts unchanged.
    assert!(store.prune_before(now + 2000, false).is_err());
    assert_eq!(store.stats("all", now + 2000).total_requests, 2);
    assert_eq!(store.get_all_events().len(), 2);
    // Clear aborts the same way.
    assert!(store.clear().is_err());
    assert_eq!(store.stats("all", now + 2000).total_requests, 2);
    // Import-replace aborts before accepting anything.
    assert!(
        store
            .import_events(vec![event(9, now + 3000, "ok")], true)
            .is_err()
    );
    assert_eq!(store.stats("all", now + 2000).total_requests, 2);
    locker.execute_batch("ROLLBACK").unwrap();
    drop(locker);

    // After unlock the same prune succeeds.
    let (pruned, carried) = store.prune_before(now + 2000, false).unwrap();
    assert_eq!((pruned, carried), (2, 30));
    let report = store.db_report();
    assert_eq!(report.history_rows, 0);
    assert_eq!(report.detail_rows, 0);
    assert_eq!(report.daily_rows, 0);
    assert!(report.reconciled, "{report:?}");
    // Import-replace and clear succeed unlocked too.
    assert_eq!(
        store
            .import_events(vec![event(9, now + 3000, "ok")], true)
            .unwrap(),
        1
    );
    assert_eq!(store.db_report().history_rows, 1);
    store.clear().unwrap();
    assert_eq!(store.db_report().history_rows, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn j1_doctor_sqlite_only_wording() {
    let dir = temp_dir("j1-doctor");
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 3_600_000;
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        store.record(
            Input {
                kind: "chat".to_string(),
                model: "big-pickle".to_string(),
                upstream: "zen".to_string(),
                input_tokens: 10,
                output_tokens: 5,
                status: "ok".to_string(),
                ..Input::default()
            },
            now,
        );
    }
    let doctor = doctor_line(&dir);
    assert!(doctor.contains("sqlite only"), "{doctor}");
    assert!(!doctor.contains("fallback"), "{doctor}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a1_payload_version_and_local_datekey() {
    // 2026-12-22T17:30:00.123Z is 2026-12-23 00:30 WIB:
    // local dateKey (JS parity) buckets it on the 23rd
    // where Go's UTC dateKey would use the 22nd, and the
    // history stamp keeps millis (JS/detail shape) where
    // Go history stamps are second-precision.
    let dir = temp_dir("a1-tz");
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 17 * 3_600_000 + 1_800_123;
    let mut store = Store::open_with_tz(&dir, Tz::fixed(7 * 3600));
    store.record(
        Input {
            kind: "chat".to_string(),
            model: "big-pickle".to_string(),
            upstream: "zen".to_string(),
            input_tokens: 10,
            output_tokens: 5,
            status: "ok".to_string(),
            ..Input::default()
        },
        now,
    );
    let conn = rusqlite::Connection::open(store.db_file()).unwrap();
    let (stamp, tokens, meta): (String, String, String) = conn
        .query_row(
            "SELECT timestamp,tokens,meta FROM usageHistory",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(stamp, "2026-12-22T17:30:00.123Z");
    for payload in [tokens, meta] {
        let value: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(value["_v"], PAYLOAD_VERSION, "{payload}");
    }
    let (day, data): (String, String) = conn
        .query_row("SELECT dateKey,data FROM usageDaily", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    assert_eq!(day, "2026-12-23");
    let daily: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(daily["_v"], PAYLOAD_VERSION);
    assert_eq!(daily["requests"], 1);
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a1_doctor_absent_is_explicit() {
    let dir = temp_dir("a1-absent");
    let line = doctor_line(&dir);
    assert!(line.contains("absent"), "{line}");
    assert!(line.contains("sqlite-only"), "{line}");
}

#[test]
fn j1_migration_parity_and_no_rebackfill() {
    // Seeded JSONL only (incl. apiKey snapshot + Option
    // fields): migrated DB read must equal the seeded events
    // exactly, month file renamed .migrated.
    let dir = temp_dir("a1-readswitch");
    let activity = dir.join("activity");
    std::fs::create_dir_all(&activity).unwrap();
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 3_600_000;
    let mut seeded = vec![event(1, now, "ok"), event(2, now + 1000, "error")];
    seeded[0].cached_tokens = Some(0);
    seeded[0].status_code = Some(200);
    seeded[0].api_key_id = "key-1".to_string();
    seeded[0].api_key_name = "laptop".to_string();
    seeded[0].api_key_display = "sk-a•••1234".to_string();
    seeded[1].tool_calls = Some(3);
    let mut text = String::new();
    for e in &seeded {
        text.push_str(&go_marshal(e).unwrap());
        text.push('\n');
    }
    std::fs::write(activity.join("events-2026-12.jsonl"), text).unwrap();
    {
        let store = Store::open_with_tz(&dir, Tz::fixed(0));
        assert_eq!(store.read_source(), "sqlite");
        assert_eq!(store.get_all_events(), seeded);
        assert_eq!(store.get_events(1, "all", now + 2000)[0].id, 2);
        let stats = store.stats("all", now + 2000);
        assert_eq!(stats.total_requests, 2);
        assert_eq!(stats.per_model["big-pickle"].requests, 2);
    }
    assert!(!activity.join("events-2026-12.jsonl").exists());
    assert!(activity.join("events-2026-12.jsonl.migrated").exists());
    // Delete one history row: reopen does NOT re-backfill
    // from the .migrated file (no resurrection, ever).
    let conn = rusqlite::Connection::open(activity.join("activity.sqlite3")).unwrap();
    conn.execute("DELETE FROM usageHistory WHERE id=2", [])
        .unwrap();
    drop(conn);
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    assert_eq!(store.get_all_events(), seeded[..1]);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn j1_corrupt_db_explicit_error_no_fallback() {
    let dir = temp_dir("a1-corrupt");
    let activity = dir.join("activity");
    std::fs::create_dir_all(&activity).unwrap();
    let now = days_from_civil(2026, 12, 22) * 86_400_000;
    let seeded = event(1, now, "ok");
    std::fs::write(
        activity.join("events-2026-12.jsonl"),
        format!("{}\n", go_marshal(&seeded).unwrap()),
    )
    .unwrap();
    std::fs::write(activity.join("activity.sqlite3"), b"not a database at all").unwrap();
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    assert_eq!(store.read_source(), "unavailable");
    assert!(
        store.db_report().state.contains("error"),
        "{}",
        store.db_report().state
    );
    // No silent empty claim and no JSONL serving: reads are
    // empty, doctor ERRORs, JSONL left unmigrated for manual
    // recovery.
    assert_eq!(store.get_all_events().len(), 0);
    assert!(activity.join("events-2026-12.jsonl").exists());
    let doctor = doctor_line(&dir);
    assert!(doctor.contains("ERROR"), "{doctor}");
    assert!(doctor.contains("no fallback"), "{doctor}");
    let _ = seeded;
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a1_detail_retention_bounds_without_history_loss() {
    // Old event (>30d before real now): detail row pruned
    // on open, history read intact.
    let dir = temp_dir("a1-retention");
    let old = days_from_civil(2025, 1, 1) * 86_400_000;
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        store.record(
            Input {
                kind: "chat".to_string(),
                model: "big-pickle".to_string(),
                upstream: "zen".to_string(),
                input_tokens: 10,
                output_tokens: 5,
                status: "ok".to_string(),
                ..Input::default()
            },
            old,
        );
        assert_eq!(store.db_report().detail_rows, 1);
    }
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    let report = store.db_report();
    assert_eq!(report.detail_rows, 0, "{report:?}");
    assert_eq!(report.history_rows, 1);
    assert_eq!(store.get_all_events().len(), 1);
    assert_eq!(store.stats("all", old).total_requests, 1);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a1_parity_projection_generated_events() {
    // Deterministic generator (seed 20261224): migrated
    // SQLite read == seeded JSONL, field for field.
    let dir = temp_dir("a1-parity-gen");
    let activity = dir.join("activity");
    std::fs::create_dir_all(&activity).unwrap();
    let base = days_from_civil(2026, 12, 1) * 86_400_000;
    let mut state = 20_261_224_u64;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        state >> 33
    };
    let mut seeded = Vec::new();
    for id in 1..=240_i64 {
        let mut e = event(
            id,
            base + id * 61_000,
            if next() % 5 == 0 { "error" } else { "ok" },
        );
        e.input_tokens = i64::try_from(next() % 5000).unwrap();
        e.output_tokens = i64::try_from(next() % 2000).unwrap();
        e.cached_tokens = (next() % 3 != 0).then(|| i64::try_from(next() % 900).unwrap());
        e.reasoning_tokens = (next() % 4 != 0).then(|| i64::try_from(next() % 300).unwrap());
        e.cost = f64::from(u32::try_from(next() % 1000).unwrap()) / 1000.0;
        e.duration_ms = i64::try_from(next() % 9000).unwrap();
        e.status_code = (next() % 2 == 0).then_some(200);
        e.tool_calls = (next() % 3 == 0).then(|| i64::try_from(next() % 5).unwrap());
        if next() % 3 == 0 {
            e.api_key_id = format!("key-{}", next() % 7);
            e.api_key_name = "gen".to_string();
            e.api_key_display = "sk-g•••0000".to_string();
        }
        seeded.push(e);
    }
    let mut text = String::new();
    for e in &seeded {
        text.push_str(&go_marshal(e).unwrap());
        text.push('\n');
    }
    std::fs::write(activity.join("events-2026-12.jsonl"), text).unwrap();
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    assert_eq!(store.get_all_events(), seeded);
    assert_eq!(store.stats("all", base).total_requests, 240);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn posix_tz_parsing() {
    assert_eq!(parse_posix_tz("WIB-7"), Some(Tz::Fixed(7 * 3600)));
    assert_eq!(parse_posix_tz("EST5"), Some(Tz::Fixed(-5 * 3600)));
    assert_eq!(parse_posix_tz("CST-8:30"), Some(Tz::Fixed(8 * 3600 + 1800)));
    assert_eq!(parse_posix_tz("UTC"), None);
}

#[test]
fn legacy_history_rows_heal_instead_of_blanking_logs() {
    let dir = temp_dir("legacy-rows");
    let now = days_from_civil(2026, 12, 31) * 86_400_000;
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        for status in ["ok", "error", "ok"] {
            store.record(
                Input {
                    kind: "chat".to_string(),
                    model: "big-pickle".to_string(),
                    upstream: "zen".to_string(),
                    status: status.to_string(),
                    input_tokens: 10,
                    output_tokens: 5,
                    ..Input::default()
                },
                now,
            );
        }
    }
    // Legacy Go/detail vocabulary, epoch stamp, NULL counters,
    // corrupt meta, plus one truly unparseable stamp: the log
    // must show the healable rows, not blank entirely.
    let conn = rusqlite::Connection::open(dir.join("activity").join("activity.sqlite3")).unwrap();
    conn.execute(
        "UPDATE usageHistory SET status='success', timestamp=?1, \
         promptTokens=NULL, completionTokens=NULL, cost=NULL, meta='not json' WHERE id=1",
        [now.to_string()],
    )
    .unwrap();
    conn.execute("UPDATE usageHistory SET status='failed' WHERE id=2", [])
        .unwrap();
    conn.execute("UPDATE usageHistory SET timestamp='garbage' WHERE id=3", [])
        .unwrap();
    drop(conn);
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    let events = store.get_all_events();
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0].status, "ok");
    assert_eq!(events[0].timestamp, now);
    assert_eq!(events[0].input_tokens, 0);
    assert_eq!(events[1].status, "error");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}
