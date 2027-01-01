//! Settings view + secret sanitizing.

use router_core::config_store::PluginsConfig;
use router_core::convert::saturating_int64;
use serde_json::{Map, Value, json};

use super::version::parse_rfc3339_ms;

// ---------- settings ----------

/// Keys never served or exported (1b-0 unified denylist):
/// 9router-go's `secretSettingKeys` plus the server-managed
/// `ssoLastTestOk`/`tokenVersion`, tunnel/tailscale secrets,
/// and this router's own secrets (`kiloApiKey`, and
/// `localUpstreams` whose entries carry per-upstream keys —
/// plaintext or vault-sealed, neither ever leaves).
pub const SECRET_KEYS: [&str; 24] = [
    "password",
    "newPassword",
    "currentPassword",
    "oidcClientSecret",
    "webhookSecret",
    "ssoLastTestOk",
    "mitmSudoEncrypted",
    "kiloApiKey",
    "localUpstreams",
    "kiloApiKeyWrappedDek",
    "kiloApiKeyCiphertext",
    "tunnelToken",
    "tunnelCfApiToken",
    "cfApiToken",
    "tailscaleAuthKey",
    "tokenVersion",
    // Secret-shaped top-level plants (audit 2026-12-24):
    // credential sections and token fields that must never
    // round-trip through settings/export/import.
    "apiKey",
    "apiKeys",
    "authToken",
    "accessToken",
    "refreshToken",
    "providerConnections",
    "providerNodes",
    "proxyPools",
];

/// Go `encoding/json` field-name folding (the config
/// loader matches struct fields this way): ASCII
/// case-insensitive, plus `ſ`→`s` and Kelvin `K`→`k`.
/// Every secret guard must fold the same way, or a
/// case-variant plant (`KiloApiKey`, `Password`) is
/// read by the loader yet slips past exact-case checks
/// and echoes back through the settings view.
#[must_use]
pub fn fold_eq(a: &str, b: &str) -> bool {
    fn fold(c: char) -> char {
        match c {
            'ſ' => 's',
            '\u{212a}' => 'k',
            _ => c.to_ascii_lowercase(),
        }
    }
    a.chars().count() == b.chars().count()
        && a.chars().zip(b.chars()).all(|(x, y)| fold(x) == fold(y))
}

/// Canonical spelling of a secret key under folding, if
/// `key` names one of [`SECRET_KEYS`] in any case.
#[must_use]
pub fn canonical_secret_key(key: &str) -> Option<&'static str> {
    SECRET_KEYS
        .iter()
        .copied()
        .find(|known| fold_eq(key, known))
}

/// Whether `key` names a secret in any case the loader
/// would fold to the canonical field.
#[must_use]
pub fn is_secret_key(key: &str) -> bool {
    canonical_secret_key(key).is_some()
}

/// Recursively drop secret-shaped fields from a settings
/// value (nested plants like `{"foo":{"apiKey":...}}` or a
/// pre-existing `x-api-key` override header). Needles are
/// precise so legitimate counters (`maxTokens`) survive.
#[must_use]
pub fn sanitize_secret_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| {
                    let lower = key.to_ascii_lowercase();
                    !is_secret_key(key)
                        && ![
                            "apikey",
                            "api_key",
                            "x-api-key",
                            "secret",
                            "password",
                            "authorization",
                            "cookie",
                            "credential",
                            "wrappeddek",
                            "ciphertext",
                            "privatekey",
                            "accesstoken",
                            "refreshtoken",
                            "authtoken",
                        ]
                        .iter()
                        .any(|needle| lower.contains(needle))
                })
                .map(|(key, value)| (key.clone(), sanitize_secret_value(value)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_secret_value).collect()),
        other => other.clone(),
    }
}

