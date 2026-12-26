//! Governance V3 queue: FIFO wait for admission.
//!
//! Go `AcquireWithWindows` @`82f140b`: TPM is charged
//! before the queue and never queues; concurrency/RPM/
//! RPH/RPD admission waits FIFO per key up to the
//! effective queue timeout (explicit `queueTimeoutMs`,
//! else 60s when the key sets its own concurrency cap,
//! else no queue). Depth cap 1024 per key (Go
//! `DefaultMaxQueueDepth`); past it, refuse at once.
//! Timeout refusal: 429, `Retry-After` is queue
//! seconds plus one (Go `queueRetryAfter`), scope
//! concurrency when
//! capped else the request windows. The TPM charge is
//! refunded on timeout/depth/poison. A dropped waiter
//! (client hangup) removes its ticket via `Drop`, so it
//! is never granted a slot for nobody (Go ctx cancel).
//! Enforcement slot unchanged (allowlist, quota/budget,
//! context, TPM, then the queue wait, then concurrency,
//! RPM, RPH, RPD); admission stays all-or-nothing.
//! Hand-written: the queue is timing/state behaviour with
//! no recordable pure handler; declared in the ledger.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{
    ConcurrencyPermit, Denial, KeyPolicy, RateLimiter, admission_denial, denial,
    limiter_unavailable,
};

/// Go `DefaultMaxQueueDepth`.
const MAX_QUEUE_DEPTH: usize = 1024;
/// Poll cadence while parked; admission is re-checked
/// under the limiter lock, head-of-queue only.
const POLL: Duration = Duration::from_millis(5);

pub(super) fn needs_admission(gov: &KeyPolicy) -> bool {
    gov.rate_limit_concurrency > 0
        || gov.rate_limit_rpm > 0
        || gov.rate_limit_rph > 0
        || gov.rate_limit_rpd > 0
}

/// Charge the TPM estimate (Go: before the queue, never
/// queueable). Denial consumes nothing.
pub(super) fn charge_tpm(
    limiter: &Arc<Mutex<RateLimiter>>,
    identity: &crate::keys::AuthIdentity,
    now: i64,
    prompt_tokens: i64,
) -> Result<ConcurrencyPermit, Denial> {
    let gov = &identity.governance;
    let mut permit = ConcurrencyPermit::none();
    if gov.rate_limit_tpm > 0 && prompt_tokens > 0 {
        let verdict = limiter.lock().map(|mut shared| {
            shared.check_tpm(&identity.id, gov.rate_limit_tpm, prompt_tokens, now)
        });
        match verdict {
            Ok(Ok(())) => {
                permit.key_id.clone_from(&identity.id);
                permit.tpm_limit = gov.rate_limit_tpm;
                permit.tpm_reserved = prompt_tokens;
            }
            Ok(Err(retry)) => {
                return Err(denial(
                    429,
                    format!(
                        "token rate limit exceeded for this API key \
                         ({} tokens/minute)",
                        gov.rate_limit_tpm
                    ),
                    "rate_limit_exceeded",
                    Some(retry),
                ));
            }
            Err(_) => return Err(limiter_unavailable()),
        }
    }
    Ok(permit)
}

pub(super) fn refund_tpm_charge(limiter: &Arc<Mutex<RateLimiter>>, permit: &ConcurrencyPermit) {
    if permit.tpm_limit > 0
        && let Ok(mut shared) = limiter.lock()
    {
        shared.refund_tpm(&permit.key_id, permit.tpm_limit, permit.tpm_reserved);
    }
}

/// All-or-nothing admission under the held lock: peek
/// every axis, consume only when all have room. `Some`
/// is the refusal (nothing consumed).
pub(super) fn admit_locked(
    shared: &mut RateLimiter,
    limiter: &Arc<Mutex<RateLimiter>>,
    identity: &crate::keys::AuthIdentity,
    now: i64,
    permit: &mut ConcurrencyPermit,
) -> Option<Denial> {
    let gov = &identity.governance;
    if let Some(denial) = admission_denial(shared, gov, &identity.id, now) {
        return Some(denial);
    }
    if gov.rate_limit_concurrency > 0 {
        let acquired = shared.try_acquire_concurrency(&identity.id, gov.rate_limit_concurrency);
        debug_assert!(acquired);
        permit.limiter = Some(limiter.clone());
        permit.key_id.clone_from(&identity.id);
    }
    if gov.rate_limit_rpm > 0 {
        let verdict = shared.check_rpm(&identity.id, gov.rate_limit_rpm, now);
        debug_assert!(verdict.is_ok());
    }
    if gov.rate_limit_rph > 0 || gov.rate_limit_rpd > 0 {
        shared.record_stamp(&identity.id, now);
    }
    None
}

#[cfg(test)]
pub(super) fn now_ms_for_test() -> i64 {
    now_ms()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

/// Queue-timeout/depth refusal (Go `queueRetryAfter` +
/// `queueScope`): concurrency names the axis when capped.
fn queue_denial(gov: &KeyPolicy, timeout_ms: i64) -> Denial {
    let retry = u64::try_from(timeout_ms / 1000 + 1).unwrap_or(1).max(1);
    if gov.rate_limit_concurrency > 0 {
        denial(
            429,
            format!(
                "concurrency limit reached for this API key \
                 ({} in flight); queue timeout {timeout_ms}ms exceeded",
                gov.rate_limit_concurrency
            ),
            "concurrency_exceeded",
            Some(retry),
        )
    } else {
        denial(
            429,
            format!(
                "rate limit exceeded for this API key; \
                 queue timeout {timeout_ms}ms exceeded"
            ),
            "rate_limit_exceeded",
            Some(retry),
        )
    }
}

/// Parked ticket; `Drop` dequeues on cancellation so a
/// hung-up caller never holds the head.
struct Ticket {
    limiter: Arc<Mutex<RateLimiter>>,
    key_id: String,
    id: u64,
    armed: bool,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if self.armed
            && let Ok(mut shared) = self.limiter.lock()
            && let Some(queue) = shared.queues.get_mut(&self.key_id)
        {
            queue.retain(|ticket| *ticket != self.id);
            if queue.is_empty() {
                shared.queues.remove(&self.key_id);
            }
        }
    }
}

