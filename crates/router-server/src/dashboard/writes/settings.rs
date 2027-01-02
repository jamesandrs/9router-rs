use serde_json::{Map, Value, json};

use super::outcome::{WriteOutcome, error, object_body, ok, raw_object_mut};

const SETTINGS_PROTECTED: [&str; 4] = [
    "password",
    "tokenVersion",
    "mitmSudoEncrypted",
    "ssoLastTestOk",
];

const SETTINGS_NUMERIC: [&str; 20] = [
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
    "stickyRoundRobinLimit",
    "comboStickyRoundRobinLimit",
    "totalRequestTimeoutMs",
];

const THINKING_MODES: [&str; 10] = [
    "auto", "on", "off", "none", "minimal", "low", "medium", "high", "xhigh", "max",
];

/// Plugin toggle keys the settings view overlays from the
/// stored plugins config; writes map back into raw `plugins`
/// so a toggle sticks instead of being overlaid away.
const PLUGIN_TOGGLES: [(&str, &str, &str); 5] = [
    ("rtkEnabled", "rtkIntensity", "rtk"),
    ("cavemanEnabled", "cavemanLevel", "caveman"),
    ("ponytailEnabled", "ponytailLevel", "ponytail"),
    ("adhdEnabled", "adhdLevel", "adhd"),
    ("mrCleanEnabled", "mrCleanLevel", "mrClean"),
];

