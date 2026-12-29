//! Provider-direct model sync, server side (U2): settings,
//! the `<data_dir>/provider-models.json` cache, API/doctor
//! views. Pure parse/state lives in
//! `router_providers::sync::models`; HTTP fetching and the
//! background loop are wired in `lib.rs`.
//!
//! Availability rule: each enabled lane's own `/models`
//! listing replaces the written defaults (free lanes list
//! FREE models only, filtered from provider metadata).
//! models.dev remains a pricing/caps overlay only, never an
//! availability source. Before the first successful sync a
//! lane serves its written free-only fallback labeled
//! `static`; a failed sync keeps the last good list labeled
//! `stale` with the named error.

mod cache;
mod prune;
mod settings;

pub use cache::{
    Store, cache_path, connection_key, doctor_line, is_connection_key, lane_view, union_models,
};
pub use prune::{
    PruneCounts, SupportedModels, combo_names, disabled_map, prune_allowlist, prune_raw,
};
pub use settings::{
    DEFAULT_INTERVAL_MINUTES, MAX_INTERVAL_MINUTES, MIN_INTERVAL_MINUTES, SyncSettings,
    is_node_id_key, settings_overlay, validate_settings_write,
};

#[cfg(test)]
mod tests;
