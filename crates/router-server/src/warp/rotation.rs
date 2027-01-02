//! Warp rotation engine: country-loop / quota-escape
//! dispatch, pooled candidate sampling (bench drain +
//! keypool builds) and judge-combined finish. Split
//! from `supervisor.rs` (file-size bound); same
//! `Supervisor` impl.
//!
//! Lock shape: the inner lock is held only for short
//! sync sections (slot choice/marking, bench pop,
//! candidate judging, accept). Builds run lock-free
//! under one threaded rotation deadline, so status /
//! quota / epoch answer mid-rotation; concurrent
//! rotations serialize on the supervisor rotation
//! gate, which status never takes.

use std::sync::Arc;

use router_core::config_store::WarpConfig;

use super::fresh::{
    FLAG_BURNT, FLAG_DUPLICATE, candidate_cooldown_expiry, candidate_score, egress_key,
    is_burnt_for, prune_burnt,
};
use super::register;
use super::supervisor::{Generation, Inner, Persisted, SlotGuard, Supervisor, now_unix};

/// Rotation sampling state threaded to candidate
/// acquisition (bench drain + keypool builds).
struct Sampling<'a> {
    pool: usize,
    attempts: usize,
    slot_attempt: usize,
    replenished: &'a mut bool,
    bench_taken: &'a mut usize,
    deadline: tokio::time::Instant,
}

/// Judge-combined pooled candidates: best-scored
/// unburnt fallback + shortest-cooldown reuse.
#[derive(Default)]
struct JudgedCandidates {
    fallback: Option<(i64, Generation)>,
    cooling: Option<(i64, Generation)>,
    last_error: Option<anyhow::Error>,
}

impl JudgedCandidates {
    /// Score one sampled candidate: unburnt goes to
    /// best-score fallback; burnt with <=60s countdown
    /// to shortest-reuse; long reset discarded.
    fn consider(&mut self, persisted: &Persisted, lane: &str, candidate: Generation, flags: u8) {
        let burnt = flags & FLAG_BURNT != 0;
        let duplicate = flags & FLAG_DUPLICATE != 0;
        if !burnt && !duplicate {
            // Quota-unit clean: judged fallback (first
            // clean candidate normally accepts at once
            // in the caller; this is the seen-exhausted
            // safety net).
            let score = candidate_score(0, flags);
            if self.fallback.as_ref().is_none_or(|(best, _)| score < *best) {
                self.fallback = Some((score, candidate));
            }
        } else if burnt && !duplicate {
            // Quota-unit burnt: shortest-countdown
            // reuse when expiry is near; long reset
            // retained only as last-resort fallback
            // scored by countdown (clean wins first;
            // new host suffix may pass exact-IP quota;
            // moving beats 502 when SIN pool burnt).
            let expiry =
                candidate_cooldown_expiry(persisted, &candidate.trace.ip, lane, now_unix());
            if let Some(expiry) = expiry.filter(|e| e - now_unix() <= 60) {
                if self.cooling.as_ref().is_none_or(|(best, _)| expiry < *best) {
                    self.cooling = Some((expiry, candidate));
                }
            } else {
                let score = candidate_score(
                    expiry.map_or(i64::MAX / 2, |e| (e - now_unix()).max(61)),
                    flags,
                );
                if self.fallback.as_ref().is_none_or(|(best, _)| score < *best) {
                    self.fallback = Some((score, candidate));
                }
            }
        } else {
            self.last_error = Some(anyhow::anyhow!(
                "warp spare duplicate egress sampled (fail-closed)"
            ));
        }
    }
}

/// Stop sampling before the rotation deadline kills
/// the judged fallback: with a fallback in hand, 8s
/// reserve is enough to accept it; without one, keep
/// sampling until 2s remain, then fail fast honest
/// instead of an outer-timeout 502.
fn sampling_should_stop(remaining: std::time::Duration, fallback: bool) -> bool {
    remaining < std::time::Duration::from_secs(if fallback { 8 } else { 2 })
}

