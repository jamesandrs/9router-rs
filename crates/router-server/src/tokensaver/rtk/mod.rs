//! RTK TOML filter engine (R1 of the RTK rework).
//!
//! Faithful in-router port of the original
//! [rtk-ai/rtk](https://github.com/rtk-ai/rtk) v1.4.0
//! (`53db0fe`) TOML schema-v1 filter engine
//! (`src/core/toml_filter.rs`, Apache-2.0; see root `NOTICE`
//! and `docs/rtk/README.md` for pin, license map, and unit
//! ledger). R6 wired it into the request path
//! (`integration::compress_messages`) and deleted the
//! Go/JS-derived JSON engine.
//!
//! Pure API: `Registry::from_toml` / `from_builtin_concat`
//! parse+compile with warn-and-skip, `catalog::builtin` is
//! the embedded 62-filter production catalog (R2, vendored
//! verbatim, compile-once), `engine::apply` is the
//! byte-exact 8-stage pipeline, `engine::compress` adds the
//! router shell (first-match by command, unknown passthrough,
//! input cap, never-worse, fail-open). No exec/shell/binary, no
//! content logging or retention.

mod api;
mod catalog;
pub mod config;
pub mod custom;
mod engine;
pub mod handlers;
pub(crate) mod integration;
mod registry;
mod schema;
mod stats;

pub use api::{
    ENGINE_ID, rtk_filters, rtk_filters_custom, rtk_filters_disabled, rtk_test, rtk_test_custom,
    rtk_test_disabled, rtk_trust,
};
pub use catalog::{BUILTIN_FILTER_SOURCES, builtin, builtin_toml, builtin_warnings};
pub use engine::{
    Lossiness, MAX_INPUT_BYTES, Outcome, Passthrough, apply, apply_with_info, compress,
};
pub use handlers::{
    CHECK_COMMANDS, EXCLUDED_RESERVED, HANDLER_COMMANDS, OPS_COMMANDS, compress_output,
    compress_output_disabled, shell_words,
};
pub use integration::{
    CompressStats, MessagesOutcome, compress_messages, compress_messages_disabled,
    compress_messages_registry, compress_messages_registry_mut,
};
pub use registry::{FilterInfo, LoadWarning, RUST_HANDLED_COMMANDS, Registry};
pub use schema::{CompiledFilter, FilterDef, FilterFile, FilterTestDef};
pub use stats::{CategoryCount, CategoryCounts, estimate_tokens, saved_tokens};

#[cfg(test)]
mod fuzz_tests;
#[cfg(test)]
mod tests;
