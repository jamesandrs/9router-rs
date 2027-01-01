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
use super::fresh::{egress_key, is_burnt_for, scoped_key};
use super::register;
use super::socks::DnsCache;
pub use super::status::status_line;

pub(super) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Remaining budget under an optional threaded
/// deadline (`None` = no deadline, the caller's own
/// per-leg budgets apply unchanged).
pub(super) fn deadline_remaining(
    deadline: Option<tokio::time::Instant>,
) -> Option<std::time::Duration> {
    deadline.map(|deadline| deadline.saturating_duration_since(tokio::time::Instant::now()))
}

/// One leg's budget capped by the threaded deadline:
/// connect/trace/registration legs inside a rotation
/// share the single rotation deadline instead of
/// stacking their own budgets inside an outer timeout.
pub(super) fn deadline_capped(
    deadline: Option<tokio::time::Instant>,
    cap: std::time::Duration,
) -> std::time::Duration {
    deadline_remaining(deadline).map_or(cap, |remaining| remaining.min(cap))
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

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct Persisted {
    pub(super) pool_index: usize,
    pub(super) rotations: u64,
    pub(super) burnt: HashMap<String, i64>,
    /// When each burnt key was recorded (ledger display;
    /// absent on pre-ledger state files).
    pub(super) burnt_at: HashMap<String, i64>,
    /// Burnt keys whose expiry is the exact upstream
    /// per-IP reset from the 429 (Retry-After / reset
    /// field), not a nominal window. Legacy migration
    /// in `effective_expiry` never rewrites these.
    pub(super) burnt_exact: std::collections::HashSet<String>,
    /// Why each burnt key cooled (`quota-429` exact /
    /// `quota-429-nominal` window fallback); ledger
    /// display, absent on older state files.
    pub(super) burnt_reason: HashMap<String, String>,
    /// Requests served per scoped quota unit
    /// (`provider:model:quota64:…`, IP hidden in
    /// status): pi-bansos spent-block tracking — how
    /// much a /64 served before it burnt.
    pub(super) egress_served: HashMap<String, u64>,
    pub(super) recent_egresses: Vec<String>,
    pub(super) last_egress: String,
    pub(super) last_country: String,
    pub(super) last_colo: String,
    pub(super) last_transport: String,
    pub(super) last_endpoint: String,
    pub(super) last_handshake_ms: u128,
    pub(super) last_rotation_unix: i64,
    /// Structured rotation log tail: last reason
    /// (`reactive`/`proactive`/`manual`/`connect-retry`).
    pub(super) last_rotation_reason: String,
    pub(super) requests: u64,
    pub(super) reactive_rotations: u64,
    pub(super) proactive_rotations: u64,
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
    /// Rotation gate: serializes reactive/manual/
    /// proactive rotations against each other WITHOUT
    /// holding `inner` across builds, so status /
    /// quota / epoch / ensure-active answer while a
    /// rotation dials. Status never takes this gate;
    /// it only reports it (`rotating`).
    pub(super) rotation: tokio::sync::Mutex<()>,
    pub(super) semaphore: Arc<tokio::sync::Semaphore>,
    /// Endpoint probe cache (endpoint -> colo) +
    /// burnt colos, mirrored out of persisted state so
    /// build ordering can read it without the inner
    /// lock (anycast scan: prefer probed non-burnt /
    /// target-country endpoints).
    pub(super) probes: Mutex<ProbeCache>,
}

#[derive(Default)]
pub(super) struct ProbeCache {
    pub(super) map: HashMap<String, String>,
}

/// Ensure-active decision (see `ensure_step`).
enum EnsureStep {
    Serve(u16),
    Proactive,
    Build(usize),
    Wait,
}

impl Supervisor {
    #[must_use]
    pub fn new(data_dir: &Path) -> Arc<Self> {
        let mut cache = HashMap::new();
        cache.insert("1.1.1.1".to_string(), IpAddr::from([1, 1, 1, 1]));
        let persisted = load_persisted(data_dir);
        let probes = ProbeCache {
            map: persisted.endpoint_probes.clone(),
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
            rotation: tokio::sync::Mutex::new(()),
            semaphore: Arc::new(tokio::sync::Semaphore::new(1024)),
        })
    }

    pub(super) fn warp_dir(&self) -> PathBuf {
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
        // slot outcomes across restart. Multi-process
        // (server + CLI rotate/status): take the state
        // lock, re-read disk, merge the spent-block
        // ledger before writing — whole-file overwrite
        // let the older process erase burns the other
        // recorded (pi-bansos ledger merge).
        let _lock = StateLock::acquire(&self.warp_dir());
        let mut merged = persisted.clone();
        merge_persisted(&mut merged, load_persisted(&self.data_dir), now_unix());
        let result = serde_json::to_vec_pretty(&merged)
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
                // Pace fresh registrations ~1.5-2.25s apart.
                tokio::time::sleep(std::time::Duration::from_millis(
                    crate::forward::send::jittered_ms(1_500),
                ))
                .await;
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
        self.ensure_active_lane_policy(config, lane, true).await
    }

    /// [`Self::ensure_active_lane`] with the per-request
    /// proactive-rotation policy: `allow_proactive=false`
    /// (disable-fallback requests) serves the current
    /// egress as-is — no proactive rotation is triggered
    /// by this request. An initial build when no egress
    /// exists yet is not rotation and still runs.
    ///
    /// # Errors
    /// Build/sample failure; fail-closed, no direct fallback.
    pub async fn ensure_active_lane_policy(
        self: &Arc<Self>,
        config: &WarpConfig,
        lane: &str,
        allow_proactive: bool,
    ) -> anyhow::Result<u16> {
        self.ensure_active_counted(config, true, lane, allow_proactive)
            .await
    }

    /// Proactive rotation bounded like manual/reactive
    /// (30s threaded deadline): failure keeps the
    /// active egress. Skipped entirely when another
    /// rotation already holds the gate — the caller
    /// serves the current egress instead of queueing
    /// behind a reactive rotation. Builds run without
    /// the inner lock; persist is a short section.
    async fn rotate_proactive(self: &Arc<Self>, config: &WarpConfig, lane: &str) {
        let Ok(_gate) = self.rotation.try_lock() else {
            // Starvation guard: retry once after the
            // gate frees instead of dropping the due
            // proactive rotation until next request.
            let supervisor = Arc::clone(self);
            let config = config.clone();
            let lane = lane.to_string();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                if let Ok(_gate) = supervisor.rotation.try_lock() {
                    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
                    let _ = supervisor
                        .rotate_gated(&config, "proactive", &lane, deadline)
                        .await;
                    let inner = supervisor.inner.lock().await;
                    supervisor.persist(&inner.persisted);
                }
            });
            return;
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        let result = self.rotate_gated(config, "proactive", lane, deadline).await;
        if let Err(error) = &result {
            tracing::warn!(%error, "warp proactive rotation failed; keeping egress");
        }
        // Wrapper owns persist (accept no longer does):
        // outcomes survive success and error alike.
        let inner = self.inner.lock().await;
        self.persist(&inner.persisted);
    }

    /// One ensure-active decision under a short inner
    /// lock: serve the live egress, run proactive
    /// rotation (outside the lock), claim the
    /// single-flight initial build, or wait for it.
    async fn ensure_step(
        &self,
        config: &WarpConfig,
        count_request: bool,
        lane: &str,
        proactive_tried: &mut bool,
        allow_proactive: bool,
    ) -> EnsureStep {
        let mut inner = self.inner.lock().await;
        // Idle check BEFORE stamping last-used:
        // stamping first made the idle leg
        // `now - now > idle`, never true.
        let previous_used = inner.last_used_unix;
        // Mid-rotation, generations/persisted are
        // being replaced under the gate: dropping
        // stale/idle here would fight the accept.
        let rotating = self.rotation.try_lock().is_err();
        if !rotating {
            super::fresh::drop_stale_generations(&mut inner, config);
        }
        if !rotating
            && config.idle_minutes > 0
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
            // Proactive rotation runs OUTSIDE the
            // inner lock (gate-serialized, builds
            // lock-free); serve the egress it
            // leaves behind without re-checking
            // due-ness in this call.
            if allow_proactive
                && !*proactive_tried
                && config.proactive()
                && Self::proactive_due(&inner, config, lane)
            {
                *proactive_tried = true;
                EnsureStep::Proactive
            } else {
                if count_request {
                    inner.persisted.requests += 1;
                    // Per-/64 served tracking (spent-block
                    // ledger): how much this quota unit
                    // served, provider+model scoped.
                    if let Some(active) = &inner.active
                        && !active.trace.ip.is_empty()
                    {
                        let key = scoped_key(lane, &egress_key(&active.trace.ip));
                        *inner.persisted.egress_served.entry(key).or_default() += 1;
                    }
                }
                match inner.active.as_mut() {
                    Some(active) => {
                        if count_request {
                            active.turns += 1;
                        }
                        EnsureStep::Serve(active.port)
                    }
                    None => EnsureStep::Wait,
                }
            }
        } else if inner.building_slots.contains(&usize::MAX) {
            EnsureStep::Wait
        } else {
            inner.building_slots.insert(usize::MAX);
            let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
            let index = inner.persisted.pool_index % pool;
            inner.building_slots.insert(index);
            EnsureStep::Build(index)
        }
    }

    pub(super) async fn ensure_active_counted(
        self: &Arc<Self>,
        config: &WarpConfig,
        count_request: bool,
        lane: &str,
        allow_proactive: bool,
    ) -> anyhow::Result<u16> {
        self.reload_persisted_if_idle().await;
        // Single-flight build OUTSIDE the lock: concurrent
        // first requests wait for the one builder instead of
        // racing duplicate sessions on one registration.
        let mut proactive_tried = false;
        for _ in 0..600 {
            let step = self
                .ensure_step(
                    config,
                    count_request,
                    lane,
                    &mut proactive_tried,
                    allow_proactive,
                )
                .await;
            let build_index = match step {
                EnsureStep::Serve(port) => return Ok(port),
                EnsureStep::Wait => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
                EnsureStep::Proactive => {
                    self.rotate_proactive(config, lane).await;
                    continue;
                }
                EnsureStep::Build(index) => index,
            };
            let built = self.build_initial(config, build_index, lane).await;
            let mut inner = self.inner.lock().await;
            inner.building_slots.remove(&usize::MAX);
            inner.building_slots.remove(&build_index);
            let generation = match built {
                Ok(generation) => generation,
                Err(error) => {
                    inner.last_error = format!("{error:#}");
                    return Err(error);
                }
            };
            inner.last_error.clear();
            let mut installed = false;
            if inner.active.is_none() {
                installed = true;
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
            let port = active.port;
            drop(inner);
            if installed {
                self.prewarm(config, lane);
            }
            return Ok(port);
        }
        bail!("warp generation build timed out (fail-closed)")
    }

    /// Initial generation: prefer registered slots
    /// (no API call, cooldown-proof); a failed or
    /// exact-burnt build resamples the next slot.
    async fn build_initial(
        self: &Arc<Self>,
        config: &WarpConfig,
        build_index: usize,
        lane: &str,
    ) -> anyhow::Result<Generation> {
        // Partial pool usable: prefer registered slots
        // (no API call, cooldown-proof); only register
        // on demand when no slot exists yet. A failed
        // or exact-burnt initial build resamples the
        // next existing slot before failing closed.
        let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
        let slots = {
            let inner = self.inner.lock().await;
            self.ordered_slots(pool, build_index, &inner.persisted)
        };
        let mut built = Err(anyhow::anyhow!("warp no pool slot built"));
        for slot in slots {
            built = self.build(config, slot, config.sample_egress(), None).await;
            let Ok(generation) = &built else { continue };
            let rejected = config.sample_egress() && config.burnt_ledger() && {
                let inner = self.inner.lock().await;
                is_burnt_for(&inner.persisted, &generation.trace.ip, lane, now_unix())
            };
            if !rejected {
                break;
            }
            tracing::info!(egress = %super::masked_ip(&generation.trace.ip),
                "warp initial probe rejected exact burnt; resampling");
        }
        built
    }

    /// Cross-process reload: a CLI enable/set wrote
    /// config + pool + state.json after this server
    /// booted. When no generation is live, re-read
    /// persisted state so counters/last-egress/pool
    /// index match disk instead of boot-time zeros.
    async fn reload_persisted_if_idle(&self) {
        // Never clobber persisted state a rotation is
        // mutating (burn/country/slot outcomes) with
        // the on-disk copy mid-rotation.
        if self.rotation.try_lock().is_err() {
            return;
        }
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
        self.rotate_lane_deadline_reset(config, burn, reason, lane, remaining, (None, None))
            .await
    }

    /// [`Self::rotate_lane_deadline`] with the exact
    /// per-IP usage reset from the 429 that burnt the
    /// egress (`None` = provider nominal window).
    ///
    /// # Errors
    /// Rotation deadline elapsed or no fresh egress
    /// could be sampled/built (fail-closed).
    pub async fn rotate_lane_deadline_reset(
        self: &Arc<Self>,
        config: &WarpConfig,
        burn: bool,
        reason: &str,
        lane: &str,
        remaining: Option<std::time::Duration>,
        reset_epoch: (Option<i64>, Option<u64>),
    ) -> anyhow::Result<u16> {
        let (reset_unix, expected_epoch) = reset_epoch;
        // Hard rotation budget: 30s per rotation,
        // capped by the caller's remaining hop budget,
        // threaded through every build leg (registration,
        // connect, trace, pacing, cooldown reuse) — no
        // outer timeout cancelling a build mid-flight
        // and discarding the judged fallback.
        let budget = remaining
            .unwrap_or_else(|| std::time::Duration::from_secs(30))
            .min(std::time::Duration::from_secs(30));
        if budget.is_zero() {
            // Burn/outcomes already decided: persist
            // even when no rotation can run — unless a
            // rotation is already in flight, whose
            // egress/country state this burn would race.
            let Ok(_gate) = self.rotation.try_lock() else {
                bail!("warp rotation deadline exhausted (fail-closed, active kept)");
            };
            let mut inner = self.inner.lock().await;
            if burn && config.burnt_ledger() && epoch_matches_burn(&inner, expected_epoch) {
                Self::burn_current(&mut inner, config, lane, reset_unix);
            }
            self.persist(&inner.persisted);
            bail!("warp rotation deadline exhausted (fail-closed, active kept)");
        }
        let deadline = tokio::time::Instant::now() + budget;
        // Serialize rotations on the gate, bounded by
        // the same deadline: queueing behind another
        // rotation never outlives the hop budget, and
        // the inner lock stays free for status/quota/
        // epoch while this rotation builds.
        let _gate = tokio::time::timeout_at(deadline, self.rotation.lock())
            .await
            .map_err(|_| {
                anyhow::anyhow!(
                    "warp rotation timed out after {}s waiting for rotation gate (fail-closed, active kept)",
                    budget.as_secs()
                )
            })?;
        {
            let mut inner = self.inner.lock().await;
            // Burn-race guard: a parallel leg may have
            // rotated while this leg queued on the gate;
            // burning then would condemn the innocent
            // fresh egress for the old egress's 429.
            if burn && config.burnt_ledger() && epoch_matches_burn(&inner, expected_epoch) {
                Self::burn_current(&mut inner, config, lane, reset_unix);
            } else if burn && expected_epoch.is_some() {
                tracing::info!(
                    lane,
                    "warp burn skipped: egress already rotated by a parallel leg"
                );
            }
            // Single-flight by egress epoch: a parallel
            // leg already rotated this egress while we
            // queued — adopt its egress instead of
            // rotating again (10 concurrent 429s, one
            // rotation). Manual rotates pass no epoch.
            if expected_epoch.is_some()
                && !epoch_matches(&inner, expected_epoch)
                && let Some(active) = &inner.active
            {
                tracing::info!(lane, "warp rotation deduped: parallel leg already rotated");
                return Ok(active.port);
            }
        }
        let result = self.rotate_gated(config, reason, lane, deadline).await;
        // Persist on success AND error: burnt ledger +
        // slot outcomes must survive a failed rotation
        // (accept no longer persists).
        let inner = self.inner.lock().await;
        self.persist(&inner.persisted);
        result?;
        inner
            .active
            .as_ref()
            .map(|active| active.port)
            .ok_or_else(|| anyhow::anyhow!("warp active missing after rotate"))
    }
}

