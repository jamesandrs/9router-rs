//! Automatic bench + keypool ordering (opencode-hop
//! behavior axis, clean-room): pre-verified spare
//! generations form a scored bench — promotion takes
//! the best-scored spare first, never FIFO — and pooled
//! Warp registrations form a keypool ordered by
//! persisted per-slot outcomes (success/failure counts,
//! handshake-latency EWMA, slot cooldown), skipping
//! cooling slots. No account farming, no stored IPs in
//! status: bench/keypool rows carry scores and colo
//! only. Identity epoch stays in `fresh.rs`.

use std::collections::VecDeque;
use std::sync::Arc;

use router_core::config_store::WarpConfig;

use serde::{Deserialize, Serialize};

use super::fresh::{candidate_cooldown_expiry, egress_key, is_burnt_for};
use super::regions::colo_region;
use super::supervisor::{Generation, Inner, Persisted, SlotGuard, Supervisor, now_unix};

/// Slot cooldown after a quota burn (bench rest,
/// hop's 10-minute bench axis): the slot's egress is
/// burnt for the provider window, but a reconnect can
/// sample a fresh egress, so the slot rests minutes,
/// not the full UTC-day egress window.
pub(super) const SLOT_BURN_COOLDOWN_SECONDS: i64 = 600;
/// Slot cooldown after a build/sample failure.
pub(super) const SLOT_FAILURE_COOLDOWN_SECONDS: i64 = 60;

impl Supervisor {
    /// Background-fill spares up to `spare_count`, builds
    /// in parallel per slot. Spares older than the
    /// proactive window (TTL) or duplicating active
    /// egress are dropped and refilled.
    pub(super) fn prewarm(self: &Arc<Self>, config: &WarpConfig, lane: &str) {
        if self.is_scripted() {
            return;
        }
        let wanted = usize::try_from(config.spare_count).unwrap_or(2).min(5);
        if wanted == 0 {
            return;
        }
        // Spawn only the deficit: one coordinator
        // snapshots spares + in-flight builds (MAX
        // sentinel excluded), then spawns that many
        // workers; each worker re-checks the gate.
        let supervisor = self.clone();
        let config = config.clone();
        let lane = lane.to_string();
        tokio::spawn(async move {
            let deficit = {
                let mut inner = supervisor.inner.lock().await;
                let ttl = config.proactive_minutes.max(1) * 60;
                super::bench::prune_stale_spares(&mut inner, now_unix(), ttl);
                super::bench::prewarm_deficit(
                    inner.spares.len(),
                    inner.building_slots.iter().copied(),
                    wanted,
                )
            };
            for _ in 0..deficit {
                let supervisor = supervisor.clone();
                let config = config.clone();
                let lane = lane.clone();
                tokio::spawn(async move {
                    let (next_index, claim) = {
                        let mut inner = supervisor.inner.lock().await;
                        let ttl = config.proactive_minutes.max(1) * 60;
                        super::bench::prune_stale_spares(&mut inner, now_unix(), ttl);
                        if super::bench::prewarm_deficit(
                            inner.spares.len(),
                            inner.building_slots.iter().copied(),
                            wanted,
                        ) == 0
                        {
                            return;
                        }
                        let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
                        // Registered slots only: prewarm never
                        // triggers a registration API call.
                        let existing = supervisor.existing_slots(pool);
                        if existing.is_empty() {
                            return;
                        }
                        let Some(index) =
                            super::bench::pick_bench_slot(&inner, &existing, now_unix())
                        else {
                            return;
                        };
                        // Occupied claim refused: skip
                        // this prewarm worker, never steal
                        // another builder's slot.
                        let Some(claim) = inner.mark_building(index) else {
                            return;
                        };
                        (index, claim)
                    };
                    let mut slot_guard =
                        SlotGuard::new(Arc::clone(&supervisor), vec![(next_index, claim)]);
                    let deadline = tokio::time::Instant::now()
                        + std::time::Duration::from_secs(super::supervisor::INITIAL_BUILD_SECONDS);
                    let built = supervisor
                        .build(&config, next_index, config.sample_egress(), Some(deadline))
                        .await;
                    let mut inner = supervisor.inner.lock().await;
                    inner.unmark_building_token(next_index, claim);
                    slot_guard.disarm();
                    match built {
                        Ok(generation) => super::bench::admit_bench(
                            &mut inner,
                            generation,
                            &lane,
                            config.burnt_ledger(),
                            wanted,
                            now_unix(),
                        ),
                        Err(error) => {
                            tracing::debug!(%error, "warp spare prewarm failed");
                            super::bench::record_slot_outcome(
                                &mut inner.persisted,
                                next_index,
                                false,
                                None,
                                super::bench::SLOT_FAILURE_COOLDOWN_SECONDS,
                                now_unix(),
                            );
                        }
                    }
                    // Admission/failure outcomes persist
                    // now, not on some later rotation.
                    let snapshot = inner.persist_snapshot();
                    drop(inner);
                    supervisor.persist_snapshot(snapshot).await;
                });
            }
        });
    }
}

