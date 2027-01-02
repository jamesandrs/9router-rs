use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};

use super::jsonl::write_json_atomic;
use super::observability::RetentionSettings;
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
    /// Unparseable lines counted by the one-time JSONL
    /// migration scan on open (never silent loss; the lines
    /// stay preserved in the renamed `.migrated` file).
    pub(super) corrupt_lines: std::cell::Cell<usize>,
    /// Events imported by the one-time JSONL migration on
    /// this open (0 when no unmigrated month files existed).
    pub(super) migrated_events: usize,
    /// SQLite connection; `None` only when the DB could not
    /// open or failed its integrity check — an explicit
    /// error state (`db_state`/doctor), no fallback store.
    pub(super) db: Option<rusqlite::Connection>,
    pub(super) db_state: String,
    pub(super) db_write_failures: usize,
    pub(super) last_retention_ms: i64,
    /// Enforced observability/retention settings, refreshed
    /// from `config.json` at most every 60s on the record
    /// path so a settings save applies without a restart.
    pub(super) retention: RetentionSettings,
    pub(super) retention_checked_ms: i64,
    /// Detail rows removed by the most recent retention pass.
    pub(super) last_pruned: usize,
    /// Capture-dropped clean rows (`errors_warnings`)
    /// whose full payload event is retained for the
    /// record->client-stamp window: only these known
    /// rows may resurrect as error detail on a
    /// post-record client failure. Bounded FIFO; a
    /// pruned/cleaned/full-mode row is never in here,
    /// so it can never resurrect. Explicit clean/prune
    /// clears it (operator deletion wins).
    pub(super) capture_dropped: VecDeque<Event>,
}

/// Bound on retained capture-dropped payload events:
/// the stamp window is one buffered render, so this
/// only needs to cover concurrent in-flight renders.
pub(super) const CAPTURE_DROPPED_CAP: usize = 64;