/// Candidate admission flags: quota-unit burnt /
/// same-unit duplicate only (0 = clean, accept at
/// once). Colo//32/recent/country never reject.
fn candidate_flags(
    inner: &Inner,
    config: &WarpConfig,
    candidate: &Generation,
    lane: &str,
    current_ip: &str,
) -> u8 {
    let ip = &candidate.trace.ip;
    let burnt = config.burnt_ledger() && is_burnt_for(&inner.persisted, ip, lane, now_unix());
    let duplicate = !ip.is_empty() && egress_key(ip) == egress_key(current_ip);
    (u8::from(burnt) * FLAG_BURNT) | (u8::from(duplicate) * FLAG_DUPLICATE)
}

/// Pooled sampling budget: at least one build per
/// pool slot (plus configured attempts) so
/// duplicate/burnt samples cannot exhaust rotation
/// early; then one replenished registration.
fn pooled_budget(config: &WarpConfig) -> (usize, usize) {
    let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
    let attempts = usize::try_from(config.sample_attempts)
        .unwrap_or(8)
        .clamp(1, 32)
        .max(pool);
    (pool, attempts)
}

impl Supervisor {
    /// One rotation candidate after the bench: keypool
    /// slots best-scored first (persisted stats,
    /// cooling/active/bench/building slots skipped),
    /// then one replenished registration beyond the
    /// pool (cap 16, cooldown honored). `slot_attempt`
    /// is 1-based among slot builds; `Ok(None)` = pool
    /// spent. Slot choice/marking is a short inner-lock
    /// section; the build itself runs lock-free under
    /// the threaded rotation `deadline`, so status /
    /// quota / epoch never wait on a dial.
    async fn build_candidate(
        self: &Arc<Self>,
        config: &WarpConfig,
        pool: usize,
        slot_attempt: usize,
        attempts: usize,
        replenished: &mut bool,
        deadline: tokio::time::Instant,
    ) -> anyhow::Result<Option<Generation>> {
        let region_cap = 1;
        let slot_attempt = slot_attempt.max(1);
        // Replenish path shared by pool-spent and
        // every-slot-excluded: at most ONE fresh
        // registration per rotation, into the first
        // missing slot (count-based pick hit existing
        // sparse slots).
        let replenish = |supervisor: &Arc<Self>, replenished: &mut bool| {
            if *replenished || register::cooldown_until(&supervisor.cooldown_path()).is_some() {
                return None;
            }
            let slot = super::bench::first_missing_slot(&supervisor.existing_slots(16), 16)?;
            *replenished = true;
            tracing::info!(slot, "warp pool exhausted; replenishing registration");
            Some(slot)
        };
        let (index, claim) = if slot_attempt > attempts {
            let Some(slot) = replenish(self, replenished) else {
                return Ok(None);
            };
            let mut inner = self.inner.lock().await;
            // Slot already building (another lane is
            // registering it): pool spent for this
            // rotation, never steal the claim or reset
            // its stats under the owner.
            let Some(claim) = inner.mark_building(slot) else {
                return Ok(None);
            };
            super::bench::reset_slot(&mut inner.persisted, slot);
            (slot, claim)
        } else {
            // Keypool: registered slots only (missing
            // slots would hit the registration API /
            // cooldown mid-rotation), best bench stats
            // first; active + bench + building slots
            // excluded so a hop never resamples its own
            // egress slot or races a prewarm build.
            let existing = self.existing_slots(pool);
            let mut inner = self.inner.lock().await;
            let picked = if existing.is_empty() {
                // No registered slot: any free pool slot
                // can register; skip occupied claims
                // instead of stealing the preferred one.
                let preferred = (inner.persisted.pool_index + slot_attempt) % pool;
                (0..pool)
                    .map(|offset| (preferred + offset) % pool)
                    .find(|slot| !inner.building_slots.contains(slot))
            } else {
                let mut exclude: Vec<usize> =
                    inner.spares.iter().map(|spare| spare.pool_index).collect();
                exclude.extend(
                    inner
                        .building_slots
                        .iter()
                        .copied()
                        .filter(|slot| *slot != usize::MAX),
                );
                if let Some(active) = &inner.active {
                    exclude.push(active.pool_index);
                }
                exclude.extend(inner.lane_actives.values().map(|lane| lane.pool_index));
                let order =
                    super::bench::keypool_order(&existing, &inner.persisted, &exclude, now_unix());
                // Cycle best-first: a fresh session on a
                // proven slot samples a new egress,
                // seen-set stops true exhaustion.
                (!order.is_empty()).then(|| order[(slot_attempt - 1) % order.len()])
            };
            if let Some(index) = picked {
                // Refused claim = pool spent here, never
                // a stolen slot; pool_index only moves
                // once this rotation owns the claim.
                let Some(claim) = inner.mark_building(index) else {
                    return Ok(None);
                };
                if slot_attempt == 1 {
                    inner.persisted.pool_index = index;
                }
                (index, claim)
            } else {
                // Every slot is active/bench/building:
                // only a replenished registration can
                // move. Drop the lock for the cooldown
                // / filesystem checks, re-lock to mark.
                drop(inner);
                let Some(slot) = replenish(self, replenished) else {
                    return Ok(None);
                };
                let mut inner = self.inner.lock().await;
                let Some(claim) = inner.mark_building(slot) else {
                    return Ok(None);
                };
                super::bench::reset_slot(&mut inner.persisted, slot);
                if slot_attempt == 1 {
                    inner.persisted.pool_index = slot;
                }
                (slot, claim)
            }
        };
        let mut slot_guard = SlotGuard::new(Arc::clone(self), vec![(index, claim)]);
        let built = self
            .build_capped(
                config,
                index,
                config.sample_egress(),
                region_cap,
                Some(deadline),
            )
            .await;
        slot_guard.release(&self.inner).await;
        let mut inner = self.inner.lock().await;
        match built {
            Ok(generation) => Ok(Some(generation)),
            Err(error) => {
                super::bench::record_slot_outcome(
                    &mut inner.persisted,
                    index,
                    false,
                    None,
                    super::bench::SLOT_FAILURE_COOLDOWN_SECONDS,
                    now_unix(),
                );
                Err(error)
            }
        }
    }

