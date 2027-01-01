use std::collections::BTreeMap;
use std::path::PathBuf;

use super::ids::request_id_at;
use super::ids::session_id_at;
use super::ids::zen_rotation_disabled;
use super::model::Identity;
use super::{OPENCODE_UA_ENV, ZEN_ROTATION_ENV, ZEN_UA_POLICY_ENV, now_ms};

const IDENTITY_CACHE_TTL_MS: i64 = 30_000;
/// Burned-session memory: parallel conversations can burn
/// different sessions; remembering only the latest let an
/// earlier burned session be retried. Bounded `TTL`/`LRU` set
/// (`DeepSeek` audit P0); `burned` stays as latest for compat.
const BURNED_SET_CAP: usize = 64;
const BURNED_TTL_MS: i64 = 24 * 60 * 60 * 1_000;

/// Nominal identity reset: next UTC midnight (Zen
/// UTC-day quota window), at least the burn instant.
/// Exact upstream reset overrides via
/// [`ZenIdentityStore::mark_burned_until`].
fn nominal_reset_ms(now: i64) -> i64 {
    ((now.div_euclid(86_400_000) + 1) * 86_400_000).max(now + 1)
}

/// Where minted randomness comes from. `Deterministic` exists for
/// tests and the recording port; production uses the OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RandomSource {
    Os,
    Deterministic(u64),
}

/// Stateful Zen identity: cache, burned session, rotation count, and
/// the identity file under `dir`.
/// Rotation outcome: (headers, TLS variant, generation now
/// current) from [`ZenIdentityStore::rotate_cas`].
pub type Rotated = (BTreeMap<String, Vec<String>>, i64, u64);

#[derive(Debug, Clone)]
pub struct ZenIdentityStore {
    pub dir: PathBuf,
    pub cached: Option<Identity>,
    /// Last identity check, unix millis (injected clock).
    pub last_check_ms: i64,
    pub rotation_count: i64,
    /// Monotonic identity generation: bumped whenever the
    /// stored identity changes (rotation mint or caller
    /// passthrough save). Parallel panel legs snapshot it
    /// before executing outside the store lock and CAS on
    /// rotation write-back, so a stale leg adopts the newer
    /// rotation instead of overwriting it (Pax blocker).
    pub generation: u64,
    pub burned: String,
    /// (session, reset-at ms) parked until reset,
    /// oldest first; persisted in the identity file.
    pub burned_set: Vec<(String, i64)>,
    last_variant: i64,
    pub ua_env: String,
    pub rotation_env: String,
    /// Caller-UA policy (`preserve` default / `full`).
    pub ua_policy: String,
    /// Newest local OpenCode DB identity, injected until the SQLite
    /// reader unit lands.
    pub local_identity: Option<Identity>,
    pub random: RandomSource,
    /// Warp egress epoch the next mint binds to (set by
    /// [`Self::bind_egress_epoch`]); `None` on direct lane.
    pub egress_epoch: Option<u64>,
    last_session_ts: i64,
    session_counter: i64,
    deterministic_counter: u64,
}

