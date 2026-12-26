use super::RECENT_CAP;
use super::db::{daily_payload, rfc3339_ms};
use super::jsonl::go_marshal;
use super::types::DayBucket;
use super::tz::month_key_of;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::PathBuf;

use super::store::Store;
use super::types::Event;
use std::io::Write as _;

impl Store {
    /// Wipe all activity (memory and disk) and reset the id
    ///
    /// Order (A1 blocker fix): the SQLite delete runs FIRST in
    /// one transaction (`usageHistory` + `requestDetails` +
    /// `usageDaily`); on failure (e.g. locked DB) this aborts
    /// before touching memory or JSONL, so counts/JSONL stay
    /// intact and a retry after unlock succeeds. Only after
    /// the DB commit are JSONL/rollups removed; a removal
    /// failure then reports `Err` honestly (JSONL ahead, next
    /// open backfills — never a silent success).
    ///
    /// # Errors
    /// The DB delete error, or the JSONL remove error.
    pub fn clear(&mut self) -> std::io::Result<()> {
        if let Some(conn) = &mut self.db {
            let deleted = (|| -> rusqlite::Result<()> {
                let tx = conn.transaction()?;
                tx.execute("DELETE FROM usageHistory", [])?;
                tx.execute("DELETE FROM requestDetails", [])?;
                tx.execute("DELETE FROM usageDaily", [])?;
                tx.commit()
            })();
            if let Err(error) = deleted {
                self.db_write_failures += 1;
                tracing::warn!(%error, "activity db clear failed; JSONL untouched");
                return Err(std::io::Error::other(format!(
                    "activity db clear failed: {error}"
                )));
            }
        }
        self.recent.clear();
        self.days.clear();
        self.dirty_months.clear();
        self.next_id = 1;
        // Remove JSONL/rollups only; the DB file stays (emptied
        // above) so dual-write continues without a re-backfill.
        let mut result = Ok(());
        for file in self
            .list_files("events-", ".jsonl")
            .into_iter()
            .chain(self.list_files("usage-", ".json"))
        {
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

    /// Merge backup events, deduping by id; `replace` wipes
    /// first. Returns how many were accepted.
    ///
    /// Order/atomicity (A1 audit): `replace` goes through
    /// [`Self::clear`], so a locked DB aborts the import
    /// before any JSONL/memory change (counts unchanged,
    /// retry after unlock succeeds). Accepted events append
    /// to JSONL first (append failure aborts before DB/memory
    /// apply; partial appends dedupe by id on retry), then
    /// rollups/recent apply and each event mirrors to SQLite
    /// (a mirror failure marks the DB lagging and backfills
    /// on next open — JSONL is the record, never lost).
    ///
    /// # Errors
    /// The clear error on `replace`, or a JSONL append error.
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
        let mut by_month: BTreeMap<String, Vec<String>> = BTreeMap::new();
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
            let month = month_key_of(&self.tz, materialized.timestamp);
            if let Some(line) = go_marshal(&materialized) {
                by_month.entry(month).or_default().push(line);
            }
            if materialized.id >= next_id {
                next_id = materialized.id + 1;
            }
            accepted.push(materialized);
        }
        // JSONL append before any memory/DB apply.
        for (month, lines) in &by_month {
            std::fs::create_dir_all(&self.activity_dir)
                .map_err(|error| format!("activity import mkdir failed: {error}"))?;
            let mut options = std::fs::OpenOptions::new();
            options.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            let mut handle = options
                .open(self.events_file(month))
                .map_err(|error| format!("activity import append failed: {error}"))?;
            for line in lines {
                writeln!(handle, "{line}")
                    .map_err(|error| format!("activity import append failed: {error}"))?;
            }
        }
        self.next_id = next_id;
        for event in &accepted {
            self.add_to_rollup(event);
        }
        for event in &accepted {
            self.db_insert(event);
        }
        let count = i64::try_from(accepted.len()).unwrap_or(i64::MAX);
        if !accepted.is_empty() {
            self.recent.extend(accepted);
            self.recent.sort_by_key(|event| event.id);
            if self.recent.len() > RECENT_CAP {
                self.recent = self.recent.split_off(self.recent.len() - RECENT_CAP);
            }
            self.save_rollups();
        }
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

    /// Stage kept month files as `<file>.prune-tmp` beside
    /// their targets (non-destructive; renamed over only
    /// after the DB prune commits).
    fn stage_prune_files(
        &self,
        by_month: &BTreeMap<String, Vec<String>>,
    ) -> Result<Vec<(PathBuf, PathBuf)>, String> {
        std::fs::create_dir_all(&self.activity_dir)
            .map_err(|error| format!("activity prune staging failed: {error}"))?;
        let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (month, lines) in by_month {
            let target = self.events_file(month);
            let tmp = PathBuf::from(format!("{}.prune-tmp", target.display()));
            let mut options = std::fs::OpenOptions::new();
            options.create(true).write(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                options.mode(0o600);
            }
            let write = (|| -> Result<(), String> {
                let mut handle = options
                    .open(&tmp)
                    .map_err(|error| format!("activity prune staging failed: {error}"))?;
                for line in lines {
                    writeln!(handle, "{line}")
                        .map_err(|error| format!("activity prune staging failed: {error}"))?;
                }
                Ok(())
            })();
            if let Err(error) = write {
                let _ = std::fs::remove_file(&tmp);
                for (done, _) in &staged {
                    let _ = std::fs::remove_file(done);
                }
                return Err(error);
            }
            staged.push((tmp, target));
        }
        Ok(staged)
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
            return Ok(());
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
            tracing::warn!(%error, "activity db prune failed; JSONL untouched");
            return Err(format!("activity db prune failed: {error}"));
        }
        Ok(())
    }

