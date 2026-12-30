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
    FLAG_BURNT, FLAG_COLO_BURNT, FLAG_COUNTRY_BAD, FLAG_DUPLICATE, FLAG_PREFIX_BAD, FLAG_RECENT,
    burnt_key_live, candidate_cooldown_expiry, candidate_score, egress_key, is_burnt_for,
    is_colo_burnt_for, is_prefix_burnt_for, is_recent_uncooled, prune_burnt, same_prefix,
};
use super::regions::{country_advances, country_matches, next_country};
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
    /// When each burnt key was recorded (ledger display;
    /// absent on pre-ledger state files).
    pub(super) burnt_at: HashMap<String, i64>,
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
    /// Country-loop position: index into
    /// `config.countries` of the current target.
    pub(super) country_index: usize,
    /// Endpoint probe cache: endpoint -> colo last
    /// sampled there (anycast scan memory; ordering
    /// prefers probed non-burnt / target-country
    /// endpoints, e.g. non-SIN over SIN).
    pub(super) endpoint_probes: HashMap<String, String>,
    /// Keypool per-slot bench stats (success/failure,
    /// latency EWMA, slot cooldown), keyed by pool
    /// index; absent on pre-bench state files.
    pub(super) slot_stats: HashMap<String, super::bench::SlotStats>,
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
    /// Endpoint probe cache (endpoint -> colo) +
    /// burnt colos, mirrored out of persisted state so
    /// build ordering can read it while the rotation
    /// lock is held (anycast scan: prefer probed
    /// non-burnt / target-country endpoints).
    pub(super) probes: Mutex<ProbeCache>,
}

#[derive(Default)]
pub(super) struct ProbeCache {
    pub(super) map: HashMap<String, String>,
    pub(super) burnt_colos: std::collections::HashSet<String>,
}

/// Rotation sampling state threaded to candidate
/// acquisition (bench drain + keypool builds).
struct Sampling<'a> {
    pool: usize,
    attempts: usize,
    slot_attempt: usize,
    replenished: &'a mut bool,
    bench_taken: &'a mut usize,
}

