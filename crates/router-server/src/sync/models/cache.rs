use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use router_providers::models_sync::{LANES, SyncedProvider, lane_source};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::settings::SyncSettings;

/// On-disk cache shape (`provider-models.json`).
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
}

impl From<&SyncedProvider> for CachedProvider {
    fn from(state: &SyncedProvider) -> Self {
        Self {
            synced_at_ms: state.synced_at_ms,
            models: state.models.clone(),
            error: state.error.clone(),
            last_attempt_ms: state.last_attempt_ms,
            consecutive_failures: state.consecutive_failures,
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
        for (lane, cached) in cache.providers {
            if lane_source(&lane).is_some() {
                store.providers.insert(lane, SyncedProvider::from(cached));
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
            version: 1,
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
    let mut view = json!({
        "provider": lane,
        "enabled": enabled,
        "autoSync": settings.auto_for(lane),
        "source": source.as_str(),
        "stale": source.as_str() == "stale",
        "modelCount": models.len(),
        "syncedCount": state.models.len(),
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
    for lane in LANES {
        let enabled = crate::dashboard::stub::connection_flags(&raw, lane).0;
        let state = store.lane(lane);
        let (models, source) = state.availability(lane, enabled, now_ms, settings.interval_ms);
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
    lines.join("\n")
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
