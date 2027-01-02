use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::jsonl::go_marshal;
use super::store::{DbReport, Store};
use super::types::{DayBucket, Event};
use super::tz::{civil_from_days, day_key_of, days_from_civil};
use super::{
    DB_BUSY_TIMEOUT_MS, DB_INIT_BUSY_TIMEOUT_MS, PAYLOAD_VERSION, RETENTION_CHUNK,
    RETENTION_INTERVAL_MS,
};

impl Store {
    pub(super) fn db_file(&self) -> PathBuf {
        self.activity_dir.join("activity.sqlite3")
    }

    /// Open/create the SQLite store and run the one-time
    /// JSONL migration (see [`Self::migrate_jsonl`]).
    /// Failure leaves an explicit error state
    /// (`db_state`/doctor) with the JSONL files untouched for
    /// manual recovery; there is no fallback store.
    /// Returns the boot ledger scan (rollup rebuild input),
    /// reused by `load_recent` so boot scans history once.
    pub(super) fn init_db(&mut self) -> Option<Vec<Event>> {
        if router_core::config::env::value("ROUTER_ACTIVITY_DB").is_some_and(|v| v == "off") {
            // J1: the JSONL rollback this knob selected no
            // longer exists. Honest no-op, never silent.
            tracing::warn!(
                "ROUTER_ACTIVITY_DB=off ignored: JSONL writer removed, sqlite is the only activity store"
            );
        }
        let _ = std::fs::create_dir_all(&self.activity_dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(
                &self.activity_dir,
                std::fs::Permissions::from_mode(0o700),
            );
        }
        let file = self.db_file();
        if !file.exists() {
            self.backup_jsonl();
        }
        let boot_rows = match open_activity_db(&file) {
            Ok(mut conn) => {
                // No startup PRAGMA quick_check: it scans
                // the whole payload DB before bind (tens of
                // seconds on device). A corrupt header fails
                // the schema batch in open_activity_db; mid-
                // file corruption surfaces as an explicit
                // error state on the boot ledger scan below.
                // `doctor` still runs quick_check.
                if let Err(error) = self.migrate_jsonl(&mut conn) {
                    tracing::warn!(%error, "activity db migration backfill failed; JSONL left in place");
                    self.db_state = format!("error: migration backfill failed: {error}");
                    chmod_db_files(&file);
                    return None;
                }
                // Bound the record-path lock stall (see
                // DB_BUSY_TIMEOUT_MS) now the store is about
                // to be shared under its mutex.
                match conn.execute_batch(&format!("PRAGMA busy_timeout={DB_BUSY_TIMEOUT_MS}")) {
                    Ok(()) => {
                        self.db = Some(conn);
                        self.db_state = "sqlite (only store, J1)".to_string();
                        // Rollups rebuild from the primary
                        // store so a lost/corrupt JSON rollup
                        // cannot skew stats; day keys stay
                        // local (no rebucket). This is the one
                        // boot ledger scan: load_recent reuses
                        // it instead of rescanning.
                        let boot_rows = match self.db.as_ref().map(read_db_events) {
                            Some(Ok(rows)) => {
                                self.days.clear();
                                self.dirty_months.clear();
                                for event in &rows {
                                    self.add_to_rollup(event);
                                }
                                self.dirty_months.clear();
                                Some(rows)
                            }
                            Some(Err(error)) => {
                                tracing::warn!(%error, "activity db boot scan failed; no fallback store");
                                self.db_state = format!(
                                    "error: corrupt db ({error}); activity unavailable until repaired"
                                );
                                self.db = None;
                                None
                            }
                            None => None,
                        };
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
                        // Drain an over-cap backlog fully at
                        // boot (hard detail cap is a product
                        // requirement; chunk-bounded passes).
                        if self.db.is_some() {
                            for _ in 0..1000 {
                                let (removed, backlog) = self.retention_pass(now);
                                if !backlog || removed == 0 {
                                    break;
                                }
                            }
                        }
                        boot_rows
                    }
                    Err(error) => {
                        tracing::warn!(%error, "activity db busy_timeout failed");
                        self.db_state = format!("error: busy_timeout failed: {error}");
                        None
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error, file = %file.display(), "activity db open failed; no fallback store");
                self.db_state = format!("error: {error}; activity unavailable until repaired");
                None
            }
        };
        chmod_db_files(&file);
        boot_rows
    }

    /// One-time JSONL migration: unmigrated month files
    /// (pre-J1 installs, fresh or with an existing DB) are
    /// backfilled idempotently in one transaction, reconciled
    /// (every scanned event present in the DB), then renamed
    /// `.jsonl.migrated` — never deleted, corrupt lines
    /// counted and preserved in the renamed file. After the
    /// rename no JSONL exists and none is ever written, so
    /// the migration cannot run again and prune/clear cannot
    /// resurrect. `usageDaily` rebuilds from the full DB so
    /// migrated and pre-existing rows bucket together.
    fn migrate_jsonl(&mut self, conn: &mut rusqlite::Connection) -> rusqlite::Result<()> {
        let month_files = self.list_files("events-", ".jsonl");
        // No JSONL to migrate (every boot after the first):
        // skip the full-ledger scan + usageDaily rewrite.
        // usageDaily is maintained on the record/prune
        // paths; rescanning here made boot O(history) three
        // times over (device bind delayed tens of seconds).
        if month_files.is_empty() {
            return Ok(());
        }
        let (events, corrupt) = self.scan_events();
        self.corrupt_lines.set(corrupt);
        backfill_db(conn, &events, &BTreeMap::new())?;
        let db_rows = read_db_events(conn).unwrap_or_default();
        let present: std::collections::BTreeSet<i64> = db_rows.iter().map(|row| row.id).collect();
        let mut rebuilt: BTreeMap<String, DayBucket> = BTreeMap::new();
        for row in &db_rows {
            Self::rollup_add(&mut rebuilt, &self.tz, row);
        }
        let daily = (|| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM usageDaily", [])?;
            for (day, bucket) in &rebuilt {
                tx.execute(
                    "INSERT INTO usageDaily(dateKey,data) VALUES(?1,?2)",
                    rusqlite::params![day, daily_payload(bucket)],
                )?;
            }
            tx.commit()
        })();
        if let Err(error) = daily {
            tracing::warn!(%error, "activity usageDaily rebuild failed");
        }
        if events.iter().all(|event| present.contains(&event.id)) {
            self.migrated_events = events.len();
            for month_file in &month_files {
                rename_migrated(month_file);
            }
            tracing::info!(
                migrated = events.len(),
                corrupt,
                "activity JSONL migrated to sqlite; month files renamed .migrated"
            );
        } else {
            tracing::warn!("activity JSONL migration not reconciled; month files left in place");
        }
        Ok(())
    }

