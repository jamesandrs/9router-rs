//! Inventory + routable published-model views.

use std::collections::{BTreeMap, BTreeSet};

use router_core::config_store::{Combo, combo_id};
use router_providers::zen_catalog::ModelDef;
use serde_json::{Map, Value, json};

use super::config::{LANES, combo_disabled, lane_disabled, lane_models};

// ---------- inventory ----------

fn inventory_entry(id: &str, name: Option<&str>, disabled: bool) -> Value {
    let mut entry = Map::new();
    entry.insert("id".into(), json!(id));
    if let Some(name) = name.filter(|name| !name.is_empty()) {
        entry.insert("name".into(), json!(name));
    }
    // Go's json/v2 omitempty keeps false booleans.
    entry.insert("custom".into(), json!(false));
    entry.insert("disabled".into(), json!(disabled));
    Value::Object(entry)
}

/// `GET /api/models/inventory`: combos group first (only
/// when combos exist, as in Go), then the two lane groups;
/// entries sorted by id. Disabled ids absent from the synced
/// catalog are dead (provider dropped them): never listed as
/// models again — the provider page surfaces them separately
/// as unavailable/removable from the raw disabled store.
#[must_use]
pub fn inventory_view(catalog: &[ModelDef], combos: &[Combo], raw: &Map<String, Value>) -> Value {
    let mut providers = Vec::new();
    if !combos.is_empty() {
        let disabled = combo_disabled(raw);
        let mut names: Vec<&str> = combos
            .iter()
            .map(|combo| combo.name.as_str())
            .filter(|name| !name.is_empty())
            .collect();
        names.sort_unstable();
        names.dedup();
        let models: Vec<Value> = names
            .iter()
            .map(|name| inventory_entry(name, None, disabled.contains(*name)))
            .collect();
        providers.push(json!({
            "provider": "combos",
            "id": "combos",
            "kind": "combos",
            "label": "Combos",
            "connected": true,
            "active": true,
            "models": models,
        }));
    }
    for (source, canonical, prefix, label) in LANES {
        let disabled = lane_disabled(raw, canonical, prefix);
        let mut entries: BTreeMap<String, Value> = BTreeMap::new();
        for model in lane_models(catalog, source)
            .into_iter()
            .filter(|model| model.kind != "systemone")
        {
            entries.insert(
                model.id.clone(),
                inventory_entry(&model.id, Some(&model.name), disabled.contains(&model.id)),
            );
        }
        providers.push(json!({
            "provider": prefix,
            "id": canonical,
            "label": label,
            "connected": true,
            "active": true,
            "models": entries.into_values().collect::<Vec<_>>(),
        }));
    }
    json!({ "providers": providers })
}

// ---------- routable + /api/models ----------

pub(super) enum Published<'a> {
    Combo(&'a Combo),
    Model(&'a ModelDef),
}

/// The published listing shared by routable and
/// `/api/models`: combos first, then Zen, then Kilo, in
/// catalog order, disabled entries excluded.
pub(super) fn published<'a>(
    catalog: &'a [ModelDef],
    combos: &'a [Combo],
    raw: &Map<String, Value>,
) -> Vec<(String, Published<'a>)> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let disabled_combos = combo_disabled(raw);
    for combo in combos {
        if combo.name.is_empty() || disabled_combos.contains(&combo.name) {
            continue;
        }
        let id = combo_id(&combo.name);
        if seen.insert(id.clone()) {
            out.push((id, Published::Combo(combo)));
        }
    }
    for (source, canonical, prefix, _) in LANES {
        let disabled = lane_disabled(raw, canonical, prefix);
        for model in lane_models(catalog, source) {
            if model.kind == "systemone" || disabled.contains(&model.id) {
                continue;
            }
            if seen.insert(model.id.clone()) {
                out.push((model.id.clone(), Published::Model(model)));
            }
        }
    }
    out
}

/// `GET /api/models/routable`: published ids (combos as
/// `combo/<name>`, models bare), disabled excluded.
#[must_use]
pub fn routable_view(catalog: &[ModelDef], combos: &[Combo], raw: &Map<String, Value>) -> Value {
    let models: Vec<String> = published(catalog, combos, raw)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    json!({ "models": models })
}