/// Persisted per-slot keypool stats. Keyed by pool
/// index (string) in `Persisted::slot_stats`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct SlotStats {
    pub(super) successes: u64,
    pub(super) failures: u64,
    /// Handshake latency EWMA, ms (0 = unproven).
    pub(super) latency_ewma_ms: u64,
    pub(super) cooldown_until_unix: i64,
    pub(super) last_outcome_unix: i64,
}

pub(super) fn slot_stats(persisted: &Persisted, slot: usize) -> SlotStats {
    persisted
        .slot_stats
        .get(&slot.to_string())
        .copied()
        .unwrap_or_default()
}

/// Record one slot outcome: verified generation
/// accepted/prewarmed (success, latency sampled) or
/// quota burn / build failure (failure + slot rest).
/// EWMA alpha 1/4 keeps recent handshakes dominant
/// without one slow dial exiling a good slot.
pub(super) fn record_slot_outcome(
    persisted: &mut Persisted,
    slot: usize,
    success: bool,
    latency_ms: Option<u128>,
    cooldown_seconds: i64,
    now: i64,
) {
    let stats = persisted.slot_stats.entry(slot.to_string()).or_default();
    if success {
        stats.successes += 1;
        stats.cooldown_until_unix = 0;
    } else {
        stats.failures += 1;
        if cooldown_seconds > 0 {
            stats.cooldown_until_unix = stats.cooldown_until_unix.max(now + cooldown_seconds);
        }
    }
    if let Some(latency) = latency_ms {
        let sample = u64::try_from(latency.min(60_000)).unwrap_or(60_000);
        stats.latency_ewma_ms = if stats.latency_ewma_ms == 0 {
            sample
        } else {
            (stats.latency_ewma_ms * 3 + sample) / 4
        };
    }
    stats.last_outcome_unix = now;
}

/// Fresh registration recycled into a slot: old
/// identity's stats must not judge the new device.
pub(super) fn reset_slot(persisted: &mut Persisted, slot: usize) {
    persisted.slot_stats.remove(&slot.to_string());
}

/// Keypool score (lower better): latency EWMA
/// (unproven slots sit mid-pack so proven-fast slots
/// lead but exploration still happens), failure-rate
/// penalty, small proven-success bonus.
#[must_use]
pub(super) fn keypool_score(stats: SlotStats) -> i64 {
    let latency = if stats.latency_ewma_ms == 0 {
        800
    } else {
        i64::try_from(stats.latency_ewma_ms.min(10_000)).unwrap_or(10_000)
    };
    let total = stats.successes + stats.failures;
    let failure_penalty = if total == 0 {
        0
    } else {
        i64::try_from(stats.failures.saturating_mul(2_000) / (total + 1)).unwrap_or(2_000)
    };
    latency + failure_penalty - i64::try_from(stats.successes.min(20)).unwrap_or(20) * 10
}