    /// Numbered 0600 backups of the JSONL month files before
    /// first DB creation; retention bound = 3 newest per file.
    fn backup_jsonl(&self) {
        let dir = self.activity_dir.join("backups");
        for file in self.list_files("events-", ".jsonl") {
            let Some(name) = file.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if std::fs::create_dir_all(&dir).is_err() {
                return;
            }
            let mut n = 1;
            while dir.join(format!("{name}.bak{n}")).exists() {
                n += 1;
            }
            let dest = dir.join(format!("{name}.bak{n}"));
            if std::fs::copy(&file, &dest).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600));
                }
            }
            // Retention: keep the 3 newest numbered backups.
            let mut backups: Vec<PathBuf> = std::fs::read_dir(&dir).map_or_else(
                |_| Vec::new(),
                |entries| {
                    entries
                        .filter_map(Result::ok)
                        .map(|e| e.path())
                        .filter(|path| {
                            path.file_name().is_some_and(|f| {
                                f.to_string_lossy().starts_with(&format!("{name}.bak"))
                            })
                        })
                        .collect()
                },
            );
            backups.sort();
            while backups.len() > 3 {
                let _ = std::fs::remove_file(backups.remove(0));
            }
        }
    }

    pub(super) fn backup_count(&self) -> usize {
        std::fs::read_dir(self.activity_dir.join("backups"))
            .map_or(0, |entries| entries.filter_map(Result::ok).count())
    }

    /// Insert one event into SQLite; failure is logged and
    /// counted and blocks by at most [`DB_BUSY_TIMEOUT_MS`]
    /// under a locked DB. The event stays in the recent ring
    /// and rollups but is not persisted (insert-failure loss
    /// accepted-and-logged, per ledger: activity is
    /// observability, chat never blocks).
    pub(super) fn db_insert(&mut self, event: &Event, keep_detail: bool) {
        // One transaction per record (history+detail+daily):
        // three autocommit writes measured ~10x the JSONL-only
        // record cost; batched it is one WAL commit.
        let day = day_key_of(&self.tz, event.timestamp);
        let bucket = self.days.get(&day).cloned();
        if self.db.is_none() {
            self.db_write_failures += 1;
            tracing::warn!(
                failures = self.db_write_failures,
                "activity db unavailable; event not persisted"
            );
            return;
        }
        let Some(conn) = &mut self.db else { return };
        let result = (|| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            insert_event_db(&tx, event, keep_detail)?;
            if let Some(bucket) = bucket {
                let data = daily_payload(&bucket);
                tx.execute(
                    "INSERT INTO usageDaily(dateKey,data) VALUES(?1,?2) \
                     ON CONFLICT(dateKey) DO UPDATE SET data=excluded.data",
                    rusqlite::params![day, data],
                )?;
            }
            tx.commit()
        })();
        if let Err(error) = result {
            self.db_write_failures += 1;
            tracing::warn!(%error, failures = self.db_write_failures, "activity db insert failed");
        }
    }

    /// Detail-retention pass enforcing the persisted
    /// settings (`retentionDays` / `maxStorageMb` `0` =
    /// that bound off; `maxRequestRecords` always
    /// 1..=1000): drop oldest
    /// `requestDetails` rows by age, then by count, then by
    /// used-bytes cap. Bounded: at most
    /// [`RETENTION_CHUNK`] rows per pass, so the record path
    /// never stalls on a huge backlog — if rows remain over a
    /// bound the next pass is scheduled 60s out instead of
    /// 6h, and subsequent records drain the backlog in
    /// chunks. Fail-open (counted+logged); history reads
    /// come from `usageHistory`, so nothing bills or reads
    /// from the pruned rows, and the ledger itself is never
    /// auto-pruned here.
    /// Whether retained detail rows exceed the count or
    /// used-bytes cap right now (write-path trigger, so a
    /// size backlog drains on writes instead of waiting
    /// out the 6h pass). Fail-open: a query error reports
    /// not-over and the periodic pass still runs.
    pub(super) fn detail_over_cap(&self) -> bool {
        let Some(conn) = &self.db else {
            return false;
        };
        let over_count = conn
            .query_row("SELECT COUNT(*) FROM requestDetails", [], |r| {
                r.get::<_, i64>(0)
            })
            .is_ok_and(|total| total > self.retention.max_rows);
        if over_count {
            return true;
        }
        self.retention.max_storage_mb > 0
            && used_bytes(conn)
                .is_ok_and(|used| used > self.retention.max_storage_mb.saturating_mul(1024 * 1024))
            && conn
                .query_row("SELECT COUNT(*) FROM requestDetails", [], |r| {
                    r.get::<_, i64>(0)
                })
                .is_ok_and(|total| total > 0)
    }

    /// Returns `(removed, backlog)`: rows deleted this pass and
    /// whether detail rows still exceed a bound afterwards.
    /// Victim order is timestamp, then numeric id:
    /// `requestDetails.id` is TEXT, so a plain `id ASC`
    /// deletes lexically ("1000" before "999") and prunes
    /// newer rows while same-timestamp older rows survive.
    pub(super) fn retention_pass(&mut self, now_ms: i64) -> (usize, bool) {
        self.refresh_retention(now_ms);
        let settings = self.retention.clone();
        self.expire_capture_dropped(now_ms);
        let Some(conn) = &self.db else {
            self.last_retention_ms = now_ms;
            return (0, false);
        };
        let result = (|| -> rusqlite::Result<(usize, bool)> {
            let mut budget = RETENTION_CHUNK;
            let mut removed = 0_usize;
            let delete_oldest = |conn: &rusqlite::Connection,
                                 budget: &mut usize,
                                 removed: &mut usize,
                                 sql: &str,
                                 params: &[&dyn rusqlite::ToSql]|
             -> rusqlite::Result<()> {
                if *budget == 0 {
                    return Ok(());
                }
                let n = conn.execute(sql, params)?;
                *removed += n;
                *budget = budget.saturating_sub(n);
                Ok(())
            };
            // Age bound.
            if settings.retention_days > 0 {
                let cutoff = rfc3339_ms(
                    now_ms.saturating_sub(settings.retention_days.saturating_mul(86_400_000)),
                );
                let limit = i64::try_from(budget).unwrap_or(i64::MAX);
                delete_oldest(
                    conn,
                    &mut budget,
                    &mut removed,
                    "DELETE FROM requestDetails WHERE id IN \
                     (SELECT id FROM requestDetails WHERE timestamp < ?1 \
                      ORDER BY timestamp ASC, CAST(id AS INTEGER) ASC LIMIT ?2)",
                    &[&cutoff, &limit],
                )?;
            }
            // Row-count bound.
            if budget > 0 {
                let total: i64 =
                    conn.query_row("SELECT COUNT(*) FROM requestDetails", [], |r| r.get(0))?;
                let overflow = total - settings.max_rows;
                if overflow > 0 {
                    let limit = overflow.min(i64::try_from(budget).unwrap_or(i64::MAX));
                    delete_oldest(
                        conn,
                        &mut budget,
                        &mut removed,
                        "DELETE FROM requestDetails WHERE id IN \
                         (SELECT id FROM requestDetails \
                          ORDER BY timestamp ASC, CAST(id AS INTEGER) ASC LIMIT ?1)",
                        &[&limit],
                    )?;
                }
            }
            // Used-bytes cap: details first, ledger never.
            if settings.max_storage_mb > 0 {
                let cap = settings.max_storage_mb.saturating_mul(1024 * 1024);
                while budget > 0 && used_bytes(conn)? > cap {
                    let limit = i64::try_from(budget.min(250)).unwrap_or(i64::MAX);
                    let before = removed;
                    delete_oldest(
                        conn,
                        &mut budget,
                        &mut removed,
                        "DELETE FROM requestDetails WHERE id IN \
                         (SELECT id FROM requestDetails \
                          ORDER BY timestamp ASC, CAST(id AS INTEGER) ASC LIMIT ?1)",
                        &[&limit],
                    )?;
                    if removed == before {
                        break; // no details left; ledger kept
                    }
                }
            }
            let backlog = detail_backlog(conn, &settings, now_ms)?;
            Ok((removed, backlog))
        })();
        match result {
            Ok((removed, backlog)) => {
                self.last_pruned = removed;
                self.last_retention_ms = if backlog {
                    now_ms - RETENTION_INTERVAL_MS + 60_000
                } else {
                    now_ms
                };
                if removed > 0 {
                    tracing::info!(removed, backlog, "activity detail retention pruned");
                }
                (removed, backlog)
            }
            Err(error) => {
                self.last_retention_ms = now_ms;
                self.db_write_failures += 1;
                tracing::warn!(%error, "activity detail retention failed (fail-open)");
                (0, false)
            }
        }
    }

    /// Store snapshot: DB counts/sums plus the one-time
    /// migration report from this open. `reconciled` only
    /// when the DB is open (migration, if any, reconciled
    /// before the month files were renamed).
    #[must_use]
    pub fn db_report(&self) -> DbReport {
        let mut report = DbReport {
            state: self.db_state.clone(),
            path: self.db_file(),
            sqlite_version: rusqlite::version().to_string(),
            migrated_events: self.migrated_events,
            corrupt_lines: self.corrupt_lines.get(),
            backups: self.backup_count(),
            write_failures: self.db_write_failures,
            read_source: self.read_source().to_string(),
            size_bytes: file_len(&self.db_file()),
            wal_bytes: file_len(&PathBuf::from(format!("{}-wal", self.db_file().display()))),
            shm_bytes: file_len(&PathBuf::from(format!("{}-shm", self.db_file().display()))),
            rollup_bytes: self
                .list_files("usage-", ".json")
                .iter()
                .map(|file| file_len(file))
                .sum(),
            activity_dir_bytes: dir_len(&self.activity_dir),
            retention: self.retention.clone(),
            last_retention_ms: self.last_retention_ms,
            last_pruned: self.last_pruned,
            ..DbReport::default()
        };
        if let Some(conn) = &self.db {
            let row = conn.query_row(
                "SELECT (SELECT COUNT(*) FROM usageHistory), \
                        (SELECT COUNT(*) FROM requestDetails), \
                        (SELECT COUNT(*) FROM usageDaily), \
                        COALESCE((SELECT SUM(promptTokens) FROM usageHistory),0), \
                        COALESCE((SELECT SUM(completionTokens) FROM usageHistory),0), \
                        (SELECT freelist_count FROM pragma_freelist_count()), \
                        (SELECT page_size FROM pragma_page_size()), \
                        COALESCE((SELECT SUM(LENGTH(data) + \
                          LENGTH(COALESCE(requestPayload,'')) + \
                          LENGTH(COALESCE(responsePayload,'')) + \
                          LENGTH(COALESCE(clientRawRequestPayload,'')) + \
                          LENGTH(COALESCE(clientResponsePayload,'')) + \
                          LENGTH(COALESCE(providerRequestPayload,'')) + \
                          LENGTH(COALESCE(providerResponsePayload,''))) FROM requestDetails),0), \
                        COALESCE((SELECT SUM(LENGTH(COALESCE(tokens,'')) + \
                          LENGTH(COALESCE(meta,''))) FROM usageHistory),0), \
                        (SELECT MIN(timestamp) FROM usageHistory), \
                        (SELECT MAX(timestamp) FROM usageHistory), \
                        ((SELECT page_count FROM pragma_page_count()) - \
                         (SELECT freelist_count FROM pragma_freelist_count())) * \
                        (SELECT page_size FROM pragma_page_size())",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, i64>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, Option<String>>(10)?,
                        row.get::<_, i64>(11)?,
                    ))
                },
            );
            if let Ok((
                history,
                details,
                daily,
                input,
                output,
                freelist,
                page,
                detail_bytes,
                history_bytes,
                oldest,
                newest,
                used,
            )) = row
            {
                report.history_rows = history;
                report.detail_rows = details;
                report.daily_rows = daily;
                report.input_tokens = input;
                report.output_tokens = output;
                report.reclaimable_bytes =
                    u64::try_from(freelist.saturating_mul(page)).unwrap_or(0);
                report.detail_payload_bytes = u64::try_from(detail_bytes).unwrap_or(0);
                report.history_payload_bytes = u64::try_from(history_bytes).unwrap_or(0);
                report.oldest_ms = oldest.as_deref().and_then(parse_rfc3339_ms);
                report.newest_ms = newest.as_deref().and_then(parse_rfc3339_ms);
                report.used_bytes = u64::try_from(used).unwrap_or(0);
                report.over_storage_cap = report.retention.max_storage_mb > 0
                    && used > report.retention.max_storage_mb.saturating_mul(1024 * 1024);
                report.reconciled = true;
            }
        }
        report
    }

    /// Real `VACUUM` (Go `database_maintenance.go` parity)
    /// plus a truncating WAL checkpoint; returns
    /// `(size_bytes, reclaimable_bytes, ok)` after — a
    /// locked DB reports `ok: false`, never silent success.
    ///
    /// The checkpoint is load-bearing: in WAL mode the
    /// vacuumed pages land in the `-wal` sidecar, so
    /// without it the activity directory (what the
    /// database-size stat sums) keeps main + a WAL nearly
    /// the size of the compacted DB, and a delete-only
    /// prune actually grows the total by the WAL frames
    /// its transaction appended (freed pages stay in the
    /// main file as freelist until `VACUUM`).
    pub fn vacuum_db(&mut self) -> (u64, u64, bool) {
        let mut ok = true;
        if let Some(conn) = &self.db {
            let compacted = (|| -> Result<(), String> {
                conn.execute_batch("VACUUM").map_err(|e| e.to_string())?;
                // (busy, log_pages, checkpointed_pages):
                // busy != 0 means a reader kept the WAL
                // from truncating — not a completed compact.
                let busy: i64 = conn
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
                    .map_err(|e| e.to_string())?;
                if busy != 0 {
                    return Err("wal checkpoint busy; WAL not truncated".to_string());
                }
                Ok(())
            })();
            if let Err(error) = compacted {
                ok = false;
                self.db_write_failures += 1;
                tracing::warn!(%error, "activity db vacuum/checkpoint failed");
            }
            chmod_db_files(&self.db_file());
        }
        let report = self.db_report();
        (report.size_bytes, report.reclaimable_bytes, ok)
    }
}

