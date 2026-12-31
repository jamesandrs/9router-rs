//! Dashboard core `/api` read views: pure `serde_json::Value`
//! builders behind the handlers in `lib.rs`.
//!
//! Shapes port 9router-go's dashboard handlers (`settings.go`,
//! `connections.go`, `connections_sanitize.go`,
//! `provider_catalog.go`, `suggestedmodels.go`) onto this
//! router's two keyless lanes. There is no connection/key/node
//! store here: connections are synthetic rows for the Zen and
//! Kilo free lanes, built through the same sanitizer port so
//! the wire shape (allowlisted `data` fields, masked secret
//! hint, effective status) matches a stored row's. No key
//! material is ever placed in a synthetic row's `data`, so
//! `apiKeyMasked` is absent rather than masked.

mod connections;
mod prefix;
mod providers;
mod settings;
mod suggested;
#[cfg(test)]
mod tests;
mod version;

pub(crate) use connections::parse_media_bool;
pub use connections::{
    ConnectionInput, connections_view, connections_view_state, has_active_cooldown,
    sanitize_connection, synthetic_connections, synthetic_connections_state,
};
pub use prefix::is_reserved_prefix;
pub use providers::{
    ClientQuery, KILO_FETCHER_URL, OPENCODE_FETCHER_URL, catalog_view, combos_view,
    parse_positive_int_query, providers_client_view, providers_client_view_extra,
    providers_client_view_state,
};
pub use settings::{
    SECRET_KEYS, canonical_secret_key, fold_eq, is_secret_key, sanitize_secret_value, settings_view,
};
pub use suggested::{
    SuggestedFilter, error_view, filter_opencode_free, filter_openrouter_free,
    suggested_models_from_payload, suggested_target,
};
pub use version::{format_rfc3339, parse_rfc3339_ms, version_view};