impl ZenIdentityStore {
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            cached: None,
            last_check_ms: i64::MIN / 2,
            rotation_count: 0,
            generation: 0,
            burned: String::new(),
            burned_set: Vec::new(),
            last_variant: -1,
            ua_env: std::env::var(OPENCODE_UA_ENV).unwrap_or_default(),
            rotation_env: std::env::var(ZEN_ROTATION_ENV).unwrap_or_default(),
            ua_policy: std::env::var(ZEN_UA_POLICY_ENV).unwrap_or_default(),
            local_identity: None,
            random: RandomSource::Os,
            egress_epoch: None,
            last_session_ts: 0,
            session_counter: 0,
            deterministic_counter: 0,
        }
    }

    fn identity_file(&self) -> PathBuf {
        self.dir.join("zen-identity.json")
    }

    fn random_bytes(&mut self, n: usize) -> Vec<u8> {
        match self.random {
            RandomSource::Deterministic(seed) => {
                self.deterministic_counter += 1;
                let base = seed.wrapping_add(self.deterministic_counter.wrapping_mul(0x9e37_79b9));
                (0..n)
                    .map(|i| {
                        let mixed = base
                            .wrapping_add((i as u64).wrapping_mul(0x2545_f491))
                            .rotate_left(23);
                        u8::try_from((mixed >> 32) & 0xff).unwrap_or(0)
                    })
                    .collect()
            }
            RandomSource::Os => {
                let mut buf = vec![0u8; n];
                if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
                    use std::io::Read as _;
                    if file.read_exact(&mut buf).is_ok() {
                        return buf;
                    }
                }
                // Fallback: time/pid xorshift. Identity ids only need
                // uniqueness shape, not cryptographic strength.
                let mut state = now_ms().cast_unsigned()
                    ^ (u64::from(std::process::id()) << 32)
                    ^ 0x2545_f491_4f6c_dd1d;
                for byte in &mut buf {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    *byte = u8::try_from((state >> 32) & 0xff).unwrap_or(0);
                }
                buf
            }
        }
    }

    pub(super) fn random_hex(&mut self, n: usize) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(n * 2);
        for b in self.random_bytes(n) {
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    fn generate_session_id(&mut self, now: i64) -> String {
        if now != self.last_session_ts {
            self.last_session_ts = now;
            self.session_counter = 0;
        }
        self.session_counter += 1;
        let random = self.random_bytes(14);
        session_id_at(now, self.session_counter, &random)
    }

    pub(super) fn generate_request_id(&mut self, now: i64) -> String {
        let random = self.random_bytes(14);
        request_id_at(now, &random)
    }

    fn hydrate_burned(&mut self, identity: &Identity, now: i64) {
        // Persisted entries keep their reset instant;
        // hydration must not refresh the park (the old
        // TTL-from-hydrate kept sessions burnt forever
        // across restarts). Legacy files carry only
        // `supersedes`: park it to the nominal reset.
        for (session, reset_at) in &identity.burned_set {
            self.park_burned(session, *reset_at, now);
        }
        if !identity.supersedes.is_empty()
            && !self
                .burned_set
                .iter()
                .any(|(s, _)| s == &identity.supersedes)
        {
            self.mark_burned(&identity.supersedes.clone(), now);
        }
    }

    fn park_burned(&mut self, session: &str, reset_at: i64, now: i64) {
        if session.is_empty() || reset_at <= now {
            return;
        }
        self.burned = session.to_string();
        self.burned_set
            .retain(|(s, reset)| s != session && *reset > now);
        self.burned_set.push((session.to_string(), reset_at));
        while self.burned_set.len() > BURNED_SET_CAP {
            self.burned_set.remove(0);
        }
    }

    /// Record a burned session parked to the nominal
    /// Zen reset (next UTC midnight).
    pub fn mark_burned(&mut self, session: &str, now: i64) {
        self.park_burned(session, nominal_reset_ms(now), now);
    }

    /// Record a burned session parked until the exact
    /// upstream reset instant (unix ms), bounded to
    /// the 24h ledger horizon.
    pub fn mark_burned_until(&mut self, session: &str, now: i64, reset_at_ms: i64) {
        self.park_burned(session, reset_at_ms.min(now + BURNED_TTL_MS), now);
    }

    /// Reset instant a burned session is parked until,
    /// when still parked.
    #[must_use]
    pub fn burned_reset_at(&self, session: &str, now: i64) -> Option<i64> {
        self.burned_set
            .iter()
            .find(|(s, reset)| s == session && *reset > now)
            .map(|(_, reset)| *reset)
    }

    /// True when `session` is parked in the burned set.
    /// The latest-`burned` string alone no longer
    /// counts past its reset (TTL bypass fix).
    #[must_use]
    pub fn is_burned(&self, session: &str, now: i64) -> bool {
        self.burned_reset_at(session, now).is_some()
    }

    pub(super) fn save(&mut self, identity: &Identity, now: i64) {
        // Stamp the live burned set into the persisted
        // identity so restarts keep the park.
        self.hydrate_burned(identity, now);
        let mut stamped = identity.clone();
        stamped.burned_set = self
            .burned_set
            .iter()
            .filter(|(_, reset)| *reset > now)
            .cloned()
            .collect();
        let identity = &stamped;
        let unchanged = self.cached.as_ref() == Some(identity);
        if !unchanged && self.cached.is_some() {
            self.generation = self.generation.wrapping_add(1);
        }
        self.cached = Some(identity.clone());
        self.last_check_ms = now;
        self.hydrate_burned(identity, now);
        if unchanged {
            return;
        }
        let _ = std::fs::create_dir_all(&self.dir);
        if std::fs::write(self.identity_file(), identity.to_file_json()).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(
                    self.identity_file(),
                    std::fs::Permissions::from_mode(0o600),
                );
            }
        }
    }

    fn read_identity_file(&self) -> Option<Identity> {
        let text = std::fs::read_to_string(self.identity_file()).ok()?;
        let parsed = Identity::from_file_json(&text)?;
        if parsed.session.is_empty() || parsed.project.is_empty() {
            return None;
        }
        Some(parsed)
    }

    /// Load the current identity: 30s cache, then a rotated identity
    /// file (adopting a genuinely new local DB session over it), then
    /// the local DB, then the plain identity file, then a synthetic
    /// fallback saved for next time.
    pub fn load(&mut self, now: i64) -> Identity {
        if let Some(cached) = self.cached.clone()
            && now - self.last_check_ms < IDENTITY_CACHE_TTL_MS
        {
            self.rotation_count = self.rotation_count.max(cached.rotation_count);
            self.hydrate_burned(&cached, now);
            return cached;
        }
        self.last_check_ms = now;

        if let Some(parsed) = self.read_identity_file()
            && parsed.rotated
        {
            self.rotation_count = self.rotation_count.max(parsed.rotation_count);
            if let Some(local) = self.local_identity.clone()
                && local.session != parsed.supersedes
            {
                self.hydrate_burned(&parsed, now);
                let mut local = local;
                local.rotated = false;
                local.supersedes = String::new();
                self.save(&local, now);
                self.hydrate_burned(&parsed, now);
                return local;
            }
            self.cached = Some(parsed.clone());
            self.hydrate_burned(&parsed, now);
            return parsed;
        }

        if let Some(local) = self.local_identity.clone() {
            self.hydrate_burned(&local, now);
            self.save(&local, now);
            return local;
        }
        if let Some(parsed) = self.read_identity_file() {
            self.rotation_count = self.rotation_count.max(parsed.rotation_count);
            self.cached = Some(parsed.clone());
            self.hydrate_burned(&parsed, now);
            return parsed;
        }
        let fallback = Identity {
            session: self.generate_session_id(now),
            project: self.random_hex(20),
            ..Identity::default()
        };
        self.save(&fallback, now);
        fallback
    }

    pub(super) fn mint_rotated(&mut self, burned: &str, now: i64) -> Identity {
        self.rotation_count += 1;
        let session = self.generate_session_id(now);
        let mut parent = self.generate_session_id(now);
        while parent == session {
            parent = self.generate_session_id(now);
        }
        self.mark_burned(burned, now);
        // Variant bound at mint, persisted on the
        // identity, never equal to the previous mint's:
        // UA + TLS rotate as one profile and restart
        // reproduces both (no next_variant drift).
        let mut variant = variant_hash(&session, self.egress_epoch.unwrap_or(0));
        if variant == self.last_variant {
            variant = (variant + 1) % 4;
        }
        self.last_variant = variant;
        let identity = Identity {
            session,
            project: self.random_hex(20),
            parent,
            rotated: true,
            supersedes: burned.to_string(),
            egress_epoch: self.egress_epoch,
            rotation_count: self.rotation_count,
            burned_set: self.burned_set.clone(),
            variant: Some(variant),
        };
        self.save(&identity, now);
        identity
    }

    /// Bind identity to a warp egress epoch: when the
    /// stored identity was minted for a different epoch
    /// (egress rotated proactively/manually, or first
    /// warp request), burn it and mint a fresh
    /// session/project/parent for this epoch. Same epoch
    /// keeps the identity (session continuity within one
    /// egress). Returns true when a fresh identity was
    /// minted. A caller-supplied session is burned too:
    /// real OpenCode clients always send one, and
    /// preserving it across a manual rotation kept the
    /// quota-burnt session on every fresh egress (the
    /// settle pass strips a burned caller session, so
    /// later same-epoch requests keep the minted one).
    /// Rotation-disabled stores never mint.
    pub fn bind_egress_epoch(
        &mut self,
        epoch: u64,
        now: i64,
        caller_session: Option<&str>,
    ) -> bool {
        self.egress_epoch = Some(epoch);
        if zen_rotation_disabled(&self.rotation_env) {
            return false;
        }
        let current = self.load(now);
        if current.egress_epoch == Some(epoch) && !self.is_burned(&current.session, now) {
            return false;
        }
        let burned = caller_session
            .filter(|session| !session.is_empty())
            .map_or_else(|| current.session.clone(), str::to_string);
        self.mint_rotated(&burned, now);
        true
    }

    /// TLS fingerprint variant bound to this identity:
    /// persisted at mint; legacy identities hash-derive
    /// from session + egress epoch only.
    #[must_use]
    pub fn fingerprint_variant(&self) -> i64 {
        match &self.cached {
            Some(identity) => identity.variant.unwrap_or_else(|| {
                variant_hash(&identity.session, identity.egress_epoch.unwrap_or(0))
            }),
            None => variant_hash("", 0),
        }
    }

    /// Variant for a freshly minted identity (persisted
    /// on it at mint, guaranteed != previous mint).
    pub(super) fn next_variant(&mut self) -> i64 {
        let variant = self.fingerprint_variant();
        self.last_variant = variant;
        variant
    }
}