/// Rename a migrated month file to `<name>.migrated`,
/// never overwriting an earlier migration (`<name>.migrated.1`
/// etc.) and never deleting operator data. Failure is
/// logged; the next open re-runs the idempotent migration
/// and retries the rename.
fn rename_migrated(file: &Path) {
    let mut dest = PathBuf::from(format!("{}.migrated", file.display()));
    let mut n = 1;
    while dest.exists() {
        dest = PathBuf::from(format!("{}.migrated.{n}", file.display()));
        n += 1;
    }
    if let Err(error) = std::fs::rename(file, &dest) {
        tracing::warn!(%error, file = %file.display(), "activity JSONL rename to .migrated failed");
    }
}

/// timestamp shape; history rows here use the same, stated
/// divergence from Go's second-precision history stamps).
pub(super) fn rfc3339_ms(ts_ms: i64) -> String {
    let days = ts_ms.div_euclid(86_400_000);
    let rem = ts_ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        (rem / 60_000) % 60,
        (rem / 1000) % 60,
        rem % 1000
    )
}

pub(super) fn chmod_db_files(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let path = PathBuf::from(format!("{}{suffix}", file.display()));
            if path.exists() {
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = file;
}

/// Whether detail rows still exceed the age/row/size bounds
/// after a bounded pass (backlog drains on later passes).
fn detail_backlog(
    conn: &rusqlite::Connection,
    settings: &super::observability::RetentionSettings,
    now_ms: i64,
) -> rusqlite::Result<bool> {
    {
        let total: i64 = conn.query_row("SELECT COUNT(*) FROM requestDetails", [], |r| r.get(0))?;
        if total > settings.max_rows {
            return Ok(true);
        }
        // Size backlog counts too: without it an over-cap
        // store whose age/count bounds are satisfied stops
        // draining after one chunk until the 6h pass.
        if settings.max_storage_mb > 0
            && total > 0
            && used_bytes(conn)? > settings.max_storage_mb.saturating_mul(1024 * 1024)
        {
            return Ok(true);
        }
    }
    if settings.retention_days > 0 {
        let cutoff =
            rfc3339_ms(now_ms.saturating_sub(settings.retention_days.saturating_mul(86_400_000)));
        let old: i64 = conn.query_row(
            "SELECT COUNT(*) FROM requestDetails WHERE timestamp < ?1",
            rusqlite::params![cutoff],
            |r| r.get(0),
        )?;
        return Ok(old > 0);
    }
    Ok(false)
}

/// Used DB bytes `(page_count - freelist) * page_size`:
/// what `maxStorageMb` is enforced against (file size only
/// shrinks on VACUUM; freed pages show as reclaimable).
pub(super) fn used_bytes(conn: &rusqlite::Connection) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT ((SELECT page_count FROM pragma_page_count()) - \
                 (SELECT freelist_count FROM pragma_freelist_count())) * \
                (SELECT page_size FROM pragma_page_size())",
        [],
        |row| row.get(0),
    )
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len())
}

