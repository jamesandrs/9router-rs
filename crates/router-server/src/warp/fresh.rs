//! Force-fresh-registration rotation (/64 reset) and
//! the egress epoch Zen identity binds to. Split from
//! `supervisor.rs` (file-size bound); same `Supervisor`
//! impl, no behavior of its own.

use std::sync::Arc;

use anyhow::{Context, bail};
use router_core::config_store::WarpConfig;

use super::register;
use super::supervisor::{Inner, Persisted, Supervisor, now_unix};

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
            return self.rotate_pooled(inner, config, reason).await;
        }
        let current_ip = inner
            .active
            .as_ref()
            .map_or_else(String::new, |active| active.trace.ip.clone());
        let now = now_unix();
        inner.persisted.burnt.retain(|_, expiry| *expiry > now);
        let region_cap = if config.region_strict { 2 } else { 1 };
        let attempts = usize::try_from(config.sample_attempts)
            .unwrap_or(8)
            .clamp(2, 4);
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
            }
            let candidate = match self
                .build_capped(config, slot, config.sample_egress(), region_cap)
                .await
            {
                Ok(candidate) => candidate,
                Err(error) => {
                    // Registration 429 (or sample failure)
                    // on the fresh slot: pooled rotation
                    // keeps egress moving; fail-closed only
                    // if the pool cannot rotate either.
                    tracing::warn!(%error, slot,
                        "warp fresh registration failed; pooled rotation fallback");
                    return self.rotate_pooled(inner, config, reason).await;
                }
            };
            let ip = candidate.trace.ip.clone();
            let bad = config.sample_egress()
                && (is_colo_burnt(&inner.persisted, &candidate.trace.colo, now_unix())
                    || is_prefix_burnt(&inner.persisted, &ip, now_unix())
                    || same_prefix(&ip, &current_ip)
                    || ip == current_ip
                    || is_recent(&inner.persisted, &ip)
                    || (config.burnt_ledger() && is_burnt(&inner.persisted, &ip, now_unix())));
            if bad && attempt + 1 < attempts {
                tracing::warn!(egress = %ip, slot, attempt,
                    "fresh registration sampled duplicate/burnt/recent egress; registering again");
                continue;
            }
            if bad {
                tracing::warn!(egress = %ip, slot,
                    "fresh registrations keep sampling duplicate/burnt/recent; pooled rotation fallback");
                return self.rotate_pooled(inner, config, reason).await;
            }
            tracing::info!(egress = %ip, slot, "warp rotation: fresh registration (/64 reset)");
            self.accept(inner, config, candidate, reason);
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
        "{}|{}|{}|{}|{}|{}|{}|{}|{}",
        config.enabled,
        config.transport,
        config.endpoint,
        config.region,
        config.region_strict,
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

pub(super) fn is_colo_burnt(persisted: &Persisted, colo: &str, now: i64) -> bool {
    !colo.is_empty()
        && persisted
            .burnt
            .get(&colo_key(colo))
            .is_some_and(|e| *e > now)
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
pub(super) fn is_prefix_burnt(persisted: &Persisted, ip: &str, now: i64) -> bool {
    !ip.is_empty()
        && persisted
            .burnt
            .get(&prefix_key(ip))
            .is_some_and(|e| *e > now)
}
/// Burnt expiry spread: deterministic hash jitter
/// 75-125% of burntMinutes so a burnt cohort does not
/// all expire (and re-burn) in one instant; capped at
/// next UTC midnight (quota day reset, /64+model).
pub(super) fn burnt_expiry(now: i64, minutes: i64, key: &str) -> i64 {
    let base = minutes.clamp(5, 1_440) * 60;
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let spread = base / 2;
    let jitter = i64::try_from(h % u64::try_from(spread.max(1)).unwrap_or(1)).unwrap_or(0);
    let expiry = now + base - spread / 2 + jitter;
    let utc_midnight = (now.div_euclid(86_400) + 1) * 86_400;
    expiry.min(utc_midnight).max(now + 60)
}

pub(super) fn is_burnt(persisted: &Persisted, ip: &str, now: i64) -> bool {
    !ip.is_empty()
        && persisted
            .burnt
            .get(&egress_key(ip))
            .is_some_and(|expiry| *expiry > now)
}

#[cfg(test)]
mod egress_key_tests {
    use super::{burnt_expiry, egress_key, prefix_key, same_prefix};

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
        // capped at UTC midnight
        let late = (now.div_euclid(86_400) + 1) * 86_400 - 120;
        assert!(burnt_expiry(late, 1440, "x") <= late + 120);
    }
}
