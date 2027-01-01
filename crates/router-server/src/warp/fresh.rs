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
use super::supervisor::{Generation, Inner, Persisted, Supervisor, now_unix, record_egress};

fn near_deadline(deadline: tokio::time::Instant) -> bool {
    deadline.saturating_duration_since(tokio::time::Instant::now())
        < std::time::Duration::from_secs(12)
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
                .active
                .as_ref()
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
                let pace = super::supervisor::deadline_capped(
                    Some(deadline),
                    std::time::Duration::from_millis(1_500 + pace_jitter_ms()),
                );
                tokio::time::sleep(pace).await;
            }
            let slot = self.fresh_slot_marked().await?;
            let built = self
                .build_capped(
                    config,
                    slot,
                    config.sample_egress(),
                    region_cap,
                    Some(deadline),
                )
                .await;
            self.inner.lock().await.building_slots.remove(&slot);
            let candidate = match built {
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
                    if !rate_limited
                        && !tls_scoped
                        && attempt + 1 < attempts
                        && !near_deadline(deadline)
                    {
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
            if bad && exact_duplicate {
                tracing::warn!(egress = %super::masked_ip(&ip), slot,
                    "fresh registrations keep sampling exact duplicate egress; pooled rotation fallback");
                return self.rotate_pooled(config, reason, lane, deadline).await;
            }
            if bad {
                // Bounded retries spent on burnt /64s:
                // accept this fresh egress best-effort
                // (host suffix is new; exact-IP quota
                // may still pass) instead of detouring
                // to pooled slots whose /64s are burnt
                // too — availability never worse than
                // exact-IP admission, ordering smarter.
                tracing::warn!(egress = %super::masked_ip(&ip), slot,
                    "fresh egress quota /64 burnt; accepting best-effort after bounded retries");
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
    async fn fresh_slot_marked(&self) -> anyhow::Result<usize> {
        let (slot, recycle) = {
            let mut inner = self.inner.lock().await;
            let slot = self.fresh_slot(&inner);
            inner.building_slots.insert(slot);
            let recycle = self.pool_path(slot).exists();
            if recycle {
                super::bench::reset_slot(&mut inner.persisted, slot);
            }
            (slot, recycle)
        };
        if recycle {
            let path = self.pool_path(slot);
            if let Err(error) = std::fs::remove_file(&path)
                .with_context(|| format!("warp recycle pool slot {slot}"))
            {
                self.inner.lock().await.building_slots.remove(&slot);
                return Err(error);
            }
        }
        Ok(slot)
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
            let now = now_unix();
            let key = scoped_key(lane, &egress_key(&ip));
            let expiry = burnt_expiry_for(now, config.burnt_minutes, lane, &key, reset_unix);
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
        inner.active = Some(candidate);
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
        {
            let Inner {
                active, persisted, ..
            } = &mut *inner;
            if let Some(active) = active {
                record_egress(persisted, active);
            }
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
        inner
            .active
            .as_ref()
            .map(|active| (active.port, epoch_of(&inner)))
    }

    /// Dispatch-time egress attribution for Request
    /// Logs (pi-bansos `warpDispatchIp`, masked):
    /// hashed quota-unit key + epoch + burnt reset
    /// for `lane`, captured before dialing. Raw IP
    /// never leaves the supervisor.
    pub(crate) async fn egress_attribution(&self, lane: &str) -> crate::EgressAttribution {
        let inner = self.inner.lock().await;
        let Some(active) = inner.active.as_ref() else {
            return crate::EgressAttribution::default();
        };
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
            epoch: i64::try_from(epoch_of(&inner)).ok(),
            reset_at,
        }
    }
}

pub(super) fn masked_egress_key(ip: &str) -> String {
    super::masked_ip(&egress_key(ip)).replace("ip#", "egress#")
}

pub(super) fn masked_scoped_key(key: &str) -> String {
    super::masked_ip(key).replace("ip#", "egress#")
}

pub(super) fn epoch_of(inner: &Inner) -> u64 {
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

/// Config fields that shape a live generation; changing
/// any via CLI/settings invalidates active + spares.
pub(super) fn config_fingerprint(config: &WarpConfig) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}",
        config.enabled,
        config.transport,
        config.endpoint,
        config.pool_size,
        config.spare_count,
        config.force_registration,
        config.sample_egress(),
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

/// Burnt identity key: `IPv6` quota unit is the /64
/// (pi-bansos `IPv6`-pin lesson; device probe 107/6:
/// fresh registrations repeated hop1/hop6 and
/// hop3/hop9 /64s with new host suffixes and 429ed
/// again — exact-IP keys wasted those hops). `IPv4`
/// stays exact. Never /32, colo, or country: those
/// burn the whole shared SIN pool. The `quota64:`
/// tag keeps new keys distinct from legacy bare
/// `/64` keys, which still prune on sight.
pub(super) fn egress_key(ip: &str) -> String {
    match ip.parse::<std::net::Ipv6Addr>() {
        Ok(addr) => {
            let masked = u128::from(addr) & (!0u128 << 64);
            format!("quota64:{}", std::net::Ipv6Addr::from(masked))
        }
        Err(_) => ip.to_string(),
    }
}

/// Legacy over-broad burnt key (prefix/colo/country/
/// /64//32, optionally provider-scoped): pruned on
/// sight so a device ledger written by the old logic
/// stops blocking rotation after upgrade.
fn is_legacy_burnt_key(key: &str) -> bool {
    let bare = key
        .strip_prefix("provider:")
        .and_then(|rest| rest.split_once(':'))
        .map_or(key, |(_, rest)| rest);
    bare.starts_with("prefix:")
        || bare.starts_with("colo:")
        || bare.starts_with("country:")
        || bare.ends_with("/64")
        || bare.ends_with("/32")
}

/// Provider-scoped burnt key: `provider:zen:<key>`,
/// or `provider:zen:model:<model>:<key>` when the lane
/// carries a model scope — quota is per /64 + model,
/// so a model-scoped burn never blocks other models
/// on the same egress. Empty lane keeps the legacy
/// unscoped key.
pub(super) fn scoped_key(lane: &str, key: &str) -> String {
    let provider = quota_provider(lane);
    if provider.is_empty() {
        key.to_string()
    } else if let Some(scope) = quota_scope(lane) {
        format!("provider:{provider}:model:{scope}:{key}")
    } else {
        format!("provider:{provider}:{key}")
    }
}

/// Effective expiry: the stored per-entry reset is
/// exact and never re-derived from a shared day
/// countdown. One legacy migration: Kilo entries
/// written by the old UTC-day logic (expiry exactly
/// the UTC midnight after the burn, beyond Kilo's
/// hourly per-IP window) heal to burn + 1h — Kilo
/// anonymous quota is per IP per rolling hour, so a
/// 15h Kilo countdown was never real. Entries marked
/// `burnt_exact` (upstream Retry-After / reset field)
/// are never rewritten, whatever their length.
pub(super) fn effective_expiry(persisted: &Persisted, key: &str, expiry: i64) -> i64 {
    if persisted.burnt_exact.contains(key) {
        return expiry;
    }
    let owner = key
        .strip_prefix("provider:")
        .and_then(|rest| rest.split_once(':'))
        .map(|(owner, _)| owner);
    if owner == Some("kilo")
        && let Some(burnt_at) = persisted.burnt_at.get(key).copied().filter(|at| *at > 0)
        && expiry == quota_reset_unix(burnt_at)
        && expiry > burnt_at + 3_600
    {
        return burnt_at + 3_600;
    }
    expiry
}

/// Prune expired + long-reset burnt entries and their
/// timestamps. Bounded map, called on rotation paths.
pub(super) fn prune_burnt(persisted: &mut Persisted, now: i64) {
    let keys: Vec<String> = persisted
        .burnt
        .iter()
        .filter(|(key, expiry)| {
            is_legacy_burnt_key(key) || effective_expiry(persisted, key, **expiry) <= now
        })
        .map(|(key, _)| key.clone())
        .collect();
    for key in keys {
        persisted.burnt.remove(&key);
        persisted.burnt_at.remove(&key);
        persisted.burnt_exact.remove(&key);
        persisted.burnt_reason.remove(&key);
        persisted.egress_served.remove(&key);
    }
    cap_egress_served(persisted);
    // Heal surviving zen/kilo expiries in place.
    let caps: Vec<(String, i64)> = persisted
        .burnt
        .iter()
        .map(|(key, expiry)| (key.clone(), effective_expiry(persisted, key, *expiry)))
        .collect();
    for (key, expiry) in caps {
        persisted.burnt.insert(key, expiry);
    }
}

/// Bounded served map (256 hardest-worked units).
pub(super) fn cap_egress_served(persisted: &mut Persisted) {
    if persisted.egress_served.len() > 256 {
        let mut rows: Vec<(String, u64)> = persisted.egress_served.drain().collect();
        rows.sort_by_key(|(_, served)| std::cmp::Reverse(*served));
        persisted.egress_served = rows.into_iter().take(256).collect();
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
    if let Some(scope) = quota_scope(lane) {
        // Model-scoped check: this model's burn, plus
        // legacy broad entries (unscoped / provider-wide)
        // written before model scoping. Another model's
        // burn on the same egress does not count.
        let broad = format!("provider:{provider}:{key}");
        let scoped = format!("provider:{provider}:model:{scope}:{key}");
        return [key, broad.as_str(), scoped.as_str()]
            .into_iter()
            .filter_map(|stored| {
                persisted
                    .burnt
                    .get(stored)
                    .map(|expiry| effective_expiry(persisted, stored, *expiry))
            })
            .filter(|expiry| *expiry > now)
            .max();
    }
    // Provider-wide check (manual/proactive): any burn
    // in this provider domain for the egress counts,
    // model-scoped or broad.
    let suffix = format!(":{key}");
    persisted
        .burnt
        .iter()
        .filter(|(stored, _)| {
            stored.as_str() == key
                || (stored.starts_with(&format!("provider:{provider}:"))
                    && stored.ends_with(&suffix))
        })
        .map(|(stored, expiry)| effective_expiry(persisted, stored, *expiry))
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

/// Remaining quota-unit cooldown expiry for a
/// candidate, if burnt for this provider.
pub(super) fn candidate_cooldown_expiry(
    persisted: &Persisted,
    ip: &str,
    lane: &str,
    now: i64,
) -> Option<i64> {
    // New quota-/64 key, plus legacy exact-IP entries
    // written before the quota-unit change.
    [egress_key(ip), ip.to_string()]
        .iter()
        .filter_map(|key| burnt_key_expiry(persisted, key, lane, now))
        .max()
}

/// Candidate admission flags: quota-unit burnt /
/// same-unit duplicate only. Colo//32/recent/
/// country are never rejection or score axes.
pub(super) const FLAG_BURNT: u8 = 16;
pub(super) const FLAG_DUPLICATE: u8 = 32;

#[must_use]
pub(super) fn candidate_score(cooldown_seconds: i64, _flags: u8) -> i64 {
    cooldown_seconds
}

/// Burnt expiry for one egress: the exact upstream
/// per-IP reset when the 429 carried one; else the
/// provider's own window — Zen to next UTC midnight
/// (UTC-day quota), Kilo one rolling hour (hourly
/// per-IP quota), custom lanes spread inside the
/// configured window. Never a shared day countdown
/// for Kilo.
pub(super) fn burnt_expiry_for(
    now: i64,
    minutes: i64,
    lane: &str,
    key: &str,
    reset_unix: Option<i64>,
) -> i64 {
    if let Some(reset) = reset_unix.filter(|reset| *reset > now) {
        return reset;
    }
    match quota_provider(lane).as_str() {
        "zen" => quota_reset_unix(now),
        "kilo" => now + 3_600,
        _ => burnt_expiry(now, minutes, key),
    }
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
    !ip.is_empty()
        && (burnt_key_live(persisted, &egress_key(ip), lane, now)
            || burnt_key_live(persisted, ip, lane, now))
}

/// Registration pacing jitter (0-1000ms): fixed 2s
/// pacing made parallel processes redial in lockstep.
fn pace_jitter_ms() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::from(d.subsec_nanos()));
    (seq.wrapping_mul(0x9e37_79b9) ^ nanos) % 1_001
}

#[cfg(test)]
mod egress_key_tests {
    use super::super::supervisor::Persisted;
    use super::{
        burnt_expiry, burnt_expiry_for, egress_key, is_burnt_for, is_legacy_burnt_key, scoped_key,
    };

    #[test]
    fn quota64_key_v6_exact_v4() {
        // Same /64, different host: same quota key
        // (device hop1/hop6 repeat); different /64
        // in the same /32: different keys, never
        // pool-wide.
        assert_eq!(
            egress_key("2a09:bac1:34a0:628::19b:14a"),
            egress_key("2a09:bac1:34a0:628::3c2:14")
        );
        assert_ne!(
            egress_key("2a09:bac1:34a0:628::1"),
            egress_key("2a09:bac1:3480:628::1")
        );
        assert_eq!(
            egress_key("2a09:bac5:1234:5678::1"),
            "quota64:2a09:bac5:1234:5678::"
        );
        assert_eq!(egress_key("104.28.219.244"), "104.28.219.244");
        // Legacy over-broad keys prune on sight.
        assert!(is_legacy_burnt_key("provider:zen:colo:SIN"));
        assert!(is_legacy_burnt_key("provider:zen:prefix:2a09:bac5::/32"));
        assert!(is_legacy_burnt_key("provider:kilo:country:ID"));
        assert!(is_legacy_burnt_key("2a09:bac5:1:2::/64"));
        assert!(!is_legacy_burnt_key("provider:zen:2a09:bac5:1:2::3"));
        assert!(!is_legacy_burnt_key("provider:zen:quota64:2a09:bac5:1:2::"));
        assert!(!is_legacy_burnt_key("104.28.219.244"));
    }
    #[test]
    fn expiry_windows() {
        let now = 1_798_480_000; // fixed
        let a = burnt_expiry(now, 60, "egress-a");
        assert!(a > now && a <= now + 4500);
        let keys = ["a", "b", "c", "d", "e", "f"];
        let mut v: Vec<_> = keys.iter().map(|k| burnt_expiry(now, 60, k)).collect();
        v.sort_unstable();
        v.dedup();
        assert!(v.len() > 1);
        // Zen nominal: next UTC midnight, even 2min before.
        // Kilo nominal: one rolling hour, never the day.
        let late = (now.div_euclid(86_400) + 1) * 86_400 - 120;
        assert_eq!(burnt_expiry_for(late, 60, "zen", "x", None), late + 120);
        assert_eq!(burnt_expiry_for(late, 60, "kilo", "x", None), late + 3_600);
        // Exact upstream per-IP reset wins for both.
        assert_eq!(
            burnt_expiry_for(now, 60, "zen", "x", Some(now + 18_912)),
            now + 18_912
        );
        assert_eq!(
            burnt_expiry_for(now, 60, "kilo", "x", Some(now + 1_234)),
            now + 1_234
        );
        assert_eq!(scoped_key("opencode", "1.2.3.4"), "provider:zen:1.2.3.4");
        assert_eq!(scoped_key("kilocode", "1.2.3.4"), "provider:kilo:1.2.3.4");
    }

    #[test]
    fn legacy_kilo_day_countdown_heals_to_hourly() {
        use super::effective_expiry;
        // Old logic stored Kilo burns to UTC midnight
        // (15h42m countdown in the device screenshot);
        // Kilo per-IP quota is hourly, so heal to
        // burn + 1h. Exact upstream resets never heal.
        let burnt_at = 1_798_480_000;
        let midnight = super::super::regions::quota_reset_unix(burnt_at);
        assert!(midnight > burnt_at + 3_600);
        let mut persisted = Persisted::default();
        let key = scoped_key("kilo:model-a", "quota64:2a09:bac5:1:2::");
        persisted.burnt.insert(key.clone(), midnight);
        persisted.burnt_at.insert(key.clone(), burnt_at);
        assert_eq!(
            effective_expiry(&persisted, &key, midnight),
            burnt_at + 3_600
        );
        persisted.burnt_exact.insert(key.clone());
        assert_eq!(effective_expiry(&persisted, &key, midnight), midnight);
        // Zen day entries stay (UTC-day quota is real).
        let zen_key = scoped_key("zen:model-a", "quota64:2a09:bac5:1:2::");
        persisted.burnt_at.insert(zen_key.clone(), burnt_at);
        assert_eq!(effective_expiry(&persisted, &zen_key, midnight), midnight);
    }

    #[test]
    fn burnt_scope_is_per_model() {
        // One model's burn blocks that model (and a
        // provider-wide check), never another model on
        // the same egress; legacy broad entries still
        // block every model until expiry.
        let now = 1_798_480_000;
        let ip = "2a09:bac5:1234:5678::1";
        let mut persisted = Persisted::default();
        persisted
            .burnt
            .insert(scoped_key("zen:model-a", &egress_key(ip)), now + 3600);
        assert!(is_burnt_for(&persisted, ip, "zen:model-a", now));
        assert!(!is_burnt_for(&persisted, ip, "zen:model-b", now));
        assert!(!is_burnt_for(&persisted, ip, "kilo:model-a", now));
        assert!(is_burnt_for(&persisted, ip, "zen", now));
        persisted
            .burnt
            .insert(scoped_key("zen", &egress_key(ip)), now + 3600);
        assert!(is_burnt_for(&persisted, ip, "zen:model-b", now));
    }
}