/// Store snapshot for doctor / database stats (J2
/// migration report): `migrated_events` / `corrupt_lines`
/// report the one-time pre-J1 JSONL migration on this open
/// (0/0 once migrated); `reconciled` means the DB is open
/// and every migrated event is present in it.
#[derive(Debug, Clone, Default)]
pub struct DbReport {
    pub state: String,
    pub path: PathBuf,
    pub sqlite_version: String,
    pub history_rows: i64,
    pub detail_rows: i64,
    pub daily_rows: i64,
    pub migrated_events: usize,
    pub corrupt_lines: usize,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub reconciled: bool,
    pub backups: usize,
    pub write_failures: usize,
    /// `sqlite` | `unavailable` (DB error state).
    pub read_source: String,
    pub size_bytes: u64,
    pub reclaimable_bytes: u64,
    /// Storage breakdown (bytes): WAL/SHM sidecars, rollup
    /// JSON files, whole activity dir, and payload estimates
    /// (`SUM(LENGTH(...))`) for detail vs ledger rows.
    pub wal_bytes: u64,
    pub shm_bytes: u64,
    pub rollup_bytes: u64,
    pub activity_dir_bytes: u64,
    pub detail_payload_bytes: u64,
    pub history_payload_bytes: u64,
    /// Used DB bytes: `(page_count - freelist) * page_size`
    /// — the figure `maxStorageMb` is enforced against.
    pub used_bytes: u64,
    pub oldest_ms: Option<i64>,
    pub newest_ms: Option<i64>,
    pub retention: RetentionSettings,
    pub last_retention_ms: i64,
    pub last_pruned: usize,
    /// True when a `maxStorageMb` cap is set and used bytes
    /// still exceed it after detail pruning (ledger kept).
    pub over_storage_cap: bool,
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
            migrated_events: 0,
            db: None,
            db_state: "absent".to_string(),
            db_write_failures: 0,
            last_retention_ms: 0,
            retention: RetentionSettings::from_data_dir(dir).unwrap_or_default(),
            retention_checked_ms: 0,
            last_pruned: 0,
            capture_dropped: VecDeque::new(),
        };
        let _ = std::fs::create_dir_all(&store.dir);
        store.load_rollups();
        let boot_rows = store.init_db();
        // Legacy activity.json import inserts rows the boot
        // scan predates; only then is a rescan needed.
        let legacy_present = store.dir.join("activity.json").exists();
        store.migrate_legacy_file();
        store.load_recent(if legacy_present { None } else { boot_rows });
        store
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
            // Import aborted (e.g. DB insert failure): keep
            // the legacy file in place for the next open.
            return;
        }
        let _ = std::fs::rename(&legacy, self.dir.join("activity.json.migrated"));
    }

    /// Seed the recent ring and `next_id` from SQLite
    /// (`MAX(id)`), so ids never reuse a live row after a
    /// restart. DB error state: empty ring, ids restart at 1
    /// in memory only (nothing persists until the DB heals).
    fn load_recent(&mut self, boot_rows: Option<Vec<Event>>) {
        if self.db.is_none() {
            return;
        }
        // Reuse the one boot ledger scan; rescan only when
        // the legacy import may have inserted after it.
        let scanned = match boot_rows {
            Some(rows) => Ok(rows),
            None => super::db::read_db_events(self.db.as_ref().expect("db checked")),
        };
        match scanned {
            Ok(mut events) => {
                if let Some(max_id) = events.iter().map(|event| event.id).max()
                    && max_id + 1 > self.next_id
                {
                    self.next_id = max_id + 1;
                }
                if events.len() > RECENT_CAP {
                    events = events.split_off(events.len() - RECENT_CAP);
                }
                self.recent = events;
            }
            Err(error) => {
                tracing::warn!(%error, "activity db read failed seeding recent ring");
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

    /// Reload retention settings from `config.json` at most
    /// every 60s (one small file read; never per request).
    /// A missing/unparsable config keeps the last settings.
    /// Returns whether the enforced settings changed, so a
    /// lowered cap prunes on the next record instead of
    /// waiting out the 6h retention interval.
    pub(super) fn refresh_retention(&mut self, now_ms: i64) -> bool {
        if now_ms.saturating_sub(self.retention_checked_ms) < 60_000
            && self.retention_checked_ms != 0
        {
            return false;
        }
        self.retention_checked_ms = now_ms;
        match RetentionSettings::from_data_dir(&self.dir) {
            Some(settings) if settings != self.retention => {
                self.retention = settings;
                true
            }
            _ => false,
        }
    }

    /// Current enforced retention settings (status views).
    #[must_use]
    pub fn retention_settings(&self) -> &RetentionSettings {
        &self.retention
    }

    /// Record one completed request; the store owns id and
    /// timestamp (`now_ms` is the completion time).
    /// Returns the main row id when retained, so a lane
    /// that renders the final client body after recording
    /// can stamp the exact sent payload onto the row.
    pub fn record(&mut self, input: Input, now_ms: i64) -> Option<i64> {
        let retention_changed = self.refresh_retention(now_ms);
        // `off` is zero-trace; otherwise every request
        // records in the ledger/rollups/analytics, and
        // the detail row follows the capture mode.
        if self.retention.mode == "off" {
            if retention_changed {
                self.retention_pass(now_ms);
            }
            return None;
        }
        // Warn definition shared with the Request Logs
        // filter: healed failover (bare-vs-published
        // false positive is direct, not degraded).
        let degraded = !crate::forward::auth::healed_failover_from(
            &input.requested_model,
            &input.upstream,
            &input.model,
            &input.failover_from,
        )
        .is_empty()
            || !input.upstream_error.is_empty();
        let keep_detail = self.retention.records_detail(&input.status, degraded);
        let mut event = Event {
            id: self.next_id,
            timestamp: now_ms,
            kind: input.kind,
            model: input.model,
            requested_model: input.requested_model,
            upstream: input.upstream,
            connection_id: input.connection_id,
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
            context_window: input.context_window,
            max_output_tokens: input.max_output_tokens,
            effort: input.effort,
            thinking: input.thinking,
            upstream_error: input.upstream_error,
            request_headers: input.request_headers,
            response_headers: input.response_headers,
            correlation_id: input.correlation_id,
            ttft_ms: input.ttft_ms,
            stream_chunks: input.stream_chunks,
            request_payload: input.request_payload,
            response_payload: input.response_payload,
            client_raw_request_payload: input.client_raw_request_payload,
            client_response_payload: input.client_response_payload,
            attempt_index: input.attempt_index,
            started_at_ms: input.started_at_ms,
            provider_request_payload: input.provider_request_payload,
            provider_response_payload: input.provider_response_payload,
            provider_request_headers: input.provider_request_headers,
            warp_routed: input.warp_routed,
            egress_key: input.egress_key,
            egress_epoch: input.egress_epoch,
            reset_at: input.reset_at,
        };
        super::redact::redact_event(&mut event);
        self.next_id += 1;
        // Ring copy is payload-free: 2000 retained rows at
        // the 1 Mi-char stage cap would pin gigabytes.
        let mut ring_event = event.clone();
        ring_event.strip_payloads();
        self.recent.push(ring_event);
        if self.recent.len() > 2 * RECENT_CAP {
            // Amortized trim, as in the original.
            self.recent = self.recent.split_off(self.recent.len() - RECENT_CAP);
        }
        self.add_to_rollup(&event);
        self.db_insert(&event, keep_detail);
        self.save_rollups();
        // Count cap is enforced on write, not just every 6h:
        // otherwise steady traffic sits over
        // `maxRequestRecords` between passes (device: 1961
        // stored vs a 1000 cap). One COUNT over the detail
        // PK per record; the pass itself stays chunk-bounded
        // and a backlog keeps draining on later writes.
        if retention_changed
            || now_ms.saturating_sub(self.last_retention_ms) >= RETENTION_INTERVAL_MS
            || self.detail_over_cap()
        {
            self.retention_pass(now_ms);
        }
        if !keep_detail {
            // Known capture-dropped row: retain the full
            // payload event for the stamp window (ring
            // copy is payload-stripped). Only
            // `errors_warnings` reaches here (`off`
            // returned above).
            self.capture_dropped.push_back(event.clone());
            while self.capture_dropped.len() > CAPTURE_DROPPED_CAP {
                self.capture_dropped.pop_front();
            }
        }
        // Id even when the detail row was capture-dropped:
        // a post-record client failure must still amend
        // (and resurrect) the row as an error.
        Some(event.id)
    }

    /// Stamp the exact final client body onto a retained
    /// detail row (buffered lanes render after the record
    /// stage). Redacted/bounded like every payload; a
    /// pruned/absent row is a no-op.
    /// Amend a recorded row to the final client outcome
    /// (buffered lanes render after the record stage; a
    /// translation/fold 502 must not stay logged 200/ok).
    /// Ring + detail + ledger meta all move together.
    pub fn update_client_outcome(&mut self, id: i64, status_code: i64, message: &str) {
        if id <= 0 || status_code < 400 {
            return;
        }
        let message = super::redact::redact_payload(message);
        for event in self.recent.iter_mut().filter(|event| event.id == id) {
            event.status = "error".to_string();
            event.status_code = Some(status_code);
            event.finish_reason = "stream_error".to_string();
            if event.upstream_error.is_empty() {
                event.upstream_error.clone_from(&message);
            }
        }
        // Resurrect ONLY a known capture-dropped row
        // (errors_warnings clean success retained above):
        // the final outcome is an error, so its detail
        // row lands now, payloads intact. A pruned,
        // cleaned, full-mode or unknown row has no
        // retained entry and never resurrects. A DB
        // error is not "missing": presence unknown
        // keeps the retained entry for a later stamp
        // instead of consuming it into the void.
        if let Some(position) = self.capture_dropped.iter().position(|e| e.id == id) {
            let presence = self.db.as_ref().map(|conn| {
                conn.query_row(
                    "SELECT 1 FROM requestDetails WHERE id=?1",
                    rusqlite::params![id.to_string()],
                    |_| Ok(()),
                )
            });
            match presence {
                Some(Err(rusqlite::Error::QueryReturnedNoRows)) => {
                    if let Some(mut event) = self.capture_dropped.remove(position) {
                        event.status = "error".to_string();
                        event.status_code = Some(status_code);
                        event.finish_reason = "stream_error".to_string();
                        if event.upstream_error.is_empty() {
                            event.upstream_error.clone_from(&message);
                        }
                        self.db_insert(&event, true);
                    }
                }
                Some(Ok(())) => {
                    // Detail already present: nothing to
                    // resurrect, drop the retained copy.
                    self.capture_dropped.remove(position);
                }
                Some(Err(error)) => {
                    tracing::warn!(%error, id, "activity detail presence unknown; resurrect deferred");
                }
                None => {}
            }
        }
        if let Some(conn) = &self.db {
            let patch = |text: &str| -> String {
                let mut value: serde_json::Value =
                    serde_json::from_str(text).unwrap_or_else(|_| serde_json::json!({}));
                if let Some(object) = value.as_object_mut() {
                    object.insert("status".to_string(), "error".into());
                    object.insert("statusCode".to_string(), status_code.into());
                    object.insert("status_code".to_string(), status_code.into());
                    object.insert("finishReason".to_string(), "stream_error".into());
                    object.insert("finish_reason".to_string(), "stream_error".into());
                    object
                        .entry("upstreamError".to_string())
                        .or_insert_with(|| message.clone().into());
                    object
                        .entry("upstream_error".to_string())
                        .or_insert_with(|| message.clone().into());
                }
                value.to_string()
            };
            if let Ok(data) = conn.query_row(
                "SELECT data FROM requestDetails WHERE id=?1",
                rusqlite::params![id.to_string()],
                |row| row.get::<_, String>(0),
            ) {
                let _ = conn.execute(
                    "UPDATE requestDetails SET status='error', data=?1 WHERE id=?2",
                    rusqlite::params![patch(&data), id.to_string()],
                );
            }
            if let Ok(meta) = conn.query_row(
                "SELECT meta FROM usageHistory WHERE id=?1",
                rusqlite::params![id],
                |row| row.get::<_, String>(0),
            ) {
                let _ = conn.execute(
                    "UPDATE usageHistory SET status='error', meta=?1 WHERE id=?2",
                    rusqlite::params![patch(&meta), id],
                );
            }
        }
    }

    /// Pending resurrects age out with the retention
    /// bound: an expired row never resurrects.
    pub(super) fn expire_capture_dropped(&mut self, now_ms: i64) {
        if self.retention.retention_days > 0 {
            let cutoff =
                now_ms.saturating_sub(self.retention.retention_days.saturating_mul(86_400_000));
            self.capture_dropped.retain(|e| e.timestamp >= cutoff);
        }
    }

    pub fn update_client_response(&mut self, id: i64, payload: &str) {
        if id <= 0 || payload.is_empty() {
            return;
        }
        let payload = super::redact::redact_payload(payload);
        // Capture-dropped row: the stamp lands before
        // the outcome amendment resurrects the detail,
        // so retain it on the pending event too.
        for event in self.capture_dropped.iter_mut().filter(|e| e.id == id) {
            event.client_response_payload.clone_from(&payload);
        }
        // DB only: the recent ring stays payload-free.
        if let Some(conn) = &self.db {
            let _ = conn.execute(
                "UPDATE requestDetails SET clientResponsePayload=?1 WHERE id=?2",
                rusqlite::params![payload, id.to_string()],
            );
        }
    }
}
