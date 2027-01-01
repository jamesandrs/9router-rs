//! Per-lane model capability map view.

use std::collections::BTreeMap;

use router_core::pricing::SyncedPricing;
use router_providers::zen_catalog::ModelDef;
use serde_json::{Map, Value, json};

use super::capabilities::{CapsFlags, resolve_caps, synced_overlay, thinking_levels};
use super::config::{
    DEFAULT_CONTEXT_WINDOW, DEFAULT_MAX_OUTPUT, LANES, REASONING_LEVELS, custom_rows, error_value,
    lane_models, raw_object,
};

// ---------- caps ----------

/// Caps entry for one catalog row via the shared synced
/// overlay (custom-node branch in routes uses this too —
/// one caps source for every surface).
#[must_use]
pub fn caps_entry_for(model: &ModelDef, synced: &SyncedPricing) -> Value {
    let (flags, context, output) = synced_overlay(model, synced);
    caps_entry(
        CapsFlags::default()
            .with(CapsFlags::VISION, flags.vision())
            .with(CapsFlags::REASONING, model.reasoning)
            .with(CapsFlags::FREE, !model.paid),
        context,
        output,
    )
}

fn caps_entry(flags: CapsFlags, context_window: i64, max_output: i64) -> Value {
    // No clamp up to output: that manufactured ctx=out
    // from output-only declarations. Unknown context
    // beside a known output stays 0.
    json!({
        "vision": flags.vision(),
        "search": flags.search(),
        "reasoning": flags.reasoning(),
        "tools": flags.tools(),
        "jailbreak": false,
        "contextWindow": if context_window > 0 {
            context_window
        } else if max_output > 0 {
            0
        } else {
            DEFAULT_CONTEXT_WINDOW
        },
        // Known context + unknown output: 0 (ctx-only chip),
        // never an invented floor. Floor only when neither
        // limit is known.
        "maxOutput": if max_output > 0 {
            max_output
        } else if context_window > 0 {
            0
        } else {
            DEFAULT_MAX_OUTPUT
        },
        "thinkingLevels": thinking_levels(flags.reasoning()),
        "free": flags.free(),
    })
}

/// Caps entry via the one resolver (listing -> models.dev
/// -> manual -> override); manual/override win.
#[must_use]
pub fn caps_entry_resolved(
    model: &ModelDef,
    raw: &Map<String, Value>,
    synced: &SyncedPricing,
) -> Value {
    let resolved = resolve_caps(model, raw, synced);
    json!({
        "vision": resolved.vision(),
        "search": resolved.search(),
        "reasoning": resolved.reasoning(),
        "tools": resolved.tools(),
        "jailbreak": false,
        "contextWindow": resolved.context,
        "maxOutput": resolved.output,
        "thinkingLevels": resolved.efforts,
        "efforts": resolved.efforts,
        "free": resolved.free(),
    })
}

