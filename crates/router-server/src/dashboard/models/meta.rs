//! Model meta, disabled/alias/custom/deprecation and health views.

use std::collections::BTreeMap;

use router_core::pricing::{SyncedModalities, SyncedPricing};
use router_providers::zen_catalog::ModelDef;
use serde_json::{Map, Value, json};

use super::capabilities::synced_overlay;
use super::config::{
    DEFAULT_CONTEXT_WINDOW, LANES, alias_map, custom_rows, lane_models, raw_object,
};

// ---------- meta ----------

fn meta_entry(
    provider: &str,
    model: &str,
    context_window: i64,
    kind: &str,
    vision: bool,
    reasoning: bool,
    audio_input: bool,
) -> Value {
    json!({
        "provider": provider,
        "model": model,
        "ttftMs": 0,
        "totalMs": 0,
        "samples": 0,
        "contextWindow": context_window,
        "kind": kind,
        "vision": vision,
        "reasoning": reasoning,
        "audioInput": audio_input,
    })
}

/// `GET /api/models/meta`: per-model metadata keyed
/// `"<provider>|<model>"` under both the canonical and
/// prefix spellings (Go republishes the prefix key).
/// Catalog rows carry kind `""` (`jev-1.13-free` is
/// `systemone`, as recorded); custom rows from raw config
/// merge in with their declared kind/caps.
#[must_use]
pub fn meta_view(catalog: &[ModelDef], raw: &Map<String, Value>, synced: &SyncedPricing) -> Value {
    let mut meta = catalog_meta(catalog, synced);
    merge_custom_meta(&mut meta, raw, synced);
    json!({ "meta": meta })
}

fn catalog_meta(catalog: &[ModelDef], synced: &SyncedPricing) -> BTreeMap<String, Value> {
    let mut meta: BTreeMap<String, Value> = BTreeMap::new();
    for (source, canonical, prefix, _) in LANES {
        for model in lane_models(catalog, source) {
            let kind = if model.id == "jev-1.13-free" {
                "systemone"
            } else {
                ""
            };
            // Synced snapshot fills only what the catalog
            // row leaves unset (Go meta caps overlay);
            // own context wins, no 128k default in meta.
            let (flags, context, _) = synced_overlay(model, synced);
            let context = if model.context_window > 0 {
                model.context_window
            } else if context == DEFAULT_CONTEXT_WINDOW
                && synced
                    .lookup_limits(canonical, &model.id)
                    .is_none_or(|l| l.context_window <= 0)
            {
                0
            } else {
                context
            };
            let entry = meta_entry(
                canonical,
                &model.id,
                context,
                kind,
                flags.vision(),
                model.reasoning,
                flags.audio_input(),
            );
            meta.insert(format!("{canonical}|{}", model.id), entry.clone());
            meta.insert(format!("{prefix}|{}", model.id), entry);
        }
    }
    meta
}

fn merge_custom_meta(
    meta: &mut BTreeMap<String, Value>,
    raw: &Map<String, Value>,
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
        if alias.is_empty() || id.is_empty() {
            continue;
        }
        let caps = row.get("caps").and_then(Value::as_object);
        let flag = |key: &str| {
            caps.and_then(|caps| caps.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        let kind = row
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase();
        let declared_context = row
            .get("contextWindow")
            .and_then(Value::as_i64)
            .unwrap_or_default();
        let synced_modalities = synced.lookup_modalities(alias, id);
        let context = if declared_context > 0 {
            declared_context
        } else {
            synced
                .lookup_limits(alias, id)
                .map_or(0, |limits| limits.context_window.max(0))
        };
        let key = format!("{alias}|{id}");
        match meta.get_mut(&key) {
            Some(existing) => {
                if context > 0 {
                    existing["contextWindow"] = json!(context);
                }
                if !kind.is_empty() {
                    existing["kind"] = json!(kind);
                }
                for (field, value) in [
                    (
                        "vision",
                        flag("vision") || synced_modalities.is_some_and(SyncedModalities::vision),
                    ),
                    ("reasoning", flag("reasoning")),
                    (
                        "audioInput",
                        flag("audio")
                            || flag("audioInput")
                            || synced_modalities.is_some_and(SyncedModalities::audio_input),
                    ),
                ] {
                    if value {
                        existing[field] = json!(true);
                    }
                }
            }
            None => {
                meta.insert(
                    key,
                    meta_entry(
                        alias,
                        id,
                        context,
                        &kind,
                        flag("vision") || synced_modalities.is_some_and(SyncedModalities::vision),
                        flag("reasoning"),
                        flag("audio")
                            || flag("audioInput")
                            || synced_modalities.is_some_and(SyncedModalities::audio_input),
                    ),
                );
            }
        }
    }
}

// ---------- disabled / alias / custom / deprecations ----------

/// `GET /api/models/disabled`: the bare bucket map (Go
/// serves the kv scope verbatim, not a `{disabled: …}`
/// wrapper; the UI tolerates the bare form). The
/// `?provider=` ids form is not called by the UI and the
/// Go handler ignores the query, so it is not implemented.
#[must_use]
pub fn disabled_view(raw: &Map<String, Value>) -> Value {
    raw.get("disabledModels")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}))
}

