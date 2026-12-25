//! TOML schema-v1 definitions and compilation.
//!
//! Adapted from rtk-ai/rtk v1.4.0 (`53db0fe`)
//! `src/core/toml_filter.rs` (Apache-2.0; see root `NOTICE` and
//! `docs/rtk/README.md`). Field names, defaults,
//! `deny_unknown_fields`, anchored-branch validation, and the
//! strip/keep mutual exclusion match upstream exactly. Router
//! divergence: compile failures are returned as structured
//! warnings for the caller to count/log, never printed here and
//! never carrying output content.

use regex::{Regex, RegexSet};
use serde::Deserialize;
use std::collections::BTreeMap;

/// One `match_output` rule: if `pattern` matches anywhere in the
/// full output blob, the filter short-circuits and returns
/// `message` immediately. First matching rule wins. Optional
/// `unless`: if this regex also matches the blob, the rule is
/// skipped (prevents short-circuiting when errors are present).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchOutputRule {
    pub pattern: String,
    pub message: String,
    #[serde(default)]
    pub unless: Option<String>,
}

/// A regex substitution applied line-by-line. Rules are chained
/// sequentially: rule N+1 operates on the output of rule N.
/// Backreferences (`$1`, `$2`, ...) follow the `regex` crate.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaceRule {
    pub pattern: String,
    pub replacement: String,
}

/// An inline test case attached to a filter, in
/// `[[tests.<filter-name>]]` sections separate from
/// `[filters.*]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterTestDef {
    pub name: String,
    pub input: String,
    pub expected: String,
}

/// A parsed schema-v1 filter file. `schema_version` is required
/// and must equal 1; builtin files carry no such line upstream
/// because `build.rs` prepends it (see
/// `Registry::from_builtin_concat`).
#[derive(Debug, Deserialize)]
pub struct FilterFile {
    pub schema_version: u32,
    #[serde(default)]
    pub filters: BTreeMap<String, FilterDef>,
    #[serde(default)]
    pub tests: BTreeMap<String, Vec<FilterTestDef>>,
}

/// One `[filters.<name>]` table. Every field except
/// `match_command` is optional/defaulted, as upstream.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilterDef {
    pub description: Option<String>,
    pub match_command: String,
    /// Invocations this filter must not match (passthrough when
    /// matched); the `regex` crate has no lookahead.
    #[serde(default)]
    pub exclude_command: Option<String>,
    #[serde(default)]
    pub strip_ansi: bool,
    #[serde(default)]
    pub replace: Vec<ReplaceRule>,
    #[serde(default)]
    pub match_output: Vec<MatchOutputRule>,
    #[serde(default)]
    pub strip_lines_matching: Vec<String>,
    #[serde(default)]
    pub keep_lines_matching: Vec<String>,
    pub truncate_lines_at: Option<usize>,
    pub head_lines: Option<usize>,
    pub tail_lines: Option<usize>,
    pub max_lines: Option<usize>,
    pub on_empty: Option<String>,
    /// Runner merges stderr into stdout before filtering.
    #[serde(default)]
    pub filter_stderr: bool,
}

#[derive(Debug, Clone)]
pub struct CompiledMatchOutputRule {
    pub pattern: Regex,
    pub message: String,
    pub unless: Option<Regex>,
}

#[derive(Debug, Clone)]
pub struct CompiledReplaceRule {
    pub pattern: Regex,
    pub replacement: String,
}

#[derive(Debug, Clone)]
pub enum LineFilter {
    None,
    Strip(RegexSet),
    Keep(RegexSet),
}

/// A filter that has been parsed and compiled; all regexes are
/// ready. `match_command` keeps the source pattern for catalog
/// listing and corpus verification.
#[derive(Debug, Clone)]
pub struct CompiledFilter {
    pub name: String,
    pub description: Option<String>,
    pub match_command: String,
    pub match_regex: Regex,
    pub exclude_regex: Option<Regex>,
    pub strip_ansi: bool,
    pub replace: Vec<CompiledReplaceRule>,
    pub match_output: Vec<CompiledMatchOutputRule>,
    pub line_filter: LineFilter,
    pub truncate_lines_at: Option<usize>,
    pub head_lines: Option<usize>,
    pub tail_lines: Option<usize>,
    pub max_lines: Option<usize>,
    pub on_empty: Option<String>,
    pub filter_stderr: bool,
}

