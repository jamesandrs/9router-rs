//! Dashboard write cores: pure request -> (status, body, new
//! raw config map) functions behind the write handlers in
//! `lib.rs`, porting 9router-go's dashboard write handlers
//! (`settings.go`, `combos.go`, `combos_smart.go`, `models*.go`,
//! `cache.go`, `model_breaker.go`, `consolelog.go`,
//! `playground.go`, `system_restart.go`) onto this router's
//! `config.json` raw map. Recorded with rust-anything against
//! the real Go handlers over a temp DB (counts in
//! `docs/PORTING.md`; evidence stays local, never committed).
//!
//! Mapping decisions where this router differs:
//! - Go's settings row / kv scopes / combo rows all live in the
//!   one raw top-level config map (`disabledModels`,
//!   `modelAliases`, `customModels`, `modelHealth`,
//!   `comboStrategies`, `combos`, plus `comboMeta` for
//!   kind/customPrompt/matchRules/fallbackStatusCodes, which
//!   the stored combo shape has no columns for).
//! - Combo `id` is the combo name (the read view's id), so a
//!   client-supplied create id is honored only as the name
//!   lookup key in the response; creates answer `id: <name>`.
//! - Dashboard auth (1a-iii) is intercepted in `lib.rs`
//!   before this core runs: `newPassword`/`currentPassword`/
//!   `requireLogin`/SSO fields never reach the raw map (the
//!   core strips them defensively), and the password hash
//!   lives only in `auth.sqlite3`. Secret settings are
//!   stored but never echoed (the settings view strips
//!   them).
//! - There is no semantic cache: cache deletes validate like
//!   Go and report the empty-cache counts Go reports when no
//!   cache is configured.

mod apply;
mod combos;
mod models;
mod outcome;
mod rules;
mod settings;
mod system;

#[cfg(test)]
mod tests;

pub use apply::apply_write_json;
pub use combos::{combo_create, combo_delete, combo_reconcile, combo_smart, combo_update};
pub use models::{
    alias_delete, alias_write, auto_disable_write, custom_model_delete, custom_model_write,
    disabled_write, health_write, provider_models_delete,
};
pub use outcome::WriteOutcome;
pub(crate) use outcome::{error, flat_error, ok, ok_no_write};
pub(crate) use settings::canonicalize_secret_keys;
pub use settings::settings_write;
pub use system::{
    breaker_reset, cache_delete, cache_entry_delete, console_level_write, playground_body,
    restart_validate,
};
