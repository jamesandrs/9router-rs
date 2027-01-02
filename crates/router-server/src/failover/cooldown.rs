use std::collections::{BTreeMap, BTreeSet};

use super::classify::{MarkAction, Transient};

use router_translator::value::Value;

const DEFAULT_COOLDOWN_MS: i64 = 60_000;
const MAX_COOLDOWN_MS: i64 = 15 * 60_000;
pub(super) const REFUSED_COOLDOWN_MS: i64 = 30 * 60_000;

/// Per-model cooldown parks (`internal/catalog`): rate-limited
/// clamps to [1s, 15m] with a 60s default, refused parks 30m,
/// expired entries drop on read.
#[derive(Debug, Default)]
pub struct Cooldowns {
    cool_until: BTreeMap<String, i64>,
}

impl Cooldowns {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn mark_rate_limited(&mut self, id: &str, retry_after_ms: i64, now_ms: i64) {
        let mut ms = retry_after_ms;
        if ms <= 0 {
            ms = DEFAULT_COOLDOWN_MS;
        }
        ms = ms.clamp(1_000, MAX_COOLDOWN_MS);
        self.cool_until.insert(id.to_string(), now_ms + ms);
    }

    pub fn mark_refused(&mut self, id: &str, now_ms: i64) {
        self.cool_until
            .insert(id.to_string(), now_ms + REFUSED_COOLDOWN_MS);
    }

    pub fn is_cooling_down(&mut self, id: &str, now_ms: i64) -> bool {
        match self.cool_until.get(id) {
            None => false,
            Some(until) if *until <= now_ms => {
                self.cool_until.remove(id);
                false
            }
            Some(_) => true,
        }
    }

    pub fn remaining_ms(&mut self, id: &str, now_ms: i64) -> i64 {
        match self.cool_until.get(id) {
            None => 0,
            Some(until) => {
                let remaining = until - now_ms;
                if remaining <= 0 {
                    self.cool_until.remove(id);
                    0
                } else {
                    remaining
                }
            }
        }
    }

    /// Snapshot of (model id, cool-until ms) pairs in id
    /// order, for dashboard reads; expired entries are
    /// included, the caller filters against its clock.
    #[must_use]
    pub fn snapshot(&self) -> Vec<(String, i64)> {
        self.cool_until
            .iter()
            .map(|(id, until)| (id.clone(), *until))
            .collect()
    }

    /// Ids currently parked (expired dropped), for failover picks.
    pub fn cooling_ids(&mut self, now_ms: i64) -> BTreeSet<String> {
        self.cool_until.retain(|_, until| *until > now_ms);
        self.cool_until.keys().cloned().collect()
    }

    /// Lift one model's cooldown park (dashboard breaker
    /// reset); absent ids are a no-op like Go's reset.
    pub fn clear(&mut self, id: &str) {
        self.cool_until.remove(id);
    }

    /// Lift every cooldown park (dashboard reset-all).
    pub fn clear_all(&mut self) {
        self.cool_until.clear();
    }

    /// Apply a transient mark and read back the wait bansos reports
    /// (`CooldownRemainingMs` after marking for refused/429).
    pub fn apply_mark(&mut self, id: &str, transient: Transient, now_ms: i64) -> i64 {
        match transient.mark {
            MarkAction::RateLimited(ms) => self.mark_rate_limited(id, ms, now_ms),
            MarkAction::Refused => self.mark_refused(id, now_ms),
            MarkAction::None => {}
        }
        if transient.wait_ms < 0 {
            self.remaining_ms(id, now_ms)
        } else {
            transient.wait_ms
        }
    }
}

/// The 200-with-error-envelope check: JSON body carrying `error`
/// and no `choices` fails over with the envelope message.
#[must_use]
pub fn envelope_error(body: &[u8], content_type: Option<&str>) -> Option<String> {
    if !content_type.is_some_and(|ct| ct.contains("json")) {
        return None;
    }
    let peek = Value::parse(&String::from_utf8_lossy(body)).ok()?;
    let error = peek.get("error")?;
    if matches!(error, Value::Null | Value::Undefined) {
        return None;
    }
    if peek.get("choices").is_some() {
        return None;
    }
    let mut message = "upstream returned an error under HTTP 200".to_string();
    if let Some(text) = error.get("message").and_then(Value::as_str) {
        message = text.to_string();
    }
    Some(message)
}

