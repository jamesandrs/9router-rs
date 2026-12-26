use super::IN_FLIGHT_TTL_MS;
use super::RECENT_CAP;
use super::db::read_db_events;
use super::jsonl::parse_event_line;
use super::store::Store;
use super::types::{Event, InFlight};
use super::tz::window_start;
use std::collections::BTreeSet;

impl Store {
    /// Up to `limit` events newest-first with timestamp >= start
    /// and id < `below_id`, stopping at the first older event.
    pub(super) fn read_from_disk(&self, limit: usize, start: i64, below_id: i64) -> Vec<Event> {
        let mut out = Vec::new();
        if limit == 0 {
            return out;
        }
        for file in self.list_files("events-", ".jsonl").into_iter().rev() {
            let Ok(data) = std::fs::read(&file) else {
                continue;
            };
            let text = String::from_utf8_lossy(&data);
            let mut stop = false;
            for line in text.split('\n').rev() {
                if line.is_empty() {
                    continue;
                }
                let Some(event) = parse_event_line(line) else {
                    continue; // corrupt counted by full scans only
                };
                if event.id >= below_id {
                    continue;
                }
                if event.timestamp < start {
                    stop = true;
                    break;
                }
                out.push(event);
                if out.len() >= limit {
                    stop = true;
                    break;
                }
            }
            if stop {
                return out;
            }
        }
        out
    }

    /// Unparseable persisted event lines seen since open.
    /// A1 migration must reconcile this count, never skip
    /// silently.
    #[must_use]
    pub fn corrupt_lines(&self) -> usize {
        self.corrupt_lines.get()
    }

    /// Up to `limit` events in `window`, newest first.
    #[must_use]
    pub fn get_events(&self, limit: i64, window: &str, now_ms: i64) -> Vec<Event> {
        let start = window_start(&self.tz, window, now_ms);
        if limit <= 0 {
            return Vec::new();
        }
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        if self.db.is_some() {
            // SQLite-primary: newest-first window over the
            // primary read (unioned with JSONL while lagging).
            let mut out: Vec<Event> = self
                .get_all_events()
                .into_iter()
                .filter(|event| event.timestamp >= start)
                .collect();
            out.reverse();
            out.truncate(limit);
            return out;
        }
        let mut local = Vec::new();
        for event in self.recent.iter().rev() {
            if local.len() >= limit {
                break;
            }
            if event.timestamp >= start {
                local.push(event.clone());
            }
        }
        if local.len() >= limit || self.recent.len() < RECENT_CAP {
            return local;
        }
        // The window reaches past the ring: fill from month files.
        let oldest = &self.recent[0];
        let mut rest = self.read_from_disk(limit - local.len(), start, oldest.id);
        rest.extend(local);
        rest
    }

    /// Every persisted event, oldest first (backup export; the
    /// backup endpoint itself is not ported yet).
    #[must_use]
    pub fn get_all_events(&self) -> Vec<Event> {
        if let Some(conn) = &self.db {
            match read_db_events(conn) {
                Ok(mut events) => {
                    if self.db_lagging.get() {
                        // A dual-write failed since open: union
                        // JSONL so the missed event still reads;
                        // next open backfills it into SQLite.
                        let (jsonl, corrupt) = self.scan_events();
                        self.corrupt_lines.set(corrupt);
                        let seen: BTreeSet<i64> = events.iter().map(|e| e.id).collect();
                        events.extend(jsonl.into_iter().filter(|e| !seen.contains(&e.id)));
                        events.sort_by_key(|event| event.id);
                    }
                    return events;
                }
                Err(error) => {
                    self.read_fallbacks.set(self.read_fallbacks.get() + 1);
                    tracing::warn!(%error, fallbacks = self.read_fallbacks.get(), "activity db read failed; JSONL fallback");
                }
            }
        }
        let (all, corrupt) = self.scan_events();
        self.corrupt_lines.set(corrupt);
        all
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
            "jsonl"
        } else if self.db_lagging.get() {
            "sqlite+jsonl (db lagging)"
        } else {
            "sqlite"
        }
    }

    /// Full JSONL scan: valid events oldest-first plus the
    /// distinct corrupt-line count (quarantined, never dropped
    /// silently; the lines stay on disk untouched).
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
    /// return the id for [`Self::end_request`].
    pub fn start_request(&mut self, mut request: InFlight) -> i64 {
        let id = self.next_flight_id;
        self.next_flight_id += 1;
        request.id = id;
        self.in_flight.insert(id, request);
        self.in_flight_seq.push(id);
        id
    }

    /// Remove an in-flight request.
    pub fn end_request(&mut self, id: i64) {
        self.in_flight.remove(&id);
    }

    /// Live in-flight requests, pruning entries older than 120s.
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
