//! Per-key governance (G1+G2): domain types, budget
//! windows, rate counters and the pre-dial gate.
//!
//! Split out of `keys` (storage/auth) and `lib` (wiring)
//! on Jayden's code-quality order: `keys` owns the
//! `keys.sqlite3` columns and write parsing, this module
//! owns what the stored limits mean and when a request is
//! refused, and `lib` only routes/render lane envelopes.
//!
//! Semantics (Jayden/Pax criteria, 2026-12-24): expiry is
//! checked in `keys::authenticate` (identical 401 shape as
//! an unknown secret, no oracle); everything else is
//! enforced here, pre-dial, in `forward_chat` order
//! allowlist -> quota/budget -> concurrency -> RPM.
//! Ungoverned keys and the playground/no-key surface pass
//! untouched (zero counters). Quota/budget spend reads
//! activity (main row only, fusion legs excluded;
//! cached/reasoning are subsets of input/output and never
//! re-added; free/unpriced turns cost $0). Denials are
//! terminal: no activity row, upstream never dialed.

use std::collections::HashMap;

/// Milliseconds in a UTC day (budget windows, doctor
/// expiring horizon).
pub(crate) const DAY_MS: i64 = 86_400_000;
use std::sync::{Arc, Mutex};

/// Per-key governance (G1+G2). Zero/empty = unset =
/// unlimited; a key with all-zero governance is the
/// pre-governance key, byte-identical on every lane.
/// `limit_micros` is the period cost ceiling in USD micros
/// (Go/UI field; `budgetUsd` is accepted as an alias on
/// write and echoed on read). The reset marker is
/// (`quota_reset_after_id`, `quota_reset_at_ms`): activity
/// rows at or before the marker never count toward
/// `token_quota` or the period budget. The row-id half is
/// authoritative (a same-second/same-ms pre-reset row is
/// still excluded); the timestamp half covers activity-id
/// reuse after a clear.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyGovernance {
    pub allowed_models: Vec<String>,
    pub rate_limit_rpm: i64,
    pub rate_limit_concurrency: i64,
    pub token_quota: i64,
    pub limit_micros: i64,
    pub limit_tokens: i64,
    pub budget_period: String,
    pub alert_pct: i64,
    pub hard_cutoff: bool,
    pub quota_reset_at_ms: i64,
    pub quota_reset_after_id: i64,
}

impl KeyGovernance {
    /// Any enforced limit set (alert/metadata alone do not
    /// gate a request).
    #[must_use]
    pub fn any(&self) -> bool {
        !self.allowed_models.is_empty()
            || self.rate_limit_rpm > 0
            || self.rate_limit_concurrency > 0
            || self.token_quota > 0
            || self.limit_micros > 0
            || self.limit_tokens > 0
    }

    /// Allowlist verdict for one requested model: exact
    /// match, or the combo spelling either way
    /// (`fast` == `combo/fast`). Empty list allows all.
    #[must_use]
    pub fn model_allowed(&self, requested: &str) -> bool {
        if self.allowed_models.is_empty() {
            return true;
        }
        let bare = requested.strip_prefix("combo/").unwrap_or(requested);
        self.allowed_models.iter().any(|entry| {
            entry == requested || entry.strip_prefix("combo/").unwrap_or(entry) == bare
        })
    }
}

