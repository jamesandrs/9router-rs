//! Warp supervisor (W2): active + pre-warmed spare MASQUE
//! sessions behind loopback `SOCKS5h` fronts, fail-closed
//! routing for allowlisted provider lanes, reactive 429
//! rotation (max hops) + proactive 20/20 rotation, burnt
//! ledger, registration cooldown, rich status (egress
//! IP/country/colo/transport/latency/counters, no secrets).
//!
//! Lean shape (better than the references): rotation is a
//! pointer swap to a sampled spare — no registration API
//! call on the hot path; pooled registrations only rotate
//! the H2 CONNECT-IP identity. Provider clients keep their
//! own TLS (Bun JA4 on Zen) below the SOCKS front.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::bail;
use router_core::config_store::WarpConfig;
use serde::{Deserialize, Serialize};

use super::Trace;
pub(super) use super::fresh::{
    burnt_expiry, colo_key, egress_key, is_burnt, is_colo_burnt, is_prefix_burnt, is_recent,
    prefix_key, same_prefix,
};
use super::register;
use super::socks::DnsCache;
pub use super::status::status_line;
use super::status::status_value;

pub(super) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// One live egress generation: SOCKS front + sampled identity.
pub(super) struct Generation {
    pub(super) port: u16,
    pub(super) transport: &'static str,
    pub(super) endpoint: SocketAddr,
    pub(super) handshake_ms: u128,
    pub(super) trace: Trace,
    pub(super) pool_index: usize,
    pub(super) since_unix: i64,
    pub(super) turns: u64,
    pub(super) task: tokio::task::JoinHandle<()>,
}

impl Drop for Generation {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Persisted {
    pub(super) pool_index: usize,
    pub(super) rotations: u64,
    pub(super) burnt: HashMap<String, i64>,
    pub(super) recent_egresses: Vec<String>,
    pub(super) last_egress: String,
    pub(super) last_country: String,
    pub(super) last_colo: String,
    pub(super) last_transport: String,
    pub(super) last_endpoint: String,
    pub(super) last_handshake_ms: u128,
    pub(super) last_rotation_unix: i64,
    pub(super) requests: u64,
    pub(super) reactive_rotations: u64,
    pub(super) proactive_rotations: u64,
}

pub(super) struct Inner {
    pub(super) active: Option<Generation>,
    pub(super) spares: VecDeque<Generation>,
    pub(super) persisted: Persisted,
    pub(super) last_used_unix: i64,
    pub(super) building_slots: std::collections::HashSet<usize>,
    /// Fingerprint of the config the live generations
    /// were built under; a CLI enable/set in another
    /// process changes stored config, so the server
    /// supervisor drops stale generations and rebuilds
    /// instead of reporting/serving the old shape.
    pub(super) config_fingerprint: String,
    /// Last ensure/build failure (status honesty).
    pub(super) last_error: String,
}

/// Shared supervisor; one per process (`AppState`) plus
/// short-lived CLI instances for setup/status/rotate.
pub struct Supervisor {
    pub(super) data_dir: PathBuf,
    pub(super) cache: DnsCache,
    pub(super) inner: tokio::sync::Mutex<Inner>,
    pub(super) semaphore: Arc<tokio::sync::Semaphore>,
}

impl Supervisor {
    #[must_use]
    pub fn new(data_dir: &Path) -> Arc<Self> {
        let mut cache = HashMap::new();
        cache.insert("1.1.1.1".to_string(), IpAddr::from([1, 1, 1, 1]));
        Arc::new(Self {
            data_dir: data_dir.to_path_buf(),
            cache: Arc::new(Mutex::new(cache)),
            inner: tokio::sync::Mutex::new(Inner {
                active: None,
                spares: VecDeque::new(),
                persisted: load_persisted(data_dir),
                last_used_unix: 0,
                building_slots: std::collections::HashSet::new(),
                config_fingerprint: String::new(),
                last_error: String::new(),
            }),
            semaphore: Arc::new(tokio::sync::Semaphore::new(1024)),
        })
    }

    fn warp_dir(&self) -> PathBuf {
        self.data_dir.join("warp")
    }

    pub(super) fn pool_path(&self, index: usize) -> PathBuf {
        self.warp_dir().join(format!("pool-{index}.json"))
    }