    pub(super) async fn rotate_gated(
        self: &Arc<Self>,
        config: &WarpConfig,
        reason: &str,
        lane: &str,
        deadline: tokio::time::Instant,
    ) -> anyhow::Result<()> {
        // Reset-account automatic (Harry, references
        // win): manual/reactive rotation registers a
        // brand-new account first and accepts its
        // first egress — no pooled reuse, no country
        // loop, no transport flip, no wider scan.
        // `force_registration` is legacy config, now
        // always-on behavior. Proactive rotation is
        // the efficiency path: bench/keypool pooled
        // promotion without an API call. Pooled is
        // also the honest fallback when registration
        // is in cooldown or the reset build fails.
        if reason == "proactive" {
            return self.rotate_pooled(config, reason, lane, deadline).await;
        }
        // Reactive hop: prewarmed bench first when a
        // clean, non-burnt, non-duplicate spare exists —
        // no fresh registration paid per hop. Identity
        // still mints per hop in the caller (new epoch).
        // Fresh registration is the fallback.
        if self.promote_clean_bench(config, reason, lane).await {
            return Ok(());
        }
        self.rotate_fresh(config, reason, lane, deadline).await
    }

    /// Next rotation candidate: drain the bench
    /// best-first (pre-verified, judging costs no dial,
    /// promotion is a pointer swap), then keypool
    /// slots in persisted-stats order. Bench pop is a
    /// short lock; keypool builds run lock-free.
    async fn next_candidate(
        self: &Arc<Self>,
        config: &WarpConfig,
        sampling: Sampling<'_>,
        lane: &str,
        current_ip: &str,
    ) -> anyhow::Result<Option<Generation>> {
        let Sampling {
            pool,
            attempts,
            slot_attempt,
            replenished,
            bench_taken,
            deadline,
        } = sampling;
        // Bench present but all stale/burnt-pruned:
        // keypool sampling restarts at slot attempt 1
        // (bench candidates never consumed that budget).
        let (spare, bench_present) = {
            let mut inner = self.inner.lock().await;
            if inner.spares.is_empty() {
                (None, false)
            } else {
                (
                    super::bench::pop_best_bench(
                        &mut inner,
                        lane,
                        now_unix(),
                        current_ip,
                        config.proactive_minutes.max(1) * 60,
                    ),
                    true,
                )
            }
        };
        match spare {
            Some(spare) => {
                *bench_taken += 1;
                Ok(Some(spare))
            }
            None => {
                self.build_candidate(
                    config,
                    pool,
                    if bench_present {
                        1
                    } else {
                        slot_attempt.max(1)
                    },
                    attempts,
                    replenished,
                    deadline,
                )
                .await
            }
        }
    }

