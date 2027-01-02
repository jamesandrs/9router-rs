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
    /// Egress epoch assigned at accept/install (0 =
    /// unassigned candidate); Zen identity binds to it.
    pub(super) epoch: u64,
    pub(super) task: tokio::task::JoinHandle<()>,
}

impl Generation {
    /// Status mirror of a lane generation: same port /
    /// trace / epoch, dummy task — dropping the mirror
    /// never aborts the real lane tunnel.
    pub(super) fn mirror(&self) -> Self {
        Self {
            port: self.port,
            transport: self.transport,
            endpoint: self.endpoint,
            handshake_ms: self.handshake_ms,
            trace: self.trace.clone(),
            pool_index: self.pool_index,
            since_unix: self.since_unix,
            turns: self.turns,
            epoch: self.epoch,
            task: tokio::spawn(std::future::pending()),
        }
    }
}

/// Proven-200 record: egress quota unit + epoch + when
/// it last served a 200 for one model lane. A proven
/// egress is sticky until a 429/error on that lane;
/// proactive rotation never abandons it while clean.
#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ProvenRecord {
    pub(super) egress_key: String,
    pub(super) epoch: u64,
    pub(super) at_unix: i64,
}

impl Drop for Generation {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// Proven-200 per model lane (`zen:<model>` /
    /// `kilo:<model>`); absent on older state files.
    pub(super) proven: HashMap<String, ProvenRecord>,
}

pub(super) struct Inner {
    /// Status mirror of the last accepted generation.
    pub(super) active: Option<Generation>,
    /// Real per-lane generations (Zen/Kilo isolation:
    /// one lane's rotation never churns another lane's
    /// proven egress). Key = scope lane.
    pub(super) lane_actives: HashMap<String, Generation>,
    pub(super) spares: VecDeque<Generation>,
    /// Reactive hops served by bench promotion (no
    /// fresh registration paid); status/test evidence.
    pub(super) bench_promotions: u64,
    pub(super) persisted: Persisted,
    pub(super) last_used_unix: i64,
    pub(super) building_slots: std::collections::HashSet<usize>,
    /// When each building mark was claimed (unix secs).
    /// A mark older than every build budget is a leaked
    /// claim (cancelled/panicked builder) and is pruned
    /// instead of wedging ensure/rotation forever.
    pub(super) building_started_unix: HashMap<usize, i64>,
    /// Claim token per building slot: a guard only
    /// unmarks the claim it owns, never a slot that was
    /// pruned stale and reclaimed by a new builder.
    pub(super) building_tokens: HashMap<usize, u64>,
    pub(super) next_building_token: u64,
    /// Fingerprint of the config the live generations
    /// were built under; a CLI enable/set in another
    /// process changes stored config, so the server
    /// supervisor drops stale generations and rebuilds
    /// instead of reporting/serving the old shape.
    pub(super) config_fingerprint: String,
    /// Last ensure/build failure (status honesty).
    pub(super) last_error: String,
    /// Sequence assigned to each persisted snapshot
    /// at clone time under this lock: a later clone
    /// carries every mutation an earlier one saw, so
    /// persist writes may drop any snapshot whose
    /// sequence a newer write already covered
    /// (`spawn_blocking` completion order is not
    /// clone order).
    pub(super) next_persist_seq: u64,
}

/// Longest legitimate building claim: initial/prewarm
/// builds are deadline-bounded at 60s, rotations at
/// 30s; a mark older than this is leaked.
pub(super) const BUILDING_STALE_SECONDS: i64 = 90;
/// Initial-build hard budget threaded through every leg
/// (registration/connect/trace); waiters outwait it.
pub(super) const INITIAL_BUILD_SECONDS: u64 = 60;

impl Inner {
    /// Claim `slot`, returning its claim token, or
    /// `None` when another builder already owns it:
    /// an occupied claim is never stolen/overwritten
    /// (the owner's guard would then unmark by a stale
    /// token while two builds race one registration).
    /// Callers handle `None` (wait / pick another slot /
    /// skip), never assume the claim landed.
    /// Clone persisted state with its ordering
    /// sequence (call under the inner lock, persist
    /// after dropping it via
    /// `Supervisor::persist_snapshot`).
    pub(super) fn persist_snapshot(&mut self) -> (u64, Persisted) {
        self.next_persist_seq += 1;
        (self.next_persist_seq, self.persisted.clone())
    }

    /// Apply a cross-process reload loaded outside
    /// the lock: only when idle and persisted state
    /// is byte-identical to the pre-load capture —
    /// any mutation during the load (rotation burn,
    /// ensure counters) wins over the stale disk copy.
    pub(super) fn apply_reloaded(&mut self, before: &Persisted, loaded: Persisted) -> bool {
        if self.active.is_some() || self.persisted != *before {
            return false;
        }
        self.persisted = loaded;
        true
    }

    pub(super) fn mark_building(&mut self, slot: usize) -> Option<u64> {
        if self.building_slots.contains(&slot) {
            return None;
        }
        self.next_building_token = self.next_building_token.wrapping_add(1).max(1);
        let token = self.next_building_token;
        self.building_slots.insert(slot);
        self.building_started_unix.insert(slot, now_unix());
        self.building_tokens.insert(slot, token);
        Some(token)
    }

    pub(super) fn unmark_building(&mut self, slot: usize) {
        self.building_slots.remove(&slot);
        self.building_started_unix.remove(&slot);
        self.building_tokens.remove(&slot);
    }

    /// Unmark only when `token` still owns the claim.
    pub(super) fn unmark_building_token(&mut self, slot: usize, token: u64) {
        if self.building_tokens.get(&slot) == Some(&token) {
            self.unmark_building(slot);
        }
    }

    /// Drop leaked building claims (builder cancelled or
    /// panicked before unmarking, or a mark with no claim
    /// stamp): the P0 wedge — the initial-build sentinel
    /// `usize::MAX` otherwise blocks every ensure for the
    /// life of the process. Returns how many were pruned.
    pub(super) fn prune_stale_building(&mut self, now: i64) -> usize {
        let stale: Vec<usize> = self
            .building_slots
            .iter()
            .copied()
            .filter(|slot| {
                self.building_started_unix
                    .get(slot)
                    .is_none_or(|started| now - started > BUILDING_STALE_SECONDS)
            })
            .collect();
        for slot in &stale {
            self.unmark_building(*slot);
        }
        if !stale.is_empty() {
            tracing::warn!(?stale, "warp pruned stale building claims (leaked builder)");
        }
        stale.len()
    }

