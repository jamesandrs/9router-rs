use super::db::{read_db_detail_event, read_db_events, read_db_events_joined};
use super::jsonl::parse_event_line;
use super::store::Store;
use super::types::{Event, InFlight};
use super::tz::window_start;
use super::{IN_FLIGHT_CAP, IN_FLIGHT_TTL_MS};

impl Store {
    /// Unparseable lines counted by the one-time JSONL
    /// migration on open; preserved in the `.migrated` file,
    /// never skipped silently.
    #[must_use]
    pub fn corrupt_lines(&self) -> usize {
        self.corrupt_lines.get()
    }

    /// Up to `limit` events in `window`, newest first.
    /// SQLite is the only source; in the DB error state the
    /// in-memory recent ring is all that can be served.
    #[must_use]
    pub fn get_events(&self, limit: i64, window: &str, now_ms: i64) -> Vec<Event> {
        let start = window_start(&self.tz, window, now_ms);
        if limit <= 0 {
            return Vec::new();
        }
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let mut out: Vec<Event> = self
            .get_all_events()
            .into_iter()
            .filter(|event| event.timestamp >= start)
            .collect();
        out.reverse();
        out.truncate(limit);
        out
    }

    /// Every persisted event, oldest first (backup export; the
    /// backup endpoint itself is not ported yet). DB error
    /// state serves the recent ring only, logged — never a
    /// silent claim of full history.
    #[must_use]
    pub fn get_all_events(&self) -> Vec<Event> {
        if let Some(conn) = &self.db {
            match read_db_events(conn) {
                Ok(events) => return events,
                Err(error) => {
                    tracing::warn!(%error, "activity db read failed; serving recent ring only");
                }
            }
        }
        self.recent.clone()
    }

    /// Events whose `requestDetails` row is still retained,
    /// oldest first: the request-log list/detail source, so
    /// its total reflects the retention cap instead of the
    /// never-auto-pruned `usageHistory` ledger. DB error
    /// state serves the recent ring (detail presence unknown
    /// there; the error state is reported separately).
    #[must_use]
    pub fn get_detail_events(&self) -> Vec<Event> {
        if let Some(conn) = &self.db {
            match read_db_events_joined(conn, true, false) {
                Ok(events) => return events,
                Err(error) => {
                    tracing::warn!(%error, "activity detail read failed; serving recent ring only");
                }
            }
        }
        self.recent.clone()
    }

    /// One retained detail event WITH payload stages,
    /// resolved by the dashboard detail key
    /// (`{timestamp_ms}-{model}`, newest match wins — the
    /// same resolution the detail view applies). The bulk
    /// resolve read is payload-free; only the matched row
    /// loads its stages. DB error state serves the recent
    /// ring row (payload-free there; reported separately).
    #[must_use]
    pub fn get_detail_event(&self, timestamp_ms: i64, model: &str) -> Option<Event> {
        let resolved = self
            .get_detail_events()
            .into_iter()
            .filter(|event| event.timestamp == timestamp_ms && event.model == model)
            .max_by(|a, b| a.timestamp.cmp(&b.timestamp).then(a.id.cmp(&b.id)))?;
        if let Some(conn) = &self.db {
            match read_db_detail_event(conn, resolved.id) {
                Ok(Some(event)) => return Some(event),
                Ok(None) => return None,
                Err(error) => {
                    tracing::warn!(%error, "activity detail payload read failed; serving row without payloads");
                }
            }
        }
        Some(resolved)
    }

    /// Per-key governance usage since `since_ms`:
    /// `(total_tokens, spent_micros)` over main rows only
    /// (fusion legs excluded; one client turn counts
    /// once). Total tokens = input + output as recorded
    /// (cached/reasoning are subsets the upstream reports
    /// inside those axes, never added again). Cost is the
    /// priced activity cost; free/unpriced turns are 0.
    /// Only called for governed keys, so the full scan is
    /// off the ungoverned hot path.
    /// Highest activity row id assigned so far (0 = none).
    /// Quota reset stamps this as its sequence marker.
    #[must_use]
    pub fn max_event_id(&self) -> i64 {
        (self.next_id - 1).max(0)
    }

    #[must_use]
    pub fn usage_for_key(&self, api_key_id: &str, since_ms: i64) -> (i64, i64) {
        self.usage_for_key_after(api_key_id, since_ms, 0, 0)
    }

