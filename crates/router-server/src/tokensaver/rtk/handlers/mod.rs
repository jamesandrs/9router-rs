//! R3 Rust handler families: git/gh/glab + system read/search.
//!
//! Pure output transformers adapted from rtk-ai/rtk v1.4.0
//! (`53db0fe`, Apache-2.0 `src/cmds/`; see root `NOTICE` and
//! `docs/rtk/README.md`). Upstream these modules exec the real
//! command, often injecting flags (`--porcelain`, `--json`,
//! `-nH --null`, `-I` noise pattern) and formatting the shaped
//! output. In-router there is no exec/shell/binary: a handler
//! receives the command string plus the plain stdout/stderr a
//! tool already produced and returns compacted text. Where the
//! transform is pure on the given output it is byte-exact
//! upstream; where upstream relied on injected flags the plain
//! output is mapped semantically (divergence table in
//! `docs/rtk/README.md`). Wired into the request path
//! by R6 (`integration::compress_messages`).
//!
//! Routing mirrors upstream: claimed handler names route
//! before the TOML catalog, unclaimed shapes fall back to
//! TOML, unknown commands pass through (no content-detect).
//! Safety shell: 10MiB cap, never-worse, fail-open, stderr
//! preserved verbatim, error diagnostics never compacted,
//! no content logging or retention.

mod check;
mod compound;
mod diff;
mod forge;
mod git;
mod manifest;
mod ops;
mod read;
mod search;
mod system;

use std::collections::BTreeSet;

use super::engine::{Lossiness, MAX_INPUT_BYTES, Outcome, Passthrough, compress};
use super::registry::Registry;

/// Command names this unit claims before TOML lookup. The
/// first 18 are upstream `RUST_HANDLED_COMMANDS` reserved
/// names in R3 scope; the rest are plain-command spellings
/// upstream rewrites into those handlers (`cat`/`head`/`tail`
/// -> read, `rg` -> grep family, `glab` beside `gh`).
pub const HANDLER_COMMANDS: &[&str] = &[
    "git", "gh", "glab", "grep", "rg", "find", "ls", "tree", "read", "cat", "head", "tail", "diff",
    "log", "json", "env", "deps", "summary", "wc",
];

/// R4 test/build/lint claimed names (see `check`).
pub use check::CHECK_COMMANDS;
/// R5 package/cloud/system claimed names (see `ops`).
pub use ops::{EXCLUDED_RESERVED, OPS_COMMANDS};

fn is_claimed(prog: &str) -> bool {
    HANDLER_COMMANDS.contains(&prog)
        || CHECK_COMMANDS.contains(&prog)
        || OPS_COMMANDS.contains(&prog)
}

/// Caps transcribed from upstream `src/core/truncate.rs`.
pub(crate) const CAP_WARNINGS: usize = 10;
pub(crate) const CAP_LIST: usize = 20;
pub(crate) const CAP_INVENTORY: usize = 50;

/// Noise dirs upstream filters from ls/tree/find listings
/// (`src/cmds/system/constants.rs` `NOISE_DIRS`, verbatim).
pub(crate) const NOISE_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "target",
    "__pycache__",
    ".next",
    "dist",
    "build",
    ".cache",
    ".turbo",
    ".vercel",
    ".pytest_cache",
    ".mypy_cache",
    ".tox",
    ".venv",
    "venv",
    "env",
    "coverage",
    ".nyc_output",
    ".DS_Store",
    "Thumbs.db",
    ".idea",
    ".vscode",
    ".vs",
    "*.egg-info",
    ".eggs",
];

/// One handler verdict. `Unclaimed` falls back to TOML;
/// `Passthrough` is a claimed shape upstream forwards
/// verbatim (help, format flags, destructive actions).
pub(crate) enum Verdict {
    Transformed(String),
    Passthrough,
    Unclaimed,
}