/// `GET /api/models/caps?provider=`: per-model capability
/// map for one lane. Spellings `oc`/`opencode`/`zen` and
/// `kc`/`kilocode`/`kilo` resolve; missing provider is
/// Go's 400, unknown provider its 404 (compatible-prefix
/// providers get the recorded empty 200). A known lane
/// with an empty catalog returns empty caps (Go has a
/// static catalog; ours is fetched). Custom rows merge
/// when their alias matches the queried spelling or the
/// canonical id (recorded rule): declared flags OR in,
/// catalog limits win on collision.
#[must_use]
pub fn caps_view(
    catalog: &[ModelDef],
    raw: &Map<String, Value>,
    provider: &str,
    synced: &SyncedPricing,
) -> (u16, Value) {
    // OAuth/builtin providers shipped after the lane list:
    // caps must answer for them too (Harry device 2026-12-30:
    // GET /api/models/caps?provider=antigravity 404). Their
    // catalog source is the canonical id itself.
    const EXTRA: [(&str, &str, &str); 8] = [
        ("kiro", "kiro", "kr"),
        ("antigravity-cli", "antigravity-cli", "agy"),
        ("gemini", "gemini", "google"),
        ("tokenharbor", "tokenharbor", "th"),
        ("cf", "cf", "cloudflare-ai"),
        ("glm", "glm", "zai"),
        ("ollama", "ollama", "ollama-cloud"),
        ("ollama-local", "ollama-local", "ollama-local"),
    ];
    // Legacy spelling folds to the canonical id.
    let provider = match provider.trim() {
        "antigravity" | "ag" | "agy" => "antigravity-cli",
        other => other,
    };
    if provider.is_empty() {
        return (400, error_value("provider is required", "bad_request"));
    }
    let lane = LANES
        .iter()
        .map(|(source, canonical, prefix, _)| (*source, *canonical, *prefix))
        .chain(EXTRA)
        .find(|(source, canonical, prefix)| {
            provider == *canonical || provider == *prefix || provider == *source
        });
    let Some((source, canonical, _)) = lane else {
        if provider.starts_with("openai-compatible") || provider.starts_with("anthropic-compatible")
        {
            return (200, json!({ "provider": provider, "caps": {} }));
        }
        return (
            404,
            error_value("unknown provider or no static models", "model_not_found"),
        );
    };
    let mut caps = catalog_caps(catalog, source, raw, synced);
    merge_custom_caps(&mut caps, raw, provider, canonical, synced);
    apply_caps_overrides(&mut caps, raw, canonical, provider);
    (200, json!({ "provider": canonical, "caps": caps }))
}

fn catalog_caps(
    catalog: &[ModelDef],
    source: &str,
    raw: &Map<String, Value>,
    synced: &SyncedPricing,
) -> BTreeMap<String, Value> {
    let mut caps: BTreeMap<String, Value> = BTreeMap::new();
    for model in lane_models(catalog, source)
        .into_iter()
        .filter(|model| model.kind != "systemone")
    {
        // Go caps reads GetCapabilitiesDetailForModel:
        // synced modalities turn vision on, synced limits
        // fill unset sides before the 128k/4k defaults.
        let entry = caps_entry_resolved(model, raw, synced);
        // Heal legacy Antigravity ids to `agy/…` keys.
        let healed_id = if source == "antigravity-cli" {
            ["agy/", "ag/", "antigravity-cli/", "antigravity/"]
                .iter()
                .find_map(|prefix| model.id.strip_prefix(prefix))
                .map_or_else(|| model.id.clone(), |bare| format!("agy/{bare}"))
        } else {
            model.id.clone()
        };
        caps.insert(healed_id, entry.clone());
        // UI rows key bare ids while catalog ids may carry
        // the lane prefix (ag/ kr/ gemini/ tokenharbor/):
        // answer both spellings or caps never render.
        if let Some(bare) = model.id.split_once('/').map(|(_, bare)| bare)
            && !bare.is_empty()
        {
            caps.entry(bare.to_string()).or_insert(entry);
        }
    }
    caps
}

