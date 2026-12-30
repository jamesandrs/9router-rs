use serde_json::{Map, Value, json};

use super::outcome::{WriteOutcome, error, object_body, ok, raw_object_mut};

const SETTINGS_PROTECTED: [&str; 4] = [
    "password",
    "tokenVersion",
    "mitmSudoEncrypted",
    "ssoLastTestOk",
];

const SETTINGS_NUMERIC: [&str; 23] = [
    "defaultRpm",
    "defaultTpm",
    "defaultConcurrency",
    "rateWindowSeconds",
    "perIpRpm",
    "perIpRph",
    "perIpRpd",
    "perIpConcurrency",
    "retentionDays",
    "maxRequestRecords",
    "maxStorageMb",
    "usageHistoryRetentionDays",
    "traceTailSampleRate",
    "traceTailSlowMs",
    "rtkMaxLines",
    "rtkMaxChars",
    "headroomTimeoutMs",
    "semanticCacheTTL",
    "semanticCacheMaxEntries",
    "stickyRoundRobinLimit",
    "comboStickyRoundRobinLimit",
    "comboMemberAttemptCap",
    "totalRequestTimeoutMs",
];

const THINKING_MODES: [&str; 10] = [
    "auto", "on", "off", "none", "minimal", "low", "medium", "high", "xhigh", "max",
];

/// Plugin toggle keys the settings view overlays from the
/// stored plugins config; writes map back into raw `plugins`
/// so a toggle sticks instead of being overlaid away.
const PLUGIN_TOGGLES: [(&str, &str, &str); 4] = [
    ("rtkEnabled", "rtkIntensity", "rtk"),
    ("cavemanEnabled", "cavemanLevel", "caveman"),
    ("ponytailEnabled", "ponytailLevel", "ponytail"),
    ("adhdEnabled", "adhdLevel", "adhd"),
];

/// Protected-key + `sessionTimeout` validation, first in
/// Go's order.
fn validate_settings_head(updates: &Map<String, Value>) -> Option<WriteOutcome> {
    for key in SETTINGS_PROTECTED {
        if updates.contains_key(key) {
            return Some(error(400, &format!("setting {key} is read-only")));
        }
    }
    if let Some(value) = updates.get("sessionTimeout") {
        let valid = value
            .as_str()
            .is_some_and(|v| matches!(v, "15m" | "1h" | "24h" | "7d" | "never"));
        if !valid {
            return Some(error(
                400,
                "sessionTimeout must be one of 15m, 1h, 24h, 7d, never",
            ));
        }
    }
    None
}

/// Drop keys that must never land in raw config through a
/// settings write: auth fields (intercepted in lib.rs,
/// stripped defensively), the dead antislop toggle
/// (dropped 2026-12-24, tolerated silently), and
/// secret-shaped plants. `kiloApiKey`/`localUpstreams`/
/// `oidcClientSecret` are the legitimate stored secrets;
/// sealed-pair keys pass through so `seal_raw_secrets`
/// refuses them by name.
fn strip_settings_secrets(updates: &mut Map<String, Value>) {
    updates.remove("antislopEnabled");
    updates.remove("antislopLevel");
    if let Some(plugins) = updates.get_mut("plugins").and_then(Value::as_object_mut) {
        plugins.remove("antislop");
    }
    updates.remove("newPassword");
    updates.remove("currentPassword");
    updates.remove("requireLogin");
    for key in crate::dashboard::api::SECRET_KEYS {
        if !matches!(
            key,
            "kiloApiKey"
                | "localUpstreams"
                | "oidcClientSecret"
                | "kiloApiKeyWrappedDek"
                | "kiloApiKeyCiphertext"
                | "password"
                | "tokenVersion"
                | "mitmSudoEncrypted"
                | "ssoLastTestOk"
                | "webhookSecret"
                | "tunnelToken"
                | "tunnelCfApiToken"
                | "tailscaleAuthKey"
        ) {
            updates.remove(key);
        }
    }
}

/// `providerThinking` shape + mode canonicalization.
fn normalize_provider_thinking(updates: &mut Map<String, Value>) -> Option<WriteOutcome> {
    let thinking = updates.get_mut("providerThinking")?;
    let Some(providers) = thinking.as_object_mut() else {
        return Some(error(400, "providerThinking must be an object"));
    };
    for (provider, entry) in providers.iter_mut() {
        let Some(entry) = entry.as_object_mut() else {
            return Some(error(
                400,
                &format!("providerThinking[{provider}] must be an object"),
            ));
        };
        if let Some(mode) = entry.get_mut("mode") {
            let canonical = mode
                .as_str()
                .map(|m| m.trim().to_ascii_lowercase())
                .filter(|m| THINKING_MODES.contains(&m.as_str()));
            let Some(canonical) = canonical else {
                return Some(error(
                    400,
                    &format!(
                        "providerThinking[{provider}].mode must be one of {}",
                        THINKING_MODES.join(", ")
                    ),
                ));
            };
            *mode = json!(canonical);
        }
    }
    None
}

