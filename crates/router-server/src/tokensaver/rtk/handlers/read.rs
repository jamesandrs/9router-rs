//! ls/tree/read/cat/head/tail/wc families, adapted from
//! rtk-ai/rtk v1.4.0 `src/cmds/system/{ls,tree,read,wc_cmd}.rs`
//! (Apache-2.0). `ls -l` long form parses byte-exact via
//! upstream `compact_ls` (dirs first, octal perms with `-l`,
//! noise dirs filtered unless `-a`, cap `CAP_INVENTORY`,
//! `... (N more[, M filtered])` note, tee hint dropped);
//! plain column names are semantic (one per line, same cap
//! and noise rule). `tree` drops the summary line byte-exact
//! and noise subtrees semantically (upstream injects `-I`).
//! `read`/`cat` default level is none upstream (full
//! content), so plain output passes through; explicit
//! `--max-lines` (smart truncate), `--head/tail-lines`,
//! `--line-numbers`, `-l minimal|aggressive` transform.
//! `head`/`tail` output is already windowed: passthrough.
//! `wc` formatting is byte-exact upstream.

use super::{CAP_INVENTORY, NOISE_DIRS, Verdict, asks_help, strip_ansi};
use std::fmt::Write as _;

pub(super) fn handle(prog: &str, args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("read", Verdict::Passthrough);
    }
    let out = strip_ansi(stdout);
    match prog {
        "ls" => ("ls", ls(args, &out)),
        "tree" => ("tree", Verdict::Transformed(tree(args, &out))),
        "wc" => ("wc", Verdict::Transformed(wc(args, &out))),
        "head" | "tail" => (
            if prog == "head" { "head" } else { "tail" },
            Verdict::Passthrough,
        ),
        _ => ("read", read(args, &out)),
    }
}

fn short_flags(args: &[String]) -> String {
    args.iter()
        .take_while(|a| a.as_str() != "--")
        .filter(|a| a.starts_with('-') && !a.starts_with("--") && a.len() > 1)
        .flat_map(|a| a[1..].chars())
        .collect()
}

// --- ls ---------------------------------------------------------------

fn ls(args: &[String], out: &str) -> Verdict {
    if args
        .iter()
        .any(|a| a == "-R" || a == "--recursive" || a == "--tree")
    {
        return Verdict::Passthrough;
    }
    let flags = short_flags(args);
    let show_all = flags.contains('a')
        || flags.contains('A')
        || args.iter().any(|a| a == "--all" || a == "--almost-all");
    let show_long = flags.contains('l')
        || flags.contains('n')
        || args
            .iter()
            .any(|a| a == "--format=long" || a == "--format=verbose");
    let long_shaped = out
        .lines()
        .any(|l| parse_ls_line(l).is_some() || l.starts_with("total "));
    if long_shaped {
        let (entries, parsed, truncated, filtered) = compact_ls(out, show_all, show_long);
        let has_content = out
            .lines()
            .any(|l| !l.starts_with("total ") && !l.is_empty() && !is_dotdir(l));
        if parsed == 0 && has_content && entries.trim() != "(empty)" {
            return Verdict::Passthrough;
        }
        let mut result = entries;
        if let Some(note) = hidden_note(truncated.len(), filtered.len()) {
            result.push_str(&note);
            result.push('\n');
        }
        return Verdict::Transformed(result);
    }
    // Plain names (columns or one-per-line), semantic.
    let mut names: Vec<String> = out
        .split_whitespace()
        .map(|n| n.trim_end_matches('/').to_string())
        .collect();
    if names.is_empty() {
        return Verdict::Transformed("(empty)\n".to_string());
    }
    let mut filtered = 0usize;
    if !show_all {
        let before = names.len();
        names.retain(|n| !NOISE_DIRS.contains(&n.as_str()));
        filtered = before - names.len();
    }
    let total = names.len();
    let mut result: Vec<String> = names.into_iter().take(CAP_INVENTORY).collect();
    let truncated = total.saturating_sub(CAP_INVENTORY);
    if let Some(note) = hidden_note(truncated, filtered) {
        result.push(note);
    }
    Verdict::Transformed(result.join("\n") + "\n")
}

fn hidden_note(truncated: usize, filtered: usize) -> Option<String> {
    match (truncated, filtered) {
        (0, 0) => None,
        (0, f) => Some(format!("... ({f} filtered)")),
        (t, 0) => Some(format!("... ({t} more)")),
        (t, f) => Some(format!("... ({t} more, {f} filtered)")),
    }
}

