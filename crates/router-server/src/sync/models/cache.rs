use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use router_providers::models_sync::{LANES, SyncedProvider, lane_source};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::settings::{SyncSettings, is_node_id_key};

/// On-disk cache shape (`provider-models.json`).
/// Version 2: version-1 caches may carry a static 32,768
/// output cap the listing parser invented for Adaption
/// hosted ids (every custom model read "33k out"); they
/// load with the attempt stamp cleared so every lane is
/// due a prompt resync, last-good models still serving.
/// Version 3: version-2 caches may carry whole-window
/// ctx=out caps (listing context echoed as max output,
/// every row "1M ctx · 1M out"); load heals output to
/// unknown and likewise prompts a resync.
const CACHE_VERSION: u32 = 3;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct CacheFile {
    version: u32,
    providers: BTreeMap<String, CachedProvider>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
#[serde(rename_all = "camelCase")]
struct CachedProvider {
    synced_at_ms: Option<i64>,
    models: Vec<router_providers::zen_catalog::ModelDef>,
    error: String,
    last_attempt_ms: Option<i64>,
    consecutive_failures: u32,
    free_only: bool,
}

impl From<&SyncedProvider> for CachedProvider {
    fn from(state: &SyncedProvider) -> Self {
        Self {
            synced_at_ms: state.synced_at_ms,
            models: state.models.clone(),
            error: state.error.clone(),
            last_attempt_ms: state.last_attempt_ms,
            consecutive_failures: state.consecutive_failures,
            free_only: state.free_only,
        }
    }
}

impl From<CachedProvider> for SyncedProvider {
    fn from(cached: CachedProvider) -> Self {
        Self {
            synced_at_ms: cached.synced_at_ms,
            models: cached.models,
            error: cached.error,
            last_attempt_ms: cached.last_attempt_ms,
            consecutive_failures: cached.consecutive_failures,
            free_only: cached.free_only,
        }
    }
}

/// Cache file path inside the data dir.
#[must_use]
pub fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("provider-models.json")
}

/// In-memory sync store for every lane, loaded from and
/// persisted to the cache file.
#[derive(Debug, Default)]
pub struct Store {
    pub providers: BTreeMap<String, SyncedProvider>,
}

impl Store {
    /// Load the cache; absent/corrupt yields an empty store
    /// (lanes serve the labeled static fallback until the
    /// next successful sync — never a boot failure).
    #[must_use]
    pub fn load(data_dir: &Path) -> Self {
        let mut store = Self::default();
        for lane in LANES {
            store
                .providers
                .insert(lane.to_string(), SyncedProvider::default());
        }
        let Ok(text) = std::fs::read_to_string(cache_path(data_dir)) else {
            return store;
        };
        let Ok(cache) = serde_json::from_str::<CacheFile>(&text) else {
            tracing::warn!("provider-models.json unreadable; starting from static fallback");
            return store;
        };
        let stale_schema = cache.version < CACHE_VERSION;
        for (lane, mut cached) in cache.providers {
            if stale_schema {
                cached.last_attempt_ms = None;
                cached.consecutive_failures = 0;
            }
            // Lane keys plus custom node ids (C2a: cache key
            // is the node id, models carry bare upstream ids);
            // junk keys drop. Legacy `antigravity` lane /
            // connection keys and model sources heal to the
            // canonical `antigravity-cli` on load.
            let lane = match lane.strip_prefix("antigravity:") {
                Some(id) => format!("antigravity-cli:{id}"),
                None if lane == "antigravity" => "antigravity-cli".to_string(),
                None => lane,
            };
            // Aggregate lanes for every union-synced OAuth
            // provider must survive restart too: keeping
            // only kiro/antigravity dropped the WorkBuddy
            // (and Qoder/MiniMax) aggregate on load, so a
            // synced catalogue vanished until the next
            // sync even though per-connection keys loaded.
            if matches!(
                lane.as_str(),
                "kiro"
                    | "antigravity-cli"
                    | "minimax-code"
                    | "minimax-code-global"
                    | "qoder"
                    | "qoder-cn"
                    | "qoder-team"
                    | "workbuddy"
            ) || is_connection_key(&lane)
                || lane_source(&lane).is_some()
                || is_node_id_key(&lane)
            {
                for model in &mut cached.models {
                    if model.source == "antigravity" {
                        model.source = "antigravity-cli".to_string();
                    }
                    // Custom-node whole-window output is the
                    // context restated, not a cap (ctx=out
                    // rows); builtin lanes keep declared pairs.
                    if (is_node_id_key(&lane)
                        || lane
                            .split_once(':')
                            .is_some_and(|(provider, _)| is_node_id_key(provider)))
                        && model.context_window > 0
                        && model.max_tokens >= model.context_window
                    {
                        model.max_tokens = 0;
                    }
                }
                let incoming = SyncedProvider::from(cached);
                // Legacy + canonical keys for one lane merge
                // instead of last-wins dropping a synced list.
                match store.providers.get_mut(&lane) {
                    Some(existing)
                        if existing.synced_at_ms.is_some() || !existing.models.is_empty() =>
                    {
                        for model in incoming.models {
                            if !existing.models.iter().any(|seen| seen.id == model.id) {
                                existing.models.push(model);
                            }
                        }
                        if incoming.synced_at_ms > existing.synced_at_ms {
                            existing.synced_at_ms = incoming.synced_at_ms;
                            existing.free_only = incoming.free_only;
                            existing.error = incoming.error;
                        }
                        if incoming.last_attempt_ms > existing.last_attempt_ms {
                            existing.last_attempt_ms = incoming.last_attempt_ms;
                            existing.consecutive_failures = incoming.consecutive_failures;
                        }
                    }
                    _ => {
                        store.providers.insert(lane, incoming);
                    }
                }
            }
        }
        store
    }

