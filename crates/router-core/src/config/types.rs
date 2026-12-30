//! Stored-config schema types and limits.
//! Split from `config_store.rs` (slice C); moves only.

use std::collections::BTreeMap;

use serde::Serialize;

pub const DEFAULT_BODY_BYTES: i64 = 10 * 1024 * 1024;
pub const MIN_BODY_BYTES: i64 = 1024 * 1024;
pub const MAX_BODY_BYTES: i64 = 256 * 1024 * 1024;
pub const MAX_RETRIES_LIMIT: i64 = 10;
pub const MAX_TIMEOUT_SECONDS_LIMIT: i64 = 300;
pub const MAX_COMBOS: usize = 50;
pub const MAX_COMBO_MODELS: usize = 20;

/// Retry policy (`routing.Retry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Retry {
    pub max_retries: i64,
    pub max_timeout_seconds: i64,
}

/// Default retry policy: 2 retries, 15s per attempt.
pub const DEFAULT_RETRY: Retry = Retry {
    max_retries: 2,
    max_timeout_seconds: 15,
};

/// One model combo: a named failover list (`routing.Combo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Combo {
    pub name: String,
    pub models: Vec<String>,
}

/// The model id a combo is requested and listed as.
#[must_use]
pub fn combo_id(name: &str) -> String {
    format!("combo/{name}")
}

/// One token-saver plugin toggle (`plugins.Plugin`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Plugin {
    pub enabled: bool,
    pub level: String,
}

/// Plugin toggles (`plugins.Config`); all off by default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginsConfig {
    pub rtk: Plugin,
    pub caveman: Plugin,
    pub ponytail: Plugin,
    pub adhd: Plugin,
}

/// Warp MASQUE egress rotation (W1 schema, W2 supervisor):
/// opt-in, default OFF. Every option fail-safe normalized
/// (see `normalize_warp`); unknown values heal to defaults,
/// only explicit `enabled: true` ever routes traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WarpConfig {
    pub enabled: bool,
    /// Rotation toggles (flattened in JSON).
    #[serde(flatten)]
    pub rotation: WarpRotation,
    /// Sampling/ledger toggles (flattened in JSON).
    #[serde(flatten)]
    pub sampling: WarpSampling,
    /// Provider allowlist (generic slugs; defaults
    /// `zen`/`kilo`, custom providers opt in by slug).
    pub lanes: Vec<String>,
    /// Automatic rotation hops per request (default
    /// 15, hard max 15, 75s per-request deadline).
    pub max_hops: i64,
    /// Proactive: turns on one egress before rotating.
    pub proactive_turns: i64,
    /// Proactive: minutes on one egress before rotating.
    pub proactive_minutes: i64,
    /// Minimum seconds between proactive rotations.
    pub min_rotate_seconds: i64,
    /// Pre-verified bench spares kept ready (0..=5,
    /// default 3, best-scored promotes first).
    pub spare_count: i64,
    /// Pooled registrations (H2 CONNECT-IP identity pool;
    /// H3 L4 rotates per session on one registration).
    pub pool_size: i64,
    /// Bounded egress-sampling attempts per rotation.
    pub sample_attempts: i64,
    /// Burnt-egress expiry, minutes (default 60;
    /// zen/kilo rolling per-IP cooldown is automatic
    /// 300 minutes / 5h, manual value ignored there;
    /// custom lanes use this value; 1440 max).
    pub burnt_minutes: i64,
    /// Registration-API 429 cooldown, minutes (persisted).
    pub registration_cooldown_minutes: i64,
    /// Transport preference: `auto` (H3, H2 fallback),
    /// `h3` only, or `h2` only.
    pub transport: String,
    /// Endpoint override `ip[:port]`; empty = enrolled
    /// endpoint + known anycast failover list.
    pub endpoint: String,
    /// Preferred egress region: `any`, `apac`, `asia`,
    /// `europe`, `north-america`, `south-america`,
    /// `oceania`, `africa`, or `middle-east`. Sampling
    /// retries bounded by `sample_attempts` for a colo in
    /// region; status reports match honestly.
    pub region: String,
    /// Strict region: mismatch after sampling fails
    /// closed instead of accepting best-effort egress.
    pub region_strict: bool,
    /// Country rotation loop (ISO alpha-2, e.g.
    /// `[ID, SG, MY]`): each rotation (manual,
    /// reactive, proactive) advances the preferred
    /// egress country to the next in the list, looping
    /// back; burnt countries are skipped. Empty = off
    /// (region preference alone). Anycast may not
    /// deliver the country; sampling prefers it and
    /// status reports match honestly.
    pub countries: Vec<String>,
    /// Current country target for this build/rotation
    /// (supervisor-set from `countries`; stored config
    /// normalizes it from `country`, usually empty).
    pub country: String,
    /// Idle minutes before the supervisor drops sessions
    /// (0 = keep warm). Next request re-establishes.
    pub idle_minutes: i64,
    /// Cap on concurrent tunnel streams (backpressure).
    pub max_concurrent: i64,
    /// Force a FRESH Warp registration on every
    /// rotation (/64 reset): CONNECT-IP egress identity
    /// follows the registration, so pooled-slot rotation
    /// can stay inside one quota-shared /64. Default
    /// OFF (registration API load per hop; cooldown
    /// still fail-closed). One-shot: CLI `warp rotate
    /// --fresh`, API `POST /api/warp/rotate?fresh=1`.
    pub force_registration: bool,
}