fn park(
    shared: &mut RateLimiter,
    limiter: &Arc<Mutex<RateLimiter>>,
    identity: &crate::keys::AuthIdentity,
    gov: &KeyPolicy,
    timeout_ms: i64,
    ticket: &mut Option<Ticket>,
) -> Result<(), Option<Denial>> {
    let depth = shared
        .queues
        .get(&identity.id)
        .map_or(0, std::collections::VecDeque::len);
    if depth >= MAX_QUEUE_DEPTH {
        return Err(Some(queue_denial(gov, timeout_ms)));
    }
    shared.next_ticket += 1;
    let id = shared.next_ticket;
    shared
        .queues
        .entry(identity.id.clone())
        .or_default()
        .push_back(id);
    *ticket = Some(Ticket {
        limiter: limiter.clone(),
        key_id: identity.id.clone(),
        id,
        armed: true,
    });
    Err(None)
}

/// [`super::gate`] with the V3 queue wait (media lanes).
///
/// # Errors
/// Same denials as [`super::gate`]; admission refusals
/// arrive only after the queue timeout when one applies.
pub async fn gate_queued(
    limiter: &Arc<Mutex<RateLimiter>>,
    activity: &Mutex<crate::activity::Store>,
    identity: Option<&crate::keys::AuthIdentity>,
    requested: &str,
    now: i64,
) -> Result<ConcurrencyPermit, Denial> {
    super::gate_pre(activity, identity, requested, now)?;
    gate_rate_queued(limiter, identity, now, 0).await
}

/// TPM + queued admission half of the gate. Zero
/// effective timeout (or no admission axis) is exactly
/// the pre-V3 immediate path.
///
/// # Errors
/// 429 TPM/queue-timeout/admission denials with
/// retry-after; 503 fail-closed on a poisoned limiter.
pub async fn gate_rate_queued(
    limiter: &Arc<Mutex<RateLimiter>>,
    identity: Option<&crate::keys::AuthIdentity>,
    now: i64,
    prompt_tokens: i64,
) -> Result<ConcurrencyPermit, Denial> {
    let Some(identity) = identity else {
        return Ok(ConcurrencyPermit::none());
    };
    let gov = &identity.governance;
    if !gov.any() {
        return Ok(ConcurrencyPermit::none());
    }
    let timeout_ms = gov.effective_queue_timeout_ms();
    if timeout_ms <= 0 || !needs_admission(gov) {
        return super::check_rate(limiter, identity, now, prompt_tokens);
    }
    // TPM first, not queueable (Go order).
    let mut permit = charge_tpm(limiter, identity, now, prompt_tokens)?;
    let deadline = Instant::now() + Duration::from_millis(u64::try_from(timeout_ms).unwrap_or(0));
    let mut ticket: Option<Ticket> = None;
    loop {
        let verdict = {
            let locked = limiter.lock();
            locked
                .map(|mut shared| {
                    let queue_empty = shared
                        .queues
                        .get(&identity.id)
                        .is_none_or(std::collections::VecDeque::is_empty);
                    let head = ticket.as_ref().is_some_and(|ticket| {
                        shared
                            .queues
                            .get(&identity.id)
                            .and_then(|queue| queue.front())
                            == Some(&ticket.id)
                    });
                    if queue_empty || head {
                        // Fast path / head grant: all-or-nothing.
                        if admission_denial(&mut shared, gov, &identity.id, now_ms()).is_none() {
                            if head && let Some(queue) = shared.queues.get_mut(&identity.id) {
                                queue.pop_front();
                                if queue.is_empty() {
                                    shared.queues.remove(&identity.id);
                                }
                            }
                            let refused =
                                admit_locked(&mut shared, limiter, identity, now_ms(), &mut permit);
                            debug_assert!(refused.is_none());
                            return Ok(());
                        }
                        if queue_empty {
                            return park(
                                &mut shared,
                                limiter,
                                identity,
                                gov,
                                timeout_ms,
                                &mut ticket,
                            );
                        }
                    } else if ticket.is_none() {
                        // Waiters ahead: join the tail (FIFO
                        // fairness, even if axes have room).
                        return park(&mut shared, limiter, identity, gov, timeout_ms, &mut ticket);
                    }
                    Err(None)
                })
                .map_err(|_| ())
        };
        match verdict {
            Ok(Ok(())) => {
                if let Some(mut ticket) = ticket {
                    ticket.armed = false;
                }
                return Ok(permit);
            }
            Ok(Err(Some(denial))) => {
                // Depth refusal: immediate.
                drop(ticket);
                refund_tpm_charge(limiter, &permit);
                return Err(denial);
            }
            Ok(Err(None)) => {
                if Instant::now() >= deadline {
                    drop(ticket);
                    refund_tpm_charge(limiter, &permit);
                    return Err(queue_denial(gov, timeout_ms));
                }
            }
            Err(()) => {
                drop(ticket);
                refund_tpm_charge(limiter, &permit);
                return Err(limiter_unavailable());
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        tokio::time::sleep(POLL.min(remaining)).await;
    }
}