/// Keypool order: best-scored registered slots first,
/// excluding `exclude` (active/bench/building) and
/// skipping slots resting in cooldown. When every
/// candidate is cooling, soonest-rested first — the
/// pool never bricks while a slot exists.
pub(super) fn keypool_order(
    slots: &[usize],
    persisted: &Persisted,
    exclude: &[usize],
    now: i64,
) -> Vec<usize> {
    keypool_order_policy(slots, persisted, exclude, now, true)
}

/// [`keypool_order`] with an explicit cooling policy:
/// rotation/initial builds keep the emergency
/// all-cooling fallback (`allow_cooling`), bench
/// prewarm is strict — a cooling slot is never warmed
/// just because only cooling slots remain.
pub(super) fn keypool_order_policy(
    slots: &[usize],
    persisted: &Persisted,
    exclude: &[usize],
    now: i64,
    allow_cooling: bool,
) -> Vec<usize> {
    let mut ready: Vec<(i64, usize)> = Vec::new();
    let mut cooling: Vec<(i64, i64, usize)> = Vec::new();
    for slot in slots {
        if exclude.contains(slot) {
            continue;
        }
        let stats = slot_stats(persisted, *slot);
        if stats.cooldown_until_unix > now {
            cooling.push((stats.cooldown_until_unix, keypool_score(stats), *slot));
        } else {
            ready.push((keypool_score(stats), *slot));
        }
    }
    ready.sort_unstable();
    if !ready.is_empty() || !allow_cooling {
        return ready.into_iter().map(|(_, slot)| slot).collect();
    }
    cooling.sort_unstable();
    cooling.into_iter().map(|(_, _, slot)| slot).collect()
}

/// Prewarm spawn count: only the deficit below
/// `wanted`, counting ready spares plus in-flight
/// bench builds. The `usize::MAX` initial-build
/// sentinel in `building_slots` is not a bench build
/// and never eats bench capacity. Full bench = 0.
#[must_use]
pub(super) fn prewarm_deficit(
    spares: usize,
    building: impl IntoIterator<Item = usize>,
    wanted: usize,
) -> usize {
    let building = building
        .into_iter()
        .filter(|slot| *slot != usize::MAX)
        .count();
    wanted.saturating_sub(spares + building)
}

/// First unregistered pool slot below `cap` (sparse
/// pools replenish the hole, never an existing slot
/// picked by count). `None` when the pool is full.
#[must_use]
pub(super) fn first_missing_slot(existing: &[usize], cap: usize) -> Option<usize> {
    (0..cap).find(|slot| !existing.contains(slot))
}

/// Same quota egress: `IPv6` /64 unit, `IPv4` exact.
#[must_use]
pub(super) fn same_egress(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && egress_key(a) == egress_key(b)
}

/// Consecutive seen-repeat count: a newly seen egress
/// resets the run; only back-to-back repeats count
/// toward pool exhaustion.
#[must_use]
pub(super) fn seen_repeats(repeats: usize, newly_seen: bool) -> usize {
    if newly_seen { 0 } else { repeats + 1 }
}

/// Drop bench spares past their TTL or whose SOCKS
/// task already finished (dead front must never be
/// promoted or reported ready).
pub(super) fn prune_stale_spares(inner: &mut Inner, now: i64, ttl_seconds: i64) {
    inner
        .spares
        .retain(|spare| !spare.task.is_finished() && now - spare.since_unix < ttl_seconds);
}

