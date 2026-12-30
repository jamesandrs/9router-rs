//! Force-fresh-registration rotation (/64 reset) and
//! the egress epoch Zen identity binds to. Split from
//! `supervisor.rs` (file-size bound); same `Supervisor`
//! impl, no behavior of its own.

use std::sync::Arc;

use anyhow::{Context, bail};
use router_core::config_store::WarpConfig;

use super::regions::{attempted_country, next_country, quota_provider, quota_window_seconds};
use super::register;
use super::supervisor::{Generation, Inner, Persisted, Supervisor, now_unix, record_egress};

impl Supervisor {
    /// Force-fresh-registration rotation (/64 reset):
    /// register a brand-new Warp device (free pool slot,
    /// else recycle a non-active slot's credentials) and
    /// swap to it. CONNECT-IP egress follows the
    /// registration /64, so this is the only rotation
    /// that guarantees leaving a quota-shared /64.
    /// Registration cooldown is checked BEFORE any
    /// credential is discarded; a sampled duplicate/
    /// burnt/recent egress retries another fresh
    /// registration (up to 4, `sampleAttempts`-clamped),
    /// then falls back to pooled rotation instead of
    /// failing closed (APAC retest: duplicate/burnt
    /// fresh samples surfaced 502 while pooled slots
    /// were usable). Fail-closed only when pooled
    /// rotation cannot move either.
    pub(super) async fn rotate_fresh(
        self: &Arc<Self>,
        inner: &mut Inner,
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
            return self
                .rotate_pooled(inner, config, reason, lane, deadline)
                .await;
        }
        let current_ip = inner
            .active
            .as_ref()
            .map_or_else(String::new, |active| active.trace.ip.clone());
        let now = now_unix();
        prune_burnt(&mut inner.persisted, now);
        let region_cap = if config.region_strict || !config.country.is_empty() {
            2
        } else {
            1
        };
        let attempts = usize::try_from(config.sample_attempts)
            .unwrap_or(8)
            .clamp(2, 3);
        for attempt in 0..attempts {
            if attempt > 0 {
                // Pace fresh registrations (API 429s on
                // bursts; device hop1 fresh -> 429).
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
            let slot = self.fresh_slot(inner);
            let path = self.pool_path(slot);
            if path.exists() {
                // Recycle: discard the old registration
                // only after the cooldown check above.
                std::fs::remove_file(&path)
                    .with_context(|| format!("warp recycle pool slot {slot}"))?;
                super::bench::reset_slot(&mut inner.persisted, slot);
            }
            let candidate = match self
                .build_capped(config, slot, config.sample_egress(), region_cap)
                .await
            {
                Ok(candidate) => candidate,
                Err(error) => {
                    // Sample/connect failure on a fresh
                    // registration (device force-reset:
                    // H3+H2 trace reset on the new
                    // credential): register again on
                    // another slot, bounded by the same
                    // attempt budget and 2s pacing above.
                    // Registration 429/cooldown instead
                    // falls back to pooled rotation at
                    // once — re-registering into a rate
                    // limit only deepens it. Fail-closed
                    // only if the pool cannot rotate.
                    let rate_limited = {
                        let text = format!("{error:#}");
                        text.contains("429") || text.contains("cooldown")
                    };
                    // TLS/http2 pin failure is endpoint scope:
                    // re-registering repeats it for minutes
                    // (Harry 2min rotating + spam). Pooled
                    // fallback at once, one warn summary.
                    let tls_scoped = super::build::classify_warp_error(&error) == "tls-pin";
                    if !rate_limited && !tls_scoped && attempt + 1 < attempts {
                        tracing::info!(slot, attempt, "warp fresh build failed; registering again");
                        continue;
                    }
                    tracing::warn!(%error, slot,
                        "warp fresh registration failed; pooled rotation fallback");
                    return self
                        .rotate_pooled(inner, config, reason, lane, deadline)
                        .await;
                }
            };
            let ip = candidate.trace.ip.clone();
            // Colo-burnt alone is NOT bad (Harry rotate
            // 502): anycast pins the device to SIN, so
            // re-registering 3x for a non-SIN colo only
            // burned the 30s rotation budget, then pooled
            // fallback discarded every SIN candidate too.
            // A fresh registration with a clean new
            // IP/prefix in a burnt colo is best-effort
            // accepted; duplicate/burnt/recent still retry.
            let colo_burnt =
                is_colo_burnt_for(&inner.persisted, &candidate.trace.colo, lane, now_unix());
            let bad = config.sample_egress()
                && (is_prefix_burnt_for(&inner.persisted, &ip, lane, now_unix())
                    || same_prefix(&ip, &current_ip)
                    || ip == current_ip
                    || is_recent_uncooled(&inner.persisted, &ip, lane, now_unix())
                    || (config.burnt_ledger()
                        && is_burnt_for(&inner.persisted, &ip, lane, now_unix())));
            if !bad && colo_burnt {
                tracing::warn!(egress = %ip, colo = %candidate.trace.colo, slot,
                    "warp fresh colo quota-burnt; accepting new egress best-effort");
            }
            // Country mismatch alone never re-registers:
            // build resampling already prefers the target
            // and anycast may never deliver it (SIN pool
            // traces ID for SG/MY targets) — retrying
            // fresh registrations for it only burns the
            // registration budget. Status reports the
            // unmet country honestly (countryMatch).
            if bad && attempt + 1 < attempts {
                // Deadline: another registration+build
                // cannot fit the rotation budget — pooled
                // fallback (deadline-aware) instead of an
                // outer-timeout 502.
                if deadline.saturating_duration_since(tokio::time::Instant::now())
                    < std::time::Duration::from_secs(12)
                {
                    tracing::warn!(egress = %ip, slot, attempt,
                        "fresh duplicate/burnt near rotation deadline; pooled rotation fallback");
                    return self
                        .rotate_pooled(inner, config, reason, lane, deadline)
                        .await;
                }
                tracing::warn!(egress = %ip, slot, attempt,
                    "fresh registration sampled duplicate/burnt/recent egress; registering again");
                continue;
            }
            if bad {
                tracing::warn!(egress = %ip, slot,
                    "fresh registrations keep sampling duplicate/burnt/recent; pooled rotation fallback");
                return self
                    .rotate_pooled(inner, config, reason, lane, deadline)
                    .await;
            }
            tracing::info!(egress = %ip, slot, "warp rotation: fresh registration (/64 reset)");
            self.accept(inner, config, candidate, reason, lane);
            return Ok(());
        }
        // Unreachable: last bad attempt returns pooled
        // fallback above; keep fail-closed guard.
        bail!("warp fresh registration rotation exhausted (fail-closed)")
    }

