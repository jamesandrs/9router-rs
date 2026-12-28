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

use anyhow::{Context, bail};
use router_core::config_store::WarpConfig;
use serde::{Deserialize, Serialize};

use super::regions::region_matches;
use super::register;
use super::socks::DnsCache;
pub use super::status::status_line;
use super::status::status_value;
use super::{Trace, bind_socks, connect_driver, serve_socks, trace};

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

    /// Register/enroll pooled devices up to `pool_size`
    /// (setup). Returns how many pool slots exist.
    ///
    /// # Errors
    /// Registration/enrollment or IO failure (incl. cooldown).
    pub async fn setup(&self, config: &WarpConfig) -> anyhow::Result<usize> {
        std::fs::create_dir_all(self.warp_dir())?;
        let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
        for index in 0..pool {
            register::load_or_register_cooldown(
                &self.pool_path(index),
                Some(&self.cooldown_path()),
                config.registration_cooldown_minutes,
            )
            .await
            .with_context(|| format!("warp pool registration {index} failed"))?;
        }
        Ok(pool)
    }

    /// Build one generation from pool slot `index`: connect
    /// (endpoint failover), serve SOCKS, sample egress.
    async fn build(
        &self,
        config: &WarpConfig,
        index: usize,
        sample: bool,
    ) -> anyhow::Result<Generation> {
        self.build_capped(config, index, sample, 4).await
    }

    pub(super) async fn build_capped(
        &self,
        config: &WarpConfig,
        index: usize,
        sample: bool,
        region_cap: usize,
    ) -> anyhow::Result<Generation> {
        let (credentials, _) = register::load_or_register_cooldown(
            &self.pool_path(index),
            Some(&self.cooldown_path()),
            config.registration_cooldown_minutes,
        )
        .await?;
        let tls = super::tls::prepare(&credentials)?;
        let candidates = endpoint_candidates(config, &credentials, index)?;
        // Region preference: bounded resampling for a colo
        // in the preferred region (endpoint order rotates
        // per attempt). Strict mismatch fails closed;
        // non-strict accepts best effort, status honest.
        let attempts = if sample && config.region != "any" {
            // Cap region resampling at 4: anycast colo
            // rarely changes per reconnect, more samples
            // only add latency (rotation sampling is the
            // separate, larger budget in rotate_locked).
            usize::try_from(config.sample_attempts)
                .unwrap_or(8)
                .clamp(1, region_cap.max(1))
        } else {
            1
        };
        let mut last_mismatch = String::new();
        for attempt in 0..attempts {
            let mut ordered = candidates.clone();
            if !ordered.is_empty() {
                let shift = attempt % ordered.len();
                ordered.rotate_left(shift);
            }
            let (driver, transport, handshake_ms, endpoint) =
                connect_driver(&tls, &credentials, &ordered, &config.transport).await?;
            let (listener, port) = bind_socks().await?;
            let task = tokio::spawn(serve_socks(
                listener,
                self.cache.clone(),
                Arc::new(driver),
                port,
                self.semaphore.clone(),
            ));
            let sampled = if sample {
                match trace(port, &self.cache).await {
                    Ok(sampled) if sampled.warp_on => sampled,
                    Ok(_) => {
                        task.abort();
                        bail!("warp egress sample: warp not on (fail-closed)");
                    }
                    Err(error) => {
                        task.abort();
                        return Err(error.context("warp egress sample failed (fail-closed)"));
                    }
                }
            } else {
                Trace::default()
            };
            let matched = region_matches(&config.region, &sampled.colo);
            if matched || attempt + 1 == attempts {
                if !matched && config.region_strict {
                    task.abort();
                    bail!(
                        "warp region {} strict: colo {} not in region after {attempts} samples (fail-closed)",
                        config.region,
                        sampled.colo
                    );
                }
                if !matched {
                    tracing::warn!(
                        preferred = %config.region,
                        colo = %sampled.colo,
                        "warp region preference unmet; best-effort egress"
                    );
                }
                return Ok(Generation {
                    port,
                    transport,
                    endpoint,
                    handshake_ms,
                    trace: sampled,
                    pool_index: index,
                    since_unix: now_unix(),
                    turns: 0,
                    task,
                });
            }
            last_mismatch.clone_from(&sampled.colo);
            task.abort();
        }
        bail!(
            "warp region {} unmatched (last colo {last_mismatch})",
            config.region
        )
    }

    /// Ensure an active generation; returns its SOCKS port.
    /// Fail-closed: any build/sample failure is an error,
    /// never a direct-egress fallback. Proactive rotation
    /// is checked here (turns/age/burnt, min interval).
    ///
    /// # Errors
    /// Build/sample failure; fail-closed, no direct fallback.
    pub async fn ensure_active(self: &Arc<Self>, config: &WarpConfig) -> anyhow::Result<u16> {
        // Single-flight build OUTSIDE the lock: concurrent
        // first requests wait for the one builder instead of
        // racing duplicate sessions on one registration.
        for _ in 0..600 {
            let build_index = {
                let mut inner = self.inner.lock().await;
                inner.last_used_unix = now_unix();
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
                    inner.persisted.requests += 1;
                    let active = inner
                        .active
                        .as_mut()
                        .ok_or_else(|| anyhow::anyhow!("warp active missing (fail-closed)"))?;
                    active.turns += 1;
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
            // Probe-reject burnt/recent initial egress:
            // resample other pool slots before serving.
            let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
            let mut built = self
                .build(config, build_index, config.sample_egress())
                .await;
            for offset in 1..pool {
                let Ok(generation) = &built else { break };
                let rejected = config.sample_egress()
                    && ((config.burnt_ledger()
                        && is_burnt(
                            &self.inner.lock().await.persisted,
                            &generation.trace.ip,
                            now_unix(),
                        ))
                        || self
                            .inner
                            .lock()
                            .await
                            .persisted
                            .recent_egresses
                            .contains(&generation.trace.ip));
                if !rejected {
                    break;
                }
                tracing::info!(egress = %generation.trace.ip,
                    "warp initial probe rejected burnt/recent; resampling");
                built = self
                    .build(
                        config,
                        (build_index + offset) % pool,
                        config.sample_egress(),
                    )
                    .await;
            }
            let mut inner = self.inner.lock().await;
            inner.building_slots.remove(&usize::MAX);
            let generation = built?;
            if inner.active.is_none() {
                record_egress(&mut inner.persisted, &generation);
                self.persist(&inner.persisted);
                inner.active = Some(generation);
                self.prewarm(config);
            }
            inner.persisted.requests += 1;
            let active = inner
                .active
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("warp active missing (fail-closed)"))?;
            active.turns += 1;
            return Ok(active.port);
        }
        bail!("warp generation build timed out (fail-closed)")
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
                let expiry = now_unix() + config.burnt_minutes.clamp(5, 1_440) * 60;
                inner.persisted.burnt.insert(ip, expiry);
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
            let ready = (0..16).filter(|i| self.pool_path(*i).exists()).count();
            if ready >= 16 {
                return Ok(None);
            }
            tracing::info!(
                slot = ready,
                "warp pool exhausted; replenishing registration"
            );
            ready
        } else if attempt == 1 {
            inner.persisted.pool_index = (inner.persisted.pool_index + 1) % pool;
            inner.persisted.pool_index
        } else {
            (inner.persisted.pool_index + attempt) % pool
        };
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
        if config.force_registration {
            return self.rotate_fresh(inner, config, reason).await;
        }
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
            let duplicate = *ip == current_ip;
            let recent = inner.persisted.recent_egresses.contains(ip);
            if !burnt && !duplicate && !recent {
                self.accept(inner, config, candidate, reason);
                return Ok(());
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
        if config.force_registration {
            // Spares are old registrations (old /64s);
            // force rotation never swaps to them.
            inner.spares.clear();
        } else {
            self.prewarm(config);
        }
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
                    let mut index = (inner.persisted.pool_index + 1) % pool;
                    for offset in 0..pool {
                        let candidate = (inner.persisted.pool_index + 1 + offset) % pool;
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
    pub async fn status(&self, config: &WarpConfig) -> serde_json::Value {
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
        };
        status_value(
            config,
            &inner,
            &data_dir.join("warp/cooldown.json"),
            &data_dir.join("warp"),
        )
    }
}

