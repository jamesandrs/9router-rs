//! Dashboard stub-sweep cores: the visible-UI `/api/*` routes
//! that had no handler yet, porting 9router-go's dashboard
//! handlers (`connections_update.go`, `connections_manage.go`,
//! `provider_nodes_validate.go`, `provider_node_availability.go`,
//! `provider_overrides.go`, `model_caps_override.go`,
//! `notifications.go`, `sync::models.go`,
//! `live_catalog_refresh.go`, `currency.go`,
//! `database_maintenance.go`, `usage_retention.go`,
//! `settings_database.go`, `logo_upload.go`, `tunnel.go`,
//! media `model_test_ping.go` / `combo_test_models.go`) onto
//! this router's `config.json` raw map. Same framework-thin
//! pattern as [`crate::dashboard::writes`]: pure
//! request + raw map -> (status, body, new raw map), with
//! network/filesystem/probe work at the `lib.rs` edge.
//! Recording ops ride `crate::dashboard::writes::apply_write_json`.
//!
//! Scope decisions where this router differs:
//! - Zen + Kilo free only, auth off. Custom/key providers,
//!   proxy pools, tunnels, self-update/shutdown and keys are
//!   named gaps: explicit 501 refusals in Go's error
//!   envelope, never fake success. Provider-node
//!   validate/availability still run Go's pure validation
//!   (SSRF/metadata/private guards) because the Add Custom
//!   form calls them before any create could be refused.
//! - The two synthetic connections (`opencode`, `kilocode`)
//!   gain persisted operator state under raw
//!   `connectionState`; header overrides under raw
//!   `providerOverrides`; caps overrides under raw
//!   `modelCapsOverrides`; notifications under raw
//!   `notifications`.
//! - Provider header overrides apply to the Kilo upstream
//!   only. The Zen lane must NOT apply them: its identity is
//!   the exact Bun fingerprint/identity header set, and an
//!   operator header would break that parity.

mod apply;
mod caps;
mod connections;
mod currency;
mod database;
mod gap;
mod input;
mod logo;
mod nodes;
mod notifications;
mod overrides;
mod probe;
mod sync;
mod version;

#[cfg(test)]
mod tests;

pub use apply::{StubOp, apply_stub_op};
pub use caps::{
    CAPS_MAX_TOKENS, caps_fields, caps_get, caps_override, caps_put, detected_caps,
    normalize_caps_override,
};
pub use connections::{
    SYNTHETIC_IDS, connection_flags, connection_media_active, connection_probe_record,
    connection_reorder, connection_update,
};
pub use currency::{CURRENCY_SOURCES, currency_refresh_apply, currency_refresh_validate};
pub use database::{database_export, database_import};
pub use gap::{
    CUSTOM_GAP, PROXY_GAP, TUNNEL_GAP, VERSION_GAP, gap, jailbreak_catalog_view, proxy_pools_view,
    tailscale_check_view, tunnel_status_view,
};
pub use input::{canonical_provider, unescape_segment};
pub use logo::{
    LOGO_EXTENSIONS, LOGO_MAX_BYTES, LogoUpload, logo_media_type, parse_logo_multipart,
};
pub use nodes::{
    NodeValidate, http_url_host, is_cloud_metadata_host, is_private_host, node_availability,
    node_id_literal, node_validate, node_validate_verdict, validate_node_suffix,
};
pub use notifications::{notifications_action, notifications_view};
pub use overrides::{
    BLOCKED_HEADERS, override_headers, overrides_get, overrides_put, strip_blocked_overrides,
};
pub use probe::{PROBE_KINDS, combo_test_models, model_test_validate, strip_lane_prefix};
pub use sync::{clear_live_deprecations, sync_lanes};
pub use version::{version_check_view, version_is_newer};
