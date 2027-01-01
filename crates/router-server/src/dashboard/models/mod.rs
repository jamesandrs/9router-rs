//! Dashboard models/misc `/api` read views: pure
//! `serde_json::Value` builders behind the handlers in
//! `lib.rs` (wired by the parent; this module only shapes).
//!
//! Shapes port 9router-go's dashboard handlers
//! (`model_inventory.go`, `model_caps.go`, `model_meta.go`,
//! `model_health.go`, `model_breaker.go`, console-log
//! handlers, chat `models_list*.go`) onto this router's two
//! keyless lanes, recorded in
//! `docs/PORTING.md` (813/813
//! exact, gate passed). Mapping decisions where this router
//! differs from the Go original:
//!
//! - Both lanes are synthetic always-on connections (as in
//!   `crate::dashboard::api::synthetic_connections`), so inventory
//!   always carries the `oc` and `kc` groups connected/active
//!   and routable always lists both lanes; Go only lists
//!   kilocode with a stored connection.
//! - Dashboard published ids are bare catalog ids and
//!   `combo/<name>`; `/v1/models` publishes Zen/Kilo as
//!   `oc/<bare>`/`kc/<bare>` (Harry 2026-12-30, omp
//!   exact spelling) and combos as `combo/<name>`.
//!   Inventory entry ids stay bare per group, as in Go.
//! - There is no disabled/alias/custom/deprecation store
//!   yet (writes are the next unit); reads come from raw
//!   top-level config fields named after the Go kv scopes
//!   (`disabledModels`, `modelAliases`, `customModels`,
//!   `modelDeprecations`, `modelHealth`) and default empty.
//! - Meta latency aggregates are zero (no request-detail
//!   latency ring is wired into this view yet) and meta
//!   covers the whole catalog, where Go only emits
//!   latency/custom rows.
//! - Synced-catalog modalities/limits overlay the models
//!   list, caps and meta views and `/v1/models` (Go
//!   capability overlay + catalog-limits fill): modalities
//!   only turn on, limits fill unset sides, own/provider
//!   caps win, Kilo keying gap honest.
//! - Breakers come from failover cooldowns only: state is
//!   always `cooling`, `failures` is 0 and `cooldowns` 1,
//!   because `Cooldowns` tracks no failure counters.

mod breakers;
mod capabilities;
mod caps;
mod config;
mod console;
mod inventory;
mod meta;
mod route;
#[cfg(test)]
mod tests;

pub use breakers::model_breakers_view;
pub use capabilities::{
    combo_capabilities_value, detected_caps_value, model_capabilities_value, models_list_view,
    resolve_caps, resolved_capabilities_value,
};
pub(crate) use capabilities::{combo_pricing_value, model_pricing_value};
pub use caps::{caps_entry_for, caps_entry_resolved, caps_view, custom_node_caps};
pub use console::{
    console_entries_from_lines, console_level_view, console_log_tail, console_logs_view,
    console_stream_clear_frame, console_stream_init_frame, console_stream_line_frame,
    normalize_console_level,
};
pub use inventory::{inventory_view, routable_view};
pub use meta::{alias_view, custom_view, deprecations_view, disabled_view, health_view, meta_view};
pub use route::route_check_view;