    /// Promote the best clean bench spare for a
    /// reactive hop; false when no spare is clean /
    /// non-burnt / non-duplicate for this lane.
    async fn promote_clean_bench(
        self: &Arc<Self>,
        config: &WarpConfig,
        reason: &str,
        lane: &str,
    ) -> bool {
        let candidate = {
            let mut inner = self.inner.lock().await;
            prune_burnt(&mut inner.persisted, now_unix());
            let current_ip = inner
                .lane_generation(lane)
                .map_or_else(String::new, |active| active.trace.ip.clone());
            let now = now_unix();
            let order = super::bench::bench_order(&inner.spares, &inner.persisted, lane, now);
            let pick = order.iter().copied().find(|index| {
                let spare = &inner.spares[*index];
                !spare.trace.ip.is_empty()
                    && egress_key(&spare.trace.ip) != egress_key(&current_ip)
                    && !(config.burnt_ledger()
                        && is_burnt_for(&inner.persisted, &spare.trace.ip, lane, now))
            });
            match pick {
                Some(index) => {
                    inner.bench_promotions += 1;
                    inner.spares.remove(index)
                }
                None => None,
            }
        };
        match candidate {
            Some(candidate) => {
                tracing::info!(lane, "warp reactive hop: bench spare promoted");
                self.accept(config, candidate, reason, lane).await;
                true
            }
            None => false,
        }
    }