/// Epoch-only variant: rotation count must not churn
/// TLS/UA shape within one egress (same session+epoch
/// is stable; new epoch may re-roll).
fn variant_hash(session: &str, epoch: u64) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in session.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^= epoch.wrapping_mul(0x9e37_79b9);
    i64::try_from(hash % 4).unwrap_or(0)
}

/// Per-request identity pool experiment (env
/// `ROUTER_ZEN_IDENTITY_POOL=1`, default off): minted
/// identities with health/cooldown/in-flight counts.
/// Checkout picks the healthiest idle identity not in
/// cooldown; only mints when the pool is exhausted.
/// Quota keys on egress /64 + model, so the pool
/// cannot escape a burnt egress — it only spreads
/// session-keyed pressure. Not wired into the send
/// path only under env `ROUTER_ZEN_IDENTITY_POOL=1`
/// with conversation-root affinity; evidence decides.
#[derive(Debug, Clone)]
pub struct PooledIdentity {
    pub identity: Identity,
    pub health: i64,
    pub inflight: u32,
    pub cooldown_until_ms: i64,
}

#[derive(Debug, Default)]
pub struct IdentityPool {
    pub entries: Vec<PooledIdentity>,
    pub cap: usize,
    /// Conversation-root -> entry index affinity.
    pub affinity: BTreeMap<String, usize>,
}