/// Split a command string into shell words without a shell:
/// single/double quotes, backslash escapes, `VAR=value`
/// prefixes dropped, program reduced to its basename.
/// `None` on unbalanced quotes or unquoted shell operators
/// (`|`, `;`, `&`, `<`, `>`, backtick, `$(`) — those are
/// compound commands no single handler may claim.
#[must_use]
pub fn shell_words(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let mut chars = command.chars().peekable();
    let mut started = false;
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\n' => {
                if started {
                    words.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            '\'' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(ch) => cur.push(ch),
                        None => return None,
                    }
                }
            }
            '"' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(ch @ ('"' | '\\' | '$' | '`')) => cur.push(ch),
                            Some(ch) => {
                                cur.push('\\');
                                cur.push(ch);
                            }
                            None => return None,
                        },
                        Some(ch) => cur.push(ch),
                        None => return None,
                    }
                }
            }
            '\\' => {
                started = true;
                cur.push(chars.next()?);
            }
            '|' | ';' | '&' | '<' | '>' | '`' => return None,
            '$' if chars.peek() == Some(&'(') => return None,
            _ => {
                started = true;
                cur.push(c);
            }
        }
    }
    if started {
        words.push(cur);
    }
    // Drop leading VAR=value assignments; basename the program.
    let mut idx = 0;
    while idx < words.len() && is_assignment(&words[idx]) {
        idx += 1;
    }
    let mut words: Vec<String> = words.split_off(idx);
    if let Some(prog) = words.first_mut() {
        *prog = prog.rsplit('/').next().unwrap_or(prog).to_string();
    }
    Some(words)
}

fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// Upstream `text/` crate `truncate`: char-count based.
pub(crate) fn truncate(s: &str, max_len: usize) -> String {
    let char_count = s.chars().count();
    if char_count <= max_len {
        s.to_string()
    } else if max_len < 3 {
        "...".to_string()
    } else {
        format!("{}...", s.chars().take(max_len - 3).collect::<String>())
    }
}