    /// Pooled rotation (no registration API call): also
    /// the honest fallback when force-fresh is blocked
    /// by the registration cooldown.
    pub(super) async fn rotate_pooled(
        self: &Arc<Self>,
        config: &WarpConfig,
        reason: &str,
        lane: &str,
        deadline: tokio::time::Instant,
    ) -> anyhow::Result<()> {
        let (pool, attempts) = pooled_budget(config);
        let (current_ip, bench_initial) = {
            let mut inner = self.inner.lock().await;
            prune_burnt(&mut inner.persisted, now_unix());
            (
                inner
                    .lane_generation(lane)
                    .map_or_else(String::new, |active| active.trace.ip.clone()),
                inner.spares.len(),
            )
        };
        // Judged fallback: quota-clean candidate;
        // burnt near expiry reuses shortest-first,
        // long-burnt only as last-resort fallback.
        let mut judged = JudgedCandidates::default();
        // Shortest-cooldown burnt candidate: ordered
        // reuse after cooldown. Long resets are
        // discarded, never retained as fallback.
        let mut replenished = false;
        let mut bench_taken = 0usize;
        // Seen-set: SIN v4 pool is 2 pairs; resampling
        // burnt pairs for the full budget only adds
        // latency. 3 consecutive already-seen candidates
        // = pool exhausted, accept fallback / fail fast.
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut repeats = 0usize;
        // Bench candidates are free (pre-verified): they
        // do not consume the keypool sampling budget.
        let mut attempt = 0;
        while attempt < attempts + bench_initial
            || (!replenished && attempt < attempts + bench_initial + 2)
        {
            // Deadline-aware sampling (Harry rotate 502
            // after 30s): judged fallback already in hand
            // must be accepted before the outer timeout
            // kills rotation; sampling the full budget
            // of slow builds made fallback unreachable.
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if sampling_should_stop(remaining, judged.fallback.is_some()) {
                tracing::info!(
                    remaining_ms = u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX),
                    fallback = judged.fallback.is_some(),
                    "warp rotation sampling deadline; finishing with judged candidates"
                );
                break;
            }
            attempt += 1;
            let built = self
                .next_candidate(
                    config,
                    Sampling {
                        pool,
                        attempts,
                        slot_attempt: attempt.saturating_sub(bench_taken),
                        replenished: &mut replenished,
                        bench_taken: &mut bench_taken,
                        deadline,
                    },
                    lane,
                    &current_ip,
                )
                .await;
            let candidate = match built {
                Ok(Some(generation)) => generation,
                Ok(None) => break,
                Err(error) => {
                    judged.last_error = Some(error);
                    continue;
                }
            };
            if !config.sample_egress() {
                self.accept(config, candidate, reason, lane).await;
                return Ok(());
            }
            let ip = candidate.trace.ip.clone();
            let flags = {
                let inner = self.inner.lock().await;
                candidate_flags(&inner, config, &candidate, lane, &current_ip)
            };
            if flags == 0 {
                self.accept(config, candidate, reason, lane).await;
                return Ok(());
            }
            // Consecutive repeats only: a new egress
            // resets the run. Judge this candidate
            // before stopping so the exhausting repeat
            // can still win as fallback.
            repeats = super::bench::seen_repeats(repeats, seen.insert(egress_key(&ip)));
            let exhausted = repeats >= 3;
            if exhausted {
                tracing::info!(egress = %super::masked_ip(&ip),
                    "warp rotation pool exhausted (seen-set); stopping sampling");
            }
            {
                let inner = self.inner.lock().await;
                judged.consider(&inner.persisted, lane, candidate, flags);
            }
            if exhausted {
                break;
            }
        }
        self.finish_pooled(config, reason, lane, deadline, judged)
            .await
    }

    /// Judge-combined finish: shortest-cooldown reuse
    /// after expiry beats scored fallback only when no
    /// unburnt candidate exists; otherwise best score.
    /// The cooldown wait is capped by the rotation
    /// deadline: expiry past it fails closed instead
    /// of sleeping past the caller's budget (the old
    /// outer timeout killed the sleep mid-wait).
    async fn finish_pooled(
        self: &Arc<Self>,
        config: &WarpConfig,
        reason: &str,
        lane: &str,
        deadline: tokio::time::Instant,
        judged: JudgedCandidates,
    ) -> anyhow::Result<()> {
        let JudgedCandidates {
            fallback,
            cooling,
            last_error,
        } = judged;
        if fallback.is_none()
            && let Some((expiry, candidate)) = cooling
        {
            let wait = expiry - now_unix();
            if wait > 0 {
                let wait = std::time::Duration::from_secs(u64::try_from(wait).unwrap_or(0));
                if wait > deadline.saturating_duration_since(tokio::time::Instant::now()) {
                    anyhow::bail!(
                        "warp rotation deadline exhausted before cooldown reuse (fail-closed, active kept)"
                    );
                }
                tracing::info!(
                    wait_seconds = wait.as_secs(),
                    "warp reusing shortest-cooldown egress"
                );
                tokio::time::sleep(wait).await;
            }
            {
                let mut inner = self.inner.lock().await;
                prune_burnt(&mut inner.persisted, now_unix());
            }
            self.accept(config, candidate, reason, lane).await;
            return Ok(());
        }
        if let Some((score, candidate)) = fallback {
            // Reactive hops must not accept a known-burnt
            // egress (score = cooldown seconds; clean
            // fallback scores 0): dialing that exact IP
            // is a near-certain repeat 429 that burns a
            // hop and, once hops exhaust in seconds,
            // surfaces to the client — omp then retries
            // ~8x to wait out rotation. Fail this
            // rotation instead so the caller claims the
            // next hop and resamples (fresh registration
            // once cooldown lifts) inside the same
            // request/deadline. No reason dials a
            // known-burnt /64 for this model.
            if score > 0 {
                anyhow::bail!(
                    "warp rotation sampled only known-burnt egresses \
                     (shortest cooldown {score}s); resampling within hop budget"
                );
            }
            tracing::warn!(
                score,
                "warp rotation accepting best-scored egress after sampling budget"
            );
            self.accept(config, candidate, reason, lane).await;
            return Ok(());
        }
        Err(last_error
            .unwrap_or_else(|| anyhow::anyhow!("no fresh warp egress sampled (fail-closed)")))
    }
}

