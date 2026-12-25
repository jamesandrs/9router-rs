//! RTK TOML filter engine (R1 of the RTK rework).
//!
//! Faithful in-router port of the original
//! [rtk-ai/rtk](https://github.com/rtk-ai/rtk) v1.4.0
//! (`53db0fe`) TOML schema-v1 filter engine
//! (`src/core/toml_filter.rs`, Apache-2.0; see root `NOTICE`
//! and `docs/rtk/README.md` for pin, license map, and unit
//! ledger). This replaces the Go/JS-derived JSON catalog core
//! starting R6; R1 is engine only — not wired into the request
//! path, no embedded catalog (R2), legacy `crate::rtk` stays
//! live until R6 swaps it.
//!
//! Pure API: `Registry::from_toml` / `from_builtin_concat`
//! parse+compile with warn-and-skip, `engine::apply` is the
//! byte-exact 8-stage pipeline, `engine::compress` adds the
//! router shell (first-match by command, unknown passthrough,
//! input cap, never-worse, fail-open). No exec/shell/binary, no
//! content logging or retention.

mod engine;
mod registry;
mod schema;

pub use engine::{
    Lossiness, MAX_INPUT_BYTES, Outcome, Passthrough, apply, apply_with_info, compress,
};
pub use registry::{LoadWarning, RUST_HANDLED_COMMANDS, Registry};
pub use schema::{CompiledFilter, FilterDef, FilterFile, FilterTestDef};

#[cfg(test)]
mod tests;