impl CompiledFilter {
    /// True when `command` matches `match_command` and does not
    /// match `exclude_command`.
    #[must_use]
    pub fn matches(&self, command: &str) -> bool {
        self.match_regex.is_match(command)
            && !self
                .exclude_regex
                .as_ref()
                .is_some_and(|re| re.is_match(command))
    }
}

/// Compile one filter definition. Errors are plain messages for
/// the registry's warn-and-skip path; they name patterns from the
/// filter file, never command output.
pub fn compile_filter(name: String, def: FilterDef) -> Result<CompiledFilter, String> {
    if !def.strip_lines_matching.is_empty() && !def.keep_lines_matching.is_empty() {
        return Err("strip_lines_matching and keep_lines_matching are mutually exclusive".into());
    }
    let match_regex =
        Regex::new(&def.match_command).map_err(|e| format!("invalid match_command regex: {e}"))?;
    let exclude_regex = def
        .exclude_command
        .as_deref()
        .map(|pat| Regex::new(pat).map_err(|e| format!("invalid exclude_command regex: {e}")))
        .transpose()?;
    let replace = def
        .replace
        .into_iter()
        .map(|r| {
            let pat = r.pattern.clone();
            Regex::new(&r.pattern)
                .map(|pattern| CompiledReplaceRule {
                    pattern,
                    replacement: r.replacement,
                })
                .map_err(|e| format!("invalid replace pattern '{pat}': {e}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let match_output = def
        .match_output
        .into_iter()
        .map(|r| -> Result<CompiledMatchOutputRule, String> {
            let pat = r.pattern.clone();
            let pattern = Regex::new(&r.pattern)
                .map_err(|e| format!("invalid match_output pattern '{pat}': {e}"))?;
            let unless = r
                .unless
                .as_deref()
                .map(|u| {
                    Regex::new(u)
                        .map_err(|e| format!("invalid match_output unless pattern '{u}': {e}"))
                })
                .transpose()?;
            Ok(CompiledMatchOutputRule {
                pattern,
                message: r.message,
                unless,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let line_filter = if !def.strip_lines_matching.is_empty() {
        let set = RegexSet::new(&def.strip_lines_matching)
            .map_err(|e| format!("invalid strip_lines_matching regex: {e}"))?;
        LineFilter::Strip(set)
    } else if !def.keep_lines_matching.is_empty() {
        let set = RegexSet::new(&def.keep_lines_matching)
            .map_err(|e| format!("invalid keep_lines_matching regex: {e}"))?;
        LineFilter::Keep(set)
    } else {
        LineFilter::None
    };
    Ok(CompiledFilter {
        name,
        description: def.description,
        match_command: def.match_command,
        match_regex,
        exclude_regex,
        strip_ansi: def.strip_ansi,
        replace,
        match_output,
        line_filter,
        truncate_lines_at: def.truncate_lines_at,
        head_lines: def.head_lines,
        tail_lines: def.tail_lines,
        max_lines: def.max_lines,
        on_empty: def.on_empty,
        filter_stderr: def.filter_stderr,
    })
}

/// Strip a leading inline-flag group such as `(?i)` so the anchor
/// check sees the pattern body. `(?:` is left alone.
fn strip_inline_flags(branch: &str) -> &str {
    let Some(rest) = branch.strip_prefix("(?") else {
        return branch;
    };
    let Some(end) = rest.find(')') else {
        return branch;
    };
    if rest[..end].chars().all(|c| "imsuxU-".contains(c)) {
        &rest[end + 1..]
    } else {
        branch
    }
}

/// Split `pattern` on top-level `|`, ignoring alternations nested
/// inside groups or character classes.
fn top_level_branches(pattern: &str) -> Vec<&str> {
    let mut branches = Vec::new();
    let mut depth = 0usize;
    let mut escaped = false;
    let mut in_class = false;
    let mut start = 0usize;
    for (idx, character) in pattern.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' => escaped = true,
            '[' if !in_class => in_class = true,
            ']' if in_class => in_class = false,
            '(' if !in_class => depth += 1,
            ')' if !in_class => depth = depth.saturating_sub(1),
            '|' if !in_class && depth == 0 => {
                branches.push(&pattern[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    branches.push(&pattern[start..]);
    branches
}

/// A filter selects on the command name but its regex runs
/// against the whole command line. A top-level branch that does
/// not start with `^` (inline flags allowed) would match a path
/// component mid-command, so upstream ignores such filters.
pub fn is_fully_anchored(pattern: &str) -> bool {
    top_level_branches(pattern)
        .iter()
        .all(|branch| strip_inline_flags(branch).starts_with('^'))
}
