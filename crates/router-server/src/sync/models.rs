//! Provider-direct model sync, server side (U2): settings,
//! the `<data_dir>/provider-models.json` cache, API/doctor
//! views. Pure parse/state lives in
//! `router_providers::sync::models`; HTTP fetching and the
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

// ---------- dead/unsupported model strip + replace ----------
//
// Jayden: dead models are removed from every option surface and
// replaced in stored lists with a currently supported model —
// never shown as unavailable/struck-through. This runs on every
// successful provider sync and once on load (against the cached
// synced lists). Safety: a lane only judges entries once it has
// a successful sync (`synced_at_ms`); the static fallback never
// prunes (Kilo's static list is empty and would wipe stored
// state). A bare id is only judged dead when BOTH lanes have
// synced, since it could belong to the unsynced lane. Disabled
// but still-synced models are supported and stay; replacement
// candidates prefer enabled (not disabled) models.

/// Lane spellings that may prefix a stored model id / key a
/// `disabledModels` bucket, per canonical lane.
fn lane_spellings(lane: &str) -> &'static [&'static str] {
    match lane {
        "opencode" => &["oc", "opencode", "zen"],
        _ => &["kc", "kilocode", "kilo"],
    }
}

fn lane_of_prefix(prefix: &str) -> Option<&'static str> {
    LANES
        .into_iter()
        .find(|lane| lane_spellings(lane).contains(&prefix))
}

/// Currently supported models per lane: `Some(ids)` only for a
/// lane with a successful sync on record.
#[derive(Debug, Clone, Default)]
pub struct SupportedModels {
    pub lanes: BTreeMap<String, Option<Vec<String>>>,
}

/// What one prune pass changed (counts only; ids never logged).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PruneCounts {
    pub disabled_removed: usize,
    pub combo_replaced: usize,
    pub combo_removed: usize,
    pub alias_removed: usize,
    pub deprecation_removed: usize,
    pub allowlist_keys_changed: usize,
}

impl PruneCounts {
    #[must_use]
    pub fn raw_changed(&self) -> bool {
        self.disabled_removed
            + self.combo_replaced
            + self.combo_removed
            + self.alias_removed
            + self.deprecation_removed
            > 0
    }
}

enum Verdict {
    Supported,
    Dead,
    /// Cannot judge yet (owning lane never synced): keep.
    Unknown,
}

impl SupportedModels {
    fn lane_ids(&self, lane: &str) -> Option<&[String]> {
        self.lanes.get(lane).and_then(Option::as_deref)
    }

    fn in_lane(&self, lane: &str, bare: &str) -> Verdict {
        match self.lane_ids(lane) {
            None => Verdict::Unknown,
            Some(ids) if ids.iter().any(|id| id == bare) => Verdict::Supported,
            Some(_) => Verdict::Dead,
        }
    }

