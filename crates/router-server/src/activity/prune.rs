use super::RECENT_CAP;
use super::db::{daily_payload, insert_event_db, rfc3339_ms, used_bytes};
use super::types::DayBucket;
use super::tz::month_key_of;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

use super::store::Store;
use super::types::Event;

/// Outcome of one manual detail prune
/// (`POST /api/settings/database/prune`): rows removed
/// (or that would be removed, dry-run) split by bound.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DetailPruneReport {
    pub pruned: usize,
    pub by_age: usize,
    pub by_count: usize,
    pub by_size: usize,
    /// A `maxStorageMb` cap is set and used bytes still
    /// exceed it with no detail rows left to give
    /// (ledger is never size-pruned; vacuum/ledger
    /// prune is the operator's next step).
    pub over_storage_cap: bool,
}

/// Size leg of [`Store::prune_details`]: oldest detail
/// rows until used bytes fit `maxStorageMb` (dry-run:
/// payload-length estimate). Ledger never touched.
fn prune_details_size(
    conn: &rusqlite::Connection,
    max_storage_mb: i64,
    cutoff: &str,
    dry_run: bool,
    report: &mut DetailPruneReport,
) -> rusqlite::Result<()> {
    // Used-bytes cap: details first, ledger never.
    if max_storage_mb > 0 {
        let cap = max_storage_mb.saturating_mul(1024 * 1024);
        if dry_run {
            // Age/count victims already free their
            // payloads; only the rest is size work.
            let freed_age: i64 = conn.query_row(
                "SELECT COALESCE(SUM(LENGTH(data)),0) FROM requestDetails \
             WHERE timestamp < ?1",
                rusqlite::params![cutoff],
                |r| r.get(0),
            )?;
            let freed_count: i64 = conn.query_row(
                "SELECT COALESCE(SUM(LENGTH(data)),0) FROM requestDetails \
             WHERE id IN (SELECT id FROM requestDetails \
              WHERE timestamp >= ?1 \
              ORDER BY timestamp ASC, CAST(id AS INTEGER) ASC LIMIT ?2)",
                rusqlite::params![cutoff, i64::try_from(report.by_count).unwrap_or(i64::MAX)],
                |r| r.get(0),
            )?;
            let excess = used_bytes(conn)? - cap - freed_age - freed_count;
            if excess > 0 {
                // Estimate: oldest remaining payloads
                // (skipping age/count victims) whose
                // lengths cover the excess.
                let skip = i64::try_from(report.by_count).unwrap_or(i64::MAX);
                let mut stmt = conn.prepare(
                    "SELECT LENGTH(data) FROM requestDetails \
                 WHERE timestamp >= ?1 \
                 ORDER BY timestamp ASC, CAST(id AS INTEGER) ASC LIMIT -1 OFFSET ?2",
                )?;
                let lengths =
                    stmt.query_map(rusqlite::params![cutoff, skip], |r| r.get::<_, i64>(0))?;
                let mut covered = 0_i64;
                for length in lengths {
                    if covered >= excess {
                        break;
                    }
                    covered = covered.saturating_add(length?);
                    report.by_size += 1;
                }
                report.over_storage_cap = covered < excess;
            }
        } else {
            while used_bytes(conn)? > cap {
                let n = conn.execute(
                    "DELETE FROM requestDetails WHERE id IN \
                 (SELECT id FROM requestDetails \
                  ORDER BY timestamp ASC, CAST(id AS INTEGER) ASC LIMIT 250)",
                    [],
                )?;
                if n == 0 {
                    break;
                }
                report.by_size += n;
            }
            report.over_storage_cap = used_bytes(conn)? > cap;
        }
    }
    Ok(())
}