fn dir_len(path: &Path) -> u64 {
    std::fs::read_dir(path).map_or(0, |entries| {
        entries
            .flatten()
            .map(|entry| {
                let path = entry.path();
                if path.is_dir() {
                    dir_len(&path)
                } else {
                    file_len(&path)
                }
            })
            .sum()
    })
}

/// Open the activity store with Go pragmas (`internal/db/client.go`:
/// WAL, synchronous NORMAL, cache -8000, `foreign_keys` ON;
/// single connection under the store mutex, so no pool).
/// `busy_timeout` starts at Go's 5000 for DDL/backfill, then
/// `init_db` drops it to [`DB_BUSY_TIMEOUT_MS`] for the
/// record path. Schema is additive-only, Go-named tables with
/// DDL-compatible columns; no settings/connections tables, so
/// this is not a full Go database — stated precisely.
pub(super) fn open_activity_db(file: &Path) -> rusqlite::Result<rusqlite::Connection> {
    let conn = rusqlite::Connection::open(file)?;
    conn.execute_batch(&format!(
        "PRAGMA journal_mode=WAL; \
         PRAGMA busy_timeout={DB_INIT_BUSY_TIMEOUT_MS}; \
         PRAGMA synchronous=NORMAL; \
         PRAGMA temp_store=MEMORY; \
         PRAGMA cache_size=-8000; \
         PRAGMA foreign_keys=ON; \
         CREATE TABLE IF NOT EXISTS usageHistory (\
           id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp TEXT NOT NULL, \
           provider TEXT, model TEXT, connectionId TEXT, apiKey TEXT, \
           endpoint TEXT, promptTokens INTEGER DEFAULT 0, \
           completionTokens INTEGER DEFAULT 0, cost REAL DEFAULT 0, \
           status TEXT, tokens TEXT, meta TEXT, \
           clientKey TEXT DEFAULT '', sessionTag TEXT DEFAULT '', \
           tags TEXT DEFAULT ''); \
         CREATE INDEX IF NOT EXISTS idx_uh_ts ON usageHistory(timestamp DESC); \
         CREATE INDEX IF NOT EXISTS idx_uh_model ON usageHistory(model); \
         CREATE INDEX IF NOT EXISTS idx_uh_analytics \
           ON usageHistory(timestamp,provider,model,status,promptTokens,completionTokens,cost); \
         CREATE TABLE IF NOT EXISTS usageDaily (\
           dateKey TEXT PRIMARY KEY, data TEXT NOT NULL); \
         CREATE TABLE IF NOT EXISTS requestDetails (\
           id TEXT PRIMARY KEY, timestamp TEXT NOT NULL, provider TEXT, \
           model TEXT, connectionId TEXT, status TEXT, data TEXT NOT NULL); \
         CREATE INDEX IF NOT EXISTS idx_rd_ts ON requestDetails(timestamp DESC); \
         CREATE INDEX IF NOT EXISTS idx_rd_provider ON requestDetails(provider); \
         CREATE INDEX IF NOT EXISTS idx_rd_model ON requestDetails(model); \
         CREATE INDEX IF NOT EXISTS idx_rd_ts_id ON requestDetails(timestamp,id); \
         CREATE INDEX IF NOT EXISTS idx_uh_ts_id ON usageHistory(timestamp,id);"
    ))?;
    // Detailed-log columns (additive migration): small
    // correlation/TTFT/chunk facts on the ledger row;
    // redacted bounded payloads on the retention-pruned
    // detail row, so detail pruning drops payloads while
    // usage history survives.
    for (table, column, decl) in [
        ("usageHistory", "correlationId", "TEXT DEFAULT ''"),
        ("usageHistory", "ttftMs", "INTEGER"),
        ("usageHistory", "streamChunks", "INTEGER"),
        ("requestDetails", "requestPayload", "TEXT DEFAULT ''"),
        ("requestDetails", "responsePayload", "TEXT DEFAULT ''"),
        (
            "requestDetails",
            "providerRequestPayload",
            "TEXT DEFAULT ''",
        ),
        (
            "requestDetails",
            "providerResponsePayload",
            "TEXT DEFAULT ''",
        ),
        (
            "requestDetails",
            "clientRawRequestPayload",
            "TEXT DEFAULT ''",
        ),
        ("requestDetails", "clientResponsePayload", "TEXT DEFAULT ''"),
    ] {
        ensure_column(&conn, table, column, decl)?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_uh_correlation \
         ON usageHistory(correlationId);",
    )?;
    Ok(conn)
}

