//! Config load/normalize entry points and load warnings.
//! Split from `config_store.rs` (slice C); moves only.

use std::collections::BTreeMap;
use std::path::Path;

use super::json::{Json, fold_eq, parse_json, parse_object_raw};
use super::settings::{
    apply_flat_plugins, clean_strings, default_config, go_int, jsonv_get, jsonv_string,
    normalize_body_bytes, normalize_combos, normalize_plugins, normalize_retry, normalize_security,
    normalize_warp, normalized_mode, trim_space, typed_number, typed_string,
};
use super::types::{LocalUpstream, StoredConfig};

/// Load and normalize config file content (`config.Load` with the
/// file content injected). `None` is a missing/unreadable file:
#[must_use]
pub fn load_from_bytes(content: Option<&[u8]>) -> (StoredConfig, bool) {
    let Some(content) = content else {
        return (default_config(), false);
    };
    let Ok(members) = parse_object_raw(content) else {
        return (default_config(), true);
    };
    let mut raw_map: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for (key, _, raw) in &members {
        raw_map.insert(key.clone(), raw.clone());
    }
    let object = Json::Object(
        members
            .into_iter()
            .map(|(key, value, _)| (key, value))
            .collect(),
    );
    let field = |name: &str| object.get_field_folded(name);

    // Typed decode (`rawConfig`): a type or overflow error in a
    // decoded position invalidates the whole file. The raw-message
    // fields (security/retry/combos/plugins) and unknown fields
    // are not decoded here and cannot error.
    let mut invalid = false;
    let port = typed_number(field("port"), &mut invalid);
    let bind = typed_string(field("bind"), &mut invalid);
    let refresh = typed_number(field("refreshIntervalMs"), &mut invalid);
    if field("maxBodyBytes").is_some_and(Json::has_overflow)
        || field("kiloApiKey").is_some_and(Json::has_overflow)
    {
        invalid = true;
    }
    let mut local_upstreams = None;
    match field("localUpstreams") {
        None | Some(Json::Null) => {}
        Some(Json::Array(items)) => {
            let mut decoded = Vec::new();
            for item in items {
                match item {
                    Json::Null => decoded.push(LocalUpstream::default()),
                    Json::Object(_) => decoded.push(LocalUpstream {
                        name: typed_string(item.get_field_folded("name"), &mut invalid)
                            .unwrap_or_default(),
                        base_url: typed_string(item.get_field_folded("baseUrl"), &mut invalid)
                            .unwrap_or_default(),
                        api_key: typed_string(item.get_field_folded("apiKey"), &mut invalid)
                            .unwrap_or_default(),
                    }),
                    _ => invalid = true,
                }
            }
            local_upstreams = Some(decoded);
        }
        Some(_) => invalid = true,
    }
    let mut kilo_models = None;
    match field("kiloModels") {
        None | Some(Json::Null) => {}
        Some(Json::Array(items)) => {
            if items.iter().any(Json::has_overflow) {
                invalid = true;
            }
            kilo_models = Some(items.clone());
        }
        Some(_) => invalid = true,
    }
    if invalid {
        let mut config = default_config();
        config.raw = Some(raw_map);
        return (config, true);
    }

    let mut config = default_config();
    config.raw = Some(raw_map);
    if let Some(port) = port {
        config.port = go_int(port);
    }
    if let Some(bind) = bind {
        config.bind = bind;
    }
    if let Some(refresh) = refresh {
        config.refresh_interval_ms = go_int(refresh);
    }
    config.security = normalize_security(field("security"));
    config.max_body_bytes = normalize_body_bytes(field("maxBodyBytes"));
    if let Some(upstreams) = local_upstreams {
        config.local_upstreams = upstreams;
    }
    if let Some(Json::String(key)) = field("kiloApiKey")
        && !trim_space(key).is_empty()
    {
        config.kilo_api_key = trim_space(key).to_string();
    }
    if let Some(models) = kilo_models {
        config.kilo_models = clean_strings(&models);
    }
    config.retry = normalize_retry(field("retry"));
    config.combos = normalize_combos(field("combos"));
    config.plugins = normalize_plugins(field("plugins"));
    apply_flat_plugins(&object, &mut config.plugins);
    config.warp = normalize_warp(field("warp"));
    (config, false)
}

/// Load `<path>` if it can be read; a missing or unreadable file
/// is defaults, not invalid (`config.Load`).
#[must_use]
pub fn load_file(path: &Path) -> (StoredConfig, bool) {
    match std::fs::read(path) {
        Ok(content) => load_from_bytes(Some(&content)),
        Err(_) => load_from_bytes(None),
    }
}

