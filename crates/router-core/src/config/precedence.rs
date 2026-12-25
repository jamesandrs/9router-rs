//! Effective bind/port/start-args precedence cores.
//! Split from `config_store.rs` (slice C); moves only.

use super::json::Json;
use super::load::{parse_file, raw_config_object};
use super::settings::{js_number, js_string, jsonv_get};

const DEFAULT_PORT: f64 = 20128.0;
const DEFAULT_BIND: &str = "127.0.0.1";

/// Effective port (`state.EffectivePort` with file contents
/// injected): `state.json` port when numeric, else the config
#[must_use]
pub fn effective_port(config_content: Option<&[u8]>, state_content: Option<&[u8]>) -> f64 {
    if let Some(state) = parse_file(state_content)
        && let Some(Json::Number { value, .. }) = jsonv_get(Some(&state), "port")
    {
        return *value;
    }
    let Some(config) = raw_config_object(config_content) else {
        return DEFAULT_PORT;
    };
    match jsonv_get(Some(&config), "port") {
        Some(port) => js_number(Some(port)),
        None => DEFAULT_PORT,
    }
}

/// Effective bind (`state.EffectiveBind` with file contents
/// injected): `state.json` bind when a string, else the config
#[must_use]
pub fn effective_bind(config_content: Option<&[u8]>, state_content: Option<&[u8]>) -> String {
    if let Some(state) = parse_file(state_content)
        && let Some(Json::String(bind)) = jsonv_get(Some(&state), "bind")
    {
        return bind.clone();
    }
    let Some(config) = raw_config_object(config_content) else {
        return DEFAULT_BIND.to_string();
    };
    match jsonv_get(Some(&config), "bind") {
        Some(Json::String(bind)) => bind.clone(),
        Some(bind) => js_string(Some(bind)),
        None => DEFAULT_BIND.to_string(),
    }
}

/// Daemon start arguments from flags (`state.StartArgs`); `None`
/// is JS `undefined`.
/// # Errors
/// Returns the JS `TypeError` text for `null` flags.
pub fn start_args(flags: Option<&Json>) -> Result<Vec<String>, String> {
    match flags {
        Some(Json::Null) => {
            return Err("TypeError: Cannot read properties of null (reading 'port')".to_string());
        }
        None => return Ok(Vec::new()),
        Some(flags) if flags.is_undefined() => return Ok(Vec::new()),
        Some(_) => {}
    }
    let mut out = Vec::new();
    if let Some(port) = jsonv_get(flags, "port") {
        out.push("--port".to_string());
        out.push(js_string(Some(port)));
    }
    if let Some(bind) = jsonv_get(flags, "bind") {
        out.push("--bind".to_string());
        out.push(js_string(Some(bind)));
    }
    // unsafeAllowNonLoopback dropped 2026-12-23: no escape
    // hatch while auth is off (bind gate in router-core).
    Ok(out)
}
