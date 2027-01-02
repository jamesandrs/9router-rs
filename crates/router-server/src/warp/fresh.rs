//! Force-fresh-registration rotation (/64 reset) and
//! the egress epoch Zen identity binds to. Split from
//! `supervisor.rs` (file-size bound); same `Supervisor`
//! impl. Builds run without the inner lock under the
//! threaded rotation deadline; slot choice/marking,
//! judging and accept are short lock sections.

use std::sync::Arc;

use anyhow::{Context, bail};
use router_core::config_store::WarpConfig;

use super::regions::{quota_provider, quota_reset_unix, quota_scope};
use super::register;
use super::supervisor::{
    Generation, Inner, Persisted, SlotGuard, Supervisor, now_unix, record_egress,
};

fn near_deadline(deadline: tokio::time::Instant) -> bool {
    deadline.saturating_duration_since(tokio::time::Instant::now())
        < std::time::Duration::from_secs(12)
}

/// Whether a failed fresh build retries another
/// registration: sample/connect failure on a fresh
/// registration (device force-reset: H3+H2 trace
/// reset on the new credential) registers again on
/// another slot, bounded by the attempt budget.
/// Registration 429/cooldown instead falls back to
/// pooled rotation at once — re-registering into a
/// rate limit only deepens it. TLS/http2 pin failure
/// is endpoint scope: re-registering repeats it for
/// minutes (Harry 2min rotating + spam), so pooled
/// fallback at once. Fail-closed only if the pool
/// cannot rotate.
fn fresh_build_retryable(
    error: &anyhow::Error,
    attempt: usize,
    attempts: usize,
    deadline: tokio::time::Instant,
) -> bool {
    let text = format!("{error:#}");
    let rate_limited = text.contains("429") || text.contains("cooldown");
    let tls_scoped = super::build::classify_warp_error(error) == "tls-pin";
    !rate_limited && !tls_scoped && attempt + 1 < attempts && !near_deadline(deadline)
}

