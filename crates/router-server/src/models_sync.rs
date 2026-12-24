//! Provider-direct model sync, server side (U2): settings,
//! the `<data_dir>/provider-models.json` cache, API/doctor
//! views. Pure parse/state lives in
//! `router_providers::models_sync`; HTTP fetching and the
//! background loop are wired in `lib.rs`.
//!
//! Availability rule: each enabled lane's own `/models`
//! listing replaces the written defaults (free lanes list
//! FREE models only, filtered from provider metadata).
//! models.dev remains a pricing/caps overlay only, never an
//! availability source. Before the first successful sync a
//! lane serves its written free-only fallback labeled
//! `static`; a failed sync keeps the last good list labeled
//! `stale` with the named error.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use router_providers::models_sync::{LANES, SyncedProvider, lane_source};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Default auto-sync interval: 6 hours.
pub const DEFAULT_INTERVAL_MINUTES: i64 = 360;
/// Interval clamp: 15 minutes to 24 hours.
pub const MIN_INTERVAL_MINUTES: i64 = 15;
pub const MAX_INTERVAL_MINUTES: i64 = 1440;

/// Operator sync settings from raw config: global auto-sync
/// toggle (default ON), interval, per-lane toggles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncSettings {
    pub auto: bool,
    pub interval_ms: i64,
    pub per_lane: BTreeMap<String, bool>,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            auto: true,
            interval_ms: DEFAULT_INTERVAL_MINUTES * 60_000,
            per_lane: BTreeMap::new(),
        }
    }
}

impl SyncSettings {
    /// Parse `modelAutoSync` / `modelSyncIntervalMinutes` /
    /// `modelAutoSyncProviders` from raw config. Absent or
    /// malformed values fall back to defaults (writes are
    /// validated at the settings endpoint; a hand-edited
    /// config must not wedge sync). Lane keys accept the
    /// canonical id and the source spelling (`zen`/`kilo`).
    #[must_use]
    pub fn from_raw(raw: &Map<String, Value>) -> Self {
        let mut settings = Self::default();
        if let Some(auto) = raw.get("modelAutoSync").and_then(Value::as_bool) {
            settings.auto = auto;
        }
        if let Some(minutes) = raw.get("modelSyncIntervalMinutes").and_then(Value::as_i64) {
            let clamped = minutes.clamp(MIN_INTERVAL_MINUTES, MAX_INTERVAL_MINUTES);
            settings.interval_ms = clamped * 60_000;
        }
        if let Some(providers) = raw.get("modelAutoSyncProviders").and_then(Value::as_object) {
            for (key, value) in providers {
                let Some(auto) = value.as_bool() else {
                    continue;
                };
                let lane = match key.as_str() {
                    "opencode" | "zen" | "oc" => "opencode",
                    "kilocode" | "kilo" | "kc" => "kilocode",
                    _ => continue,
                };
                settings.per_lane.insert(lane.to_string(), auto);
            }
        }
        settings
    }

    /// Effective auto-sync for one lane: global AND per-lane
    /// (per-lane absent = on).
    #[must_use]
    pub fn auto_for(&self, lane: &str) -> bool {
        self.auto && self.per_lane.get(lane).copied().unwrap_or(true)
    }

    /// Interval in whole minutes, for API/UI.
    #[must_use]
    pub fn interval_minutes(&self) -> i64 {
        self.interval_ms / 60_000
    }
}

/// Validate a settings-write payload's sync fields. Returns
/// the named refusal, or `None` when acceptable/absent.
#[must_use]
pub fn validate_settings_write(map: &Map<String, Value>) -> Option<String> {
    if let Some(value) = map.get("modelAutoSync")
        && !value.is_boolean()
    {
        return Some("modelAutoSync must be a boolean".to_string());
    }
    if let Some(value) = map.get("modelSyncIntervalMinutes") {
        match value.as_i64() {
            Some(minutes) if (MIN_INTERVAL_MINUTES..=MAX_INTERVAL_MINUTES).contains(&minutes) => {}
            _ => {
                return Some(format!(
                    "modelSyncIntervalMinutes must be an integer \
                     {MIN_INTERVAL_MINUTES}..={MAX_INTERVAL_MINUTES}"
                ));
            }
        }
    }
    if let Some(value) = map.get("modelAutoSyncProviders") {
        let Some(providers) = value.as_object() else {
            return Some("modelAutoSyncProviders must be an object".to_string());
        };
        for (key, toggle) in providers {
            if !matches!(
                key.as_str(),
                "opencode" | "zen" | "oc" | "kilocode" | "kilo" | "kc"
            ) {
                return Some(format!("unknown provider in modelAutoSyncProviders: {key}"));
            }
            if !toggle.is_boolean() {
                return Some(format!("modelAutoSyncProviders.{key} must be a boolean"));
            }
        }
    }
    None
}