/// Judge-combined pooled candidates: best-scored
/// unburnt fallback + shortest-cooldown reuse.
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
        let colo_burnt = flags & FLAG_COLO_BURNT != 0;
        let prefix_bad = flags & FLAG_PREFIX_BAD != 0;
        if !burnt && !duplicate {
            let cooldown = candidate_cooldown_expiry(
                persisted,
                &candidate.trace.ip,
                &candidate.trace.colo,
                lane,
                now_unix(),
            )
            .map_or(0, |expiry| expiry - now_unix());
            // Prefix burnt with long countdown is not a
            // usable fallback (score 22142 accepted, hop
            // 429): discard like burnt long-reset. Colo-
            // only burnt is different (Harry rotate 502):
            // anycast pins the device to SIN, so discarding
            // every SIN candidate left no fallback at all
            // and rotation timed out at 30s — a new IP in
            // a burnt colo is still a new egress/epoch,
            // judged best-effort with the colo penalty.
            if cooldown > 60 && prefix_bad {
                tracing::debug!(
                    cooldown_seconds = cooldown,
                    "warp candidate long prefix cooldown discarded"
                );
                self.last_error = Some(anyhow::anyhow!(
                    "warp spare duplicate/burnt egress sampled (fail-closed)"
                ));
                return;
            }
            let _ = colo_burnt;
            let score = candidate_score(if prefix_bad { cooldown } else { 0 }, flags);
            if self.fallback.as_ref().is_none_or(|(best, _)| score < *best) {
                self.fallback = Some((score, candidate));
            }
        } else if (burnt || colo_burnt || prefix_bad) && !duplicate {
            let expiry = candidate_cooldown_expiry(
                persisted,
                &candidate.trace.ip,
                &candidate.trace.colo,
                lane,
                now_unix(),
            );
            if let Some(expiry) = expiry.filter(|e| e - now_unix() <= 60) {
                if self.cooling.as_ref().is_none_or(|(best, _)| expiry < *best) {
                    self.cooling = Some((expiry, candidate));
                }
            } else {
                tracing::debug!(
                    cooldown_seconds = expiry.map_or(0, |e| e - now_unix()),
                    "warp candidate long cooldown discarded"
                );
                self.last_error = Some(anyhow::anyhow!(
                    "warp spare duplicate/burnt egress sampled (fail-closed)"
                ));
            }
        } else {
            tracing::info!(
                burnt,
                duplicate,
                "warp candidate rejected; sampling another"
            );
            self.last_error = Some(anyhow::anyhow!(
                "warp spare duplicate/burnt egress sampled (fail-closed)"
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

/// Candidate admission flags: burnt/colo/prefix/
/// recent/country/duplicate soft-bad tiers for the
/// judge score; 0 = clean, accept immediately.
fn candidate_flags(
    inner: &Inner,
    config: &WarpConfig,
    candidate: &Generation,
    lane: &str,
    current_ip: &str,
) -> u8 {
    let ip = &candidate.trace.ip;
    let now = now_unix();
    let burnt = config.burnt_ledger() && is_burnt_for(&inner.persisted, ip, lane, now);
    let colo_burnt = config.burnt_ledger()
        && is_colo_burnt_for(&inner.persisted, &candidate.trace.colo, lane, now);
    let prefix_bad = config.burnt_ledger()
        && (is_prefix_burnt_for(&inner.persisted, ip, lane, now) || same_prefix(ip, current_ip));
    let country_bad = !country_matches(
        &config.country,
        &candidate.trace.country,
        &candidate.trace.colo,
    );
    (u8::from(colo_burnt) * FLAG_COLO_BURNT)
        | (u8::from(prefix_bad) * FLAG_PREFIX_BAD)
        | (u8::from(is_recent_uncooled(&inner.persisted, ip, lane, now)) * FLAG_RECENT)
        | (u8::from(country_bad) * FLAG_COUNTRY_BAD)
        | (u8::from(burnt) * FLAG_BURNT)
        | (u8::from(ip == current_ip) * FLAG_DUPLICATE)
}

impl Supervisor {
    #[must_use]
    pub fn new(data_dir: &Path) -> Arc<Self> {
        let mut cache = HashMap::new();
        cache.insert("1.1.1.1".to_string(), IpAddr::from([1, 1, 1, 1]));
        let persisted = load_persisted(data_dir);
        let probes = ProbeCache {
            map: persisted.endpoint_probes.clone(),
            burnt_colos: persisted
                .burnt
                .keys()
                .filter_map(|key| key.strip_prefix("colo:").map(str::to_string))
                .collect(),
        };
        Arc::new(Self {
            data_dir: data_dir.to_path_buf(),
            cache: Arc::new(Mutex::new(cache)),
            probes: Mutex::new(probes),
            inner: tokio::sync::Mutex::new(Inner {
                active: None,
                spares: VecDeque::new(),
                persisted,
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

    pub(super) fn persist(&self, persisted: &Persisted) {
        // Never silent: a lost state write loses burnt/
        // slot outcomes across restart.
        let result = serde_json::to_vec_pretty(persisted)
            .map_err(anyhow::Error::from)
            .and_then(|body| register::write_private(&self.warp_dir().join("state.json"), &body));
        if let Err(error) = result {
            tracing::warn!(%error, "warp state persist failed");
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
        self.ensure_active_lane(config, "").await
    }

    /// [`Self::ensure_active`] for one provider lane
    /// (per-provider burnt/cooldown domain).
    ///
    /// # Errors
    /// Build/sample failure; fail-closed, no direct fallback.
    pub async fn ensure_active_lane(
        self: &Arc<Self>,
        config: &WarpConfig,
        lane: &str,
    ) -> anyhow::Result<u16> {
        self.ensure_active_counted(config, true, lane).await
    }

    /// Proactive rotation bounded like manual/reactive
    /// (30s): failure keeps the active egress.
    async fn rotate_proactive(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        lane: &str,
    ) {
        let budget = std::time::Duration::from_secs(30);
        let deadline = tokio::time::Instant::now() + budget;
        let result = tokio::time::timeout(
            budget,
            self.rotate_locked(inner, config, "proactive", lane, deadline),
        )
        .await
        .unwrap_or_else(|_| {
            Err(anyhow::anyhow!(
                "warp proactive rotation timed out after 30s (active kept)"
            ))
        });
        if let Err(error) = &result {
            tracing::warn!(%error, "warp proactive rotation failed; keeping egress");
        }
        // Wrapper owns persist (accept no longer does):
        // outcomes survive success, error, and timeout.
        self.persist(&inner.persisted);
    }

    async fn ensure_active_counted(
        self: &Arc<Self>,
        config: &WarpConfig,
        count_request: bool,
        lane: &str,
    ) -> anyhow::Result<u16> {
        self.reload_persisted_if_idle().await;
        // Single-flight build OUTSIDE the lock: concurrent
        // first requests wait for the one builder instead of
        // racing duplicate sessions on one registration.
        for _ in 0..600 {
            let build_index = {
                let mut inner = self.inner.lock().await;
                // Idle check BEFORE stamping last-used:
                // stamping first made the idle leg
                // `now - now > idle`, never true.
                let previous_used = inner.last_used_unix;
                super::fresh::drop_stale_generations(&mut inner, config);
                if config.idle_minutes > 0
                    && let Some(active) = &inner.active
                    && now_unix() - active.since_unix > config.idle_minutes * 60
                    && inner.persisted.requests > 0
                    && previous_used > 0
                    && now_unix() - previous_used > config.idle_minutes * 60
                {
                    inner.active = None;
                    inner.spares.clear();
                }
                inner.last_used_unix = now_unix();
                if inner.active.is_some() {
                    if config.proactive() && Self::proactive_due(&inner, config, lane) {
                        self.rotate_proactive(&mut inner, config, lane).await;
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
            let built = self.build_initial(config, build_index, lane).await;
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
                self.record_probe(&generation);
                super::bench::record_slot_outcome(
                    &mut inner.persisted,
                    generation.pool_index,
                    true,
                    Some(generation.handshake_ms),
                    0,
                    now_unix(),
                );
                record_egress(&mut inner.persisted, &generation);
                self.persist(&inner.persisted);
                inner.active = Some(generation);
                self.prewarm(config, lane);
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
        lane: &str,
    ) -> anyhow::Result<Generation> {
        // Partial pool usable: prefer registered slots
        // (no API call, cooldown-proof); only register
        // on demand when no slot exists yet. A failed
        // or burnt/recent initial build resamples the
        // next existing slot before failing closed.
        let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
        // Country loop: initial target is the persisted
        // loop position (ID first on a fresh loop).
        let targeted;
        let config = if config.country.is_empty() && !config.countries.is_empty() {
            targeted = {
                let mut c = config.clone();
                let index = self.inner.lock().await.persisted.country_index;
                c.country = c.countries[index % c.countries.len()].clone();
                c
            };
            &targeted
        } else {
            config
        };
        let slots = {
            let inner = self.inner.lock().await;
            self.ordered_slots(pool, build_index, &inner.persisted)
        };
        let mut built = Err(anyhow::anyhow!("warp no pool slot built"));
        for slot in slots {
            built = self.build(config, slot, config.sample_egress()).await;
            let Ok(generation) = &built else { continue };
            let rejected = config.sample_egress()
                && ((config.burnt_ledger()
                    && is_burnt_for(
                        &self.inner.lock().await.persisted,
                        &generation.trace.ip,
                        lane,
                        now_unix(),
                    ))
                    || is_recent_uncooled(
                        &self.inner.lock().await.persisted,
                        &generation.trace.ip,
                        lane,
                        now_unix(),
                    ));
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

    fn proactive_due(inner: &Inner, config: &WarpConfig, lane: &str) -> bool {
        let Some(active) = &inner.active else {
            return false;
        };
        let now = now_unix();
        if config.burnt_ledger() && is_burnt_for(&inner.persisted, &active.trace.ip, lane, now) {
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
        self.rotate_lane(config, burn, reason, "").await
    }

    /// [`Self::rotate`] burning in one provider lane's
    /// cooldown domain.
    ///
    /// # Errors
    /// No fresh egress could be sampled/built.
    pub async fn rotate_lane(
        self: &Arc<Self>,
        config: &WarpConfig,
        burn: bool,
        reason: &str,
        lane: &str,
    ) -> anyhow::Result<u16> {
        self.rotate_lane_deadline(config, burn, reason, lane, None)
            .await
    }

    /// [`Self::rotate_lane`] bounded by the caller's
    /// remaining per-request hop-budget deadline:
    /// rotation never outlives the budget that claimed
    /// it (bench swap is a pointer swap; pooled
    /// sampling is seen-set bounded).
    ///
    /// # Errors
    /// No fresh egress could be sampled/built, or the
    /// rotation deadline elapsed (fail-closed).
    pub async fn rotate_lane_deadline(
        self: &Arc<Self>,
        config: &WarpConfig,
        burn: bool,
        reason: &str,
        lane: &str,
        remaining: Option<std::time::Duration>,
    ) -> anyhow::Result<u16> {
        let mut inner = self.inner.lock().await;
        if burn && config.burnt_ledger() {
            self.burn_current(&mut inner, config, lane);
        }
        // Hard rotation budget: fresh(<=3 builds) + pooled
        // sampling each carry trace/connect budgets, but
        // stacked they ran ~2min on device. 30s per
        // rotation, capped by the per-request deadline
        // when claimed; honest timeout, active kept.
        let budget = remaining
            .unwrap_or_else(|| std::time::Duration::from_secs(30))
            .min(std::time::Duration::from_secs(30));
        if budget.is_zero() {
            // Burn/outcomes already mutated: persist
            // even when no rotation can run.
            self.persist(&inner.persisted);
            bail!("warp rotation deadline exhausted (fail-closed, active kept)");
        }
        let deadline = tokio::time::Instant::now() + budget;
        let result = tokio::time::timeout(
            budget,
            self.rotate_locked(&mut inner, config, reason, lane, deadline),
        )
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "warp rotation timed out after {}s (fail-closed, active kept)",
                budget.as_secs()
            )
        })
        .and_then(|inner_result| inner_result);
        // Persist on success, error, AND timeout:
        // burnt ledger + slot outcomes must survive a
        // failed rotation (accept no longer persists).
        self.persist(&inner.persisted);
        result?;
        inner
            .active
            .as_ref()
            .map(|active| active.port)
            .ok_or_else(|| anyhow::anyhow!("warp active missing after rotate"))
    }

    /// One rotation candidate after the bench: keypool
    /// slots best-scored first (persisted stats,
    /// cooling/active/bench slots skipped), then one
    /// replenished registration beyond the pool (cap
    /// 16, cooldown honored). `slot_attempt` is 1-based
    /// among slot builds; `Ok(None)` = pool spent.
    async fn build_candidate(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        pool: usize,
        slot_attempt: usize,
        attempts: usize,
        replenished: &mut bool,
    ) -> anyhow::Result<Option<Generation>> {
        let region_cap = if config.region_strict || !config.country.is_empty() {
            2
        } else {
            1
        };
        let index = if slot_attempt > attempts {
            // At most ONE replenished registration per
            // rotation, into the first missing slot
            // (count-based pick hit existing sparse slots).
            if *replenished || register::cooldown_until(&self.cooldown_path()).is_some() {
                return Ok(None);
            }
            let Some(slot) = super::bench::first_missing_slot(&self.existing_slots(16), 16) else {
                return Ok(None);
            };
            *replenished = true;
            tracing::info!(slot, "warp pool exhausted; replenishing registration");
            super::bench::reset_slot(&mut inner.persisted, slot);
            slot
        } else {
            // Keypool: registered slots only (missing
            // slots would hit the registration API /
            // cooldown mid-rotation), best bench stats
            // first; active + bench slots excluded so a
            // hop never resamples its own egress slot.
            let existing = self.existing_slots(pool);
            if existing.is_empty() {
                (inner.persisted.pool_index + slot_attempt) % pool
            } else {
                let mut exclude: Vec<usize> =
                    inner.spares.iter().map(|spare| spare.pool_index).collect();
                if let Some(active) = &inner.active {
                    exclude.push(active.pool_index);
                }
                let order =
                    super::bench::keypool_order(&existing, &inner.persisted, &exclude, now_unix());
                if order.is_empty() {
                    // Every slot is active/bench: only a
                    // replenished registration can move.
                    if *replenished || register::cooldown_until(&self.cooldown_path()).is_some() {
                        return Ok(None);
                    }
                    let Some(slot) = super::bench::first_missing_slot(&self.existing_slots(16), 16)
                    else {
                        return Ok(None);
                    };
                    *replenished = true;
                    super::bench::reset_slot(&mut inner.persisted, slot);
                    slot
                } else {
                    // Cycle best-first: a fresh session on
                    // a proven slot samples a new egress,
                    // seen-set stops true exhaustion.
                    order[(slot_attempt - 1) % order.len()]
                }
            }
        };
        if slot_attempt == 1 {
            inner.persisted.pool_index = index;
        }
        match self
            .build_capped(config, index, config.sample_egress(), region_cap)
            .await
        {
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

    async fn rotate_locked(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        reason: &str,
        lane: &str,
        deadline: tokio::time::Instant,
    ) -> anyhow::Result<()> {
        // Country loop (Harry: ID->SG->MY->loop):
        // every rotation advances the preferred country
        // to the next in the list, skipping burnt
        // countries; position persists across restarts.
        // Quota-escape: colo burnt -> flip transport
        // (H3 L4 <-> H2 CONNECT-IP identity) + relax
        // region; anycast geography cannot steer colo.
        let colo_burnt = reason == "reactive"
            && inner.active.as_ref().is_some_and(|a| {
                is_colo_burnt_for(&inner.persisted, &a.trace.colo, lane, now_unix())
            });
        let escape;
        let config = if colo_burnt || !config.countries.is_empty() {
            escape = {
                let mut c = config.clone();
                if !c.countries.is_empty() {
                    let current = if c.country.is_empty() {
                        c.countries[inner.persisted.country_index % c.countries.len()].clone()
                    } else {
                        c.country.clone()
                    };
                    // Manual/proactive/reactive advance;
                    // connect-retry keeps the target so a
                    // transport retry consumes no loop step.
                    let next = if country_advances(reason) {
                        let now = now_unix();
                        next_country(&c.countries, &current, |code| {
                            burnt_key_live(&inner.persisted, &format!("country:{code}"), lane, now)
                        })
                    } else {
                        current.clone()
                    };
                    inner.persisted.country_index = c
                        .countries
                        .iter()
                        .position(|code| *code == next)
                        .unwrap_or(0);
                    if next != current {
                        tracing::info!(from = %current, to = %next, "warp country rotation");
                    }
                    c.country = next;
                }
                if colo_burnt {
                    // Never flip to a pin-failed H2 endpoint
                    // (Harry: escape flipping h2 same 198.2
                    // cert-failed endpoint).
                    let pin_broken = inner
                        .active
                        .as_ref()
                        .is_some_and(|a| super::h2_pin_failed(&a.endpoint));
                    c.transport = if c.transport == "h2" || pin_broken {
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
                }
                c
            };
            &escape
        } else {
            config
        };
        if config.force_registration {
            return self
                .rotate_fresh(inner, config, reason, lane, deadline)
                .await;
        }
        self.rotate_pooled(inner, config, reason, lane, deadline)
            .await
    }

    /// Next rotation candidate: drain the bench
    /// best-first (pre-verified, judging costs no dial,
    /// promotion is a pointer swap), then keypool
    /// slots in persisted-stats order.
    async fn next_candidate(
        self: &Arc<Self>,
        inner: &mut Inner,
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
        } = sampling;
        if inner.spares.is_empty() {
            return self
                .build_candidate(inner, config, pool, slot_attempt, attempts, replenished)
                .await;
        }
        match super::bench::pop_best_bench(
            inner,
            lane,
            now_unix(),
            current_ip,
            config.proactive_minutes.max(1) * 60,
        ) {
            Some(spare) => {
                *bench_taken += 1;
                Ok(Some(spare))
            }
            None => {
                self.build_candidate(inner, config, pool, 1, attempts, replenished)
                    .await
            }
        }
    }

    /// Pooled rotation (no registration API call): also
    /// the honest fallback when force-fresh is blocked
    /// by the registration cooldown.
    pub(super) async fn rotate_pooled(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        reason: &str,
        lane: &str,
        deadline: tokio::time::Instant,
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
        prune_burnt(&mut inner.persisted, now);
        // Tier-2 fallback: non-burnt, non-current egress
        // seen recently; accepted only after the full
        // sampling budget + replenish find nothing fresher.
        // Zero-config candidate score (lower better):
        // cooldown seconds dominate, then colo/prefix/
        // recent/country penalties. Best scored wins,
        // not first sampled.
        let mut judged = JudgedCandidates {
            fallback: None,
            cooling: None,
            last_error: None,
        };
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
        // Country-only misses sampled before accepting
        // best-effort: anycast may never deliver the
        // target country (SIN pool traces ID), so
        // sampling the whole pool for it only adds
        // latency (device rotations ~60-90s).
        let mut country_misses = 0usize;
        // Bench candidates are free (pre-verified): they
        // do not consume the keypool sampling budget.
        let bench_initial = inner.spares.len();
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
                    inner,
                    config,
                    Sampling {
                        pool,
                        attempts,
                        slot_attempt: attempt - bench_taken,
                        replenished: &mut replenished,
                        bench_taken: &mut bench_taken,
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
                self.accept(inner, config, candidate, reason, lane);
                return Ok(());
            }
            let ip = candidate.trace.ip.clone();
            let flags = candidate_flags(inner, config, &candidate, lane, &current_ip);
            if flags == 0 {
                self.accept(inner, config, candidate, reason, lane);
                return Ok(());
            }
            if flags == FLAG_COUNTRY_BAD {
                country_misses += 1;
                if country_misses >= 2 {
                    tracing::warn!(egress = %candidate.trace.ip, country = %config.country,
                        "warp country preference unmet after sampling; best-effort egress");
                    self.accept(inner, config, candidate, reason, lane);
                    return Ok(());
                }
            }
            // Burnt-colo-only (SIN): clean new IP/prefix,
            // only the colo heuristic is burnt. Bench was
            // drained first for free; one keypool sample
            // past it proves anycast will not leave the
            // colo — accept best-effort instead of
            // sampling the whole pool into the 30s
            // timeout (Harry rotate 502).
            if flags == FLAG_COLO_BURNT && attempt > bench_initial {
                tracing::warn!(egress = %candidate.trace.ip, colo = %candidate.trace.colo,
                    "warp colo quota-burnt; accepting new egress best-effort");
                self.accept(inner, config, candidate, reason, lane);
                return Ok(());
            }
            // Consecutive repeats only: a new egress
            // resets the run. Judge this candidate
            // before stopping so the exhausting repeat
            // can still win as fallback.
            repeats = super::bench::seen_repeats(repeats, seen.insert(egress_key(&ip)));
            let exhausted = repeats >= 3;
            if exhausted {
                tracing::info!(egress = %ip,
                    "warp rotation pool exhausted (seen-set); stopping sampling");
            }
            judged.consider(&inner.persisted, lane, candidate, flags);
            if exhausted {
                break;
            }
        }
        self.finish_pooled(inner, config, reason, lane, judged)
            .await
    }

    /// Judge-combined finish: shortest-cooldown reuse
    /// after expiry beats scored fallback only when no
    /// unburnt candidate exists; otherwise best score.
    async fn finish_pooled(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        reason: &str,
        lane: &str,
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
                tracing::info!(wait_seconds = wait, "warp reusing shortest-cooldown egress");
                tokio::time::sleep(std::time::Duration::from_secs(
                    u64::try_from(wait).unwrap_or(0),
                ))
                .await;
            }
            prune_burnt(&mut inner.persisted, now_unix());
            self.accept(inner, config, candidate, reason, lane);
            return Ok(());
        }
        if let Some((score, candidate)) = fallback {
            tracing::warn!(
                score,
                "warp rotation accepting best-scored egress after sampling budget"
            );
            self.accept(inner, config, candidate, reason, lane);
            return Ok(());
        }
        Err(last_error
            .unwrap_or_else(|| anyhow::anyhow!("no fresh warp egress sampled (fail-closed)")))
    }

    /// Per-provider quota window for quota tracker:
    /// rolling 5h per-IP cooldown (zen/kilo separate),
    /// earliest live burnt expiry = next reset.
    pub async fn quota_window(&self, lane: &str, burnt_minutes: i64) -> serde_json::Value {
        let inner = self.inner.lock().await;
        super::status::quota_window_value(&inner.persisted, lane, burnt_minutes, now_unix())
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
        // Non-blocking (Harry device 2026-12-29): status
        // must never wait on a tunnel dial — a reset
        // endpoint (quinn sendmsg EIO) left Settings stuck
        // on "checking warp status" with no settings UI.
        // Kick ensure-active in the background (single
        // flight via building_slots) and answer from
        // cached/persisted state immediately; the panel
        // polls and shows building/lastError honestly.
        let building = {
            let inner = self.inner.lock().await;
            config.enabled && inner.active.is_none() && !inner.building_slots.contains(&usize::MAX)
        };
        if building {
            let supervisor = Arc::clone(self);
            let config = config.clone();
            tokio::spawn(async move {
                if let Err(error) = supervisor.ensure_active_counted(&config, false, "").await {
                    tracing::warn!(%error, "warp status ensure-active failed");
                }
            });
        }
        let mut inner = self.inner.lock().await;
        let mut value = status_value(config, &mut inner, &self.cooldown_path(), &self.warp_dir());
        value["building"] = serde_json::json!(
            config.enabled
                && (building || inner.building_slots.contains(&usize::MAX))
                && inner.active.is_none()
        );
        value
    }

    /// Status from persisted state only (CLI/doctor when no
    /// supervisor is running in this process).
    #[must_use]
    pub fn persisted_status(data_dir: &Path, config: &WarpConfig) -> serde_json::Value {
        let mut inner = Inner {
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
            &mut inner,
            &data_dir.join("warp/cooldown.json"),
            &data_dir.join("warp"),
        )
    }
}

pub(super) fn record_egress(persisted: &mut Persisted, generation: &Generation) {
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
    if !generation.trace.colo.is_empty() {
        if persisted.endpoint_probes.len() >= 64
            && !persisted
                .endpoint_probes
                .contains_key(&generation.endpoint.to_string())
        {
            persisted.endpoint_probes.clear();
        }
        persisted.endpoint_probes.insert(
            generation.endpoint.to_string(),
            generation.trace.colo.clone(),
        );
    }
}

fn load_persisted(data_dir: &Path) -> Persisted {
    std::fs::read(data_dir.join("warp/state.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod sampling_deadline_tests {
    use super::sampling_should_stop;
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
}
