//! RTK config migration + enable map + stats marker (R7).
//!
//! Persisted shape (raw config top level, healed on
//! settings write / import, read in-memory healed on
//! every request so a legacy file works before its
//! first write):
//!
//! - `rtkFilterEnabled`: sparse map catalog-id -> bool.
//!   Absent id = enabled (default all enabled); only
//!   `false` entries for known catalog ids (62 TOML
//!   filter names + 82 claimed handler commands) are
//!   kept. Unknown names / non-bool values drop.
//! - `rtkStatsMarker`: `{version: 2, estimator:
//!   "bytes/4", sinceMs}` recording when the unified
//!   estimator totals start being marked. Totals are
//!   preserved across the R6 estimator break; the
//!   marker only states that pre-marker totals may
//!   mix the legacy dual estimator. A valid existing
//!   marker is never rewritten.
//!
//! Legacy Go/JS fields map or drop, logged by count:
//! `rtkFilters` (old filter ids: exact catalog namesake,
//! else handler-prefix / `test-<handler>` / curated
//! specials, else dropped), `rtkCategories`
//! (git/build/test/package/docker/system -> the handler
//! commands of that family), and the dead knobs
//! `rtkMode`/`rtkMaxLines`/`rtkMaxChars`/
//! `rtkDeduplicate`/`rtkRawRetention`/`rtkIntensity`
//! (original RTK is on/off with fixed pipeline limits
//! and no raw retention; nothing to map them to).
//! The plugin toggle stays default-off; bypass and
//! unknown-command passthrough are untouched.

use std::collections::BTreeSet;
use std::io::Write as _;

use serde_json::{Map, Value, json};

use super::catalog::{builtin, builtin_warnings};
use super::handlers::{CHECK_COMMANDS, HANDLER_COMMANDS, OPS_COMMANDS};

/// Raw-config key for the sparse enable map.
pub const ENABLE_KEY: &str = "rtkFilterEnabled";
/// Raw-config key for the stats discontinuity marker.
pub const MARKER_KEY: &str = "rtkStatsMarker";
/// Marker version: 2 = unified bytes/4 estimator (R6+).
pub const MARKER_VERSION: i64 = 2;

/// Legacy fields removed by the heal (mapped first
/// where a mapping exists, see module docs).
const LEGACY_KEYS: [&str; 8] = [
    "rtkMode",
    "rtkMaxLines",
    "rtkMaxChars",
    "rtkDeduplicate",
    "rtkCategories",
    "rtkFilters",
    "rtkRawRetention",
    "rtkIntensity",
];

/// Legacy category -> handler commands of that family.
/// Approximate by design: the Go categories grouped
/// JSON filters, the original engine groups command
/// handlers; disabling a category disables its family.
fn legacy_category_commands(category: &str) -> &'static [&'static str] {
    match category {
        "git" => &["git", "gh", "glab", "diff", "log"],
        "build" => &[
            "cargo", "go", "tsc", "next", "gradle", "gradlew", "mvn", "mvnw", "sbt", "dotnet", "ng",
        ],
        "test" => &[
            "cargo",
            "pytest",
            "vitest",
            "jest",
            "mocha",
            "playwright",
            "ctest",
            "rspec",
            "phpunit",
            "pest",
            "rake",
            "artisan",
        ],
        "package" => &[
            "npm", "npx", "pnpm", "pip", "pip3", "yarn", "bun", "bunx", "uv", "deno",
        ],
        "docker" => &["docker", "kubectl", "aws", "oc"],
        "system" => &[
            "ls", "tree", "find", "grep", "rg", "cat", "head", "tail", "wc", "env", "psql", "curl",
            "wget", "summary", "json", "deps", "read", "format", "err", "smart",
        ],
        _ => &[],
    }
}

/// Curated old-id -> catalog-id specials whose prefix
/// rule would miss or misroute.
fn legacy_special(id: &str) -> Option<&'static str> {
    match id {
        "shell-ls" => Some("ls"),
        "shell-grep" => Some("grep"),
        "shell-find" => Some("find"),
        "json-output" => Some("json"),
        "sql-result" => Some("psql"),
        "docker-ps" | "docker-logs" | "docker-build" => Some("docker"),
        "kubectl-logs" => Some("kubectl"),
        "npm-install" | "npm-ls" | "npm-audit" => Some("npm"),
        "pip" => Some("pip"),
        "uv-sync" => Some("uv"),
        _ => None,
    }
}

