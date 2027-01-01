//! Stored configuration (`<data_dir>/config.json`) public surface.
//!
//! Implementation lives in the sibling domain modules
//! (`types`/`json`/`settings`/`load`/`save`/`precedence`/
//! `migrate`, beside `env`); this file is re-exports only.
//! `router_core::config_store` aliases this module, so the
//! historical public path is unchanged for every caller.

pub use super::json::{Json, JsonParseError, parse_json};
pub use super::load::{load_config_warnings, load_file, load_from_bytes};
pub use super::migrate::{
    KILO_CIPHERTEXT, KILO_WRAPPED_DEK, apply_vault, rewrap_raw_secrets, seal_raw_secrets,
    seal_raw_secrets_rewrapped, sealed_slot_count, vault_counts, vault_doctor_line,
};
pub use super::precedence::{effective_bind, effective_port, start_args};
pub use super::save::{
    config_file, go_marshal, go_marshal_indent, write_atomic_0600, write_json_atomic,
};
pub use super::settings::{
    caveman_level, default_config, js_number, js_string, js_truthy, jsonv_string,
    normalize_body_bytes, normalize_combos, normalize_plugins, normalize_retry, normalize_security,
    normalize_warp,
};
pub use super::types::{
    Combo, DEFAULT_BODY_BYTES, DEFAULT_RETRY, LocalUpstream, MAX_BODY_BYTES, MAX_COMBO_MODELS,
    MAX_COMBOS, MAX_RETRIES_LIMIT, MAX_TIMEOUT_SECONDS_LIMIT, MIN_BODY_BYTES, Plugin,
    PluginsConfig, Retry, SecurityConfig, StoredConfig, VaultState, WarpConfig, WarpRotation,
    WarpSampling, combo_id,
};
