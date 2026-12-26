use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use super::jsonl::{go_marshal, write_json_atomic};
use super::types::{DayBucket, Event, InFlight, Input, MonthRollup};
use super::tz::{Tz, day_key_of, month_key_of};
use super::{RECENT_CAP, RETENTION_INTERVAL_MS};

/// The activity store (`activity.Store`). Not internally locked;
/// the server wraps it in a mutex.
pub struct Store {
    pub(super) dir: PathBuf,
    pub(super) activity_dir: PathBuf,
    pub(super) recent: Vec<Event>,
    pub(super) days: BTreeMap<String, DayBucket>,
    pub(super) dirty_months: BTreeSet<String>,
    pub(super) in_flight: HashMap<i64, InFlight>,
    pub(super) in_flight_seq: Vec<i64>,
    pub(super) next_id: i64,
    pub(super) next_flight_id: i64,
    pub(super) tz: Tz,
    /// Unparseable persisted lines in the latest full scan
    /// (A1: counted distinctly, never silent loss).
    pub(super) corrupt_lines: std::cell::Cell<usize>,
    /// A1 dual-write SQLite connection; `None` when disabled
    /// (`ROUTER_ACTIVITY_DB=off`) or the DB could not open —
    /// JSONL remains authoritative either way.
    pub(super) db: Option<rusqlite::Connection>,
    pub(super) db_state: String,
    pub(super) db_write_failures: usize,
    /// DB reads that fell back to JSONL since open (corrupt
    /// row/shape or query error); never silent.
    pub(super) read_fallbacks: std::cell::Cell<usize>,
    /// A dual-write failed since open, so the DB may lag
    /// JSONL: reads union both stores until the next open
    /// backfills and reconciles.
    pub(super) db_lagging: std::cell::Cell<bool>,
    pub(super) last_retention_ms: i64,
}

/// A1 reconciliation snapshot for doctor / database stats.
#[derive(Debug, Clone, Default)]
pub struct DbReport {
    pub state: String,
    pub path: PathBuf,
    pub sqlite_version: String,
    pub history_rows: i64,
    pub detail_rows: i64,
    pub daily_rows: i64,
    pub jsonl_events: usize,
    pub corrupt_lines: usize,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub reconciled: bool,
    pub backups: usize,
    pub write_failures: usize,
    /// `sqlite` | `jsonl` | `sqlite+jsonl (db lagging)`.
    pub read_source: String,
    pub read_fallbacks: usize,
    pub size_bytes: u64,
    pub reclaimable_bytes: u64,
}

impl Store {
    /// Open the store rooted at `dir` (the data dir): ensures the
    /// directory, loads rollups, migrates a legacy
    /// `activity.json`, and loads the recent ring.
    #[must_use]
    pub fn open(dir: &Path) -> Self {
        Self::open_with_tz(dir, Tz::local())
    }

    /// [`Self::open`] with an injected zone (tests, recording).
    #[must_use]
    pub fn open_with_tz(dir: &Path, tz: Tz) -> Self {
        let mut store = Self {
            dir: dir.to_path_buf(),
            activity_dir: dir.join("activity"),
            recent: Vec::new(),
            days: BTreeMap::new(),
            dirty_months: BTreeSet::new(),
            in_flight: HashMap::new(),
            in_flight_seq: Vec::new(),
            next_id: 1,
            next_flight_id: 1,
            tz,
            corrupt_lines: std::cell::Cell::new(0),
            db: None,
            db_state: "absent".to_string(),
            db_write_failures: 0,
            read_fallbacks: std::cell::Cell::new(0),
            db_lagging: std::cell::Cell::new(false),
            last_retention_ms: 0,
        };
        let _ = std::fs::create_dir_all(&store.dir);
        store.load_rollups();
        store.migrate_legacy_file();
        store.init_db();
        store.load_recent();
        store
    }

    pub(super) fn events_file(&self, month: &str) -> PathBuf {
        self.activity_dir.join(format!("events-{month}.jsonl"))
    }

    fn rollup_file(&self, month: &str) -> PathBuf {
        self.activity_dir.join(format!("usage-{month}.json"))
    }