/// `preCallHooks`/`postCallHooks` entry validation.
fn validate_hooks(updates: &Map<String, Value>) -> Option<WriteOutcome> {
    for key in ["preCallHooks", "postCallHooks"] {
        let Some(value) = updates.get(key) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let Some(hooks) = value.as_array() else {
            return Some(error(400, &format!("setting {key} must be an array")));
        };
        for (index, hook) in hooks.iter().enumerate() {
            let Some(hook) = hook.as_object() else {
                return Some(error(400, &format!("{key}[{index}] must be an object")));
            };
            if hook
                .get("url")
                .and_then(Value::as_str)
                .is_none_or(|url| url.trim().is_empty())
            {
                return Some(error(400, &format!("{key}[{index}].url is required")));
            }
            if let Some(timeout) = hook.get("timeoutMs")
                && !timeout.is_null()
                && !timeout.is_number()
            {
                return Some(error(
                    400,
                    &format!("{key}[{index}].timeoutMs must be a number"),
                ));
            }
            if let Some(blocking) = hook.get("blocking")
                && !blocking.is_null()
                && !blocking.is_boolean()
            {
                return Some(error(
                    400,
                    &format!("{key}[{index}].blocking must be a boolean"),
                ));
            }
        }
    }
    None
}

/// Numeric-key types, then the unsupported
/// webhook/tunnel/tailscale secrets: those features do
/// not exist here, so a non-blank secret is refused by
/// name (501) instead of stored unused; blank is the
/// profile form's routine no-op and drops. A blank
/// `oidcClientSecret` likewise preserves the stored value
/// (Go drops it from the update instead of clearing).
fn validate_numeric_and_secrets(updates: &mut Map<String, Value>) -> Option<WriteOutcome> {
    for key in SETTINGS_NUMERIC {
        if let Some(value) = updates.get(key)
            && !value.is_null()
            && !value.is_number()
        {
            return Some(error(400, &format!("setting {key} must be a number")));
        }
    }
    for key in [
        "webhookSecret",
        "tunnelToken",
        "tunnelCfApiToken",
        "tailscaleAuthKey",
    ] {
        match updates.get(key) {
            Some(Value::String(value)) if !value.trim().is_empty() => {
                return Some(error(
                    501,
                    &format!(
                        "setting {key} is not supported: webhook/tunnel/tailscale secrets are not stored (named gap)"
                    ),
                ));
            }
            Some(_) => {
                updates.remove(key);
            }
            None => {}
        }
    }
    if updates
        .get("oidcClientSecret")
        .and_then(Value::as_str)
        .is_some_and(|v| v.trim().is_empty())
    {
        updates.remove("oidcClientSecret");
    }
    None
}

/// `codexPlanOrderTiers`: non-array drops the key; array is
/// lowercased/trimmed/deduped, unknown tiers dropped.
fn normalize_codex_tiers(updates: &mut Map<String, Value>) {
    let Some(value) = updates.get("codexPlanOrderTiers").cloned() else {
        return;
    };
    match value.as_array() {
        None => {
            updates.remove("codexPlanOrderTiers");
        }
        Some(tiers) => {
            let mut kept: Vec<Value> = Vec::new();
            for tier in tiers.iter().filter_map(Value::as_str) {
                let tier = tier.trim().to_ascii_lowercase();
                if matches!(
                    tier.as_str(),
                    "free" | "plus" | "pro" | "team" | "enterprise"
                ) && !kept.iter().any(|k| k.as_str() == Some(&tier))
                {
                    kept.push(json!(tier));
                }
            }
            updates.insert("codexPlanOrderTiers".to_string(), Value::Array(kept));
        }
    }
}

/// Drop a flat key (any case, the loader folds) from raw.
fn drop_flat_key(next: &mut Map<String, Value>, key: &str) {
    next.retain(|existing, _| !existing.eq_ignore_ascii_case(key));
}