#[allow(clippy::cast_precision_loss)] // upstream formula; display only
fn human_size(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1}M", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.1}K", bytes as f64 / 1024.0)
    } else {
        format!("{bytes}B")
    }
}

fn is_dotdir(line: &str) -> bool {
    line.trim().ends_with('.') || line.trim().ends_with("..")
}

/// Upstream `parse_ls_line`: date-anchored, owner/group with
/// spaces safe. Returns (type, perms, size, name).
fn parse_ls_line(line: &str) -> Option<(char, String, u64, String)> {
    use std::sync::LazyLock;
    static DATE_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"\s+(Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec)",
            r"\s+\d{1,2}\s+(?:\d{4}|\d{2}:\d{2})\s+"
        ))
        .expect("valid regex")
    });
    if is_dotdir(line) {
        return None;
    }
    let date = DATE_RE.find(line)?;
    let name = line[date.end()..].to_string();
    let before: Vec<&str> = line[..date.start()].split_whitespace().collect();
    if before.len() < 4 {
        return None;
    }
    let perms = before[0].to_string();
    let file_type = perms.chars().next()?;
    if !matches!(file_type, '-' | 'd' | 'l' | 'c' | 'b' | 'p' | 's') || perms.len() < 10 {
        return None;
    }
    let size = before
        .iter()
        .rev()
        .find_map(|p| p.parse::<u64>().ok())
        .unwrap_or(0);
    Some((file_type, perms, size, name))
}

fn perms_to_octal(perms: &str) -> Option<String> {
    if perms.len() < 10 || !perms.is_ascii() {
        return None;
    }
    let b = perms.as_bytes();
    let value = |r: bool, w: bool, x: bool| u32::from(r) * 4 + u32::from(w) * 2 + u32::from(x);
    let owner = value(b[1] == b'r', b[2] == b'w', matches!(b[3], b'x' | b's'));
    let group = value(b[4] == b'r', b[5] == b'w', matches!(b[6], b'x' | b's'));
    let other = value(b[7] == b'r', b[8] == b'w', matches!(b[9], b'x' | b't'));
    let special = value(
        matches!(b[3], b's' | b'S'),
        matches!(b[6], b's' | b'S'),
        matches!(b[9], b't' | b'T'),
    );
    if special > 0 {
        Some(format!("{special}{owner}{group}{other}"))
    } else {
        Some(format!("{owner}{group}{other}"))
    }
}

/// Upstream `compact_ls`.
fn compact_ls(
    raw: &str,
    show_all: bool,
    show_long: bool,
) -> (String, usize, Vec<String>, Vec<String>) {
    let mut dirs: Vec<(String, Option<String>)> = Vec::new();
    let mut files: Vec<(String, String, Option<String>)> = Vec::new();
    let (mut lines_seen, mut parsed, mut dotdirs) = (0usize, 0usize, 0usize);
    let mut filtered: Vec<String> = Vec::new();
    for line in raw.lines() {
        if line.starts_with("total ") || line.is_empty() {
            continue;
        }
        lines_seen += 1;
        let Some((file_type, perms, size, name)) = parse_ls_line(line) else {
            if is_dotdir(line) {
                dotdirs += 1;
            } else {
                filtered.push(line.trim().to_string());
            }
            continue;
        };
        parsed += 1;
        if !show_all && NOISE_DIRS.contains(&name.as_str()) {
            filtered.push(format!("{name}/"));
            continue;
        }
        let octal = show_long.then(|| perms_to_octal(&perms)).flatten();
        if file_type == 'd' {
            dirs.push((name, octal));
        } else {
            files.push((name, human_size(size), octal));
        }
    }
    if dirs.is_empty() && files.is_empty() {
        if lines_seen > 0 && parsed == 0 {
            if dotdirs == lines_seen {
                return ("(empty)\n".to_string(), 0, Vec::new(), Vec::new());
            }
            return (String::new(), 0, Vec::new(), Vec::new());
        }
        return ("(empty)\n".to_string(), parsed, Vec::new(), filtered);
    }
    let mut all: Vec<String> = Vec::new();
    for (name, octal) in &dirs {
        all.push(match octal {
            Some(o) => format!("{o}  {name}/"),
            None => format!("{name}/"),
        });
    }
    for (name, size, octal) in &files {
        all.push(match (show_long, octal) {
            (false, _) => name.clone(),
            (true, Some(o)) => format!("{o}  {name}  {size}"),
            (true, None) => format!("{name}  {size}"),
        });
    }
    let truncated = if all.len() > CAP_INVENTORY {
        all.split_off(CAP_INVENTORY)
    } else {
        Vec::new()
    };
    let entries = if all.is_empty() {
        String::new()
    } else {
        all.join("\n") + "\n"
    };
    (entries, parsed, truncated, filtered)
}

