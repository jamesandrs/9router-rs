//! The fixed 8-stage TOML filter pipeline plus the router-facing
//! bounded wrapper.
//!
//! Pipeline adapted from rtk-ai/rtk v1.4.0 (`53db0fe`)
//! `src/core/toml_filter.rs` `apply_filter_with_info`, with
//! `strip_ansi`/`truncate` from its Apache-2.0 `text/` crate
//! (see root `NOTICE`). Stage order, markers, and edge behavior
//! are byte-exact upstream. Divergences, all outside `apply`:
//! lossiness carries no tee payload (the router retains no raw
//! tool content), and `compress` adds the router safety shell —
//! input cap, unknown-command passthrough, never-worse — that
//! upstream gets from its runner instead. No exec, no shell, no
//! content logging anywhere in this module.

use super::registry::Registry;
use super::schema::{CompiledFilter, LineFilter};
use regex::Regex;
use std::sync::LazyLock;

/// Router safety cap: inputs larger than this pass through
/// unfiltered instead of running regex stages over them.
/// Documented divergence from upstream (no cap; it owns the
/// child process output). Matches the legacy RTK char cap.
pub const MAX_INPUT_BYTES: usize = 10 * 1024 * 1024;

/// How much of the input the pipeline dropped, for counts-only
/// stats. Upstream also returns a tee payload for recall; the
/// router never retains raw content, so only the shape remains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lossiness {
    None,
    /// Only a contiguous tail was dropped; `tail_offset` is the
    /// 1-based line where the dropped tail starts, as upstream.
    Tail {
        tail_offset: usize,
    },
    Whole,
}

/// Apply a compiled filter pipeline to raw stdout. Pure
/// `&str -> String`, byte-exact upstream, including its
/// longer-than-input exceptions: `on_empty` messages, omission
/// markers on tiny inputs, `truncate_lines_at < 3` yielding
/// `"..."`, and `replace` expansions. Callers that must never
/// grow output use `compress`, which enforces never-worse.
///
/// Stages: 1 `strip_ansi`, 2 `replace` (line-by-line, chained),
/// 3 `match_output` (blob short-circuit, `unless` skips),
/// 4 strip XOR keep lines, 5 `truncate_lines_at` (unicode chars),
/// 6 head/tail with `... (N lines omitted)`, 7 `max_lines` with
/// `... (N lines truncated)`, 8 `on_empty`.
#[must_use]
pub fn apply(filter: &CompiledFilter, stdout: &str) -> String {
    apply_with_info(filter, stdout).0
}

/// `apply` plus lossiness metadata.
pub fn apply_with_info(filter: &CompiledFilter, stdout: &str) -> (String, Lossiness) {
    let mut lines: Vec<String> = stdout.lines().map(String::from).collect();

    // 1. strip_ansi (no ESC anywhere: every line is
    // already stripped, skip the per-line regex pass)
    if filter.strip_ansi && stdout.contains('\x1b') {
        lines = lines
            .into_iter()
            .map(|l| {
                if l.contains('\x1b') {
                    strip_ansi(&l)
                } else {
                    l
                }
            })
            .collect();
    }

    // 2. replace — line-by-line, rules chained sequentially
    if !filter.replace.is_empty() {
        lines = lines
            .into_iter()
            .map(|mut line| {
                for rule in &filter.replace {
                    // `replace_all` borrows when nothing
                    // matched; only a real replacement
                    // allocates.
                    if let std::borrow::Cow::Owned(next) =
                        rule.pattern.replace_all(&line, rule.replacement.as_str())
                    {
                        line = next;
                    }
                }
                line
            })
            .collect();
    }

    // 3. match_output — short-circuit on full blob (first wins);
    // `unless` matching the blob skips the rule.
    if !filter.match_output.is_empty() {
        let blob = lines.join("\n");
        for rule in &filter.match_output {
            if rule.pattern.is_match(&blob) {
                if let Some(ref unless_re) = rule.unless
                    && unless_re.is_match(&blob)
                {
                    continue;
                }
                return (rule.message.clone(), Lossiness::Whole);
            }
        }
    }

    // 4. strip OR keep (mutually exclusive at compile time)
    match &filter.line_filter {
        LineFilter::Strip(set) => lines.retain(|l| !set.is_match(l)),
        LineFilter::Keep(set) => lines.retain(|l| set.is_match(l)),
        LineFilter::None => {}
    }

    // 5. truncate_lines_at — unicode-safe per-line char truncate
    let mut intra_line_loss = false;
    if let Some(max_chars) = filter.truncate_lines_at {
        lines = lines
            .into_iter()
            .map(|line| {
                // Byte length bounds char count: a line
                // already within the cap in bytes cannot
                // exceed it in chars.
                if line.len() <= max_chars {
                    return line;
                }
                let truncated = truncate(&line, max_chars);
                if truncated != line {
                    intra_line_loss = true;
                }
                truncated
            })
            .collect();
    }

    // Lossiness only needs to know whether the cut was
    // a pure tail drop; the line snapshot this used to
    // clone for that was never read.
    let snapshot_for_tail = !intra_line_loss
        && filter.tail_lines.is_none()
        && (filter.head_lines.is_some() || filter.max_lines.is_some());

    let (lines, noncontiguous_drop, head_cut, max_cut) = head_tail_max(filter, lines);

    // 8. on_empty
    let result = lines.join("\n");
    if result.trim().is_empty()
        && let Some(ref msg) = filter.on_empty
    {
        return (msg.clone(), Lossiness::None);
    }

    let loss = if snapshot_for_tail {
        match (head_cut, max_cut) {
            (Some(_), Some(_)) => Lossiness::Whole,
            (Some(head), None) => Lossiness::Tail {
                tail_offset: head + 1,
            },
            (None, Some(max)) => Lossiness::Tail {
                tail_offset: max + 1,
            },
            (None, None) => Lossiness::None,
        }
    } else if noncontiguous_drop || intra_line_loss || head_cut.is_some() || max_cut.is_some() {
        Lossiness::Whole
    } else {
        Lossiness::None
    };

    (result, loss)
}

