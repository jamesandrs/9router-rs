use super::DETAIL_MAX_ROWS;
use super::tz::Tz;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use super::store::Store;

/// Doctor line for the A1 store: read-only, no migration side
/// effect. Absent/corrupt/disabled states are explicit, never
/// Counts-only RTK savings suffix for doctor, from the JSONL
/// scan (the fallback source in every doctor state; when
/// reconciled it equals the DB). Empty when nothing saved,
/// so default doctor output is byte-identical.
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
        db: None,
        db_state: String::new(),
        db_write_failures: 0,
        read_fallbacks: std::cell::Cell::new(0),
        db_lagging: std::cell::Cell::new(false),
        last_retention_ms: 0,
    };
    let (events, _) = probe.scan_events();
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
    if router_core::config::env::value("ROUTER_ACTIVITY_DB").is_some_and(|v| v == "off") {
        return "activity db: disabled (ROUTER_ACTIVITY_DB=off), reads JSONL (rollback)"
            .to_string();
    }
    let activity_dir = data_dir.join("activity");
    let file = activity_dir.join("activity.sqlite3");
    if !file.exists() {
        return format!(
            "activity db: absent at {} (created+backfilled on first serve, reads JSONL until then)",
            file.display()
        );
    }
    let opened =
        rusqlite::Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY);
    let conn = match opened {
        Ok(conn) => conn,
        Err(error) => {
            return format!(
                "activity db: ERROR opening {}: {error} (reads JSONL fallback)",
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
                "activity db: ERROR reading {}: {error} (reads JSONL fallback)",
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
        db: None,
        db_state: String::new(),
        db_write_failures: 0,
        read_fallbacks: std::cell::Cell::new(0),
        db_lagging: std::cell::Cell::new(false),
        last_retention_ms: 0,
    };
    let (events, corrupt) = probe.scan_events();
    let jsonl_input: i64 = events.iter().map(|e| e.input_tokens).sum();
    let jsonl_output: i64 = events.iter().map(|e| e.output_tokens).sum();
    let row_count = usize::try_from(rows).unwrap_or(usize::MAX);
    let reconciled = row_count == events.len() && input == jsonl_input && output == jsonl_output;
    // Direction matters: backfill only ADDS missing rows, so
    // it heals JSONL-ahead but never DB-ahead (the old
    // prune/clear order left exactly that state and doctor
    // falsely promised a backfill cure).
    let reconciliation = if reconciled {
        "reconciled".to_string()
    } else if row_count < events.len() {
        "NOT reconciled (JSONL ahead; backfill on next serve)".to_string()
    } else if row_count > events.len() {
        "NOT reconciled (DB ahead of JSONL; backfill will not remove DB rows — operator prune/clear to reconcile)".to_string()
    } else {
        "NOT reconciled (counts match, token sums differ; backfill will not rewrite existing rows)"
            .to_string()
    };
    format!(
        "activity db: sqlite {} {} reads sqlite-primary (JSONL fallback/rollback) \
         rows {rows} jsonl {} corrupt {corrupt} backups {} {}; \
         retention details 30d/newest {DETAIL_MAX_ROWS}, ledger operator-prune both stores",
        rusqlite::version(),
        file.display(),
        events.len(),
        probe.backup_count(),
        reconciliation
    )
}