/// Protected-key + `sessionTimeout` validation, first in
/// Go's order.
fn validate_settings_head(updates: &Map<String, Value>) -> Option<WriteOutcome> {
    // Fold-aware: the loader folds field names, so
    // `Password` is the protected field, not a new one.
    for key in SETTINGS_PROTECTED {
        if updates
            .keys()
            .any(|existing| crate::dashboard::api::fold_eq(existing, key))
        {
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
/// Dead toggles with no backend reader (U7): writes
/// drop and stored values heal away on next write, so
/// no card can claim Active for a no-op.
const DEAD_TOGGLES: [&str; 14] = [
    // Routing controls with no backend reader: the
    // global connection strategy, force-fallback,
    // combo member cap never influenced a dial
    // (combo strategy lives in
    // `comboStrategy`/`comboStrategies`, which do).
    "fallbackStrategy",
    "forceFallback",
    "comboMemberAttemptCap",
    "safeCleanupEnabled",
    "systemPromptEnabled",
    "systemPromptPrefix",
    "systemPromptSuffix",
    "promptCacheEnabled",
    "semanticCacheEnabled",
    "semanticCacheTTL",
    "semanticCacheMaxEntries",
    "headroomAutostart",
    // Headroom extras toggles: no backend reader (the
    // extras install/restart surface is a named 501 and
    // the UI no longer offers it), so writes drop and
    // stored values heal away instead of claiming an
    // active code-aware/Kompress mode nothing runs.
    "headroomCodeAware",
    "headroomKompress",
];

/// Rename folded secret-slot keys to their canonical
/// spelling (last folded match wins, the loader's rule)
/// so sealing/persist/view all see one shape: a PUT
/// `KiloApiKey`/`LocalUpstreams[{ApiKey}]` lands as the
/// legitimate slot, never as a variant the exact-case
/// guards would echo. Unsupported secrets canonicalize
/// too, so validation refuses them by canonical name.
pub(crate) fn canonicalize_secret_keys(updates: &mut Map<String, Value>) {
    let keys: Vec<String> = updates.keys().cloned().collect();
    for key in keys {
        let Some(canonical) = crate::dashboard::api::canonical_secret_key(&key) else {
            continue;
        };
        if key != canonical
            && let Some(value) = updates.shift_remove(&key)
        {
            updates.insert(canonical.to_string(), value);
        }
    }
    // Nested upstream rows: loader folds name/baseUrl/
    // apiKey (and the sealed pair is exact-case in the
    // vault, so a folded pair must canonicalize to be
    // refused/preserved by name, not stored as a plant).
    if let Some(rows) = updates
        .get_mut("localUpstreams")
        .and_then(Value::as_array_mut)
    {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            let keys: Vec<String> = row.keys().cloned().collect();
            for key in keys {
                let canonical = [
                    "name",
                    "baseUrl",
                    "apiKey",
                    "apiKeyWrappedDek",
                    "apiKeyCiphertext",
                ]
                .iter()
                .copied()
                .find(|known| crate::dashboard::api::fold_eq(&key, known));
                if let Some(canonical) = canonical
                    && key != canonical
                    && let Some(value) = row.shift_remove(&key)
                {
                    row.insert(canonical.to_string(), value);
                }
            }
        }
    }
}

/// `disableFallback` bool validation + canonical
/// spelling: any folded spelling (`DisableFallback`)
/// lands as the one key the forward path reads, and a
/// non-boolean value is refused instead of stored as a
/// silently-off string/number.
fn canonicalize_disable_fallback(updates: &mut Map<String, Value>) -> Option<WriteOutcome> {
    let folded: Vec<String> = updates
        .keys()
        .filter(|key| crate::dashboard::api::fold_eq(key, "disableFallback"))
        .cloned()
        .collect();
    let last = folded.last()?;
    let value = updates.get(last).cloned().unwrap_or(Value::Null);
    if !value.is_boolean() {
        return Some(error(400, "setting disableFallback must be a boolean"));
    }
    for key in &folded {
        updates.shift_remove(key);
    }
    updates.insert("disableFallback".to_string(), value);
    None
}

/// Observability/retention keys, canonical spelling +
/// validation + normalization in one place (the same
/// `RetentionSettings` parser the store enforces and the
/// settings view overlays): any folded spelling
/// (`MaxRequestRecords`) lands as the one key the store
/// reads, an unknown mode or non-numeric bound is refused
/// instead of stored as a silently-healed value, and
/// bounds persist normalized (`maxRequestRecords` `0` or
/// over 1000 heals/clamps to the 1000 hard maximum).
/// `enableObservability` is derived from the mode, never
/// stored: a standalone `false` means mode `off`, a
/// standalone `true` re-enables `full` from `off` (and
/// never clobbers `errors_warnings`). The retired
/// `errors_only` write heals to `full` through the
/// normalized parser below.
fn canonicalize_observability(
    raw: &Map<String, Value>,
    updates: &mut Map<String, Value>,
) -> Option<WriteOutcome> {
    const KEYS: [&str; 6] = [
        "observabilityMode",
        "enableObservability",
        "retentionDays",
        "maxRequestRecords",
        "maxStorageMb",
        "usageHistoryRetentionDays",
    ];
    let mut present: Vec<&str> = Vec::new();
    for key in KEYS {
        let folded: Vec<String> = updates
            .keys()
            .filter(|existing| crate::dashboard::api::fold_eq(existing, key))
            .cloned()
            .collect();
        let Some(last) = folded.last() else {
            continue;
        };
        let value = updates.get(last).cloned().unwrap_or(Value::Null);
        for existing in &folded {
            updates.shift_remove(existing);
        }
        updates.insert(key.to_string(), value);
        present.push(key);
    }
    if present.is_empty() {
        return None;
    }
    if let Some(mode) = updates.get("observabilityMode")
        && !mode
            .as_str()
            .is_some_and(|m| matches!(m, "full" | "errors_warnings" | "errors_only" | "off"))
    {
        return Some(error(
            400,
            "setting observabilityMode must be one of full, errors_warnings, off",
        ));
    }
    if let Some(enabled) = updates.remove("enableObservability") {
        let Some(enabled) = enabled.as_bool() else {
            return Some(error(400, "setting enableObservability must be a boolean"));
        };
        if !updates.contains_key("observabilityMode") {
            let current = crate::activity::RetentionSettings::from_raw(raw).mode;
            if !enabled {
                updates.insert("observabilityMode".to_string(), json!("off"));
            } else if current == "off" {
                updates.insert("observabilityMode".to_string(), json!("full"));
            }
        }
    }
    for key in [
        "retentionDays",
        "maxRequestRecords",
        "maxStorageMb",
        "usageHistoryRetentionDays",
    ] {
        if let Some(value) = updates.get(key)
            && !value.is_null()
            && !value.is_number()
        {
            return Some(error(400, &format!("setting {key} must be a number")));
        }
    }
    // Persist normalized values for the keys written, so
    // config.json itself never carries `0`/5000 records or
    // a fractional bound the parser would heal on read.
    let normalized = crate::activity::RetentionSettings::from_raw(updates).to_json();
    if let Some(normalized) = normalized.as_object() {
        for key in present {
            if key == "enableObservability" {
                continue;
            }
            if let Some(value) = normalized.get(key) {
                updates.insert(key.to_string(), value.clone());
            }
        }
    }
    None
}

fn strip_settings_secrets(updates: &mut Map<String, Value>) {
    for key in DEAD_TOGGLES {
        updates.retain(|existing, _| !crate::dashboard::api::fold_eq(existing, key));
    }
    // Auth fields + dead toggles, any case the loader
    // folds (`RequireLogin`, `NewPassword`, …): the
    // intercept only pulls exact spellings, so variants
    // must die here instead of landing in raw config.
    for key in [
        "antislopEnabled",
        "antislopLevel",
        "newPassword",
        "currentPassword",
        "requireLogin",
        "requireApiKey",
        "hasPassword",
        "defaultPassword",
    ] {
        updates.retain(|existing, _| !crate::dashboard::api::fold_eq(existing, key));
    }
    if let Some(plugins) = updates
        .iter_mut()
        .find(|(key, _)| crate::dashboard::api::fold_eq(key, "plugins"))
        .and_then(|(_, value)| value.as_object_mut())
    {
        plugins.retain(|existing, _| !crate::dashboard::api::fold_eq(existing, "antislop"));
    }
    canonicalize_secret_keys(updates);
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
    // SSO is a named gap: a non-blank client secret
    // (any folded spelling, canonicalized above) is
    // refused, never stored; blank is the profile
    // form's routine no-op and drops.
    match updates.get("oidcClientSecret") {
        Some(Value::String(value)) if !value.trim().is_empty() => {
            return Some(error(
                501,
                "SSO (OIDC/SAML) login is not implemented yet; password login only",
            ));
        }
        Some(_) => {
            updates.remove("oidcClientSecret");
        }
        None => {}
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
            // Caveman v5.1.0 modes (legacy resolves);
            // style plugins keep lite/full/ultra.
            // RTK intensity is deprecated (R6, original
            // RTK is on/off): any write heals to `full`.
            let level = if plugin == "rtk" {
                "full"
            } else if plugin == "caveman" {
                router_core::config_store::caveman_level(&level)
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
    for key in DEAD_TOGGLES {
        drop_flat_key(&mut next, key);
    }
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
    if updates.contains_key("disableFallback") {
        drop_flat_key(&mut next, "disableFallback");
    }
    // Written observability keys supersede folded twins in
    // raw; the derived `enableObservability` never persists.
    for key in [
        "observabilityMode",
        "retentionDays",
        "maxRequestRecords",
        "maxStorageMb",
        "usageHistoryRetentionDays",
    ] {
        if updates.contains_key(key) {
            drop_flat_key(&mut next, key);
        }
    }
    drop_flat_key(&mut next, "enableObservability");
    // Retired `errors_only` heals to `full` in the
    // persisted file itself on the next settings write
    // (the parser already reads it as `full`).
    if next.get("observabilityMode").and_then(Value::as_str) == Some("errors_only") {
        next.insert("observabilityMode".to_string(), json!("full"));
    }
    for (key, value) in std::mem::take(updates) {
        next.insert(key, value);
    }
    // Heal folded secret-slot twins already in raw so
    // one canonical shape reaches persist/seal/view.
    canonicalize_secret_keys(&mut next);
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
    if let Some(outcome) = canonicalize_disable_fallback(&mut updates) {
        return outcome;
    }
    if let Some(outcome) = canonicalize_observability(raw, &mut updates) {
        return outcome;
    }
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
