//! J1 JSONL writer removal fixtures: fresh installs write
//! no JSONL, migration runs once and renames, prune/clear
//! never resurrect, ids continue from DB `MAX(id)`.

use super::jsonl::go_marshal;
use super::tests::{event, temp_dir};
use super::*;

#[test]
fn j1_fresh_no_jsonl_id_continuity_prune_clear_no_resurrect() {
    let dir = temp_dir("j1-fresh");
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 3_600_000;
    let input = |model: &str| Input {
        kind: "chat".to_string(),
        model: model.to_string(),
        upstream: "zen".to_string(),
        input_tokens: 10,
        output_tokens: 5,
        status: "ok".to_string(),
        ..Input::default()
    };
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        store.record(input("m1"), now);
        store.record(input("m2"), now + 1000);
        assert_eq!(store.max_event_id(), 2);
    }
    // Fresh install never creates a JSONL month file.
    assert!(
        !dir.join("activity")
            .read_dir()
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().ends_with(".jsonl"))
    );
    // Restart: recent ring + next_id from DB MAX(id).
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        assert_eq!(store.get_all_events().len(), 2);
        store.record(input("m3"), now + 2000);
        assert_eq!(store.max_event_id(), 3);
        assert_eq!(store.get_all_events()[2].id, 3);
        // Prune two, restart: pruned rows stay pruned.
        let (pruned, _) = store.prune_before(now + 1500, false).unwrap();
        assert_eq!(pruned, 2);
    }
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        assert_eq!(store.get_all_events().len(), 1);
        assert_eq!(store.get_all_events()[0].id, 3);
        store.clear().unwrap();
        assert_eq!(store.get_all_events().len(), 0);
    }
    // Restart after clear: still empty, recording works.
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    assert_eq!(store.get_all_events().len(), 0);
    store.record(input("m4"), now + 3000);
    assert_eq!(store.get_all_events().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn j1_migrated_prune_clear_restart_no_resurrect() {
    // Seeded JSONL-only install migrates once; prune/clear
    // then restart must not resurrect from .migrated.
    let dir = temp_dir("j1-migrated-prune");
    let activity = dir.join("activity");
    std::fs::create_dir_all(&activity).unwrap();
    let now = days_from_civil(2026, 12, 22) * 86_400_000 + 3_600_000;
    let mut text = String::new();
    for id in 1..=3 {
        text.push_str(&go_marshal(&event(id, now + id * 1000, "ok")).unwrap());
        text.push('\n');
    }
    std::fs::write(activity.join("events-2026-12.jsonl"), text).unwrap();
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        assert_eq!(store.get_all_events().len(), 3);
        assert_eq!(store.db_report().migrated_events, 3);
        let (pruned, _) = store.prune_before(now + 2500, false).unwrap();
        assert_eq!(pruned, 2);
    }
    {
        let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
        assert_eq!(store.get_all_events().len(), 1);
        store.clear().unwrap();
    }
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    assert_eq!(store.get_all_events().len(), 0);
    // .migrated preserved throughout, never deleted.
    assert!(activity.join("events-2026-12.jsonl.migrated").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn j1_legacy_activity_json_imports_db_direct() {
    let dir = temp_dir("j1-legacy");
    std::fs::create_dir_all(&dir).unwrap();
    let now = days_from_civil(2026, 12, 22) * 86_400_000;
    let legacy = serde_json::json!({"events": [event(7, now, "ok")]});
    std::fs::write(dir.join("activity.json"), legacy.to_string()).unwrap();
    let store = Store::open_with_tz(&dir, Tz::fixed(0));
    assert_eq!(store.get_all_events().len(), 1);
    assert_eq!(store.get_all_events()[0].id, 7);
    assert!(!dir.join("activity.json").exists());
    assert!(dir.join("activity.json.migrated").exists());
    drop(store);
    // Restart: no dup, id continuity past the imported id.
    let mut store = Store::open_with_tz(&dir, Tz::fixed(0));
    assert_eq!(store.get_all_events().len(), 1);
    store.record(
        Input {
            kind: "chat".to_string(),
            model: "m".to_string(),
            upstream: "zen".to_string(),
            status: "ok".to_string(),
            ..Input::default()
        },
        now + 1000,
    );
    assert_eq!(store.max_event_id(), 8);
    let _ = std::fs::remove_dir_all(&dir);
}
