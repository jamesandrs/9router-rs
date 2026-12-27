use super::DETAIL_MAX_ROWS;
use super::tz::Tz;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use super::store::Store;

/// Doctor line for the activity store: read-only, no
/// migration side effect. Absent/corrupt states are
/// explicit, never a silent empty claim (J2 owns the full
/// doctor/env wording pass; J1 keeps every claim true).
/// Counts-only RTK savings suffix for doctor, from SQLite
/// (the only store since J1); before the first serve
/// migrates a pre-J1 install, from the unmigrated JSONL
/// scan. Empty when nothing saved, so default doctor
/// output is byte-identical.
fn rtk_doctor_suffix(data_dir: &Path) -> String {
    let probe = Store {
        dir: data_dir.to_path_buf(),
        activity_dir: data_dir.join("activity"),
        recent: Vec::new(),
        days: BTreeMap::new(),
        dirty_months: BTreeSet::new(),
        in_flight: HashMap::new(),
        in_flight_seq: Vec::new(),
        next_id: 1,
        next_flight_id: 1,
        tz: Tz::local(),
        corrupt_lines: std::cell::Cell::new(0),
        migrated_jsonl_events: 0,
        db: None,
        db_state: String::new(),
        db_write_failures: 0,
        last_retention_ms: 0,
    };
    let db_events = rusqlite::Connection::open_with_flags(
        data_dir.join("activity").join("activity.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .ok()
    .and_then(|conn| super::db::read_db_events(&conn).ok());
    let events = match db_events {
        Some(events) => events,
        None => probe.scan_events().0,
    };
    let saved: i64 = events.iter().map(|e| e.tokens_saved).sum();
    if saved <= 0 {
        return String::new();
    }
    let mut per_filter: BTreeMap<&str, i64> = BTreeMap::new();
    for event in &events {
        for (filter, count) in &event.rtk_category_counts {
            *per_filter.entry(filter.as_str()).or_default() += count.tokens_saved;
        }
    }
    let breakdown: Vec<String> = per_filter
        .iter()
        .map(|(filter, tokens)| format!("{filter}:{tokens}"))
        .collect();
    format!("; rtk tokensSaved {saved} [{}]", breakdown.join(", "))
}

#[must_use]
pub fn doctor_line(data_dir: &Path) -> String {
    format!(
        "{}{}",
        doctor_line_inner(data_dir),
        rtk_doctor_suffix(data_dir)
    )
}

fn doctor_line_inner(data_dir: &Path) -> String {
    let env_note =
        if router_core::config::env::value("ROUTER_ACTIVITY_DB").is_some_and(|v| v == "off") {
            " (ROUTER_ACTIVITY_DB=off ignored: JSONL writer removed)"
        } else {
            ""
        };
    let activity_dir = data_dir.join("activity");
    let file = activity_dir.join("activity.sqlite3");
    if !file.exists() {
        return format!(
            "activity db: absent at {} (created on first serve; pre-J1 JSONL migrated once then renamed .migrated){env_note}",
            file.display()
        );
    }
    let opened =
        rusqlite::Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY);
    let conn = match opened {
        Ok(conn) => conn,
        Err(error) => {
            return format!(
                "activity db: ERROR opening {}: {error} (no fallback store; activity unavailable until repaired){env_note}",
                file.display()
            );
        }
    };
    let counts = conn.query_row(
        "SELECT (SELECT COUNT(*) FROM usageHistory), \
                COALESCE((SELECT SUM(promptTokens) FROM usageHistory),0), \
                COALESCE((SELECT SUM(completionTokens) FROM usageHistory),0)",
        [],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        },
    );
    let (rows, input, output) = match counts {
        Ok(values) => values,
        Err(error) => {
            return format!(
                "activity db: ERROR reading {}: {error} (no fallback store; activity unavailable until repaired){env_note}",
                file.display()
            );
        }
    };
    // Reconcile against the JSONL scan without opening the store.
    let probe = Store {
        dir: data_dir.to_path_buf(),
        activity_dir: activity_dir.clone(),
        recent: Vec::new(),
        days: BTreeMap::new(),
        dirty_months: BTreeSet::new(),
        in_flight: HashMap::new(),
        in_flight_seq: Vec::new(),
        next_id: 1,
        next_flight_id: 1,
        tz: Tz::local(),
        corrupt_lines: std::cell::Cell::new(0),
        migrated_jsonl_events: 0,
        db: None,
        db_state: String::new(),
        db_write_failures: 0,
        last_retention_ms: 0,
    };
    let (events, corrupt) = probe.scan_events();
    let jsonl_input: i64 = events.iter().map(|e| e.input_tokens).sum();
    let jsonl_output: i64 = events.iter().map(|e| e.output_tokens).sum();
    let row_count = usize::try_from(rows).unwrap_or(usize::MAX);
    let reconciled = row_count == events.len() && input == jsonl_input && output == jsonl_output;
    // Unmigrated month files beside an existing DB migrate
    // on the next serve (one-time, then renamed .migrated);
    // after that no JSONL is read or written.
    let reconciliation = if events.is_empty() {
        "sqlite only (JSONL writer removed)".to_string()
    } else if reconciled {
        "JSONL present, reconciled (migrated+renamed on next serve)".to_string()
    } else {
        "JSONL present, NOT reconciled (migrated on next serve; corrupt lines preserved in .migrated)"
            .to_string()
    };
    format!(
        "activity db: sqlite {} {} reads sqlite only \
         rows {rows} jsonl-unmigrated {} corrupt {corrupt} backups {} {}{env_note}; \
         retention details 30d/newest {DETAIL_MAX_ROWS}, ledger operator-prune",
        rusqlite::version(),
        file.display(),
        events.len(),
        probe.backup_count(),
        reconciliation
    )
}