/// Known Cloudflare MASQUE anycast endpoints; order
/// rotates by pool slot so generations spread across
/// endpoints (colo/egress diversity, failover depth).
const ANYCAST_ENDPOINTS: [[u8; 4]; 8] = [
    [162, 159, 192, 1],
    [162, 159, 193, 1],
    [162, 159, 195, 1],
    [162, 159, 197, 1],
    [162, 159, 198, 1],
    [162, 159, 198, 2],
    [162, 159, 199, 1],
    [188, 114, 96, 1],
];

fn endpoint_candidates(
    config: &WarpConfig,
    credentials: &register::Credentials,
    index: usize,
) -> anyhow::Result<Vec<SocketAddr>> {
    let mut candidates = Vec::new();
    if !config.endpoint.is_empty() {
        let parsed: SocketAddr = config
            .endpoint
            .parse()
            .or_else(|_| {
                config
                    .endpoint
                    .parse::<IpAddr>()
                    .map(|ip| SocketAddr::new(ip, 443))
            })
            .context("invalid warp endpoint override")?;
        candidates.push(parsed);
    }
    for candidate in credentials.endpoint_candidates() {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    for offset in 0..ANYCAST_ENDPOINTS.len() {
        let ip = ANYCAST_ENDPOINTS[(index + offset) % ANYCAST_ENDPOINTS.len()];
        let candidate = SocketAddr::from((ip, 443));
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    Ok(candidates)
}

pub(super) fn is_burnt(persisted: &Persisted, ip: &str, now: i64) -> bool {
    !ip.is_empty() && persisted.burnt.get(ip).is_some_and(|expiry| *expiry > now)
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
