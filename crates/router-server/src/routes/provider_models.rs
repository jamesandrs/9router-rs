//! Provider-models envelopes: picker entries with
//! resolved caps and the Kiro/Antigravity sync-truth
//! envelope (split from `provider` for file size).

use crate::{AppState, Json, Response, Value, catalog_snapshot, json};

/// Picker entry with resolved caps: thinking/vision icon
/// fields were absent, so combo picker showed no
/// thinking icon for oc/kc/gemini/harbor (Harry).
pub(crate) fn provider_model_entry(state: &AppState, model: &crate::ModelDef, bare: &str) -> Value {
    let raw = crate::fresh_raw(state);
    let synced = super::catalog::synced_snapshot(state);
    let resolved = crate::dashboard::models::resolve_caps(model, &raw, &synced);
    let mut entry = json!({
        "id": bare,
        "paid": model.paid,
        "free": !model.paid,
        "isFree": !model.paid,
        "isVL": resolved.vision(),
        "isReasoning": resolved.reasoning(),
        "contextLength": resolved.context,
        "contextWindow": resolved.context,
        "maxOutput": resolved.output,
        "maxOutputTokens": resolved.output,
        "max_completion_tokens": resolved.output,
        "capabilities": crate::dashboard::models::resolved_capabilities_value(&resolved),
    });
    // Listing-declared limits, distinct from the resolved
    // values above (which include defaults): import must
    // bake only what the listing declared, or a resolved
    // 128k default becomes a stale manual pin.
    if model.context_window > 0 {
        entry["declaredContextWindow"] = json!(model.context_window);
    }
    // Whole-window output is the context restated, not a
    // declared cap: never emit it for import to bake.
    if model.max_tokens > 0
        && (model.context_window == 0 || model.max_tokens < model.context_window)
    {
        entry["declaredMaxOutput"] = json!(model.max_tokens);
    }
    if !model.name.is_empty() && model.name != bare {
        entry["name"] = json!(model.name);
    }
    if resolved.reasoning() {
        entry["thinking_levels"] = json!(resolved.efforts);
        entry["thinkingLevels"] = json!(resolved.efforts);
    }
    entry
}

/// Kiro/Antigravity provider-models envelope with sync
/// truth: mode persisted, last sync time, plan-limited
/// when a sync-all listing still contains only free-plan
/// rows (upstream listing is plan-scoped — same list as
/// free is then correct, but must say so).
pub(crate) fn oauth_provider_models(state: &AppState, id: &str) -> Response {
    oauth_provider_models_for(state, id, id)
}

/// Same envelope keyed by one `OAuth` connection id
/// (`kiro-<hash>` / `antigravity-<hash>`): the dashboard
/// picker/import asks per connection, and answering the
/// Zen/Kilo-free 501 gap for a real account broke both
/// (Harry device log). `provider` is the account's lane;
/// `connection_id` rides back verbatim.
pub(crate) fn oauth_provider_models_for(
    state: &AppState,
    provider_id: &str,
    connection_id: &str,
) -> Response {
    let id = provider_id;
    let (provider, prefix) = match id {
        "kiro" | "kr" => ("kiro", "kr/"),
        "minimax-code" | "mmc" => ("minimax-code", "mmc/"),
        "minimax-code-global" | "mmg" => ("minimax-code-global", "mmg/"),
        "qoder" | "qd" => ("qoder", "qd/"),
        "qoder-cn" | "qdcn" => ("qoder-cn", "qdcn/"),
        "qoder-team" | "qdteam" => ("qoder-team", "qdteam/"),
        "workbuddy" | "wb" => ("workbuddy", "wb/"),
        "codebuddy-cn" | "cbcn" => ("codebuddy-cn", "cbcn/"),
        "codebuddy-intl" | "cbai" => ("codebuddy-intl", "cbai/"),
        _ => ("antigravity-cli", "agy/"),
    };
    let models: Vec<Value> = catalog_snapshot(state)
        .iter()
        .filter(|model| model.source == provider)
        .map(|model| {
            let bare = model.id.strip_prefix(prefix).unwrap_or(&model.id);
            provider_model_entry(state, model, bare)
        })
        .collect();
    let active_ids = match provider {
        "kiro" => crate::kiro::active_ids(state),
        "minimax-code"
        | "minimax-code-global"
        | "qoder"
        | "qoder-cn"
        | "qoder-team"
        | "workbuddy"
        | "codebuddy-cn"
        | "codebuddy-intl" => crate::checkin::active_accounts(state, &[provider])
            .into_iter()
            .map(|creds| creds.id)
            .collect(),
        _ => crate::antigravity::active_ids(state),
    };
    let (lane, connections) = state.model_sync.lock().map_or_else(
        |_| {
            (
                router_providers::models_sync::SyncedProvider::default(),
                serde_json::Map::new(),
            )
        },
        |store| {
            // Per-connection sync truth: plan-limited is scoped
            // to the account whose listing is free-only, never
            // smeared over a paid sibling (Harry 2026-12-30).
            let mut connections = serde_json::Map::new();
            for conn_id in &active_ids {
                let conn = store.lane(&crate::sync::models::connection_key(provider, conn_id));
                let conn_synced = conn.synced_at_ms.is_some();
                connections.insert(
                    conn_id.clone(),
                    json!({
                        "synced": conn_synced,
                        "freeOnly": conn.free_only,
                        "lastSyncedAt": conn.synced_at_ms.map(crate::dashboard::api::format_rfc3339),
                        "modelCount": conn.models.len(),
                        "planLimited": conn_synced && !conn.free_only
                            && !conn.models.is_empty()
                            && conn.models.iter().all(|m| !m.paid),
                        "lastError": conn.error,
                    }),
                );
            }
            (store.lane(provider), connections)
        },
    );
    let synced = lane.synced_at_ms.is_some();
    // Aggregate plan-limited only when the union itself is
    // free-only; a paid sibling's models clear it.
    let plan_limited =
        synced && !lane.free_only && !models.is_empty() && models.iter().all(|m| m["free"] == true);
    Json(json!({
        "provider": provider,
        "connectionId": connection_id,
        "models": models,
        "sync": {
            "synced": synced,
            "freeOnly": lane.free_only,
            "lastSyncedAt": lane.synced_at_ms.map(crate::dashboard::api::format_rfc3339),
            "modelCount": models.len(),
            "planLimited": plan_limited,
            "lastError": lane.error,
            "connections": connections,
        },
    }))
    .into_response()
}

/// Sync-truth envelope for a built-in materialized node
/// (cf/glm/ollama/gemini/tokenharbor): the dashboard renders
/// the synced list + meta line from this, like the `OAuth`
/// lanes. Without it the page could not tell synced from
/// never-synced (Harry 2026-12-31: no sync models shown).
pub(crate) fn builtin_sync_view(state: &AppState, node_id: &str, model_count: usize) -> Value {
    let lane = state.model_sync.lock().map_or_else(
        |_| router_providers::models_sync::SyncedProvider::default(),
        |store| store.lane(node_id),
    );
    json!({
        "synced": lane.synced_at_ms.is_some(),
        "freeOnly": lane.free_only,
        "lastSyncedAt": lane.synced_at_ms.map(crate::dashboard::api::format_rfc3339),
        "modelCount": model_count,
        "planLimited": false,
        "lastError": lane.error,
    })
}