impl StoredConfig {
    /// Whether the file explicitly set this field (folded match),
    /// for wiring precedence: stored defaults must not move the
    /// effective bind when the file never mentioned it.
    #[must_use]
    pub fn file_sets(&self, field: &str) -> bool {
        self.raw
            .as_ref()
            .is_some_and(|raw| raw.keys().any(|key| fold_eq(key, field)))
    }
}

/// Parsed file content for the state cores: `None` content is a
/// missing file; unparseable content reads as missing for
pub(super) fn parse_file(content: Option<&[u8]>) -> Option<Json> {
    content.and_then(|bytes| parse_json(bytes).ok())
}

/// `rawConfig` success shape: a parsed JSON object (not the
/// undefined marker); missing/invalid/non-object is `None`.
pub(super) fn raw_config_object(content: Option<&[u8]>) -> Option<Json> {
    let config = parse_file(content)?;
    (matches!(config, Json::Object(_)) && !config.is_undefined()).then_some(config)
}

fn security_warnings(raw: Option<&Json>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    if matches!(raw, Json::Null) {
        return Vec::new();
    }
    if !matches!(raw, Json::Object(_)) {
        return vec![format!(
            "security must be an object such as {{\"mode\": \"strict\"}}, got {}; \
             running in normal mode (secret guard and strict protections are OFF).",
            jsonv_string(raw)
        )];
    }
    let mut warnings = Vec::new();
    let raw_mode = jsonv_get(Some(raw), "mode");
    let mode = normalized_mode(raw_mode).unwrap_or_default();
    if let Some(raw_mode) = raw_mode
        && mode != "strict"
        && mode != "normal"
    {
        warnings.push(format!(
            "security.mode {} is not recognized; running in normal mode \
             (secret guard and strict protections are OFF). Use \"strict\" or \"normal\".",
            jsonv_string(raw_mode)
        ));
    }
    let raw_dlp = jsonv_get(Some(raw), "dlp");
    let dlp = normalized_mode(raw_dlp).unwrap_or_default();
    if mode == "strict"
        && let Some(raw_dlp) = raw_dlp
        && dlp != "redact"
        && dlp != "block"
    {
        warnings.push(format!(
            "security.dlp {} is not recognized; using \"redact\". Use \"redact\" or \"block\".",
            jsonv_string(raw_dlp)
        ));
    }
    if jsonv_get(Some(raw), "unsafeAllowNonLoopbackBind").is_some() {
        warnings.push(
            "security.unsafeAllowNonLoopbackBind is dropped: non-loopback \
             bind needs requireLogin on, a dashboard password and an \
             active client key (no escape hatch); remove the setting"
                .to_string(),
        );
    }
    warnings
}

/// Config warnings for one file (`state.LoadConfigWarnings` with
/// the path and content injected): invalid-object warning, else
#[must_use]
pub fn load_config_warnings(path: &str, content: Option<&[u8]>) -> Vec<String> {
    let Some(content) = content else {
        return Vec::new();
    };
    let Ok(raw) = parse_json(content) else {
        return vec![invalid_object_warning(path)];
    };
    if !matches!(raw, Json::Object(_)) {
        return vec![invalid_object_warning(path)];
    }
    let mut warnings = security_warnings(jsonv_get(Some(&raw), "security"));
    if let Some(Json::String(bind)) = jsonv_get(Some(&raw), "bind") {
        match bind.parse::<std::net::IpAddr>() {
            Err(_) => warnings.push(format!(
                "bind {bind:?} is not an IP address (hostnames are rejected); \
                 keeping loopback default"
            )),
            Ok(ip) if !ip.is_loopback() => warnings.push(format!(
                "bind {bind} is non-loopback: it binds only with requireLogin \
                 on, a dashboard password set and an active client key"
            )),
            Ok(_) => {}
        }
    }
    warnings
}

fn invalid_object_warning(path: &str) -> String {
    format!(
        "{path} is not a valid JSON object; using defaults \
         (normal mode, strict protections OFF)."
    )
}

// ---------- credential vault wiring (1b) ----------
//
// Sealed slots mirror Go's column pairs as sibling keys:
// `kiloApiKeyWrappedDek`/`kiloApiKeyCiphertext` (plaintext
// `kiloApiKey` removed) and per-upstream
// `apiKeyWrappedDek`/`apiKeyCiphertext` (plaintext `apiKey`
// removed). Only these two secret surfaces seal in 1b.
