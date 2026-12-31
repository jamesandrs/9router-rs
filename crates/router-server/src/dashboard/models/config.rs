//! Lane constants + raw-config read helpers shared by model views.

use std::collections::{BTreeMap, BTreeSet};

use router_providers::zen_catalog::ModelDef;
use serde_json::{Map, Value, json};

/// (source, canonical provider, prefix, label) per lane.
pub(super) const LANES: [(&str, &str, &str, &str); 2] = [
    ("zen", "opencode", "oc", "OpenCode Free"),
    ("kilo", "kilocode", "kc", "Kilo Code"),
];

/// Foreign providers route-check reports as known but
/// unconnected (the recorded set); any other prefix is
/// `unresolved`.
pub(super) const KNOWN_FOREIGN: [&str; 2] = ["claude", "deepseek"];

pub(super) const DEFAULT_CONTEXT_WINDOW: i64 = 128_000;
pub(super) const DEFAULT_MAX_OUTPUT: i64 = 4_096;
pub(super) const REASONING_LEVELS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];

// ---------- raw config helpers ----------

pub(super) fn raw_object<'a>(
    raw: &'a Map<String, Value>,
    key: &str,
) -> Option<&'a Map<String, Value>> {
    raw.get(key).and_then(Value::as_object)
}

/// Strip one leading lane spelling (`oc/`, `opencode/`, …)
/// from a stored id, returning the bare model id.
fn strip_lane_prefix<'a>(id: &'a str, spellings: &[&str]) -> &'a str {
    for spelling in spellings {
        if let Some(rest) = id.strip_prefix(spelling).and_then(|r| r.strip_prefix('/')) {
            return rest;
        }
    }
    id
}

/// Disabled bare ids for one lane/combo bucket set: every
/// bucket spelling in `spellings` contributes its ids,
/// normalized to bare form (Go's disabled index also adds
/// stripped variants; the bare set is what the views test).
pub(super) fn disabled_ids(raw: &Map<String, Value>, spellings: &[&str]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(buckets) = raw_object(raw, "disabledModels") else {
        return out;
    };
    for spelling in spellings {
        let Some(ids) = buckets.get(*spelling).and_then(Value::as_array) else {
            continue;
        };
        for id in ids.iter().filter_map(Value::as_str) {
            let bare = strip_lane_prefix(id.trim(), spellings).trim();
            if !bare.is_empty() {
                out.insert(bare.to_string());
            }
        }
    }
    out
}

pub(super) fn lane_disabled(
    raw: &Map<String, Value>,
    canonical: &str,
    prefix: &str,
) -> BTreeSet<String> {
    disabled_ids(raw, &[prefix, canonical])
}

pub(super) fn combo_disabled(raw: &Map<String, Value>) -> BTreeSet<String> {
    disabled_ids(raw, &["combos", "combo"])
}

/// `modelAliases` as name -> target; JSON-quoted values are
/// unquoted (Go `parseJSONString`), non-strings drop.
pub(super) fn alias_map(raw: &Map<String, Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(aliases) = raw_object(raw, "modelAliases") {
        for (name, value) in aliases {
            if let Some(text) = value.as_str() {
                let target =
                    serde_json::from_str::<String>(text).unwrap_or_else(|_| text.to_string());
                out.insert(name.clone(), target);
            }
        }
    }
    out
}

/// Custom model rows: array form as stored, or object form
/// (Go kv map) sorted by canonical JSON for determinism.
pub(super) fn custom_rows(raw: &Map<String, Value>) -> Vec<Value> {
    match raw.get("customModels") {
        Some(Value::Array(rows)) => rows.clone(),
        Some(Value::Object(rows)) => {
            let mut values: Vec<Value> = rows.values().cloned().collect();
            values.sort_by_key(Value::to_string);
            values
        }
        _ => Vec::new(),
    }
}

pub(super) fn lane_models<'a>(catalog: &'a [ModelDef], source: &str) -> Vec<&'a ModelDef> {
    let mut seen = BTreeSet::new();
    catalog
        .iter()
        .filter(|model| {
            // Legacy AntigravityCLI source heals to canonical;
            // dedupe on the healed `agy/` id.
            let healed;
            let key = if source == "antigravity-cli" {
                healed = ["agy/", "ag/", "antigravity-cli/", "antigravity/"]
                    .iter()
                    .find_map(|prefix| model.id.strip_prefix(prefix))
                    .map_or_else(|| model.id.clone(), |bare| format!("agy/{bare}"));
                healed.as_str()
            } else {
                model.id.as_str()
            };
            (model.source == source
                || (source == "antigravity-cli" && model.source == "antigravity"))
                && seen.insert(key.to_string())
        })
        .collect()
}

pub(super) fn error_value(message: &str, code: &str) -> Value {
    json!({
        "error": {
            "message": message,
            "type": "invalid_request_error",
            "code": code,
        }
    })
}
