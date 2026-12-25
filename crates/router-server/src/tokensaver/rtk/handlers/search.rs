//! grep/rg/find families, adapted from rtk-ai/rtk v1.4.0
//! `src/cmds/system/search.rs` + `find_cmd.rs` (Apache-2.0).
//! Upstream injects `-nH --null` and parses `file\0line:content`;
//! that shaped form is parsed byte-exact here too. Plain
//! `file:line:content` / `file:content` / bare content is the
//! semantic mapping: same grouping, per-file cap 25, total
//! cap 200, `clean_line` width 80, `N matches in M files:`
//! header only when capping shrank output, `+N more in file`
//! / `+N more files` markers (tee hints dropped). Shape flags
//! (`-c -l -L -o --json --files`...) pass through or fold
//! like upstream's bare-file-list path. `find` render is
//! upstream's grouped `NF ND:` form, cap `CAP_INVENTORY`.

use super::{CAP_INVENTORY, NOISE_DIRS, Verdict, asks_help, strip_ansi};
use std::collections::BTreeMap;
use std::fmt::Write as _;

const MAX_RESULTS: usize = 200;
const MAX_PER_FILE: usize = 25;
const MAX_LINE_LEN: usize = 80;

pub(super) fn handle(prog: &str, args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("search", Verdict::Passthrough);
    }
    let out = strip_ansi(stdout);
    match prog {
        "find" => ("find", find(args, &out)),
        _ => (if prog == "rg" { "rg" } else { "grep" }, grep(args, &out)),
    }
}

fn has_short(args: &[String], letters: &str) -> bool {
    args.iter().take_while(|a| a.as_str() != "--").any(|a| {
        a.starts_with('-') && !a.starts_with("--") && a[1..].chars().any(|c| letters.contains(c))
    })
}

fn grep(args: &[String], out: &str) -> Verdict {
    // Already-minimal shapes upstream forwards verbatim.
    if has_short(args, "coq")
        || args.iter().any(|a| {
            matches!(
                a.as_str(),
                "--count" | "--only-matching" | "--quiet" | "--json" | "--files-with-matches"
            )
        })
    {
        return Verdict::Passthrough;
    }
    // Bare file list (-l/-L/--files): fold shared prefix.
    if has_short(args, "lL") || args.iter().any(|a| a == "--files") {
        return match fold_path_prefix(out) {
            Some(folded) => Verdict::Transformed(folded),
            None => Verdict::Passthrough,
        };
    }
    if out.trim().is_empty() {
        return Verdict::Transformed(String::new());
    }
    let pattern = extract_pattern(args);
    let show_line = has_short(args, "n") || args.iter().any(|a| a == "--line-number");
    let entries = parse_entries(out);
    if entries.is_empty() {
        return Verdict::Passthrough;
    }
    // Unparseable majority: upstream re-runs verbatim; here
    // the blob passes through rather than dropping lines.
    let total_lines = out.lines().filter(|l| !l.is_empty() && *l != "--").count();
    if entries.len() * 2 < total_lines {
        return Verdict::Passthrough;
    }
    Verdict::Transformed(render_matches(&entries, &pattern, show_line))
}

struct Entry {
    file: String,
    line: Option<usize>,
    is_match: bool,
    content: String,
}

fn parse_entries(out: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    for raw in out.lines() {
        if raw.is_empty() || raw == "--" {
            continue;
        }
        if let Some(entry) = parse_null_line(raw).or_else(|| parse_plain_line(raw)) {
            entries.push(entry);
        }
    }
    entries
}

/// Upstream shaped form `file\0line[:-]content`.
fn parse_null_line(line: &str) -> Option<Entry> {
    let (file, rest) = line.split_once('\0')?;
    let digits: usize = rest.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let (num, tail) = rest.split_at(digits);
    let (sep, content) = tail.split_at(1.min(tail.len()));
    Some(Entry {
        file: file.to_string(),
        line: num.parse().ok(),
        is_match: sep != "-",
        content: content.to_string(),
    })
}

