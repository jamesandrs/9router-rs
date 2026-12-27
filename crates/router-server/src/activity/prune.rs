use super::RECENT_CAP;
use super::db::{daily_payload, insert_event_db, rfc3339_ms};
use super::types::DayBucket;
use super::tz::month_key_of;
use std::collections::BTreeMap;
use std::collections::BTreeSet;

use super::store::Store;
use super::types::Event;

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
                insert_event_db(&tx, event)?;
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
        self.recent.extend(accepted);
        self.recent.sort_by_key(|event| event.id);
        if self.recent.len() > RECENT_CAP {
            self.recent = self.recent.split_off(self.recent.len() - RECENT_CAP);
        }
        self.save_rollups();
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
        self.days = kept_days;
        self.dirty_months = kept_months;
        self.recent = kept;
        if self.recent.len() > RECENT_CAP {
            self.recent = self.recent.split_off(self.recent.len() - RECENT_CAP);
        }
        self.save_rollups();
        result?;
        Ok((pruned.len(), carried))
    }
}