/// Upstream `text/` crate `strip_ansi`: CSI sequences only.
/// Borrowed when there is no ESC at all (the common case):
/// handlers run this over every tool output in history,
/// per request, so the copy is not free.
pub(crate) fn strip_ansi(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('\x1b') {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for ch in chars.by_ref() {
                if ch.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Case-insensitive ASCII substring search without
/// allocating a lowercased copy of the haystack (the
/// per-line `to_ascii_lowercase` this replaces ran over
/// every line of every tool output, every request).
/// `needle` must already be lowercase ASCII.
pub(crate) fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    let (h, n) = (haystack.as_bytes(), needle.as_bytes());
    if n.is_empty() {
        return true;
    }
    if n.len() > h.len() {
        return false;
    }
    // Candidate positions by first byte only, so the
    // common no-match line costs one byte scan, not a
    // window compare per offset.
    h.iter()
        .enumerate()
        .filter(|(_, byte)| byte.eq_ignore_ascii_case(&n[0]))
        .any(|(i, _)| {
            h.get(i..i + n.len())
                .is_some_and(|window| window.eq_ignore_ascii_case(n))
        })
}

/// Case-insensitive ASCII prefix check, no allocation.
/// `prefix` must already be lowercase ASCII.
pub(crate) fn starts_with_ignore_ascii_case(text: &str, prefix: &str) -> bool {
    text.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// True when stderr/stdout carries a failure diagnostic that
/// must survive verbatim (upstream forwards stderr unfiltered
/// and early-exits on failure; in-router the blob is one).
pub(crate) fn looks_like_error(text: &str) -> bool {
    text.lines().any(|line| {
        let l = line.trim_start();
        starts_with_ignore_ascii_case(l, "error")
            || starts_with_ignore_ascii_case(l, "fatal:")
            || starts_with_ignore_ascii_case(l, "panic")
            || contains_ignore_ascii_case(l, ": error:")
            || contains_ignore_ascii_case(l, "permission denied")
            || contains_ignore_ascii_case(l, "no such file or directory")
            || contains_ignore_ascii_case(l, "command not found")
    })
}

/// Router-facing entry: handler first for claimed
/// names, TOML fallback for unclaimed shapes, unknown
/// passthrough. Same safety shell as `engine::compress`
/// plus transformed-output secret redaction;
/// `Outcome.filter` carries the handler name (e.g.
/// `git-status`) or the TOML filter name.
#[must_use]
pub fn compress_output(
    registry: &Registry,
    command: &str,
    stdout: &str,
    stderr: Option<&str>,
) -> Outcome {
    compress_output_disabled(registry, command, stdout, stderr, &BTreeSet::new())
}

/// [`compress_output`] honoring the R7 per-filter
/// enable map: a disabled handler command or TOML
/// filter name passes through verbatim with
/// [`Passthrough::Disabled`]. Default (empty set) is
/// every catalog entry enabled.
pub fn compress_output_disabled(
    registry: &Registry,
    command: &str,
    stdout: &str,
    stderr: Option<&str>,
    disabled: &BTreeSet<String>,
) -> Outcome {
    let stderr = stderr.unwrap_or_default();
    let total = stdout.len() + stderr.len();
    // Compound agent commands reduce to the one
    // producing command whose output the blob is
    // (`cd repo && cargo test 2>&1 | tail -50`); opaque
    // or multi-producer shapes pass through verbatim.
    let Some((words, effective)) = compound::reduce_command(command) else {
        return passthrough_outcome(stdout, stderr, None, Passthrough::UnknownCommand);
    };
    let Some(prog) = words.first().map(String::as_str) else {
        return passthrough_outcome(stdout, stderr, None, Passthrough::UnknownCommand);
    };
    if disabled.contains(prog) {
        return passthrough_outcome(
            stdout,
            stderr,
            Some(prog.to_string()),
            Passthrough::Disabled,
        );
    }
    if !is_claimed(prog) {
        return finish_toml(
            compress(
                registry,
                &effective,
                stdout,
                Some(stderr).filter(|s| !s.is_empty()),
            ),
            stdout,
            stderr,
            disabled,
        );
    }
    if total > MAX_INPUT_BYTES {
        return passthrough_outcome(
            stdout,
            stderr,
            Some(prog.to_string()),
            Passthrough::OversizedInput,
        );
    }
    // Diagnostics are never compacted away: a failing
    // R3 command's stderr (or error-shaped stdout with
    // empty stderr, the merged-blob case) passes through
    // whole. R4 check families are the exception by
    // design: failures-only compaction is their job, they
    // preserve every failure header/location/summary, and
    // stderr is still appended below (secret-redacted
    // with the transformed output, R6).
    if !CHECK_COMMANDS.contains(&prog)
        && !OPS_COMMANDS.contains(&prog)
        && (looks_like_error(stderr) || (stderr.is_empty() && looks_like_error(stdout)))
    {
        return passthrough_outcome(
            stdout,
            stderr,
            Some(prog.to_string()),
            Passthrough::UnknownCommand,
        );
    }
    let args = &words[1..];
    let (name, verdict) = dispatch(prog, args, stdout);
    match verdict {
        Verdict::Unclaimed => finish_toml(
            compress(
                registry,
                &effective,
                stdout,
                Some(stderr).filter(|s| !s.is_empty()),
            ),
            stdout,
            stderr,
            disabled,
        ),
        Verdict::Passthrough => passthrough_outcome(
            stdout,
            stderr,
            Some(name.to_string()),
            Passthrough::UnknownCommand,
        ),
        Verdict::Transformed(body) => {
            let mut output = body;
            if !stderr.is_empty() {
                if !output.is_empty() && !output.ends_with('\n') {
                    output.push('\n');
                }
                output.push_str(stderr);
            }
            if output.len() > total {
                return passthrough_outcome(
                    stdout,
                    stderr,
                    Some(name.to_string()),
                    Passthrough::NeverWorse,
                );
            }
            let lossiness = if output.len() < total {
                Lossiness::Whole
            } else {
                Lossiness::None
            };
            Outcome {
                output: ops::redact(&output),
                filter: Some(name.to_string()),
                lossiness,
                stderr_merged: !stderr.is_empty(),
                passthrough: None,
            }
        }
    }
}

/// Finish a TOML-path outcome: append stderr the engine
/// did not merge (verbatim on passthrough, secret-
/// redacted with the transform otherwise), enforcing
/// never-worse on the pre-redaction length.
fn finish_toml(
    mut outcome: Outcome,
    stdout: &str,
    stderr: &str,
    disabled: &BTreeSet<String>,
) -> Outcome {
    // R7 enable map: a disabled TOML filter's transform
    // is discarded whole, verbatim passthrough.
    if outcome
        .filter
        .as_deref()
        .is_some_and(|name| disabled.contains(name))
    {
        return passthrough_outcome(stdout, stderr, outcome.filter, Passthrough::Disabled);
    }
    if outcome.passthrough.is_some() {
        if !stderr.is_empty() && !outcome.stderr_merged {
            // Engine passthrough carries stdout only;
            // restore the caller's stderr verbatim.
            return passthrough_outcome(
                stdout,
                stderr,
                outcome.filter,
                outcome.passthrough.unwrap_or(Passthrough::UnknownCommand),
            );
        }
        return outcome;
    }
    if !stderr.is_empty() && !outcome.stderr_merged {
        let mut appended = outcome.output.clone();
        if !appended.is_empty() && !appended.ends_with('\n') {
            appended.push('\n');
        }
        appended.push_str(stderr);
        if appended.len() > stdout.len() + stderr.len() {
            return passthrough_outcome(stdout, stderr, outcome.filter, Passthrough::NeverWorse);
        }
        outcome.output = appended;
        outcome.stderr_merged = true;
    }
    outcome.output = ops::redact(&outcome.output);
    outcome
}

fn passthrough_outcome(
    stdout: &str,
    stderr: &str,
    filter: Option<String>,
    why: Passthrough,
) -> Outcome {
    let mut output = stdout.to_string();
    if !stderr.is_empty() {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push('\n');
        }
        output.push_str(stderr);
    }
    Outcome {
        output,
        filter,
        lossiness: Lossiness::None,
        stderr_merged: !stderr.is_empty(),
        passthrough: Some(why),
    }
}

fn dispatch(prog: &str, args: &[String], stdout: &str) -> (&'static str, Verdict) {
    match prog {
        "git" => git::handle(args, stdout),
        "gh" | "glab" => forge::handle(prog, args, stdout),
        "grep" | "rg" | "find" => search::handle(prog, args, stdout),
        "ls" | "tree" | "read" | "cat" | "head" | "tail" | "wc" => read::handle(prog, args, stdout),
        "diff" | "log" | "json" | "env" | "deps" | "summary" => system::handle(prog, args, stdout),
        _ if CHECK_COMMANDS.contains(&prog) => check::handle(prog, args, stdout),
        _ if OPS_COMMANDS.contains(&prog) => ops::handle(prog, args, stdout),
        _ => ("unknown", Verdict::Unclaimed),
    }
}

/// Help/version requests pass through for every family
/// (upstream forwards them to the real command unfiltered).
pub(crate) fn asks_help(args: &[String]) -> bool {
    args.iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| matches!(a.as_str(), "--help" | "-h" | "--version" | "-V" | "help"))
}

#[cfg(test)]
mod tests {
    use super::super::catalog;
    use super::*;

    #[test]
    fn shell_words_quotes_assignments_basename() {
        let w = shell_words("FOO=1 /usr/bin/git log --grep='a b' \"x\\\"y\"").unwrap();
        assert_eq!(w, ["git", "log", "--grep=a b", "x\"y"]);
        assert!(shell_words("git status | head").is_none());
        assert!(shell_words("git log $(date)").is_none());
        assert!(shell_words("grep 'unclosed").is_none());
    }

    #[test]
    fn unknown_passthrough_and_toml_fallback() {
        let reg = catalog::builtin();
        let out = compress_output(reg, "frobnicate --all", "hello\n", None);
        assert_eq!(out.output, "hello\n");
        assert_eq!(out.passthrough, Some(Passthrough::UnknownCommand));
        // Claimed name, unclaimed shape -> TOML fallback runs
        // (no builtin matches `git frobnicate`, so passthrough).
        let out = compress_output(reg, "git frobnicate", "hello\n", None);
        assert_eq!(out.output, "hello\n");
    }

    #[test]
    fn claimed_reserved_coverage() {
        // R3+R4+R5 claim 43 of the 51 upstream reserved
        // names (recount R5: the list has 51 entries, not
        // 50 as earlier ledgers said); the remaining 8 are
        // CLI-meta excluded in-router. No builtin TOML
        // filter matches a claimed name, so no shadow
        // warnings appear (`dotnet build` / `mvn
        // spring-boot:run` shapes are unclaimed and fall
        // back to their TOML filters).
        let claimed: Vec<_> = HANDLER_COMMANDS
            .iter()
            .chain(CHECK_COMMANDS.iter())
            .chain(OPS_COMMANDS.iter())
            .filter(|c| super::super::RUST_HANDLED_COMMANDS.contains(c))
            .collect();
        assert_eq!(claimed.len(), 43);
        assert_eq!(super::super::RUST_HANDLED_COMMANDS.len(), 51);
        assert_eq!(EXCLUDED_RESERVED.len(), 8);
        assert_eq!(catalog::builtin_warnings(), []);
    }

    #[test]
    fn error_diagnostics_never_compacted() {
        let reg = catalog::builtin();
        let out = compress_output(reg, "git status", "", Some("fatal: not a git repository\n"));
        assert_eq!(out.output, "fatal: not a git repository\n");
        let big = "x".repeat(MAX_INPUT_BYTES + 1);
        let out = compress_output(reg, "ls -la", &big, None);
        assert_eq!(out.passthrough, Some(Passthrough::OversizedInput));
    }
}