/// Budget window `(start_ms, end_ms)` in UTC for a period
/// (Go plan periods daily/weekly/monthly/total; weekly is
/// the ISO week, Monday 00:00 UTC — stated divergence risk
/// vs Go's window anchor, which the pin does not expose in
/// the budget read path). Empty period reads as monthly
/// (the policy modal's default). `total` never resets.
#[must_use]
pub fn period_window(period: &str, now_ms: i64) -> (i64, Option<i64>) {
    // Civil-date conversion reuses activity's helpers
    // (single implementation in the crate).
    use crate::activity::{civil_from_days, days_from_civil};

    let day_ms = DAY_MS;
    let days = now_ms.div_euclid(day_ms);
    match period {
        "daily" => (days * day_ms, Some((days + 1) * day_ms)),
        "weekly" => {
            // Epoch day 0 (1970-01-01) was a Thursday; ISO
            // weekday Mon=0..Sun=6 is (days + 3) mod 7.
            let weekday = (days + 3).rem_euclid(7);
            let start = days - weekday;
            (start * day_ms, Some((start + 7) * day_ms))
        }
        "total" => (0, None),
        _ => {
            let (year, month, _) = civil_from_days(days);
            let start = days_from_civil(year, month, 1);
            let (next_year, next_month) = if month == 12 {
                (year + 1, 1)
            } else {
                (year, month + 1)
            };
            let end = days_from_civil(next_year, next_month, 1);
            (start * day_ms, Some(end * day_ms))
        }
    }
}

/// Per-key rate counters (G1): fixed UTC-minute RPM
/// window and in-flight concurrency. In-memory only (a restart
/// resets windows; stated). One mutex in `AppState`; every
/// check-and-increment is atomic under it, so parallel
/// requests cannot both take the last slot.
#[derive(Debug, Default)]
pub struct RateLimiter {
    /// key id -> (window minute, count in window)
    rpm: HashMap<String, (i64, i64)>,
    /// key id -> in-flight count
    in_flight: HashMap<String, i64>,
}

impl RateLimiter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Consume one RPM slot in the current UTC minute.
    /// `Err(retry_after_secs)` when the window is full; the
    /// denied request does not consume a slot.
    ///
    /// # Errors
    /// `Err(retry_after_secs)` — seconds until the next UTC minute — when
    /// this key already consumed `limit` slots in the current minute.
    /// A non-positive `limit` never errors (limiter off).
    pub fn check_rpm(&mut self, key_id: &str, limit: i64, now_ms: i64) -> Result<(), u64> {
        if limit <= 0 {
            return Ok(());
        }
        let window = now_ms.div_euclid(60_000);
        // Prune stale windows so the map stays bounded by
        // keys active in the current minute.
        self.rpm.retain(|_, (w, _)| *w == window);
        let entry = self.rpm.entry(key_id.to_string()).or_insert((window, 0));
        if entry.1 >= limit {
            let retry = 60 - (now_ms.div_euclid(1000)).rem_euclid(60);
            return Err(u64::try_from(retry).unwrap_or(1).max(1));
        }
        entry.1 += 1;
        Ok(())
    }

    /// Take one concurrency slot; `false` when at cap. The
    /// caller must `release_concurrency` on every exit
    /// ([`ConcurrencyPermit`] does this in `Drop`, panic
    /// included).
    pub fn try_acquire_concurrency(&mut self, key_id: &str, cap: i64) -> bool {
        if cap <= 0 {
            return true;
        }
        let entry = self.in_flight.entry(key_id.to_string()).or_insert(0);
        if *entry >= cap {
            return false;
        }
        *entry += 1;
        true
    }

    pub fn release_concurrency(&mut self, key_id: &str) {
        if let Some(entry) = self.in_flight.get_mut(key_id) {
            *entry -= 1;
            if *entry <= 0 {
                self.in_flight.remove(key_id);
            }
        }
    }

    /// In-flight count for one key (fixtures/doctor).
    #[must_use]
    pub fn in_flight(&self, key_id: &str) -> i64 {
        self.in_flight.get(key_id).copied().unwrap_or(0)
    }
}

/// One governance refusal: HTTP status + lane-rendered
/// message/code + optional `Retry-After` seconds. `lib`
/// renders it in each lane's error shape; it must never go
/// through `client_error`, which remaps 403 to a provider
/// 503.
#[derive(Debug)]
pub struct GovernanceDenial {
    pub status: u16,
    pub message: String,
    pub code: &'static str,
    pub retry_after_secs: Option<u64>,
}