fn has_column(conn: &rusqlite::Connection, table: &str, column: &str) -> bool {
    let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) else {
        return false;
    };
    let Ok(names) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
        return false;
    };
    names.flatten().any(|name| name == column)
}

fn ensure_column(
    conn: &rusqlite::Connection,
    table: &str,
    column: &str,
    decl: &str,
) -> rusqlite::Result<()> {
    if has_column(conn, table, column) {
        return Ok(());
    }
    conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}"))
}

/// `usageDaily.data` payload: the day bucket plus the `_v`
/// shape marker (see [`PAYLOAD_VERSION`]).
pub(super) fn daily_payload(bucket: &DayBucket) -> String {
    let mut value = serde_json::to_value(bucket).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(object) = value.as_object_mut() {
        object.insert("_v".to_string(), PAYLOAD_VERSION.into());
    }
    value.to_string()
}

/// One event into history+detail. Credential columns stay
/// empty; `tokens`/`meta` carry only counters and routing
/// labels. Redacted bounded payloads live only in the
/// detail row's payload columns (never duplicated into
/// `data`, never on the ledger), so retention pruning of
/// details drops them.
/// Ledger row always; diagnostic detail row when
/// `keep_detail` (every request outside `off` mode).
pub(super) fn insert_event_db(
    conn: &rusqlite::Connection,
    event: &Event,
    keep_detail: bool,
) -> rusqlite::Result<()> {
    let tokens = serde_json::json!({
        "_v": PAYLOAD_VERSION,
        "cachedTokens": event.cached_tokens,
        "cacheCreationTokens": event.cache_creation_tokens,
        "cacheCreation1hTokens": event.cache_creation_1h_tokens,
        "reasoningTokens": event.reasoning_tokens,
        "tokensSaved": event.tokens_saved,
        "rtkOriginalTokens": event.rtk_original_tokens,
    })
    .to_string();
    let meta = serde_json::json!({
        "_v": PAYLOAD_VERSION,
        "kind": event.kind,
        "requestedModel": event.requested_model,
        "durationMs": event.duration_ms,
        "statusCode": event.status_code,
        "finishReason": event.finish_reason,
        "toolCalls": event.tool_calls,
        "failoverFrom": event.failover_from,
        "client": event.client,
        "apiKeyId": event.api_key_id,
        "apiKeyName": event.api_key_name,
        "leg": event.leg,
        "rtkCategoryCounts": event.rtk_category_counts,
        "contextWindow": event.context_window,
        "maxOutputTokens": event.max_output_tokens,
        "effort": event.effort,
        "thinking": event.thinking,
        "upstreamError": event.upstream_error,
        "requestHeaders": event.request_headers,
        "responseHeaders": event.response_headers,
        "attemptIndex": event.attempt_index,
        "startedAtMs": event.started_at_ms,
        "providerRequestHeaders": event.provider_request_headers,
        "warpRouted": event.warp_routed,
        "egressKey": event.egress_key,
        "egressEpoch": event.egress_epoch,
        "resetAt": event.reset_at,
    })
    .to_string();
    let stamp = rfc3339_ms(event.timestamp);
    conn.execute(
        "INSERT OR IGNORE INTO usageHistory(id,timestamp,provider,model,connectionId,\
         apiKey,endpoint,promptTokens,completionTokens,cost,status,tokens,meta,\
         clientKey,sessionTag,tags,correlationId,ttftMs,streamChunks) \
         VALUES(?1,?2,?3,?4,?16,'',?5,?6,?7,?8,?9,?10,?11,?12,'','',?13,?14,?15)",
        rusqlite::params![
            event.id,
            stamp,
            event.upstream,
            event.model,
            event.kind,
            event.input_tokens,
            event.output_tokens,
            event.cost,
            event.status,
            tokens,
            meta,
            event.api_key_display,
            event.correlation_id,
            event.ttft_ms,
            event.stream_chunks,
            event.connection_id,
        ],
    )?;
    if !keep_detail {
        return Ok(());
    }
    // Payloads ride their own columns only; `data` keeps
    // the typed event minus payloads (no double storage).
    let mut detail_event = event.clone();
    detail_event.request_payload.clear();
    detail_event.response_payload.clear();
    detail_event.provider_request_payload.clear();
    detail_event.provider_response_payload.clear();
    detail_event.client_raw_request_payload.clear();
    detail_event.client_response_payload.clear();
    let data = go_marshal(&detail_event).unwrap_or_else(|| "{}".to_string());
    conn.execute(
        "INSERT INTO requestDetails(id,timestamp,provider,model,connectionId,status,data,\
         requestPayload,responsePayload,providerRequestPayload,providerResponsePayload,\
         clientRawRequestPayload,clientResponsePayload) \
         VALUES(?1,?2,?3,?4,?9,?5,?6,?7,?8,?10,?11,?12,?13) ON CONFLICT(id) DO NOTHING",
        rusqlite::params![
            event.id.to_string(),
            stamp,
            event.upstream,
            event.model,
            event.status,
            data,
            event.request_payload,
            event.response_payload,
            event.connection_id,
            event.provider_request_payload,
            event.provider_response_payload,
            event.client_raw_request_payload,
            event.client_response_payload,
        ],
    )?;
    Ok(())
}