#[cfg(test)]
mod tests {
    use super::super::Trace;
    use super::super::supervisor::Supervisor;
    use super::{JudgedCandidates, sampling_should_stop};
    use router_core::config_store::normalize_warp;
    use std::net::SocketAddr;
    use std::time::Duration;

    #[test]
    fn fallback_accepted_before_rotation_timeout() {
        // Harry rotate 502 after 30s: with a judged
        // fallback in hand, sampling stops with reserve
        // to accept it; without one it samples longer,
        // then fails fast instead of outer timeout.
        assert!(sampling_should_stop(Duration::from_secs(7), true));
        assert!(!sampling_should_stop(Duration::from_secs(9), true));
        assert!(sampling_should_stop(Duration::from_secs(1), false));
        assert!(!sampling_should_stop(Duration::from_secs(7), false));
    }

    #[tokio::test]
    async fn cooling_reuse_past_deadline_fails_fast() {
        // Deadline-through-finish: a shortest-cooldown
        // candidate expiring past the rotation deadline
        // must fail closed at once, never sleep past
        // the caller's budget.
        let dir =
            std::env::temp_dir().join(format!("warp-cooling-deadline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let supervisor = Supervisor::new(&dir);
        let candidate = super::super::supervisor::Generation {
            port: 0,
            transport: "h3",
            endpoint: "162.159.197.1:443".parse::<SocketAddr>().unwrap(),
            handshake_ms: 10,
            trace: Trace {
                ip: "2a09:bac5:1::1".to_string(),
                colo: "SIN".to_string(),
                country: "ID".to_string(),
                warp_on: true,
            },
            pool_index: 0,
            since_unix: super::super::supervisor::now_unix(),
            turns: 0,
            epoch: 0,
            task: tokio::spawn(async {}),
        };
        let judged = JudgedCandidates {
            fallback: None,
            cooling: Some((super::super::supervisor::now_unix() + 3_600, candidate)),
            last_error: None,
        };
        let config = normalize_warp(None);
        let started = tokio::time::Instant::now();
        let result = supervisor
            .finish_pooled(
                &config,
                "reactive",
                "zen",
                tokio::time::Instant::now() + Duration::from_millis(100),
                judged,
            )
            .await;
        assert!(result.is_err(), "cooling past deadline fails closed");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "no sleep past deadline: {:?}",
            started.elapsed()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn reactive_burnt_fallback_resamples_not_dials() {
        // Known-burnt pooled fallback (score = cooldown
        // seconds) must not be accepted on a reactive
        // hop: dialing it repeats the 429 and exhausts
        // hops in seconds, forcing client retries.
        // Proactive/manual never dial burnt either.
        let dir = std::env::temp_dir().join(format!("warp-burnt-fallback-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let supervisor = Supervisor::new(&dir);
        let candidate = |slot: usize| super::super::supervisor::Generation {
            port: 0,
            transport: "h3",
            endpoint: "162.159.197.1:443".parse::<SocketAddr>().unwrap(),
            handshake_ms: 10,
            trace: Trace {
                ip: "2a09:bac5:1::1".to_string(),
                colo: "SIN".to_string(),
                country: "ID".to_string(),
                warp_on: true,
            },
            pool_index: slot,
            since_unix: super::super::supervisor::now_unix(),
            turns: 0,
            epoch: 0,
            task: tokio::spawn(async {}),
        };
        let config = normalize_warp(None);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let judged = JudgedCandidates {
            fallback: Some((3_600, candidate(0))),
            cooling: None,
            last_error: None,
        };
        let result = supervisor
            .finish_pooled(&config, "reactive", "kilo:model", deadline, judged)
            .await;
        assert!(result.is_err(), "reactive burnt fallback resamples");
        let judged = JudgedCandidates {
            fallback: Some((3_600, candidate(1))),
            cooling: None,
            last_error: None,
        };
        let result = supervisor
            .finish_pooled(&config, "proactive", "kilo:model", deadline, judged)
            .await;
        assert!(result.is_err(), "proactive never dials burnt either");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