impl IdentityPool {
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            entries: Vec::new(),
            cap: cap.clamp(1, 16),
            affinity: BTreeMap::new(),
        }
    }

    /// Index of the healthiest idle, non-cooling entry.
    #[must_use]
    pub fn checkout(&mut self, now: i64) -> Option<usize> {
        let best = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.cooldown_until_ms <= now)
            .min_by_key(|(_, entry)| (entry.inflight, -entry.health))
            .map(|(index, _)| index)?;
        self.entries[best].inflight += 1;
        Some(best)
    }

    /// Checkout bound to a conversation root: same root
    /// reuses its identity (affinity), a cooling/burnt
    /// bound entry falls back to healthiest and rebinds.
    /// Pool spreads session pressure only; quota keys on
    /// egress, so this is never a quota escape.
    pub fn checkout_root(&mut self, root: &str, now: i64) -> Option<usize> {
        if !root.is_empty()
            && let Some(&index) = self.affinity.get(root)
            && self
                .entries
                .get(index)
                .is_some_and(|entry| entry.cooldown_until_ms <= now)
        {
            self.entries[index].inflight += 1;
            return Some(index);
        }
        // New root prefers an entry not bound to another
        // root; only shares when every entry is bound.
        let bound: std::collections::BTreeSet<usize> = self.affinity.values().copied().collect();
        let index = self
            .entries
            .iter()
            .enumerate()
            .filter(|(i, e)| e.cooldown_until_ms <= now && !bound.contains(i))
            .min_by_key(|(_, e)| (e.inflight, -e.health))
            .map(|(i, _)| i)
            .inspect(|&i| self.entries[i].inflight += 1)
            .or_else(|| self.checkout(now))?;
        if !root.is_empty() {
            if self.affinity.len() >= 256 {
                self.affinity.clear();
            }
            self.affinity.insert(root.to_string(), index);
        }
        Some(index)
    }

    /// New root mints a real pooled identity until cap;
    /// at cap shares healthiest. Bound healthy root reuses.
    pub fn checkout_root_minting(
        &mut self,
        root: &str,
        now: i64,
        mint: &mut impl FnMut() -> Identity,
    ) -> Option<usize> {
        if !root.is_empty()
            && let Some(&index) = self.affinity.get(root)
            && self
                .entries
                .get(index)
                .is_some_and(|entry| entry.cooldown_until_ms <= now)
        {
            self.entries[index].inflight += 1;
            return Some(index);
        }
        if self.entries.len() < self.cap {
            let index = self.insert(mint())?;
            self.entries[index].inflight += 1;
            if !root.is_empty() {
                if self.affinity.len() >= 256 {
                    self.affinity.clear();
                }
                self.affinity.insert(root.to_string(), index);
            }
            return Some(index);
        }
        self.checkout_root(root, now)
    }

    pub fn checkin(&mut self, index: usize, success: bool, now: i64) {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.inflight = entry.inflight.saturating_sub(1);
            if success {
                entry.health = (entry.health + 1).min(10);
            } else {
                entry.health = (entry.health - 2).max(-10);
                entry.cooldown_until_ms = now + 60_000;
            }
        }
    }

    pub fn insert(&mut self, identity: Identity) -> Option<usize> {
        if self.entries.len() >= self.cap {
            // Evict the unhealthiest idle entry.
            let evict = self
                .entries
                .iter()
                .enumerate()
                .filter(|(_, entry)| entry.inflight == 0)
                .min_by_key(|(_, entry)| entry.health)
                .map(|(index, _)| index)?;
            self.entries.remove(evict);
            self.affinity.clear();
        }
        self.entries.push(PooledIdentity {
            identity,
            health: 0,
            inflight: 0,
            cooldown_until_ms: 0,
        });
        Some(self.entries.len() - 1)
    }
}
