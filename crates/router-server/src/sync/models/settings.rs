use std::collections::BTreeMap;

use router_providers::models_sync::LANES;
use serde_json::{Map, Value, json};

/// Default auto-sync interval: 6 hours.
pub const DEFAULT_INTERVAL_MINUTES: i64 = 360;
/// Interval clamp: 15 minutes to 24 hours.
pub const MIN_INTERVAL_MINUTES: i64 = 15;
pub const MAX_INTERVAL_MINUTES: i64 = 1440;

/// Plausible custom node id (`openai-compatible-chat-<suffix>`
/// / `anthropic-compatible-<suffix>`, suffix in the node-id
/// shape `validate_node_suffix` enforces, whole id <= 96).
/// Settings/cache keys accept this shape for per-node sync
/// state; anything else is junk and stays refused/dropped.
#[must_use]
pub fn is_node_id_key(key: &str) -> bool {
    if key.len() > 96 {
        return false;
    }
    let Some(suffix) = key
        .strip_prefix("openai-compatible-chat-")
        .or_else(|| key.strip_prefix("anthropic-compatible-"))
        .or_else(|| key.strip_prefix("custom-embedding-"))
    else {
        return false;
    };
    !suffix.is_empty()
        && suffix.len() <= 64
        && suffix
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && suffix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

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
    /// canonical id and the source spelling (`zen`/`kilo`);
    /// custom nodes key by node id (C2a).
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
                    other if is_node_id_key(other) => other,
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
            ) && !is_node_id_key(key)
            {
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
    // Per-node toggles materialize from the stored keys (the
    // overlay has no node registry; a node with no stored
    // toggle is absent = on, like a lane before first write).
    for (key, auto) in &settings.per_lane {
        if is_node_id_key(key) {
            providers.insert(key.clone(), json!(auto));
        }
    }
    out.insert(
        "modelAutoSyncProviders".to_string(),
        Value::Object(providers),
    );
}