    /// Health self-check: a generation whose SOCKS serve
    /// task finished has a dead port; serving it 502s
    /// every dial until rotation. Drop dead active/spares
    /// so ensure rebuilds / bench refills.
    pub(super) fn drop_dead_generations(&mut self) {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.task.is_finished())
        {
            tracing::warn!("warp active tunnel task ended; rebuilding egress");
            self.active = None;
            self.last_error = "warp tunnel task ended; rebuilding".to_string();
        }
        self.spares.retain(|spare| !spare.task.is_finished());
        self.lane_actives
            .retain(|_, active| !active.task.is_finished());
    }

    /// Generation key for a scope lane: provider lane
    /// (`zen:model` -> `zen`, `kilo:model` -> `kilo`,
    /// custom `source:model` -> `source`). Burnt/proven
    /// stay model-scoped; the tunnel is per provider
    /// lane, so Zen rotation never churns Kilo (and
    /// ensure/rotate scope spellings cannot split one
    /// lane into two generations).
    pub(super) fn lane_key(lane: &str) -> &str {
        lane.split(':').next().unwrap_or(lane)
    }

    /// This lane's live generation (global mirror only
    /// for the empty/manual lane).
    pub(super) fn lane_generation(&self, lane: &str) -> Option<&Generation> {
        if lane.is_empty() {
            self.active.as_ref()
        } else {
            self.lane_actives.get(Self::lane_key(lane))
        }
    }

    /// Proven-200 sticky check: recorded proven egress
    /// is this lane's current egress and not burnt.
    pub(super) fn proven_sticky(&self, lane: &str) -> bool {
        let Some(active) = self.lane_generation(lane) else {
            return false;
        };
        if active.trace.ip.is_empty()
            || is_burnt_for(&self.persisted, &active.trace.ip, lane, now_unix())
        {
            return false;
        }
        self.persisted.proven.get(lane).is_some_and(|proven| {
            proven.egress_key == egress_key(&active.trace.ip) && proven.epoch == active.epoch
        })
    }
}

/// RAII release for building marks: drop (cancel, panic,
/// early return) spawns the unmark instead of leaking
/// the slot/sentinel. Explicit completion unmarks under
/// the caller's lock and disarms.
pub(super) struct SlotGuard {
    supervisor: Arc<Supervisor>,
    slots: Vec<(usize, u64)>,
    armed: bool,
}

impl SlotGuard {
    pub(super) fn new(supervisor: Arc<Supervisor>, slots: Vec<(usize, u64)>) -> Self {
        Self {
            supervisor,
            slots,
            armed: true,
        }
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }

    /// Explicit completion: unmark only claims this
    /// guard still owns, then disarm.
    pub(super) async fn release(&mut self, inner: &tokio::sync::Mutex<Inner>) {
        {
            let mut inner = inner.lock().await;
            for (slot, token) in &self.slots {
                inner.unmark_building_token(*slot, *token);
            }
        }
        self.disarm();
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if !self.armed || self.slots.is_empty() {
            return;
        }
        let supervisor = Arc::clone(&self.supervisor);
        let slots = std::mem::take(&mut self.slots);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let mut inner = supervisor.inner.lock().await;
                for (slot, token) in slots {
                    inner.unmark_building_token(slot, token);
                }
            });
        }
    }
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
    pub(super) rotation: Arc<tokio::sync::Mutex<()>>,
    pub(super) semaphore: Arc<tokio::sync::Semaphore>,
    /// Endpoint probe cache (endpoint -> colo) +
    /// burnt colos, mirrored out of persisted state so
    /// build ordering can read it without the inner
    /// lock (anycast scan: prefer probed non-burnt /
    /// target-country endpoints).
    pub(super) probes: Mutex<ProbeCache>,
    /// Highest snapshot sequence written to disk;
    /// serializes snapshot writes in the blocking
    /// pool so a stale snapshot never overwrites a
    /// newer one. Held only inside `spawn_blocking`.
    pub(super) persist_gate: Arc<Mutex<u64>>,
    /// Test-only scripted egress queue: builds pop the
    /// next queued generation instead of registering /
    /// dialing Warp (deterministic rotation E2E).
    pub(super) scripted: Mutex<Option<VecDeque<Generation>>>,
}

#[derive(Default)]
pub(super) struct ProbeCache {
    pub(super) map: HashMap<String, String>,
}