    /// Judge one stored entry: lane-prefixed, `combo/<name>`, or
    /// bare (Kilo ids themselves contain `/`, so only a known
    /// lane/combo prefix splits).
    fn verdict(&self, entry: &str, combo_names: &[String]) -> Verdict {
        let entry = entry.trim();
        if entry.is_empty() {
            return Verdict::Dead;
        }
        if let Some((prefix, rest)) = entry.split_once('/') {
            if prefix == "combo" {
                return if combo_names
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(rest))
                {
                    Verdict::Supported
                } else {
                    Verdict::Dead
                };
            }
            if let Some(lane) = lane_of_prefix(prefix) {
                // Kilo ids contain slashes: `kc/reflection/beam`
                // rest is the full bare id; also accept a suffix
                // match like failover resolution does.
                return match self.in_lane(lane, rest) {
                    Verdict::Dead => {
                        let suffix = format!("/{rest}");
                        match self.lane_ids(lane) {
                            Some(ids) if ids.iter().any(|id| id.ends_with(&suffix)) => {
                                Verdict::Supported
                            }
                            _ => Verdict::Dead,
                        }
                    }
                    other => other,
                };
            }
        }
        // Bare: supported if either synced lane lists it; dead
        // only when both lanes have synced and neither does.
        let mut unknown = false;
        for lane in LANES {
            match self.in_lane(lane, entry) {
                Verdict::Supported => return Verdict::Supported,
                Verdict::Unknown => unknown = true,
                Verdict::Dead => {}
            }
        }
        if unknown {
            Verdict::Unknown
        } else {
            Verdict::Dead
        }
    }

    /// First supported replacement for a dead entry: same lane
    /// (from its prefix, else inferred from the id shape), first
    /// enabled model there; else first routable (Zen, then Kilo).
    /// The entry's prefix spelling is preserved. `None` when no
    /// lane has a synced model to offer.
    fn replacement(&self, entry: &str, disabled: &BTreeMap<String, Vec<String>>) -> Option<String> {
        let entry = entry.trim();
        let (prefix, bare) = match entry.split_once('/') {
            Some((prefix, rest)) if lane_of_prefix(prefix).is_some() => (Some(prefix), rest),
            // A dead combo/<name> has no lane: first routable.
            Some(("combo", _)) => (None, ""),
            _ => (None, entry),
        };
        let inferred = prefix.and_then(lane_of_prefix).or_else(|| {
            if bare.ends_with("-free") || bare == "big-pickle" {
                Some("opencode")
            } else if bare.contains(":free") || bare.contains('/') {
                Some("kilocode")
            } else {
                None
            }
        });
        let order: Vec<&str> = match inferred {
            Some(lane) => LANES
                .into_iter()
                .filter(|l| *l == lane)
                .chain(LANES.into_iter().filter(|l| *l != lane))
                .collect(),
            None => LANES.into_iter().collect(),
        };
        for lane in order {
            let Some(ids) = self.lane_ids(lane) else {
                continue;
            };
            let off = disabled.get(lane).map_or(&[][..], Vec::as_slice);
            let pick = ids
                .iter()
                .find(|id| !off.contains(id))
                .or_else(|| ids.first());
            if let Some(id) = pick {
                return Some(match prefix {
                    Some(prefix) if lane_of_prefix(prefix) == Some(lane) => {
                        format!("{prefix}/{id}")
                    }
                    _ => id.clone(),
                });
            }
        }
        None
    }
}

/// Disabled bare ids per canonical lane from raw config.
fn disabled_by_lane(raw: &Map<String, Value>) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some(buckets) = raw.get("disabledModels").and_then(Value::as_object) else {
        return out;
    };
    for lane in LANES {
        let mut ids = Vec::new();
        for spelling in lane_spellings(lane) {
            if let Some(list) = buckets.get(*spelling).and_then(Value::as_array) {
                for id in list.iter().filter_map(Value::as_str) {
                    let bare = id
                        .trim()
                        .split_once('/')
                        .filter(|(prefix, _)| lane_of_prefix(prefix) == Some(lane))
                        .map_or(id.trim(), |(_, rest)| rest);
                    if !bare.is_empty() && !ids.iter().any(|seen| seen == bare) {
                        ids.push(bare.to_string());
                    }
                }
            }
        }
        out.insert(lane.to_string(), ids);
    }
    out
}

/// Combo names in raw config (the `combo/<name>` universe).
#[must_use]
pub fn combo_names(raw: &Map<String, Value>) -> Vec<String> {
    raw.get("combos")
        .and_then(Value::as_array)
        .map_or_default(|combos| {
            combos
                .iter()
                .filter_map(|combo| combo.get("name").and_then(Value::as_str))
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                .collect()
        })
}