/// Plain forms: `file:line:content`, `file:line-content`
/// (context), `file:content`, or bare content (stdin grep).
fn parse_plain_line(line: &str) -> Option<Entry> {
    let mut parts = line.splitn(3, ':');
    let first = parts.next()?;
    if let (Some(second), Some(rest)) = (parts.next(), parts.next()) {
        if let Ok(num) = second.parse::<usize>() {
            return Some(Entry {
                file: first.to_string(),
                line: Some(num),
                is_match: true,
                content: rest.to_string(),
            });
        }
        // Windows-ish or colon-in-content: only claim when the
        // head looks like a path.
        if first.contains('/') || first.contains('.') {
            return Some(Entry {
                file: first.to_string(),
                line: None,
                is_match: true,
                content: format!("{second}:{rest}"),
            });
        }
    }
    // Context line `file-line-content`.
    if let Some((head, rest)) = line.split_once('-')
        && let Some((file, num)) = head.rsplit_once('-')
        && let Ok(num) = num.parse::<usize>()
    {
        return Some(Entry {
            file: file.to_string(),
            line: Some(num),
            is_match: false,
            content: rest.to_string(),
        });
    }
    Some(Entry {
        file: String::new(),
        line: None,
        is_match: true,
        content: line.to_string(),
    })
}

fn render_matches(entries: &[Entry], pattern: &str, show_line_flag: bool) -> String {
    let mut by_file: BTreeMap<&str, Vec<&Entry>> = BTreeMap::new();
    for entry in entries {
        by_file.entry(&entry.file).or_default().push(entry);
    }
    let total_matches = entries.iter().filter(|e| e.is_match).count();
    let show_file = by_file.len() > 1 || by_file.keys().any(|f| !f.is_empty());
    let show_line = show_line_flag || entries.iter().any(|e| e.line.is_some());
    let mut body = String::new();
    let mut shown = 0usize;
    let mut skipped_files = 0usize;
    for (file, file_entries) in &by_file {
        if shown >= MAX_RESULTS {
            skipped_files += 1;
            continue;
        }
        let display = compact_path(file);
        let mut file_shown = 0usize;
        let mut prev_line = 0usize;
        for entry in file_entries.iter().take(MAX_PER_FILE) {
            if shown >= MAX_RESULTS {
                break;
            }
            if let Some(num) = entry.line {
                if prev_line > 0 && num > prev_line + 1 && !entry.is_match {
                    body.push_str("--\n");
                }
                prev_line = num;
            }
            let sep = if entry.is_match { ':' } else { '-' };
            if show_file && !file.is_empty() {
                body.push_str(&display);
                body.push(sep);
            }
            if show_line && let Some(num) = entry.line {
                body.push_str(&num.to_string());
                body.push(sep);
            }
            body.push_str(&clean_line(&entry.content, MAX_LINE_LEN, pattern));
            body.push('\n');
            shown += 1;
            file_shown += 1;
        }
        let remaining = file_entries.len() - file_shown;
        if remaining > 0 && !file.is_empty() {
            {
                let _ = writeln!(body, "  +{remaining} more in {display}");
            };
        } else if remaining > 0 {
            {
                let _ = writeln!(body, "  +{remaining} more");
            };
        }
    }
    if skipped_files > 0 {
        {
            let _ = writeln!(body, "+{skipped_files} more files");
        };
    }
    let capped = shown < total_matches || skipped_files > 0;
    if capped {
        format!(
            "{total_matches} matches in {} files:\n\n{body}",
            by_file.len()
        )
    } else {
        body
    }
}