/// `GET /api/settings`: the raw config map minus secrets, with
/// `navVisibility` / `displayCurrency` / whitelabel fields
/// normalized when present (the Go sub-sanitizers), then the
/// owned overlay: token-saver plugin toggles/levels from the
/// stored plugins, and the real auth state (1a-iii:
/// `requireApiKey` = a client key is stored, `requireLogin`
/// / `hasPassword` from the auth store — never raw config,
/// whose legacy auth keys are stripped here too). Unknown
/// raw fields round-trip untouched.
#[must_use]
pub fn settings_view(
    raw: &Map<String, Value>,
    plugins: &PluginsConfig,
    auth: &crate::auth::Snapshot,
    require_api_key: bool,
) -> Value {
    let mut out: Map<String, Value> = raw
        .iter()
        .filter(|(key, _)| !is_secret_key(key))
        .map(|(key, value)| (key.clone(), sanitize_secret_value(value)))
        .collect();
    sanitize_nav_visibility(&mut out);
    sanitize_display_currency(&mut out);
    sanitize_whitelabel(&mut out);
    out.insert("rtkEnabled".to_string(), json!(plugins.rtk.enabled));
    // Deprecated compat field (R6): original RTK has
    // no intensity levels, the toggle is on/off. Always
    // report the neutral value so old clients heal.
    out.insert("rtkIntensity".to_string(), json!("standard"));
    // R7 enable map + stats marker overlay: sparse
    // false-only map (absent = enabled), disabled list,
    // marker or null. Legacy RTK knobs never echo.
    let rtk_disabled = crate::tokensaver::rtk::config::disabled_from_raw(raw);
    let rtk_map: Map<String, Value> = rtk_disabled
        .iter()
        .map(|id| (id.clone(), json!(false)))
        .collect();
    out.insert("rtkFilterEnabled".to_string(), Value::Object(rtk_map));
    out.insert(
        "rtkDisabledFilters".to_string(),
        json!(rtk_disabled.iter().collect::<Vec<_>>()),
    );
    out.insert(
        "rtkStatsMarker".to_string(),
        crate::tokensaver::rtk::config::stats_marker(raw).unwrap_or(Value::Null),
    );
    for key in [
        "rtkMode",
        "rtkMaxLines",
        "rtkMaxChars",
        "rtkDeduplicate",
        "rtkCategories",
        "rtkFilters",
        "rtkRawRetention",
    ] {
        out.remove(key);
    }
    out.insert("cavemanEnabled".to_string(), json!(plugins.caveman.enabled));
    out.insert(
        "cavemanLevel".to_string(),
        json!(plugins.caveman.level.clone()),
    );
    out.insert(
        "ponytailEnabled".to_string(),
        json!(plugins.ponytail.enabled),
    );
    out.insert(
        "ponytailLevel".to_string(),
        json!(plugins.ponytail.level.clone()),
    );
    out.insert("adhdEnabled".to_string(), json!(plugins.adhd.enabled));
    out.insert("adhdLevel".to_string(), json!(plugins.adhd.level.clone()));
    // Guardrails inbound tap: typed, default false (opt-in;
    // Go defaults on, the vendored UI defaults true when the
    // field is absent — the typed overlay is what makes the
    // panel show the real state).
    out.insert(
        "guardrailsEnabled".to_string(),
        json!(crate::guardrails::guardrails_enabled(raw)),
    );
    // Tokensaver S3 injection guard: typed overlay, Go
    // default ON (flag-only warn audit via guardrails).
    // G4 privacy placeholders: typed overlay, default off.
    out.insert(
        "privacyMaskingEnabled".to_string(),
        json!(crate::guardrails::privacy_masking_enabled(raw)),
    );
    out.insert(
        "injectionGuardEnabled".to_string(),
        json!(crate::guardrails::injection_guard_enabled(raw)),
    );
    // Provider-direct model sync (U2): typed toggle/interval
    // overlay, default auto ON every 6h.
    crate::sync::models::settings_overlay(raw, &mut out);
    // Antislop dead toggle dropped: never echoed even when
    // a legacy config still carries the flat keys.
    // English only: legacy cavemanLanguage never echoed.
    out.retain(|key, _| {
        ![
            "cavemanLanguage",
            "antislopEnabled",
            "antislopLevel",
            "tokenVersion",
            // Legacy/derived auth state is overlaid from
            // the auth store below; a folded twin in raw
            // must not shadow or duplicate it.
            "requireLogin",
            "requireApiKey",
            "hasPassword",
            "defaultPassword",
            // Observability keys are overlaid normalized
            // below; folded twins in raw must not duplicate
            // them, and the derived enable flag is the
            // overlay's, not a stored value's.
            "observabilityMode",
            "enableObservability",
            "retentionDays",
            "maxRequestRecords",
            "maxStorageMb",
            "usageHistoryRetentionDays",
            // Dead headroom extras toggles: no backend
            // reader, never echoed as live settings.
            "headroomCodeAware",
            "headroomKompress",
        ]
        .iter()
        .any(|known| fold_eq(key, known))
    });
    // Observability & storage retention: normalized overlay
    // (same parser the activity store enforces) so the UI
    // shows effective values, including defaults when the
    // keys were never saved.
    if let Some(settings) = crate::activity::RetentionSettings::from_raw(raw)
        .to_json()
        .as_object()
        .cloned()
    {
        out.extend(settings);
    }
    out.insert("requireApiKey".to_string(), json!(require_api_key));
    out.insert("requireLogin".to_string(), json!(auth.require_login()));
    out.insert("hasPassword".to_string(), json!(auth.has_password));
    out.insert(
        "defaultPassword".to_string(),
        json!(auth.default_password()),
    );
    Value::Object(out)
}