/// Bench score (lower better) for one pre-verified
/// spare: quota-unit provider cooldown dominates (burnt
/// bench never promotes ahead of clean bench), then
/// handshake latency, bench age (stale spares decay),
/// transport, and the slot's keypool record.
#[must_use]
pub(super) fn bench_score(
    generation: &Generation,
    persisted: &Persisted,
    lane: &str,
    now: i64,
) -> i64 {
    let cooldown = candidate_cooldown_expiry(persisted, &generation.trace.ip, lane, now)
        .map_or(0, |expiry| expiry - now);
    let handshake = i64::try_from(generation.handshake_ms.min(10_000)).unwrap_or(10_000);
    let age = (now - generation.since_unix).clamp(0, 3_600);
    let transport = if generation.transport == "h2" { 250 } else { 0 };
    cooldown.saturating_mul(1_000)
        + handshake
        + age * 10
        + transport
        + keypool_score(slot_stats(persisted, generation.pool_index)) / 2
}

/// Bench indices best-first (status + promotion share
/// one ordering; FIFO order is never consulted).
pub(super) fn bench_order(
    spares: &VecDeque<Generation>,
    persisted: &Persisted,
    lane: &str,
    now: i64,
) -> Vec<usize> {
    let mut scored: Vec<(i64, usize)> = spares
        .iter()
        .enumerate()
        .map(|(index, spare)| (bench_score(spare, persisted, lane, now), index))
        .collect();
    scored.sort_unstable();
    scored.into_iter().map(|(_, index)| index).collect()
}

/// Promote the best-scored bench spare. A spare burnt
/// for this lane or duplicating the current egress is
/// passed over for a clean one; if every spare is
/// burnt/duplicate the best of them still returns so
/// the caller's judged-cooldown flow (shortest reuse
/// / discard) decides, never silent direct.
pub(super) fn pop_best_bench(
    inner: &mut Inner,
    lane: &str,
    now: i64,
    current_ip: &str,
    ttl_seconds: i64,
) -> Option<Generation> {
    prune_stale_spares(inner, now, ttl_seconds);
    let order = bench_order(&inner.spares, &inner.persisted, lane, now);
    let pick = order
        .iter()
        .copied()
        .find(|index| {
            let spare = &inner.spares[*index];
            !same_egress(&spare.trace.ip, current_ip)
                && !is_burnt_for(&inner.persisted, &spare.trace.ip, lane, now)
        })
        .or_else(|| order.first().copied())?;
    inner.spares.remove(pick)
}

/// Status bench rows, best-first, stored IPs hidden.
pub(super) fn bench_entries(inner: &Inner, now: i64) -> Vec<serde_json::Value> {
    bench_order(&inner.spares, &inner.persisted, "", now)
        .into_iter()
        .enumerate()
        .map(|(rank, index)| {
            let spare = &inner.spares[index];
            serde_json::json!({
                "rank": rank + 1,
                "score": bench_score(spare, &inner.persisted, "", now),
                "egressIp": "",
                "colo": spare.trace.colo,
                "coloRegion": colo_region(&spare.trace.colo),
                "transport": spare.transport,
                "endpoint": spare.endpoint.to_string(),
                "poolIndex": spare.pool_index,
                "handshakeMs": spare.handshake_ms,
                "ageSeconds": now - spare.since_unix,
            })
        })
        .collect()
}

/// Status keypool rows for registered slots,
/// best-first with persisted stats, no IPs/secrets.
pub(super) fn keypool_entries(
    persisted: &Persisted,
    existing: &[usize],
    now: i64,
) -> Vec<serde_json::Value> {
    keypool_order(existing, persisted, &[], now)
        .into_iter()
        .enumerate()
        .map(|(rank, slot)| {
            let stats = slot_stats(persisted, slot);
            serde_json::json!({
                "rank": rank + 1,
                "poolIndex": slot,
                "score": keypool_score(stats),
                "successes": stats.successes,
                "failures": stats.failures,
                "latencyEwmaMs": stats.latency_ewma_ms,
                "cooldownSeconds": (stats.cooldown_until_unix - now).max(0),
            })
        })
        .collect()
}