// --- tree -------------------------------------------------------------

fn tree(args: &[String], out: &str) -> String {
    let show_all = args.iter().any(|a| a == "-a" || a == "--all");
    let has_ignore = args.iter().any(|a| a == "-I" || a.starts_with("--ignore"));
    let mut kept: Vec<&str> = Vec::new();
    let mut skip_depth: Option<usize> = None;
    for line in out.lines() {
        if line.contains("director") && line.contains("file") {
            continue;
        }
        if line.trim().is_empty() && kept.is_empty() {
            continue;
        }
        // Semantic noise pruning: upstream injects `-I` so
        // noise subtrees never print; plain tree printed them.
        let depth = line
            .chars()
            .take_while(|c| matches!(c, '│' | ' ' | '├' | '└' | '─'))
            .count();
        if let Some(skip) = skip_depth {
            if depth > skip {
                continue;
            }
            skip_depth = None;
        }
        if !show_all && !has_ignore {
            let name = line
                .rsplit(['─', ' '])
                .next()
                .unwrap_or("")
                .trim_end_matches('/');
            if NOISE_DIRS.contains(&name) {
                skip_depth = Some(depth);
                continue;
            }
        }
        kept.push(line);
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    if kept.is_empty() {
        "\n".to_string()
    } else {
        kept.join("\n") + "\n"
    }
}

// --- read / cat -------------------------------------------------------

fn read(args: &[String], out: &str) -> Verdict {
    let mut max_lines = None;
    let mut head_lines = None;
    let mut tail_lines = None;
    let mut line_numbers = false;
    let mut level = "none";
    let mut file = "";
    let mut iter = args.iter().peekable();
    while let Some(arg) = iter.next() {
        let value = |iter: &mut std::iter::Peekable<std::slice::Iter<'_, String>>| {
            iter.next().and_then(|v| v.parse::<usize>().ok())
        };
        match arg.as_str() {
            "--max-lines" | "-m" => max_lines = value(&mut iter),
            "--head-lines" => head_lines = value(&mut iter),
            "--tail-lines" => tail_lines = value(&mut iter),
            "--line-numbers" | "-n" => line_numbers = true,
            "-l" | "--level" => {
                level = iter.next().map_or("none", String::as_str);
            }
            _ if arg.starts_with("--max-lines=") => {
                max_lines = arg[12..].parse().ok();
            }
            _ if arg.starts_with("--head-lines=") => {
                head_lines = arg[13..].parse().ok();
            }
            _ if arg.starts_with("--tail-lines=") => {
                tail_lines = arg[13..].parse().ok();
            }
            _ if arg.starts_with("--level=") => level = &arg[8..],
            _ if !arg.starts_with('-') && file.is_empty() => file = arg,
            _ => {}
        }
    }
    if max_lines.is_none()
        && head_lines.is_none()
        && tail_lines.is_none()
        && !line_numbers
        && level == "none"
    {
        return Verdict::Passthrough;
    }
    let mut content = if level == "none" {
        out.to_string()
    } else {
        minimal_filter(out, file, level == "aggressive")
    };
    if content.trim().is_empty() && !out.trim().is_empty() {
        content = out.to_string();
    }
    let windowed = if let Some(n) = head_lines {
        content.lines().take(n).collect::<Vec<_>>().join("\n")
    } else if let Some(n) = tail_lines {
        let lines: Vec<&str> = content.lines().collect();
        lines[lines.len().saturating_sub(n)..].join("\n")
    } else if let Some(n) = max_lines {
        smart_truncate(&content, n)
    } else {
        content
    };
    Verdict::Transformed(if line_numbers {
        format_with_line_numbers(&windowed)
    } else {
        windowed
    })
}

fn format_with_line_numbers(content: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    let width = lines.len().to_string().len();
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        {
            let _ = writeln!(out, "{:>width$}\t{line}", i + 1, width = width);
        };
    }
    out
}

/// Upstream `text/` crate `smart_truncate`.
fn smart_truncate(content: &str, max_lines: usize) -> String {
    if max_lines == 0 {
        return String::new();
    }
    let lines: Vec<&str> = content.lines().collect();
    if lines.len() <= max_lines {
        return content.to_string();
    }
    let mut result = Vec::new();
    let mut kept = 0usize;
    for line in &lines {
        let trimmed = line.trim();
        let important = is_func_signature(trimmed)
            || is_import_line(trimmed)
            || trimmed.starts_with("pub ")
            || trimmed.starts_with("export ")
            || trimmed == "}"
            || trimmed == "{";
        if important || kept < max_lines / 2 {
            result.push((*line).to_string());
            kept += 1;
        }
        if kept >= max_lines - 1 {
            break;
        }
    }
    result.push(format!("[{} more lines]", lines.len() - kept));
    result.join("\n")
}

