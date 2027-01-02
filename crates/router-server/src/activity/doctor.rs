use super::observability::RetentionSettings;
use super::tz::Tz;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use super::store::Store;

/// Doctor line for the activity store (J2): sqlite-only,
/// read-only, no migration side effect. Absent, corrupt
/// (`quick_check`) and unmigrated-JSONL states are explicit,
/// never a silent empty claim; there is no fallback store.
/// Counts-only RTK savings suffix for doctor, from SQLite
/// only — unmigrated pre-J1 JSONL is not read here, so the
/// suffix appears after the first serve migrates it. Empty
/// when nothing saved, so default doctor output is
/// byte-identical.
fn rtk_doctor_suffix(data_dir: &Path) -> String {
    let events = rusqlite::Connection::open_with_flags(
        data_dir.join("activity").join("activity.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .ok()
    .and_then(|conn| super::db::read_db_events(&conn).ok())
    .unwrap_or_default();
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

fn absent_line(activity_dir: &Path, file: &Path, env_note: &str) -> String {
    let unmigrated = std::fs::read_dir(activity_dir).map_or(0, |entries| {
        entries
            .flatten()
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                name.starts_with("events-") && name.ends_with(".jsonl")
            })
            .count()
    });
    let migration = if unmigrated > 0 {
        format!(
            "; {unmigrated} unmigrated pre-J1 JSONL file(s) migrate once on first serve, then renamed .migrated"
        )
    } else {
        String::new()
    };
    format!(
        "activity db: absent at {} (sqlite-only; created on first serve{migration}){env_note}",
        file.display()
    )
}

fn corrupt_line(file: &Path, detail: &str, env_note: &str) -> String {
    format!(
        "activity db: ERROR corrupt at {} ({detail}; no fallback store; activity unavailable until repaired \u{2014} restore a backup or rename the DB aside and restart){env_note}",
        file.display()
    )
}

fn doctor_line_inner(data_dir: &Path) -> String {
    let env_note =
        if router_core::config::env::value("ROUTER_ACTIVITY_DB").is_some_and(|v| v == "off") {
            " (WARNING ROUTER_ACTIVITY_DB=off ignored: deprecated, activity is sqlite-only)"
        } else {
            ""
        };
    let activity_dir = data_dir.join("activity");
    let file = activity_dir.join("activity.sqlite3");
    if !file.exists() {
        return absent_line(&activity_dir, &file, env_note);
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
    let integrity: Result<String, _> = conn.query_row("PRAGMA quick_check", [], |row| row.get(0));
    match integrity {
        Ok(ref verdict) if verdict == "ok" => {}
        Ok(verdict) => return corrupt_line(&file, &format!("quick_check: {verdict}"), env_note),
        Err(error) => {
            return corrupt_line(&file, &format!("quick_check failed: {error}"), env_note);
        }
    }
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
        migrated_events: 0,
        db: None,
        db_state: String::new(),
        db_write_failures: 0,
        last_retention_ms: 0,
        retention: RetentionSettings::from_data_dir(data_dir).unwrap_or_default(),
        retention_checked_ms: 0,
        last_pruned: 0,
        capture_dropped: std::collections::VecDeque::new(),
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
        "sqlite-only, migration complete".to_string()
    } else if reconciled {
        "unmigrated JSONL present, reconciled (migrated+renamed on next serve)".to_string()
    } else {
        "unmigrated JSONL present, NOT reconciled (migrated on next serve; corrupt lines preserved in .migrated)"
            .to_string()
    };
    format!(
        "activity db: sqlite {} {} reads sqlite only \
         rows {rows} jsonl-unmigrated {} corrupt {corrupt} backups {} {}{env_note}; {}",
        rusqlite::version(),
        file.display(),
        events.len(),
        probe.backup_count(),
        reconciliation,
        retention_suffix(&probe, &file)
    )
}

/// Retention + size suffix for the doctor line.
fn retention_suffix(probe: &Store, file: &Path) -> String {
    let r = &probe.retention;
    format!(
        "retention mode {} details {}d/newest {}/max {}MiB, ledger {}d operator-prune, db {} bytes",
        r.mode,
        r.retention_days,
        r.max_rows,
        r.max_storage_mb,
        r.usage_history_retention_days,
        std::fs::metadata(file).map_or(0, |m| m.len())
    )
}