/// Bench fill slot: keypool best registered slot not
/// active, already on the bench, or building.
pub(super) fn pick_bench_slot(inner: &Inner, existing: &[usize], now: i64) -> Option<usize> {
    let mut exclude: Vec<usize> = inner.spares.iter().map(|s| s.pool_index).collect();
    exclude.extend(inner.building_slots.iter().copied());
    if let Some(active) = &inner.active {
        exclude.push(active.pool_index);
    }
    // Strict: prewarm never warms a cooling slot
    // (rotation keeps the emergency fallback).
    keypool_order_policy(existing, &inner.persisted, &exclude, now, false)
        .first()
        .copied()
}

/// Admit a prewarmed generation to the bench:
/// duplicate/burnt egress rejected (burnt slot rests),
/// clean generation recorded pre-verified and benched.
pub(super) fn admit_bench(
    inner: &mut Inner,
    generation: Generation,
    lane: &str,
    burnt_ledger: bool,
    wanted: usize,
    now: i64,
) {
    let duplicate = inner
        .active
        .as_ref()
        .is_some_and(|a| same_egress(&a.trace.ip, &generation.trace.ip))
        || inner
            .spares
            .iter()
            .any(|s| same_egress(&s.trace.ip, &generation.trace.ip));
    let burnt = burnt_ledger && is_burnt_for(&inner.persisted, &generation.trace.ip, lane, now);
    if duplicate || burnt {
        tracing::debug!(egress = %generation.trace.ip,
            "warp spare probe rejected duplicate/burnt");
        if burnt {
            record_slot_outcome(
                &mut inner.persisted,
                generation.pool_index,
                false,
                Some(generation.handshake_ms),
                SLOT_BURN_COOLDOWN_SECONDS,
                now,
            );
        }
    } else if inner.spares.len() < wanted {
        record_slot_outcome(
            &mut inner.persisted,
            generation.pool_index,
            true,
            Some(generation.handshake_ms),
            0,
            now,
        );
        inner.spares.push_back(generation);
    }
}

#[cfg(test)]
mod tests {
    use super::super::Trace;
    use super::super::supervisor::Persisted;
    use super::{
        SLOT_BURN_COOLDOWN_SECONDS, admit_bench, bench_order, first_missing_slot, keypool_order,
        keypool_score, pick_bench_slot, pop_best_bench, prewarm_deficit, record_slot_outcome,
        same_egress, seen_repeats, slot_stats,
    };
    use crate::warp::supervisor::{Generation, Inner};
    use std::collections::{HashMap, HashSet};
    use std::net::SocketAddr;

    fn generation(slot: usize, ip: &str, colo: &str, handshake_ms: u128, since: i64) -> Generation {
        Generation {
            port: 0,
            transport: "h3",
            endpoint: "162.159.197.1:443".parse::<SocketAddr>().unwrap(),
            handshake_ms,
            trace: Trace {
                ip: ip.to_string(),
                colo: colo.to_string(),
                country: "ID".to_string(),
                warp_on: true,
            },
            pool_index: slot,
            since_unix: since,
            turns: 0,
            epoch: 0,
            task: tokio::spawn(async {}),
        }
    }

    fn inner(spares: Vec<Generation>) -> Inner {
        Inner {
            active: None,
            lane_actives: std::collections::HashMap::new(),
            bench_promotions: 0,
            spares: spares.into_iter().collect(),
            persisted: Persisted::default(),
            last_used_unix: 0,
            building_slots: HashSet::new(),
            building_started_unix: std::collections::HashMap::new(),
            building_tokens: std::collections::HashMap::new(),
            next_building_token: 0,
            config_fingerprint: String::new(),
            last_error: String::new(),
            next_persist_seq: 0,
        }
    }

