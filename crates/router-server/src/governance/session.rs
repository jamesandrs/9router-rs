//! Governance V5 per-session caps.
//!
//! Go `internal/handlers/chat/session_budget.go` +
//! `internal/budget/session.go` +
//! `internal/middleware/ratelimit_quota.go` @`82f140b`
//! read from the pinned clone; no rust-anything
//! recording (in-memory state gate, hand-written,
//! declared in the ledger). decolua JS @`44e0aa4` has
//! no client-key governance.
//!
//! Semantics exact Go: inert when no cap column set;
//! `requireSessionID` refuses a sessionless call 400
//! (Go message verbatim); a capped key's sessionless
//! call otherwise passes unmeasured; spend ceiling
//! checked before iterations so a 402 never consumes
//! an iteration; one admitted request is one iteration
//! (later-axis refusals still consumed the turn, combo
//! failovers are one call); counters in-memory
//! process-local keyed (key, session), restart opens a
//! fresh window, pairs idle >= 24h evict. Session
//! identity is client-declared only (header priority
//! list, else `metadata.session_id`, else Claude
//! `metadata.user_id`) via the existing executor
//! extractor — never an internal fingerprint.
//!
//! Slot (chat/messages/responses lanes via
//! `forward_chat`; media lanes carry no session gate,
//! Go parity): allowlist -> session caps ->
//! quota/budget -> context -> TPM -> queue/concurrency
//! -> RPM -> RPH -> RPD.
//!
//! Divergence: Go also holds a priced in-flight
//! estimate against the session dimension
//! (`budget_reservation.go`); here the settled counter
//! alone binds, so concurrent in-flight turns of one
//! loop can overshoot before settling. Sequential
//! loops are exact. Session ids are never logged.

use std::sync::{Arc, Mutex};

use super::{DAY_MS, Denial, RateLimiter, denial, limiter_unavailable, micros_to_usd};

/// One (key, session) pair's measured consumption
/// (Go `sessionUsage`).
#[derive(Debug, Default)]
pub struct Usage {
    micros: i64,
    iterations: i64,
    last_active_ms: i64,
}

impl RateLimiter {
    fn prune_sessions(&mut self, now_ms: i64) {
        self.sessions
            .retain(|_, usage| now_ms - usage.last_active_ms < DAY_MS);
    }

    /// Settled spend + iterations for one pair; unknown
    /// or idle-evicted reads zero (Go `SessionUsageFor`).
    fn session_usage(&mut self, key_id: &str, session_id: &str, now_ms: i64) -> (i64, i64) {
        self.prune_sessions(now_ms);
        self.sessions
            .get(&(key_id.to_string(), session_id.to_string()))
            .map_or((0, 0), |usage| (usage.micros, usage.iterations))
    }

    /// Charge one served turn's settled cost (Go
    /// `ChargeSession`): non-positive ignored, idle pair
    /// starts a fresh window.
    fn charge_session(&mut self, key_id: &str, session_id: &str, micros: i64, now_ms: i64) {
        if micros <= 0 {
            return;
        }
        self.prune_sessions(now_ms);
        let usage = self
            .sessions
            .entry((key_id.to_string(), session_id.to_string()))
            .or_default();
        usage.micros = usage.micros.saturating_add(micros);
        usage.last_active_ms = now_ms;
    }

    /// Check + charge one iteration atomically (Go
    /// `AdmitSessionIteration`): `false` at/past the cap,
    /// counter untouched so refusal is retry-stable.
    fn admit_session_iteration(
        &mut self,
        key_id: &str,
        session_id: &str,
        max: i64,
        now_ms: i64,
    ) -> bool {
        self.prune_sessions(now_ms);
        let usage = self
            .sessions
            .entry((key_id.to_string(), session_id.to_string()))
            .or_default();
        if usage.iterations >= max {
            return false;
        }
        usage.iterations += 1;
        usage.last_active_ms = now_ms;
        true
    }
}

/// Session-cap gate. Returns the session id to settle
/// spend against when the budget axis is armed and a
/// session was named, else `None`. Ungoverned/no-key
/// pass untouched (no lock taken). A poisoned limiter
/// fails closed 503 for a session-capped key.
///
/// # Errors
/// 400 `bad_request` session id required, 402
/// `payment_required` session budget exhausted
/// (`X-Budget-Limit`/`X-Budget-Spent`), 429
/// `insufficient_quota` iteration cap
/// (`X-Session-Iteration-Limit`/`-Used`), Go messages
/// verbatim; 503 poisoned limiter.
pub fn gate_caps(
    limiter: &Arc<Mutex<RateLimiter>>,
    identity: Option<&crate::keys::AuthIdentity>,
    session_id: &str,
    now_ms: i64,
) -> Result<Option<String>, Denial> {
    let Some(identity) = identity else {
        return Ok(None);
    };
    let gov = &identity.governance;
    if !gov.session_caps_armed() {
        return Ok(None);
    }
    if gov.require_session_id && session_id.is_empty() {
        return Err(denial(
            400,
            "session id required: send metadata.session_id in the body \
             or a session header (x-session-id)"
                .to_string(),
            "bad_request",
            None,
        ));
    }
    if session_id.is_empty() {
        return Ok(None);
    }
    let verdict = limiter.lock().map(|mut shared| {
        // Spend first: a 402 must not consume an iteration.
        if gov.max_budget_per_session > 0 {
            let (spent, _) = shared.session_usage(&identity.id, session_id, now_ms);
            if spent >= gov.max_budget_per_session {
                let mut refusal = denial(
                    402,
                    format!(
                        "Budget exhausted for session {session_id:?} \
                         (${:.2} of ${:.2}).",
                        micros_to_usd(spent),
                        micros_to_usd(gov.max_budget_per_session)
                    ),
                    "payment_required",
                    None,
                );
                refusal.headers = vec![
                    (
                        "x-budget-limit",
                        format!("{:.2}", micros_to_usd(gov.max_budget_per_session)),
                    ),
                    ("x-budget-spent", format!("{:.2}", micros_to_usd(spent))),
                ];
                return Err(refusal);
            }
        }
        if gov.max_iterations > 0
            && !shared.admit_session_iteration(&identity.id, session_id, gov.max_iterations, now_ms)
        {
            let (_, used) = shared.session_usage(&identity.id, session_id, now_ms);
            let mut refusal = denial(
                429,
                format!(
                    "Iteration budget exhausted for session {session_id:?} \
                     ({used}/{} calls).",
                    gov.max_iterations
                ),
                "insufficient_quota",
                None,
            );
            refusal.headers = vec![
                ("x-session-iteration-limit", gov.max_iterations.to_string()),
                ("x-session-iteration-used", used.to_string()),
            ];
            return Err(refusal);
        }
        Ok(())
    });
    match verdict {
        Ok(Ok(())) => Ok((gov.max_budget_per_session > 0).then(|| session_id.to_string())),
        Ok(Err(refusal)) => Err(refusal),
        Err(_) => Err(limiter_unavailable()),
    }
}

