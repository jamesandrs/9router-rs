//! R8 user/project TOML filters + SHA-256 trust.
//!
//! Original registry order is project `.rtk/filters.toml`
//! -> user `~/.config/rtk/filters.toml` -> builtin,
//! first-match, custom files trust-gated by SHA-256
//! consent (`rtk trust`); untrusted or edited files are
//! silently skipped on the command path, shadowing a
//! builtin name warns, parse/compile errors warn + skip,
//! never block. The router has no cwd project, so the
//! mapping is: user = `<data_dir>/rtk/filters.toml`,
//! project = the operator-configured raw setting
//! `rtkProjectFiltersPath` (a `filters.toml` file path,
//! absolute or relative to the data dir; unset = no
//! project source). Trust hashes persist in
//! `<data_dir>/rtk/trusted.json` (0600, atomic replace);
//! dashboard trust/revoke actions ride the existing
//! `/api/*` auth + CSRF gate. Editing a trusted file
//! changes its hash and silently un-trusts it until
//! re-trusted. Filter ids are namespaced `user:<name>` /
//! `project:<name>` for the enable map and stats.
//!
//! Safety: configured-root containment (canonical path
//! must stay under the source root, basename must be
//! `filters.toml`, relative project paths may not escape
//! the data dir), file/filter/regex bounds, structured
//! warnings that never echo file content, no exec/shell.
//! A corrupt trust store fails open to builtin-only
//! (everything untrusted), never blocks. Reload is a
//! content-hash check per load behind a process cache
//! (mtime+length alone misses same-length edits inside
//! one coarse Android/Termux mtime tick — the device
//! trust-then-bench failure); dashboard reads and
//! trust actions force a fresh load and invalidate the
//! cache so edits surface immediately there.

/// Raw-config key naming the project filters file.
pub const PROJECT_PATH_KEY: &str = "rtkProjectFiltersPath";
/// Bounds for untrusted-by-default custom sources.
pub const MAX_FILE_BYTES: u64 = 256 * 1024;
pub const MAX_FILTERS: usize = 64;
const MAX_PATTERN_CHARS: usize = 1024;
const MAX_TEXT_CHARS: usize = 1024;
const MAX_RULES: usize = 64;
const MAX_LINE_CAP: usize = 1_000_000;

mod bounds;
mod load;
mod paths;
mod trust;
mod types;

pub use load::{invalidate_cache, load, load_cached, load_fresh, trust_action};
pub use types::{
    FilterSummary, LoadedSources, SourceInfo, SourceKind, SourceStatus, SourceWarning,
};

#[cfg(test)]
use std::path::{Path, PathBuf};

#[cfg(test)]
use serde_json::{Map, Value};

#[cfg(test)]
mod tests;
