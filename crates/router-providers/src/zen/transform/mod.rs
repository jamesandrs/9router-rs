//! Zen request transforms: the gate body shaping.
//!
//! Ported from bansos-router-go `internal/upstreams/clients.go`
//! (transform half) plus the tool-bridge pieces of
//! `internal/protocols` (`McpAlias`, `RestoreBridgedCalls`) under
//! rust-anything (`porting/README.md`).
//!
//! The Zen free gate 429s requests that do not look like the real
//! opencode CLI: the exact read+shell fingerprint tools must be
//! declared, the system prompt must carry an `<env>` block, caller
//! tools outside opencode's vocabulary are advertised under an
//! `mcp__bansos__` alias, `edit` becomes `apply_edit`, a `snake_case`
//! read path key becomes `filePath`, and history calls / forced
//! `tool_choice` are retargeted to the aliased vocabulary. Bodies are
//! Go `map[string]any` shaped: duplicate keys last-wins, numbers are
//! float64.

mod body;
mod bridge;
mod fingerprint;
mod gate;

#[cfg(test)]
mod tests;

pub use body::{go_marshal, normalize_go_body};
pub use bridge::restore_bridged_calls;
pub use fingerprint::{fingerprint_tools, mcp_alias, mcp_alias_origin};
pub use gate::{request_body, retry_shape};