impl Store {
    /// Wipe all activity (DB + memory + rollup files) and
    /// reset the id sequence. Migrated JSONL files
    /// (`.jsonl.migrated`) are operator data and stay; they
    /// are never re-read, so nothing resurrects on restart.
    ///
    /// The SQLite delete runs in one transaction
    /// (`usageHistory` + `requestDetails` + `usageDaily`);
    /// on failure (e.g. locked DB, or the DB error state)
    /// this aborts before touching memory, so counts stay
    /// intact and a retry after repair succeeds.
    ///
    /// # Errors
    /// The DB delete error, or the rollup remove error.
    pub fn clear(&mut self) -> std::io::Result<()> {
        let Some(conn) = &mut self.db else {
            return Err(std::io::Error::other(
                "activity db unavailable; clear aborted",
            ));
        };
        let deleted = (|| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM usageHistory", [])?;
            tx.execute("DELETE FROM requestDetails", [])?;
            tx.execute("DELETE FROM usageDaily", [])?;
            tx.commit()
        })();
        if let Err(error) = deleted {
            self.db_write_failures += 1;
            tracing::warn!(%error, "activity db clear failed; memory untouched");
            return Err(std::io::Error::other(format!(
                "activity db clear failed: {error}"
            )));
        }
        self.recent.clear();
        self.capture_dropped.clear();
        self.days.clear();
        self.dirty_months.clear();
        self.next_id = 1;
        let mut result = Ok(());
        for file in self.list_files("usage-", ".json") {
            if let Err(error) = std::fs::remove_file(&file) {
                result = Err(error);
            }
        }
        let _ = std::fs::create_dir_all(&self.dir);
        match result {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Go os.RemoveAll on a missing path is nil.
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    /// Merge backup events into SQLite, deduping by id;
    /// `replace` wipes first. Returns how many were accepted.
    ///
    /// Atomicity: accepted events insert in ONE transaction
    /// (history + detail + rebuilt daily buckets); a failure
    /// (locked DB, DB error state) aborts before any
    /// memory/rollup change, so counts stay unchanged and a
    /// retry after repair succeeds. `replace` goes through
    /// [`Self::clear`] first with the same guarantee.
    ///
    /// # Errors
    /// The clear error on `replace`, or the DB insert error.
    pub fn import_events(&mut self, incoming: Vec<Event>, replace: bool) -> Result<i64, String> {
        let valid: Vec<Event> = incoming
            .into_iter()
            .filter(|event| event.status == "ok" || event.status == "error")
            .collect();
        if replace {
            self.clear().map_err(|error| error.to_string())?;
        }
        let mut seen: BTreeSet<i64> = self.get_all_events().into_iter().map(|e| e.id).collect();
        let mut next_id = self.next_id;
        let mut accepted: Vec<Event> = Vec::new();
        for event in valid {
            let mut id = event.id;
            if id == 0 {
                id = next_id;
                next_id += 1;
            }
            if seen.contains(&id) {
                continue;
            }
            seen.insert(id);
            let mut materialized = event;
            super::redact::redact_event(&mut materialized);
            materialized.id = id;
            if materialized.cached_tokens == Some(0) {
                materialized.cached_tokens = None; // Number(...) || undefined
            }
            if materialized.id >= next_id {
                next_id = materialized.id + 1;
            }
            accepted.push(materialized);
        }
        if accepted.is_empty() {
            return Ok(0);
        }
        // Rollups computed on a clone; memory swaps only
        // after the DB transaction commits.
        let mut new_days = self.days.clone();
        for event in &accepted {
            Self::rollup_add(&mut new_days, &self.tz, event);
        }
        let affected_days: BTreeSet<String> = accepted
            .iter()
            .map(|event| super::tz::day_key_of(&self.tz, event.timestamp))
            .collect();
        let Some(conn) = &mut self.db else {
            self.db_write_failures += 1;
            return Err("activity db unavailable; import aborted".to_string());
        };
        let inserted = (|| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            for event in &accepted {
                insert_event_db(&tx, event, true)?;
            }
            for day in &affected_days {
                if let Some(bucket) = new_days.get(day) {
                    tx.execute(
                        "INSERT INTO usageDaily(dateKey,data) VALUES(?1,?2) \
                         ON CONFLICT(dateKey) DO UPDATE SET data=excluded.data",
                        rusqlite::params![day, daily_payload(bucket)],
                    )?;
                }
            }
            tx.commit()
        })();
        if let Err(error) = inserted {
            self.db_write_failures += 1;
            tracing::warn!(%error, "activity db import failed; memory untouched");
            return Err(format!("activity db import failed: {error}"));
        }
        self.next_id = next_id;
        self.days = new_days;
        for event in &accepted {
            self.dirty_months
                .insert(month_key_of(&self.tz, event.timestamp));
        }
        let count = i64::try_from(accepted.len()).unwrap_or(i64::MAX);
        self.recent.extend(accepted.into_iter().map(|mut event| {
            event.strip_payloads();
            event
        }));
        self.recent.sort_by_key(|event| event.id);
        if self.recent.len() > RECENT_CAP {
            self.recent = self.recent.split_off(self.recent.len() - RECENT_CAP);
        }
        self.save_rollups();
        // An import can land far over the cap; prune a chunk
        // now (backlog drains on open/record) instead of
        // leaving the store over-cap until the 6h pass.
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
        self.retention_pass(now_ms);
        Ok(count)
    }

    /// `(count, oldest_ms, newest_ms)` over every persisted
    /// event (database stats).
    #[must_use]
    pub fn inventory(&self) -> (usize, Option<i64>, Option<i64>) {
        let events = self.get_all_events();
        (
            events.len(),
            events.iter().map(|event| event.timestamp).min(),
            events.iter().map(|event| event.timestamp).max(),
        )
    }