fn epoch_matches(inner: &Inner, expected_epoch: Option<u64>) -> bool {
    expected_epoch.is_none_or(|expected| super::fresh::epoch_of(inner) == expected)
}

/// Burn guard: unknown epoch never burns (parallel
/// first-hop legs with no snapshot must not condemn
/// the fresh egress a sibling just rotated to).
fn epoch_matches_burn(inner: &Inner, expected_epoch: Option<u64>) -> bool {
    expected_epoch.is_some_and(|expected| super::fresh::epoch_of(inner) == expected)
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

pub(super) fn load_persisted(data_dir: &Path) -> Persisted {
    std::fs::read(data_dir.join("warp/state.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Cross-process state lock (`state.lock`, create-new
/// spin, stale-steal after 10s). Best-effort: on
/// timeout the merge still runs, just unlocked.
struct StateLock(Option<PathBuf>);

impl StateLock {
    fn acquire(warp_dir: &Path) -> Self {
        let _ = std::fs::create_dir_all(warp_dir);
        let path = warp_dir.join("state.lock");
        for _ in 0..2000 {
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                use std::io::Write as _;
                let _ = writeln!(file, "{} {}", std::process::id(), now_unix());
                return Self(Some(path));
            }
            let owner = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| text.split_whitespace().next()?.parse::<u32>().ok());
            let dead = owner.is_some_and(|pid| {
                pid != std::process::id() && !std::path::Path::new(&format!("/proc/{pid}")).exists()
            });
            let stale = std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(60));
            if dead || stale {
                let _ = std::fs::remove_file(&path);
            } else {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        Self(None)
    }
}

impl Drop for StateLock {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Merge disk state into the snapshot about to be
/// written: burnt ledger union (latest expiry wins,
/// exact flag/reason follow the winning entry,
/// expired dropped so prunes are not resurrected),
/// served/counters/slot stats max, probes union.
/// Scalar last-egress fields stay with the writer.
pub(super) fn merge_persisted(into: &mut Persisted, disk: Persisted, now: i64) {
    for (key, expiry) in disk.burnt {
        if expiry <= now {
            continue;
        }
        let wins = into.burnt.get(&key).is_none_or(|own| expiry > *own);
        if wins {
            into.burnt.insert(key.clone(), expiry);
            if let Some(at) = disk.burnt_at.get(&key) {
                into.burnt_at.insert(key.clone(), *at);
            }
            if disk.burnt_exact.contains(&key) {
                into.burnt_exact.insert(key.clone());
            } else {
                into.burnt_exact.remove(&key);
            }
            if let Some(reason) = disk.burnt_reason.get(&key) {
                into.burnt_reason.insert(key.clone(), reason.clone());
            }
        }
    }
    into.burnt.retain(|_, expiry| *expiry > now);
    into.burnt_at.retain(|key, _| into.burnt.contains_key(key));
    into.burnt_exact.retain(|key| into.burnt.contains_key(key));
    into.burnt_reason
        .retain(|key, _| into.burnt.contains_key(key));
    for (key, served) in disk.egress_served {
        let own = into.egress_served.entry(key).or_default();
        *own = (*own).max(served);
    }
    // Bounded served map: keep the 256 hardest-worked.
    if into.egress_served.len() > 256 {
        let mut rows: Vec<(String, u64)> = into.egress_served.drain().collect();
        rows.sort_by_key(|(_, served)| std::cmp::Reverse(*served));
        into.egress_served = rows.into_iter().take(256).collect();
    }
    into.requests = into.requests.max(disk.requests);
    into.rotations = into.rotations.max(disk.rotations);
    into.reactive_rotations = into.reactive_rotations.max(disk.reactive_rotations);
    into.proactive_rotations = into.proactive_rotations.max(disk.proactive_rotations);
    for (slot, stats) in disk.slot_stats {
        let own = into.slot_stats.entry(slot).or_default();
        own.successes = own.successes.max(stats.successes);
        own.failures = own.failures.max(stats.failures);
        own.cooldown_until_unix = own.cooldown_until_unix.max(stats.cooldown_until_unix);
        if stats.last_outcome_unix > own.last_outcome_unix {
            own.latency_ewma_ms = stats.latency_ewma_ms;
            own.last_outcome_unix = stats.last_outcome_unix;
        }
    }
    for (endpoint, colo) in disk.endpoint_probes {
        into.endpoint_probes.entry(endpoint).or_insert(colo);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Persisted, Supervisor, deadline_capped, deadline_remaining, load_persisted,
        merge_persisted, now_unix,
    };
    use router_core::config_store::normalize_warp;
    use std::time::Duration;

    #[test]
    fn deadline_caps_leg_budgets() {
        // No deadline: leg budget unchanged. Threaded
        // deadline: leg budget is the smaller of its
        // own cap and the remaining rotation budget.
        assert_eq!(deadline_remaining(None), None);
        assert_eq!(
            deadline_capped(None, Duration::from_secs(10)),
            Duration::from_secs(10)
        );
        let soon = tokio::time::Instant::now() + Duration::from_millis(250);
        assert!(deadline_capped(Some(soon), Duration::from_secs(10)) <= Duration::from_millis(250));
        let later = tokio::time::Instant::now() + Duration::from_secs(60);
        assert_eq!(
            deadline_capped(Some(later), Duration::from_secs(10)),
            Duration::from_secs(10)
        );
        let past = tokio::time::Instant::now() - Duration::from_secs(1);
        assert_eq!(
            deadline_capped(Some(past), Duration::from_secs(10)),
            Duration::ZERO
        );
    }

    #[tokio::test]
    async fn status_answers_while_rotation_gate_held() {
        // Status-lock refactor: a rotation in flight
        // (gate held, builds lock-free) must not block
        // status/quota/epoch; status reports rotating.
        let dir = std::env::temp_dir().join(format!("warp-status-rotation-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let supervisor = Supervisor::new(&dir);
        let gate = supervisor.rotation.lock().await;
        let config = normalize_warp(None);
        let status = tokio::time::timeout(Duration::from_secs(2), supervisor.status(&config))
            .await
            .expect("status must not wait on rotation");
        assert_eq!(status["rotating"], true);
        assert_eq!(status["running"], false);
        let quota =
            tokio::time::timeout(Duration::from_secs(2), supervisor.quota_window("zen", 60))
                .await
                .expect("quota must not wait on rotation");
        assert_eq!(quota["windowSeconds"], 86_400);
        tokio::time::timeout(Duration::from_secs(2), supervisor.egress_epoch())
            .await
            .expect("epoch must not wait on rotation");
        // A second rotation queues on the gate only
        // until its own deadline, then fails closed
        // without burning the active egress.
        let started = tokio::time::Instant::now();
        let result = supervisor
            .rotate_lane_deadline(
                &config,
                true,
                "reactive",
                "zen",
                Some(Duration::from_millis(100)),
            )
            .await;
        assert!(result.is_err(), "gate wait bounded by deadline");
        assert!(started.elapsed() < Duration::from_secs(2));
        let status = supervisor.status(&config).await;
        assert_eq!(status["counters"]["burntEgresses"], 0);
        drop(gate);
        let status = supervisor.status(&config).await;
        assert_eq!(status["rotating"], false);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn merge_persisted_unions_burnt_latest_wins() {
        let mut own = Persisted::default();
        own.burnt
            .insert("provider:zen:model:m:quota64:a".into(), 2_000);
        own.requests = 5;
        let mut disk = Persisted::default();
        disk.burnt
            .insert("provider:zen:model:m:quota64:a".into(), 3_000);
        disk.burnt
            .insert("provider:kilo:model:k:quota64:b".into(), 2_500);
        disk.burnt
            .insert("provider:zen:model:m:quota64:old".into(), 500);
        disk.burnt_exact
            .insert("provider:zen:model:m:quota64:a".into());
        disk.burnt_reason
            .insert("provider:zen:model:m:quota64:a".into(), "quota-429".into());
        disk.egress_served
            .insert("provider:zen:model:m:quota64:a".into(), 7);
        disk.requests = 9;
        merge_persisted(&mut own, disk, 1_000);
        assert_eq!(own.burnt["provider:zen:model:m:quota64:a"], 3_000);
        assert!(own.burnt.contains_key("provider:kilo:model:k:quota64:b"));
        assert!(!own.burnt.contains_key("provider:zen:model:m:quota64:old"));
        assert!(own.burnt_exact.contains("provider:zen:model:m:quota64:a"));
        assert_eq!(
            own.burnt_reason["provider:zen:model:m:quota64:a"],
            "quota-429"
        );
        assert_eq!(own.egress_served["provider:zen:model:m:quota64:a"], 7);
        assert_eq!(own.requests, 9);
    }

    #[test]
    fn concurrent_persist_processes_do_not_lose_burns() {
        // Two supervisors = server + CLI processes:
        // concurrent persist must union burns, state
        // JSON always parseable (lock + merge + rename).
        let dir =
            std::env::temp_dir().join(format!("warp-race-{}-{}", std::process::id(), now_unix()));
        std::fs::create_dir_all(dir.join("warp")).unwrap();
        let expiry = now_unix() + 3_600;
        let mut handles = Vec::new();
        for index in 0..8 {
            let dir = dir.clone();
            handles.push(std::thread::spawn(move || {
                let supervisor = Supervisor::new(&dir);
                let mut persisted = Persisted::default();
                persisted
                    .burnt
                    .insert(format!("provider:zen:model:m:quota64:{index}"), expiry);
                supervisor.persist(&persisted);
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let loaded = load_persisted(&dir);
        assert_eq!(loaded.burnt.len(), 8);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
