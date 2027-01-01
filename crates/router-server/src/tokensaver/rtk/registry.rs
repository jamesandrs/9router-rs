//! Filter registry: parse, warn-and-skip, first-match lookup.
//!
//! Adapted from rtk-ai/rtk v1.4.0 (`53db0fe`)
//! `src/core/toml_filter.rs` registry/`parse_and_compile`
//! (Apache-2.0; see root `NOTICE`). Upstream lookup order is
//! project `.rtk/filters.toml` -> user
//! `~/.config/rtk/filters.toml` -> builtin -> passthrough, with
//! custom files SHA-256 trust-gated. R8 (`super::custom`)
//! loads trusted project/user sources ahead of builtin in
//! that precedence; this type stays one ordered list, first
//! match wins, unknown command passes through. Warnings are
//! returned structured (upstream prints to stderr); a bad file
//! or filter is skipped, never blocks, never panics.

use super::schema::{CompiledFilter, FilterFile, FilterTestDef, compile_filter, is_fully_anchored};
use std::collections::BTreeMap;

/// Commands upstream routes to dedicated Rust modules before
/// TOML lookup; a TOML filter matching one never activates
/// there. Kept for the shadow warning and the R5 routing table;
/// R1 lookup does not preempt on it (no Rust families yet).
pub const RUST_HANDLED_COMMANDS: &[&str] = &[
    "ls",
    "tree",
    "read",
    "smart",
    "git",
    "gh",
    "aws",
    "psql",
    "pnpm",
    "err",
    "test",
    "json",
    "deps",
    "env",
    "find",
    "diff",
    "log",
    "docker",
    "kubectl",
    "summary",
    "grep",
    "init",
    "wget",
    "wc",
    "gain",
    "config",
    "ctest",
    "vitest",
    "prisma",
    "tsc",
    "next",
    "lint",
    "prettier",
    "format",
    "playwright",
    "cargo",
    "npm",
    "npx",
    "curl",
    "discover",
    "ruff",
    "pytest",
    "mypy",
    "pip",
    "sqlfluff",
    "go",
    "golangci-lint",
    "rewrite",
    "bypass",
    "verify",
    "learn",
];

/// One warn-and-skip event from loading. Messages name the
/// source label and filter, never command output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadWarning {
    /// Whole file skipped: TOML parse error.
    ParseError { source: String, message: String },
    /// Whole file skipped: `schema_version != 1`.
    UnsupportedSchema { source: String, version: u32 },
    /// Filter skipped: a top-level `match_command` branch does
    /// not start with `^`.
    UnanchoredMatch { source: String, filter: String },
    /// Filter skipped: regex compile or strip/keep exclusion.
    CompileError {
        source: String,
        filter: String,
        message: String,
    },
    /// Filter kept, but its `match_command` also matches a
    /// Rust-handled command name upstream.
    ShadowedReserved {
        source: String,
        filter: String,
        command: String,
    },
}

/// Catalog inventory metadata for one filter, in registry
/// (first-match) order. Borrows from the compiled filter;
/// the R7 filters API/UI serializes this shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterInfo<'a> {
    pub name: &'a str,
    pub description: Option<&'a str>,
    pub match_command: &'a str,
}

/// Compiled filters in lookup order plus their inline tests.
/// Order is `BTreeMap` filter-name order within a source,
/// exactly upstream's `parse_and_compile` iteration.
#[derive(Debug, Clone)]
pub struct Registry {
    filters: Vec<CompiledFilter>,
    tests: BTreeMap<String, Vec<FilterTestDef>>,
    /// Process-unique generation: bumped on every
    /// mutation so caches keyed by it can never serve a
    /// result computed under different filter content.
    /// A plain clone keeps the id (same content); any
    /// `extend_*` on the clone bumps it.
    id: u64,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            filters: Vec::new(),
            tests: BTreeMap::new(),
            id: next_registry_id(),
        }
    }
}