/// Plugin toggles land in raw `plugins` (the overlay
/// source), not as flat keys the view would shadow. A
/// written toggle must not leave its stale flat key in
/// raw: persist expands nested `plugins` to flat only
/// when the flat key is absent (C1 canonical-wins), so a
/// leftover flat `cavemanLevel=wenyan-ultra` shadowed a
/// later PUT `full` and the restart read wenyan back
/// (device nit c8aabd9). Drop the flat twin for each
/// field actually written; untouched fields keep their
/// flat value as effective. The same shadowing applies
/// via a wholesale nested `plugins` update: fields it
/// carries supersede their flat twins.
fn apply_plugin_toggles(next: &mut Map<String, Value>, updates: &mut Map<String, Value>) {
    if let Some(plugins) = updates.get("plugins").and_then(Value::as_object) {
        for (enabled_key, level_key, plugin) in PLUGIN_TOGGLES {
            if let Some(entry) = plugins.get(plugin).and_then(Value::as_object) {
                if entry.contains_key("enabled") {
                    drop_flat_key(next, enabled_key);
                }
                if entry.contains_key("level") {
                    drop_flat_key(next, level_key);
                }
            }
        }
    }
    for (enabled_key, level_key, plugin) in PLUGIN_TOGGLES {
        let enabled = updates.remove(enabled_key);
        let level = updates.remove(level_key);
        if enabled.is_none() && level.is_none() {
            continue;
        }
        if enabled.as_ref().is_some_and(Value::is_boolean) {
            drop_flat_key(next, enabled_key);
        }
        if level.as_ref().is_some_and(Value::is_string) {
            drop_flat_key(next, level_key);
        }
        let plugins = raw_object_mut(next, "plugins");
        let entry = raw_object_mut(plugins, plugin);
        if let Some(enabled) = enabled.and_then(|v| v.as_bool()) {
            entry.insert("enabled".to_string(), json!(enabled));
        }
        if let Some(level) = level.and_then(|v| v.as_str().map(str::to_string)) {
            // English only: wenyan caveman writes heal to
            // full; style plugins keep lite/full/ultra.
            // RTK intensity is deprecated (R6, original
            // RTK is on/off): any write heals to `full`.
            let level = if plugin == "rtk" {
                "full"
            } else {
                match level.as_str() {
                    "minimal" | "lite" => "lite",
                    "aggressive" | "ultra" => "ultra",
                    _ => "full",
                }
            };
            entry.insert("level".to_string(), json!(level));
        }
    }
}

/// Merge validated updates into a clone of raw, healing
/// legacy flat/nested plugin fields on the way.
fn merge_settings_updates(
    raw: &Map<String, Value>,
    updates: &mut Map<String, Value>,
) -> Map<String, Value> {
    let mut next = raw.clone();
    apply_plugin_toggles(&mut next, updates);
    // English only (Jayden 2026-12-25): cavemanLanguage
    // writes are tolerated but normalized away — never
    // stored, and a stored legacy value is dropped on the
    // next settings write.
    updates.retain(|key, _| !key.eq_ignore_ascii_case("cavemanLanguage"));
    drop_flat_key(&mut next, "cavemanLanguage");
    // Deprecated RTK intensity (R6): a stale flat
    // `rtkIntensity` drops on the next settings write,
    // and a nested `plugins.rtk.level` heals to `full`.
    drop_flat_key(&mut next, "rtkIntensity");
    if let Some(entry) = updates
        .get_mut("plugins")
        .and_then(Value::as_object_mut)
        .and_then(|plugins| plugins.get_mut("rtk"))
        .and_then(Value::as_object_mut)
        && entry.contains_key("level")
    {
        entry.insert("level".to_string(), json!("full"));
    }
    for (key, value) in std::mem::take(updates) {
        next.insert(key, value);
    }
    // R7 RTK migration heal: enable-map normalize,
    // legacy fields map/drop (logged counts), stats
    // marker stamp. Runs on every settings write so a
    // legacy file heals at its first dashboard write.
    crate::tokensaver::rtk::config::heal_raw(&mut next, crate::now_ms(), true);
    next
}

/// `PUT|PATCH /api/settings`: merge the object key-by-key
/// into the raw map with Go's validation order (protected
/// keys, sessionTimeout, providerThinking,
/// hooks, numeric keys, blank-secret drop). The response body
/// is built by the caller through `settings_view` (the same
/// sanitized shape as GET); here it is a placeholder the
/// handler replaces.
#[must_use]
pub fn settings_write(raw: &Map<String, Value>, body: &str) -> WriteOutcome {
    let Some(mut updates) = object_body(body) else {
        // Go: body `null` is a no-op merge; anything else
        // unparsable/non-object is `invalid JSON`.
        if body.trim() == "null" {
            return ok(json!({ "status": "ok" }), raw.clone());
        }
        return error(400, "invalid JSON");
    };
    if let Some(outcome) = validate_settings_head(&updates) {
        return outcome;
    }
    strip_settings_secrets(&mut updates);
    if let Some(outcome) = normalize_provider_thinking(&mut updates) {
        return outcome;
    }
    if let Some(outcome) = validate_hooks(&updates) {
        return outcome;
    }
    if let Some(outcome) = validate_numeric_and_secrets(&mut updates) {
        return outcome;
    }
    normalize_codex_tiers(&mut updates);
    let next = merge_settings_updates(raw, &mut updates);
    ok(json!({ "status": "ok" }), next)
}
