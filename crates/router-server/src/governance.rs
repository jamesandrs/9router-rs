//! Per-key governance (G1+G2): domain types, budget
//! windows, rate counters and the pre-dial gate.
//!
//! Split out of `keys` (storage/auth) and `lib` (wiring)
//! on Jayden's code-quality order: `keys` owns the
//! `keys.sqlite3` columns and write parsing, this module
//! owns what the stored limits mean and when a request is
//! refused, and `lib` only routes/render lane envelopes.
//!
//! Semantics: expiry in `keys::authenticate`; rest
//! enforced pre-dial, order allowlist -> session caps
//! (V5) -> quota/budget -> context -> TPM -> queue/
//! concurrency -> RPM -> RPH -> RPD. Ungoverned/no-key
//! pass untouched; denials terminal, no activity row.

use router_core::convert::{float64_from_i64, saturating_int64};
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
pub struct KeyPolicy {
    pub allowed_models: Vec<String>,
    pub rate_limit_rpm: i64,
    pub rate_limit_tpm: i64,
    pub rate_limit_rph: i64,
    pub rate_limit_rpd: i64,
    pub rate_limit_concurrency: i64,
    /// Per-request context ceiling in tokens (V2); 0 = the
    /// model's own window applies. Trim-then-refuse in
    /// [`context::apply_context_limit`].
    pub context_limit: i64,
    /// Queue wait budget in ms (V3); 0 = Go default:
    /// 60s when the key sets its own concurrency cap,
    /// no queue otherwise. Explicit value queues for
    /// concurrency/RPM/RPH/RPD admission (TPM never queues).
    pub queue_timeout_ms: i64,
    pub token_quota: i64,
    pub limit_micros: i64,
    /// Temporary budget top-up (V4, Go #2723): while
    /// `now < temp_budget_expiry` (RFC3339) the effective
    /// period cost ceiling is `limit_micros + raise`;
    /// base never edited, reverts at read time, replace
    /// never stacks. 0/"" = no raise.
    pub temp_budget_increase_micros: i64,
    pub temp_budget_expiry: String,
    /// Per-session spend ceiling in USD micros (V5);
    /// 0 = off. In-memory settled counter, 24h idle
    /// evict ([`session`]).
    pub max_budget_per_session: i64,
    /// Per-session admitted-call ceiling (V5); 0 = off.
    pub max_iterations: i64,
    /// Refuse sessionless calls (V5).
    pub require_session_id: bool,
    pub limit_tokens: i64,
    pub budget_period: String,
    pub alert_pct: i64,
    pub hard_cutoff: bool,
    pub quota_reset_at_ms: i64,
    pub quota_reset_after_id: i64,
    /// Assigned plan id (V6); empty = no plan.
    pub plan_id: String,
    /// Cap came only from global default: no 60s queue (V6).
    pub global_concurrency_only: bool,
}

impl KeyPolicy {
    /// Any enforced limit set (alert/metadata alone do not
    /// gate a request).
    #[must_use]
    pub fn any(&self) -> bool {
        !self.allowed_models.is_empty()
            || self.rate_limit_rpm > 0
            || self.rate_limit_tpm > 0
            || self.rate_limit_rph > 0
            || self.rate_limit_rpd > 0
            || self.rate_limit_concurrency > 0
            || self.context_limit > 0
            || self.queue_timeout_ms > 0
            || self.token_quota > 0
            || self.limit_micros > 0
            || self.temp_budget_increase_micros > 0
            || self.limit_tokens > 0
            || self.session_caps_armed()
    }

    /// Any per-session cap set (V5, Go
    /// `enforceSessionCaps` inert check).
    #[must_use]
    pub fn session_caps_armed(&self) -> bool {
        self.max_budget_per_session > 0 || self.max_iterations > 0 || self.require_session_id
    }

    /// Effective queue wait (Go `limitsFor`): explicit
    /// `queueTimeoutMs` wins; else a key-set concurrency
    /// cap queues up to the 60s default; else no queue
    /// (immediate refusal, pre-V3 behaviour).
    #[must_use]
    pub fn effective_queue_timeout_ms(&self) -> i64 {
        if self.queue_timeout_ms > 0 {
            self.queue_timeout_ms
        } else if self.rate_limit_concurrency > 0 && !self.global_concurrency_only {
            60_000
        } else {
            0
        }
    }