/// Concurrency slot held for one forward; released on drop
/// (every exit incl. panic unwind). `None` key = ungoverned
/// or no cap, zero cost.
pub struct ConcurrencyPermit {
    limiter: Option<Arc<Mutex<RateLimiter>>>,
    key_id: String,
}

impl Drop for ConcurrencyPermit {
    fn drop(&mut self) {
        if let Some(shared) = &self.limiter
            && let Ok(mut limiter) = shared.lock()
        {
            limiter.release_concurrency(&self.key_id);
        }
    }
}

/// USD micros -> dollars for display/read shapes. Micros
/// stay the stored/compared unit; this is presentation
/// only, so f64 precision beyond 2^53 micros is moot.
#[must_use]
#[allow(clippy::cast_precision_loss)] // display only, see above
pub fn micros_to_usd(micros: i64) -> f64 {
    micros as f64 / 1_000_000.0
}

/// Dollars -> USD micros, rounded and saturated.
/// Non-finite or non-positive input is 0 (callers validate
/// user input before this; activity costs are internal).
#[must_use]
#[allow(clippy::cast_possible_truncation)] // saturated above
pub fn usd_to_micros(usd: f64) -> i64 {
    if !usd.is_finite() || usd <= 0.0 {
        return 0;
    }
    (usd * 1_000_000.0).round().min(9_223_372_036_854_775_807.0) as i64
}

fn denial(
    status: u16,
    message: String,
    code: &'static str,
    retry_after_secs: Option<u64>,
) -> GovernanceDenial {
    tracing::warn!(code, "per-key governance denial");
    GovernanceDenial {
        status,
        message,
        code,
        retry_after_secs,
    }
}

