//! Unified-diff compaction, adapted from rtk-ai/rtk v1.4.0
//! `src/cmds/git/git_cmd.rs` `compact_diff` (Apache-2.0),
//! shared by git diff/show, gh pr diff, glab mr diff, and
//! standalone `diff` output. Byte-exact on shaped diff text.

/// Upstream `compact_diff` (max 100 shown lines per hunk,
/// leading-context budget `max_lines / 10`, per-file `+a -d`).
/// The `[full diff: rtk git diff --no-compact]` trailer is
/// kept verbatim; in-router it names the uncompacted shape.
pub(crate) fn compact_diff(diff: &str, max_lines: usize) -> String {
    let mut result: Vec<String> = Vec::new();
    let mut current_file = String::new();
    let (mut added, mut removed) = (0usize, 0usize);
    let mut hunk: Option<HunkHeader> = None;
    let mut hunk_shown = 0usize;
    let (mut skipped_add, mut skipped_del) = (0usize, 0usize);
    let mut leading: Vec<String> = Vec::new();
    let mut leading_total = 0usize;
    let leading_cap = max_lines / 10;
    let mut was_truncated = false;

    for line in diff.lines() {
        if line.starts_with("diff --") {
            flush_leading(&mut leading, &mut result, &mut leading_total, leading_cap);
            if let Some(note) = hunk_note(skipped_del, skipped_add) {
                result.push(note);
                was_truncated = true;
                skipped_del = 0;
                skipped_add = 0;
            }
            if !current_file.is_empty() && (added > 0 || removed > 0) {
                result.push(format!("  +{added} -{removed}"));
            }
            current_file = diff_header_path(line);
            result.push(format!("\n{current_file}"));
            added = 0;
            removed = 0;
            hunk = None;
            hunk_shown = 0;
        } else if let Some(header) = parse_hunk_header(line) {
            flush_leading(&mut leading, &mut result, &mut leading_total, leading_cap);
            if let Some(note) = hunk_note(skipped_del, skipped_add) {
                result.push(note);
                was_truncated = true;
                skipped_del = 0;
                skipped_add = 0;
            }
            hunk = Some(header);
            hunk_shown = 0;
            result.push(line.to_string());
        } else if let Some(header) = hunk.as_mut() {
            if header.exhausted() {
                hunk = None;
                continue;
            }
            if line.starts_with('\\') {
                continue;
            }
            let width = header.prefix_width.min(line.len());
            let markers = &line.as_bytes()[..width];
            let is_add = markers.contains(&b'+');
            let is_del = markers.contains(&b'-');
            header.consume(markers);
            if is_add || is_del {
                added += usize::from(is_add);
                removed += usize::from(is_del);
                if hunk_shown < 100 {
                    flush_leading(&mut leading, &mut result, &mut leading_total, leading_cap);
                    result.push(line.to_string());
                    hunk_shown += 1;
                } else if is_del {
                    skipped_del += 1;
                } else {
                    skipped_add += 1;
                }
                leading.clear();
            } else if hunk_shown > 0 {
                if hunk_shown < 100 {
                    result.push(line.to_string());
                    hunk_shown += 1;
                }
            } else if leading_total < leading_cap {
                if leading.len() == 3 {
                    leading.remove(0);
                }
                leading.push(line.to_string());
            }
            if header.exhausted() {
                hunk = None;
                flush_leading(&mut leading, &mut result, &mut leading_total, leading_cap);
            }
        }
        if result.len().saturating_sub(leading_total) >= max_lines {
            result.push("\n... (more changes truncated)".to_string());
            was_truncated = true;
            break;
        }
    }
    flush_leading(&mut leading, &mut result, &mut leading_total, leading_cap);
    if let Some(note) = hunk_note(skipped_del, skipped_add) {
        result.push(note);
        was_truncated = true;
    }
    if !current_file.is_empty() && (added > 0 || removed > 0) {
        result.push(format!("  +{added} -{removed}"));
    }
    if was_truncated {
        result.push("[full diff: rtk git diff --no-compact]".to_string());
    }
    result.join("\n")
}

struct HunkHeader {
    parents: Vec<usize>,
    new: usize,
    prefix_width: usize,
}