/// Every catalog id a toggle may name: 62 TOML filter
/// names + claimed handler commands (144 total).
#[must_use]
pub fn catalog_ids() -> BTreeSet<String> {
    let mut ids: BTreeSet<String> = builtin()
        .inventory()
        .into_iter()
        .map(|info| info.name.to_string())
        .collect();
    for name in HANDLER_COMMANDS
        .iter()
        .chain(CHECK_COMMANDS)
        .chain(OPS_COMMANDS)
    {
        ids.insert((*name).to_string());
    }
    ids
}

/// Claimed handler commands, sorted (82).
#[must_use]
pub fn handler_commands() -> BTreeSet<&'static str> {
    HANDLER_COMMANDS
        .iter()
        .chain(CHECK_COMMANDS)
        .chain(OPS_COMMANDS)
        .copied()
        .collect()
}

fn map_legacy_id(id: &str, catalog: &BTreeSet<String>) -> Option<String> {
    if catalog.contains(id) {
        return Some(id.to_string());
    }
    if let Some(special) = legacy_special(id) {
        return catalog.contains(special).then(|| special.to_string());
    }
    // test-cargo -> cargo, git-status -> git, …
    let candidate = id.strip_prefix("test-").unwrap_or(id);
    let head = candidate.split('-').next().unwrap_or(candidate);
    if handler_commands().contains(head) {
        return Some(head.to_string());
    }
    None
}

/// Heal report counts, logged on write/import.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HealReport {
    /// Legacy entries mapped into the enable map.
    pub mapped: usize,
    /// Entries dropped (unknown id/category/value).
    pub dropped: usize,
    /// Legacy keys removed.
    pub legacy_keys: usize,
    /// Marker created by this heal.
    pub marker_created: bool,
}

fn bool_map(value: Option<&Value>) -> Vec<(String, bool)> {
    value
        .and_then(Value::as_object)
        .map_or_else(Vec::new, |map| {
            map.iter()
                .filter_map(|(key, value)| value.as_bool().map(|b| (key.clone(), b)))
                .collect()
        })
}

