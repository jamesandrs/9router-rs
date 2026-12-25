//! Operator configuration surfaces owned by 9router-rs:
//! the first-launch `<data_dir>/.env` file ([`mod@env`]) alongside
//! the stored `config.json` (domain modules below; the
//! historical [`crate::config_store`] path re-exports them).
//!
//! Stored configuration (`<data_dir>/config.json`): load,
//! normalize and atomic write. The schema, defaults and
//! normalization are 9router-rs's own (U1 decoupling: no
//! other router's config file is read or imported; an
//! already-written `config.json` in the data dir loads
//! unchanged). Unknown fields survive in
//! [`types::StoredConfig::raw`]; unknown plugin entries
//! (`serena`, `antislop`, …) are dropped by
//! [`settings::normalize_plugins`] on load and stripped on save.
//! Wiring (which fields take effect, env precedence) lives in
//! `Config::from_env`; this module is the recorded behavior only.
//! Go `encoding/json` semantics are reproduced where observable:
//! syntax validated before decoding, struct fields matched
//! case-insensitively with last match winning, `any` numbers
//! keeping `±Inf` on overflow while the decode reports an error
//! some callers check and some ignore, HTML-escaping marshal with
//! sorted map keys.

pub mod env;
pub mod store;

pub(crate) mod json;
pub(crate) mod load;
pub(crate) mod migrate;
pub(crate) mod precedence;
pub(crate) mod save;
pub(crate) mod settings;
#[cfg(test)]
mod tests {
    mod load;
    mod migrate;
}
pub(crate) mod types;