/// Remove dead `disabledModels` ids in place; empty buckets drop.
fn prune_disabled(
    raw: &mut Map<String, Value>,
    supported: &SupportedModels,
    names: &[String],
    counts: &mut PruneCounts,
) {
    if let Some(buckets) = raw.get_mut("disabledModels").and_then(Value::as_object_mut) {
        let mut empty_buckets = Vec::new();
        for (bucket, list) in buckets.iter_mut() {
            let Some(ids) = list.as_array_mut() else {
                continue;
            };
            let before = ids.len();
            if let Some(lane) = lane_of_prefix(bucket) {
                if supported.lane_ids(lane).is_some() {
                    ids.retain(|id| {
                        id.as_str().is_some_and(|id| {
                            let bare = id
                                .trim()
                                .split_once('/')
                                .filter(|(prefix, _)| lane_of_prefix(prefix) == Some(lane))
                                .map_or(id.trim(), |(_, rest)| rest);
                            matches!(supported.in_lane(lane, bare), Verdict::Supported)
                        })
                    });
                }
            } else if bucket == "combos" || bucket == "combo" {
                ids.retain(|id| {
                    id.as_str().is_some_and(|id| {
                        names
                            .iter()
                            .any(|name| name.eq_ignore_ascii_case(id.trim()))
                    })
                });
            }
            counts.disabled_removed += before - ids.len();
            if ids.is_empty() {
                empty_buckets.push(bucket.clone());
            }
        }
        for bucket in empty_buckets {
            buckets.remove(&bucket);
        }
    }
}

/// Strip/replace dead entries in raw config in place:
/// `disabledModels` dead ids removed, combo members replaced
/// with the first supported same-lane model (deduped, order
/// preserved; removed when nothing supported exists — a combo
/// may be left with an empty model list, never a dead member),
/// aliases to dead targets and deprecations for dead models
/// removed.
pub fn prune_raw(raw: &mut Map<String, Value>, supported: &SupportedModels) -> PruneCounts {
    let mut counts = PruneCounts::default();
    let names = combo_names(raw);
    // Disabled first: replacement candidates read the pruned set.
    prune_disabled(raw, supported, &names, &mut counts);
    let disabled = disabled_by_lane(raw);
    // Combo members: dead -> supported replacement in place.
    if let Some(combos) = raw.get_mut("combos").and_then(Value::as_array_mut) {
        for combo in combos.iter_mut() {
            let Some(models) = combo
                .as_object_mut()
                .and_then(|obj| obj.get_mut("models"))
                .and_then(Value::as_array_mut)
            else {
                continue;
            };
            let mut next: Vec<Value> = Vec::new();
            for model in models.iter() {
                let Some(entry) = model.as_str() else {
                    continue;
                };
                let kept = match supported.verdict(entry, &names) {
                    Verdict::Supported | Verdict::Unknown => Some(entry.trim().to_string()),
                    Verdict::Dead => {
                        if let Some(replacement) = supported.replacement(entry, &disabled) {
                            counts.combo_replaced += 1;
                            Some(replacement)
                        } else {
                            counts.combo_removed += 1;
                            None
                        }
                    }
                };
                if let Some(id) = kept
                    && !next.iter().any(|seen| seen.as_str() == Some(id.as_str()))
                {
                    next.push(Value::String(id));
                }
            }
            *models = next;
        }
    }
    // Aliases whose target is dead.
    if let Some(aliases) = raw.get_mut("modelAliases").and_then(Value::as_object_mut) {
        let before = aliases.len();
        aliases.retain(|_, target| {
            target.as_str().is_none_or(|target| {
                let target =
                    serde_json::from_str::<String>(target).unwrap_or_else(|_| target.to_string());
                !matches!(supported.verdict(&target, &names), Verdict::Dead)
            })
        });
        counts.alias_removed += before - aliases.len();
    }
    // Deprecations for models the provider no longer offers.
    if let Some(rows) = raw
        .get_mut("modelDeprecations")
        .and_then(Value::as_object_mut)
    {
        let before = rows.len();
        rows.retain(|_, row| {
            let provider = row
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let model = row.get("model").and_then(Value::as_str).unwrap_or_default();
            let Some(lane) = lane_of_prefix(provider) else {
                return true;
            };
            !matches!(supported.in_lane(lane, model.trim()), Verdict::Dead)
        });
        counts.deprecation_removed += before - rows.len();
    }
    counts
}