    /// Slot for a fresh registration: first unused slot
    /// (pool replenish, cap 16), else recycle the next
    /// slot that is neither active nor a ready spare.
    fn fresh_slot(&self, inner: &Inner) -> usize {
        if let Some(slot) = (0..16).find(|index| !self.pool_path(*index).exists()) {
            return slot;
        }
        let active = inner.active.as_ref().map_or(0, |a| a.pool_index);
        (1..16)
            .map(|offset| (active + offset) % 16)
            .find(|slot| inner.spares.iter().all(|spare| spare.pool_index != *slot))
            .unwrap_or((active + 1) % 16)
    }

    /// Reactive quota burn: /64 + /32 prefix + colo +
    /// attempted loop country, spread expiry UTC-capped.
    /// Attempted country, not trace country: SIN egress
    /// always traces ID, so burning trace burnt ID every
    /// hop and the loop oscillated SG<->MY (device
    /// PASS46 FAIL16). Colo/prefix record the SIN pool.
    pub(super) fn burn_current(&self, inner: &mut Inner, config: &WarpConfig, lane: &str) {
        // Keypool outcome: burnt slot rests on the
        // bench (10min) while its egress cools 5h.
        if let Some(active) = &inner.active {
            super::bench::record_slot_outcome(
                &mut inner.persisted,
                active.pool_index,
                false,
                Some(active.handshake_ms),
                super::bench::SLOT_BURN_COOLDOWN_SECONDS,
                now_unix(),
            );
        }
        let ip = inner
            .active
            .as_ref()
            .map_or_else(String::new, |active| active.trace.ip.clone());
        if !ip.is_empty() {
            // Burn /64 + /32 prefix + colo, each
            // with spread expiry (UTC-capped).
            let now = now_unix();
            for key in [
                scoped_key(lane, &egress_key(&ip)),
                scoped_key(lane, &prefix_key(&ip)),
            ] {
                let expiry = burnt_expiry_for(now, config.burnt_minutes, lane, &key);
                inner.persisted.burnt_at.insert(key.clone(), now);
                inner.persisted.burnt.insert(key, expiry);
            }
            let colo = inner
                .active
                .as_ref()
                .map_or_else(String::new, |a| a.trace.colo.clone());
            if !colo.is_empty() {
                if let Ok(mut probes) = self.probes.lock() {
                    probes.burnt_colos.insert(colo.clone());
                }
                let key = scoped_key(lane, &colo_key(&colo));
                let expiry = burnt_expiry_for(now, config.burnt_minutes, lane, &key);
                inner.persisted.burnt_at.insert(key.clone(), now);
                inner.persisted.burnt.insert(key, expiry);
            }
            // Burn the attempted loop country too:
            // the loop skips burnt countries until
            // expiry (ID->SG->MY). Not the trace
            // country — SIN egress always traces ID,
            // so burning trace burnt ID every hop and
            // the loop oscillated SG<->MY (device
            // PASS46 FAIL16). Colo/prefix keys above
            // already record the actual SIN pool.
            let trace_country = inner
                .active
                .as_ref()
                .map_or_else(String::new, |a| a.trace.country.clone());
            let country = attempted_country(
                &config.countries,
                inner.persisted.country_index,
                &config.country,
                &trace_country,
            );
            if !country.is_empty() {
                let key = scoped_key(lane, &format!("country:{country}"));
                let expiry = burnt_expiry_for(now, config.burnt_minutes, lane, &key);
                inner.persisted.burnt_at.insert(key.clone(), now);
                inner.persisted.burnt.insert(key, expiry);
            }
        }
    }