/// R8 custom filter ids are namespaced `user:<name>` /
/// `project:<name>`; the enable map keeps pattern-valid
/// ones even when the file is absent/untrusted, so a
/// disable survives trust cycles.
#[must_use]
pub fn is_custom_id(id: &str) -> bool {
    let Some((source, name)) = id.split_once(':') else {
        return false;
    };
    matches!(source, "user" | "project")
        && !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Disabled catalog ids from a raw config map, legacy
/// fields mapped in-memory (heal-on-load read path).
#[must_use]
pub fn disabled_from_raw(raw: &Map<String, Value>) -> BTreeSet<String> {
    let catalog = catalog_ids();
    let mut disabled = BTreeSet::new();
    for (id, enabled) in bool_map(raw.get(ENABLE_KEY)) {
        if !enabled && (catalog.contains(&id) || is_custom_id(&id)) {
            disabled.insert(id);
        }
    }
    for (id, enabled) in bool_map(raw.get("rtkFilters")) {
        if !enabled && let Some(mapped) = map_legacy_id(&id, &catalog) {
            disabled.insert(mapped);
        }
    }
    for (category, enabled) in bool_map(raw.get("rtkCategories")) {
        if !enabled {
            for command in legacy_category_commands(&category) {
                if catalog.contains(*command) {
                    disabled.insert((*command).to_string());
                }
            }
        }
    }
    disabled
}

/// Valid persisted marker, if present and well-formed.
#[must_use]
pub fn stats_marker(raw: &Map<String, Value>) -> Option<Value> {
    let marker = raw.get(MARKER_KEY)?.as_object()?;
    let version = marker.get("version")?.as_i64()?;
    let estimator = marker.get("estimator")?.as_str()?;
    let since_ms = marker.get("sinceMs")?.as_i64()?;
    (version == MARKER_VERSION && estimator == "bytes/4" && since_ms >= 0).then(|| {
        json!({
            "version": version,
            "estimator": estimator,
            "sinceMs": since_ms,
        })
    })
}

/// Heal a raw config map in place: normalize the enable
/// map (sparse, known ids, false only), map/drop legacy
/// fields, and stamp the stats marker when absent
/// (`create_marker` false for export, which must not
/// invent a timestamp). Counts are logged when any
/// legacy entry was mapped or dropped.
pub fn heal_raw(raw: &mut Map<String, Value>, now_ms: i64, create_marker: bool) -> HealReport {
    let catalog = catalog_ids();
    let mut report = HealReport::default();
    let mut disabled: BTreeSet<String> = BTreeSet::new();
    // Current map: unknown ids / non-bool values drop.
    if let Some(map) = raw.get(ENABLE_KEY).and_then(Value::as_object) {
        for (id, value) in map {
            match value.as_bool() {
                Some(false) if catalog.contains(id) || is_custom_id(id) => {
                    disabled.insert(id.clone());
                }
                Some(true) if catalog.contains(id) || is_custom_id(id) => {}
                _ => report.dropped += 1,
            }
        }
    } else if raw.contains_key(ENABLE_KEY) {
        report.dropped += 1;
    }
    // Legacy filter ids.
    for (id, enabled) in bool_map(raw.get("rtkFilters")) {
        if enabled {
            continue;
        }
        match map_legacy_id(&id, &catalog) {
            Some(mapped) => {
                if disabled.insert(mapped) {
                    report.mapped += 1;
                }
            }
            None => report.dropped += 1,
        }
    }
    // Legacy categories.
    for (category, enabled) in bool_map(raw.get("rtkCategories")) {
        if enabled {
            continue;
        }
        let commands = legacy_category_commands(&category);
        if commands.is_empty() {
            report.dropped += 1;
            continue;
        }
        report.mapped += 1;
        for command in commands {
            if catalog.contains(*command) {
                disabled.insert((*command).to_string());
            }
        }
    }
    for key in LEGACY_KEYS {
        if raw.remove(key).is_some() {
            report.legacy_keys += 1;
        }
    }
    if disabled.is_empty() {
        raw.remove(ENABLE_KEY);
    } else {
        let map: Map<String, Value> = disabled
            .iter()
            .map(|id| (id.clone(), Value::Bool(false)))
            .collect();
        raw.insert(ENABLE_KEY.to_string(), Value::Object(map));
    }
    if stats_marker(raw).is_none() {
        raw.remove(MARKER_KEY);
        if create_marker {
            raw.insert(
                MARKER_KEY.to_string(),
                json!({
                    "version": MARKER_VERSION,
                    "estimator": "bytes/4",
                    "sinceMs": now_ms.max(0),
                }),
            );
            report.marker_created = true;
        }
    }
    if report.mapped > 0 || report.dropped > 0 || report.legacy_keys > 0 {
        let _ = writeln!(
            std::io::stderr().lock(),
            "rtk config heal: mapped {} legacy entries, dropped {}, removed {} legacy keys",
            report.mapped,
            report.dropped,
            report.legacy_keys
        );
    }
    report
}

/// Doctor section: toggle, catalog counts, disabled
/// names, catalog warnings, stats marker, custom
/// sources. Counts/names only, no content.
#[must_use]
pub fn doctor_line(raw: &Map<String, Value>, enabled: bool) -> String {
    doctor_line_custom(raw, enabled, None)
}

/// [`doctor_line`] with R8 custom source state.
#[must_use]
pub fn doctor_line_custom(
    raw: &Map<String, Value>,
    enabled: bool,
    custom: Option<&super::custom::LoadedSources>,
) -> String {
    let disabled = disabled_from_raw(raw);
    let handlers = handler_commands().len();
    let toml = builtin().len();
    let marker = stats_marker(raw).map_or_else(
        || "absent (pre-R7 totals may mix estimators)".to_string(),
        |marker| {
            format!(
                "v{} bytes/4 since {}",
                marker["version"].as_i64().unwrap_or(MARKER_VERSION),
                marker["sinceMs"].as_i64().unwrap_or(0)
            )
        },
    );
    let disabled_text = if disabled.is_empty() {
        "none".to_string()
    } else {
        disabled.iter().cloned().collect::<Vec<_>>().join(",")
    };
    let custom_text = custom.map_or_else(
        || "custom filters not loaded".to_string(),
        super::custom::LoadedSources::doctor_fragment,
    );
    format!(
        "rtk: {} catalog {toml} TOML + {handlers} handlers ({}), disabled {} [{disabled_text}], \
         warnings {}, stats marker {marker}, {custom_text}",
        if enabled { "enabled" } else { "disabled" },
        toml + handlers,
        disabled.len(),
        builtin_warnings().len(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn raw(value: &Value) -> Map<String, Value> {
        value.as_object().expect("object").clone()
    }

    #[test]
    fn catalog_is_144_and_default_all_enabled() {
        assert_eq!(catalog_ids().len(), 144);
        assert_eq!(handler_commands().len(), 82);
        assert!(disabled_from_raw(&Map::new()).is_empty());
    }

    #[test]
    fn heal_maps_legacy_and_drops_unknown() {
        let mut map = raw(&json!({
            "rtkEnabled": true,
            "rtkMode": "advance",
            "rtkMaxLines": 50,
            "rtkRawRetention": "always",
            "rtkFilters": {
                "git-status": false,
                "test-cargo": false,
                "make": false,
                "generic-output": false,
                "nope": false,
                "ls": true
            },
            "rtkCategories": { "docker": false, "bogus": false },
            "rtkFilterEnabled": { "pytest": false, "unknown-x": false, "git": "no" }
        }));
        let report = heal_raw(&mut map, 1_700_000_000_000, true);
        let disabled = disabled_from_raw(&map);
        for id in ["git", "cargo", "make", "docker", "kubectl", "pytest"] {
            assert!(disabled.contains(id), "{id} in {disabled:?}");
        }
        assert!(!disabled.contains("ls"));
        assert!(report.mapped >= 4, "{report:?}");
        assert!(report.dropped >= 3, "{report:?}");
        assert_eq!(report.legacy_keys, 5);
        for key in LEGACY_KEYS {
            assert!(!map.contains_key(key), "{key}");
        }
        // Sparse map: false entries only, known ids only.
        let stored = map[ENABLE_KEY].as_object().expect("map");
        assert!(stored.values().all(|v| v == &Value::Bool(false)));
        assert!(stored.keys().all(|id| catalog_ids().contains(id)));
        // Marker stamped once, preserved on re-heal.
        assert_eq!(map[MARKER_KEY]["version"], json!(2));
        assert_eq!(map[MARKER_KEY]["sinceMs"], json!(1_700_000_000_000i64));
        let again = heal_raw(&mut map, 1_800_000_000_000, true);
        assert!(!again.marker_created);
        assert_eq!(map[MARKER_KEY]["sinceMs"], json!(1_700_000_000_000i64));
    }

    #[test]
    fn export_heal_never_invents_marker() {
        let mut map = raw(&json!({ "rtkFilters": { "git-log": false } }));
        heal_raw(&mut map, 123, false);
        assert!(!map.contains_key(MARKER_KEY));
        assert!(disabled_from_raw(&map).contains("git"));
    }

    #[test]
    fn doctor_line_counts() {
        let map = raw(&json!({
            "rtkFilterEnabled": { "cargo": false },
            "rtkStatsMarker": { "version": 2, "estimator": "bytes/4", "sinceMs": 42 }
        }));
        let line = doctor_line(&map, true);
        assert!(line.contains("rtk: enabled"), "{line}");
        assert!(line.contains("62 TOML + 82 handlers (144)"), "{line}");
        assert!(line.contains("disabled 1 [cargo]"), "{line}");
        assert!(line.contains("warnings 0"), "{line}");
        assert!(line.contains("marker v2 bytes/4 since 42"), "{line}");
        assert!(line.contains("custom filters not loaded"), "{line}");
    }
}
