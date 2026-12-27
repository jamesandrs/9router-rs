//! J2 finish fixtures: doctor sqlite-only wording,
//! corrupt-DB `quick_check` ERROR, RTK suffix DB-only,
//! absent-with-unmigrated migration report.

use super::jsonl::go_marshal;
use super::tests::{event, temp_dir};
use super::*;

#[test]
fn j2_doctor_absent_unmigrated_and_sqlite_only() {
    let dir = temp_dir("j2-absent");
    let line = doctor_line(&dir);
    assert!(line.contains("absent"), "{line}");
    assert!(line.contains("sqlite-only"), "{line}");
    assert!(!line.contains("unmigrated"), "{line}");
    // Pre-J1 JSONL beside no DB: counted, migration named,
    // RTK suffix does not read it (DB-only).
    let activity = dir.join("activity");
    std::fs::create_dir_all(&activity).unwrap();
    let now = days_from_civil(2026, 12, 22) * 86_400_000;
    let mut seeded = event(1, now, "ok");
    seeded.tokens_saved = 500;
    std::fs::write(
        activity.join("events-2026-12.jsonl"),
        format!("{}\n", go_marshal(&seeded).unwrap()),
    )
    .unwrap();
    let line = doctor_line(&dir);
    assert!(line.contains("1 unmigrated pre-J1 JSONL"), "{line}");
    assert!(line.contains("migrate once on first serve"), "{line}");
    assert!(!line.contains("rtk tokensSaved"), "{line}");
    // After serve-open migration the suffix reads SQLite.
    drop(Store::open_with_tz(&dir, Tz::fixed(0)));
    let line = doctor_line(&dir);
    assert!(line.contains("sqlite-only, migration complete"), "{line}");
    assert!(line.contains("rtk tokensSaved 500"), "{line}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn j2_doctor_corrupt_db_quick_check_error() {
    let dir = temp_dir("j2-corrupt");
    let activity = dir.join("activity");
    std::fs::create_dir_all(&activity).unwrap();
    std::fs::write(activity.join("activity.sqlite3"), b"not a database").unwrap();
    let line = doctor_line(&dir);
    assert!(line.contains("ERROR corrupt"), "{line}");
    assert!(line.contains("no fallback store"), "{line}");
    assert!(line.contains("rename the DB aside"), "{line}");
    let _ = std::fs::remove_dir_all(&dir);
}