    pub(super) fn record_probe(&self, generation: &Generation) {
        if generation.trace.colo.is_empty() {
            return;
        }
        if let Ok(mut probes) = self.probes.lock() {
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

    pub(super) fn accept(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        candidate: Generation,
        reason: &str,
        lane: &str,
    ) {
        self.record_probe(&candidate);
        super::bench::record_slot_outcome(
            &mut inner.persisted,
            candidate.pool_index,
            true,
            Some(candidate.handshake_ms),
            0,
            now_unix(),
        );
        inner.active = Some(candidate);
        inner.persisted.rotations += 1;
        match reason {
            "reactive" => inner.persisted.reactive_rotations += 1,
            "proactive" => inner.persisted.proactive_rotations += 1,
            _ => {}
        }
        inner.persisted.last_rotation_unix = now_unix();
        if let Some(active) = &inner.active {
            record_egress(&mut inner.persisted, active);
        }
        // No persist here: rotation wrappers own it
        // (deadline + proactive persist on success,
        // error, and timeout alike — no duplicate).
        // Spares are pooled registrations: force-fresh
        // rotation ignores them while fresh registration
        // is available, but they are the cooldown
        // fallback, so keep them warm either way.
        self.prewarm(config, lane);
    }

    /// Background-fill spares up to `spare_count`, builds
    /// in parallel per slot. Spares older than the
    /// proactive window (TTL) or duplicating active/recent
    /// egress are dropped and refilled.
    pub(super) fn prewarm(self: &Arc<Self>, config: &WarpConfig, lane: &str) {
        // Spares warm for the NEXT country in the loop.
        let targeted;
        let config = if config.countries.is_empty() {
            config
        } else {
            targeted = {
                let mut c = config.clone();
                let current = if c.country.is_empty() {
                    c.countries[0].clone()
                } else {
                    c.country.clone()
                };
                c.country = next_country(&c.countries, &current, |_| false);
                c
            };
            &targeted
        };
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
                    let next_index = {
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
                        inner.building_slots.insert(index);
                        index
                    };
                    let built = supervisor
                        .build(&config, next_index, config.sample_egress())
                        .await;
                    let mut inner = supervisor.inner.lock().await;
                    inner.building_slots.remove(&next_index);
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
                    supervisor.persist(&inner.persisted);
                });
            }
        });
    }

    /// Current egress epoch: 48-bit salted hash of the
    /// rotation counter + sampled egress + pool slot.
    /// Changes on every accepted rotation and on a fresh
    /// initial generation; stable within one egress.
    /// Zen identity binds to it (fresh session per epoch)
    /// without the raw egress ever entering identity
    /// state or logs.
    pub async fn egress_epoch(&self) -> u64 {
        let inner = self.inner.lock().await;
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut mix = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        };
        mix(&inner.persisted.rotations.to_le_bytes());
        mix(inner.persisted.last_egress.as_bytes());
        mix(&inner.persisted.pool_index.to_le_bytes());
        hash & ((1u64 << 48) - 1)
    }
}

