//! Compound-command reduction for the in-router RTK
//! entry: real agent shell calls are almost never bare
//! (`cd repo && cargo test 2>&1 | tail -50` is the
//! norm), and a bare-command-only claim compresses
//! ~0% of real traffic. Upstream RTK rewrites the
//! command before exec; in-router the blob already
//! exists, so this reduces a compound command to the
//! one producing command whose output the blob is:
//!
//! - sequence segments (`&&`, `||`, `;`, newline) may
//!   surround exactly one producing segment with
//!   silent ones (`cd`, `export`, `set`, `true`, …);
//!   `echo`/`printf` markers, `source`/`.` and
//!   file-mutating segments pass through (their output
//!   is in the blob and would be dropped);
//! - a pipeline may cap that segment with `tail` /
//!   `head` / identity `cat` stages (the blob is a
//!   subset of the producing output; handlers
//!   shape-check before transforming);
//! - redirections are stripped (`2>&1`, `2>/dev/null`,
//!   stdin files); stdout redirected to a file means
//!   the blob is not that segment's stdout, so it
//!   counts as silent, never as the candidate;
//! - wrappers unwrap (`timeout`, `nice`, `env`,
//!   `sudo`, `bash -lc '…'`, …) and command
//!   substitution in candidate arguments is
//!   placeholdered (the output is still the
//!   candidate's).
//!
//! Anything else — two producing segments sharing one
//! blob, a transforming pipeline stage (`grep`, `sed`,
//! `jq`, …), loops/conditionals, background jobs,
//! heredocs, process substitution, unbalanced quotes
//! — reduces to `None` and passes through verbatim,
//! exactly as a bare unknown command does.

mod classify;

use classify::{Seg, classify_group};

/// Reduce `command` to `(words, effective)` for the
/// single producing command, or `None` for passthrough.
/// `effective` is the reconstructed inner command the
/// TOML catalog matches against.
pub(super) fn reduce_command(command: &str) -> Option<(Vec<String>, String)> {
    reduce_depth(command, 0)
}