/// `sanitizeNavVisibility`: re-read through the normalizer; a
/// value that normalizes to nothing is dropped.
fn sanitize_nav_visibility(settings: &mut Map<String, Value>) {
    let Some(raw) = settings.get("navVisibility") else {
        return;
    };
    match normalize_nav_visibility(raw) {
        Some(normalized) => {
            settings.insert("navVisibility".to_string(), normalized);
        }
        None => {
            settings.remove("navVisibility");
        }
    }
}

/// `normalizeNavVisibility`: `{hidden: [...], order?: [...]}`
/// with ids lower-cased, pattern-filtered, de-duplicated and
/// capped; `settings` can be reordered but never hidden.
/// `None` when the payload carries no usable list.
fn normalize_nav_visibility(value: &Value) -> Option<Value> {
    let container = value.as_object()?;
    let hidden = nav_ids_in_shape(nav_ids_from_list(container.get("hidden")?)?, true, 32);
    let mut normalized = Map::new();
    normalized.insert("hidden".to_string(), json!(hidden));
    if let Some(raw_order) = container.get("order") {
        let order = nav_ids_in_shape(nav_ids_from_list(raw_order)?, false, 64);
        normalized.insert("order".to_string(), json!(order));
    }
    Some(Value::Object(normalized))
}

fn nav_ids_from_list(value: &Value) -> Option<Vec<String>> {
    let items = value.as_array()?;
    Some(
        items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
    )
}

fn nav_ids_in_shape(candidates: Vec<String>, exclude_settings: bool, limit: usize) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for candidate in candidates {
        let id = candidate.trim().to_lowercase();
        let valid = (1..=32).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !valid || (exclude_settings && id == "settings") || ids.contains(&id) {
            continue;
        }
        if ids.len() == limit {
            break;
        }
        ids.push(id);
    }
    ids
}

/// `sanitizeDisplayCurrency`: same drop-if-unusable rule.
fn sanitize_display_currency(settings: &mut Map<String, Value>) {
    let Some(raw) = settings.get("displayCurrency") else {
        return;
    };
    match normalize_display_currency(raw) {
        Some(normalized) => {
            settings.insert("displayCurrency".to_string(), normalized);
        }
        None => {
            settings.remove("displayCurrency");
        }
    }
}