/// Idempotent one-time migration backfill in one
/// transaction: existing rows are kept (`INSERT OR IGNORE` /
/// detail `DO NOTHING`, Go detail conflict semantics), so a
/// crash mid-migration rolls back and the next open resumes
/// to the same state before renaming the month files.
pub(super) fn backfill_db(
    conn: &mut rusqlite::Connection,
    events: &[Event],
    days: &BTreeMap<String, DayBucket>,
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for event in events {
        insert_event_db(&tx, event, true)?;
    }
    for (day, bucket) in days {
        let data = daily_payload(bucket);
        tx.execute(
            "INSERT INTO usageDaily(dateKey,data) VALUES(?1,?2) \
             ON CONFLICT(dateKey) DO UPDATE SET data=excluded.data",
            rusqlite::params![day, data],
        )?;
    }
    tx.commit()
}

/// Parse our RFC3339-millis stamp back to epoch ms.
pub(super) fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let num = |from: usize, len: usize| text.get(from..from + len)?.parse::<i64>().ok();
    let year = num(0, 4)?;
    let month = u32::try_from(num(5, 2)?).ok()?;
    let day = u32::try_from(num(8, 2)?).ok()?;
    let mut ms = days_from_civil(year, month, day) * 86_400_000
        + num(11, 2)? * 3_600_000
        + num(14, 2)? * 60_000
        + num(17, 2)? * 1000;
    if bytes.get(19) == Some(&b'.') {
        let frac: String = text[20..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if !frac.is_empty() {
            let scale = 10_i64.pow(u32::try_from(3usize.saturating_sub(frac.len())).unwrap_or(0));
            ms += frac.parse::<i64>().ok()? * scale;
        }
    }
    Some(ms)
}

