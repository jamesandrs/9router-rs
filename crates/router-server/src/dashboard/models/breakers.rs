//! Model breaker (cooldown) view.

use router_providers::zen_catalog::ModelDef;
use serde_json::{Value, json};

use crate::failover::resolve_model;

use super::config::LANES;

// ---------- model breakers ----------

/// `GET /api/model-breakers`: `{models: [...]}` from the
/// failover cooldown snapshot (`Cooldowns::snapshot`).
/// Only actively cooling models appear (empty when none);
/// provider is the catalog lane, `unknown` for ids the
/// catalog no longer carries. Sorted by provider, model.
#[must_use]
pub fn model_breakers_view(
    cooldowns: &[(String, i64)],
    catalog: &[ModelDef],
    now_ms: i64,
) -> Value {
    let mut models: Vec<Value> = cooldowns
        .iter()
        .filter(|(_, until)| *until > now_ms)
        .map(|(key, until)| {
            // Canonical cooldown key `provider/model` (F1);
            // bare legacy keys resolve via catalog.
            let (provider, id) = match key.split_once('/') {
                Some((provider, rest))
                    if LANES
                        .iter()
                        .any(|(_, canonical, ..)| *canonical == provider) =>
                {
                    (provider, rest)
                }
                _ => (
                    resolve_model(catalog, key)
                        .and_then(|model| {
                            LANES
                                .iter()
                                .find(|(source, ..)| *source == model.source)
                                .map(|(_, canonical, _, _)| *canonical)
                        })
                        .unwrap_or("unknown"),
                    key.as_str(),
                ),
            };
            json!({
                "provider": provider,
                "model": id,
                "state": "cooling",
                "failures": 0,
                "cooldowns": 1,
                "retryAfterMs": until - now_ms,
            })
        })
        .collect();
    models.sort_by(|a, b| {
        (a["provider"].as_str(), a["model"].as_str())
            .cmp(&(b["provider"].as_str(), b["model"].as_str()))
    });
    json!({ "models": models })
}