impl Supervisor {
    /// Force-fresh-registration rotation (/64 reset):
    /// register a brand-new Warp device (free pool slot,
    /// else recycle a non-active slot's credentials) and
    /// swap to it. CONNECT-IP egress follows the
    /// registration /64, so this is the only rotation
    /// that guarantees leaving a quota-shared /64.
    /// Registration cooldown is checked BEFORE any
    /// credential is discarded. Reset-account shape
    /// (usque/warpgo, pi-bansos, opencode-infinite):
    /// accept the first new egress — only an exact-IP
    /// duplicate or quota-/64 burnt sample retries
    /// another registration (bounded), never colo /
    /// /32 prefix / recent rejection. Pooled rotation is
    /// only the cooldown/failure fallback. Fail-closed
    /// only when pooled rotation cannot move either.
    pub(super) async fn rotate_fresh(
        self: &Arc<Self>,
        config: &WarpConfig,
        reason: &str,
        lane: &str,
        deadline: tokio::time::Instant,
    ) -> anyhow::Result<()> {
        if let Some(until) = register::cooldown_until(&self.cooldown_path()) {
            // Cooldown gates only fresh registrations
            // beyond the pool: rotate among registered
            // pool slots instead of failing closed with a
            // usable pool on disk (device: pool 6/8 +
            // cooldown bricked every rotation).
            tracing::warn!(
                until,
                "warp fresh registration in cooldown; pooled rotation fallback"
            );
            return self.rotate_pooled(config, reason, lane, deadline).await;
        }
        let current_ip = {
            let mut inner = self.inner.lock().await;
            prune_burnt(&mut inner.persisted, now_unix());
            inner
                .lane_generation(lane)
                .map_or_else(String::new, |active| active.trace.ip.clone())
        };
        let region_cap = 1;
        let attempts = usize::try_from(config.sample_attempts)
            .unwrap_or(8)
            .clamp(2, 3);
        for attempt in 0..attempts {
            if attempt > 0 {
                // Another registration+build cannot fit
                // the deadline: pooled fallback instead
                // of pacing into an exhausted budget.
                if near_deadline(deadline) {
                    tracing::warn!(
                        attempt,
                        "fresh retry near rotation deadline; pooled rotation fallback"
                    );
                    return self.rotate_pooled(config, reason, lane, deadline).await;
                }
                // Pace fresh registrations (API 429s on
                // bursts; device hop1 fresh -> 429),
                // capped by the threaded deadline.
                let pace = if self.is_scripted() {
                    std::time::Duration::ZERO
                } else {
                    super::supervisor::deadline_capped(
                        Some(deadline),
                        std::time::Duration::from_millis(1_500 + pace_jitter_ms()),
                    )
                };
                tokio::time::sleep(pace).await;
            }
            // No free fresh slot (every candidate is
            // building) or recycle failed: pooled
            // rotation fallback, never steal a claim.
            let (slot, mut slot_guard) = match self.fresh_slot_marked().await {
                Ok(pair) => pair,
                Err(error) => {
                    tracing::warn!(%error,
                        "warp fresh slot unavailable; pooled rotation fallback");
                    return self.rotate_pooled(config, reason, lane, deadline).await;
                }
            };
            let built = self
                .build_capped(
                    config,
                    slot,
                    config.sample_egress(),
                    region_cap,
                    Some(deadline),
                )
                .await;
            slot_guard.release(&self.inner).await;
            let candidate = match built {
                Ok(candidate) => candidate,
                Err(error) => {
                    if fresh_build_retryable(&error, attempt, attempts, deadline) {
                        tracing::info!(slot, attempt, "warp fresh build failed; registering again");
                        continue;
                    }
                    tracing::warn!(%error, slot,
                        "warp fresh registration failed; pooled rotation fallback");
                    return self.rotate_pooled(config, reason, lane, deadline).await;
                }
            };
            let ip = candidate.trace.ip.clone();
            // Quota-unit admission: a new account's
            // first egress is accepted even in SIN /
            // bac1 / bac5 / recent — references reset
            // and connect immediately. Only the same
            // exact IP, the same quota /64 as current,
            // or a /64 burnt for this provider retries
            // another registration (bounded); colo /
            // /32 / country never reject.
            let exact_duplicate = config.sample_egress() && ip == current_ip && !ip.is_empty();
            let bad = self.exact_bad(config, &ip, &current_ip, lane).await;
            if bad && attempt + 1 < attempts {
                if near_deadline(deadline) {
                    tracing::warn!(egress = %super::masked_ip(&ip), slot, attempt,
                        "fresh exact duplicate/burnt near rotation deadline; pooled rotation fallback");
                    return self.rotate_pooled(config, reason, lane, deadline).await;
                }
                tracing::warn!(egress = %super::masked_ip(&ip), slot, attempt,
                    "fresh registration sampled exact duplicate/burnt egress; registering again");
                continue;
            }
            if bad {
                // Never dial a known-burnt /64 for this
                // model (Jayden): bounded fresh retries
                // spent, pooled sampling within the same
                // deadline is next; if that also finds
                // only burnt egresses the rotation fails
                // and the caller surfaces the verbatim
                // upstream verdict, not a burnt redial.
                let _ = exact_duplicate;
                tracing::warn!(egress = %super::masked_ip(&ip), slot,
                    "fresh egress burnt/duplicate after bounded retries; pooled rotation fallback");
                return self.rotate_pooled(config, reason, lane, deadline).await;
            }
            tracing::info!(egress = %super::masked_ip(&ip), slot, transport = candidate.transport,
                colo = %candidate.trace.colo,
                "warp rotation: fresh registration (/64 reset)");
            self.accept(config, candidate, reason, lane).await;
            return Ok(());
        }
        // Unreachable: last bad attempt returns pooled
        // fallback above; keep fail-closed guard.
        bail!("warp fresh registration rotation exhausted (fail-closed)")
    }

    /// Quota-unit admission for a reset candidate:
    /// same exact IP, same `IPv6` /64 as current, or
    /// a /64 burnt for this provider.
    async fn exact_bad(&self, config: &WarpConfig, ip: &str, current_ip: &str, lane: &str) -> bool {
        config.sample_egress()
            && !ip.is_empty()
            && (egress_key(ip) == egress_key(current_ip)
                || (config.burnt_ledger()
                    && is_burnt_for(&self.inner.lock().await.persisted, ip, lane, now_unix())))
    }