/// Settings-view overlay: the typed sync settings the UI
/// toggles bind to (defaults materialized, never absent).
pub fn settings_overlay(raw: &Map<String, Value>, out: &mut Map<String, Value>) {
    let settings = SyncSettings::from_raw(raw);
    out.insert("modelAutoSync".to_string(), json!(settings.auto));
    out.insert(
        "modelSyncIntervalMinutes".to_string(),
        json!(settings.interval_minutes()),
    );
    let mut providers = Map::new();
    for lane in LANES {
        providers.insert(
            lane.to_string(),
            json!(settings.per_lane.get(lane).copied().unwrap_or(true)),
        );
    }
    out.insert(
        "modelAutoSyncProviders".to_string(),
        Value::Object(providers),
    );
}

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
        view["syncedAt"] = json!(crate::dashboard_api::format_rfc3339(at));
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
        let enabled = crate::dashboard_stub::connection_flags(&raw, lane).0;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(text: &str) -> Map<String, Value> {
        serde_json::from_str::<Value>(text)
            .expect("json")
            .as_object()
            .expect("object")
            .clone()
    }

    #[test]
    fn settings_defaults_on_six_hours() {
        let settings = SyncSettings::from_raw(&Map::new());
        assert!(settings.auto);
        assert_eq!(settings.interval_minutes(), 360);
        assert!(settings.auto_for("opencode"));
        assert!(settings.auto_for("kilocode"));
    }

    #[test]
    fn settings_parse_toggle_interval_per_lane_aliases() {
        let settings = SyncSettings::from_raw(&raw(
            r#"{"modelAutoSync":true,"modelSyncIntervalMinutes":30,
                "modelAutoSyncProviders":{"zen":false,"kilocode":true}}"#,
        ));
        assert_eq!(settings.interval_minutes(), 30);
        assert!(!settings.auto_for("opencode"));
        assert!(settings.auto_for("kilocode"));
        let off = SyncSettings::from_raw(&raw(r#"{"modelAutoSync":false}"#));
        assert!(!off.auto_for("opencode"), "global off wins");
        let clamped = SyncSettings::from_raw(&raw(r#"{"modelSyncIntervalMinutes":99999}"#));
        assert_eq!(clamped.interval_minutes(), MAX_INTERVAL_MINUTES);
        let malformed = SyncSettings::from_raw(&raw(
            r#"{"modelAutoSync":"yes","modelSyncIntervalMinutes":"6h"}"#,
        ));
        assert!(malformed.auto, "malformed falls back to default on");
        assert_eq!(malformed.interval_minutes(), 360);
    }

    #[test]
    fn settings_write_validation_named() {
        assert!(validate_settings_write(&raw(r#"{"modelAutoSync":false}"#)).is_none());
        assert!(validate_settings_write(&raw(r#"{"modelAutoSync":"no"}"#)).is_some());
        assert!(validate_settings_write(&raw(r#"{"modelSyncIntervalMinutes":5}"#)).is_some());
        assert!(validate_settings_write(&raw(r#"{"modelSyncIntervalMinutes":360}"#)).is_none());
        assert!(
            validate_settings_write(&raw(r#"{"modelAutoSyncProviders":{"opencode":false}}"#))
                .is_none()
        );
        assert!(
            validate_settings_write(&raw(r#"{"modelAutoSyncProviders":{"nope":false}}"#)).is_some()
        );
        assert!(
            validate_settings_write(&raw(r#"{"modelAutoSyncProviders":{"opencode":"off"}}"#))
                .is_some()
        );
    }

    #[test]
    fn cache_roundtrip_and_corrupt_fallback() {
        let dir =
            std::env::temp_dir().join(format!("9router-models-sync-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let mut store = Store::load(&dir);
        assert_eq!(store.lane("opencode").synced_at_ms, None);
        let models = router_providers::models_sync::parse_zen_listing(
            200,
            r#"{"data":[{"id":"new-free","type":"chat"}]}"#,
        )
        .expect("parse");
        store
            .providers
            .get_mut("opencode")
            .expect("lane")
            .apply_success(models, 1_700_000_000_000);
        store
            .providers
            .get_mut("kilocode")
            .expect("lane")
            .apply_failure(
                "kilo models listing HTTP 503".to_string(),
                1_700_000_000_000,
            );
        store.save(&dir).expect("save");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(cache_path(&dir))
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let loaded = Store::load(&dir);
        let zen = loaded.lane("opencode");
        assert_eq!(zen.synced_at_ms, Some(1_700_000_000_000));
        assert_eq!(zen.models.len(), 1);
        assert_eq!(zen.models[0].id, "new-free");
        assert!(loaded.lane("kilocode").error.contains("503"));
        std::fs::write(cache_path(&dir), "not json").expect("corrupt");
        let loaded = Store::load(&dir);
        assert_eq!(loaded.lane("opencode").synced_at_ms, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn doctor_line_labels_static_stale_disabled() {
        let dir =
            std::env::temp_dir().join(format!("9router-models-sync-doctor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            dir.join("config.json"),
            r#"{"connectionState":{"kilocode":{"isActive":false}}}"#,
        )
        .expect("config");
        let line = doctor_line(&dir, 1_700_000_000_000);
        assert!(line.contains("auto on every 360m"), "{line}");
        assert!(line.contains("opencode:"), "{line}");
        assert!(line.contains("static"), "{line}");
        assert!(line.contains("never synced"), "{line}");
        assert!(line.contains("kilocode: 0 models (disabled"), "{line}");
        assert!(line.contains("provider disabled"), "{line}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