    /// Persist atomically (tmp + rename, mode 0600 on Unix).
    ///
    /// # Errors
    /// The IO error, named for the log; callers keep serving
    /// the in-memory state.
    pub fn save(&self, data_dir: &Path) -> Result<(), String> {
        let cache = CacheFile {
            version: CACHE_VERSION,
            providers: self
                .providers
                .iter()
                .map(|(lane, state)| (lane.clone(), CachedProvider::from(state)))
                .collect(),
        };
        let text = serde_json::to_string(&cache)
            .map_err(|error| format!("provider-models cache encode: {error}"))?;
        let path = cache_path(data_dir);
        let tmp = data_dir.join("provider-models.json.tmp");
        std::fs::write(&tmp, text)
            .map_err(|error| format!("provider-models cache write: {error}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &path)
            .map_err(|error| format!("provider-models cache rename: {error}"))
    }

    /// One lane's state (default when absent).
    #[must_use]
    pub fn lane(&self, lane: &str) -> SyncedProvider {
        self.providers.get(lane).cloned().unwrap_or_default()
    }
}

/// Per-connection sync-state key for `OAuth` providers with
/// several accounts (`kiro:<connectionId>`): each account's
/// listing is plan-scoped, so one free account must not
/// overwrite a paid account's models (Harry 2026-12-30).
#[must_use]
pub fn connection_key(provider: &str, connection_id: &str) -> String {
    format!("{provider}:{connection_id}")
}

/// Whether a cache key is a per-connection `OAuth` sync key.
#[must_use]
pub fn is_connection_key(key: &str) -> bool {
    let Some((provider, id)) = key.split_once(':') else {
        return false;
    };
    (matches!(
        provider,
        "kiro"
            | "antigravity-cli"
            | "antigravity"
            | "minimax-code"
            | "minimax-code-global"
            | "qoder"
            | "qoder-cn"
            | "qoder-team"
            | "workbuddy"
    ) || is_node_id_key(provider))
        && !id.is_empty()
        && id.len() <= 96
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Union of per-connection listings: first-seen order, a
/// paid row wins over a free row for the same id (the paid
/// account is the one that can serve it; routing picks by
/// per-connection state, not by this aggregate flag).
#[must_use]
pub fn union_models(
    lists: impl IntoIterator<Item = Vec<router_providers::zen_catalog::ModelDef>>,
) -> Vec<router_providers::zen_catalog::ModelDef> {
    let mut out: Vec<router_providers::zen_catalog::ModelDef> = Vec::new();
    for list in lists {
        for model in list {
            match out.iter_mut().find(|existing| existing.id == model.id) {
                Some(existing) => {
                    if model.paid && !existing.paid {
                        *existing = model;
                    }
                }
                None => out.push(model),
            }
        }
    }
    out
}

impl Store {
    /// Active connection whose synced listing contains the
    /// bare model id, in the caller's routing order. `None`
    /// when no per-connection state proves ownership (legacy
    /// aggregate-only sync): caller falls back to first active.
    #[must_use]
    pub fn connection_for_model(
        &self,
        provider: &str,
        active_ids: &[String],
        bare_model: &str,
    ) -> Option<String> {
        self.connections_for_model(provider, active_ids, bare_model)
            .into_iter()
            .next()
    }

    /// Every active connection whose synced listing
    /// contains the bare model id, routing order. Chat
    /// auth failover walks these owners first: one
    /// account's rejected credential must not terminally
    /// 401 a model another signed-in account can serve.
    #[must_use]
    pub fn connections_for_model(
        &self,
        provider: &str,
        active_ids: &[String],
        bare_model: &str,
    ) -> Vec<String> {
        active_ids
            .iter()
            .filter(|id| {
                let models = self.lane(&connection_key(provider, id)).models;
                let models = if models.is_empty() && provider == "antigravity-cli" {
                    self.lane(&connection_key("antigravity", id)).models
                } else {
                    models
                };
                models.iter().any(|model| model.id == bare_model)
            })
            .cloned()
            .collect()
    }
}

/// Per-lane API view for `catalogState` / inventory overlay.
#[must_use]
pub fn lane_view(
    state: &SyncedProvider,
    lane: &str,
    enabled: bool,
    settings: &SyncSettings,
    now_ms: i64,
) -> Value {
    let (models, source) = state.availability(lane, enabled, now_ms, settings.interval_ms);
    // A custom node has no static fallback: never-synced
    // serves nothing and says so (not `static`).
    let source_label = if lane_source(lane).is_none() && enabled && state.synced_at_ms.is_none() {
        "never-synced"
    } else {
        source.as_str()
    };
    let mut view = json!({
        "provider": lane,
        "enabled": enabled,
        "autoSync": settings.auto_for(lane),
        "source": source_label,
        "stale": source_label == "stale",
        "modelCount": models.len(),
        "syncedCount": state.models.len(),
        "freeOnly": state.free_only,
    });
    if let Some(at) = state.synced_at_ms {
        view["syncedAt"] = json!(crate::dashboard::api::format_rfc3339(at));
        view["ageSeconds"] = json!(now_ms.saturating_sub(at).max(0) / 1000);
    }
    if !state.error.is_empty() {
        view["lastError"] = json!(state.error);
    }
    view
}

/// Doctor lines: per-lane count/age/source/error + auto
/// state, read from the cache and config on disk.
#[must_use]
pub fn doctor_line(data_dir: &Path, now_ms: i64) -> String {
    let raw = read_raw_config(data_dir);
    let settings = SyncSettings::from_raw(&raw);
    let store = Store::load(data_dir);
    let mut lines = vec![format!(
        "model sync: auto {} every {}m (provider-direct; \
         models.dev pricing/caps overlay only)",
        if settings.auto { "on" } else { "off" },
        settings.interval_minutes()
    )];
    let mut smart_router = String::from(
        "smart router: default oc/jev-1.13-free unresolved in catalog; \
         smart combos fail open to stored order (device-pending)",
    );
    for lane in LANES {
        let enabled = crate::dashboard::stub::connection_flags(&raw, lane).0;
        let state = store.lane(lane);
        let (models, source) = state.availability(lane, enabled, now_ms, settings.interval_ms);
        if lane == "opencode"
            && let Some(jev) = models
                .iter()
                .find(|m| m.id == "jev-1.13-free" && m.kind == "systemone")
        {
            smart_router = format!(
                "smart router: default oc/{} resolved (kind systemone, {}); \
                 eval fail-open on error (device-pending)",
                jev.id,
                source.as_str()
            );
        }
        let age = state.synced_at_ms.map_or_else(
            || "never synced".to_string(),
            |at| format!("synced {}s ago", now_ms.saturating_sub(at).max(0) / 1000),
        );
        let mut line = format!(
            "  {lane}: {} models ({}, {age}, auto {})",
            models.len(),
            source.as_str(),
            if settings.auto_for(lane) { "on" } else { "off" },
        );
        if !enabled {
            line.push_str(", provider disabled");
        }
        if !state.error.is_empty() {
            line.push_str(", last error: ");
            line.push_str(&state.error);
        }
        lines.push(line);
    }
    lines.push(smart_router);
    lines.extend(custom_doctor_lines(data_dir, &store, &settings, now_ms));
    lines.join("\n")
}

/// Doctor lines for custom nodes (C2a), read from the
/// providers store on disk; absent store = no lines (the
/// custom-providers doctor line already says `none`).
fn custom_doctor_lines(
    data_dir: &Path,
    store: &Store,
    settings: &SyncSettings,
    now_ms: i64,
) -> Vec<String> {
    if !crate::providers::Store::db_path(data_dir).exists() {
        return Vec::new();
    }
    let Ok(providers) =
        crate::providers::Store::open(data_dir, router_core::vault::Vault::disabled())
    else {
        return Vec::new();
    };
    let (Ok(nodes), Ok(connections)) = (providers.nodes(), providers.connections()) else {
        return Vec::new();
    };
    nodes
        .iter()
        .map(|node| {
            let enabled = connections
                .iter()
                .any(|conn| conn.node_id == node.id && conn.is_active);
            let state = store.lane(&node.id);
            let (models, source) =
                state.availability(&node.id, enabled, now_ms, settings.interval_ms);
            let label = if enabled && state.synced_at_ms.is_none() {
                "never-synced"
            } else {
                source.as_str()
            };
            let age = state.synced_at_ms.map_or_else(
                || "never synced".to_string(),
                |at| format!("synced {}s ago", now_ms.saturating_sub(at).max(0) / 1000),
            );
            let mut line = format!(
                "  {} ({}): {} models ({}, {age}, auto {})",
                node.prefix,
                node.id,
                models.len(),
                label,
                if settings.auto_for(&node.id) {
                    "on"
                } else {
                    "off"
                },
            );
            if !enabled {
                line.push_str(", provider disabled");
            }
            if !state.error.is_empty() {
                line.push_str(", last error: ");
                line.push_str(&state.error);
            }
            line
        })
        .collect()
}

/// Raw config map from `<data_dir>/config.json` for doctor
/// (absent/malformed = empty; defaults apply).
fn read_raw_config(data_dir: &Path) -> Map<String, Value> {
    let path = router_core::config_store::config_file(data_dir);
    let Ok(text) = std::fs::read_to_string(path) else {
        return Map::new();
    };
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}
