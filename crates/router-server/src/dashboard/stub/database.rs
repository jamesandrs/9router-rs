use super::caps::normalize_caps_override;
use super::input::{canonical_provider, parse_object};
use super::overrides::normalize_overrides;
use crate::dashboard::writes::{WriteOutcome, ok, ok_no_write};
use serde_json::{Map, Value, json};

// ---------- database export / import ----------

/// Secret keys never export: the unified 1b-0 denylist
/// (settings view + export + import share it; sealed
/// ciphertext strips too).
use crate::dashboard::api::SECRET_KEYS as EXPORT_SECRET_KEYS;
/// Sections carried as their own export keys.
const EXPORT_SECTIONS: [&str; 8] = [
    "combos",
    "comboStrategies",
    "comboMeta",
    "modelAliases",
    "customModels",
    "disabledModels",
    "modelCapsOverrides",
    "providerOverrides",
];

/// 1b-0 import/export sanitizer for free-form sections
/// (`connectionState`, `customModels`): recursively drop
/// secret-shaped fields so a backup cannot smuggle
/// credentials (or sealed material) into raw config, and an
/// export never carries them out.
fn sanitize_secret_fields(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| {
                    let lower = key.to_ascii_lowercase();
                    !EXPORT_SECRET_KEYS.contains(&key.as_str())
                        && ![
                            "apikey",
                            "api_key",
                            "secret",
                            "token",
                            "password",
                            "cookie",
                            "authorization",
                            "credential",
                            "wrappeddek",
                            "ciphertext",
                            "privatekey",
                        ]
                        .iter()
                        .any(|needle| lower.contains(needle))
                })
                .map(|(key, value)| (key.clone(), sanitize_secret_fields(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_secret_fields).collect()),
        other => other.clone(),
    }
}

/// `GET /api/settings/database` backup payload: settings
/// (secrets stripped), combos + strategies/meta, aliases,
/// custom models, disabled, caps/provider overrides,
/// connection state, notifications. No key material: the
/// keys/proxy-pools/connections sections Go exports do not
/// exist here and are never synthesized.
#[must_use]
pub fn database_export(raw: &Map<String, Value>) -> Value {
    let mut settings = Map::new();
    for (key, value) in raw {
        if EXPORT_SECRET_KEYS.contains(&key.as_str())
            || EXPORT_SECTIONS.contains(&key.as_str())
            || key == "connectionState"
            || key == "notifications"
        {
            continue;
        }
        settings.insert(
            key.clone(),
            crate::dashboard::api::sanitize_secret_value(value),
        );
    }
    // R7: exports carry the healed enable map/marker,
    // never legacy RTK knobs (no marker invented here).
    crate::tokensaver::rtk::config::heal_raw(&mut settings, 0, false);
    let section = |key: &str, fallback: Value| raw.get(key).cloned().unwrap_or(fallback);
    json!({
        "settings": settings,
        "combos": crate::dashboard::api::sanitize_secret_value(&section("combos", json!([]))),
        "comboStrategies": crate::dashboard::api::sanitize_secret_value(&section("comboStrategies", json!({}))),
        "comboMeta": crate::dashboard::api::sanitize_secret_value(&section("comboMeta", json!({}))),
        "modelAliases": crate::dashboard::api::sanitize_secret_value(&section("modelAliases", json!({}))),
        "customModels": sanitize_secret_fields(&section("customModels", json!({}))),
        "disabledModels": crate::dashboard::api::sanitize_secret_value(&section("disabledModels", json!({}))),
        "modelCapsOverrides": crate::dashboard::api::sanitize_secret_value(&section("modelCapsOverrides", json!({}))),
        "providerOverrides": crate::dashboard::api::sanitize_secret_value(&section("providerOverrides", json!({}))),
        "connectionState": sanitize_secret_fields(&section("connectionState", json!({}))),
        "notifications": section("notifications", json!([])),
    })
}