    /// SQLite prune delete in ONE transaction:
    /// `usageHistory` + `requestDetails` before the cutoff,
    /// `usageDaily` rebuilt from the kept set (a plain
    /// dateKey < cutoff-day delete left the cutoff day's row
    /// behind when no event that day was kept).
    fn db_prune_tx(
        &mut self,
        cutoff_ms: i64,
        kept_days: &BTreeMap<String, DayBucket>,
    ) -> Result<(), String> {
        let Some(conn) = &mut self.db else {
            return Err("activity db unavailable; prune aborted".to_string());
        };
        let cutoff_text = rfc3339_ms(cutoff_ms);
        let deleted = (|| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            tx.execute(
                "DELETE FROM usageHistory WHERE timestamp < ?1",
                rusqlite::params![cutoff_text],
            )?;
            tx.execute(
                "DELETE FROM requestDetails WHERE timestamp < ?1",
                rusqlite::params![cutoff_text],
            )?;
            tx.execute("DELETE FROM usageDaily", [])?;
            for (day, bucket) in kept_days {
                let data = daily_payload(bucket);
                tx.execute(
                    "INSERT INTO usageDaily(dateKey,data) VALUES(?1,?2) \
                     ON CONFLICT(dateKey) DO UPDATE SET data=excluded.data",
                    rusqlite::params![day, data],
                )?;
            }
            tx.commit()
        })();
        if let Err(error) = deleted {
            self.db_write_failures += 1;
            tracing::warn!(%error, "activity db prune failed; memory untouched");
            return Err(format!("activity db prune failed: {error}"));
        }
        Ok(())
    }

    /// Compact after a manual delete (`VACUUM` + truncating
    /// WAL checkpoint). A bare `DELETE` in WAL mode only
    /// appends frames to the `-wal` sidecar and moves the
    /// freed pages to the freelist, so the on-disk total
    /// grows instead of shrinking until this runs.
    fn compact_after_manual_delete(&mut self, deleted: usize, what: &str) -> Result<(), String> {
        if deleted == 0 {
            return Ok(());
        }
        if self.vacuum_db().2 {
            Ok(())
        } else {
            Err(format!(
                "deleted {deleted} {what} record(s) but compaction failed; \
                 run Compact Database (VACUUM) to reclaim the space"
            ))
        }
    }

    /// Clean request logs: delete every detail row,
    /// ledger untouched, then compact. Returns rows removed.
    ///
    /// # Errors
    /// DB unavailable, delete fails, or compaction fails
    /// after the delete (named as such).
    pub fn clear_details(&mut self) -> Result<usize, String> {
        let Some(conn) = &self.db else {
            return Err("activity db unavailable; clear aborted".to_string());
        };
        let cleared = conn
            .execute("DELETE FROM requestDetails", [])
            .map_err(|e| format!("activity db clear failed: {e}"))?;
        // Operator clean wins over any pending resurrect.
        self.capture_dropped.clear();
        self.compact_after_manual_delete(cleared, "request log")?;
        Ok(cleared)
    }

    /// Manual detail prune enforcing the persisted
    /// retention settings exactly as normalized
    /// (`retentionDays` / `maxStorageMb` `0` = that bound
    /// off; `maxRequestRecords` is always 1..=1000, `0`
    /// heals to the 1000 hard maximum): oldest
    /// `requestDetails` rows go
    /// by age, then count, then used-bytes cap. The
    /// usage ledger is untouched (its own prune-usage
    /// endpoint owns it). Unlike the chunked automatic
    /// retention pass this drains fully — the operator
    /// asked. `dry_run` counts only; the size leg is
    /// then an estimate from detail payload lengths.
    ///
    /// # Errors
    /// The DB is unavailable or a delete fails; counts
    /// then report nothing pruned.
    pub fn prune_details(
        &mut self,
        now_ms: i64,
        dry_run: bool,
    ) -> Result<DetailPruneReport, String> {
        // A settings save must apply to this prune, not
        // the throttled record-path refresh.
        self.retention_checked_ms = 0;
        self.refresh_retention(now_ms);
        let settings = self.retention.clone();
        let Some(conn) = &self.db else {
            return Err("activity db unavailable; prune aborted".to_string());
        };
        let cutoff = if settings.retention_days > 0 {
            rfc3339_ms(now_ms.saturating_sub(settings.retention_days.saturating_mul(86_400_000)))
        } else {
            String::new() // every timestamp >= "" remains
        };
        let outcome = (|| -> rusqlite::Result<DetailPruneReport> {
            let mut report = DetailPruneReport::default();
            // Age bound.
            if settings.retention_days > 0 {
                if dry_run {
                    let n: i64 = conn.query_row(
                        "SELECT COUNT(*) FROM requestDetails WHERE timestamp < ?1",
                        rusqlite::params![cutoff],
                        |r| r.get(0),
                    )?;
                    report.by_age = usize::try_from(n).unwrap_or(0);
                } else {
                    report.by_age = conn.execute(
                        "DELETE FROM requestDetails WHERE timestamp < ?1",
                        rusqlite::params![cutoff],
                    )?;
                }
            }
            // Row-count bound over what age left (always
            // set: 1..=1000 after normalization).
            {
                let total: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM requestDetails WHERE timestamp >= ?1",
                    rusqlite::params![cutoff],
                    |r| r.get(0),
                )?;
                let overflow = (total - settings.max_rows).max(0);
                if overflow > 0 {
                    if dry_run {
                        report.by_count = usize::try_from(overflow).unwrap_or(0);
                    } else {
                        report.by_count = conn.execute(
                            "DELETE FROM requestDetails WHERE id IN \
                             (SELECT id FROM requestDetails \
                              ORDER BY timestamp ASC, CAST(id AS INTEGER) ASC LIMIT ?1)",
                            rusqlite::params![overflow],
                        )?;
                    }
                }
            }
            prune_details_size(conn, settings.max_storage_mb, &cutoff, dry_run, &mut report)?;
            report.pruned = report.by_age + report.by_count + report.by_size;
            Ok(report)
        })();
        match outcome {
            Ok(report) => {
                if !dry_run {
                    self.capture_dropped.clear();
                    self.last_pruned = report.pruned;
                    self.last_retention_ms = now_ms;
                    // Manual prune compacts: delete-only
                    // would grow the WAL and leave the
                    // freed pages in the file.
                    self.compact_after_manual_delete(report.pruned, "request log")?;
                }
                Ok(report)
            }
            Err(error) => {
                self.db_write_failures += 1;
                tracing::warn!(%error, "activity detail prune failed");
                Err(format!("activity detail prune failed: {error}"))
            }
        }
    }

    /// Prune events older than `cutoff_ms` (database
    /// prune/prune-usage): bounds the DB, rebuilds rollups
    /// and the recent ring. `dry_run` only counts. Returns
    /// `(pruned, carried_tokens)` where carried is the
    /// pruned input+output token total.
    ///
    /// Atomicity: the SQLite delete runs in ONE transaction
    /// first; a failure (locked DB, DB error state) aborts
    /// before any memory/rollup change — counts unchanged,
    /// caller reports `success: false`, retry after repair
    /// succeeds. Migrated JSONL files are never re-read, so
    /// pruned rows cannot resurrect on restart.
    ///
    /// # Errors
    /// The DB delete or rollup remove failure.
    pub fn prune_before(&mut self, cutoff_ms: i64, dry_run: bool) -> Result<(usize, i64), String> {
        let events = self.get_all_events();
        let (kept, pruned): (Vec<Event>, Vec<Event>) = events
            .into_iter()
            .partition(|event| event.timestamp >= cutoff_ms);
        let carried: i64 = pruned
            .iter()
            .map(|event| event.input_tokens.saturating_add(event.output_tokens))
            .sum();
        if dry_run || pruned.is_empty() {
            return Ok((pruned.len(), carried));
        }
        let mut kept_days: BTreeMap<String, DayBucket> = BTreeMap::new();
        let mut kept_months: BTreeSet<String> = BTreeSet::new();
        for event in &kept {
            Self::rollup_add(&mut kept_days, &self.tz, event);
            kept_months.insert(month_key_of(&self.tz, event.timestamp));
        }
        self.db_prune_tx(cutoff_ms, &kept_days)?;
        // DB committed: drop stale rollup files, apply memory.
        let mut result: Result<(), String> = Ok(());
        for file in self.list_files("usage-", ".json") {
            if let Err(error) = std::fs::remove_file(&file)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                result = Err(format!("activity prune rollup remove failed: {error}"));
            }
        }
        self.capture_dropped.clear();
        self.days = kept_days;
        self.dirty_months = kept_months;
        self.recent = kept;
        if self.recent.len() > RECENT_CAP {
            self.recent = self.recent.split_off(self.recent.len() - RECENT_CAP);
        }
        self.save_rollups();
        result?;
        // Manual usage prune compacts (VACUUM + WAL
        // truncate): the delete transaction alone appends
        // WAL frames and freelist pages, so the database
        // file total grew (device: 111 MB -> 115 MB)
        // instead of shrinking.
        self.compact_after_manual_delete(pruned.len(), "usage history")?;
        Ok((pruned.len(), carried))
    }
}