/// Ensure-active decision (see `ensure_step`).
enum EnsureStep {
    Serve(u16),
    Proactive,
    /// Lane egress burnt for this model: rotate before
    /// dialing, never waste a dial on a known-burnt /64.
    RotateBurnt,
    Build(usize, Vec<(usize, u64)>),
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
                lane_actives: HashMap::new(),
                bench_promotions: 0,
                spares: VecDeque::new(),
                persisted,
                last_used_unix: 0,
                building_slots: std::collections::HashSet::new(),
                building_started_unix: HashMap::new(),
                building_tokens: HashMap::new(),
                next_building_token: 0,
                config_fingerprint: String::new(),
                last_error: String::new(),
                next_persist_seq: 0,
            }),
            rotation: Arc::new(tokio::sync::Mutex::new(())),
            semaphore: Arc::new(tokio::sync::Semaphore::new(1024)),
            persist_gate: Arc::new(Mutex::new(0)),
            scripted: Mutex::new(None),
        })
    }

    /// Scripted supervisor for rotation E2E: queued
    /// `(socks_port, egress_ip)` generations are consumed
    /// in order by initial build / fresh / pooled builds;
    /// spares are pre-benched. No registration, no Warp
    /// dial, no prewarm, no rotation pacing.
    #[cfg(test)]
    pub(crate) fn scripted(
        data_dir: &Path,
        queue: Vec<(u16, String)>,
        spares: Vec<(u16, String)>,
    ) -> Arc<Self> {
        let supervisor = Self::new(data_dir);
        let generation = |index: usize, (port, ip): (u16, String)| Generation {
            port,
            transport: "h3",
            endpoint: "162.159.197.1:443".parse().expect("endpoint"),
            handshake_ms: 10,
            trace: Trace {
                ip,
                warp_on: true,
                country: "ID".to_string(),
                colo: "SIN".to_string(),
            },
            pool_index: index,
            since_unix: now_unix(),
            turns: 0,
            epoch: u64::try_from(index + 1).unwrap_or(1),
            task: tokio::spawn(std::future::pending()),
        };
        *supervisor
            .scripted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(
            queue
                .into_iter()
                .enumerate()
                .map(|(index, item)| generation(index, item))
                .collect(),
        );
        if !spares.is_empty() {
            let spares: VecDeque<Generation> = spares
                .into_iter()
                .enumerate()
                .map(|(index, item)| generation(100 + index, item))
                .collect();
            // Blocking lock is safe here: fresh supervisor,
            // no other holder exists yet.
            if let Ok(mut inner) = supervisor.inner.try_lock() {
                inner.spares = spares;
            }
        }
        supervisor
    }

    pub(crate) fn is_scripted(&self) -> bool {
        self.scripted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    /// Next scripted generation, if scripted mode is on.
    pub(super) fn next_scripted(&self) -> Option<anyhow::Result<Generation>> {
        let mut guard = self
            .scripted
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_mut().map(|queue| {
            queue
                .pop_front()
                .ok_or_else(|| anyhow::anyhow!("scripted warp egress queue exhausted"))
        })
    }

    /// Record a proven 200 for `lane` on its current
    /// egress: sticky until that lane sees 429/error.
    pub(crate) async fn record_proven(&self, lane: &str) {
        let snapshot = {
            let mut inner = self.inner.lock().await;
            let Some((ip, epoch)) = inner
                .lane_generation(lane)
                .or(inner.active.as_ref())
                .map(|active| (active.trace.ip.clone(), active.epoch))
            else {
                return;
            };
            if ip.is_empty() {
                return;
            }
            inner.persisted.proven.insert(
                lane.to_string(),
                ProvenRecord {
                    egress_key: egress_key(&ip),
                    epoch,
                    at_unix: now_unix(),
                },
            );
            inner.persist_snapshot()
        };
        self.persist_snapshot(snapshot).await;
    }

    /// Atomic (port, epoch) for one lane's generation.
    pub(crate) async fn lane_snapshot(&self, lane: &str) -> Option<(u16, u64)> {
        let inner = self.inner.lock().await;
        inner
            .lane_generation(lane)
            .map(|active| (active.port, active.epoch))
    }

    /// Bench promotions so far (reactive hops that paid
    /// no fresh registration).
    #[cfg(test)]
    pub(crate) async fn bench_promotions(&self) -> u64 {
        self.inner.lock().await.bench_promotions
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

    /// Persist a snapshot off the async workers and
    /// WITHOUT the inner lock held: state-lock spin
    /// (up to ~2s), disk re-read/merge and pretty
    /// write are blocking IO — on a 2-worker phone
    /// runtime they stalled every dashboard/API call
    /// queued behind them (app lag). Callers clone
    /// under the lock, drop it, then await this.
    pub(super) async fn persist_snapshot(&self, snapshot: (u64, Persisted)) {
        let (seq, persisted) = snapshot;
        let data_dir = self.data_dir.clone();
        let gate = Arc::clone(&self.persist_gate);
        let _ = tokio::task::spawn_blocking(move || {
            // Ordering gate: writes serialize here and
            // a snapshot a newer write already covered
            // is dropped whole (its state is a subset:
            // clones serialize under the inner lock).
            let mut written = gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if seq <= *written {
                return;
            }
            Self::persist_to(&data_dir, &persisted);
            *written = seq;
        })
        .await;
    }

    #[cfg(test)]
    pub(super) fn persist(&self, persisted: &Persisted) {
        Self::persist_to(&self.data_dir, persisted);
    }

    fn persist_to(data_dir: &Path, persisted: &Persisted) {
        // Never silent: a lost state write loses burnt/
        // slot outcomes across restart. Multi-process
        // (server + CLI rotate/status): take the state
        // lock, re-read disk, merge the spent-block
        // ledger before writing — whole-file overwrite
        // let the older process erase burns the other
        // recorded (pi-bansos ledger merge).
        let _lock = StateLock::acquire(&data_dir.join("warp"));
        let mut merged = persisted.clone();
        merge_persisted(&mut merged, load_persisted(data_dir), now_unix());
        let result = serde_json::to_vec_pretty(&merged)
            .map_err(anyhow::Error::from)
            .and_then(|body| register::write_private(&data_dir.join("warp/state.json"), &body));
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
                    let inner_supervisor = Arc::clone(&supervisor);
                    let _ = tokio::spawn(async move {
                        inner_supervisor
                            .rotate_gated(&config, "proactive", &lane, deadline)
                            .await
                    })
                    .await;
                    let snapshot = supervisor.inner.lock().await.persist_snapshot();
                    supervisor.persist_snapshot(snapshot).await;
                }
            });
            return;
        };
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        let supervisor = Arc::clone(self);
        let config_owned = config.clone();
        let lane_owned = lane.to_string();
        let result = tokio::spawn(async move {
            supervisor
                .rotate_gated(&config_owned, "proactive", &lane_owned, deadline)
                .await
        })
        .await
        .map_err(|join_error| anyhow::anyhow!("warp proactive rotation panicked: {join_error}"))
        .and_then(|result| result);
        if let Err(error) = &result {
            tracing::warn!(%error, "warp proactive rotation failed; keeping egress");
        }
        // Wrapper owns persist (accept no longer does):
        // outcomes survive success and error alike.
        let snapshot = self.inner.lock().await.persist_snapshot();
        self.persist_snapshot(snapshot).await;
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
        // Wedge recovery on every ensure: leaked building
        // claims prune, dead tunnels drop for rebuild.
        inner.prune_stale_building(now_unix());
        inner.drop_dead_generations();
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
            inner.lane_actives.clear();
            inner.spares.clear();
        }
        inner.last_used_unix = now_unix();
        // Burnt-for-this-model lane egress: hop before
        // dialing (reactive rotation in the caller),
        // never redial a known-burnt /64.
        if config.burnt_ledger()
            && inner.lane_generation(lane).is_some_and(|active| {
                is_burnt_for(&inner.persisted, &active.trace.ip, lane, now_unix())
            })
        {
            return EnsureStep::RotateBurnt;
        }
        if inner.lane_generation(lane).is_some() {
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
                    if let Some(active) = inner.lane_generation(lane)
                        && !active.trace.ip.is_empty()
                    {
                        let key = scoped_key(lane, &egress_key(&active.trace.ip));
                        *inner.persisted.egress_served.entry(key).or_default() += 1;
                    }
                }
                let active = if lane.is_empty() {
                    inner.active.as_mut()
                } else {
                    inner.lane_actives.get_mut(Inner::lane_key(lane))
                };
                match active {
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
            // Preferred index may already be building
            // (prewarm/rotation): claim the next free
            // pool index instead of stealing it. Every
            // pool slot occupied: wait WITHOUT claiming
            // the sentinel (a claimed-then-waiting
            // sentinel would wedge every ensure).
            let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
            let preferred = inner.persisted.pool_index % pool;
            let Some(index) = (0..pool)
                .map(|offset| (preferred + offset) % pool)
                .find(|slot| !inner.building_slots.contains(slot))
            else {
                return EnsureStep::Wait;
            };
            // Both were just checked free under this
            // lock; still handle refusal without ever
            // unmarking a claim this step does not own.
            let Some(sentinel) = inner.mark_building(usize::MAX) else {
                return EnsureStep::Wait;
            };
            let Some(claim) = inner.mark_building(index) else {
                inner.unmark_building_token(usize::MAX, sentinel);
                return EnsureStep::Wait;
            };
            EnsureStep::Build(index, vec![(usize::MAX, sentinel), (index, claim)])
        }
    }

    pub(super) async fn ensure_active_counted(
        self: &Arc<Self>,
        config: &WarpConfig,
        count_request: bool,
        lane: &str,
        allow_proactive: bool,
    ) -> anyhow::Result<u16> {
        // Waiters outwait one full initial-build budget
        // plus margin; a builder past that is pruned as
        // stale and stolen, never waited on forever.
        self.ensure_active_waiter(
            config,
            count_request,
            lane,
            allow_proactive,
            std::time::Duration::from_secs(INITIAL_BUILD_SECONDS + 30),
        )
        .await
    }

    /// [`Self::ensure_active_counted`] under a hard
    /// waiter deadline: every leg (persisted reload,
    /// inner-lock wait, proactive rotation, poll sleep,
    /// and the builder's own join + panic unmark) is
    /// capped by the same deadline, so a waiter can
    /// never hang for iterations x per-leg timeouts.
    pub(super) async fn ensure_active_waiter(
        self: &Arc<Self>,
        config: &WarpConfig,
        count_request: bool,
        lane: &str,
        allow_proactive: bool,
        waiter: std::time::Duration,
    ) -> anyhow::Result<u16> {
        let deadline = tokio::time::Instant::now() + waiter;
        let _ = tokio::time::timeout_at(deadline, self.reload_persisted_if_idle()).await;
        // Single-flight build OUTSIDE the lock: concurrent
        // first requests wait for the one builder instead of
        // racing duplicate sessions on one registration.
        let mut proactive_tried = false;
        let mut burnt_rotations = 0usize;
        loop {
            if tokio::time::Instant::now() >= deadline {
                bail!("warp generation build timed out (fail-closed)");
            }
            let step_deadline =
                deadline.min(tokio::time::Instant::now() + std::time::Duration::from_secs(5));
            let step = match tokio::time::timeout_at(
                step_deadline,
                self.ensure_step(
                    config,
                    count_request,
                    lane,
                    &mut proactive_tried,
                    allow_proactive,
                ),
            )
            .await
            {
                Ok(step) => step,
                // Inner lock held past any short section
                // (persist/state-lock stall): wait bounded
                // instead of hanging this request on it.
                Err(_) => EnsureStep::Wait,
            };
            let (build_index, claims) = match step {
                EnsureStep::Serve(port) => return Ok(port),
                EnsureStep::Wait => {
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    tokio::time::sleep(remaining.min(std::time::Duration::from_millis(100))).await;
                    continue;
                }
                EnsureStep::Proactive => {
                    let _ = tokio::time::timeout_at(deadline, self.rotate_proactive(config, lane))
                        .await;
                    continue;
                }
                EnsureStep::RotateBurnt => {
                    burnt_rotations += 1;
                    if burnt_rotations > 3 {
                        bail!(
                            "warp lane egress burnt for this model; rotation exhausted (fail-closed)"
                        );
                    }
                    let epoch = self.lane_snapshot(lane).await.map(|(_, epoch)| epoch);
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    self.rotate_lane_deadline_reset(
                        config,
                        false,
                        "reactive",
                        lane,
                        Some(remaining.min(std::time::Duration::from_secs(30))),
                        (None, epoch),
                    )
                    .await
                    .map_err(|error| {
                        anyhow::anyhow!(
                            "warp lane egress burnt for this model; pre-dial rotation failed: {error:#}"
                        )
                    })?;
                    continue;
                }
                EnsureStep::Build(index, claims) => (index, claims),
            };
            // Spawned build+install: caller cancellation
            // (client disconnect) or a build panic cannot
            // leak the sentinel — the task owns the guard,
            // installs on success, and a panic surfaces as
            // a named fail-closed error for this request
            // while the next ensure retries clean.
            let supervisor = Arc::clone(self);
            let config_owned = config.clone();
            let lane_owned = lane.to_string();
            let panic_claims = claims.clone();
            let build = tokio::spawn(async move {
                supervisor
                    .build_and_install(
                        &config_owned,
                        build_index,
                        claims,
                        &lane_owned,
                        count_request,
                    )
                    .await
            });
            return self.join_initial_build(deadline, build, panic_claims).await;
        }
    }

    /// Join the spawned initial build under the waiter
    /// deadline: a build (or its install inner-lock
    /// wait) outliving the deadline fails THIS waiter
    /// closed at the deadline — the spawned task is
    /// detached, keeps its slot guard, and may still
    /// install for the next caller; its claims are
    /// never unmarked from here. A build panic unmarks
    /// the claims, with that inner-lock wait capped by
    /// the same deadline (the panicked task's guard
    /// drop is the backstop unmark).
    async fn join_initial_build(
        &self,
        deadline: tokio::time::Instant,
        build: tokio::task::JoinHandle<anyhow::Result<u16>>,
        panic_claims: Vec<(usize, u64)>,
    ) -> anyhow::Result<u16> {
        let joined = tokio::time::timeout_at(deadline, build)
            .await
            .map_err(|_| anyhow::anyhow!("warp generation build timed out (fail-closed)"))?;
        match joined {
            Ok(result) => result,
            Err(join_error) => {
                if let Ok(mut inner) = tokio::time::timeout_at(deadline, self.inner.lock()).await {
                    for (slot, token) in panic_claims {
                        inner.unmark_building_token(slot, token);
                    }
                    inner.last_error = format!("warp initial build panicked: {join_error}");
                }
                Err(anyhow::anyhow!(
                    "warp initial build panicked (fail-closed): {join_error}"
                ))
            }
        }
    }

    /// Build + install one initial generation under the
    /// sentinel guard and the hard initial-build budget.
    async fn build_and_install(
        self: &Arc<Self>,
        config: &WarpConfig,
        build_index: usize,
        claims: Vec<(usize, u64)>,
        lane: &str,
        count_request: bool,
    ) -> anyhow::Result<u16> {
        let mut guard = SlotGuard::new(Arc::clone(self), claims.clone());
        let deadline =
            tokio::time::Instant::now() + std::time::Duration::from_secs(INITIAL_BUILD_SECONDS);
        let built = self
            .build_initial(config, build_index, lane, deadline)
            .await;
        let mut inner = self.inner.lock().await;
        for (slot, token) in &claims {
            inner.unmark_building_token(*slot, *token);
        }
        guard.disarm();
        let generation = match built {
            Ok(generation) => generation,
            Err(error) => {
                inner.last_error = format!("{error:#}");
                return Err(error);
            }
        };
        inner.last_error.clear();
        let mut installed = false;
        let mut persist_snapshot = None;
        let lane_missing = inner.lane_generation(lane).is_none();
        if lane_missing {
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
            let mut generation = generation;
            if generation.epoch == 0 {
                generation.epoch = super::fresh::epoch_of(&inner).max(1);
            }
            inner.persisted.proven.remove(lane);
            persist_snapshot = Some(inner.persist_snapshot());
            if lane.is_empty() {
                inner.active = Some(generation);
            } else {
                inner.active = Some(generation.mirror());
                inner
                    .lane_actives
                    .insert(Inner::lane_key(lane).to_string(), generation);
            }
        }
        if count_request {
            inner.persisted.requests += 1;
        }
        let active = if lane.is_empty() {
            inner.active.as_mut()
        } else {
            inner.lane_actives.get_mut(Inner::lane_key(lane))
        }
        .ok_or_else(|| anyhow::anyhow!("warp active missing (fail-closed)"))?;
        if count_request {
            active.turns += 1;
        }
        let port = active.port;
        drop(inner);
        if let Some(snapshot) = persist_snapshot {
            self.persist_snapshot(snapshot).await;
        }
        if installed {
            self.prewarm(config, lane);
        }
        Ok(port)
    }

    /// Initial generation: prefer registered slots
    /// (no API call, cooldown-proof); a failed or
    /// exact-burnt build resamples the next slot.
    async fn build_initial(
        self: &Arc<Self>,
        config: &WarpConfig,
        build_index: usize,
        lane: &str,
        deadline: tokio::time::Instant,
    ) -> anyhow::Result<Generation> {
        // Partial pool usable: prefer registered slots
        // (no API call, cooldown-proof); only register
        // on demand when no slot exists yet. A failed
        // or exact-burnt initial build resamples the
        // next existing slot before failing closed.
        let pool = usize::try_from(config.pool_size).unwrap_or(8).clamp(1, 16);
        let slots = if self.is_scripted() {
            vec![build_index; 8]
        } else {
            let inner = self.inner.lock().await;
            self.ordered_slots(pool, build_index, &inner.persisted)
        };
        let mut built = Err(anyhow::anyhow!("warp no pool slot built"));
        for slot in slots {
            if deadline_remaining(Some(deadline)).is_some_and(|left| left.is_zero()) {
                break;
            }
            built = self
                .build(config, slot, config.sample_egress(), Some(deadline))
                .await;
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
            built = Err(anyhow::anyhow!(
                "warp lane egress burnt for this model; every sampled egress burnt (fail-closed)"
            ));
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
        // the on-disk copy mid-rotation. The try-lock
        // guard must be HELD across the load: a dropped
        // guard let a rotation start, mutate, and then
        // be overwritten by the stale loaded copy.
        let Ok(_gate) = self.rotation.try_lock() else {
            return;
        };
        // Capture pre-load state under the inner lock;
        // disk read off the async workers and outside
        // the lock (lag: sync IO under the lock
        // stalled status/ensure behind it).
        let before = {
            let Ok(inner) =
                tokio::time::timeout(std::time::Duration::from_secs(2), self.inner.lock()).await
            else {
                return;
            };
            if inner.active.is_some() {
                return;
            }
            inner.persisted.clone()
        };
        let data_dir = self.data_dir.clone();
        let Ok(loaded) = tokio::task::spawn_blocking(move || load_persisted(&data_dir)).await
        else {
            return;
        };
        let Ok(mut inner) =
            tokio::time::timeout(std::time::Duration::from_secs(2), self.inner.lock()).await
        else {
            return;
        };
        // Generation check under the lock: any mutation
        // during the load wins over the disk copy.
        inner.apply_reloaded(&before, loaded);
    }

    fn proactive_due(inner: &Inner, config: &WarpConfig, lane: &str) -> bool {
        let Some(active) = inner.lane_generation(lane) else {
            return false;
        };
        let now = now_unix();
        if config.burnt_ledger() && is_burnt_for(&inner.persisted, &active.trace.ip, lane, now) {
            return true;
        }
        // Proven-200 sticky (Jayden): proactive opt-in
        // never abandons a clean proven egress before a
        // 429/error on this lane.
        if inner.proven_sticky(lane) {
            return false;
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
            if burn && config.burnt_ledger() && epoch_matches_burn(&inner, lane, expected_epoch) {
                Self::burn_current(&mut inner, config, lane, reset_unix);
            }
            let snapshot = inner.persist_snapshot();
            drop(inner);
            self.persist_snapshot(snapshot).await;
            bail!("warp rotation deadline exhausted (fail-closed, active kept)");
        }
        let deadline = tokio::time::Instant::now() + budget;
        // Serialize rotations on the gate, bounded by
        // the same deadline: queueing behind another
        // rotation never outlives the hop budget, and
        // the inner lock stays free for status/quota/
        // epoch while this rotation builds.
        let gate = tokio::time::timeout_at(deadline, Arc::clone(&self.rotation).lock_owned())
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
            if burn && config.burnt_ledger() && epoch_matches_burn(&inner, lane, expected_epoch) {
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
                && !epoch_matches(&inner, lane, expected_epoch)
                && let Some(active) = inner.lane_generation(lane).or(inner.active.as_ref())
            {
                tracing::info!(lane, "warp rotation deduped: parallel leg already rotated");
                return Ok(active.port);
            }
        }
        // Spawned under the gate: caller cancellation
        // cannot release the gate mid-rotation or skip
        // persist; a rotation panic is caught as a join
        // error, persist still runs, gate releases with
        // the task — never a permanently held gate.
        let supervisor = Arc::clone(self);
        let config_owned = config.clone();
        let reason_owned = reason.to_string();
        let lane_owned = lane.to_string();
        let lane_for_port = lane_owned.clone();
        let joined = tokio::spawn(async move {
            let _gate = gate;
            let inner_supervisor = Arc::clone(&supervisor);
            let result = tokio::spawn(async move {
                inner_supervisor
                    .rotate_gated(&config_owned, &reason_owned, &lane_owned, deadline)
                    .await
            })
            .await
            .map_err(|join_error| {
                anyhow::anyhow!("warp rotation panicked (fail-closed): {join_error}")
            })
            .and_then(|result| result);
            // Persist on success, error AND panic: burnt
            // ledger + slot outcomes must survive.
            let (snapshot, port) = {
                let mut inner = supervisor.inner.lock().await;
                (
                    // Sequence under the same lock hold
                    // as the port read; clone is the
                    // snapshot, port rides along.
                    inner.persist_snapshot(),
                    inner
                        .lane_generation(&lane_for_port)
                        .or(inner.active.as_ref())
                        .map(|active| active.port),
                )
            };
            supervisor.persist_snapshot(snapshot).await;
            result?;
            port.ok_or_else(|| anyhow::anyhow!("warp active missing after rotate"))
        })
        .await;
        match joined {
            Ok(result) => result,
            Err(join_error) => Err(anyhow::anyhow!(
                "warp rotation task panicked (fail-closed): {join_error}"
            )),
        }
    }
}