/// Token-quota + period-budget ceiling check (G2). Reads
/// activity usage (main row only); `hardCutoff: false`
/// warns and allows. A poisoned activity lock fails
/// closed for this governed key.
fn check_spend(
    activity: &Mutex<crate::activity::ActivityStore>,
    identity: &crate::keys::AuthIdentity,
    now: i64,
) -> Result<(), GovernanceDenial> {
    let gov = &identity.governance;
    if gov.token_quota <= 0 && gov.limit_micros <= 0 && gov.limit_tokens <= 0 {
        return Ok(());
    }
    let usage = activity.lock().map(|store| {
        let (quota_tokens, _) = store.usage_for_key_after(
            &identity.id,
            0,
            gov.quota_reset_after_id,
            gov.quota_reset_at_ms,
        );
        let (window_start, window_end) = period_window(&gov.budget_period, now);
        let (period_tokens, spent_micros) = store.usage_for_key_after(
            &identity.id,
            window_start,
            gov.quota_reset_after_id,
            gov.quota_reset_at_ms,
        );
        (quota_tokens, period_tokens, spent_micros, window_end)
    });
    let Ok((quota_tokens, period_tokens, spent_micros, window_end)) = usage else {
        return Err(denial(
            503,
            "governance usage unavailable; failing closed for this \
             governed key"
                .to_string(),
            "governance_unavailable",
            Some(5),
        ));
    };
    let window_retry = window_end.map(|end| {
        u64::try_from(((end - now) + 999) / 1000)
            .unwrap_or(1)
            .max(1)
    });
    let exhausted: Option<(String, &'static str, Option<u64>)> =
        if gov.token_quota > 0 && quota_tokens >= gov.token_quota {
            Some((
                format!(
                    "token quota exhausted for this API key \
                     ({quota_tokens}/{} tokens)",
                    gov.token_quota
                ),
                "quota_exceeded",
                None,
            ))
        } else if gov.limit_tokens > 0 && period_tokens >= gov.limit_tokens {
            Some((
                format!(
                    "period token budget exhausted for this API key \
                     ({period_tokens}/{} tokens)",
                    gov.limit_tokens
                ),
                "budget_exceeded",
                window_retry,
            ))
        } else if gov.limit_micros > 0 && spent_micros >= gov.limit_micros {
            Some((
                format!(
                    "period budget exhausted for this API key \
                     (${:.2}/${:.2})",
                    micros_to_usd(spent_micros),
                    micros_to_usd(gov.limit_micros)
                ),
                "budget_exceeded",
                window_retry,
            ))
        } else {
            None
        };
    if let Some((message, code, retry)) = exhausted {
        if gov.hard_cutoff {
            return Err(denial(429, message, code, retry));
        }
        tracing::warn!(code, "governance ceiling reached, hardCutoff off: allowing");
    }
    Ok(())
}

/// Concurrency + RPM check (G1). Concurrency first: its
/// denial must not burn an RPM slot; an RPM denial drops
/// the permit. A poisoned limiter lock fails closed.
fn check_rate(
    limiter: &Arc<Mutex<RateLimiter>>,
    identity: &crate::keys::AuthIdentity,
    now: i64,
) -> Result<ConcurrencyPermit, GovernanceDenial> {
    let gov = &identity.governance;
    let mut permit = ConcurrencyPermit {
        limiter: None,
        key_id: String::new(),
    };
    if gov.rate_limit_concurrency > 0 {
        match limiter.lock() {
            Ok(mut shared) => {
                if !shared.try_acquire_concurrency(&identity.id, gov.rate_limit_concurrency) {
                    return Err(denial(
                        429,
                        format!(
                            "concurrency limit reached for this API \
                             key ({} in flight)",
                            gov.rate_limit_concurrency
                        ),
                        "concurrency_exceeded",
                        Some(1),
                    ));
                }
            }
            Err(_) => return Err(limiter_unavailable()),
        }
        permit = ConcurrencyPermit {
            limiter: Some(limiter.clone()),
            key_id: identity.id.clone(),
        };
    }
    if gov.rate_limit_rpm > 0 {
        let verdict = limiter
            .lock()
            .map(|mut shared| shared.check_rpm(&identity.id, gov.rate_limit_rpm, now));
        match verdict {
            Ok(Ok(())) => {}
            Ok(Err(retry)) => {
                drop(permit);
                return Err(denial(
                    429,
                    format!(
                        "rate limit exceeded for this API key \
                         ({} requests/minute)",
                        gov.rate_limit_rpm
                    ),
                    "rate_limit_exceeded",
                    Some(retry),
                ));
            }
            Err(_) => {
                drop(permit);
                return Err(limiter_unavailable());
            }
        }
    }
    Ok(permit)
}

fn limiter_unavailable() -> GovernanceDenial {
    denial(
        503,
        "rate limiter unavailable; failing closed for this governed key".to_string(),
        "governance_unavailable",
        Some(5),
    )
}

/// Governance gate (G1+G2), pre-dial in `forward_chat`
/// (lib wiring only; the logic lives here):
/// allowlist -> quota/budget -> concurrency -> RPM.
/// Ungoverned keys and the playground/no-key surface pass
/// untouched (zero counters). Denials are terminal: no
/// activity row, upstream never dialed. The returned
/// permit holds the concurrency slot for the whole
/// forward (streaming included; replies are buffered).
///
/// # Errors
/// A [`GovernanceDenial`] when the requested model is outside the
/// key's allowlist (403), the token quota or budget window is
/// exhausted (429), the concurrency cap is already in flight (429),
/// or the per-minute rate limit is full (429 with retry-after).
/// Poisoned limiter/activity locks deny fail-closed (503) for
/// governed keys instead of passing traffic.
pub fn gate(
    limiter: &Arc<Mutex<RateLimiter>>,
    activity: &Mutex<crate::activity::ActivityStore>,
    identity: Option<&crate::keys::AuthIdentity>,
    requested: &str,
    now: i64,
) -> Result<ConcurrencyPermit, GovernanceDenial> {
    let Some(identity) = identity else {
        return Ok(ConcurrencyPermit {
            limiter: None,
            key_id: String::new(),
        });
    };
    let gov = &identity.governance;
    if !gov.any() {
        return Ok(ConcurrencyPermit {
            limiter: None,
            key_id: String::new(),
        });
    }
    if !gov.model_allowed(requested) {
        return Err(denial(
            403,
            format!("model {requested} is not allowed for this API key"),
            "model_not_allowed",
            None,
        ));
    }
    check_spend(activity, identity, now)?;
    check_rate(limiter, identity, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(year: i64, month: i64, day: i64, hour: i64) -> i64 {
        crate::activity::days_from_civil(
            year,
            u32::try_from(month).unwrap(),
            u32::try_from(day).unwrap(),
        ) * DAY_MS
            + hour * 3_600_000
    }

    #[test]
    fn period_windows_utc() {
        // 2026-12-24T12:00:00Z is a Thursday.
        let now = ms(2026, 12, 24, 12);
        assert_eq!(
            period_window("daily", now),
            (ms(2026, 12, 24, 0), Some(ms(2026, 12, 25, 0)))
        );
        // Weekly = ISO Monday 2026-12-21.
        assert_eq!(
            period_window("weekly", now),
            (ms(2026, 12, 21, 0), Some(ms(2026, 12, 28, 0)))
        );
        assert_eq!(
            period_window("monthly", now),
            (ms(2026, 12, 1, 0), Some(ms(2027, 1, 1, 0)))
        );
        assert_eq!(period_window("total", now), (0, None));
        // Empty period = monthly (modal default); leap Feb.
        assert_eq!(
            period_window("", ms(2028, 2, 29, 23)),
            (ms(2028, 2, 1, 0), Some(ms(2028, 3, 1, 0)))
        );
    }

    #[test]
    fn rate_limiter_rpm_concurrency_atomic() {
        let mut limiter = RateLimiter::new();
        let t0 = ms(2026, 12, 24, 12) + 30_000;
        assert!(limiter.check_rpm("k", 2, t0).is_ok());
        assert!(limiter.check_rpm("k", 2, t0 + 1000).is_ok());
        // Third in the same UTC minute: Retry-After to the
        // next minute; a denied request consumes no slot.
        assert_eq!(limiter.check_rpm("k", 2, t0 + 2000), Err(28));
        assert_eq!(limiter.check_rpm("k", 2, t0 + 3000), Err(27));
        // Next minute resets; other keys unaffected; 0 = off.
        assert!(limiter.check_rpm("k", 2, t0 + 30_000).is_ok());
        assert!(limiter.check_rpm("other", 1, t0).is_ok());
        assert!(limiter.check_rpm("k", 0, t0).is_ok());
        // Concurrency cap + release.
        assert!(limiter.try_acquire_concurrency("k", 1));
        assert!(!limiter.try_acquire_concurrency("k", 1));
        limiter.release_concurrency("k");
        assert!(limiter.try_acquire_concurrency("k", 1));
        limiter.release_concurrency("k");
        assert_eq!(limiter.in_flight("k"), 0);
        // Parallel: 16 threads race for 4 RPM slots + 3
        // concurrency slots; exactly the caps win.
        let shared = Arc::new(Mutex::new(RateLimiter::new()));
        let wins = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let conc_wins = Arc::new(std::sync::atomic::AtomicI64::new(0));
        std::thread::scope(|scope| {
            for _ in 0..16 {
                let shared = shared.clone();
                let wins = wins.clone();
                let conc_wins = conc_wins.clone();
                scope.spawn(move || {
                    let mut limiter = shared.lock().unwrap();
                    if limiter.check_rpm("race", 4, t0).is_ok() {
                        wins.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    if limiter.try_acquire_concurrency("race", 3) {
                        conc_wins.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                });
            }
        });
        assert_eq!(wins.load(std::sync::atomic::Ordering::SeqCst), 4);
        assert_eq!(conc_wins.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn gate_denials_and_permit() {
        let dir = std::env::temp_dir().join(format!("gov-gate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let limiter = Arc::new(Mutex::new(RateLimiter::new()));
        let activity = Mutex::new(crate::activity::ActivityStore::open_with_tz(
            &dir,
            crate::activity::Tz::fixed(0),
        ));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
        let identity = |gov: KeyGovernance| crate::keys::AuthIdentity {
            id: "key-1".to_string(),
            name: "Gov".to_string(),
            display: "sk-a\u{2022}\u{2022}\u{2022}".to_string(),
            governance: gov,
        };
        let run = |gov: KeyGovernance, model: &str| {
            gate(&limiter, &activity, Some(&identity(gov)), model, now)
        };
        // Ungoverned + no-key pass untouched.
        assert!(gate(&limiter, &activity, None, "big-pickle", now).is_ok());
        assert!(run(KeyGovernance::default(), "x").is_ok());
        // Allowlist denial: 403 named, combo spelling passes.
        let gov = KeyGovernance {
            allowed_models: vec!["combo/fast".to_string()],
            ..KeyGovernance::default()
        };
        let denial = run(gov.clone(), "big-pickle").err().expect("denied");
        assert_eq!((denial.status, denial.code), (403, "model_not_allowed"));
        assert!(run(gov, "fast").is_ok());
        // Seed activity: 150 tokens, $0.25 for key-1.
        {
            let mut store = activity.lock().unwrap();
            store.record(
                crate::activity::Input {
                    kind: "chat".to_string(),
                    model: "big-pickle".to_string(),
                    requested_model: "big-pickle".to_string(),
                    upstream: "zen".to_string(),
                    input_tokens: 100,
                    output_tokens: 50,
                    cost: 0.25,
                    status: "ok".to_string(),
                    api_key_id: "key-1".to_string(),
                    ..crate::activity::Input::default()
                },
                now,
            );
        }
        // Token quota exhausted: 429 quota_exceeded, no retry.
        let gov = KeyGovernance {
            token_quota: 150,
            hard_cutoff: true,
            ..KeyGovernance::default()
        };
        let denial = run(gov, "big-pickle").err().expect("quota denied");
        assert_eq!((denial.status, denial.code), (429, "quota_exceeded"));
        assert_eq!(denial.retry_after_secs, None);
        // Budget exhausted: 429 budget_exceeded + window retry.
        let gov = KeyGovernance {
            limit_micros: 250_000,
            budget_period: "daily".to_string(),
            hard_cutoff: true,
            ..KeyGovernance::default()
        };
        let denial = run(gov.clone(), "big-pickle").err().expect("budget denied");
        assert_eq!((denial.status, denial.code), (429, "budget_exceeded"));
        assert!(denial.retry_after_secs.is_some_and(|s| s > 0));
        // hardCutoff off: warn + allow.
        let gov = KeyGovernance {
            hard_cutoff: false,
            ..gov
        };
        assert!(run(gov, "big-pickle").is_ok());
        // RPM 2: third in the minute denied with Retry-After.
        let gov = KeyGovernance {
            rate_limit_rpm: 2,
            hard_cutoff: true,
            ..KeyGovernance::default()
        };
        assert!(run(gov.clone(), "big-pickle").is_ok());
        assert!(run(gov.clone(), "big-pickle").is_ok());
        let denial = run(gov, "big-pickle").err().expect("rpm denied");
        assert_eq!((denial.status, denial.code), (429, "rate_limit_exceeded"));
        assert!(
            denial
                .retry_after_secs
                .is_some_and(|s| (1..=60).contains(&s))
        );
        // Concurrency 1: held permit blocks, drop releases.
        let gov = KeyGovernance {
            rate_limit_concurrency: 1,
            hard_cutoff: true,
            ..KeyGovernance::default()
        };
        let permit = run(gov.clone(), "big-pickle").expect("first slot");
        let denial = run(gov.clone(), "big-pickle")
            .err()
            .expect("concurrency denied");
        assert_eq!(denial.code, "concurrency_exceeded");
        drop(permit);
        assert!(run(gov, "big-pickle").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
