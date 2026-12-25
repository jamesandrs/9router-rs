//! Route-check resolution view.

use std::collections::BTreeMap;

use router_core::config_store::Combo;
use router_providers::zen_catalog::ModelDef;
use serde_json::{Map, Value, json};

use crate::failover::{find_combo, resolve_model};

use super::config::{KNOWN_FOREIGN, LANES, alias_map, error_value, lane_models};

// ---------- route-check ----------

enum Route {
    /// Servable by this lane (canonical provider).
    Lane(&'static str),
    /// Known foreign provider, no connection here.
    Foreign(String),
    /// Prefix names a lane but no such model (Go resolves
    /// by prefix alone; this router dispatches by catalog,
    /// so the verdict is unresolved with the lane named).
    LaneUnknown(&'static str),
    /// Nothing resolves; provider set when a prefix was given.
    Unresolved(Option<String>),
    /// Combo: judge by members.
    Combo(Vec<String>),
}

fn resolve_route(
    catalog: &[ModelDef],
    combos: &[Combo],
    aliases: &BTreeMap<String, String>,
    id: &str,
    depth: usize,
) -> Route {
    if depth > 8 {
        return Route::Unresolved(None);
    }
    if let Some(combo) = find_combo(combos, id, |candidate| {
        resolve_model(catalog, candidate).is_some()
    }) {
        if !combo.models.is_empty() {
            return Route::Combo(combo.models.clone());
        }
        // An empty combo falls through to bare resolution
        // (recorded: passthrough providers claim the id).
        if id.contains('/') {
            return Route::Unresolved(Some("combo".to_string()));
        }
    }
    if let Some(target) = aliases.get(id) {
        return resolve_route(catalog, combos, aliases, target, depth + 1);
    }
    let Some((prefix, model)) = id.split_once('/') else {
        return match resolve_model(catalog, id) {
            Some(found) => match LANES.iter().find(|(source, ..)| *source == found.source) {
                Some((_, canonical, _, _)) => Route::Lane(canonical),
                None => Route::Unresolved(None),
            },
            None => Route::Unresolved(None),
        };
    };
    if prefix.is_empty() || model.is_empty() {
        return Route::Unresolved(None);
    }
    if prefix == "combo" {
        return Route::Unresolved(Some("combo".to_string()));
    }
    if let Some((source, canonical, _, _)) =
        LANES.iter().find(|(source, canonical, lane_prefix, _)| {
            prefix == *canonical || prefix == *lane_prefix || prefix == *source
        })
    {
        let lane: Vec<ModelDef> = lane_models(catalog, source).into_iter().cloned().collect();
        return if resolve_model(&lane, model).is_some() {
            Route::Lane(canonical)
        } else {
            Route::LaneUnknown(canonical)
        };
    }
    if KNOWN_FOREIGN.contains(&prefix) {
        return Route::Foreign(prefix.to_string());
    }
    Route::Unresolved(Some(prefix.to_string()))
}

fn route_verdict(
    catalog: &[ModelDef],
    combos: &[Combo],
    aliases: &BTreeMap<String, String>,
    id: &str,
    depth: usize,
) -> Value {
    match resolve_route(catalog, combos, aliases, id, depth) {
        Route::Lane(provider) => json!({ "routable": true, "provider": provider }),
        Route::Foreign(provider) => json!({
            "routable": false,
            "provider": provider,
            "reason": "no_active_connection",
        }),
        Route::LaneUnknown(provider) => json!({
            "routable": false,
            "provider": provider,
            "reason": "unresolved",
        }),
        Route::Unresolved(provider) => match provider {
            Some(provider) => json!({
                "routable": false,
                "provider": provider,
                "reason": "unresolved",
            }),
            None => json!({ "routable": false, "reason": "unresolved" }),
        },
        Route::Combo(members) => {
            // First servable member wins; otherwise the first
            // resolved provider names the failure (recorded).
            let mut first: Option<Value> = None;
            for member in &members {
                let verdict = route_verdict(catalog, combos, aliases, member.trim(), depth + 1);
                if verdict["routable"].as_bool() == Some(true) {
                    return verdict;
                }
                if first.is_none() && verdict.get("provider").is_some() {
                    first = Some(verdict);
                }
            }
            first.unwrap_or_else(|| json!({ "routable": false, "reason": "unresolved" }))
        }
    }
}

/// `GET /api/models/route-check?id=`: blank id is Go's
/// 400; otherwise `{routable, provider?, reason?}` judged
/// against the live catalog/combos/aliases. Disabled
/// state does not affect the verdict (not recorded in Go;
/// routable is the disabled-filtered surface).
#[must_use]
pub fn route_check_view(
    catalog: &[ModelDef],
    combos: &[Combo],
    raw: &Map<String, Value>,
    id: &str,
) -> (u16, Value) {
    let id = id.trim();
    if id.is_empty() {
        return (
            400,
            error_value("missing id query parameter", "bad_request"),
        );
    }
    let aliases = alias_map(raw);
    (200, route_verdict(catalog, combos, &aliases, id, 0))
}