    /// Prune events older than `cutoff_ms` (database
    /// prune/prune-usage): bounds BOTH stores, rebuilds
    /// rollups and the recent ring. `dry_run` only counts.
    /// Returns `(pruned, carried_tokens)` where carried is
    /// the pruned input+output token total.
    ///
    /// Order/atomicity (A1 blocker fix): kept month files are
    /// staged to temp files first (non-destructive), then the
    /// SQLite delete runs in ONE transaction
    /// (`usageHistory` + `requestDetails` + `usageDaily`,
    /// kept daily rows re-upserted in the same tx). A DB
    /// failure (e.g. locked) aborts before any JSONL/memory
    /// change — JSONL intact, counts unchanged, caller
    /// reports `success: false`, retry after unlock succeeds.
    /// Only after the DB commit are staged files renamed over
    /// the month files and obsolete files removed; a failure
    /// there also reports `Err` (JSONL ahead, next open
    /// backfills) rather than the old silent success that let
    /// pruned rows resurrect from a DB that was never pruned.
    ///
    /// # Errors
    /// Staging, DB delete, or JSONL rename/remove failure.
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
        // Kept rollups + month lines, computed without
        // mutating memory (a DB abort leaves counts unchanged).
        let mut kept_days: BTreeMap<String, DayBucket> = BTreeMap::new();
        let mut by_month: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for event in &kept {
            Self::rollup_add(&mut kept_days, &self.tz, event);
            if let Some(line) = go_marshal(event) {
                by_month
                    .entry(month_key_of(&self.tz, event.timestamp))
                    .or_default()
                    .push(line);
            }
        }
        // Stage kept month files beside their targets, then
        // the SQLite delete FIRST in one transaction; either
        // failure leaves JSONL/memory untouched.
        let staged = self.stage_prune_files(&by_month)?;
        if let Err(error) = self.db_prune_tx(cutoff_ms, &kept_days) {
            for (tmp, _) in &staged {
                let _ = std::fs::remove_file(tmp);
            }
            return Err(error);
        }
        // DB committed: swap staged files in, drop obsolete
        // month/rollup files, then apply memory state.
        let mut result: Result<(), String> = Ok(());
        let kept_targets: BTreeSet<PathBuf> =
            staged.iter().map(|(_, target)| target.clone()).collect();
        for (tmp, target) in &staged {
            if let Err(error) = std::fs::rename(tmp, target) {
                result = Err(format!("activity prune JSONL swap failed: {error}"));
            }
        }
        for file in self.list_files("events-", ".jsonl") {
            if !kept_targets.contains(&file)
                && let Err(error) = std::fs::remove_file(&file)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                result = Err(format!("activity prune JSONL remove failed: {error}"));
            }
        }
        for file in self.list_files("usage-", ".json") {
            if let Err(error) = std::fs::remove_file(&file)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                result = Err(format!("activity prune rollup remove failed: {error}"));
            }
        }
        self.days = kept_days;
        self.dirty_months = by_month.keys().cloned().collect();
        self.recent = kept;
        if self.recent.len() > RECENT_CAP {
            self.recent = self.recent.split_off(self.recent.len() - RECENT_CAP);
        }
        self.save_rollups();
        result?;
        Ok((pruned.len(), carried))
    }
}