    /// Choose + mark the fresh slot in one short lock
    /// section, recycling its old registration when the
    /// slot is occupied (only after the cooldown check
    /// in the caller). The build itself runs lock-free;
    /// the caller unmarks after it.
    async fn fresh_slot_marked(self: &Arc<Self>) -> anyhow::Result<(usize, SlotGuard)> {
        let (slot, recycle, claim) = {
            let mut inner = self.inner.lock().await;
            let slot = self.fresh_slot(&inner);
            // Occupied fallback slot: refuse, never
            // steal another builder's claim (and never
            // recycle/reset its registration under it).
            let Some(claim) = inner.mark_building(slot) else {
                bail!("warp fresh slot {slot} already building (fail-closed)");
            };
            let recycle = self.pool_path(slot).exists();
            if recycle {
                super::bench::reset_slot(&mut inner.persisted, slot);
            }
            (slot, recycle, claim)
        };
        let mut slot_guard = SlotGuard::new(Arc::clone(self), vec![(slot, claim)]);
        if recycle {
            let path = self.pool_path(slot);
            if let Err(error) = std::fs::remove_file(&path)
                .with_context(|| format!("warp recycle pool slot {slot}"))
            {
                slot_guard.release(&self.inner).await;
                return Err(error);
            }
        }
        Ok((slot, slot_guard))
    }

    /// Slot for a fresh registration: first unused slot
    /// (pool replenish, cap 16), else recycle the next
    /// slot that is neither active nor a ready spare.
    fn fresh_slot(&self, inner: &Inner) -> usize {
        if let Some(slot) = (0..16)
            .find(|index| !self.pool_path(*index).exists() && !inner.building_slots.contains(index))
        {
            return slot;
        }
        let active = inner.active.as_ref().map_or(0, |a| a.pool_index);
        (1..16)
            .map(|offset| (active + offset) % 16)
            .find(|slot| {
                inner.spares.iter().all(|spare| spare.pool_index != *slot)
                    && inner
                        .lane_actives
                        .values()
                        .all(|lane| lane.pool_index != *slot)
                    && !inner.building_slots.contains(slot)
            })
            .unwrap_or((active + 1) % 16)
    }

    /// Reactive quota burn: `IPv6` /64 quota unit
    /// (`IPv4` exact), provider-scoped, rolling
    /// window. No /32 prefix / colo / country keys
    /// — burning the shared SIN pool made every
    /// future candidate "bad" and rotation
    /// discarded its only pool (Harry 502).
    pub(super) fn burn_current(
        inner: &mut Inner,
        config: &WarpConfig,
        lane: &str,
        reset_unix: Option<i64>,
    ) {
        inner.persisted.proven.remove(lane);
        if let Some(active) = inner.lane_generation(lane) {
            let pool_index = active.pool_index;
            let handshake_ms = active.handshake_ms;
            super::bench::record_slot_outcome(
                &mut inner.persisted,
                pool_index,
                false,
                Some(handshake_ms),
                super::bench::SLOT_BURN_COOLDOWN_SECONDS,
                now_unix(),
            );
        }
        let ip = inner
            .lane_generation(lane)
            .map_or_else(String::new, |active| active.trace.ip.clone());
        if !ip.is_empty() {
            let now = now_unix();
            let key = scoped_key(lane, &egress_key(&ip));
            let expiry = burnt_expiry_for(now, config.burnt_minutes, lane, &key, reset_unix);
            // Re-burning a live burnt unit never extends
            // it: rotation accepting a known-burnt
            // best-effort egress and 429ing again pushed
            // expiry to now+window every hop, so the
            // pool never replenished while rotating
            // (30+ Kilo hops, stuck 429). Earliest live
            // expiry wins; burnt_at/reason stay with it.
            let existing = inner
                .persisted
                .burnt
                .get(&key)
                .map(|stored| effective_expiry(&inner.persisted, &key, *stored))
                .filter(|live| *live > now);
            if existing.is_none_or(|live| expiry < live) {
                inner.persisted.burnt_at.insert(key.clone(), now);
                if reset_unix.is_some_and(|reset| reset > now) {
                    inner.persisted.burnt_exact.insert(key.clone());
                    inner
                        .persisted
                        .burnt_reason
                        .insert(key.clone(), "quota-429".to_string());
                } else {
                    inner.persisted.burnt_exact.remove(&key);
                    inner
                        .persisted
                        .burnt_reason
                        .insert(key.clone(), "quota-429-nominal".to_string());
                }
                inner.persisted.burnt.insert(key, expiry);
            }
        }
    }

    pub(super) fn record_probe(&self, generation: &Generation) {
        if generation.trace.colo.is_empty() {
            return;
        }
        {
            let mut probes = self
                .probes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if probes.map.len() >= 64 && !probes.map.contains_key(&generation.endpoint.to_string())
            {
                probes.map.clear();
            }
            probes.map.insert(
                generation.endpoint.to_string(),
                generation.trace.colo.clone(),
            );
        }
    }