/// Prune one key allowlist. Dead entries drop when a supported
/// entry remains; when every entry is dead the list is replaced
/// with the first supported model — never emptied, because an
/// empty allowlist means "all models". `None` = unchanged.
#[must_use]
pub fn prune_allowlist(
    list: &[String],
    supported: &SupportedModels,
    names: &[String],
    disabled: &BTreeMap<String, Vec<String>>,
) -> Option<Vec<String>> {
    if list.is_empty() {
        return None;
    }
    let mut kept: Vec<String> = Vec::new();
    let mut first_dead: Option<String> = None;
    for entry in list {
        match supported.verdict(entry, names) {
            Verdict::Supported | Verdict::Unknown => {
                let id = entry.trim().to_string();
                if !kept.contains(&id) {
                    kept.push(id);
                }
            }
            Verdict::Dead => {
                if first_dead.is_none() {
                    first_dead = Some(entry.clone());
                }
            }
        }
    }
    let dead = first_dead?;
    if kept.is_empty()
        && let Some(replacement) = supported.replacement(&dead, disabled)
    {
        kept.push(replacement);
    }
    if kept == list { None } else { Some(kept) }
}

/// Disabled map for allowlist replacement candidates.
#[must_use]
pub fn disabled_map(raw: &Map<String, Value>) -> BTreeMap<String, Vec<String>> {
    disabled_by_lane(raw)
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
    fn supported(zen: Option<Vec<&str>>, kilo: Option<Vec<&str>>) -> SupportedModels {
        let mut lanes = BTreeMap::new();
        lanes.insert(
            "opencode".to_string(),
            zen.map(|ids| ids.into_iter().map(str::to_string).collect()),
        );
        lanes.insert(
            "kilocode".to_string(),
            kilo.map(|ids| ids.into_iter().map(str::to_string).collect()),
        );
        SupportedModels { lanes }
    }

    #[test]
    fn prune_strips_dead_disabled_and_replaces_combo_members() {
        let mut raw = raw(r#"{
              "disabledModels": {
                "oc": ["iceman-free", "beam-free", "oc/gone-free"],
                "kilocode": ["kilo-auto/free", "kc/dead/model:free"],
                "combos": ["fast", "ghost"]
              },
              "combos": [
                {"name": "fast", "models": ["beam-free", "iceman-free", "oc/glm-4.7-free", "kc/dead/model:free", "combo/ghost"]},
                {"name": "slow", "models": ["kilo-auto/free"]}
              ],
              "modelAliases": {"old": "beam-free", "live": "big-pickle"},
              "modelDeprecations": {
                "opencode/beam-free": {"provider": "opencode", "model": "beam-free", "status": "deprecated"},
                "opencode/iceman-free": {"provider": "opencode", "model": "iceman-free", "status": "cooling"}
              }
            }"#);
        let sup = supported(
            Some(vec!["big-pickle", "iceman-free"]),
            Some(vec!["kilo-auto/free", "reflection/beam:free"]),
        );
        let counts = prune_raw(&mut raw, &sup);
        // Disabled: beam/gone (zen), dead kilo, ghost combo stripped;
        // live disabled iceman + kilo-auto kept, empty buckets gone.
        assert_eq!(counts.disabled_removed, 4, "{counts:?}");
        assert_eq!(raw["disabledModels"]["oc"], json!(["iceman-free"]));
        assert_eq!(raw["disabledModels"]["kilocode"], json!(["kilo-auto/free"]));
        assert_eq!(raw["disabledModels"]["combos"], json!(["fast"]));
        // Combo: beam-free -> big-pickle (first enabled zen; iceman
        // disabled), iceman kept, oc/glm -> oc/big-pickle deduped
        // against beam replacement? No: prefix differs, kept once;
        // kc/dead -> kc/reflection/beam:free (kilo-auto disabled);
        // combo/ghost -> big-pickle deduped away.
        let fast = raw["combos"][0]["models"].clone();
        assert_eq!(
            fast,
            json!([
                "big-pickle",
                "iceman-free",
                "oc/big-pickle",
                "kc/reflection/beam:free"
            ]),
            "{fast}"
        );
        assert_eq!(counts.combo_replaced, 4, "{counts:?}");
        assert_eq!(raw["combos"][1]["models"], json!(["kilo-auto/free"]));
        assert_eq!(counts.alias_removed, 1);
        assert!(raw["modelAliases"].get("old").is_none());
        assert_eq!(counts.deprecation_removed, 1);
        assert!(
            raw["modelDeprecations"]
                .get("opencode/iceman-free")
                .is_some()
        );
    }

    #[test]
    fn prune_never_judges_unsynced_lane_or_bare_id() {
        let mut raw = raw(r#"{
              "disabledModels": {"kilocode": ["anything:free"], "oc": ["beam-free"]},
              "combos": [{"name": "fast", "models": ["kc/unknown:free", "mystery-model", "beam-free"]}]
            }"#);
        // Only Zen synced: kilo bucket/member and bare mystery
        // (could be Kilo's) stay; bare beam-free also stays
        // because Kilo never synced to rule it out. Zen bucket
        // dead id is stripped (lane-prefixed bucket is judged).
        let sup = supported(Some(vec!["big-pickle"]), None);
        let counts = prune_raw(&mut raw, &sup);
        assert_eq!(counts.disabled_removed, 1, "{counts:?}");
        assert_eq!(raw["disabledModels"]["kilocode"], json!(["anything:free"]));
        assert_eq!(
            raw["combos"][0]["models"],
            json!(["kc/unknown:free", "mystery-model", "beam-free"])
        );
        assert_eq!(counts.combo_replaced, 0);
    }

    #[test]
    fn prune_allowlist_drops_dead_and_replaces_all_dead() {
        let sup = supported(
            Some(vec!["big-pickle", "iceman-free"]),
            Some(vec!["kilo-auto/free"]),
        );
        let names = vec!["fast".to_string()];
        let disabled = BTreeMap::new();
        // Some live: dead dropped, combo entry kept.
        assert_eq!(
            prune_allowlist(
                &[
                    "beam-free".into(),
                    "combo/fast".into(),
                    "iceman-free".into()
                ],
                &sup,
                &names,
                &disabled
            ),
            Some(vec!["combo/fast".to_string(), "iceman-free".to_string()])
        );
        // All dead: replaced with first supported, never emptied
        // (empty allowlist would mean all models).
        assert_eq!(
            prune_allowlist(
                &["beam-free".into(), "glm-4.7-free".into()],
                &sup,
                &names,
                &disabled
            ),
            Some(vec!["big-pickle".to_string()])
        );
        // All live / empty: unchanged.
        assert_eq!(
            prune_allowlist(&["big-pickle".into()], &sup, &names, &disabled),
            None
        );
        assert_eq!(prune_allowlist(&[], &sup, &names, &disabled), None);
    }

    #[test]
    fn prune_combo_empty_when_nothing_supported() {
        let mut raw =
            raw(r#"{"combos": [{"name": "fast", "models": ["beam-free", "kc/dead:free"]}]}"#);
        let sup = supported(Some(vec![]), Some(vec![]));
        let counts = prune_raw(&mut raw, &sup);
        assert_eq!(counts.combo_removed, 2, "{counts:?}");
        assert_eq!(raw["combos"][0]["models"], json!([]));
        assert_eq!(raw["combos"][0]["name"], json!("fast"));
    }
}
