//! Settings normalization, defaults and JS coercions.
//! Split from `config_store.rs` (slice C); moves only.

use crate::convert::float64_from_i64;

use super::json::Json;
use super::save::append_json_string;
use super::types::{
    Combo, DEFAULT_BODY_BYTES, DEFAULT_RETRY, MAX_BODY_BYTES, MAX_COMBO_MODELS, MAX_COMBOS,
    MAX_RETRIES_LIMIT, MAX_TIMEOUT_SECONDS_LIMIT, MIN_BODY_BYTES, Plugin, PluginsConfig, Retry,
    SecurityConfig, StoredConfig, VaultState, WarpConfig, WarpRotation, WarpSampling,
};

/// Default stored config. Stored port/bind defaults match
/// the effective bind; the effective
#[must_use]
pub fn default_config() -> StoredConfig {
    StoredConfig {
        port: 20128,
        bind: "127.0.0.1".to_string(),
        refresh_interval_ms: 30 * 60_000,
        security: default_security(),
        max_body_bytes: DEFAULT_BODY_BYTES,
        local_upstreams: Vec::new(),
        kilo_api_key: String::new(),
        kilo_models: Vec::new(),
        retry: DEFAULT_RETRY,
        combos: Vec::new(),
        plugins: normalize_plugins(None),
        warp: normalize_warp(None),
        raw: None,
        vault: VaultState::default(),
    }
}

fn default_security() -> SecurityConfig {
    SecurityConfig {
        mode: "normal".to_string(),
        allowed_upstreams: Vec::new(),
        allow_cross_provider_failover: true,
        dlp: "redact".to_string(),
    }
}

/// Go `int(float64)` on 64-bit platforms: truncation in range,
/// `i64::MIN` for `NaN` and out-of-range values.
pub(super) fn go_int(value: f64) -> i64 {
    crate::convert::go_int64(value)
}

/// Go `strconv.ParseFloat` as `json.Number.Float64` uses it:
/// decimal and hex floats, `inf`/`infinity`/`nan`, Go-literal
fn go_parse_float(text: &str) -> Option<f64> {
    if text.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    let (sign, rest) = match lower.strip_prefix(['+', '-']) {
        Some(rest) => (if lower.starts_with('-') { -1.0 } else { 1.0 }, rest),
        None => (1.0, lower.as_str()),
    };
    match rest {
        "inf" | "infinity" => return Some(sign * f64::INFINITY),
        // Go accepts "nan" only unsigned.
        "nan" if !lower.starts_with(['+', '-']) => return Some(f64::NAN),
        "nan" => return None,
        _ => {}
    }
    // Underscores only between digits (or right after 0x), as in Go
    // literals; validate before stripping.
    let bytes = text.as_bytes();
    let alnum = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_alphanumeric);
    if bytes
        .iter()
        .enumerate()
        .any(|(i, &b)| b == b'_' && !(i > 0 && alnum(i - 1) && alnum(i + 1)))
    {
        return None;
    }
    let cleaned: String = text.chars().filter(|&c| c != '_').collect();
    let value = if let Some(hex) = strip_hex_prefix(&cleaned) {
        parse_hex_float(hex, sign)?
    } else {
        // Rust accepts "inf"/"nan" spellings Go rejects here (the
        // exact forms returned above) and rejects Go's hex; the
        // remaining grammar overlaps. Reject stray letters first.
        if !cleaned
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
        {
            return None;
        }
        cleaned.parse::<f64>().ok()?
    };
    // Range error is overflow only; underflow to a denormal or
    // zero is not an error in Go.
    if value.is_infinite() {
        return None;
    }
    Some(value)
}

fn strip_hex_prefix(text: &str) -> Option<&str> {
    let rest = text.strip_prefix(['+', '-']).unwrap_or(text);
    rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X"))
}

/// Hex float `0x<hex>[.<hex>]p<exp>` (the `p` exponent is required).
fn parse_hex_float(hex: &str, sign: f64) -> Option<f64> {
    let (mantissa, exponent) = hex.split_once(['p', 'P'])?;
    let exponent: i32 = exponent.parse().ok()?;
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((int, frac)) => (int, frac),
        None => (mantissa, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    if !int_part.chars().all(|c| c.is_ascii_hexdigit())
        || !frac_part.chars().all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    let mut value = 0.0f64;
    for c in int_part.chars() {
        value = value * 16.0 + f64::from(c.to_digit(16)?);
    }
    let mut scale = 1.0f64 / 16.0;
    for c in frac_part.chars() {
        value += f64::from(c.to_digit(16)?) * scale;
        scale /= 16.0;
    }
    Some(sign * value * 2f64.powi(exponent))
}

/// Go `strings.TrimSpace` (Unicode whitespace).
pub(super) fn trim_space(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace())
}