fn is_func_signature(line: &str) -> bool {
    (line.contains("fn ")
        || line.contains("func ")
        || line.contains("def ")
        || line.contains("function "))
        && line.contains('(')
}

fn is_import_line(line: &str) -> bool {
    line.starts_with("import ")
        || line.starts_with("use ")
        || line.starts_with("from ")
        || line.starts_with("#include")
        || line.starts_with("require(")
}

/// Minimal/aggressive comment strip by extension, upstream
/// `core/filter.rs` shape simplified: full-line comments and
/// block comments dropped, doc comments kept in minimal,
/// blank runs collapsed. Data/unknown extensions untouched
/// in minimal (upstream Data has no comment patterns).
fn minimal_filter(content: &str, file: &str, aggressive: bool) -> String {
    let ext = file.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let (line_comment, block): (Option<&str>, Option<(&str, &str)>) = match ext.as_str() {
        "rs" | "js" | "mjs" | "cjs" | "ts" | "tsx" | "go" | "c" | "h" | "cpp" | "cc" | "cxx"
        | "hpp" | "java" => (Some("//"), Some(("/*", "*/"))),
        "py" | "pyw" | "rb" | "sh" | "bash" | "zsh" => (Some("#"), None),
        _ => (None, None),
    };
    if line_comment.is_none() && !aggressive {
        return content.to_string();
    }
    let mut result: Vec<&str> = Vec::new();
    let mut in_block = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some((start, end)) = block {
            if !in_block && trimmed.starts_with(start) && !trimmed.starts_with("/**") {
                in_block = true;
            }
            if in_block {
                if trimmed.contains(end) {
                    in_block = false;
                }
                continue;
            }
        }
        if let Some(comment) = line_comment
            && trimmed.starts_with(comment)
            && (aggressive || !trimmed.starts_with("///"))
        {
            continue;
        }
        if aggressive && trimmed.is_empty() {
            continue;
        }
        result.push(line);
    }
    let joined = result.join("\n");
    let mut collapsed = String::with_capacity(joined.len());
    let mut blanks = 0;
    for line in joined.lines() {
        if line.trim().is_empty() {
            blanks += 1;
            if blanks > 1 {
                continue;
            }
        } else {
            blanks = 0;
        }
        collapsed.push_str(line);
        collapsed.push('\n');
    }
    collapsed.trim().to_string()
}

// --- wc ---------------------------------------------------------------

#[derive(PartialEq)]
enum WcMode {
    Full,
    Single,
    Mixed,
}

fn wc(args: &[String], out: &str) -> String {
    let flags = short_flags(args);
    let count = flags.chars().filter(|c| "lwcm".contains(*c)).count();
    let mode = match count {
        0 => WcMode::Full,
        1 => WcMode::Single,
        _ => WcMode::Mixed,
    };
    let lines: Vec<&str> = out.trim().lines().collect();
    if lines.is_empty() {
        return String::new();
    }
    if lines.len() == 1 {
        return wc_single(lines[0], &mode);
    }
    wc_multi(&lines, &mode)
}

fn wc_single(line: &str, mode: &WcMode) -> String {
    let parts: Vec<&str> = line.split_whitespace().collect();
    match mode {
        WcMode::Single => parts.first().map_or(String::new(), |s| (*s).to_string()),
        WcMode::Full => {
            if parts.len() >= 3 {
                format!("{}L {}W {}B", parts[0], parts[1], parts[2])
            } else {
                line.trim().to_string()
            }
        }
        WcMode::Mixed => {
            if parts.len() >= 2 && parts.last().is_some_and(|p| p.parse::<u64>().is_err()) {
                parts[..parts.len() - 1].join(" ")
            } else {
                parts.join(" ")
            }
        }
    }
}