fn epoch_matches(inner: &Inner, lane: &str, expected_epoch: Option<u64>) -> bool {
    expected_epoch.is_none_or(|expected| lane_epoch(inner, lane) == expected)
}

/// Burn guard: unknown epoch never burns (parallel
/// first-hop legs with no snapshot must not condemn
/// the fresh egress a sibling just rotated to).
fn epoch_matches_burn(inner: &Inner, lane: &str, expected_epoch: Option<u64>) -> bool {
    expected_epoch.is_some_and(|expected| lane_epoch(inner, lane) == expected)
}

fn lane_epoch(inner: &Inner, lane: &str) -> u64 {
    inner
        .lane_generation(lane)
        .map_or_else(|| super::fresh::epoch_of(inner), |active| active.epoch)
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
        for _ in 0..400 {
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
        EnsureStep, Generation, Persisted, SlotGuard, Supervisor, deadline_capped,
        deadline_remaining, load_persisted, merge_persisted, now_unix,
    };
    use router_core::config_store::normalize_warp;
    use std::time::Duration;

    fn temp_supervisor(tag: &str) -> (std::path::PathBuf, std::sync::Arc<Supervisor>) {
        let dir =
            std::env::temp_dir().join(format!("warp-{tag}-{}-{}", std::process::id(), now_unix()));
        std::fs::create_dir_all(&dir).unwrap();
        let supervisor = Supervisor::new(&dir);
        (dir, supervisor)
    }

    #[tokio::test]
    async fn stale_initial_sentinel_is_stolen_not_wedged() {
        // P0: builder cancelled/panicked after claiming the
        // usize::MAX sentinel; every later request waited
        // 60s and 502ed forever. A stale claim must be
        // stolen by exactly one of many concurrent ensures.
        let (dir, supervisor) = temp_supervisor("stale-sentinel");
        {
            let mut inner = supervisor.inner.lock().await;
            inner.building_slots.insert(usize::MAX);
            inner.building_slots.insert(0);
            inner
                .building_started_unix
                .insert(usize::MAX, now_unix() - 3_600);
            inner.building_started_unix.insert(0, now_unix() - 3_600);
        }
        let config = normalize_warp(None);
        let mut builds = 0;
        let mut waits = 0;
        for _ in 0..32 {
            let mut tried = false;
            match supervisor
                .ensure_step(&config, true, "zen", &mut tried, true)
                .await
            {
                EnsureStep::Build(..) => builds += 1,
                EnsureStep::Wait => waits += 1,
                _ => panic!("stale sentinel must build or wait"),
            }
        }
        assert_eq!(builds, 1, "exactly one builder steals the stale claim");
        assert_eq!(waits, 31);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn dead_active_generation_rebuilds_instead_of_serving() {
        // SOCKS serve task finished (accept error): the
        // port is dead but active stayed Some forever.
        let (dir, supervisor) = temp_supervisor("dead-active");
        {
            let mut inner = supervisor.inner.lock().await;
            inner.active = Some(Generation {
                port: 9,
                transport: "h3",
                endpoint: "162.159.197.1:443".parse().unwrap(),
                handshake_ms: 1,
                trace: super::super::Trace::default(),
                pool_index: 0,
                since_unix: now_unix(),
                turns: 0,
                epoch: 0,
                task: tokio::spawn(async {}),
            });
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        let config = normalize_warp(None);
        let mut tried = false;
        let step = supervisor
            .ensure_step(&config, true, "zen", &mut tried, true)
            .await;
        assert!(
            matches!(step, EnsureStep::Build(..)),
            "dead tunnel rebuilds"
        );
        assert!(supervisor.inner.lock().await.active.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn mark_building_refuses_occupied_slot() {
        // A second builder must never steal/overwrite a
        // live claim (token + stamp stay the owner's);
        // only after the owner unmarks can it re-claim.
        let (dir, supervisor) = temp_supervisor("mark-occupied");
        let mut inner = supervisor.inner.lock().await;
        let first = inner.mark_building(3).expect("free slot claims");
        let stamp = inner.building_started_unix[&3];
        assert_eq!(inner.mark_building(3), None, "occupied slot refused");
        assert_eq!(inner.building_tokens[&3], first, "owner token intact");
        assert_eq!(inner.building_started_unix[&3], stamp);
        inner.unmark_building_token(3, first);
        let second = inner.mark_building(3).expect("released slot re-claims");
        assert_ne!(second, first);
        drop(inner);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn ensure_step_never_steals_occupied_index() {
        // Preferred pool index already building (prewarm/
        // rotation): the initial builder claims another
        // free index, leaving the occupant's token intact.
        // Every pool slot occupied: wait, and the sentinel
        // must not be claimed-then-leaked on that path.
        let (dir, supervisor) = temp_supervisor("ensure-occupied");
        let occupant = supervisor
            .inner
            .lock()
            .await
            .mark_building(0)
            .expect("occupant claims preferred index");
        let config = normalize_warp(None);
        let mut tried = false;
        let step = supervisor
            .ensure_step(&config, true, "zen", &mut tried, true)
            .await;
        match step {
            EnsureStep::Build(index, claims) => {
                assert_ne!(index, 0, "occupied index not stolen");
                assert!(claims.iter().all(|(slot, _)| *slot != 0));
                assert!(claims.iter().any(|(slot, _)| *slot == usize::MAX));
            }
            _ => panic!("free pool slot must build"),
        }
        assert_eq!(
            supervisor.inner.lock().await.building_tokens[&0],
            occupant,
            "occupant token intact"
        );
        std::fs::remove_dir_all(&dir).unwrap();

        let (dir, supervisor) = temp_supervisor("ensure-all-occupied");
        {
            let mut inner = supervisor.inner.lock().await;
            for slot in 0..8 {
                inner.mark_building(slot).expect("pool slot claims");
            }
        }
        let mut tried = false;
        let step = supervisor
            .ensure_step(&config, true, "zen", &mut tried, true)
            .await;
        assert!(matches!(step, EnsureStep::Wait), "all occupied waits");
        assert!(
            !supervisor
                .inner
                .lock()
                .await
                .building_slots
                .contains(&usize::MAX),
            "sentinel not leaked on the wait path"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn waiter_deadline_caps_build_join_and_panic_inner_lock() {
        // Builder leg: a build outliving the waiter
        // deadline fails this waiter closed at the
        // deadline (spawned build keeps its guard and
        // may still install for the next caller).
        let (dir, supervisor) = temp_supervisor("waiter-join");
        let started = tokio::time::Instant::now();
        let slow = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok(1_u16)
        });
        let result = supervisor
            .join_initial_build(
                tokio::time::Instant::now() + Duration::from_millis(50),
                slow,
                Vec::new(),
            )
            .await;
        assert!(result.is_err(), "join capped at waiter deadline");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        // Panic leg: unmarking under a held inner lock is
        // also deadline-capped, never an unbounded wait.
        let claim = supervisor
            .inner
            .lock()
            .await
            .mark_building(usize::MAX)
            .expect("sentinel claims");
        let held = supervisor.inner.lock().await;
        let panicked = tokio::spawn(async { panic!("build boom") });
        let started = tokio::time::Instant::now();
        let result = supervisor
            .join_initial_build(
                tokio::time::Instant::now() + Duration::from_millis(100),
                panicked,
                vec![(usize::MAX, claim)],
            )
            .await;
        assert!(result.is_err(), "panic surfaces fail-closed");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "inner-lock wait capped: {:?}",
            started.elapsed()
        );
        drop(held);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn slot_guard_drop_releases_mark_on_cancel_or_panic() {
        let (dir, supervisor) = temp_supervisor("slot-guard");
        let claims = {
            let mut inner = supervisor.inner.lock().await;
            vec![
                (3, inner.mark_building(3).expect("slot claims")),
                (
                    usize::MAX,
                    inner.mark_building(usize::MAX).expect("sentinel claims"),
                ),
            ]
        };
        let guard = SlotGuard::new(supervisor.clone(), claims);
        drop(guard);
        for _ in 0..50 {
            if supervisor.inner.lock().await.building_slots.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(supervisor.inner.lock().await.building_slots.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn slot_guard_drop_never_unmarks_a_reclaimed_slot() {
        // Stale claim pruned + slot reclaimed by a new
        // builder; the old guard dropping late must not
        // unmark the new builder's claim (token check).
        let (dir, supervisor) = temp_supervisor("slot-token");
        let old_token = supervisor
            .inner
            .lock()
            .await
            .mark_building(3)
            .expect("slot claims");
        let guard = SlotGuard::new(supervisor.clone(), vec![(3, old_token)]);
        {
            let mut inner = supervisor.inner.lock().await;
            inner.unmark_building(3);
            inner.mark_building(3).expect("slot re-claims");
        }
        drop(guard);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            supervisor.inner.lock().await.building_slots.contains(&3),
            "reclaimed slot stays marked"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn waiter_hard_deadline_bounds_ensure() {
        // Fresh sentinel held by another builder: the
        // waiter fails closed at its hard deadline, not
        // after 900 x (5s lock timeout + sleep).
        let (dir, supervisor) = temp_supervisor("waiter-deadline");
        supervisor
            .inner
            .lock()
            .await
            .mark_building(usize::MAX)
            .expect("sentinel claims");
        let config = normalize_warp(None);
        let started = tokio::time::Instant::now();
        let result = supervisor
            .ensure_active_waiter(&config, false, "zen", true, Duration::from_millis(300))
            .await;
        assert!(result.is_err(), "waiter deadline fails closed");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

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

    #[tokio::test]
    async fn status_is_read_only_never_triggers_build() {
        // Device log: "warp status ensure-active failed
        // generation build timed out fail-closed" —
        // status spawned a build. Status is a read:
        // enabled + no active generation reports
        // running/building false and claims nothing;
        // builds start on request/rotate only.
        let (dir, supervisor) = temp_supervisor("status-read-only");
        let mut config = normalize_warp(None);
        config.enabled = true;
        for probe in [true, false] {
            let status = tokio::time::timeout(
                Duration::from_secs(2),
                supervisor.status_probe(&config, probe),
            )
            .await
            .expect("status must answer immediately");
            assert_eq!(status["running"], false);
            assert_eq!(status["building"], false);
        }
        // Give any (buggy) spawned build a chance to claim.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let inner = supervisor.inner.lock().await;
        assert!(inner.active.is_none());
        assert!(inner.building_slots.is_empty(), "status claimed a build");
        drop(inner);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn status_lock_timeout_reports_unknown_not_guessed() {
        // Wedged inner holder: the bounded status read
        // answers from persisted state, but live
        // running/building are unknown there — never
        // guessed from `enabled`/persisted emptiness.
        let (dir, supervisor) = temp_supervisor("status-lock-timeout");
        let mut config = normalize_warp(None);
        config.enabled = true;
        let held = supervisor.inner.lock().await;
        let status = tokio::time::timeout(
            Duration::from_secs(2),
            supervisor.status_probe(&config, true),
        )
        .await
        .expect("status must not hang on a wedged holder");
        assert_eq!(status["degraded"], true, "{status}");
        assert!(status["running"].is_null(), "{status}");
        assert!(status["building"].is_null(), "{status}");
        assert!(
            status["lastError"]
                .as_str()
                .is_some_and(|error| error.contains("unknown")),
            "{status}"
        );
        drop(held);
        // Lock free again: live fields are booleans and
        // the snapshot is no longer degraded.
        let status = supervisor.status_probe(&config, true).await;
        assert_eq!(status["degraded"], false, "{status}");
        assert_eq!(status["running"], false);
        assert_eq!(status["building"], false);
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

    #[tokio::test]
    async fn persist_snapshot_stale_arrival_never_overwrites_newer() {
        // spawn_blocking completion order is not clone
        // order: an older snapshot arriving late must be
        // dropped, not whole-file overwrite the newer.
        let (dir, supervisor) = temp_supervisor("persist-order");
        let older = {
            let mut inner = supervisor.inner.lock().await;
            inner.persisted.rotations = 1;
            inner.persisted.last_egress = "old".to_string();
            inner.persist_snapshot()
        };
        let newer = {
            let mut inner = supervisor.inner.lock().await;
            inner.persisted.rotations = 2;
            inner.persisted.last_egress = "new".to_string();
            inner.persist_snapshot()
        };
        supervisor.persist_snapshot(newer).await;
        supervisor.persist_snapshot(older).await;
        let loaded = load_persisted(&dir);
        assert_eq!(loaded.rotations, 2, "stale snapshot dropped");
        assert_eq!(loaded.last_egress, "new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn persist_snapshot_concurrent_final_disk_matches_inner() {
        let (dir, supervisor) = temp_supervisor("persist-concurrent");
        let mut handles = Vec::new();
        for index in 0..16_u64 {
            let supervisor = std::sync::Arc::clone(&supervisor);
            handles.push(tokio::spawn(async move {
                let snapshot = {
                    let mut inner = supervisor.inner.lock().await;
                    // Non-merged scalar pair (counters
                    // max-merge across processes by design).
                    inner.persisted.last_egress = format!("egress-{index}");
                    inner.persisted.last_country = format!("country-{index}");
                    inner.persist_snapshot()
                };
                supervisor.persist_snapshot(snapshot).await;
            }));
        }
        for handle in handles {
            handle.await.unwrap();
        }
        let (egress, country) = {
            let inner = supervisor.inner.lock().await;
            (
                inner.persisted.last_egress.clone(),
                inner.persisted.last_country.clone(),
            )
        };
        let loaded = load_persisted(&dir);
        assert_eq!(loaded.last_egress, egress, "newest snapshot wins");
        assert_eq!(loaded.last_country, country);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn reload_apply_refuses_clobber_after_mutation() {
        let (dir, supervisor) = temp_supervisor("reload-clobber");
        let mut inner = supervisor.inner.lock().await;
        inner.persisted.rotations = 5;
        let before = inner.persisted.clone();
        // Rotation/ensure mutated persisted while the
        // disk load was in flight outside the lock.
        inner.persisted.rotations = 6;
        inner.persisted.last_egress = "live".to_string();
        let loaded = Persisted {
            rotations: 99,
            ..Persisted::default()
        };
        assert!(
            !inner.apply_reloaded(&before, loaded),
            "mutated state must not be clobbered by stale load"
        );
        assert_eq!(inner.persisted.rotations, 6);
        assert_eq!(inner.persisted.last_egress, "live");
        // Unchanged + idle: reload applies (CLI state).
        let before = inner.persisted.clone();
        let loaded = Persisted {
            rotations: 99,
            ..Persisted::default()
        };
        assert!(inner.apply_reloaded(&before, loaded));
        assert_eq!(inner.persisted.rotations, 99);
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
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