/// Buffered `peekStreamError`: scan complete SSE frames (64KiB cap)
/// for a first-frame error before any choices/type frame. Returns
/// the error message, or empty when the stream looks usable. The
/// Go original reads ahead with a 5s deadline and replays; here the
/// body is already buffered whole.
#[must_use]
pub fn peek_stream_error(body: &[u8], content_type: Option<&str>) -> String {
    if content_type.is_some_and(|ct| ct.contains("json")) {
        return String::new();
    }
    let taken = &body[..body.len().min(65_536)];
    let text = String::from_utf8_lossy(taken).replace("\r\n", "\n");
    let mut scanned = 0;
    loop {
        let Some(end) = text[scanned..].find("\n\n") else {
            return String::new();
        };
        let frame = &text[scanned..scanned + end];
        scanned += end + 2;
        let Some(data) = frame_data(frame) else {
            continue;
        };
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            return String::new();
        }
        let Ok(value) = Value::parse(&data) else {
            return String::new();
        };
        let message = router_translator::responses_endpoint::sse_error_message(&value);
        if !message.is_empty() {
            return message;
        }
        if value.get("choices").is_some() || value.get("type").and_then(Value::as_str).is_some() {
            return String::new();
        }
    }
}

/// SSE frame `data:` payload join (bansos `frameData` shape; the
/// translator's recorded helper is reused by the driver where the
/// full frame grammar matters).
fn frame_data(frame: &str) -> Option<String> {
    for line in frame.split('\n') {
        if let Some(rest) = line.strip_prefix("data:") {
            return Some(rest.trim().to_string());
        }
    }
    None
}

/// Per-connection parks shared by every intra-provider
/// walk (custom/API-key + `OAuth` accounts): quota/auth
/// failure parks that connection, ready siblings go
/// first, cooling ones are last resort only.
pub type ConnectionParks = std::sync::Mutex<BTreeMap<String, i64>>;

pub fn connection_cooling(parks: &ConnectionParks, id: &str, now_ms: i64) -> bool {
    parks.lock().is_ok_and(|mut map| match map.get(id) {
        Some(until) if *until > now_ms => true,
        Some(_) => {
            map.remove(id);
            false
        }
        None => false,
    })
}

/// Park until `until_ms`; never shrink a longer park.
pub fn mark_connection_cooling(parks: &ConnectionParks, id: &str, until_ms: i64) {
    if let Ok(mut map) = parks.lock() {
        let entry = map.entry(id.to_string()).or_insert(until_ms);
        *entry = (*entry).max(until_ms);
    }
}

pub fn clear_connection_cooling(parks: &ConnectionParks, id: &str) {
    if let Ok(mut map) = parks.lock() {
        map.remove(id);
    }
}

/// Ready connections first (order kept), cooling last.
#[must_use]
pub fn ready_first(parks: &ConnectionParks, ids: Vec<String>, now_ms: i64) -> Vec<String> {
    let (mut ready, mut cooling): (Vec<_>, Vec<_>) = ids
        .into_iter()
        .partition(|id| !connection_cooling(parks, id, now_ms));
    ready.append(&mut cooling);
    ready
}

/// Park duration for a retryable reply: explicit
/// `Retry-After` honored up to 7d (weekly quota reset),
/// banned 30d, auth 30m, else 60s.
#[must_use]
pub fn connection_park_ms(status: u16, retry_after_secs: Option<i64>, banned: bool) -> i64 {
    if banned {
        return 30 * 24 * 60 * 60_000;
    }
    if let Some(secs) = retry_after_secs.filter(|s| *s > 0) {
        return secs.saturating_mul(1000).clamp(1_000, 7 * 24 * 60 * 60_000);
    }
    if matches!(status, 401 | 403) {
        return REFUSED_COOLDOWN_MS;
    }
    DEFAULT_COOLDOWN_MS
}
