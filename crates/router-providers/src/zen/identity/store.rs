use std::collections::BTreeMap;
use std::path::PathBuf;

use super::ids::request_id_at;
use super::ids::session_id_at;
use super::ids::zen_rotation_disabled;
use super::model::Identity;
use super::{OPENCODE_UA_ENV, ZEN_ROTATION_ENV, now_ms};

const IDENTITY_CACHE_TTL_MS: i64 = 30_000;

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
    pub ua_env: String,
    pub rotation_env: String,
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
            ua_env: std::env::var(OPENCODE_UA_ENV).unwrap_or_default(),
            rotation_env: std::env::var(ZEN_ROTATION_ENV).unwrap_or_default(),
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

    fn hydrate_burned(&mut self, identity: &Identity) {
        if !identity.supersedes.is_empty() {
            self.burned.clone_from(&identity.supersedes);
        }
    }

    pub(super) fn save(&mut self, identity: &Identity, now: i64) {
        let unchanged = self.cached.as_ref() == Some(identity);
        if !unchanged && self.cached.is_some() {
            self.generation = self.generation.wrapping_add(1);
        }
        self.cached = Some(identity.clone());
        self.last_check_ms = now;
        self.hydrate_burned(identity);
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
            self.hydrate_burned(&cached);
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
                self.hydrate_burned(&parsed);
                let mut local = local;
                local.rotated = false;
                local.supersedes = String::new();
                self.save(&local, now);
                self.hydrate_burned(&parsed);
                return local;
            }
            self.cached = Some(parsed.clone());
            self.hydrate_burned(&parsed);
            return parsed;
        }

        if let Some(local) = self.local_identity.clone() {
            self.hydrate_burned(&local);
            self.save(&local, now);
            return local;
        }
        if let Some(parsed) = self.read_identity_file() {
            self.rotation_count = self.rotation_count.max(parsed.rotation_count);
            self.cached = Some(parsed.clone());
            self.hydrate_burned(&parsed);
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
        let identity = Identity {
            session,
            project: self.random_hex(20),
            parent,
            rotated: true,
            supersedes: burned.to_string(),
            egress_epoch: self.egress_epoch,
            rotation_count: self.rotation_count,
        };
        self.burned = burned.to_string();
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
        if current.egress_epoch == Some(epoch) && current.session != self.burned {
            return false;
        }
        let burned = caller_session
            .filter(|session| !session.is_empty())
            .map_or_else(|| current.session.clone(), str::to_string);
        self.mint_rotated(&burned, now);
        true
    }

    /// TLS fingerprint variant for the current rotation count.
    #[must_use]
    pub fn fingerprint_variant(&self) -> i64 {
        self.rotation_count % 4
    }
}