    pub(super) async fn accept(
        self: &Arc<Self>,
        config: &WarpConfig,
        candidate: Generation,
        reason: &str,
        lane: &str,
    ) {
        self.record_probe(&candidate);
        let mut inner = self.inner.lock().await;
        super::bench::record_slot_outcome(
            &mut inner.persisted,
            candidate.pool_index,
            true,
            Some(candidate.handshake_ms),
            0,
            now_unix(),
        );
        let mut candidate = candidate;
        inner.persisted.rotations += 1;
        match reason {
            "reactive" => inner.persisted.reactive_rotations += 1,
            "proactive" => inner.persisted.proactive_rotations += 1,
            _ => {}
        }
        inner.persisted.last_rotation_unix = now_unix();
        inner.persisted.last_rotation_reason = reason.to_string();
        tracing::info!(
            reason,
            lane,
            rotations = inner.persisted.rotations,
            burnt = inner.persisted.burnt.len(),
            "warp rotation accepted"
        );
        record_egress(&mut inner.persisted, &candidate);
        if candidate.epoch == 0 {
            candidate.epoch = epoch_of(&inner).max(1);
        }
        // New egress is unproven for this lane until a
        // 200 lands on it; other lanes keep their own
        // generation + proven record untouched.
        inner.persisted.proven.remove(lane);
        if lane.is_empty() {
            inner.active = Some(candidate);
        } else {
            inner.active = Some(candidate.mirror());
            inner
                .lane_actives
                .insert(Inner::lane_key(lane).to_string(), candidate);
        }
        // No persist here: rotation wrappers own it
        // (deadline + proactive persist on success,
        // error, and timeout alike — no duplicate).
        drop(inner);
        // Spares are pooled registrations: force-fresh
        // rotation ignores them while fresh registration
        // is available, but they are the cooldown
        // fallback, so keep them warm either way.
        self.prewarm(config, lane);
    }

    /// Current egress epoch: 48-bit salted hash of the
    /// rotation counter + sampled egress + pool slot.
    /// Changes on every accepted rotation and on a fresh
    /// initial generation; stable within one egress.
    /// Zen identity binds to it (fresh session per epoch)
    /// without the raw egress ever entering identity
    /// state or logs.
    pub async fn egress_epoch(&self) -> u64 {
        epoch_of(&*self.inner.lock().await)
    }

    /// Atomic (SOCKS port, egress epoch) snapshot under
    /// one lock: port and epoch read separately could
    /// pair a dialed port with a newer rotation's epoch
    /// (identity bound to the wrong egress, burn aimed
    /// at an innocent fresh egress).
    pub async fn active_snapshot(&self) -> Option<(u16, u64)> {
        let inner = self.inner.lock().await;
        inner.active.as_ref().map(|active| {
            (
                active.port,
                if active.epoch == 0 {
                    epoch_of(&inner)
                } else {
                    active.epoch
                },
            )
        })
    }

    /// Dispatch-time egress attribution for Request
    /// Logs (pi-bansos `warpDispatchIp`, masked):
    /// hashed quota-unit key + epoch + burnt reset
    /// for `lane`, captured before dialing. Raw IP
    /// never leaves the supervisor.
    pub(crate) async fn egress_attribution(&self, lane: &str) -> crate::EgressAttribution {
        let inner = self.inner.lock().await;
        let Some(active) = inner.lane_generation(lane).or(inner.active.as_ref()) else {
            return crate::EgressAttribution::default();
        };
        let epoch = active.epoch;
        let ip = if active.trace.ip.is_empty() {
            inner.persisted.last_egress.clone()
        } else {
            active.trace.ip.clone()
        };
        if ip.is_empty() {
            return crate::EgressAttribution::default();
        }
        let unit = egress_key(&ip);
        let scoped = scoped_key(lane, &unit);
        let reset_at = inner
            .persisted
            .burnt
            .get(&scoped)
            .map(|expiry| effective_expiry(&inner.persisted, &scoped, *expiry))
            .filter(|expiry| *expiry > now_unix());
        crate::EgressAttribution {
            key: super::masked_ip(&unit).replace("ip#", "egress#"),
            epoch: i64::try_from(if epoch == 0 { epoch_of(&inner) } else { epoch }).ok(),
            reset_at,
        }
    }
}

mod burnt;
pub(super) use burnt::*;