fn merge_custom_caps(
    caps: &mut BTreeMap<String, Value>,
    raw: &Map<String, Value>,
    provider: &str,
    canonical: &str,
    synced: &SyncedPricing,
) {
    for row in custom_rows(raw) {
        let Some(row) = row.as_object() else { continue };
        let (Some(alias), Some(id)) = (
            row.get("providerAlias").and_then(Value::as_str),
            row.get("id").and_then(Value::as_str),
        ) else {
            continue;
        };
        if alias != provider && alias != canonical {
            continue;
        }
        let declared = row.get("caps").and_then(Value::as_object);
        let flag = |key: &str| {
            declared
                .and_then(|caps| caps.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        if let Some(existing) = caps.get_mut(id) {
            for (field, value) in [
                ("vision", flag("vision")),
                ("search", flag("search")),
                ("reasoning", flag("reasoning")),
            ] {
                if value {
                    existing[field] = json!(true);
                }
            }
            // Limits stay the catalog's on collision (Go
            // mergeDeclaredCaps); the resolver already
            // applied any valid manual declaration.
            if existing["reasoning"].as_bool() == Some(true)
                && existing["thinkingLevels"]
                    .as_array()
                    .is_some_and(Vec::is_empty)
            {
                existing["thinkingLevels"] = json!(REASONING_LEVELS);
            }
        } else {
            // Manual-only row through the one resolver so
            // baked equal/contradictory/whole-window pairs
            // heal exactly like custom-node caps.
            let model = ModelDef {
                id: id.to_string(),
                source: alias.to_string(),
                paid: true,
                input: vec!["text".to_string()],
                ..ModelDef::default()
            };
            caps.insert(id.to_string(), caps_entry_resolved(&model, raw, synced));
        }
    }
}

fn apply_caps_overrides(
    caps: &mut BTreeMap<String, Value>,
    raw: &Map<String, Value>,
    canonical: &str,
    provider: &str,
) {
    // Per-model caps overrides (stub sweep) merge over the
    // detected block: pinned fields win, Auto fields keep
    // the detected value.
    if let Some(all) = raw_object(raw, "modelCapsOverrides") {
        for spelling in [canonical, provider] {
            let Some(models) = all.get(spelling).and_then(Value::as_object) else {
                continue;
            };
            for (model, override_caps) in models {
                let Some(override_caps) = override_caps.as_object() else {
                    continue;
                };
                let entry = caps
                    .entry(model.clone())
                    .or_insert_with(|| caps_entry(CapsFlags::default(), 0, 0));
                for (field, value) in override_caps {
                    entry[field] = value.clone();
                }
                if entry["reasoning"].as_bool() == Some(true)
                    && entry["thinkingLevels"]
                        .as_array()
                        .is_some_and(Vec::is_empty)
                {
                    entry["thinkingLevels"] = json!(REASONING_LEVELS);
                }
                if entry["reasoning"].as_bool() == Some(false) {
                    entry["thinkingLevels"] = json!([]);
                }
                // Context-only override on a seeded floor
                // entry: output unknown, not 4k beside ctx.
                if override_caps.contains_key("contextWindow")
                    && !override_caps.contains_key("maxOutput")
                    && entry["maxOutput"].as_i64() == Some(DEFAULT_MAX_OUTPUT)
                    && entry["contextWindow"].as_i64() != Some(DEFAULT_CONTEXT_WINDOW)
                {
                    entry["maxOutput"] = json!(0);
                }
            }
        }
    }
}

/// Caps map for one custom provider node: its synced
/// catalog rows plus manual-only custom rows (a row the
/// listing never published still renders its declared
/// caps instead of all-false/0). Keys are the published
/// prefixed id and the bare id.
#[must_use]
pub fn custom_node_caps(
    catalog: &[ModelDef],
    raw: &Map<String, Value>,
    node_id: &str,
    prefix: &str,
    synced: &SyncedPricing,
) -> Map<String, Value> {
    let mut caps = Map::new();
    for model in catalog.iter().filter(|m| m.source == prefix) {
        let entry = caps_entry_resolved(model, raw, synced);
        caps.insert(model.id.clone(), entry.clone());
        if let Some(bare) = model.id.strip_prefix(&format!("{prefix}/")) {
            caps.entry(bare.to_string()).or_insert(entry);
        }
    }
    for row in custom_rows(raw) {
        let Some(row) = row.as_object() else { continue };
        let (Some(alias), Some(id)) = (
            row.get("providerAlias").and_then(Value::as_str),
            row.get("id").and_then(Value::as_str),
        ) else {
            continue;
        };
        if alias != node_id && alias != prefix {
            continue;
        }
        let bare = id.strip_prefix(&format!("{prefix}/")).unwrap_or(id);
        if caps.contains_key(bare) {
            continue;
        }
        // Synthetic catalog row so the one resolver applies
        // the manual declaration (and its heal rules).
        let model = ModelDef {
            id: format!("{prefix}/{bare}"),
            source: prefix.to_string(),
            paid: true,
            input: vec!["text".to_string()],
            ..ModelDef::default()
        };
        let entry = caps_entry_resolved(&model, raw, synced);
        caps.insert(model.id.clone(), entry.clone());
        caps.entry(bare.to_string()).or_insert(entry);
    }
    caps
}