/// Proactive/reactive rotation toggles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WarpRotation {
    /// Rotate ahead of quota exhaustion (Harry: proactive).
    pub proactive: bool,
    /// Rotate on quota 429 (max hops/request).
    pub reactive: bool,
}

/// Egress sampling + burnt-ledger toggles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WarpSampling {
    /// Sample/verify spare egress before swapping to it.
    pub sample_egress: bool,
    /// Burnt-egress ledger (skip for `burnt_minutes`).
    pub burnt_ledger: bool,
}

impl WarpConfig {
    /// Proactive rotation toggle.
    #[must_use]
    pub fn proactive(&self) -> bool {
        self.rotation.proactive
    }

    /// Reactive 429 rotation toggle.
    #[must_use]
    pub fn reactive(&self) -> bool {
        self.rotation.reactive
    }

    /// Sample spare egress before swap.
    #[must_use]
    pub fn sample_egress(&self) -> bool {
        self.sampling.sample_egress
    }

    /// Burnt-egress ledger toggle.
    #[must_use]
    pub fn burnt_ledger(&self) -> bool {
        self.sampling.burnt_ledger
    }

    /// Doctor/status one-liner; never secret material.
    #[must_use]
    pub fn doctor_line(&self) -> String {
        format!(
            "warp:     {} (proactive {}, reactive {}, lanes {}, max hops {}, transport {}, spares {}, pool {}, countries {})",
            if self.enabled { "enabled" } else { "off" },
            if self.proactive() { "on" } else { "off" },
            if self.reactive() { "on" } else { "off" },
            self.lanes.join(","),
            self.max_hops,
            self.transport,
            self.spare_count,
            self.pool_size,
            if self.countries.is_empty() {
                "-".to_string()
            } else {
                self.countries.join("->")
            }
        )
    }

    /// Whether `lane` (provider slug) routes via warp.
    #[must_use]
    pub fn lane_enabled(&self, lane: &str) -> bool {
        self.enabled && self.lanes.iter().any(|l| l == lane)
    }
}

/// Security policy (`security.Config`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityConfig {
    pub mode: String,
    pub allowed_upstreams: Vec<String>,
    pub allow_cross_provider_failover: bool,
    pub dlp: String,
}

impl SecurityConfig {
    #[must_use]
    pub fn strict(&self) -> bool {
        self.mode == "strict"
    }
}

/// A user-configured local upstream (`config.LocalUpstream`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalUpstream {
    pub name: String,
    pub base_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api_key: String,
}

/// The stored config file, normalized (`config.Config`). `raw`
/// holds the unparsed top-level object so unknown fields survive a
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredConfig {
    pub port: i64,
    pub bind: String,
    pub refresh_interval_ms: i64,
    pub security: SecurityConfig,
    #[serde(skip_serializing_if = "is_zero")]
    pub max_body_bytes: i64,
    pub local_upstreams: Vec<LocalUpstream>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kilo_api_key: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kilo_models: Vec<String>,
    pub retry: Retry,
    pub combos: Vec<Combo>,
    pub plugins: PluginsConfig,
    pub warp: WarpConfig,
    #[serde(skip)]
    pub raw: Option<BTreeMap<String, Vec<u8>>>,
    /// Vault resolution state (1b): counts/errors for doctor
    /// and status; never serialized, never secret material.
    #[serde(skip)]
    pub vault: VaultState,
}

/// Vault slot counts + named errors after boot resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VaultState {
    pub enabled: bool,
    /// Previous master only: can open, cannot seal.
    pub previous_only: bool,
    pub malformed: Option<String>,
    pub sealed: usize,
    pub plaintext: usize,
    pub migrated: usize,
    pub errors: Vec<String>,
}

/// Serde `skip_serializing_if` predicate (signature is serde's:
/// `fn(&T) -> bool`); generic over the numeric field types.
fn is_zero<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}