/// Config fields that shape a live generation; changing
/// any via CLI/settings invalidates active + spares.
pub(super) fn config_fingerprint(config: &WarpConfig) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        config.enabled,
        config.transport,
        config.endpoint,
        config.region,
        config.region_strict,
        config.pool_size,
        config.spare_count,
        config.force_registration,
        config.sample_egress(),
        config.countries.join(","),
    )
}

/// Drop live generations built under a different
/// config shape (CLI/settings change in another
/// process); next ensure rebuilds under current config.
pub(super) fn drop_stale_generations(inner: &mut Inner, config: &WarpConfig) {
    let fingerprint = config_fingerprint(config);
    if !inner.config_fingerprint.is_empty()
        && inner.config_fingerprint != fingerprint
        && (inner.active.is_some() || !inner.spares.is_empty())
    {
        tracing::info!("warp config changed on disk; dropping stale generations");
        inner.active = None;
        inner.spares.clear();
    }
    inner.config_fingerprint = fingerprint;
}

/// Burnt/recent identity key: v6 egress quota follows
/// the /64, so key by prefix; v4 by full address.
pub(super) fn egress_key(ip: &str) -> String {
    match ip.parse::<std::net::Ipv6Addr>() {
        Ok(addr) => {
            let seg = addr.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", seg[0], seg[1], seg[2], seg[3])
        }
        Err(_) => ip.to_string(),
    }
}

pub(super) fn is_recent(persisted: &Persisted, ip: &str) -> bool {
    let key = egress_key(ip);
    persisted
        .recent_egresses
        .iter()
        .any(|recent| egress_key(recent) == key)
}

/// Quota-burnt colo key: device SIN v6 egresses were
/// unique /64s yet all quota-429 — Zen keys warp egress
/// reputation broader than /64, at colo granularity.
pub(super) fn colo_key(colo: &str) -> String {
    format!("colo:{colo}")
}

pub(super) fn is_colo_burnt_for(persisted: &Persisted, colo: &str, lane: &str, now: i64) -> bool {
    !colo.is_empty() && burnt_key_live(persisted, &colo_key(colo), lane, now)
}

/// /32 prefix key (2a09:bac1 vs bac5): SIN quota
/// saturated both prefixes while /64s stayed unique.
pub(super) fn prefix_key(ip: &str) -> String {
    match ip.parse::<std::net::Ipv6Addr>() {
        Ok(a) => {
            let s = a.segments();
            format!("prefix:{:x}:{:x}::/32", s[0], s[1])
        }
        Err(_) => format!("prefix:{ip}"),
    }
}
pub(super) fn same_prefix(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && prefix_key(a) == prefix_key(b)
}
pub(super) fn is_prefix_burnt_for(persisted: &Persisted, ip: &str, lane: &str, now: i64) -> bool {
    !ip.is_empty() && burnt_key_live(persisted, &prefix_key(ip), lane, now)
}
/// Provider-scoped burnt key: `provider:zen:<key>`.
/// Empty lane keeps the legacy unscoped key.
pub(super) fn scoped_key(lane: &str, key: &str) -> String {
    let provider = quota_provider(lane);
    if provider.is_empty() {
        key.to_string()
    } else {
        format!("provider:{provider}:{key}")
    }
}

/// Effective expiry: zen/kilo entries never outlive
/// `burnt_at` + automatic 5h window. Legacy long-reset
/// entries (UTC-midnight era) are discarded/capped
/// instead of parking an egress for 17h+.
pub(super) fn effective_expiry(persisted: &Persisted, key: &str, expiry: i64) -> i64 {
    let owner = key
        .strip_prefix("provider:")
        .and_then(|rest| rest.split_once(':'))
        .map(|(owner, _)| owner);
    if matches!(owner, Some("zen" | "kilo"))
        && let Some(burnt_at) = persisted.burnt_at.get(key).copied().filter(|at| *at > 0)
    {
        return expiry.min(burnt_at + quota_window_seconds(owner.unwrap_or(""), 60));
    }
    expiry
}