/// Settle one served turn's cost against the session
/// counter. Poisoned limiter keeps the prior counter
/// (never refunds); non-positive cost is ignored.
pub fn settle_cost(
    limiter: &Arc<Mutex<RateLimiter>>,
    key_id: &str,
    session_id: &str,
    cost_usd: f64,
    now_ms: i64,
) {
    let micros = super::usd_to_micros(cost_usd);
    if micros > 0
        && let Ok(mut shared) = limiter.lock()
    {
        shared.charge_session(key_id, session_id, micros, now_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(gov: super::super::KeyPolicy) -> crate::keys::AuthIdentity {
        crate::keys::AuthIdentity {
            id: "key-1".to_string(),
            name: "Gov".to_string(),
            display: "sk-a".to_string(),
            governance: gov,
        }
    }

    #[test]
    fn session_caps_gate_matrix() {
        let limiter = Arc::new(Mutex::new(RateLimiter::new()));
        let t0 = 1_700_000_000_000;
        // Ungoverned / no-key untouched.
        assert_eq!(gate_caps(&limiter, None, "", t0).unwrap(), None);
        let plain = identity(super::super::KeyPolicy::default());
        assert_eq!(gate_caps(&limiter, Some(&plain), "", t0).unwrap(), None);
        // Require-id: sessionless 400 Go message, named passes.
        let require = identity(super::super::KeyPolicy {
            require_session_id: true,
            ..Default::default()
        });
        let refusal = gate_caps(&limiter, Some(&require), "", t0).unwrap_err();
        assert_eq!((refusal.status, refusal.code), (400, "bad_request"));
        assert!(refusal.message.starts_with("session id required:"));
        assert_eq!(gate_caps(&limiter, Some(&require), "s1", t0).unwrap(), None);
        // Iterations: cap 2 admits two, third 429 headers,
        // other session/key unaffected, sessionless passes.
        let iters = identity(super::super::KeyPolicy {
            max_iterations: 2,
            ..Default::default()
        });
        assert!(gate_caps(&limiter, Some(&iters), "loop", t0).is_ok());
        assert!(gate_caps(&limiter, Some(&iters), "loop", t0).is_ok());
        let refusal = gate_caps(&limiter, Some(&iters), "loop", t0).unwrap_err();
        assert_eq!((refusal.status, refusal.code), (429, "insufficient_quota"));
        assert_eq!(
            refusal.message,
            "Iteration budget exhausted for session \"loop\" (2/2 calls)."
        );
        assert_eq!(refusal.headers.len(), 2);
        assert!(gate_caps(&limiter, Some(&iters), "other", t0).is_ok());
        assert!(gate_caps(&limiter, Some(&iters), "", t0).is_ok());
        // 24h idle evict: fresh window after TTL.
        assert!(gate_caps(&limiter, Some(&iters), "loop", t0 + DAY_MS).is_ok());
        // Budget: settle $0.60+$0.40 vs $1 cap, next 402;
        // 402 does not consume an iteration (cap 1 unused
        // session still admits after budget refusal? same
        // session: iteration axis checked after spend).
        let budget = identity(super::super::KeyPolicy {
            max_budget_per_session: 1_000_000,
            max_iterations: 1,
            ..Default::default()
        });
        let settle = gate_caps(&limiter, Some(&budget), "spend", t0)
            .unwrap()
            .expect("budget armed returns session");
        settle_cost(&limiter, "key-1", &settle, 0.60, t0);
        settle_cost(&limiter, "key-1", &settle, 0.40, t0);
        let refusal = gate_caps(&limiter, Some(&budget), "spend", t0).unwrap_err();
        assert_eq!((refusal.status, refusal.code), (402, "payment_required"));
        assert_eq!(
            refusal.message,
            "Budget exhausted for session \"spend\" ($1.00 of $1.00)."
        );
        assert_eq!(refusal.headers[0].1, "1.00");
        // Free turn charges nothing.
        settle_cost(&limiter, "key-1", "free", 0.0, t0);
        assert!(gate_caps(&limiter, Some(&budget), "free", t0).is_ok());
    }
}