fn reduce_depth(command: &str, depth: usize) -> Option<(Vec<String>, String)> {
    if depth > 3 {
        return None;
    }
    let trimmed = command.trim();
    if let Some(inner) = strip_group(trimmed) {
        return reduce_depth(inner, depth + 1);
    }
    let segments = split_segments(trimmed)?;
    // Group pipeline-connected segments; sequence
    // operators start a new group.
    let mut groups: Vec<Vec<&Segment>> = Vec::new();
    for segment in &segments {
        if segment.pipe {
            groups.last_mut()?.push(segment);
        } else {
            groups.push(vec![segment]);
        }
    }
    let mut candidate: Option<Vec<String>> = None;
    for group in &groups {
        match classify_group(group, depth) {
            Seg::Candidate(words) => {
                if candidate.is_some() {
                    // Two producers, one blob: no single
                    // handler may claim it.
                    return None;
                }
                candidate = Some(words);
            }
            Seg::Silent => {}
            // Marker output (echo/printf) is part of the
            // blob; transforming would silently drop it.
            Seg::Marker | Seg::Opaque => return None,
        }
    }
    let words = candidate?;
    let effective = words
        .iter()
        .map(|word| {
            if word.is_empty()
                || word
                    .chars()
                    .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '\\'))
            {
                format!("'{}'", word.replace('\'', "'\\''"))
            } else {
                word.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    Some((words, effective))
}

/// Whole-command subshell `( … )` / brace group
/// `{ …; }` inner text, when the group spans the
/// whole command.
fn strip_group(trimmed: &str) -> Option<&str> {
    if let Some(rest) = trimmed.strip_prefix('(')
        && let Some(inner) = rest.strip_suffix(')')
        && balanced(inner)
    {
        return Some(inner);
    }
    if let Some(rest) = trimmed.strip_prefix('{')
        && let Some(inner) = rest.strip_suffix('}')
        && (rest.starts_with([' ', '\t', '\n']) || inner.trim().is_empty())
    {
        return Some(inner);
    }
    None
}

fn balanced(text: &str) -> bool {
    let mut depth = 0_i32;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                if !chars.by_ref().any(|ch| ch == '\'') {
                    return false;
                }
            }
            '"' => {
                let mut closed = false;
                while let Some(ch) = chars.next() {
                    match ch {
                        '\\' => {
                            chars.next();
                        }
                        '"' => {
                            closed = true;
                            break;
                        }
                        _ => {}
                    }
                }
                if !closed {
                    return false;
                }
            }
            '\\' => {
                chars.next();
            }
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

struct Segment {
    /// Connected to the previous segment by `|`/`|&`.
    pipe: bool,
    text: String,
}

/// Split on top-level `&&`/`||`/`;`/newline (sequence)
/// and `|`/`|&` (pipeline), respecting quotes,
/// escapes, `$(…)` and subshell nesting. `None` on
/// background `&`, heredoc, process substitution, or
/// unbalanced quoting/nesting — all opaque shapes.
fn split_segments(command: &str) -> Option<Vec<Segment>> {
    let chars: Vec<char> = command.chars().collect();
    let mut segments = Vec::new();
    let mut cur = String::new();
    let mut pipe_next = false;
    let mut paren = 0_i32;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            // Quoted span copied whole; operators inside
            // quotes never split.
            '\'' | '"' | '`' => {
                let end = quoted_end(&chars, i)?;
                cur.extend(&chars[i..end]);
                i = end;
            }
            '\\' => {
                cur.push(c);
                if let Some(n) = next {
                    cur.push(n);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '(' => {
                paren += 1;
                cur.push(c);
                i += 1;
            }
            ')' => {
                paren -= 1;
                if paren < 0 {
                    return None;
                }
                cur.push(c);
                i += 1;
            }
            '<' | '>' if next == Some('(') => return None,
            '<' if next == Some('<') && chars.get(i + 2).copied() != Some('<') => {
                return None; // heredoc body is not commands
            }
            '&' if paren == 0 && next == Some('&') => {
                segments.push(Segment {
                    pipe: pipe_next,
                    text: std::mem::take(&mut cur),
                });
                pipe_next = false;
                i += 2;
            }
            '&' if paren == 0 && next != Some('>') && !cur.ends_with(['>', '<']) => {
                return None; // background job: async output
            }
            '|' if paren == 0 => {
                segments.push(Segment {
                    pipe: pipe_next,
                    text: std::mem::take(&mut cur),
                });
                pipe_next = next != Some('|');
                i += if matches!(next, Some('|' | '&')) {
                    2
                } else {
                    1
                };
            }
            ';' | '\n' if paren == 0 => {
                if c == ';' && next == Some(';') {
                    return None;
                }
                segments.push(Segment {
                    pipe: pipe_next,
                    text: std::mem::take(&mut cur),
                });
                pipe_next = false;
                i += 1;
            }
            _ => {
                cur.push(c);
                i += 1;
            }
        }
    }
    if paren != 0 {
        return None;
    }
    segments.push(Segment {
        pipe: pipe_next,
        text: cur,
    });
    Some(segments)
}

/// Index just past the quoted span starting at `start`
/// (`'…'`, `"…"`, or `` `…` ``; escapes honored except
/// inside single quotes).
fn quoted_end(chars: &[char], start: usize) -> Option<usize> {
    let quote = chars[start];
    let mut i = start + 1;
    while i < chars.len() {
        match chars[i] {
            '\\' if quote != '\'' => i += 1,
            c if c == quote => return Some(i + 1),
            _ => {}
        }
        i += 1;
    }
    None
}

struct Cleaned {
    text: String,
    stdout_to_file: bool,
    has_subst: bool,
}

/// Strip redirections from one segment and placeholder
/// command substitutions, so `shell_words` can parse
/// the rest. `None` on heredoc/process substitution.
fn clean_segment(text: &str) -> Option<Cleaned> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut stdout_to_file = false;
    let mut has_subst = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\'' => {
                // Single-quoted span verbatim.
                out.push(c);
                i += 1;
                while i < chars.len() {
                    out.push(chars[i]);
                    i += 1;
                    if chars[i - 1] == '\'' {
                        break;
                    }
                }
            }
            '"' => {
                out.push(c);
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        out.push(chars[i]);
                        out.push(chars[i + 1]);
                        i += 2;
                    } else if chars[i] == '$' && chars.get(i + 1) == Some(&'(') {
                        let end = subst_end(&chars, i)?;
                        out.push_str("__rtk_subst__");
                        has_subst = true;
                        i = end;
                    } else if chars[i] == '`' {
                        let end = backtick_end(&chars, i)?;
                        out.push_str("__rtk_subst__");
                        has_subst = true;
                        i = end;
                    } else {
                        out.push(chars[i]);
                        i += 1;
                    }
                }
                if i < chars.len() {
                    out.push('"');
                    i += 1;
                }
            }
            '\\' => {
                out.push(c);
                if let Some(n) = chars.get(i + 1) {
                    out.push(*n);
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '$' if chars.get(i + 1) == Some(&'(') => {
                let end = subst_end(&chars, i)?;
                out.push_str("__rtk_subst__");
                has_subst = true;
                i = end;
            }
            '`' => {
                let end = backtick_end(&chars, i)?;
                out.push_str("__rtk_subst__");
                has_subst = true;
                i = end;
            }
            '<' | '>' => {
                if chars.get(i + 1) == Some(&'(') {
                    return None;
                }
                let (consumed, to_file) = redirection(&chars, i, &mut out)?;
                stdout_to_file |= to_file;
                i += consumed;
            }
            '&' if chars.get(i + 1) == Some(&'>') => {
                // `&>file` / `&>>file`: both streams.
                let mut j = i + 2;
                if chars.get(j) == Some(&'>') {
                    j += 1;
                }
                let (target, end) = redirect_target(&chars, j)?;
                if !is_terminal_target(&target) {
                    stdout_to_file = true;
                }
                out.push(' ');
                i = end;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    Some(Cleaned {
        text: out,
        stdout_to_file,
        has_subst,
    })
}

/// Index just past the `)` matching the `$(` at `start`.
fn subst_end(chars: &[char], start: usize) -> Option<usize> {
    let mut depth = 0_i32;
    let mut i = start + 1;
    while i < chars.len() {
        match chars[i] {
            '\'' => {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    i += 1;
                }
            }
            '"' => {
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
            }
            '\\' => i += 1,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn backtick_end(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start + 1;
    while i < chars.len() {
        match chars[i] {
            '\\' => i += 1,
            '`' => return Some(i + 1),
            _ => {}
        }
        i += 1;
    }
    None
}

fn is_terminal_target(target: &str) -> bool {
    matches!(
        target,
        "/dev/stdout" | "/dev/stderr" | "/dev/tty" | "/dev/fd/1" | "/dev/fd/2"
    ) || target.starts_with('&')
}

/// Parse one redirection whose operator starts at
/// `start` (`<`/`>`), removing a trailing fd number
/// already written to `out`. Returns chars consumed
/// from `start` and whether stdout goes to a file
/// (or `/dev/null`), i.e. the blob is not stdout.
fn redirection(chars: &[char], start: usize, out: &mut String) -> Option<(usize, bool)> {
    // Trailing fd digits in `out` belong to the
    // redirection only at a token boundary.
    let mut fd: Option<u32> = None;
    let trimmed_len = out.trim_end().len();
    let digits: String = out[..trimmed_len]
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if !digits.is_empty() {
        let before = &out[..trimmed_len - digits.len()];
        if before.is_empty() || before.ends_with([' ', '\t']) {
            fd = digits.parse().ok();
            out.truncate(trimmed_len - digits.len());
        }
    }
    let op = chars[start];
    let mut j = start + 1;
    let mut append = false;
    if chars.get(j) == Some(&op) {
        append = true;
        j += 1;
        if op == '<' && chars.get(j) == Some(&'<') {
            j += 1; // herestring `<<<`
        } else if op == '<' {
            return None; // heredoc `<<`
        }
    }
    let _ = append;
    let (target, end) = redirect_target(chars, j)?;
    let stdout_to_file = op == '>' && fd.unwrap_or(1) == 1 && !is_terminal_target(&target);
    out.push(' ');
    Some((end - start, stdout_to_file))
}

/// Redirection target word at/after `start` (spaces
/// skipped): `&fd`, quoted string, or bare word.
fn redirect_target(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut i = start;
    while i < chars.len() && matches!(chars[i], ' ' | '\t') {
        i += 1;
    }
    if i >= chars.len() {
        return None;
    }
    if chars[i] == '&' {
        let mut j = i + 1;
        while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == '-') {
            j += 1;
        }
        return Some((chars[i..j].iter().collect(), j));
    }
    if matches!(chars[i], '\'' | '"') {
        let quote = chars[i];
        let mut j = i + 1;
        let mut target = String::new();
        while j < chars.len() && chars[j] != quote {
            target.push(chars[j]);
            j += 1;
        }
        return Some((target, (j + 1).min(chars.len())));
    }
    let mut j = i;
    while j < chars.len() && !matches!(chars[j], ' ' | '\t' | ';' | '|' | '&' | '<' | '>') {
        j += 1;
    }
    if j == i {
        return None;
    }
    Some((chars[i..j].iter().collect(), j))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reduced(command: &str) -> Option<Vec<String>> {
        reduce_command(command).map(|(words, _)| words)
    }

    #[test]
    fn reduces_everyday_compound_shapes() {
        for (command, prog) in [
            ("cargo test", "cargo"),
            ("cd /repo && cargo test", "cargo"),
            ("cd /repo && cargo test 2>&1 | tail -50", "cargo"),
            ("git -C /repo status --porcelain | head -40", "git"),
            ("export A=1; ls -la", "ls"),
            ("timeout 30s gh pr list", "gh"),
            ("sudo -n systemctl status nginx", "systemctl"),
            ("bash -lc 'cd /repo && git log --oneline -20'", "git"),
            ("FOO=1 /usr/bin/git diff 2>/dev/null", "git"),
            ("grep -rn pattern src | head -n 100", "grep"),
            ("cargo test || true", "cargo"),
            ("(cd /repo && cargo test)", "cargo"),
            ("{ cd /repo; cargo test; }", "cargo"),
            ("cargo test > /tmp/out.txt; git status", "git"),
            ("env FOO=1 cargo test", "cargo"),
            ("git log --since=$(date +%F) --oneline", "git"),
        ] {
            let words = reduced(command).unwrap_or_else(|| panic!("{command}"));
            assert_eq!(words[0], prog, "{command}");
        }
    }

    #[test]
    fn opaque_shapes_pass_through() {
        for command in [
            "cargo test && git status",
            "git status; git diff",
            "cargo test | grep passed",
            "cargo test | wc -l",
            "for i in 1 2; do cargo test; done",
            "echo $(cargo test)",
            "cargo test &",
            "cat <<EOF\nhello\nEOF",
            "diff <(ls a) <(ls b)",
            "python3 -c 'print(1)'",
            "xargs grep pattern",
            "ls | sort",
            "echo hi | grep h",
            "cargo test | tail -f",
            "cargo test | cat /etc/hosts",
            "grep 'unclosed",
            "env",
            "command -v cargo",
            "cargo test; echo done",
            "source ./env.sh && cargo test",
            ". ./env.sh && cargo test",
            "mkdir -p out && cargo test",
            "rm -rf out; cargo test",
            "cargo test | tail --help",
            "cargo test | head --version",
            "cargo test | tail -n",
            "cargo test | tail -n abc",
            "sudo -l cargo test",
            "sudo --unknown-flag value cargo test",
            "timeout --unknown-flag value cargo test",
        ] {
            assert!(reduced(command).is_none(), "{command}");
        }
    }
}