/// `POST /api/settings/database` restore: only this
/// router's sections land; Go sections for keys, proxy
/// pools, provider connections/nodes and pricing are
/// ignored and reported, never restored. Secrets inside an
/// import are dropped, never echoed. `dryRun` validates and
/// reports without persisting.
#[allow(clippy::items_after_statements, clippy::too_many_lines)]
pub fn database_import(raw: &Map<String, Value>, body: &str, dry_run: bool) -> WriteOutcome {
    let flat = |status: u16, message: &str| WriteOutcome {
        status,
        body: json!({ "error": message }),
        raw: None,
    };
    if body.as_bytes().starts_with(b"PK\x03\x04") {
        return flat(400, "zip backups are not supported; import the JSON backup");
    }
    let Some(payload) = parse_object(body) else {
        return flat(400, "Invalid database payload");
    };
    // Activity/usage sections are reported ignored, never
    // silently dropped (A1): Go backups exclude usage tables,
    // and restoring history is not a config-import side effect.
    const IGNORED: [&str; 11] = [
        "apiKeys",
        "proxyPools",
        "providerConnections",
        "providerNodes",
        "mitmAlias",
        "pricing",
        "modelGroups",
        "scope",
        "activity",
        "usageHistory",
        "requestDetails",
    ];
    let ignored: Vec<String> = IGNORED
        .iter()
        .filter(|key| payload.contains_key(**key))
        .map(|key| (*key).to_string())
        .collect();
    let mut next = raw.clone();
    let mut restored: Vec<String> = Vec::new();
    if let Some(settings) = payload.get("settings").and_then(Value::as_object) {
        for (key, value) in settings {
            // Sections restore through their own validated
            // paths below; a settings blob must not smuggle
            // them (or the ignored key sections) past that.
            if EXPORT_SECRET_KEYS.contains(&key.as_str())
                || EXPORT_SECTIONS.contains(&key.as_str())
                || IGNORED.contains(&key.as_str())
                || matches!(
                    key.as_str(),
                    "newPassword" | "connectionState" | "notifications"
                )
            {
                continue;
            }
            next.insert(
                key.clone(),
                crate::dashboard::api::sanitize_secret_value(value),
            );
        }
        restored.push("settings".to_string());
    }
    for key in EXPORT_SECTIONS {
        if let Some(value) = payload.get(key) {
            // Header overrides re-validate on the way in: a
            // backup must not smuggle a blocked header.
            if key == "providerOverrides" {
                let Some(all) = value.as_object() else {
                    return flat(400, "Invalid database payload");
                };
                let mut clean_all = Map::new();
                for (provider, entry) in all {
                    let headers = entry
                        .get("headers")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    match normalize_overrides(&headers) {
                        Ok(clean) if !clean.is_empty() => {
                            clean_all
                                .insert(canonical_provider(provider), json!({ "headers": clean }));
                        }
                        Ok(_) => {}
                        Err(message) => return flat(400, &message),
                    }
                }
                next.insert(key.to_string(), Value::Object(clean_all));
            } else if key == "modelCapsOverrides" {
                let Some(all) = value.as_object() else {
                    return flat(400, "Invalid database payload");
                };
                let mut clean_all = Map::new();
                for (provider, models) in all {
                    let Some(models) = models.as_object() else {
                        continue;
                    };
                    let mut clean_models = Map::new();
                    for (model, caps) in models {
                        if let Some(caps) = caps.as_object() {
                            let clean = normalize_caps_override(caps);
                            if !clean.is_empty() {
                                clean_models.insert(model.clone(), Value::Object(clean));
                            }
                        }
                    }
                    if !clean_models.is_empty() {
                        clean_all.insert(canonical_provider(provider), Value::Object(clean_models));
                    }
                }
                next.insert(key.to_string(), Value::Object(clean_all));
            } else if key == "combos" {
                // Go backup rows carry id/kind/matchRules columns;
                // this store keys combos by name and keeps the
                // rest in comboMeta.
                if let Some(rows) = value.as_array() {
                    let mut clean_rows = Vec::new();
                    let mut meta = next
                        .get("comboMeta")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    for row in rows.iter().filter_map(Value::as_object) {
                        let Some(name) = row.get("name").and_then(Value::as_str) else {
                            continue;
                        };
                        clean_rows.push(json!({
                            "name": name,
                            "models": row.get("models").cloned().unwrap_or_else(|| json!([])),
                        }));
                        let mut entry = Map::new();
                        for field in ["kind", "customPrompt", "matchRules", "fallbackStatusCodes"] {
                            if let Some(field_value) = row.get(field)
                                && !field_value.is_null()
                                && field_value.as_str() != Some("")
                                && field_value.as_array().is_none_or(|items| !items.is_empty())
                            {
                                entry.insert(field.to_string(), field_value.clone());
                            }
                        }
                        if !entry.is_empty() {
                            meta.insert(name.to_string(), Value::Object(entry));
                        }
                    }
                    next.insert(key.to_string(), Value::Array(clean_rows));
                    if !meta.is_empty() {
                        next.insert("comboMeta".to_string(), Value::Object(meta));
                    }
                } else {
                    next.insert(key.to_string(), value.clone());
                }
            } else if key == "modelAliases" {
                // The store keeps alias targets JSON-quoted (the
                // kv shape); a Go backup carries them bare.
                if let Some(aliases) = value.as_object() {
                    let clean: Map<String, Value> = aliases
                        .iter()
                        .map(|(alias, target)| {
                            let stored = match target.as_str() {
                                Some(text) if serde_json::from_str::<String>(text).is_err() => {
                                    json!(serde_json::to_string(text).unwrap_or_default())
                                }
                                _ => target.clone(),
                            };
                            (alias.clone(), stored)
                        })
                        .collect();
                    next.insert(key.to_string(), Value::Object(clean));
                } else {
                    next.insert(key.to_string(), value.clone());
                }
            } else if key == "customModels" {
                // Go backups list custom models; the store maps
                // them by providerAlias|id|type.
                if let Some(rows) = value.as_array() {
                    let mut clean = Map::new();
                    for row in rows.iter().filter_map(Value::as_object) {
                        let alias = row
                            .get("providerAlias")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let id = row.get("id").and_then(Value::as_str).unwrap_or_default();
                        let kind = row
                            .get("type")
                            .and_then(Value::as_str)
                            .filter(|kind| !kind.is_empty())
                            .unwrap_or("llm");
                        clean.insert(
                            format!("{alias}|{id}|{kind}"),
                            sanitize_secret_fields(&Value::Object(row.clone())),
                        );
                    }
                    next.insert(key.to_string(), Value::Object(clean));
                } else {
                    next.insert(key.to_string(), sanitize_secret_fields(value));
                }
            } else {
                next.insert(key.to_string(), value.clone());
            }
            restored.push(key.to_string());
        }
    }
    for key in ["connectionState", "notifications"] {
        if let Some(value) = payload.get(key) {
            let value = if key == "connectionState" {
                sanitize_secret_fields(value)
            } else {
                value.clone()
            };
            next.insert(key.to_string(), value);
            restored.push(key.to_string());
        }
    }
    // R7: imported legacy RTK fields map/drop and the
    // enable map/marker heal before persist (dry-run
    // validates the same healed shape, writes nothing).
    crate::tokensaver::rtk::config::heal_raw(&mut next, crate::now_ms(), true);
    if dry_run {
        return ok_no_write(json!({
            "success": true,
            "dryRun": true,
            "restored": restored,
            "ignored": ignored,
        }));
    }
    ok(
        json!({ "success": true, "restored": restored, "ignored": ignored }),
        next,
    )
}