/// Stages 6-7: head/tail omission, then absolute `max_lines`
/// cap. Returns the cut lines plus lossiness inputs
/// (noncontiguous drop, head cut, max cut).
fn head_tail_max(
    filter: &CompiledFilter,
    mut lines: Vec<String>,
) -> (Vec<String>, bool, Option<usize>, Option<usize>) {
    // 6. head + tail
    let total = lines.len();
    let mut noncontiguous_drop = false;
    let mut head_cut: Option<usize> = None;
    if let (Some(head), Some(tail)) = (filter.head_lines, filter.tail_lines) {
        if total > head + tail {
            let tail_part = lines.split_off(total - tail);
            lines.truncate(head);
            lines.push(format!("... ({} lines omitted)", total - head - tail));
            lines.extend(tail_part);
            noncontiguous_drop = true;
        }
    } else if let Some(head) = filter.head_lines {
        if total > head {
            lines.truncate(head);
            lines.push(format!("... ({} lines omitted)", total - head));
            head_cut = Some(head);
        }
    } else if let Some(tail) = filter.tail_lines
        && total > tail
    {
        let omitted = total - tail;
        lines.drain(..omitted);
        lines.insert(0, format!("... ({omitted} lines omitted)"));
        noncontiguous_drop = true;
    }

    // 7. max_lines — absolute cap after head/tail (marker lines
    // count toward the pre-cap length, as upstream)
    let mut max_cut: Option<usize> = None;
    if let Some(max) = filter.max_lines
        && lines.len() > max
    {
        let dropped = lines.len() - max;
        lines.truncate(max);
        lines.push(format!("... ({dropped} lines truncated)"));
        max_cut = Some(max);
    }
    (lines, noncontiguous_drop, head_cut, max_cut)
}

/// Upstream `text/` crate `strip_ansi`: CSI sequences only
/// (`ESC [ params letter`), exactly as pinned.
fn strip_ansi(text: &str) -> String {
    static ANSI_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[a-zA-Z]").expect("valid regex"));
    ANSI_RE.replace_all(text, "").into_owned()
}

/// Upstream `text/` crate `truncate`: char-count based; over the
/// limit keeps `max_len - 3` chars plus `"..."`, and
/// `max_len < 3` yields `"..."` outright.
fn truncate(s: &str, max_len: usize) -> String {
    let char_count = s.chars().count();
    if char_count <= max_len {
        s.to_string()
    } else if max_len < 3 {
        "...".to_string()
    } else {
        format!("{}...", s.chars().take(max_len - 3).collect::<String>())
    }
}

/// Why `compress` returned its input unfiltered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Passthrough {
    /// No filter matched the command (original-faithful: no
    /// content-detect fallback).
    UnknownCommand,
    /// Input exceeded `MAX_INPUT_BYTES`.
    OversizedInput,
    /// Filtered output would be longer than the input.
    NeverWorse,
    /// Matched handler/filter disabled in config (R7
    /// per-filter enable map): verbatim passthrough.
    Disabled,
}

/// Result of `compress`: output text plus matched-filter
/// metadata for counts-only stats. `filter` is set whenever a
/// filter matched, even on a never-worse passthrough.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub output: String,
    pub filter: Option<String>,
    pub lossiness: Lossiness,
    /// True when the matched filter has `filter_stderr` and the
    /// supplied stderr was merged into the filtered blob.
    pub stderr_merged: bool,
    pub passthrough: Option<Passthrough>,
}

/// Router-facing entry: first-match lookup by command, then the
/// exact pipeline inside the safety shell. Pure; fail-open by
/// construction (every failure mode is a passthrough, regexes
/// are precompiled, no panics on arbitrary input).
///
/// `stderr` is merged as `stdout + stderr` (no separator, as
/// upstream's runner) only when the matched filter sets
/// `filter_stderr`; otherwise it is ignored here and stays the
/// caller's to preserve. In-router the tool result is one blob,
/// so R6 passes `None` and `filter_stderr` is a documented
/// no-op there; the merge exists for API completeness/testing.
#[must_use]
pub fn compress(registry: &Registry, command: &str, stdout: &str, stderr: Option<&str>) -> Outcome {
    let Some(filter) = registry.find(command) else {
        return Outcome {
            output: stdout.to_string(),
            filter: None,
            lossiness: Lossiness::None,
            stderr_merged: false,
            passthrough: Some(Passthrough::UnknownCommand),
        };
    };
    let stderr_merged = filter.filter_stderr && stderr.is_some();
    let combined;
    let blob: &str = if stderr_merged {
        combined = format!("{stdout}{}", stderr.unwrap_or_default());
        &combined
    } else {
        stdout
    };
    if blob.len() > MAX_INPUT_BYTES {
        return Outcome {
            output: blob.to_string(),
            filter: Some(filter.name.clone()),
            lossiness: Lossiness::None,
            stderr_merged,
            passthrough: Some(Passthrough::OversizedInput),
        };
    }
    let (filtered, lossiness) = apply_with_info(filter, blob);
    if filtered.len() > blob.len() {
        return Outcome {
            output: blob.to_string(),
            filter: Some(filter.name.clone()),
            lossiness: Lossiness::None,
            stderr_merged,
            passthrough: Some(Passthrough::NeverWorse),
        };
    }
    Outcome {
        output: filtered,
        filter: Some(filter.name.clone()),
        lossiness,
        stderr_merged,
        passthrough: None,
    }
}