    /// Allowlist verdict for one requested model: exact
    /// match, or the combo / Zen / Kilo spelling either
    /// way (`fast` == `combo/fast`, `hy4-flash` ==
    /// `oc/hy4-flash`, `kilo-auto/free` ==
    /// `kc/kilo-auto/free` — `/v1/models` publishes the
    /// prefixed spelling, Harry 2026-12-30). Only
    /// `combo/`/`oc/`/`kc/` strip; custom prefixes stay
    /// exact. Empty list allows all.
    #[must_use]
    pub fn model_allowed(&self, requested: &str) -> bool {
        fn split(id: &str) -> (Option<&str>, &str) {
            for prefix in ["combo/", "oc/", "kc/"] {
                if let Some(rest) = id.strip_prefix(prefix) {
                    return (Some(prefix), rest);
                }
            }
            (None, id)
        }
        if self.allowed_models.is_empty() {
            return true;
        }
        let (req_prefix, req_bare) = split(requested);
        self.allowed_models.iter().any(|entry| {
            let (entry_prefix, entry_bare) = split(entry);
            entry_bare == req_bare
                && (entry_prefix.is_none() || req_prefix.is_none() || entry_prefix == req_prefix)
        })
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
    /// key id -> admitted request stamps (ms), one shared
    /// list serving the sliding RPH/RPD windows (Go
    /// `slidingWindow`); pruned to the widest active span.
    stamps: HashMap<String, std::collections::VecDeque<i64>>,
    /// key id -> TPM token bucket (Go `tokenBucket`).
    buckets: HashMap<String, TokenBucket>,
    /// key id -> in-flight count
    in_flight: HashMap<String, i64>,
    /// key id -> FIFO queue tickets (V3; Go `waitQueue`).
    queues: HashMap<String, std::collections::VecDeque<u64>>,
    next_ticket: u64,
    /// (key id, session id) -> session counters (V5).
    sessions: HashMap<(String, String), session::Usage>,
}

/// TPM bucket: continuous refill at `tpm` per minute,
/// capped at `tpm` (Go `checkTPM`).
#[derive(Debug)]
struct TokenBucket {
    tokens: f64,
    last_refill_ms: i64,
}

/// Bucket capacity as f64 (limits are validated counts;
/// precision past 2^53 is moot for a rate bucket).
fn bucket_cap(tpm: i64) -> f64 {
    router_core::convert::float64_from_i64(tpm)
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

    /// Sliding-window verdict for RPH/RPD without consuming:
    /// `Err(retry_after_secs)` naming the first full axis
    /// (hour before day), retry from the oldest live stamp
    /// in that axis's own window (Go `windowRetryAfter`).
    /// Prunes stamps older than the widest active span.
    fn check_windows(
        &mut self,
        key_id: &str,
        rph: i64,
        rpd: i64,
        now_ms: i64,
    ) -> Result<(), (&'static str, i64, u64)> {
        let widest = if rpd > 0 {
            DAY_MS
        } else if rph > 0 {
            3_600_000
        } else {
            return Ok(());
        };
        let stamps = self.stamps.entry(key_id.to_string()).or_default();
        while stamps.front().is_some_and(|s| *s <= now_ms - widest) {
            stamps.pop_front();
        }
        for (axis, limit, span) in [("rph", rph, 3_600_000), ("rpd", rpd, DAY_MS)] {
            if limit <= 0 {
                continue;
            }
            let live: Vec<i64> = stamps
                .iter()
                .copied()
                .filter(|s| *s > now_ms - span)
                .collect();
            if i64::try_from(live.len()).unwrap_or(i64::MAX) >= limit {
                let oldest = live.first().copied().unwrap_or(now_ms);
                let retry = (oldest + span - now_ms).div_euclid(1000) + 1;
                return Err((axis, limit, u64::try_from(retry).unwrap_or(1).max(1)));
            }
        }
        Ok(())
    }

    /// Record one admitted stamp for RPH/RPD (only after
    /// every axis passed: all-or-nothing admission).
    fn record_stamp(&mut self, key_id: &str, now_ms: i64) {
        self.stamps
            .entry(key_id.to_string())
            .or_default()
            .push_back(now_ms);
    }

    /// Charge the TPM bucket `charge` estimated prompt
    /// tokens (Go `checkTPM`): refill `tpm`/minute since the
    /// last charge, cap at `tpm`, refuse without consuming
    /// when short. `Err(retry_after_secs)` from the deficit
    /// over the refill rate (Go `tpmRetryAfter`).
    ///
    /// # Errors
    /// Seconds until the bucket refills enough for `charge`.
    pub fn check_tpm(
        &mut self,
        key_id: &str,
        tpm: i64,
        charge: i64,
        now_ms: i64,
    ) -> Result<(), u64> {
        if tpm <= 0 || charge <= 0 {
            return Ok(());
        }
        let bucket = self
            .buckets
            .entry(key_id.to_string())
            .or_insert(TokenBucket {
                tokens: bucket_cap(tpm),
                last_refill_ms: now_ms,
            });
        let cap = bucket_cap(tpm);
        if bucket.tokens > cap {
            bucket.tokens = cap;
        }
        let elapsed_ms = now_ms - bucket.last_refill_ms;
        if elapsed_ms > 0 {
            let refill = float64_from_i64(elapsed_ms) / 60_000.0 * cap;
            bucket.tokens = (bucket.tokens + refill).min(cap);
            bucket.last_refill_ms = now_ms;
        }
        let charge_f = float64_from_i64(charge);
        if bucket.tokens < charge_f {
            let deficit = charge_f - bucket.tokens;
            let retry = router_core::convert::saturating_u64(deficit / cap * 60.0) + 1;
            return Err(retry.max(1));
        }
        bucket.tokens -= charge_f;
        Ok(())
    }

    /// Settle a TPM reservation against real usage (Go
    /// `SettleTokenUsage`): only an under-estimate is
    /// corrected, floored at zero; surplus is never
    /// refunded, so overstating a prompt cannot bank credit.
    pub fn settle_tpm(&mut self, key_id: &str, tpm: i64, reserved: i64, actual: i64) {
        if tpm <= 0 || actual <= reserved {
            return;
        }
        if let Some(bucket) = self.buckets.get_mut(key_id) {
            bucket.tokens = (bucket.tokens - float64_from_i64(actual - reserved)).max(0.0);
        }
    }

    /// Refund a TPM charge for a request a later axis
    /// refused before dispatch (Go `RefundTPM`), capped at
    /// the bucket limit.
    pub fn refund_tpm(&mut self, key_id: &str, tpm: i64, amount: i64) {
        if tpm <= 0 || amount <= 0 {
            return;
        }
        if let Some(bucket) = self.buckets.get_mut(key_id) {
            bucket.tokens = (bucket.tokens + float64_from_i64(amount)).min(bucket_cap(tpm));
        }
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
pub struct Denial {
    pub status: u16,
    pub message: String,
    pub code: &'static str,
    pub retry_after_secs: Option<u64>,
    /// Extra response headers (V5 session caps:
    /// `X-Budget-*` / `X-Session-Iteration-*`, Go parity).
    pub headers: Vec<(&'static str, String)>,
}

/// Concurrency slot held for one forward; released on drop
/// (every exit incl. panic unwind). `None` key = ungoverned
/// or no cap, zero cost.
pub struct ConcurrencyPermit {
    limiter: Option<Arc<Mutex<RateLimiter>>>,
    key_id: String,
    /// TPM reservation taken at the gate (limit + charged
    /// estimate), settled against real usage after the
    /// forward; zero = no TPM charge.
    tpm_limit: i64,
    tpm_reserved: i64,
}

impl ConcurrencyPermit {
    fn none() -> Self {
        Self {
            limiter: None,
            key_id: String::new(),
            tpm_limit: 0,
            tpm_reserved: 0,
        }
    }

    /// Reconcile the TPM reservation with metered usage
    /// (input+output). No-op without a reservation; a
    /// poisoned limiter keeps the estimate charge (the
    /// safe direction), never refunds.
    pub fn settle_tpm(&self, limiter: &Arc<Mutex<RateLimiter>>, actual_tokens: i64) {
        if self.tpm_limit > 0
            && let Ok(mut shared) = limiter.lock()
        {
            shared.settle_tpm(
                &self.key_id,
                self.tpm_limit,
                self.tpm_reserved,
                actual_tokens,
            );
        }
    }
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
pub fn micros_to_usd(micros: i64) -> f64 {
    float64_from_i64(micros) / 1_000_000.0
}

/// Dollars -> USD micros, rounded and saturated.
/// Non-finite or non-positive input is 0 (callers validate
/// user input before this; activity costs are internal).
#[must_use]
pub fn usd_to_micros(usd: f64) -> i64 {
    if !usd.is_finite() || usd <= 0.0 {
        return 0;
    }
    saturating_int64((usd * 1_000_000.0).round().min(9_223_372_036_854_775_807.0))
}

fn denial(
    status: u16,
    message: String,
    code: &'static str,
    retry_after_secs: Option<u64>,
) -> Denial {
    tracing::warn!(code, "per-key governance denial");
    Denial {
        status,
        message,
        code,
        retry_after_secs,
        headers: Vec::new(),
    }
}

/// Token-quota + period-budget ceiling check (G2). Reads
/// activity usage (main row only); `hardCutoff: false`
/// warns and allows. A poisoned activity lock fails
/// closed for this governed key.
fn check_spend(
    activity: &Mutex<crate::activity::Store>,
    identity: &crate::keys::AuthIdentity,
    now: i64,
) -> Result<(), Denial> {
    let gov = &identity.governance;
    // V4 slot: temp raise folds into the quota/budget
    // step (allowlist -> quota/budget[temp-raise ceiling]
    // -> context -> TPM -> queue/concurrency -> RPM ->
    // RPH -> RPD), read-time reversion at `now`.
    let effective_micros = gov.effective_limit_micros(now);
    if gov.token_quota <= 0 && effective_micros <= 0 && gov.limit_tokens <= 0 {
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
        } else if effective_micros > 0 && spent_micros >= effective_micros {
            Some((
                format!(
                    "period budget exhausted for this API key \
                     (${:.2}/${:.2})",
                    micros_to_usd(spent_micros),
                    micros_to_usd(effective_micros)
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

/// TPM + concurrency + RPM/RPH/RPD check. TPM is charged
/// first (Go order, not queueable); a later axis refusing
/// refunds the charge in full, since the request never
/// dispatches. Admission is all-or-nothing under one lock:
/// concurrency, RPM, RPH and RPD are peeked before any
/// slot/stamp is consumed, so a refusal burns nothing.
/// A poisoned limiter lock fails closed. This is the
/// non-queueing path; [`queue::gate_rate_queued`] waits
/// FIFO up to the effective queue timeout instead of
/// refusing at the admission step.
fn check_rate(
    limiter: &Arc<Mutex<RateLimiter>>,
    identity: &crate::keys::AuthIdentity,
    now: i64,
    prompt_tokens: i64,
) -> Result<ConcurrencyPermit, Denial> {
    let mut permit = queue::charge_tpm(limiter, identity, now, prompt_tokens)?;
    if !queue::needs_admission(&identity.governance) {
        return Ok(permit);
    }
    let verdict = limiter
        .lock()
        .map(|mut shared| queue::admit_locked(&mut shared, limiter, identity, now, &mut permit));
    match verdict {
        Ok(None) => Ok(permit),
        Ok(Some(denial)) => {
            queue::refund_tpm_charge(limiter, &permit);
            Err(denial)
        }
        Err(_) => {
            queue::refund_tpm_charge(limiter, &permit);
            Err(limiter_unavailable())
        }
    }
}

/// Peek concurrency/RPM/RPH/RPD without consuming any;
/// the first full axis (in gate order) names the denial.
fn admission_denial(
    shared: &mut RateLimiter,
    gov: &KeyPolicy,
    key_id: &str,
    now: i64,
) -> Option<Denial> {
    if gov.rate_limit_concurrency > 0 && shared.in_flight(key_id) >= gov.rate_limit_concurrency {
        return Some(denial(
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
    if gov.rate_limit_rpm > 0 {
        // Peek the fixed minute window without consuming.
        let window = now.div_euclid(60_000);
        let count = shared
            .rpm
            .get(key_id)
            .filter(|(w, _)| *w == window)
            .map_or(0, |(_, c)| *c);
        if count >= gov.rate_limit_rpm {
            let retry = 60 - now.div_euclid(1000).rem_euclid(60);
            return Some(denial(
                429,
                format!(
                    "rate limit exceeded for this API key \
                     ({} requests/minute)",
                    gov.rate_limit_rpm
                ),
                "rate_limit_exceeded",
                Some(u64::try_from(retry).unwrap_or(1).max(1)),
            ));
        }
    }
    if let Err((axis, limit, retry)) =
        shared.check_windows(key_id, gov.rate_limit_rph, gov.rate_limit_rpd, now)
    {
        let unit = if axis == "rph" { "hour" } else { "day" };
        return Some(denial(
            429,
            format!("rate limit exceeded for this API key ({limit} requests/{unit})"),
            "rate_limit_exceeded",
            Some(retry),
        ));
    }
    None
}

fn limiter_unavailable() -> Denial {
    denial(
        503,
        "rate limiter unavailable; failing closed for this governed key".to_string(),
        "governance_unavailable",
        Some(5),
    )
}

/// Governance gate (G1+G2), pre-dial in `forward_chat`
/// (lib wiring only; the logic lives here):
/// allowlist -> quota/budget -> TPM -> concurrency ->
/// RPM -> RPH -> RPD.
/// Ungoverned keys and the playground/no-key surface pass
/// untouched (zero counters). Denials are terminal: no
/// activity row, upstream never dialed. The returned
/// permit holds the concurrency slot for the whole
/// forward (streaming included; replies are buffered).
///
/// # Errors
/// A [`Denial`] when the requested model is outside the
/// key's allowlist (403), the token quota or budget window is
/// exhausted (429), the concurrency cap is already in flight (429),
/// or the per-minute rate limit is full (429 with retry-after).
/// Poisoned limiter/activity locks deny fail-closed (503) for
/// governed keys instead of passing traffic.
pub fn gate(
    limiter: &Arc<Mutex<RateLimiter>>,
    activity: &Mutex<crate::activity::Store>,
    identity: Option<&crate::keys::AuthIdentity>,
    requested: &str,
    now: i64,
) -> Result<ConcurrencyPermit, Denial> {
    gate_with_estimate(limiter, activity, identity, requested, now, 0)
}

/// [`gate`] with the TPM prompt estimate for chat lanes
/// (media lanes charge 0: no prompt body to size, RPH/RPD
/// still count the request).
///
/// # Errors
/// Same denials as [`gate`], plus TPM bucket exhaustion
/// (429 `rate_limit_exceeded` with refill retry-after).
pub fn gate_with_estimate(
    limiter: &Arc<Mutex<RateLimiter>>,
    activity: &Mutex<crate::activity::Store>,
    identity: Option<&crate::keys::AuthIdentity>,
    requested: &str,
    now: i64,
    prompt_tokens: i64,
) -> Result<ConcurrencyPermit, Denial> {
    gate_pre(activity, identity, requested, now)?;
    gate_rate(limiter, identity, now, prompt_tokens)
}

/// Allowlist + quota/budget half of the gate. Split from
/// [`gate_rate`] so the V2 context trim can run between
/// them: allowlist/quota precedence is preserved, and the
/// TPM charge then measures the trimmed body that actually
/// dispatches (Go charges TPM in middleware before its
/// handler-side trim; stated divergence, never charging
/// for history that is not sent).
///
/// # Errors
/// 403 `model_not_allowed`, 429 quota/budget, 503
/// fail-closed on a poisoned activity lock.
pub fn gate_pre(
    activity: &Mutex<crate::activity::Store>,
    identity: Option<&crate::keys::AuthIdentity>,
    requested: &str,
    now: i64,
) -> Result<(), Denial> {
    gate_allowlist(identity, requested)?;
    gate_spend(activity, identity, now)
}

/// Allowlist half of [`gate_pre`] (V5 session gate
/// slots after this, before quota/budget).
///
/// # Errors
/// 403 `model_not_allowed`.
pub fn gate_allowlist(
    identity: Option<&crate::keys::AuthIdentity>,
    requested: &str,
) -> Result<(), Denial> {
    let Some(identity) = identity else {
        return Ok(());
    };
    let gov = &identity.governance;
    if gov.any() && !gov.model_allowed(requested) {
        return Err(denial(
            403,
            format!("model {requested} is not allowed for this API key"),
            "model_not_allowed",
            None,
        ));
    }
    Ok(())
}

/// Quota/budget half of [`gate_pre`].
/// # Errors
/// 429 quota/budget, 503 poisoned activity.
pub fn gate_spend(
    activity: &Mutex<crate::activity::Store>,
    identity: Option<&crate::keys::AuthIdentity>,
    now: i64,
) -> Result<(), Denial> {
    let Some(identity) = identity else {
        return Ok(());
    };
    if !identity.governance.any() {
        return Ok(());
    }
    check_spend(activity, identity, now)
}

/// TPM + concurrency + RPM/RPH/RPD half of the gate (see
/// [`gate_pre`] for why the halves are split).
///
/// # Errors
/// 429 rate/concurrency denials with retry-after; 503
/// fail-closed on a poisoned limiter lock.
pub fn gate_rate(
    limiter: &Arc<Mutex<RateLimiter>>,
    identity: Option<&crate::keys::AuthIdentity>,
    now: i64,
    prompt_tokens: i64,
) -> Result<ConcurrencyPermit, Denial> {
    let Some(identity) = identity else {
        return Ok(ConcurrencyPermit::none());
    };
    if !identity.governance.any() {
        return Ok(ConcurrencyPermit::none());
    }
    check_rate(limiter, identity, now, prompt_tokens)
}

pub mod context;
pub mod plans;
pub mod queue;
pub mod session;
pub mod temp;

pub use plans::{GlobalDefaults, PlanPolicy};
pub use queue::{gate_queued, gate_rate_queued};
pub use temp::period_window;

pub use context::{estimate_prompt_tokens, estimate_prompt_tokens_map};

#[cfg(test)]
mod tests;