    pub(super) fn list_files(&self, prefix: &str, suffix: &str) -> Vec<PathBuf> {
        let mut names: Vec<String> = std::fs::read_dir(&self.activity_dir).map_or_else(
            |_| Vec::new(),
            |entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.starts_with(prefix) && name.ends_with(suffix))
                    .collect()
            },
        );
        names.sort();
        names
            .into_iter()
            .map(|name| self.activity_dir.join(name))
            .collect()
    }

    fn load_rollups(&mut self) {
        for file in self.list_files("usage-", ".json") {
            let Ok(data) = std::fs::read(&file) else {
                continue;
            };
            let Ok(parsed) = serde_json::from_slice::<MonthRollup>(&data) else {
                continue; // a corrupt rollup only costs the fast path
            };
            for (day, bucket) in parsed.days {
                if let Some(bucket) = bucket {
                    self.days.insert(day, bucket);
                }
            }
        }
    }

    fn migrate_legacy_file(&mut self) {
        #[derive(Deserialize)]
        struct Legacy {
            events: Option<Vec<Event>>,
        }
        let legacy = self.dir.join("activity.json");
        let Ok(data) = std::fs::read(&legacy) else {
            return;
        };
        let Ok(raw) = serde_json::from_slice::<Legacy>(&data) else {
            return; // a corrupt old file is left for a manual look
        };
        if let Some(events) = raw.events
            && self.import_events(events, false).is_err()
        {
            // Import aborted (e.g. JSONL append failure): keep
            // the legacy file in place for the next open.
            return;
        }
        let _ = std::fs::rename(&legacy, self.dir.join("activity.json.migrated"));
    }

    fn load_recent(&mut self) {
        let mut tail = self.read_from_disk(RECENT_CAP, 0, i64::MAX);
        tail.reverse(); // read_from_disk is newest-first
        if let Some(last) = tail.last()
            && last.id + 1 > self.next_id
        {
            self.next_id = last.id + 1;
        }
        self.recent = tail;
    }

    fn append_event(&self, event: &Event) {
        let Some(line) = go_marshal(event) else {
            return;
        };
        // A failed append only loses history detail; the rollup
        // has the event.
        if std::fs::create_dir_all(&self.activity_dir).is_err() {
            return;
        }
        let file = self.events_file(&month_key_of(&self.tz, event.timestamp));
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        match options.open(&file) {
            Ok(mut handle) => {
                if let Err(error) = writeln!(handle, "{line}") {
                    tracing::warn!(%error, file = %file.display(), "activity append failed");
                }
            }
            Err(error) => {
                tracing::warn!(%error, file = %file.display(), "activity append failed");
            }
        }
    }

    pub(super) fn add_to_rollup(&mut self, event: &Event) {
        Self::rollup_add(&mut self.days, &self.tz, event);
        self.dirty_months
            .insert(month_key_of(&self.tz, event.timestamp));
    }

    pub(super) fn rollup_add(days: &mut BTreeMap<String, DayBucket>, tz: &Tz, event: &Event) {
        let day = day_key_of(tz, event.timestamp);
        let bucket = days.entry(day).or_default();
        bucket.requests = bucket.requests.wrapping_add(1);
        if event.status == "ok" {
            bucket.ok = bucket.ok.wrapping_add(1);
        } else {
            bucket.error = bucket.error.wrapping_add(1);
        }
        if !event.failover_from.is_empty() {
            bucket.failover = bucket.failover.wrapping_add(1);
        }
        let cached = event.cached_tokens.unwrap_or(0);
        bucket.input_tokens = bucket.input_tokens.wrapping_add(event.input_tokens);
        bucket.output_tokens = bucket.output_tokens.wrapping_add(event.output_tokens);
        bucket.cached_tokens = bucket.cached_tokens.wrapping_add(cached);
        bucket.tokens_saved = bucket.tokens_saved.wrapping_add(event.tokens_saved);
        bucket.cost += event.cost;
        bucket.duration_ms = bucket.duration_ms.wrapping_add(event.duration_ms);

        let model = bucket.per_model.entry(event.model.clone()).or_default();
        model.requests = model.requests.wrapping_add(1);
        if event.status == "ok" {
            model.ok = model.ok.wrapping_add(1);
        }
        model.input_tokens = model.input_tokens.wrapping_add(event.input_tokens);
        model.output_tokens = model.output_tokens.wrapping_add(event.output_tokens);
        model.cached_tokens = model.cached_tokens.wrapping_add(cached);
        model.cost += event.cost;

        let upstream = bucket
            .per_upstream
            .entry(event.upstream.clone())
            .or_default();
        upstream.requests = upstream.requests.wrapping_add(1);
        if event.status == "ok" {
            upstream.ok = upstream.ok.wrapping_add(1);
        }
        upstream.cost += event.cost;
    }

    pub(super) fn save_rollups(&mut self) {
        if self.dirty_months.is_empty() {
            return;
        }
        let months: Vec<String> = std::mem::take(&mut self.dirty_months).into_iter().collect();
        for month in months {
            let days: BTreeMap<String, Option<DayBucket>> = self
                .days
                .iter()
                .filter(|(day, _)| day.starts_with(&month))
                .map(|(day, bucket)| (day.clone(), Some(bucket.clone())))
                .collect();
            let rollup = MonthRollup { version: 1, days };
            if write_json_atomic(&self.rollup_file(&month), &rollup).is_err() {
                self.dirty_months.insert(month);
            }
        }
    }

    /// Write pending rollups now (record already saves
    /// synchronously; this covers import/clear paths).
    pub fn flush(&mut self) {
        self.save_rollups();
    }

    /// Record one completed request; the store owns id and
    /// timestamp (`now_ms` is the completion time).
    pub fn record(&mut self, input: Input, now_ms: i64) {
        let mut event = Event {
            id: self.next_id,
            timestamp: now_ms,
            kind: input.kind,
            model: input.model,
            requested_model: input.requested_model,
            upstream: input.upstream,
            input_tokens: input.input_tokens,
            output_tokens: input.output_tokens,
            cached_tokens: input.cached_tokens,
            cache_creation_tokens: input.cache_creation_tokens,
            cache_creation_1h_tokens: input.cache_creation_1h_tokens,
            reasoning_tokens: input.reasoning_tokens,
            cost: input.cost,
            duration_ms: input.duration_ms,
            status: input.status,
            status_code: input.status_code,
            finish_reason: input.finish_reason,
            tool_calls: input.tool_calls,
            failover_from: input.failover_from,
            client: input.client,
            tokens_saved: input.tokens_saved,
            rtk_original_tokens: input.rtk_original_tokens,
            rtk_category_counts: input.rtk_category_counts,
            api_key_id: input.api_key_id,
            api_key_name: input.api_key_name,
            api_key_display: input.api_key_display,
            leg: input.leg,
        };
        super::redact::redact_event(&mut event);
        self.next_id += 1;
        self.recent.push(event.clone());
        if self.recent.len() > 2 * RECENT_CAP {
            // Amortized trim, as in the original.
            self.recent = self.recent.split_off(self.recent.len() - RECENT_CAP);
        }
        self.add_to_rollup(&event);
        self.append_event(&event);
        self.db_insert(&event);
        self.save_rollups();
        if now_ms.saturating_sub(self.last_retention_ms) >= RETENTION_INTERVAL_MS {
            self.retention_pass(now_ms);
        }
    }
}