/// Prune expired + long-reset burnt entries and their
/// timestamps. Bounded map, called on rotation paths.
pub(super) fn prune_burnt(persisted: &mut Persisted, now: i64) {
    let keys: Vec<String> = persisted
        .burnt
        .iter()
        .filter(|(key, expiry)| effective_expiry(persisted, key, **expiry) <= now)
        .map(|(key, _)| key.clone())
        .collect();
    for key in keys {
        persisted.burnt.remove(&key);
        persisted.burnt_at.remove(&key);
    }
    // Cap surviving zen/kilo expiries in place.
    let caps: Vec<(String, i64)> = persisted
        .burnt
        .iter()
        .map(|(key, expiry)| (key.clone(), effective_expiry(persisted, key, *expiry)))
        .collect();
    for (key, expiry) in caps {
        persisted.burnt.insert(key, expiry);
    }
}

/// Live expiry for one unscoped key in a provider
/// domain, O(1) direct lookups (legacy + scoped).
/// Empty lane = any provider (manual/proactive).
pub(super) fn burnt_key_expiry(
    persisted: &Persisted,
    key: &str,
    lane: &str,
    now: i64,
) -> Option<i64> {
    let provider = quota_provider(lane);
    if provider.is_empty() {
        return persisted
            .burnt
            .iter()
            .filter(|(stored, _)| {
                stored.as_str() == key
                    || stored
                        .strip_prefix("provider:")
                        .and_then(|rest| rest.split_once(':'))
                        .is_some_and(|(_, rest)| rest == key)
            })
            .map(|(stored, expiry)| effective_expiry(persisted, stored, *expiry))
            .filter(|expiry| *expiry > now)
            .max();
    }
    let scoped = format!("provider:{provider}:{key}");
    [key, scoped.as_str()]
        .into_iter()
        .filter_map(|stored| {
            persisted
                .burnt
                .get(stored)
                .map(|expiry| effective_expiry(persisted, stored, *expiry))
        })
        .filter(|expiry| *expiry > now)
        .max()
}

/// Live check for one unscoped key in a provider
/// domain. Legacy unscoped entries still count for
/// every provider until expiry; new burns only block
/// their own provider.
pub(super) fn burnt_key_live(persisted: &Persisted, key: &str, lane: &str, now: i64) -> bool {
    burnt_key_expiry(persisted, key, lane, now).is_some()
}

/// Shortest remaining cooldown (unix expiry) across
/// egress/prefix/colo for a candidate, if burnt.
pub(super) fn candidate_cooldown_expiry(
    persisted: &Persisted,
    ip: &str,
    colo: &str,
    lane: &str,
    now: i64,
) -> Option<i64> {
    [
        burnt_key_expiry(persisted, &egress_key(ip), lane, now),
        burnt_key_expiry(persisted, &prefix_key(ip), lane, now),
        burnt_key_expiry(persisted, &colo_key(colo), lane, now),
    ]
    .into_iter()
    .flatten()
    .max()
}

/// Judge score (lower better): cooldown countdown
/// dominates, then colo/prefix/recent/country identity
/// penalties. Zero-config, no operator tuning.
pub(super) const FLAG_COLO_BURNT: u8 = 1;
pub(super) const FLAG_PREFIX_BAD: u8 = 2;
pub(super) const FLAG_RECENT: u8 = 4;
pub(super) const FLAG_COUNTRY_BAD: u8 = 8;
pub(super) const FLAG_BURNT: u8 = 16;
pub(super) const FLAG_DUPLICATE: u8 = 32;

#[must_use]
pub(super) fn candidate_score(cooldown_seconds: i64, flags: u8) -> i64 {
    cooldown_seconds
        + i64::from(flags & FLAG_COLO_BURNT != 0) * 3_600
        + i64::from(flags & FLAG_PREFIX_BAD != 0) * 600
        + i64::from(flags & FLAG_RECENT != 0) * 60
        + i64::from(flags & FLAG_COUNTRY_BAD != 0) * 30
}

