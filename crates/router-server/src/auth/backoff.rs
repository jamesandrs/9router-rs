use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;

use serde_json::{Value, json};

use super::{BACKOFF_MAX_IPS, BACKOFF_THRESHOLD, BACKOFF_WINDOW_MS};

// ---------- failed-login backoff ----------

#[derive(Debug, Default)]
struct BackoffEntry {
    fails: VecDeque<i64>,
    lock_level: u32,
}

/// Per-peer-IP failed-login backoff. Pure over injected
/// time; the peer is the socket IP only (never
/// `x-forwarded-for`). Bounded: at most 1024 peer IPs
/// tracked, oldest evicted.
#[derive(Debug, Default)]
pub struct LoginBackoff {
    entries: HashMap<IpAddr, BackoffEntry>,
}

/// One failed attempt's answer shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailOutcome {
    /// Attempts left before lockout (401 shape).
    pub remaining: usize,
    /// `Some(secs)` when this failure answers 429.
    pub retry_after: Option<u64>,
}

impl LoginBackoff {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn prune(&mut self, now_ms: i64) {
        self.entries.retain(|_, entry| {
            while entry
                .fails
                .front()
                .is_some_and(|oldest| now_ms - oldest >= BACKOFF_WINDOW_MS)
            {
                entry.fails.pop_front();
            }
            !entry.fails.is_empty()
        });
    }

    /// `Some(retry_after_secs)` when `ip` is already at
    /// the failure threshold in the window. TOTP checks
    /// this *before* verifying a code (login gate and
    /// enable/disable): a 6-digit code verified first
    /// would stay brute-forceable past the threshold —
    /// every guess answered, a correct guess succeeding.
    /// While throttled even the correct code answers 429
    /// until the oldest failure leaves the window (at
    /// most [`BACKOFF_WINDOW_MS`]); the password factor
    /// keeps verify-first semantics (correct password
    /// always verified), only the code factor waits.
    pub fn throttled(&mut self, ip: IpAddr, now_ms: i64) -> Option<u64> {
        self.prune(now_ms);
        let entry = self.entries.get(&ip)?;
        if entry.fails.len() < BACKOFF_THRESHOLD {
            return None;
        }
        Some(entry.fails.front().map_or(1, |oldest| {
            let wait_ms = oldest + BACKOFF_WINDOW_MS - now_ms;
            u64::try_from((wait_ms + 999) / 1000).unwrap_or(1).max(1)
        }))
    }

    /// Record one failed verify. The first
    /// [`BACKOFF_THRESHOLD`] failures in the window answer
    /// 401 with `remaining` counting down; further failed
    /// attempts answer 429.
    pub fn record_failure(&mut self, ip: IpAddr, now_ms: i64) -> FailOutcome {
        self.prune(now_ms);
        if !self.entries.contains_key(&ip)
            && self.entries.len() >= BACKOFF_MAX_IPS
            && let Some(victim) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.fails.back().copied().unwrap_or(i64::MIN))
                .map(|(ip, _)| *ip)
        {
            self.entries.remove(&victim);
        }
        let entry = self.entries.entry(ip).or_default();
        let over = entry.fails.len() >= BACKOFF_THRESHOLD;
        let retry = entry.fails.front().map_or(1, |oldest| {
            let wait_ms = oldest + BACKOFF_WINDOW_MS - now_ms;
            u64::try_from((wait_ms + 999) / 1000).unwrap_or(1).max(1)
        });
        entry.fails.push_back(now_ms);
        while entry.fails.len() > 64 {
            entry.fails.pop_front();
        }
        if entry.fails.len() >= BACKOFF_THRESHOLD {
            entry.lock_level = entry.lock_level.max(1);
        }
        if over {
            entry.lock_level += 1;
            FailOutcome {
                remaining: 0,
                retry_after: Some(retry),
            }
        } else {
            FailOutcome {
                remaining: BACKOFF_THRESHOLD - entry.fails.len(),
                retry_after: None,
            }
        }
    }

    /// A correct password clears the IP's window.
    pub fn record_success(&mut self, ip: IpAddr) {
        self.entries.remove(&ip);
    }

    /// Live lockouts for `GET /api/security/lockouts`
    /// (Go row shape), newest lock first.
    pub fn list(&mut self, now_ms: i64) -> Vec<Value> {
        self.prune(now_ms);
        let mut rows: Vec<(i64, Value)> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.fails.len() >= BACKOFF_THRESHOLD)
            .map(|(ip, entry)| {
                let oldest = entry.fails.front().copied().unwrap_or(now_ms);
                let last = entry.fails.back().copied().unwrap_or(now_ms);
                (
                    last,
                    json!({
                        "ip": ip.to_string(),
                        "fails": entry.fails.len(),
                        "lockLevel": entry.lock_level,
                        "lockUntil": crate::keys::rfc3339_utc(oldest + BACKOFF_WINDOW_MS),
                        "lastFailAt": crate::keys::rfc3339_utc(last),
                    }),
                )
            })
            .collect();
        rows.sort_by_key(|(last, _)| std::cmp::Reverse(*last));
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// Clear exactly one IP's bucket (unlock action).
    pub fn unlock(&mut self, ip: &str) -> bool {
        ip.trim()
            .parse::<IpAddr>()
            .is_ok_and(|ip| self.entries.remove(&ip).is_some())
    }

    #[must_use]
    pub fn tracked(&self) -> usize {
        self.entries.len()
    }
}