    /// Usage after a quota-reset marker: rows with
    /// `id > after_id` count (even in the same ms as the
    /// reset); rows at/below it count only when their
    /// timestamp is after `reset_at_ms` (activity-id reuse
    /// after a clear). Pre-marker rows never count,
    /// regardless of timestamp granularity. `after_id = 0`
    /// (no reset / pre-fix marker) is the plain since scan.
    #[must_use]
    pub fn usage_for_key_after(
        &self,
        api_key_id: &str,
        since_ms: i64,
        after_id: i64,
        reset_at_ms: i64,
    ) -> (i64, i64) {
        let mut tokens = 0_i64;
        let mut micros = 0_i64;
        for event in self.get_all_events() {
            let after_marker = if after_id > 0 {
                event.id > after_id || event.timestamp > reset_at_ms
            } else if reset_at_ms > 0 {
                // Pre-fix timestamp-only marker fallback.
                event.timestamp > reset_at_ms
            } else {
                true
            };
            if event.leg
                || event.api_key_id != api_key_id
                || event.timestamp < since_ms
                || !after_marker
            {
                continue;
            }
            tokens += event.input_tokens + event.output_tokens;
            if event.cost.is_finite() && event.cost > 0.0 {
                micros += crate::governance::usd_to_micros(event.cost);
            }
        }
        (tokens, micros)
    }

    /// Which store serves reads right now (doctor/report).
    #[must_use]
    pub fn read_source(&self) -> &'static str {
        if self.db.is_none() {
            "unavailable"
        } else {
            "sqlite"
        }
    }

    /// Scan unmigrated JSONL month files: valid events
    /// oldest-first plus the distinct corrupt-line count.
    /// Only the one-time migration (and doctor's pre-migration
    /// probe) reads these; normal reads never do.
    pub(super) fn scan_events(&self) -> (Vec<Event>, usize) {
        let mut all = Vec::new();
        let mut corrupt = 0_usize;
        for file in self.list_files("events-", ".jsonl") {
            if let Ok(data) = std::fs::read(&file) {
                let text = String::from_utf8_lossy(&data);
                for line in text.split('\n') {
                    if line.is_empty() {
                        continue;
                    }
                    if let Some(event) = parse_event_line(line) {
                        all.push(event);
                    } else {
                        corrupt += 1;
                    }
                }
            }
        }
        all.sort_by_key(|event| event.id);
        (all, corrupt)
    }

    /// Register an in-flight request (its id is ignored) and
    /// return the id for [`Self::end_request`]. `off` mode
    /// is zero-trace: nothing registers (returns 0, which
    /// `end_request` harmlessly ignores), so no pending row
    /// leaks into Request Logs. `errors_only` still shows
    /// pending rows — the outcome is unknown at ingress;
    /// a successful request then leaves no detail row
    /// (its ledger/analytics row still counts).
    /// Bounded: past [`IN_FLIGHT_CAP`] the oldest pending
    /// row is evicted, and the sequence is compacted so
    /// ended ids cannot accumulate between reads.
    pub fn start_request(&mut self, mut request: InFlight) -> i64 {
        // Throttled (60s) like the record path, so a mode
        // saved in the dashboard applies at ingress too.
        self.refresh_retention(request.timestamp);
        if self.retention.mode == "off" {
            return 0;
        }
        let id = self.next_flight_id;
        self.next_flight_id += 1;
        request.id = id;
        self.in_flight.insert(id, request);
        self.in_flight_seq.push(id);
        if self.in_flight_seq.len() > 2 * IN_FLIGHT_CAP {
            let live = &self.in_flight;
            self.in_flight_seq
                .retain(|seq_id| live.contains_key(seq_id));
        }
        while self.in_flight.len() > IN_FLIGHT_CAP {
            let Some(oldest) = self
                .in_flight_seq
                .iter()
                .find(|seq_id| self.in_flight.contains_key(seq_id))
                .copied()
            else {
                break;
            };
            self.in_flight.remove(&oldest);
        }
        id
    }

    /// Remove an in-flight request.
    pub fn end_request(&mut self, id: i64) {
        self.in_flight.remove(&id);
    }

    /// Live in-flight requests, pruning only leaked entries (>1h).
    pub fn get_in_flight(&mut self, now_ms: i64) -> Vec<InFlight> {
        let mut out = Vec::new();
        let mut seq = Vec::with_capacity(self.in_flight_seq.len());
        for id in std::mem::take(&mut self.in_flight_seq) {
            let Some(request) = self.in_flight.get(&id) else {
                continue;
            };
            if now_ms.wrapping_sub(request.timestamp) > IN_FLIGHT_TTL_MS {
                self.in_flight.remove(&id);
                continue;
            }
            seq.push(id);
            out.push(request.clone());
        }
        self.in_flight_seq = seq;
        out
    }
}