    pub(super) fn cooldown_path(&self) -> PathBuf {
        self.warp_dir().join("cooldown.json")
    }

    fn persist(&self, persisted: &Persisted) {
        if let Ok(body) = serde_json::to_vec_pretty(persisted) {
            let _ = register::write_private(&self.warp_dir().join("state.json"), &body);
        }
    }

    /// Existing pool slots below `pool` (registered
    /// credentials on disk; usable without any API call).
    pub(super) fn existing_slots(&self, pool: usize) -> Vec<usize> {
        (0..pool)
            .filter(|index| self.pool_path(*index).exists())
            .collect()
    }

    /// Register/enroll pooled devices up to `pool_size`
    /// (setup). Fresh registrations are paced (the
    /// registration API 429s on bursts: device pool 6/8
    /// then all-or-nothing failed enable). A partial pool
    /// at/above the minimum viable size is usable: setup
    /// succeeds with what registered, the rest fills in
    /// on later setup/rotation after cooldown. Returns
    /// how many pool slots exist.
    ///
    /// # Errors
    /// Fewer than the minimum viable pool registered.
    pub async fn setup(&self, config: &WarpConfig) -> anyhow::Result<usize> {
        std::fs::create_dir_all(self.warp_dir())?;
        let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
        let min_viable = pool.min(3);
        let mut fresh = 0usize;
        let mut last_error = None;
        for index in 0..pool {
            if self.pool_path(index).exists() {
                continue;
            }
            if fresh > 0 {
                // Pace fresh registrations ~2s apart.
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
            match register::load_or_register_cooldown(
                &self.pool_path(index),
                Some(&self.cooldown_path()),
                config.registration_cooldown_minutes,
            )
            .await
            {
                Ok((_, newly)) => {
                    if newly {
                        fresh += 1;
                    }
                }
                Err(error) => {
                    tracing::warn!(index, %error,
                        "warp pool registration stopped; partial pool");
                    last_error =
                        Some(error.context(format!("warp pool registration {index} failed")));
                    break;
                }
            }
        }
        let ready = self.existing_slots(pool).len();
        if ready >= min_viable {
            if ready < pool {
                tracing::warn!(
                    ready,
                    pool,
                    "warp partial pool usable; remaining slots register later"
                );
            }
            return Ok(ready);
        }
        Err(last_error.unwrap_or_else(|| {
            anyhow::anyhow!("warp pool {ready}/{pool} below minimum viable {min_viable}")
        }))
    }

    /// Ensure an active generation; returns its SOCKS port.
    /// Fail-closed: any build/sample failure is an error,
    /// never a direct-egress fallback. Proactive rotation
    /// is checked here (turns/age/burnt, min interval).
    ///
    /// # Errors
    /// Build/sample failure; fail-closed, no direct fallback.
    pub async fn ensure_active(self: &Arc<Self>, config: &WarpConfig) -> anyhow::Result<u16> {
        self.ensure_active_counted(config, true).await
    }

    async fn ensure_active_counted(
        self: &Arc<Self>,
        config: &WarpConfig,
        count_request: bool,
    ) -> anyhow::Result<u16> {
        self.reload_persisted_if_idle().await;
        // Single-flight build OUTSIDE the lock: concurrent
        // first requests wait for the one builder instead of
        // racing duplicate sessions on one registration.
        for _ in 0..600 {
            let build_index = {
                let mut inner = self.inner.lock().await;
                inner.last_used_unix = now_unix();
                super::fresh::drop_stale_generations(&mut inner, config);
                if config.idle_minutes > 0
                    && let Some(active) = &inner.active
                    && now_unix() - active.since_unix > config.idle_minutes * 60
                    && inner.persisted.requests > 0
                    && now_unix() - inner.last_used_unix > config.idle_minutes * 60
                {
                    inner.active = None;
                    inner.spares.clear();
                }
                if inner.active.is_some() {
                    if config.proactive() && Self::proactive_due(&inner, config) {
                        match self.rotate_locked(&mut inner, config, "proactive").await {
                            Ok(()) => {}
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    "warp proactive rotation failed; keeping egress"
                                );
                            }
                        }
                    }
                    if count_request {
                        inner.persisted.requests += 1;
                    }
                    let active = inner
                        .active
                        .as_mut()
                        .ok_or_else(|| anyhow::anyhow!("warp active missing (fail-closed)"))?;
                    if count_request {
                        active.turns += 1;
                    }
                    return Ok(active.port);
                }
                if inner.building_slots.contains(&usize::MAX) {
                    None
                } else {
                    inner.building_slots.insert(usize::MAX);
                    let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
                    Some(inner.persisted.pool_index % pool)
                }
            };
            let Some(build_index) = build_index else {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            };
            let built = self.build_initial(config, build_index).await;
            let mut inner = self.inner.lock().await;
            inner.building_slots.remove(&usize::MAX);
            let generation = match built {
                Ok(generation) => generation,
                Err(error) => {
                    inner.last_error = format!("{error:#}");
                    return Err(error);
                }
            };
            inner.last_error.clear();
            if inner.active.is_none() {
                record_egress(&mut inner.persisted, &generation);
                self.persist(&inner.persisted);
                inner.active = Some(generation);
                self.prewarm(config);
            }
            if count_request {
                inner.persisted.requests += 1;
            }
            let active = inner
                .active
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("warp active missing (fail-closed)"))?;
            if count_request {
                active.turns += 1;
            }
            return Ok(active.port);
        }
        bail!("warp generation build timed out (fail-closed)")
    }

    /// Initial generation: prefer registered slots
    /// (no API call, cooldown-proof); a failed or
    /// burnt/recent build resamples the next slot.
    async fn build_initial(
        self: &Arc<Self>,
        config: &WarpConfig,
        build_index: usize,
    ) -> anyhow::Result<Generation> {
        // Partial pool usable: prefer registered slots
        // (no API call, cooldown-proof); only register
        // on demand when no slot exists yet. A failed
        // or burnt/recent initial build resamples the
        // next existing slot before failing closed.
        let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
        let slots = self.ordered_slots(pool, build_index);
        let mut built = Err(anyhow::anyhow!("warp no pool slot built"));
        for slot in slots {
            built = self.build(config, slot, config.sample_egress()).await;
            let Ok(generation) = &built else { continue };
            let rejected = config.sample_egress()
                && ((config.burnt_ledger()
                    && is_burnt(
                        &self.inner.lock().await.persisted,
                        &generation.trace.ip,
                        now_unix(),
                    ))
                    || is_recent(&self.inner.lock().await.persisted, &generation.trace.ip));
            if !rejected {
                break;
            }
            tracing::info!(egress = %generation.trace.ip,
                "warp initial probe rejected burnt/recent; resampling");
        }
        built
    }

    /// Cross-process reload: a CLI enable/set wrote
    /// config + pool + state.json after this server
    /// booted. When no generation is live, re-read
    /// persisted state so counters/last-egress/pool
    /// index match disk instead of boot-time zeros.
    async fn reload_persisted_if_idle(&self) {
        let mut inner = self.inner.lock().await;
        if inner.active.is_none() {
            inner.persisted = load_persisted(&self.data_dir);
        }
    }

    fn proactive_due(inner: &Inner, config: &WarpConfig) -> bool {
        let Some(active) = &inner.active else {
            return false;
        };
        let now = now_unix();
        if config.burnt_ledger() && is_burnt(&inner.persisted, &active.trace.ip, now) {
            return true;
        }
        let threshold = active.turns >= u64::try_from(config.proactive_turns).unwrap_or(20)
            || now - active.since_unix >= config.proactive_minutes * 60;
        threshold && now - inner.persisted.last_rotation_unix >= config.min_rotate_seconds
    }

    /// Rotate now (reactive/manual): burn current egress
    /// when `burn`, swap to a sampled fresh spare, prewarm
    /// the next. Fail-closed when no fresh egress samples.
    ///
    /// # Errors
    /// No fresh egress could be sampled/built.
    pub async fn rotate(
        self: &Arc<Self>,
        config: &WarpConfig,
        burn: bool,
        reason: &str,
    ) -> anyhow::Result<u16> {
        let mut inner = self.inner.lock().await;
        if burn && config.burnt_ledger() {
            let ip = inner
                .active
                .as_ref()
                .map_or_else(String::new, |active| active.trace.ip.clone());
            if !ip.is_empty() {
                // Burn /64 + /32 prefix + colo, each
                // with spread expiry (UTC-capped).
                let now = now_unix();
                for key in [egress_key(&ip), prefix_key(&ip)] {
                    let expiry = burnt_expiry(now, config.burnt_minutes, &key);
                    inner.persisted.burnt.insert(key, expiry);
                }
                let colo = inner
                    .active
                    .as_ref()
                    .map_or_else(String::new, |a| a.trace.colo.clone());
                if !colo.is_empty() {
                    let key = colo_key(&colo);
                    let expiry = burnt_expiry(now, config.burnt_minutes, &key);
                    inner.persisted.burnt.insert(key, expiry);
                }
            }
        }
        self.rotate_locked(&mut inner, config, reason).await?;
        self.persist(&inner.persisted);
        inner
            .active
            .as_ref()
            .map(|active| active.port)
            .ok_or_else(|| anyhow::anyhow!("warp active missing after rotate"))
    }

    /// One rotation candidate: pre-warmed spare first,
    /// then distinct pool slots, then one replenished
    /// registration beyond the pool (cap 16, cooldown
    /// honored). `Ok(None)` = pool full, stop sampling.
    async fn build_candidate(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        pool: usize,
        attempt: usize,
        attempts: usize,
        replenished: &mut bool,
    ) -> anyhow::Result<Option<Generation>> {
        let region_cap = if config.region_strict { 2 } else { 1 };
        if attempt == 1
            && let Some(spare) = inner.spares.pop_front()
        {
            return Ok(Some(spare));
        }
        let index = if attempt > attempts {
            *replenished = true;
            // Cooldown gates only fresh registrations
            // beyond the pool; pooled rotation already ran.
            if register::cooldown_until(&self.cooldown_path()).is_some() {
                return Ok(None);
            }
            let ready = (0..16).filter(|i| self.pool_path(*i).exists()).count();
            if ready >= 16 {
                return Ok(None);
            }
            tracing::info!(
                slot = ready,
                "warp pool exhausted; replenishing registration"
            );
            ready
        } else {
            // Partial pool: sample registered slots only
            // (missing slots would hit the registration
            // API/cooldown mid-rotation).
            let existing = self.existing_slots(pool);
            if existing.is_empty() {
                (inner.persisted.pool_index + attempt) % pool
            } else {
                existing[(inner.persisted.pool_index + attempt) % existing.len()]
            }
        };
        if attempt == 1 {
            inner.persisted.pool_index = index;
        }
        self.build_capped(config, index, config.sample_egress(), region_cap)
            .await
            .map(Some)
    }

    async fn rotate_locked(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        reason: &str,
    ) -> anyhow::Result<()> {
        // Quota-escape: colo burnt -> flip transport
        // (H3 L4 <-> H2 CONNECT-IP identity) + relax
        // region; anycast geography cannot steer colo.
        let escape;
        let config = if reason == "reactive"
            && inner
                .active
                .as_ref()
                .is_some_and(|a| is_colo_burnt(&inner.persisted, &a.trace.colo, now_unix()))
        {
            escape = {
                let mut c = config.clone();
                c.transport = if c.transport == "h2" {
                    "h3".into()
                } else {
                    "h2".into()
                };
                c.region = "any".into();
                c.region_strict = false;
                // Same-endpoint flip: H3 198.2 -> H2
                // 198.2 is the pin-valid pair (device
                // PASS18 FAIL5); wandering anycast on
                // flip only harvested cert failures.
                // H2 restriction still wins if active
                // H3 endpoint was not the enrolled one.
                if let Some(active) = &inner.active {
                    c.endpoint = active.endpoint.to_string();
                }
                tracing::info!(transport = %c.transport, endpoint = %c.endpoint, "warp quota escape: colo burnt, flipping transport");
                c
            };
            &escape
        } else {
            config
        };
        if config.force_registration {
            return self.rotate_fresh(inner, config, reason).await;
        }
        self.rotate_pooled(inner, config, reason).await
    }

    /// Pooled rotation (no registration API call): also
    /// the honest fallback when force-fresh is blocked
    /// by the registration cooldown.
    pub(super) async fn rotate_pooled(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        reason: &str,
    ) -> anyhow::Result<()> {
        let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
        // Sampling budget: at least one build per pool slot
        // (plus configured attempts) so duplicate/burnt
        // samples cannot exhaust rotation early; then one
        // replenished registration if the pool is spent.
        let attempts = usize::try_from(config.sample_attempts)
            .unwrap_or(8)
            .clamp(1, 32)
            .max(pool);
        let current_ip = inner
            .active
            .as_ref()
            .map_or_else(String::new, |active| active.trace.ip.clone());
        let now = now_unix();
        inner.persisted.burnt.retain(|_, expiry| *expiry > now);
        let mut last_error = None;
        // Tier-2 fallback: non-burnt, non-current egress
        // seen recently; accepted only after the full
        // sampling budget + replenish find nothing fresher.
        let mut fallback: Option<Generation> = None;
        let mut replenished = false;
        // Seen-set: SIN v4 pool is 2 pairs; resampling
        // burnt pairs for the full budget only adds
        // latency. 3 consecutive already-seen candidates
        // = pool exhausted, accept fallback / fail fast.
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut repeats = 0usize;
        let mut attempt = 0;
        while attempt < attempts || (!replenished && attempt < attempts + 2) {
            attempt += 1;
            let candidate = match self
                .build_candidate(inner, config, pool, attempt, attempts, &mut replenished)
                .await
            {
                Ok(Some(generation)) => generation,
                Ok(None) => break,
                Err(error) => {
                    last_error = Some(error);
                    continue;
                }
            };
            if !config.sample_egress() {
                self.accept(inner, config, candidate, reason);
                return Ok(());
            }
            let ip = &candidate.trace.ip;
            let burnt = config.burnt_ledger() && is_burnt(&inner.persisted, ip, now_unix());
            let colo_burnt = config.burnt_ledger()
                && is_colo_burnt(&inner.persisted, &candidate.trace.colo, now_unix());
            let duplicate = *ip == current_ip;
            let recent = is_recent(&inner.persisted, ip);
            // Prefix diversity before admit: same /32
            // as current or a burnt prefix is soft-bad
            // (fallback tier), not a hard /64 burn.
            let prefix_bad = config.burnt_ledger()
                && (is_prefix_burnt(&inner.persisted, ip, now_unix())
                    || same_prefix(ip, &current_ip));
            if !burnt && !colo_burnt && !duplicate && !recent && !prefix_bad {
                self.accept(inner, config, candidate, reason);
                return Ok(());
            }
            if !seen.insert(egress_key(ip)) {
                repeats += 1;
                if repeats >= 3 {
                    tracing::info!(egress = %ip,
                        "warp rotation pool exhausted (seen-set); stopping sampling");
                    break;
                }
            }
            if !burnt && !duplicate && fallback.is_none() {
                fallback = Some(candidate);
            } else {
                tracing::info!(egress = %ip, burnt, duplicate, recent,
                    "warp candidate rejected; sampling another");
                last_error = Some(anyhow::anyhow!(
                    "warp spare duplicate/burnt egress sampled (fail-closed)"
                ));
            }
        }
        if let Some(candidate) = fallback {
            tracing::warn!(egress = %candidate.trace.ip,
                "warp rotation accepting recent (unburnt) egress after sampling budget");
            self.accept(inner, config, candidate, reason);
            return Ok(());
        }
        Err(last_error
            .unwrap_or_else(|| anyhow::anyhow!("no fresh warp egress sampled (fail-closed)")))
    }

    pub(super) fn accept(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        candidate: Generation,
        reason: &str,
    ) {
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
        self.persist(&inner.persisted);
        // Spares are pooled registrations: force-fresh
        // rotation ignores them while fresh registration
        // is available, but they are the cooldown
        // fallback, so keep them warm either way.
        self.prewarm(config);
    }

    /// Background-fill spares up to `spare_count`, builds
    /// in parallel per slot. Spares older than the
    /// proactive window (TTL) or duplicating active/recent
    /// egress are dropped and refilled.
    fn prewarm(self: &Arc<Self>, config: &WarpConfig) {
        let wanted = usize::try_from(config.spare_count).unwrap_or(2).min(5);
        if wanted == 0 {
            return;
        }
        for _ in 0..wanted {
            let supervisor = self.clone();
            let config = config.clone();
            tokio::spawn(async move {
                let next_index = {
                    let mut inner = supervisor.inner.lock().await;
                    let ttl = config.proactive_minutes.max(1) * 60;
                    let now = now_unix();
                    inner.spares.retain(|spare| now - spare.since_unix < ttl);
                    if inner.spares.len() + inner.building_slots.len() > wanted {
                        return;
                    }
                    let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
                    // Registered slots only: prewarm never
                    // triggers a registration API call.
                    let existing = supervisor.existing_slots(pool);
                    if existing.is_empty() {
                        return;
                    }
                    let mut index = existing[0];
                    for offset in 0..existing.len() {
                        let candidate =
                            existing[(inner.persisted.pool_index + 1 + offset) % existing.len()];
                        if !inner.building_slots.contains(&candidate)
                            && !inner.spares.iter().any(|s| s.pool_index == candidate)
                        {
                            index = candidate;
                            break;
                        }
                    }
                    if inner.building_slots.contains(&index) {
                        return;
                    }
                    inner.building_slots.insert(index);
                    index
                };
                let built = supervisor
                    .build(&config, next_index, config.sample_egress())
                    .await;
                let mut inner = supervisor.inner.lock().await;
                inner.building_slots.remove(&next_index);
                match built {
                    Ok(generation) => {
                        let duplicate = inner
                            .active
                            .as_ref()
                            .is_some_and(|a| a.trace.ip == generation.trace.ip)
                            || inner
                                .spares
                                .iter()
                                .any(|s| s.trace.ip == generation.trace.ip);
                        let burnt = config.burnt_ledger()
                            && is_burnt(&inner.persisted, &generation.trace.ip, now_unix());
                        if duplicate || burnt {
                            tracing::debug!(egress = %generation.trace.ip,
                                "warp spare probe rejected duplicate/burnt");
                        } else if inner.spares.len() < wanted {
                            inner.spares.push_back(generation);
                        }
                    }
                    Err(error) => {
                        tracing::debug!(%error, "warp spare prewarm failed");
                    }
                }
            });
        }
    }

    /// Rich status view (no secrets): config options, live
    /// egress IP/country/colo/transport/endpoint/latency,
    /// spares, counters, burnt count, cooldown.
    pub async fn status(self: &Arc<Self>, config: &WarpConfig) -> serde_json::Value {
        // Enabled warp must be running in THIS process:
        // a CLI enable builds its generation in the CLI
        // process, which dies on exit, so the server
        // supervisor builds its own on first status/
        // request instead of reporting running=false
        // with a usable pool on disk (device probe
        // PASS11 FAIL5). Build failure stays honest:
        // running=false + lastError, never fake success.
        if config.enabled
            && let Err(error) = self.ensure_active_counted(config, false).await
        {
            tracing::warn!(%error, "warp status ensure-active failed");
        }
        let inner = self.inner.lock().await;
        status_value(config, &inner, &self.cooldown_path(), &self.warp_dir())
    }

    /// Status from persisted state only (CLI/doctor when no
    /// supervisor is running in this process).
    #[must_use]
    pub fn persisted_status(data_dir: &Path, config: &WarpConfig) -> serde_json::Value {
        let inner = Inner {
            active: None,
            spares: VecDeque::new(),
            persisted: load_persisted(data_dir),
            last_used_unix: 0,
            building_slots: std::collections::HashSet::new(),
            config_fingerprint: String::new(),
            last_error: String::new(),
        };
        status_value(
            config,
            &inner,
            &data_dir.join("warp/cooldown.json"),
            &data_dir.join("warp"),
        )
    }
}

fn record_egress(persisted: &mut Persisted, generation: &Generation) {
    persisted.pool_index = generation.pool_index;
    if !generation.trace.ip.is_empty() {
        persisted
            .recent_egresses
            .retain(|ip| ip != &generation.trace.ip);
        persisted.recent_egresses.push(generation.trace.ip.clone());
        let excess = persisted.recent_egresses.len().saturating_sub(16);
        persisted.recent_egresses.drain(..excess);
    }
    persisted.last_egress.clone_from(&generation.trace.ip);
    persisted.last_country.clone_from(&generation.trace.country);
    persisted.last_colo.clone_from(&generation.trace.colo);
    persisted.last_transport = generation.transport.to_string();
    persisted.last_endpoint = generation.endpoint.to_string();
    persisted.last_handshake_ms = generation.handshake_ms;
}

fn load_persisted(data_dir: &Path) -> Persisted {
    std::fs::read(data_dir.join("warp/state.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}
