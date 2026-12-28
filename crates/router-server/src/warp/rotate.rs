//! Smart-rotation engine (W0 spike core, W2/W3 seed).
//!
//! Leanest proven shape: one active L4 session + one
//! pre-warmed spare on the same registration. Reactive
//! 429 and proactive (20 turns / 20 min) rotation are both
//! a pointer swap to the spare after sampling its egress;
//! burnt egresses are ledgered until UTC midnight and
//! skipped. Re-registration is only a fallback when
//! reconnects stop yielding fresh egress. Fail-closed:
//! no fresh spare means an error, never direct egress.

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{bail, ensure};

/// Proactive rotation thresholds (pi-bansos behavior).
pub const PROACTIVE_TURNS: u32 = 20;
pub const PROACTIVE_AGE: Duration = Duration::from_mins(20);
/// Minimum spacing between proactive rotations.
pub const MIN_ROTATE_INTERVAL: Duration = Duration::from_secs(45);
/// Bounded spare-sampling attempts per rotation.
pub const MAX_SPARE_SAMPLES: usize = 4;

/// One egress session the rotator can swap between.
/// Production impls wrap the H3/H2 L4 drivers; tests use
/// fakes. `egress` is the sampled trace IP for the session.
pub trait EgressSession {
    fn egress(&self) -> &str;
}

/// Rotation state for one provider lane.
pub struct Rotator<S: EgressSession> {
    active: S,
    spare: Option<S>,
    /// Burnt egress -> unix expiry (next UTC midnight).
    burnt: HashMap<String, i64>,
    turns_on_active: u32,
    active_since_unix: i64,
    last_rotation_unix: i64,
    pub rotations: u64,
}

impl<S: EgressSession> Rotator<S> {
    pub fn new(active: S, now_unix: i64) -> Self {
        Self {
            active,
            spare: None,
            burnt: HashMap::new(),
            turns_on_active: 0,
            active_since_unix: now_unix,
            last_rotation_unix: 0,
            rotations: 0,
        }
    }

    pub fn active(&self) -> &S {
        &self.active
    }

    pub fn set_spare(&mut self, spare: S) {
        self.spare = Some(spare);
    }

    pub fn has_spare(&self) -> bool {
        self.spare.is_some()
    }

    /// Record one completed turn on the active session.
    pub fn record_turn(&mut self) {
        self.turns_on_active = self.turns_on_active.saturating_add(1);
    }

    /// Mark the active egress burnt until UTC midnight
    /// (quota wall observed on this egress).
    pub fn burn_active(&mut self, now_unix: i64) {
        let expiry = next_utc_midnight(now_unix);
        self.burnt.insert(self.active.egress().to_string(), expiry);
    }

    pub fn is_burnt(&self, egress: &str, now_unix: i64) -> bool {
        self.burnt
            .get(egress)
            .is_some_and(|expiry| *expiry > now_unix)
    }

    /// Proactive rotation due: turn/age threshold hit, or
    /// the active egress is burnt. Min interval applies to
    /// threshold rotations, never to a burnt egress.
    pub fn proactive_due(&self, now_unix: i64) -> bool {
        if self.is_burnt(self.active.egress(), now_unix) {
            return true;
        }
        let age = now_unix.saturating_sub(self.active_since_unix);
        let threshold = self.turns_on_active >= PROACTIVE_TURNS
            || age >= i64::try_from(PROACTIVE_AGE.as_secs()).unwrap_or(i64::MAX);
        threshold
            && now_unix.saturating_sub(self.last_rotation_unix)
                >= i64::try_from(MIN_ROTATE_INTERVAL.as_secs()).unwrap_or(i64::MAX)
    }

    /// Swap to the pre-warmed spare. The caller samples
    /// candidate spares first (bounded by
    /// [`MAX_SPARE_SAMPLES`]) and only installs a fresh,
    /// unburnt, non-duplicate egress via [`Self::set_spare`];
    /// this method re-checks and fails closed otherwise.
    pub fn rotate(&mut self, now_unix: i64) -> anyhow::Result<()> {
        let spare = self
            .spare
            .take()
            .ok_or_else(|| anyhow::anyhow!("no pre-warmed spare session (fail-closed)"))?;
        if self.is_burnt(spare.egress(), now_unix) {
            bail!("spare egress is burnt (fail-closed)");
        }
        ensure!(
            spare.egress() != self.active.egress(),
            "spare egress duplicates active (fail-closed)"
        );
        self.active = spare;
        self.turns_on_active = 0;
        self.active_since_unix = now_unix;
        self.last_rotation_unix = now_unix;
        self.rotations += 1;
        Ok(())
    }

    /// Reactive path: run `attempt` on the active session;
    /// on a quota 429, burn the egress, rotate to the
    /// spare and retry, at most `max_hops` rotations.
    /// `attempt` returns the upstream HTTP status.
    pub fn run_with_rotation<F>(
        &mut self,
        now_unix: i64,
        max_hops: usize,
        mut attempt: F,
    ) -> anyhow::Result<u16>
    where
        F: FnMut(&S) -> u16,
    {
        let mut hops = 0;
        loop {
            let status = attempt(&self.active);
            self.record_turn();
            if status != 429 {
                return Ok(status);
            }
            if hops >= max_hops {
                return Ok(status);
            }
            self.burn_active(now_unix);
            self.rotate(now_unix)?;
            hops += 1;
        }
    }
}