/// `GET /api/models/alias`: `{aliases: {name: target}}`.
#[must_use]
pub fn alias_view(raw: &Map<String, Value>) -> Value {
    json!({ "aliases": alias_map(raw) })
}

/// `GET /api/models/custom`: `{models: [rows]}` from raw
/// config (empty until the writes unit lands).
#[must_use]
pub fn custom_view(raw: &Map<String, Value>) -> Value {
    json!({ "models": custom_rows(raw) })
}

/// `GET /api/models/deprecations[?provider=]`: rows keyed
/// `"<provider>/<model>"`, empty provider/model rows
/// dropped, provider query filters exactly (Go semantics;
/// the echoed `provider` is the trimmed query or `""`).
#[must_use]
pub fn deprecations_view(raw: &Map<String, Value>, provider: &str) -> Value {
    let provider = provider.trim();
    let mut out = Map::new();
    if let Some(rows) = raw_object(raw, "modelDeprecations") {
        for (key, row) in rows {
            let Some(row) = row.as_object() else { continue };
            let text = |field: &str| row.get(field).and_then(Value::as_str).unwrap_or_default();
            let (row_provider, model) = (text("provider"), text("model"));
            if row_provider.is_empty() || model.is_empty() {
                continue;
            }
            if !provider.is_empty() && row_provider != provider {
                continue;
            }
            let mut entry = json!({
                "provider": row_provider,
                "model": model,
                "status": text("status"),
            });
            for field in ["message", "successor", "detectedAt", "cooldownUntil"] {
                let value = text(field);
                if !value.is_empty() {
                    entry[field] = json!(value);
                }
            }
            out.insert(key.clone(), entry);
        }
    }
    json!({ "provider": provider, "deprecations": out })
}

// ---------- health ----------

/// `GET /api/models/health`: `{config, audit, failures}`
/// with Go's config defaults and clamps (intervalMin
/// outside 1..=1440 -> 60, threshold <2 -> 3 and >100 ->
/// 100, scope not history/failed -> history; wrong-typed
/// fields fall back). Audit/failures read from nested
/// `modelHealth.audit` / `modelHealth.failures` raw fields
/// (or `audit`/`failures` inside `modelHealth`).
pub fn health_view(raw: &Map<String, Value>) -> Value {
    let stored = raw_object(raw, "modelHealth");
    let field = |key: &str| stored.and_then(|stored| stored.get(key));
    let enabled = field("enabled").and_then(Value::as_bool).unwrap_or(false);
    let auto_enable = field("autoEnable")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut interval_min = field("intervalMin").and_then(Value::as_i64).unwrap_or(60);
    if !(1..=1440).contains(&interval_min) {
        interval_min = 60;
    }
    let mut threshold = field("threshold").and_then(Value::as_i64).unwrap_or(3);
    if threshold < 2 {
        threshold = 3;
    } else if threshold > 100 {
        threshold = 100;
    }
    let scope = match field("scope").and_then(Value::as_str).map(str::trim) {
        Some("failed") => "failed",
        _ => "history",
    };

    let audit_raw = raw
        .get("modelHealth.audit")
        .or_else(|| field("audit"))
        .and_then(Value::as_array);
    let audit: Vec<Value> = audit_raw.map_or_else(Vec::new, |rows| {
        rows.iter()
            .filter_map(Value::as_object)
            .map(|row| {
                let text = |key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default();
                let mut entry = json!({
                    "provider": text("provider"),
                    "model": text("model"),
                    "action": text("action"),
                    "actor": text("actor"),
                    "at": text("at"),
                });
                let reason = text("reason");
                if !reason.is_empty() {
                    entry["reason"] = json!(reason);
                }
                entry
            })
            .collect()
    });

    let failures_raw = raw
        .get("modelHealth.failures")
        .or_else(|| field("failures"))
        .and_then(Value::as_object);
    let mut failures = Map::new();
    if let Some(rows) = failures_raw {
        for (key, row) in rows {
            // Lenient decode: a bad row still appears, zeroed.
            let row = row.as_object();
            let text = |field: &str| {
                row.and_then(|row| row.get(field))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            };
            let flag = |field: &str| {
                row.and_then(|row| row.get(field))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            };
            let count = row
                .and_then(|row| row.get("count"))
                .and_then(Value::as_i64)
                .unwrap_or_default()
                .max(0);
            let mut entry = json!({
                "count": count,
                "disabledByScheduler": flag("disabledByScheduler"),
                "everProbed": flag("everProbed"),
            });
            for field in ["lastError", "lastFailedAt", "resetAt"] {
                let value = text(field);
                if !value.is_empty() {
                    entry[field] = json!(value);
                }
            }
            failures.insert(key.clone(), entry);
        }
    }

    json!({
        "config": {
            "enabled": enabled,
            "intervalMin": interval_min,
            "threshold": threshold,
            "scope": scope,
            "autoEnable": auto_enable,
        },
        "audit": audit,
        "failures": failures,
    })
}