fn wc_multi(lines: &[&str], mode: &WcMode) -> String {
    let paths: Vec<&str> = lines
        .iter()
        .filter_map(|l| l.split_whitespace().last())
        .filter(|p| *p != "total")
        .collect();
    let prefix = common_prefix(&paths);
    let strip = |path: &str| path.strip_prefix(&prefix).unwrap_or(path).to_string();
    let mut result = Vec::new();
    for line in lines {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.is_empty() {
            continue;
        }
        let is_total = parts.last() == Some(&"total");
        match mode {
            WcMode::Single => {
                if is_total {
                    result.push(format!("Σ {}", parts.first().unwrap_or(&"0")));
                } else {
                    result.push(format!(
                        "{} {}",
                        parts.first().unwrap_or(&"0"),
                        strip(parts.last().unwrap_or(&""))
                    ));
                }
            }
            WcMode::Full => {
                if is_total {
                    result.push(format!(
                        "Σ {}L {}W {}B",
                        parts.first().unwrap_or(&"0"),
                        parts.get(1).unwrap_or(&"0"),
                        parts.get(2).unwrap_or(&"0")
                    ));
                } else if parts.len() >= 4 {
                    result.push(format!(
                        "{}L {}W {}B {}",
                        parts[0],
                        parts[1],
                        parts[2],
                        strip(parts[3])
                    ));
                } else {
                    result.push(line.trim().to_string());
                }
            }
            WcMode::Mixed => {
                if is_total {
                    result.push(format!("Σ {}", parts[..parts.len() - 1].join(" ")));
                } else if parts.len() >= 2
                    && parts.last().is_some_and(|p| p.parse::<u64>().is_err())
                {
                    result.push(format!(
                        "{} {}",
                        parts[..parts.len() - 1].join(" "),
                        strip(parts.last().unwrap_or(&""))
                    ));
                } else {
                    result.push(parts.join(" "));
                }
            }
        }
    }
    result.join("\n")
}

fn common_prefix(paths: &[&str]) -> String {
    if paths.len() <= 1 {
        return String::new();
    }
    let first = paths[0];
    let Some(pos) = first.rfind('/') else {
        return String::new();
    };
    let mut candidate = first[..=pos].to_string();
    loop {
        if paths.iter().all(|p| p.starts_with(&candidate)) {
            return candidate;
        }
        match candidate[..candidate.len() - 1].rfind('/') {
            Some(pos) => candidate.truncate(pos + 1),
            None => return String::new(),
        }
    }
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
    fn ls_long_byte_shape() {
        let raw = "total 8\ndrwxr-xr-x 2 u g 4096 Jan  1 10:00 src\n-rw-r--r-- 1 u g 2048 Jan  1 10:00 Cargo.toml\ndrwxr-xr-x 3 u g 4096 Jan  1 10:00 node_modules\n";
        let out = text(ls(&["-l".into()], raw));
        assert_eq!(out, "755  src/\n644  Cargo.toml  2.0K\n... (1 filtered)\n");
        let plain = text(ls(&[], "src  Cargo.toml  node_modules\n"));
        assert_eq!(plain, "src\nCargo.toml\n... (1 filtered)\n");
    }

    #[test]
    fn tree_summary_and_noise() {
        let raw = ".\n├── src\n│   └── main.rs\n├── node_modules\n│   └── x.js\n└── Cargo.toml\n\n2 directories, 3 files\n";
        let out = tree(&[], raw);
        assert_eq!(out, ".\n├── src\n│   └── main.rs\n└── Cargo.toml\n");
        assert_eq!(tree(&[], ""), "\n");
    }

    #[test]
    fn read_windows_and_levels() {
        assert!(matches!(
            read(&["f.rs".into()], "a\nb\n"),
            Verdict::Passthrough
        ));
        let content: String = (0..100).fold(String::new(), |mut acc, i| {
            use std::fmt::Write as _;
            let _ = writeln!(acc, "line {i}");
            acc
        });
        let out = text(read(
            &["f.txt".into(), "--max-lines".into(), "10".into()],
            &content,
        ));
        assert!(out.lines().last().unwrap().contains("more lines"));
        let numbered = text(read(&["f.txt".into(), "--line-numbers".into()], "a\nb\n"));
        assert_eq!(numbered, "1\ta\n2\tb\n");
        let minimal = text(read(
            &["f.rs".into(), "-l".into(), "minimal".into()],
            "// comment\nfn main() {}\n/// doc\n",
        ));
        assert_eq!(minimal, "fn main() {}\n/// doc");
    }

    #[test]
    fn wc_byte_shapes() {
        assert_eq!(
            wc(&[], "      30      96     978 scripts/x.py\n"),
            "30L 96W 978B"
        );
        assert_eq!(wc(&["-l".into()], "      30 scripts/x.py\n"), "30");
        let multi = " 10 20 300 src/a.rs\n  5 10 100 src/b.rs\n 15 30 400 total\n";
        assert_eq!(
            wc(&[], multi),
            "10L 20W 300B a.rs\n5L 10W 100B b.rs\nΣ 15L 30W 400B"
        );
    }
}