impl HunkHeader {
    fn exhausted(&self) -> bool {
        self.new == 0 && self.parents.iter().all(|&r| r == 0)
    }
    fn consume(&mut self, markers: &[u8]) {
        let is_add = markers.contains(&b'+');
        let is_del = markers.contains(&b'-');
        for (i, remaining) in self.parents.iter_mut().enumerate() {
            let column = markers.get(i).copied();
            let present = if is_del {
                column == Some(b'-')
            } else {
                column != Some(b'+')
            };
            if present {
                *remaining = remaining.saturating_sub(1);
            }
        }
        if is_add || !is_del {
            self.new = self.new.saturating_sub(1);
        }
    }
}

fn parse_hunk_header(line: &str) -> Option<HunkHeader> {
    let at_run = line.len() - line.trim_start_matches('@').len();
    if at_run < 2 {
        return None;
    }
    let body = line[at_run..].split('@').next()?;
    let mut parents = Vec::new();
    let mut new = None;
    for group in body.split_whitespace() {
        let Some(rest) = group.strip_prefix(['-', '+']) else {
            continue;
        };
        let count = match rest.split_once(',') {
            Some((_, c)) => c.parse::<usize>().ok()?,
            None => 1,
        };
        if group.starts_with('-') {
            parents.push(count);
        } else {
            new = Some(count);
        }
    }
    let prefix_width = at_run - 1;
    if parents.len() != prefix_width {
        parents.resize(prefix_width, usize::MAX);
    }
    Some(HunkHeader {
        parents,
        new: new.unwrap_or(0),
        prefix_width,
    })
}

fn hunk_note(deletions: usize, additions: usize) -> Option<String> {
    fn count(n: usize, noun: &str) -> String {
        if n == 1 {
            format!("{n} {noun}")
        } else {
            format!("{n} {noun}s")
        }
    }
    match (deletions, additions) {
        (0, 0) => None,
        (0, a) => Some(format!("  ... ({} truncated)", count(a, "addition"))),
        (d, 0) => Some(format!("  ... ({} truncated)", count(d, "deletion"))),
        (d, a) => Some(format!(
            "  ... ({}, {} truncated)",
            count(d, "deletion"),
            count(a, "addition")
        )),
    }
}

fn flush_leading(
    buffer: &mut Vec<String>,
    result: &mut Vec<String>,
    total: &mut usize,
    cap: usize,
) {
    let keep = buffer.len().min(cap.saturating_sub(*total));
    let skip = buffer.len() - keep;
    for ctx in buffer.drain(..).skip(skip) {
        result.push(ctx);
    }
    *total += keep;
}

fn diff_header_path(line: &str) -> String {
    let Some(rest) = line.splitn(3, ' ').nth(2) else {
        return "unknown".to_string();
    };
    if !line.starts_with("diff --git ") {
        return unquote_path(rest);
    }
    if rest.len() % 2 == 1 {
        let mid = rest.len() / 2;
        if rest.as_bytes().get(mid) == Some(&b' ') {
            let left = unquote_path(&rest[..mid]);
            let right = unquote_path(&rest[mid + 1..]);
            if left == right {
                return left;
            }
            if let (Some((_, lp)), Some((_, rp))) = (left.split_once('/'), right.split_once('/'))
                && lp == rp
            {
                return rp.to_string();
            }
        }
    }
    if let Some(quoted) = rest
        .split(" \"b/")
        .nth(1)
        .and_then(|dst| dst.strip_suffix('"'))
    {
        return unescape_path(quoted);
    }
    match rest.split(" b/").nth(1) {
        Some(path) => path.to_string(),
        None => unquote_path(rest),
    }
}

fn unquote_path(raw: &str) -> String {
    match raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')) {
        Some(quoted) => unescape_path(quoted),
        None => raw.to_string(),
    }
}

fn unescape_path(quoted: &str) -> String {
    let bytes = quoted.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' || i + 1 == bytes.len() {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let escape = bytes[i + 1];
        if escape.is_ascii_digit() {
            let end = (i + 4).min(bytes.len());
            let octal = std::str::from_utf8(&bytes[i + 1..end])
                .ok()
                .and_then(|d| u8::from_str_radix(d, 8).ok());
            if let Some(byte) = octal {
                out.push(byte);
                i = end;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
            continue;
        }
        out.push(match escape {
            b'a' => 0x07,
            b'b' => 0x08,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 0x0b,
            b'f' => 0x0c,
            b'r' => b'\r',
            other => other,
        });
        i += 2;
    }
    String::from_utf8_lossy(&out).into_owned()
}
