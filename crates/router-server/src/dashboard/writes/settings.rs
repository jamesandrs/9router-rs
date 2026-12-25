use serde_json::{Map, Value, json};

use super::outcome::{WriteOutcome, error, object_body, ok, raw_object_mut};

const SETTINGS_PROTECTED: [&str; 4] = [
    "password",
    "tokenVersion",
    "mitmSudoEncrypted",
    "ssoLastTestOk",
];

const SETTINGS_NUMERIC: [&str; 22] = [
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

/// `PUT|PATCH /api/settings`: merge the object key-by-key
/// into the raw map with Go's validation order (protected
/// keys, sessionTimeout, providerThinking,
/// hooks, numeric keys, blank-secret drop). The response body
/// is built by the caller through `settings_view` (the same
/// sanitized shape as GET); here it is a placeholder the
/// handler replaces.
#[allow(clippy::too_many_lines)] // validation sequence mirrors Go handler order
pub fn settings_write(raw: &Map<String, Value>, body: &str) -> WriteOutcome {
    let Some(mut updates) = object_body(body) else {
        // Go: body `null` is a no-op merge; anything else
        // unparsable/non-object is `invalid JSON`.
        if body.trim() == "null" {
            return ok(json!({ "status": "ok" }), raw.clone());
        }
        return error(400, "invalid JSON");
    };
    for key in SETTINGS_PROTECTED {
        if updates.contains_key(key) {
            return error(400, &format!("setting {key} is read-only"));
        }
    }
    if let Some(value) = updates.get("sessionTimeout") {
        let valid = value
            .as_str()
            .is_some_and(|v| matches!(v, "15m" | "1h" | "24h" | "7d" | "never"));
        if !valid {
            return error(400, "sessionTimeout must be one of 15m, 1h, 24h, 7d, never");
        }
    }
    // Auth fields are intercepted in lib.rs (1a-iii); strip
    // defensively so a password or login toggle can never
    // land in raw config.json through this core.
    // Antislop was a dead config-only toggle (no engine in
    // any source); dropped 2026-12-24. Writes tolerate it
    // silently — never stored, never echoed.
    updates.remove("antislopEnabled");
    updates.remove("antislopLevel");
    if let Some(plugins) = updates.get_mut("plugins").and_then(Value::as_object_mut) {
        plugins.remove("antislop");
    }
    updates.remove("newPassword");
    updates.remove("currentPassword");
    updates.remove("requireLogin");
    // Secret-shaped plants never land in raw config through
    // a settings write (mitmSudoEncrypted is protected
    // above; these drop silently like the auth fields).
    // kiloApiKey/localUpstreams/oidcClientSecret are the
    // legitimate stored secrets; sealed-pair keys pass
    // through so seal_raw_secrets refuses them by name.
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
    if let Some(thinking) = updates.get_mut("providerThinking") {
        let Some(providers) = thinking.as_object_mut() else {
            return error(400, "providerThinking must be an object");
        };
        for (provider, entry) in providers.iter_mut() {
            let Some(entry) = entry.as_object_mut() else {
                return error(
                    400,
                    &format!("providerThinking[{provider}] must be an object"),
                );
            };
            if let Some(mode) = entry.get_mut("mode") {
                let canonical = mode
                    .as_str()
                    .map(|m| m.trim().to_ascii_lowercase())
                    .filter(|m| THINKING_MODES.contains(&m.as_str()));
                let Some(canonical) = canonical else {
                    return error(
                        400,
                        &format!(
                            "providerThinking[{provider}].mode must be one of {}",
                            THINKING_MODES.join(", ")
                        ),
                    );
                };
                *mode = json!(canonical);
            }
        }
    }
    for key in ["preCallHooks", "postCallHooks"] {
        let Some(value) = updates.get(key) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let Some(hooks) = value.as_array() else {
            return error(400, &format!("setting {key} must be an array"));
        };
        for (index, hook) in hooks.iter().enumerate() {
            let Some(hook) = hook.as_object() else {
                return error(400, &format!("{key}[{index}] must be an object"));
            };
            if hook
                .get("url")
                .and_then(Value::as_str)
                .is_none_or(|url| url.trim().is_empty())
            {
                return error(400, &format!("{key}[{index}].url is required"));
            }
            if let Some(timeout) = hook.get("timeoutMs")
                && !timeout.is_null()
                && !timeout.is_number()
            {
                return error(400, &format!("{key}[{index}].timeoutMs must be a number"));
            }
            if let Some(blocking) = hook.get("blocking")
                && !blocking.is_null()
                && !blocking.is_boolean()
            {
                return error(400, &format!("{key}[{index}].blocking must be a boolean"));
            }
        }
    }
    for key in SETTINGS_NUMERIC {
        if let Some(value) = updates.get(key)
            && !value.is_null()
            && !value.is_number()
        {
            return error(400, &format!("setting {key} must be a number"));
        }
    }
    // 1b-0: webhook/tunnel/tailscale features do not exist
    // here, so their secrets are refused by name (501)
    // instead of stored unused; blank is the profile form's
    // routine no-op and drops.
    for key in [
        "webhookSecret",
        "tunnelToken",
        "tunnelCfApiToken",
        "tailscaleAuthKey",
    ] {
        match updates.get(key) {
            Some(Value::String(value)) if !value.trim().is_empty() => {
                return error(
                    501,
                    &format!(
                        "setting {key} is not supported: webhook/tunnel/tailscale secrets are not stored (named gap)"
                    ),
                );
            }
            Some(_) => {
                updates.remove(key);
            }
            None => {}
        }
    }
    // Blank secrets preserve the stored value (Go drops them
    // from the update instead of clearing).
    if updates
        .get("oidcClientSecret")
        .and_then(Value::as_str)
        .is_some_and(|v| v.trim().is_empty())
    {
        updates.remove("oidcClientSecret");
    }
    // codexPlanOrderTiers: non-array drops the key; array is
    // lowercased/trimmed/deduped, unknown tiers dropped.
    if let Some(value) = updates.get("codexPlanOrderTiers").cloned() {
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
    let mut next = raw.clone();
    // A written toggle must not leave its stale flat key in
    // raw: persist expands nested `plugins` to flat only
    // when the flat key is absent (C1 canonical-wins), so a
    // leftover flat `cavemanLevel=wenyan-ultra` shadowed a
    // later PUT `full` and the restart read wenyan back
    // (device nit c8aabd9). Drop the flat twin (any case,
    // the loader folds) for each field actually written;
    // untouched fields keep their flat value as effective.
    let drop_flat = |next: &mut Map<String, Value>, key: &str| {
        next.retain(|existing, _| !existing.eq_ignore_ascii_case(key));
    };
    // Same shadowing via a wholesale nested `plugins`
    // update: fields it carries supersede their flat twins.
    if let Some(plugins) = updates.get("plugins").and_then(Value::as_object) {
        for (enabled_key, level_key, plugin) in PLUGIN_TOGGLES {
            if let Some(entry) = plugins.get(plugin).and_then(Value::as_object) {
                if entry.contains_key("enabled") {
                    drop_flat(&mut next, enabled_key);
                }
                if entry.contains_key("level") {
                    drop_flat(&mut next, level_key);
                }
            }
        }
    }
    // Plugin toggles land in raw `plugins` (the overlay
    // source), not as flat keys the view would shadow.
    for (enabled_key, level_key, plugin) in PLUGIN_TOGGLES {
        let enabled = updates.remove(enabled_key);
        let level = updates.remove(level_key);
        if enabled.is_none() && level.is_none() {
            continue;
        }
        if enabled.as_ref().is_some_and(Value::is_boolean) {
            drop_flat(&mut next, enabled_key);
        }
        if level.as_ref().is_some_and(Value::is_string) {
            drop_flat(&mut next, level_key);
        }
        let plugins = raw_object_mut(&mut next, "plugins");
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
    // English only (Jayden 2026-12-25): cavemanLanguage
    // writes are tolerated but normalized away — never
    // stored, and a stored legacy value is dropped on the
    // next settings write.
    updates.retain(|key, _| !key.eq_ignore_ascii_case("cavemanLanguage"));
    drop_flat(&mut next, "cavemanLanguage");
    // Deprecated RTK intensity (R6): a stale flat
    // `rtkIntensity` drops on the next settings write,
    // and a nested `plugins.rtk.level` heals to `full`.
    drop_flat(&mut next, "rtkIntensity");
    if let Some(entry) = updates
        .get_mut("plugins")
        .and_then(Value::as_object_mut)
        .and_then(|plugins| plugins.get_mut("rtk"))
        .and_then(Value::as_object_mut)
        && entry.contains_key("level")
    {
        entry.insert("level".to_string(), json!("full"));
    }
    for (key, value) in updates {
        next.insert(key, value);
    }
    // R7 RTK migration heal: enable-map normalize,
    // legacy fields map/drop (logged counts), stats
    // marker stamp. Runs on every settings write so a
    // legacy file heals at its first dashboard write.
    crate::tokensaver::rtk::config::heal_raw(&mut next, crate::now_ms(), true);
    ok(json!({ "status": "ok" }), next)
}