/// Primary read: reconstruct every event from `usageHistory`
/// (columns + `tokens`/`meta` carry the event). No detail
/// JOIN: payloads are NULL in bulk reads anyway, and the
/// CAST join probed the payload table per ledger row on
/// every boot scan. Detail reads use the joined variant.
/// Pre-migration DBs (doctor's read-only open) select NULL
/// for the not-yet-added columns. Legacy rows heal on read
/// (Go `success`/`failed` statuses, epoch stamps, NULL
/// counters, unparseable `tokens`/`meta`); a row that still
/// cannot reconstruct is skipped with a warning naming its
/// id — one corrupt legacy row must never blank the whole
/// request log (Harry device: logs showed nothing at all).
pub(super) fn read_db_events(conn: &rusqlite::Connection) -> rusqlite::Result<Vec<Event>> {
    read_db_events_joined_where(conn, false, false, None)
}

/// One retained detail row WITH its payload stages, by
/// ledger id: the only payload-carrying read, so opening
/// one Request Logs detail never loads the whole store.
pub(super) fn read_db_detail_event(
    conn: &rusqlite::Connection,
    id: i64,
) -> rusqlite::Result<Option<Event>> {
    Ok(read_db_events_joined_where(conn, true, true, Some(id))?
        .into_iter()
        .next())
}

/// [`read_db_events`] with `details_only`: INNER JOIN so only
/// events whose `requestDetails` row still exists come back.
/// The request-log list/total must reflect retained detail
/// rows — reading the ledger instead kept pruned rows listed
/// (payload empty) and the total never fell to the cap.
pub(super) fn read_db_events_joined(
    conn: &rusqlite::Connection,
    details_only: bool,
    payloads: bool,
) -> rusqlite::Result<Vec<Event>> {
    read_db_events_joined_where(conn, details_only, payloads, None)
}

fn read_db_events_joined_where(
    conn: &rusqlite::Connection,
    details_only: bool,
    payloads: bool,
    only_id: Option<i64>,
) -> rusqlite::Result<Vec<Event>> {
    let col = |table: &str, column: &str, expr: &str| {
        if has_column(conn, table, column) {
            expr.to_string()
        } else {
            "NULL".to_string()
        }
    };
    // Payload stages only for the single-row detail read;
    // bulk reads select NULL so SQLite never materializes
    // megabytes per row for counters/list rows.
    let payload_col = |column: &str, expr: &str| {
        if payloads {
            col("requestDetails", column, expr)
        } else {
            "NULL".to_string()
        }
    };
    let join = if details_only {
        "INNER JOIN requestDetails d ON d.id = CAST(h.id AS TEXT) "
    } else if payloads {
        "LEFT JOIN requestDetails d ON d.id = CAST(h.id AS TEXT) "
    } else {
        ""
    };
    let where_id = if only_id.is_some() {
        "WHERE h.id = ?1 "
    } else {
        ""
    };
    let sql = format!(
        "SELECT h.id,h.timestamp,h.provider,h.model,h.endpoint,h.promptTokens,\
         h.completionTokens,h.cost,h.status,h.tokens,h.meta,h.clientKey,{},{},{},{},{},h.connectionId,{},{},{},{} \
         FROM usageHistory h \
         {join}{where_id}ORDER BY h.id ASC",
        col("usageHistory", "correlationId", "h.correlationId"),
        col("usageHistory", "ttftMs", "h.ttftMs"),
        col("usageHistory", "streamChunks", "h.streamChunks"),
        payload_col("requestPayload", "d.requestPayload"),
        payload_col("responsePayload", "d.responsePayload"),
        payload_col("providerRequestPayload", "d.providerRequestPayload"),
        payload_col("providerResponsePayload", "d.providerResponsePayload"),
        payload_col("clientRawRequestPayload", "d.clientRawRequestPayload"),
        payload_col("clientResponsePayload", "d.clientResponsePayload"),
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(only_id), |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, Option<i64>>(5)?,
            row.get::<_, Option<i64>>(6)?,
            row.get::<_, Option<f64>>(7)?,
            row.get::<_, Option<String>>(8)?,
            row.get::<_, Option<String>>(9)?,
            row.get::<_, Option<String>>(10)?,
            row.get::<_, Option<String>>(11)?,
            row.get::<_, Option<String>>(12)?,
            row.get::<_, Option<i64>>(13)?,
            row.get::<_, Option<i64>>(14)?,
            row.get::<_, Option<String>>(15)?,
            row.get::<_, Option<String>>(16)?,
            row.get::<_, Option<String>>(17)?,
            row.get::<_, Option<String>>(18)?,
            row.get::<_, Option<String>>(19)?,
            row.get::<_, Option<String>>(20)?,
            row.get::<_, Option<String>>(21)?,
        ))
    })?;
    let mut events = Vec::new();
    let mut skipped = 0_usize;
    for row in rows {
        let row = row?;
        let id = row.0;
        if let Ok(event) = event_from_history_row(row) {
            events.push(event);
        } else {
            skipped += 1;
            tracing::warn!(id, "skipping unparseable usageHistory row");
        }
    }
    if skipped > 0 {
        tracing::warn!(skipped, "usageHistory rows skipped on read");
    }
    Ok(events)
}