/// Recent egress whose provider cooldown has expired
/// is reusable immediately (automatic reuse after
/// cooldown), not parked by the recent list.
pub(super) fn is_recent_uncooled(persisted: &Persisted, ip: &str, lane: &str, now: i64) -> bool {
    if !is_recent(persisted, ip) {
        return false;
    }
    let provider = quota_provider(lane);
    let keys = [
        egress_key(ip),
        format!("provider:{provider}:{}", egress_key(ip)),
    ];
    let cooled = keys.iter().any(|key| {
        persisted
            .burnt_at
            .get(key)
            .is_some_and(|at| *at > 0 && *at + quota_window_seconds(&provider, 60) <= now)
    });
    !cooled
}

/// Burnt expiry: rolling provider window from the
/// burn instant (zen/kilo 5h per-IP, no UTC-midnight
/// cap), spread only inside the configured window
/// for custom lanes so a cohort does not expire in
/// one instant. Zen/kilo expiry is exact window end:
/// status reset = earliest live expiry.
pub(super) fn burnt_expiry_for(now: i64, minutes: i64, lane: &str, key: &str) -> i64 {
    let provider = quota_provider(lane);
    if matches!(provider.as_str(), "zen" | "kilo") {
        return now + quota_window_seconds(&provider, minutes);
    }
    burnt_expiry(now, minutes, key)
}

/// Legacy custom-lane expiry spread: deterministic
/// hash jitter 75-125% of burntMinutes.
pub(super) fn burnt_expiry(now: i64, minutes: i64, key: &str) -> i64 {
    let base = minutes.clamp(5, 1_440) * 60;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let spread = base / 2;
    let jitter = i64::try_from(h % u64::try_from(spread.max(1)).unwrap_or(1)).unwrap_or(0);
    (now + base - spread / 2 + jitter).max(now + 60)
}

pub(super) fn is_burnt_for(persisted: &Persisted, ip: &str, lane: &str, now: i64) -> bool {
    !ip.is_empty() && burnt_key_live(persisted, &egress_key(ip), lane, now)
}

#[cfg(test)]
mod egress_key_tests {
    use super::{burnt_expiry, burnt_expiry_for, egress_key, prefix_key, same_prefix, scoped_key};

    #[test]
    fn v6_keys_by_64_v4_by_address() {
        assert_eq!(
            egress_key("2a09:bac5:1234:5678:1:2:3:4"),
            egress_key("2a09:bac5:1234:5678:9:9:9:9")
        );
        assert_ne!(
            egress_key("2a09:bac5:1234:5678::1"),
            egress_key("2a09:bac5:1234:9999::1")
        );
        assert_eq!(egress_key("104.28.219.244"), "104.28.219.244");
    }
    #[test]
    fn prefix_and_spread_expiry() {
        assert!(same_prefix("2a09:bac1:1::1", "2a09:bac1:9::9"));
        assert!(!same_prefix("2a09:bac1::1", "2a09:bac5::1"));
        assert_ne!(prefix_key("2a09:bac1::1"), prefix_key("2a09:bac5::1"));
        let now = 1_798_480_000; // fixed
        let a = burnt_expiry(now, 60, "colo:SIN");
        assert!(a > now && a <= now + 4500);
        // spread: distinct keys rarely identical cohort
        let keys = ["a", "b", "c", "d", "e", "f"];
        let mut v: Vec<_> = keys.iter().map(|k| burnt_expiry(now, 60, k)).collect();
        v.sort_unstable();
        v.dedup();
        assert!(v.len() > 1);
        // Zen/Kilo: exact rolling 5h per-IP window,
        // never capped at UTC midnight (17.5h bug).
        let late = (now.div_euclid(86_400) + 1) * 86_400 - 120;
        assert_eq!(burnt_expiry_for(late, 60, "zen", "x"), late + 5 * 3_600);
        assert_eq!(burnt_expiry_for(late, 60, "kilo", "x"), late + 5 * 3_600);
        assert_eq!(scoped_key("opencode", "colo:SIN"), "provider:zen:colo:SIN");
        assert_eq!(scoped_key("kilocode", "colo:SIN"), "provider:kilo:colo:SIN");
    }
}