fn clamp_int(value: Option<&Json>, fallback: i64, min: i64, max: i64) -> i64 {
    let number = match value {
        Some(Json::Number { value, .. }) => Some(*value),
        Some(Json::String(text)) => go_parse_float(text),
        _ => None,
    };
    let Some(number) = number else {
        return fallback;
    };
    let rounded = go_int(number.round());
    rounded.clamp(min, max)
}

/// Clamp retry settings to their limits (`routing.NormalizeRetry`).
/// `None` is an absent field; a non-object value yields defaults.
#[must_use]
pub fn normalize_retry(raw: Option<&Json>) -> Retry {
    let field = |name: &str| raw.and_then(|value| value.get_field_folded(name));
    Retry {
        max_retries: clamp_int(
            field("maxRetries"),
            DEFAULT_RETRY.max_retries,
            0,
            MAX_RETRIES_LIMIT,
        ),
        max_timeout_seconds: clamp_int(
            field("maxTimeoutSeconds"),
            DEFAULT_RETRY.max_timeout_seconds,
            0,
            MAX_TIMEOUT_SECONDS_LIMIT,
        ),
    }
}

/// Combo names become model ids; keep them id-safe
/// (`routing.ComboNameRE` on the trimmed name).
fn combo_name_valid(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Drop invalid/duplicate combos and empty model lists, dedupe
/// model ids, cap counts (`routing.NormalizeCombos`). A decode
#[must_use]
pub fn normalize_combos(raw: Option<&Json>) -> Vec<Combo> {
    let Some(Json::Array(entries)) = raw else {
        return Vec::new();
    };
    // Typed decode first: any error discards everything.
    let mut decoded: Vec<(Option<&Json>, Option<&Vec<Json>>)> = Vec::new();
    for entry in entries {
        match entry {
            Json::Null => decoded.push((None, None)),
            Json::Object(_) => {
                let name = entry.get_field_folded("name");
                if name.is_some_and(Json::has_overflow) {
                    return Vec::new();
                }
                let models = match entry.get_field_folded("models") {
                    None | Some(Json::Null) => None,
                    Some(Json::Array(items)) => {
                        if items.iter().any(Json::has_overflow) {
                            return Vec::new();
                        }
                        Some(items)
                    }
                    Some(_) => return Vec::new(),
                };
                decoded.push((name, models));
            }
            _ => return Vec::new(),
        }
    }
    let mut combos: Vec<Combo> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (name, models) in decoded {
        let Some(Json::String(name)) = name else {
            continue;
        };
        let clean_name = trim_space(name);
        if !combo_name_valid(clean_name) {
            continue;
        }
        let Some(models) = models else {
            continue;
        };
        if seen.iter().any(|s| s.eq_ignore_ascii_case(clean_name)) {
            continue;
        }
        let mut clean_models: Vec<String> = Vec::new();
        for model in models {
            let Json::String(model) = model else {
                continue;
            };
            let trimmed = trim_space(model);
            if trimmed.is_empty() || clean_models.iter().any(|m| m == trimmed) {
                continue;
            }
            clean_models.push(trimmed.to_string());
            if clean_models.len() >= MAX_COMBO_MODELS {
                break;
            }
        }
        if clean_models.is_empty() {
            continue;
        }
        seen.push(clean_name.to_string());
        combos.push(Combo {
            name: clean_name.to_string(),
            models: clean_models,
        });
        if combos.len() >= MAX_COMBOS {
            break;
        }
    }
    combos
}

/// Fill plugin defaults: every plugin off/`full` unless explicitly
/// enabled (`plugins.Normalize`, config only). Unknown keys are
#[must_use]
pub fn normalize_plugins(raw: Option<&Json>) -> PluginsConfig {
    let style = |key: &str| -> Plugin {
        let entry = raw.and_then(|value| value.get_field_folded(key));
        let enabled = entry
            .and_then(|value| value.get_field_folded("enabled"))
            .is_some_and(|value| *value == Json::Bool(true));
        // Lite/full/ultra only (Jayden 2026-12-25): stored
        // wenyan caveman levels heal to full on load, like
        // any unknown level.
        let level = match entry.and_then(|value| value.get_field_folded("level")) {
            Some(Json::String(level)) if matches!(level.as_str(), "lite" | "full" | "ultra") => {
                level.clone()
            }
            _ => "full".to_string(),
        };
        Plugin { enabled, level }
    };
    // RTK has no intensity levels in original RTK (R6):
    // any stored level heals to the neutral `full`
    // placeholder and is ignored; only `enabled` counts.
    let mut rtk = style("rtk");
    rtk.level = "full".to_string();
    PluginsConfig {
        rtk,
        caveman: style("caveman"),
        ponytail: style("ponytail"),
        adhd: style("adhd"),
    }
}

/// Continental + subregional taxonomy worldwide;
/// aliases heal, unknown heals to `any`.
fn normalize_region(raw: Option<&Json>) -> String {
    const REGIONS: &[&str] = &[
        "apac",
        "auto",
        "america",
        "asia",
        "europe",
        "north-america",
        "south-america",
        "oceania",
        "africa",
        "middle-east",
        "southeast-asia",
        "east-asia",
        "south-asia",
        "central-asia",
        "western-europe",
        "eastern-europe",
        "northern-europe",
        "southern-europe",
        "central-europe",
        "north-africa",
        "west-africa",
        "east-africa",
        "southern-africa",
        "central-america",
        "caribbean",
    ];
    match raw {
        Some(Json::String(text)) => {
            let name = trim_space(text).to_ascii_lowercase();
            match name.as_str() {
                "asia-pacific" => "apac".to_string(),
                "nearest" => "auto".to_string(),
                "americas" => "america".to_string(),
                "eu" => "europe".to_string(),
                "na" => "north-america".to_string(),
                "sa" => "south-america".to_string(),
                other if REGIONS.contains(&other) => other.to_string(),
                _ => "any".to_string(),
            }
        }
        _ => "any".to_string(),
    }
}

/// Country loop list: ISO alpha-2 codes from an array
/// or comma string (`ID,SG,MY`), uppercased, deduped
/// in order, capped 16; invalid entries drop.
fn normalize_countries(raw: Option<&Json>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push = |text: &str, out: &mut Vec<String>| {
        for part in text.split(',') {
            let code = trim_space(part).to_ascii_uppercase();
            if code.len() == 2
                && code.bytes().all(|b| b.is_ascii_uppercase())
                && !out.contains(&code)
                && out.len() < 16
            {
                out.push(code);
            }
        }
    };
    match raw {
        Some(Json::Array(items)) => {
            for item in items {
                if let Json::String(text) = item {
                    push(text, &mut out);
                }
            }
        }
        Some(Json::String(text)) => push(text, &mut out),
        _ => {}
    }
    out
}

/// Warp lane slug: kr/ag model-prefix aliases heal
/// to the kiro/antigravity inference-only lanes.
fn warp_lane_slug(lane: &str) -> String {
    match lane {
        "kr" => "kiro".to_string(),
        "ag" => "antigravity".to_string(),
        other => other.to_string(),
    }
}

/// Warp defaults: OFF, proactive+reactive on, Zen+Kilo
/// lanes, automatic 15 hops (1..=15) inside a 75s
/// per-request deadline — rotate bench/keypool
/// candidates until 200 or the bound, never a 2min
/// hang — 20 turns/20 min proactive, 45s min
/// interval, 3 bench spares, pool 8 keypool (hops +
/// duplicate/burnt headroom; setup-only registration
/// cost), sampling on (8 attempts), burnt ledger on
/// (60 min expiry), 15 min registration cooldown, auto
/// transport, idle 0 (keep warm), 64 concurrent streams.
/// Only explicit `enabled: true` enables; every numeric
/// clamps, unknown transport heals to `auto`, endpoint
/// must parse as IP\[:port\] or heals to empty. The
/// broken manual override 162.159.198.2\[:443\] (Harry
/// SIN cert loop) migrates to empty = automatic
/// anycast; the enrolled credential endpoint is
/// separate and untouched.
#[must_use]
pub fn normalize_warp(raw: Option<&Json>) -> WarpConfig {
    let field = |name: &str| raw.and_then(|value| value.get_field_folded(name));
    let enabled = field("enabled") == Some(&Json::Bool(true));
    let proactive = field("proactive") != Some(&Json::Bool(false));
    let reactive = field("reactive") != Some(&Json::Bool(false));
    let sample_egress = field("sampleEgress") != Some(&Json::Bool(false));
    let burnt_ledger = field("burntLedger") != Some(&Json::Bool(false));
    let mut lanes: Vec<String> = Vec::new();
    if let Some(Json::Array(items)) = field("lanes") {
        for item in items {
            if let Json::String(lane) = item {
                let lane = warp_lane_slug(&trim_space(lane).to_ascii_lowercase());
                // Generic per-provider allowlist (Harry:
                // any provider incl. custom); Zen+Kilo are
                // only the defaults when lanes is absent.
                let slug = !lane.is_empty()
                    && lane.len() <= 64
                    && lane
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
                if slug && !lanes.contains(&lane) {
                    lanes.push(lane);
                }
            }
        }
    }
    if lanes.is_empty() {
        lanes = vec!["zen".to_string(), "kilo".to_string()];
    }
    let transport = match field("transport") {
        Some(Json::String(text)) => match trim_space(text).to_ascii_lowercase().as_str() {
            "h3" => "h3",
            "h2" => "h2",
            _ => "auto",
        },
        _ => "auto",
    }
    .to_string();
    let endpoint = match field("endpoint") {
        Some(Json::String(text)) => {
            let text = trim_space(text);
            let host = text.rsplit_once(':').map_or(text, |(h, _)| h);
            let host = host.trim_matches(['[', ']']);
            if matches!(text, "162.159.198.2" | "162.159.198.2:443") {
                String::new()
            } else if text.len() <= 64 && host.parse::<std::net::IpAddr>().is_ok() {
                text.to_string()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    };
    let region = normalize_region(field("region"));
    let countries = normalize_countries(field("countries"));
    let country = normalize_countries(field("country"))
        .into_iter()
        .next()
        .unwrap_or_default();
    WarpConfig {
        enabled,
        rotation: WarpRotation {
            proactive,
            reactive,
        },
        sampling: WarpSampling {
            sample_egress,
            burnt_ledger,
        },
        lanes,
        // Automatic migration: exact earlier automatic
        // defaults (maxHops 3 pre-bench, 8 bench era)
        // heal to 15 (device a5f83cd: 8 hops exhausted
        // in 50.6s, deadline unspent, Zen still 429 —
        // hop bound, not time, stopped rotation;
        // opencode-infinite attempts 15); other explicit
        // values (Advanced) are preserved.
        max_hops: match clamp_int(field("maxHops"), 15, 1, 15) {
            3 | 8 => 15,
            hops => hops,
        },
        proactive_turns: clamp_int(field("proactiveTurns"), 20, 1, 10_000),
        proactive_minutes: clamp_int(field("proactiveMinutes"), 20, 1, 10_080),
        min_rotate_seconds: clamp_int(field("minRotateSeconds"), 45, 0, 86_400),
        spare_count: match clamp_int(field("spareCount"), 3, 0, 5) {
            2 => 3,
            spares => spares,
        },
        pool_size: clamp_int(field("poolSize"), 8, 1, 16),
        sample_attempts: clamp_int(field("sampleAttempts"), 8, 1, 32),
        burnt_minutes: clamp_int(field("burntMinutes"), 60, 5, 1_440),
        registration_cooldown_minutes: clamp_int(
            field("registrationCooldownMinutes"),
            15,
            1,
            1_440,
        ),
        transport,
        endpoint,
        region,
        region_strict: field("regionStrict") == Some(&Json::Bool(true)),
        countries,
        country,
        idle_minutes: clamp_int(field("idleMinutes"), 0, 0, 10_080),
        max_concurrent: clamp_int(field("maxConcurrent"), 64, 1, 1_024),
        force_registration: field("forceRegistration") == Some(&Json::Bool(true)),
    }
}

pub(super) fn normalized_mode(value: Option<&Json>) -> Option<String> {
    match value {
        Some(Json::String(text)) => Some(trim_space(text).to_ascii_lowercase()),
        _ => None,
    }
}

/// Normalize the security config (`security.NormalizeConfig` via
/// `normalizeSecurityConfig`): strict only when explicitly set,
#[must_use]
pub fn normalize_security(raw: Option<&Json>) -> SecurityConfig {
    let field = |name: &str| raw.and_then(|value| value.get_last(name));
    let mode = if normalized_mode(field("mode")).as_deref() == Some("strict") {
        "strict"
    } else {
        "normal"
    };
    let mut allowed: Vec<String> = Vec::new();
    if let Some(Json::Array(items)) = field("allowedUpstreams") {
        for item in items {
            let Json::String(item) = item else {
                continue;
            };
            let trimmed = trim_space(item);
            if trimmed.is_empty() || allowed.iter().any(|a| a == trimmed) {
                continue;
            }
            allowed.push(trimmed.to_string());
        }
    }
    let mut failover = mode != "strict";
    if failover && field("allowCrossProviderFailover") == Some(&Json::Bool(false)) {
        failover = false;
    }
    let dlp = if normalized_mode(field("dlp")).as_deref() == Some("block") {
        "block"
    } else {
        "redact"
    };
    SecurityConfig {
        mode: mode.to_string(),
        allowed_upstreams: allowed,
        allow_cross_provider_failover: failover,
        dlp: dlp.to_string(),
    }
}

fn to_number(value: Option<&Json>) -> Option<f64> {
    match value {
        Some(Json::Number { value, .. }) if value.is_finite() => Some(*value),
        Some(Json::String(text)) => go_parse_float(text),
        _ => None,
    }
}

/// Normalize a body-size cap (`config.NormalizeBodyBytes`): numbers
/// and numeric strings, rounded and clamped; anything else the
#[must_use]
pub fn normalize_body_bytes(value: Option<&Json>) -> i64 {
    let Some(number) = to_number(value) else {
        return DEFAULT_BODY_BYTES;
    };
    if number <= 0.0 {
        return DEFAULT_BODY_BYTES;
    }
    go_int(number.round()).clamp(MIN_BODY_BYTES, MAX_BODY_BYTES)
}

pub(super) fn clean_strings(values: &[Json]) -> Vec<String> {
    values
        .iter()
        .filter_map(|value| match value {
            Json::String(text) if !trim_space(text).is_empty() => {
                Some(trim_space(text).to_string())
            }
            _ => None,
        })
        .collect()
}

/// Typed `*float64` field decode: absent/null is `None`, a finite
/// number is the value, anything else (overflow included) errors.
pub(super) fn typed_number(value: Option<&Json>, invalid: &mut bool) -> Option<f64> {
    match value {
        None | Some(Json::Null) => None,
        Some(Json::Number { value, .. }) if value.is_finite() => Some(*value),
        Some(_) => {
            *invalid = true;
            None
        }
    }
}

/// Typed `*string` field decode, likewise.
pub(super) fn typed_string(value: Option<&Json>, invalid: &mut bool) -> Option<String> {
    match value {
        None | Some(Json::Null) => None,
        Some(Json::String(text)) => Some(text.clone()),
        Some(_) => {
            *invalid = true;
            None
        }
    }
}

/// Flat dashboard plugin keys win per-plugin over the
/// nested `plugins` object; absent flat = nested/off
/// (every plugin defaults off).
pub(super) fn apply_flat_plugins(object: &Json, plugins: &mut PluginsConfig) {
    let field = |name: &str| object.get_field_folded(name);
    let flat = |enabled_key: &str, level_key: &str, plugin: &mut Plugin, rtk: bool| {
        if let Some(Json::Bool(enabled)) = field(enabled_key) {
            plugin.enabled = *enabled;
        }
        if let Some(Json::String(level)) = field(level_key) {
            plugin.level = match (rtk, level.as_str()) {
                (true, "minimal") => "lite".to_string(),
                (true, "standard") => "full".to_string(),
                (true, "aggressive") => "ultra".to_string(),
                (_, "lite" | "full" | "ultra") => level.clone(),
                // Lite/full/ultra only: flat wenyan heals to full.
                (false, "wenyan-lite" | "wenyan" | "wenyan-full" | "wenyan-ultra")
                    if level_key == "cavemanLevel" =>
                {
                    "full".to_string()
                }
                _ => plugin.level.clone(),
            };
        }
    };
    // Flat `rtkIntensity` is deprecated (R6): accepted
    // in old configs, healed away — never a level.
    if let Some(Json::Bool(enabled)) = field("rtkEnabled") {
        plugins.rtk.enabled = *enabled;
    }
    plugins.rtk.level = "full".to_string();
    flat(
        "cavemanEnabled",
        "cavemanLevel",
        &mut plugins.caveman,
        false,
    );
    flat(
        "ponytailEnabled",
        "ponytailLevel",
        &mut plugins.ponytail,
        false,
    );
    flat("adhdEnabled", "adhdLevel", &mut plugins.adhd, false);
}

/// JS `String(value)` over a jsonv value (`state.jsString`),
/// including the `$num` marker shapes.
#[must_use]
pub fn js_string(value: Option<&Json>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Json::Null) => "null".to_string(),
        Some(Json::Bool(b)) => b.to_string(),
        Some(Json::Number { value, .. }) => js_num_string(*value),
        Some(Json::String(text)) => text.clone(),
        Some(Json::Array(items)) => items
            .iter()
            .map(|item| match item {
                Json::Null => String::new(),
                item if item.is_undefined() => String::new(),
                item => js_string(Some(item)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(object @ Json::Object(_)) => {
            if let Some(Json::String(marker)) = object.get_first("$num") {
                if marker == "-0" {
                    return "0".to_string();
                }
                return marker.clone();
            }
            "[object Object]".to_string()
        }
        Some(Json::Raw(_)) => "[object Object]".to_string(),
    }
}

/// JS number-to-string (`state.jsNumString`).
fn js_num_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "Infinity".to_string()
        } else {
            "-Infinity".to_string()
        };
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let abs = value.abs();
    if abs >= 1e21 || abs < 1e-6 {
        let text = format!("{value:e}");
        let (mantissa, exponent) = text.split_once('e').unwrap_or((text.as_str(), "0"));
        let exponent: i32 = exponent.parse().unwrap_or(0);
        return format!("{mantissa}e{exponent:+}");
    }
    format!("{value}")
}

/// JS `Number(value)` over a jsonv value (`state.jsNumber`).
#[must_use]
pub fn js_number(value: Option<&Json>) -> f64 {
    match value {
        None | Some(Json::Raw(_)) => f64::NAN,
        Some(Json::Null) => 0.0,
        Some(Json::Bool(b)) => f64::from(u8::from(*b)),
        Some(Json::Number { value, .. }) => *value,
        Some(Json::String(text)) => parse_js_number_string(text),
        Some(array @ Json::Array(_)) => parse_js_number_string(&js_string(Some(array))),
        Some(object @ Json::Object(_)) => {
            if let Some(Json::String(marker)) = object.get_first("$num") {
                return match marker.as_str() {
                    "Infinity" => f64::INFINITY,
                    "-Infinity" => f64::NEG_INFINITY,
                    "-0" => -0.0,
                    _ => f64::NAN,
                };
            }
            f64::NAN
        }
    }
}

fn parse_js_number_string(text: &str) -> f64 {
    let trimmed = trim_space(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    let lower = trimmed.to_ascii_lowercase();
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = lower.strip_prefix(prefix) {
            return i64::from_str_radix(digits, radix).map_or(f64::NAN, float64_from_i64);
        }
    }
    // Go strconv.ParseFloat on the trimmed string; JS grammar
    // differences (hex floats, underscores) ride along as in Go.
    // Overflow is Infinity in JS, a range error in Go's
    // ParseFloat; the Go core returns NaN there. Keep Go.
    go_parse_float(trimmed).unwrap_or(f64::NAN)
}

/// JS truthiness over a jsonv value (`state.truthy`).
#[must_use]
pub fn js_truthy(value: Option<&Json>) -> bool {
    match value {
        None | Some(Json::Null) => false,
        Some(Json::Bool(b)) => *b,
        Some(Json::Number { value, .. }) => *value != 0.0 && !value.is_nan(),
        Some(Json::String(text)) => !text.is_empty(),
        Some(object @ Json::Object(_)) => {
            if let Some(Json::String(marker)) = object.get_first("$num")
                && (marker == "NaN" || marker == "-0")
            {
                return false;
            }
            true
        }
        Some(_) => true,
    }
}

pub(super) fn jsonv_get<'a>(value: Option<&'a Json>, key: &str) -> Option<&'a Json> {
    let value = value?;
    if value.is_undefined() {
        return None;
    }
    value.get_first(key)
}

/// jsonv `Value.String()`: compact JSON, member order and number
/// literals verbatim, no HTML escaping.
#[must_use]
pub fn jsonv_string(value: &Json) -> String {
    let mut out = String::new();
    jsonv_append(value, &mut out);
    out
}

fn jsonv_append(value: &Json, out: &mut String) {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(&b.to_string()),
        Json::Number { literal, .. } => out.push_str(literal),
        Json::String(text) => append_json_string(out, text, false),
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                jsonv_append(item, out);
            }
            out.push(']');
        }
        Json::Object(members) => {
            out.push('{');
            for (i, (key, member)) in members.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                append_json_string(out, key, false);
                out.push(':');
                jsonv_append(member, out);
            }
            out.push('}');
        }
        Json::Raw(raw) => out.push_str(&String::from_utf8_lossy(raw)),
    }
}