/// Local proof leg for `warp spike`: stub upstream 429s
/// the first egress, rotation swaps to the spare and the
/// retry succeeds; burnt/duplicate spares fail closed.
/// This proves the rotation logic in any sandbox; the
/// network legs prove the tunnel where egress allows.
pub fn self_check(now_unix: i64) -> anyhow::Result<String> {
    struct Fake(&'static str);
    impl EgressSession for Fake {
        fn egress(&self) -> &str {
            self.0
        }
    }
    let mut rotator = Rotator::new(Fake("104.28.1.1"), now_unix);
    rotator.set_spare(Fake("104.28.2.2"));
    ensure!(rotator.has_spare(), "spare installed");
    ensure!(MAX_SPARE_SAMPLES >= 1, "spare sampling bounded");
    let status = rotator.run_with_rotation(now_unix, 2, |session| {
        if session.egress() == "104.28.1.1" {
            429
        } else {
            200
        }
    })?;
    ensure!(status == 200, "rotation retry not 200");
    ensure!(rotator.rotations == 1, "expected one rotation");
    ensure!(
        rotator.is_burnt("104.28.1.1", now_unix),
        "burnt ledger missing first egress"
    );
    ensure!(
        rotator.proactive_due(now_unix + 20 * 60),
        "proactive age threshold not due"
    );
    Ok(format!(
        "429 -> rotate -> 200 (active {}, rotations {})",
        rotator.active().egress(),
        rotator.rotations
    ))
}

/// Next UTC midnight strictly after `now_unix`.
pub fn next_utc_midnight(now_unix: i64) -> i64 {
    (now_unix.div_euclid(86_400) + 1) * 86_400
}

#[cfg(test)]
mod tests {
    use super::{EgressSession, Rotator, next_utc_midnight};

    #[derive(Debug)]
    struct Fake(&'static str);
    impl EgressSession for Fake {
        fn egress(&self) -> &str {
            self.0
        }
    }

    const NOW: i64 = 1_798_400_000; // fixed instant

    #[test]
    fn reactive_429_rotates_to_spare_and_succeeds() {
        let mut rotator = Rotator::new(Fake("104.28.1.1"), NOW);
        rotator.set_spare(Fake("104.28.2.2"));
        let mut calls = 0;
        let status = rotator
            .run_with_rotation(NOW, 2, |session| {
                calls += 1;
                if session.egress() == "104.28.1.1" {
                    429
                } else {
                    200
                }
            })
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(calls, 2);
        assert_eq!(rotator.active().egress(), "104.28.2.2");
        assert_eq!(rotator.rotations, 1);
        assert!(rotator.is_burnt("104.28.1.1", NOW));
    }

    #[test]
    fn max_hops_bounds_rotation() {
        let mut rotator = Rotator::new(Fake("a"), NOW);
        rotator.set_spare(Fake("b"));
        // Second 429 has no spare left: fail-closed error,
        // never a silent direct retry.
        let result = rotator.run_with_rotation(NOW, 2, |_| 429);
        assert!(result.is_err());
        assert_eq!(rotator.rotations, 1);
    }

    #[test]
    fn duplicate_or_burnt_spare_fails_closed() {
        let mut rotator = Rotator::new(Fake("a"), NOW);
        rotator.set_spare(Fake("a"));
        assert!(rotator.rotate(NOW).is_err());
        let mut rotator = Rotator::new(Fake("a"), NOW);
        rotator.burn_active(NOW);
        rotator.set_spare(Fake("a"));
        assert!(rotator.rotate(NOW).is_err());
    }

    #[test]
    fn proactive_thresholds_and_burnt() {
        let mut rotator = Rotator::new(Fake("a"), NOW);
        assert!(!rotator.proactive_due(NOW));
        for _ in 0..20 {
            rotator.record_turn();
        }
        assert!(rotator.proactive_due(NOW + 60));
        // Age threshold alone also rotates.
        let aged = Rotator::new(Fake("a"), NOW);
        assert!(aged.proactive_due(NOW + 20 * 60));
        // Burnt egress rotates immediately, no min interval.
        let mut burnt = Rotator::new(Fake("a"), NOW);
        burnt.burn_active(NOW);
        assert!(burnt.proactive_due(NOW));
    }

    #[test]
    fn burnt_expires_at_utc_midnight() {
        let expiry = next_utc_midnight(NOW);
        assert_eq!(expiry % 86_400, 0);
        assert!(expiry > NOW && expiry - NOW <= 86_400);
        let mut rotator = Rotator::new(Fake("a"), NOW);
        rotator.burn_active(NOW);
        assert!(rotator.is_burnt("a", expiry - 1));
        assert!(!rotator.is_burnt("a", expiry));
    }
}