    #[tokio::test]
    async fn bench_promotes_best_scored_not_fifo() {
        let now = 1_000_000;
        // FIFO head is slow + stale; tail is fast + fresh.
        let mut state = inner(vec![
            generation(0, "2a09:bac5:1::1", "SIN", 2_000, now - 900),
            generation(1, "2a09:bac5:2::1", "SIN", 120, now - 10),
            generation(2, "2a09:bac5:3::1", "SIN", 400, now - 60),
        ]);
        let order = bench_order(&state.spares, &state.persisted, "zen", now);
        assert_eq!(order, [1, 2, 0], "best-scored bench first");
        let promoted = pop_best_bench(&mut state, "zen", now, "", 3_600).unwrap();
        assert_eq!(promoted.pool_index, 1);
        assert_eq!(state.spares.len(), 2);
    }

    #[tokio::test]
    async fn bench_skips_burnt_and_duplicate_for_clean() {
        let now = 1_000_000;
        let mut state = inner(vec![
            generation(0, "2a09:bac5:1::1", "SIN", 50, now),
            generation(1, "2a09:bac5:2::1", "SIN", 900, now),
        ]);
        // Fastest spare is burnt for zen; slower clean wins.
        state.persisted.burnt =
            HashMap::from([("provider:zen:2a09:bac5:1::1".to_string(), now + 3_600)]);
        let promoted = pop_best_bench(&mut state, "zen", now, "", 3_600).unwrap();
        assert_eq!(promoted.pool_index, 1, "burnt bench passed over");
        // Duplicate of current egress also passed over
        // when a clean spare exists; all-burnt still
        // returns best for judged-cooldown handling.
        let mut state = inner(vec![
            generation(0, "2a09:bac5:9::1", "SIN", 50, now),
            generation(1, "2a09:bac5:2::1", "SIN", 900, now),
        ]);
        let promoted = pop_best_bench(&mut state, "zen", now, "2a09:bac5:9::1", 3_600).unwrap();
        assert_eq!(promoted.pool_index, 1);
    }

    #[test]
    fn keypool_orders_by_stats_and_skips_cooldown() {
        let now = 1_000_000;
        let mut persisted = Persisted::default();
        // Slot 0: proven fast. Slot 1: failure-prone.
        // Slot 2: unproven. Slot 3: fast but resting.
        for _ in 0..5 {
            record_slot_outcome(&mut persisted, 0, true, Some(100), 0, now);
        }
        for _ in 0..4 {
            record_slot_outcome(&mut persisted, 1, false, Some(2_000), 0, now);
        }
        record_slot_outcome(
            &mut persisted,
            3,
            false,
            Some(80),
            SLOT_BURN_COOLDOWN_SECONDS,
            now,
        );
        let order = keypool_order(&[0, 1, 2, 3], &persisted, &[], now);
        assert_eq!(order, [0, 2, 1], "cooling slot skipped, stats order");
        // Excluded (active/bench) slots never repeat.
        assert_eq!(keypool_order(&[0, 1, 2, 3], &persisted, &[0], now), [2, 1]);
        // All cooling: soonest-rested first, never empty.
        let mut all = Persisted::default();
        record_slot_outcome(&mut all, 0, false, None, 600, now);
        record_slot_outcome(&mut all, 1, false, None, 60, now);
        assert_eq!(keypool_order(&[0, 1], &all, &[], now), [1, 0]);
    }

    #[test]
    fn slot_outcomes_persist_ewma_and_cooldown() {
        let now = 1_000_000;
        let mut persisted = Persisted::default();
        record_slot_outcome(&mut persisted, 4, true, Some(400), 0, now);
        record_slot_outcome(&mut persisted, 4, true, Some(800), 0, now);
        let stats = slot_stats(&persisted, 4);
        assert_eq!(stats.successes, 2);
        assert_eq!(stats.latency_ewma_ms, 500, "EWMA alpha 1/4");
        record_slot_outcome(
            &mut persisted,
            4,
            false,
            None,
            SLOT_BURN_COOLDOWN_SECONDS,
            now,
        );
        let stats = slot_stats(&persisted, 4);
        assert_eq!(stats.failures, 1);
        assert_eq!(stats.cooldown_until_unix, now + 600);
        assert!(keypool_score(stats) > keypool_score(slot_stats(&Persisted::default(), 9)) - 800);
        // Serde round-trip: stats survive state.json.
        let body = serde_json::to_vec(&persisted).unwrap();
        let back: Persisted = serde_json::from_slice(&body).unwrap();
        assert_eq!(slot_stats(&back, 4).successes, 2);
    }