fn next_registry_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Registry {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Parse one schema-v1 TOML source. Never fails: a bad file
    /// yields an empty registry plus warnings (fail-open).
    #[must_use]
    pub fn from_toml(content: &str, source: &str) -> (Self, Vec<LoadWarning>) {
        let mut registry = Self::empty();
        let warnings = registry.extend_toml(content, source);
        (registry, warnings)
    }

    /// Parse builtin-style concatenated filter files, which
    /// carry no `schema_version` line: upstream `build.rs`
    /// prepends `"schema_version = 1\n\n"` before embedding.
    /// Same prepend here, byte-for-byte.
    #[must_use]
    pub fn from_builtin_concat(content: &str, source: &str) -> (Self, Vec<LoadWarning>) {
        Self::from_toml(&format!("schema_version = 1\n\n{content}"), source)
    }

    /// Append one source's filters after existing ones, so
    /// earlier sources win first-match (upstream precedence
    /// shape; R8 adds trusted user/project sources ahead of
    /// builtin). Returns warn-and-skip events.
    pub fn extend_toml(&mut self, content: &str, source: &str) -> Vec<LoadWarning> {
        let file: FilterFile = match toml::from_str(content) {
            Ok(file) => file,
            Err(e) => {
                return vec![LoadWarning::ParseError {
                    source: source.to_string(),
                    message: e.to_string(),
                }];
            }
        };
        self.extend_parsed(file, source, None)
    }

    /// Append an already-parsed file (R8 custom sources
    /// validate bounds between parse and compile).
    /// `prefix` namespaces filter names (`user:<name>`)
    /// so stats/enable ids never collide with builtin.
    pub fn extend_parsed(
        &mut self,
        file: FilterFile,
        source: &str,
        prefix: Option<&str>,
    ) -> Vec<LoadWarning> {
        self.id = next_registry_id();
        if file.schema_version != 1 {
            return vec![LoadWarning::UnsupportedSchema {
                source: source.to_string(),
                version: file.schema_version,
            }];
        }
        let mut warnings = Vec::new();
        for (name, def) in file.filters {
            let name = prefix.map_or_else(|| name.clone(), |p| format!("{p}:{name}"));
            if !is_fully_anchored(&def.match_command) {
                warnings.push(LoadWarning::UnanchoredMatch {
                    source: source.to_string(),
                    filter: name,
                });
                continue;
            }
            match compile_filter(name.clone(), def) {
                Ok(filter) => {
                    if let Some(cmd) = RUST_HANDLED_COMMANDS
                        .iter()
                        .find(|cmd| filter.match_regex.is_match(cmd))
                    {
                        warnings.push(LoadWarning::ShadowedReserved {
                            source: source.to_string(),
                            filter: name,
                            command: (*cmd).to_string(),
                        });
                    }
                    self.filters.push(filter);
                }
                Err(message) => warnings.push(LoadWarning::CompileError {
                    source: source.to_string(),
                    filter: name,
                    message,
                }),
            }
        }
        for (name, tests) in file.tests {
            let name = prefix.map_or_else(|| name.clone(), |p| format!("{p}:{name}"));
            self.tests.entry(name).or_default().extend(tests);
        }
        warnings
    }

    /// Append another registry's filters after existing
    /// ones (precedence: earlier sources win first-match).
    pub fn extend_registry(&mut self, other: &Self) {
        self.id = next_registry_id();
        self.filters.extend(other.filters.iter().cloned());
        for (name, tests) in &other.tests {
            self.tests
                .entry(name.clone())
                .or_default()
                .extend(tests.iter().cloned());
        }
    }

    /// Generation id (see the `id` field): stable for
    /// an unmutated registry, fresh after any extend.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// First filter matching `command` (match and not exclude),
    /// in registry order. `None` means passthrough.
    #[must_use]
    pub fn find(&self, command: &str) -> Option<&CompiledFilter> {
        self.filters.iter().find(|f| f.matches(command))
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&CompiledFilter> {
        self.filters.iter().find(|f| f.name == name)
    }

    #[must_use]
    pub fn filters(&self) -> &[CompiledFilter] {
        &self.filters
    }

    /// Name/description/match-pattern inventory in lookup
    /// order, for the R7 catalog API/UI.
    #[must_use]
    pub fn inventory(&self) -> Vec<FilterInfo<'_>> {
        self.filters
            .iter()
            .map(|f| FilterInfo {
                name: &f.name,
                description: f.description.as_deref(),
                match_command: &f.match_command,
            })
            .collect()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.filters.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
    }

    /// Inline `[[tests.*]]` definitions by filter name, for the
    /// R2 verify harness.
    #[must_use]
    pub fn inline_tests(&self) -> &BTreeMap<String, Vec<FilterTestDef>> {
        &self.tests
    }
}