/// `normalizeDisplayCurrency`: `{code, rates, showBoth,
/// updatedAt?}`; `None` with no usable code and no usable
/// rate. A rates-only payload defaults the code to USD.
fn normalize_display_currency(value: &Value) -> Option<Value> {
    let container = value.as_object()?;
    let code = container.get("code").and_then(normalize_currency_code);
    let rates = normalize_currency_rates(container.get("rates"));
    if code.is_none() && rates.is_empty() {
        return None;
    }
    let show_both = container
        .get("showBoth")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut out = Map::new();
    out.insert(
        "code".to_string(),
        json!(code.unwrap_or_else(|| "USD".to_string())),
    );
    out.insert("rates".to_string(), Value::Object(rates));
    out.insert("showBoth".to_string(), json!(show_both));
    if let Some(stamp) = container
        .get("updatedAt")
        .and_then(Value::as_str)
        .filter(|text| parse_rfc3339_ms(text).is_some())
    {
        out.insert("updatedAt".to_string(), json!(stamp));
    }
    Some(Value::Object(out))
}

fn normalize_currency_code(raw: &Value) -> Option<String> {
    let code = raw.as_str()?.trim().to_uppercase();
    (code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase())).then_some(code)
}

/// Rates keep only usable codes/values, first spelling of a
/// code wins, capped at 24 after sorting so survival does not
/// depend on map order.
fn normalize_currency_rates(value: Option<&Value>) -> Map<String, Value> {
    let mut valid: Vec<(String, f64)> = Vec::new();
    if let Some(raw) = value.and_then(Value::as_object) {
        for (key, candidate) in raw {
            let Some(code) = normalize_currency_code(&Value::String(key.clone())) else {
                continue;
            };
            let Some(rate) = candidate
                .as_f64()
                .filter(|rate| rate.is_finite() && *rate > 0.0 && *rate <= 1e9)
            else {
                continue;
            };
            if valid.iter().any(|(seen, _)| *seen == code) {
                continue;
            }
            valid.push((code, rate));
        }
    }
    valid.sort_by(|a, b| a.0.cmp(&b.0));
    valid.truncate(24);
    valid
        .into_iter()
        .map(|(code, rate)| {
            // Go re-marshals the float64, so 16400.0 serves as
            // 16400; match that instead of serde's 16400.0.
            let value = if rate.fract() == 0.0 {
                json!(saturating_int64(rate))
            } else {
                json!(rate)
            };
            (code, value)
        })
        .collect()
}

/// `sanitizeWhitelabel`: each branding field re-read through
/// its normalizer; invalid or empty values are dropped.
fn sanitize_whitelabel(settings: &mut Map<String, Value>) {
    for (key, max_runes) in [
        ("appName", 60),
        ("appDescription", 200),
        ("appTagline", 80),
        ("trayAppName", 60),
    ] {
        if let Some(value) = settings.get(key) {
            match normalize_capped_text(value, max_runes) {
                Some(text) if !text.is_empty() => {
                    settings.insert(key.to_string(), json!(text));
                }
                _ => {
                    settings.remove(key);
                }
            }
        }
    }
    for key in ["appLogoUrl", "loginLogo", "trayIcon"] {
        if let Some(value) = settings.get(key) {
            match normalize_logo_url(value) {
                Some(url) if !url.is_empty() => {
                    settings.insert(key.to_string(), json!(url));
                }
                _ => {
                    settings.remove(key);
                }
            }
        }
    }
}

fn normalize_capped_text(value: &Value, max_runes: usize) -> Option<String> {
    let text = value.as_str()?.trim();
    Some(text.chars().take(max_runes).collect())
}

/// Logo URLs: an `https:` URL or a local absolute path; a
/// protocol-relative `//host` is refused. Capped at 500
/// bytes (Go `len`), over-cap clears rather than truncates.
fn normalize_logo_url(value: &Value) -> Option<String> {
    let logo = value.as_str()?.trim();
    if logo.len() > 500 {
        return None;
    }
    if logo.is_empty() {
        return Some(String::new());
    }
    let is_local = logo.starts_with('/') && !logo.starts_with("//");
    let is_https = logo
        .split_once(':')
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("https"));
    (is_https || is_local).then(|| logo.to_string())
}