/// Upstream `clean_line` (no context-regex branch: that is
/// the `--context-only` CLI mode, not a plain-command shape).
fn clean_line(line: &str, max_len: usize, pattern: &str) -> String {
    let trimmed = line.trim();
    if trimmed.len() <= max_len {
        return trimmed.to_string();
    }
    let lower = trimmed.to_lowercase();
    let pattern_lower = pattern.to_lowercase();
    if !pattern_lower.is_empty()
        && let Some(pos) = lower.find(&pattern_lower)
    {
        let char_pos = lower[..pos].chars().count();
        let chars: Vec<char> = trimmed.chars().collect();
        let char_len = chars.len();
        let start = char_pos.saturating_sub(max_len / 3);
        let end = (start + max_len).min(char_len);
        let start = if end == char_len {
            end.saturating_sub(max_len)
        } else {
            start
        };
        let slice: String = chars[start..end].iter().collect();
        return if start > 0 && end < char_len {
            format!("...{slice}...")
        } else if start > 0 {
            format!("...{slice}")
        } else {
            format!("{slice}...")
        };
    }
    let t: String = trimmed.chars().take(max_len - 3).collect();
    format!("{t}...")
}

/// Upstream `compact_path`.
fn compact_path(path: &str) -> String {
    if path.len() <= 50 {
        return path.to_string();
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() <= 3 {
        return path.to_string();
    }
    format!(
        "{}/.../{}/{}",
        parts[0],
        parts[parts.len() - 2],
        parts[parts.len() - 1]
    )
}

fn extract_pattern(args: &[String]) -> String {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "-e" || arg == "--regexp" {
            return iter.next().cloned().unwrap_or_default();
        }
        if let Some(p) = arg.strip_prefix("--regexp=") {
            return p.to_string();
        }
        if !arg.starts_with('-') {
            return arg.clone();
        }
    }
    String::new()
}

/// Upstream `fold_path_prefix`: shared directory prefix of a
/// bare file list becomes a `prefix (N files)` header.
fn fold_path_prefix(raw: &str) -> Option<String> {
    if raw.contains(['\0', '\r', '\x1b']) {
        return None;
    }
    let paths: Vec<&str> = raw.lines().collect();
    if paths.len() < 2 || paths.iter().any(|p| p.is_empty()) {
        return None;
    }
    let mut prefix: Vec<&str> = paths[0].split('/').collect();
    prefix.pop();
    for path in &paths[1..] {
        let parts: Vec<&str> = path.split('/').collect();
        let mut common = 0;
        while common < prefix.len() && common + 1 < parts.len() && prefix[common] == parts[common] {
            common += 1;
        }
        prefix.truncate(common);
        if prefix.is_empty() {
            return None;
        }
    }
    if prefix.is_empty() || (prefix.len() == 1 && prefix[0].is_empty()) {
        return None;
    }
    let header = format!("{}/", prefix.join("/"));
    let mut out = format!("{header} ({} files)\n", paths.len());
    for path in &paths {
        out.push_str(path.strip_prefix(&header).unwrap_or(path));
        out.push('\n');
    }
    Some(out)
}

// --- find -------------------------------------------------------------

fn find(args: &[String], out: &str) -> Verdict {
    // Action shapes print more than paths: verbatim.
    if args.iter().any(|a| {
        matches!(
            a.as_str(),
            "-ls" | "-printf" | "-exec" | "-execdir" | "-delete" | "-print0" | "-fprint"
        )
    }) {
        return Verdict::Passthrough;
    }
    let show_all = args.iter().any(|a| a == "-a");
    let mut files: Vec<String> = out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| l.strip_prefix("./").unwrap_or(l).to_string())
        .collect();
    if files.is_empty() {
        return Verdict::Transformed(String::new());
    }
    // Upstream native walk filters noise dirs unless asked;
    // plain find already walked them, so dropping is the
    // semantic equivalent, disclosed in the count line.
    let mut filtered = 0usize;
    if !show_all {
        let before = files.len();
        files.retain(|f| !f.split('/').any(|part| NOISE_DIRS.contains(&part)));
        filtered = before - files.len();
    }
    files.sort();
    files.dedup();
    Verdict::Transformed(render_find(&files, filtered))
}

