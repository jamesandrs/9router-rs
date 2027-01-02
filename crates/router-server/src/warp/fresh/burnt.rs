//! Burnt-egress ledger helpers split from fresh.rs (>800 cap).

use super::{Inner, Persisted, WarpConfig, quota_provider, quota_reset_unix, quota_scope};

pub(in crate::warp) fn masked_egress_key(ip: &str) -> String {
    crate::warp::masked_ip(&egress_key(ip)).replace("ip#", "egress#")
}

pub(in crate::warp) fn masked_scoped_key(key: &str) -> String {
    crate::warp::masked_ip(key).replace("ip#", "egress#")
}

pub(in crate::warp) fn epoch_of(inner: &Inner) -> u64 {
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
pub(in crate::warp) fn config_fingerprint(config: &WarpConfig) -> String {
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
pub(in crate::warp) fn drop_stale_generations(inner: &mut Inner, config: &WarpConfig) {
    let fingerprint = config_fingerprint(config);
    if !inner.config_fingerprint.is_empty()
        && inner.config_fingerprint != fingerprint
        && (inner.active.is_some() || !inner.spares.is_empty())
    {
        tracing::info!("warp config changed on disk; dropping stale generations");
        inner.active = None;
        inner.lane_actives.clear();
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
pub(in crate::warp) fn egress_key(ip: &str) -> String {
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
pub(in crate::warp) fn scoped_key(lane: &str, key: &str) -> String {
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
pub(in crate::warp) fn effective_expiry(persisted: &Persisted, key: &str, expiry: i64) -> i64 {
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
pub(in crate::warp) fn prune_burnt(persisted: &mut Persisted, now: i64) {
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
pub(in crate::warp) fn cap_egress_served(persisted: &mut Persisted) {
    if persisted.egress_served.len() > 256 {
        let mut rows: Vec<(String, u64)> = persisted.egress_served.drain().collect();
        rows.sort_by_key(|(_, served)| std::cmp::Reverse(*served));
        persisted.egress_served = rows.into_iter().take(256).collect();
    }
}

/// Live expiry for one unscoped key in a provider
/// domain, O(1) direct lookups (legacy + scoped).
/// Empty lane = any provider (manual/proactive).
pub(in crate::warp) fn burnt_key_expiry(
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
pub(in crate::warp) fn burnt_key_live(
    persisted: &Persisted,
    key: &str,
    lane: &str,
    now: i64,
) -> bool {
    burnt_key_expiry(persisted, key, lane, now).is_some()
}

/// Remaining quota-unit cooldown expiry for a
/// candidate, if burnt for this provider.
pub(in crate::warp) fn candidate_cooldown_expiry(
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
pub(in crate::warp) const FLAG_BURNT: u8 = 16;
pub(in crate::warp) const FLAG_DUPLICATE: u8 = 32;

#[must_use]
pub(in crate::warp) fn candidate_score(cooldown_seconds: i64, _flags: u8) -> i64 {
    cooldown_seconds
}

/// Burnt expiry for one egress: the exact upstream
/// per-IP reset when the 429 carried one; else the
/// provider's own window — Zen to next UTC midnight
/// (UTC-day quota), Kilo one rolling hour (hourly
/// per-IP quota), custom lanes spread inside the
/// configured window. Never a shared day countdown
/// for Kilo.
pub(in crate::warp) fn burnt_expiry_for(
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
pub(in crate::warp) fn burnt_expiry(now: i64, minutes: i64, key: &str) -> i64 {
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

pub(in crate::warp) fn is_burnt_for(persisted: &Persisted, ip: &str, lane: &str, now: i64) -> bool {
    !ip.is_empty()
        && (burnt_key_live(persisted, &egress_key(ip), lane, now)
            || burnt_key_live(persisted, ip, lane, now))
}

/// Registration pacing jitter (0-1000ms): fixed 2s
/// pacing made parallel processes redial in lockstep.
pub(in crate::warp) fn pace_jitter_ms() -> u64 {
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
    use super::{
        burnt_expiry, burnt_expiry_for, egress_key, is_burnt_for, is_legacy_burnt_key, scoped_key,
    };
    use crate::warp::supervisor::Persisted;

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
        let midnight = crate::warp::regions::quota_reset_unix(burnt_at);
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