    #[test]
    fn prewarm_deficit_and_first_missing_slot() {
        // Full bench spawns nothing; one short spawns
        // exactly one; the MAX initial-build sentinel
        // is not a bench build.
        assert_eq!(prewarm_deficit(3, [], 3), 0);
        assert_eq!(prewarm_deficit(2, [], 3), 1);
        assert_eq!(prewarm_deficit(1, [4], 3), 1);
        assert_eq!(prewarm_deficit(2, [usize::MAX], 3), 1);
        assert_eq!(prewarm_deficit(5, [1, 2], 3), 0);
        // Sparse pool replenishes the hole.
        assert_eq!(first_missing_slot(&[0, 2], 16), Some(1));
        assert_eq!(first_missing_slot(&[0, 1, 2], 3), None);
        assert_eq!(first_missing_slot(&[], 16), Some(0));
        // Consecutive repeats only.
        assert_eq!(seen_repeats(2, true), 0);
        assert_eq!(seen_repeats(2, false), 3);
    }

    #[tokio::test]
    async fn bench_quota64_and_prunes_stale() {
        let now = 1_000_000;
        assert!(same_egress("2a09:bac5:1:2::1", "2a09:bac5:1:2::9"));
        assert!(!same_egress("2a09:bac5:1:2::1", "2a09:bac5:1:3::1"));
        // Admission: same-/64 duplicate rejected.
        let mut state = inner(vec![generation(0, "2a09:bac5:1:2::1", "SIN", 100, now)]);
        admit_bench(
            &mut state,
            generation(1, "2a09:bac5:1:2::1", "SIN", 50, now),
            "zen",
            true,
            3,
            now,
        );
        assert_eq!(state.spares.len(), 1, "same-/64 bench rejected");
        // Promotion: TTL-expired spare pruned, fresh wins
        // even when the stale spare scores faster.
        let mut state = inner(vec![
            generation(0, "2a09:bac5:1::1", "SIN", 10, now - 7_200),
            generation(1, "2a09:bac5:2::1", "SIN", 900, now),
        ]);
        let promoted = pop_best_bench(&mut state, "zen", now, "", 1_200).unwrap();
        assert_eq!(promoted.pool_index, 1, "stale bench pruned");
        assert!(state.spares.is_empty());
        // Finished SOCKS task: dead front never promotes.
        let mut state = inner(vec![generation(0, "2a09:bac5:1::1", "SIN", 10, now)]);
        tokio::task::yield_now().await;
        assert!(pop_best_bench(&mut state, "zen", now, "", 1_200).is_none());
        assert!(state.spares.is_empty());
    }

    #[tokio::test]
    async fn prewarm_pick_never_cooling_only() {
        let now = 1_000_000;
        let mut state = inner(vec![]);
        record_slot_outcome(
            &mut state.persisted,
            0,
            false,
            None,
            SLOT_BURN_COOLDOWN_SECONDS,
            now,
        );
        // Only cooling remains: strict prewarm picks none,
        // while rotation order keeps its emergency fallback.
        assert_eq!(pick_bench_slot(&state, &[0], now), None);
        assert_eq!(keypool_order(&[0], &state.persisted, &[], now), [0]);
        assert_eq!(pick_bench_slot(&state, &[0, 1], now), Some(1));
    }
}