/// One `usageHistory` row as read by [`read_db_events`].
type HistoryRow = (
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<f64>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Reconstruct one event from its `usageHistory` row;
/// legacy fields heal, only an unparseable stamp errors.
fn json_opt(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

fn json_text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn json_headers(value: &Value, key: &str) -> BTreeMap<String, String> {
    value
        .get(key)
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

/// Legacy stamp: RFC3339 (ours/Go), else epoch millis or
/// seconds as bare digits.
fn parse_history_stamp(stamp: &str) -> Option<i64> {
    parse_rfc3339_ms(stamp).or_else(|| {
        stamp.trim().parse::<i64>().ok().map(|raw| {
            if raw.abs() < 100_000_000_000 {
                raw.saturating_mul(1000)
            } else {
                raw
            }
        })
    })
}

/// Go/detail vocabulary (`success`/`failed`) and ours
/// (`ok`/`error`) name the same two outcomes.
fn normalize_history_status(status: &str) -> String {
    match status.trim().to_ascii_lowercase().as_str() {
        "ok" | "success" | "succeeded" | "completed" | "" => "ok".to_string(),
        _ => "error".to_string(),
    }
}

/// Go/detail vocabulary (`success`/`failed`) and ours
/// (`ok`/`error`) name the same two outcomes; anything
/// else non-empty counts as an error row; empty is ok
/// only when no error text / failure code rode along.
fn history_status(raw_status: &str, meta: &Value) -> String {
    if raw_status.trim().is_empty()
        && (!json_text(meta, "upstreamError").is_empty()
            || json_opt(meta, "statusCode").is_some_and(|code| code >= 400))
    {
        "error".to_string()
    } else {
        normalize_history_status(raw_status)
    }
}

/// Unparseable stored JSON degrades to Null, never a lost row.
fn parse_json_or_null(raw: Option<&str>) -> Value {
    raw.and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or(Value::Null)
}

fn history_kind(meta: &Value, endpoint: Option<String>) -> String {
    let kind = json_text(meta, "kind");
    if kind.is_empty() {
        endpoint.unwrap_or_default()
    } else {
        kind
    }
}

fn event_from_history_row(row: HistoryRow) -> rusqlite::Result<Event> {
    let (
        id,
        stamp,
        provider,
        model,
        endpoint,
        input,
        output,
        cost,
        status,
        tokens,
        meta,
        client_key,
        correlation_id,
        ttft_ms,
        stream_chunks,
        request_payload,
        response_payload,
        connection_id,
        provider_request_payload,
        provider_response_payload,
        client_raw_request_payload,
        client_response_payload,
    ) = row;
    let invalid = || {
        rusqlite::Error::InvalidColumnType(
            0,
            "usageHistory row".to_string(),
            rusqlite::types::Type::Text,
        )
    };
    let timestamp =
        parse_history_stamp(stamp.as_deref().unwrap_or_default()).ok_or_else(invalid)?;
    // Unparseable counters/meta degrade to absent, never to a
    // lost row: the log line itself is the record.
    let tokens = parse_json_or_null(tokens.as_deref());
    let meta = parse_json_or_null(meta.as_deref());
    let (opt, text, headers_of) = (json_opt, json_text, json_headers);
    let status = history_status(status.as_deref().unwrap_or_default(), &meta);
    Ok(Event {
        id,
        timestamp,
        kind: history_kind(&meta, endpoint),
        model: model.unwrap_or_default(),
        requested_model: text(&meta, "requestedModel"),
        upstream: provider.unwrap_or_default(),
        connection_id: connection_id.unwrap_or_default(),
        input_tokens: input.unwrap_or(0),
        output_tokens: output.unwrap_or(0),
        cached_tokens: opt(&tokens, "cachedTokens"),
        cache_creation_tokens: opt(&tokens, "cacheCreationTokens"),
        cache_creation_1h_tokens: opt(&tokens, "cacheCreation1hTokens"),
        reasoning_tokens: opt(&tokens, "reasoningTokens"),
        cost: cost.unwrap_or(0.0),
        duration_ms: opt(&meta, "durationMs").unwrap_or(0),
        status,
        status_code: opt(&meta, "statusCode"),
        finish_reason: text(&meta, "finishReason"),
        tool_calls: opt(&meta, "toolCalls"),
        failover_from: text(&meta, "failoverFrom"),
        client: text(&meta, "client"),
        tokens_saved: opt(&tokens, "tokensSaved").unwrap_or(0),
        rtk_original_tokens: opt(&tokens, "rtkOriginalTokens").unwrap_or(0),
        rtk_category_counts: meta
            .get("rtkCategoryCounts")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default(),
        api_key_id: text(&meta, "apiKeyId"),
        api_key_name: text(&meta, "apiKeyName"),
        api_key_display: client_key.unwrap_or_default(),
        leg: meta.get("leg").and_then(Value::as_bool).unwrap_or(false),
        context_window: opt(&meta, "contextWindow"),
        max_output_tokens: opt(&meta, "maxOutputTokens"),
        effort: text(&meta, "effort"),
        thinking: text(&meta, "thinking"),
        upstream_error: text(&meta, "upstreamError"),
        request_headers: headers_of(&meta, "requestHeaders"),
        response_headers: headers_of(&meta, "responseHeaders"),
        correlation_id: correlation_id.unwrap_or_default(),
        ttft_ms,
        stream_chunks,
        request_payload: request_payload.unwrap_or_default(),
        response_payload: response_payload.unwrap_or_default(),
        attempt_index: opt(&meta, "attemptIndex").unwrap_or(0),
        started_at_ms: opt(&meta, "startedAtMs").unwrap_or(0),
        provider_request_payload: provider_request_payload.unwrap_or_default(),
        provider_response_payload: provider_response_payload.unwrap_or_default(),
        client_raw_request_payload: client_raw_request_payload.unwrap_or_default(),
        client_response_payload: client_response_payload.unwrap_or_default(),
        provider_request_headers: headers_of(&meta, "providerRequestHeaders"),
        warp_routed: meta
            .get("warpRouted")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        egress_key: text(&meta, "egressKey"),
        egress_epoch: opt(&meta, "egressEpoch"),
        reset_at: opt(&meta, "resetAt"),
    })
}