/// Upstream `render` body (grouped by dir, ext summary),
/// tee hint dropped, filtered count disclosed inline.
fn render_find(files: &[String], filtered: usize) -> String {
    if files.is_empty() {
        return if filtered > 0 {
            format!("... ({filtered} filtered)\n")
        } else {
            String::new()
        };
    }
    let mut by_dir: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for file in files {
        let (dir, name) = match file.rsplit_once('/') {
            Some((d, n)) => (d.to_string(), n.to_string()),
            None => (".".to_string(), file.clone()),
        };
        by_dir.entry(dir).or_default().push(name);
    }
    let mut body = format!("{}F {}D:\n\n", files.len(), by_dir.len());
    let mut displayed = 0usize;
    for (dir, names) in &by_dir {
        if displayed >= CAP_INVENTORY {
            break;
        }
        let dir_display = if dir.chars().count() > 50 {
            let tail: String = dir
                .chars()
                .rev()
                .take(47)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            format!("...{tail}")
        } else {
            dir.clone()
        };
        let take = names.len().min(CAP_INVENTORY - displayed);
        {
            let _ = writeln!(body, "{dir_display}/ {}", names[..take].join(" "));
        };
        displayed += take;
    }
    if displayed < files.len() {
        {
            let _ = writeln!(body, "+{} more", files.len() - displayed);
        };
    }
    let mut by_ext: BTreeMap<String, usize> = BTreeMap::new();
    for file in files {
        let ext = file
            .rsplit_once('.')
            .filter(|(stem, _)| !stem.is_empty() && !stem.ends_with('/'))
            .map_or("none", |(_, e)| e);
        *by_ext.entry(ext.to_string()).or_default() += 1;
    }
    if by_ext.len() > 1 {
        let mut exts: Vec<_> = by_ext.iter().collect();
        exts.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let ext_str: Vec<String> = exts
            .iter()
            .take(5)
            .map(|(e, c)| format!(".{e}({c})"))
            .collect();
        {
            let _ = writeln!(body, "\next: {}", ext_str.join(" "));
        };
    }
    if filtered > 0 {
        {
            let _ = writeln!(body, "... ({filtered} filtered)");
        };
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(v: Verdict) -> String {
        match v {
            Verdict::Transformed(s) => s,
            _ => panic!("expected transformed"),
        }
    }

    #[test]
    fn grep_plain_grouped_capped() {
        let mut out = String::new();
        for i in 0..30 {
            {
                let _ = writeln!(out, "src/a.rs:{}:match {i}", i + 1);
            };
        }
        out.push_str("src/b.rs:1:other\n");
        let rendered = text(grep(&["match".into()], &out));
        assert!(rendered.starts_with("31 matches in 2 files:\n\n"));
        assert!(rendered.contains("  +5 more in src/a.rs\n"));
        assert!(rendered.contains("src/b.rs:1:other\n"));
    }

    #[test]
    fn grep_null_shaped_and_clean_line() {
        let out = "src/a.rs\0";
        let rendered = text(grep(&["x".into()], &format!("{out}12:  let x = 1;\n")));
        assert_eq!(rendered, "src/a.rs:12:let x = 1;\n");
        let long = format!("{}needle{}", "a".repeat(100), "b".repeat(100));
        let cleaned = clean_line(&long, 80, "needle");
        assert!(cleaned.contains("needle") && cleaned.len() <= 86);
        assert_eq!(
            compact_path("/Users/patrick/dev/project/src/components/Button.tsx"),
            "/.../components/Button.tsx"
        );
    }

    #[test]
    fn grep_file_list_fold_and_shapes() {
        let out = "/home/u/proj/src/a.rs\n/home/u/proj/src/b.rs\n";
        let rendered = text(grep(&["-l".into(), "x".into()], out));
        assert_eq!(rendered, "/home/u/proj/src/ (2 files)\na.rs\nb.rs\n");
        assert!(matches!(
            grep(&["-c".into(), "x".into()], "a.rs:3\n"),
            Verdict::Passthrough
        ));
    }

    #[test]
    fn find_render_grouped() {
        let out = "./src/main.rs\n./src/lib.rs\n./Cargo.toml\n./node_modules/x/index.js\n";
        let rendered = text(find(&[".".into(), "-name".into(), "*.rs".into()], out));
        assert!(rendered.starts_with("3F 2D:\n\n"));
        assert!(rendered.contains("src/ lib.rs main.rs\n"));
        assert!(rendered.contains("... (1 filtered)\n"));
    }
}
