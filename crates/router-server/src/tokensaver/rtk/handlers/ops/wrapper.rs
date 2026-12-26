//! Meta-wrappers on printed output: smart, err, test,
//! format. Upstream these exec (`smart` reads a file and
//! prints a 2-line heuristic summary, `err`/`test` run a
//! command failures-only, `format` auto-detects and runs
//! a formatter). In-router the printed output is the
//! input: `smart <file>` analyzes printed file content
//! with the upstream heuristic shape, `err`/`test`
//! extract diagnostics/failures from printed output,
//! `format [prettier|black|ruff|biome]` filters printed
//! formatter output (black byte-shaped upstream).
//! Native `test -f file` expressions pass through.

use super::super::{Verdict, asks_help, truncate};
use super::package::diag_summary;
use super::{clean_lines, join_trimmed};
use std::fmt::Write as _;

pub(super) fn handle(prog: &str, args: &[String], out: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("wrapper", Verdict::Passthrough);
    }
    match prog {
        "smart" => ("smart", smart(args, out)),
        "err" => ("err", err(out)),
        "test" => ("test", test_wrap(args, out)),
        "format" => ("format", format_wrap(args, out)),
        "gt" => ("gt", gt(out)),
        "ast-grep" => ("ast-grep", ast_grep(out)),
        "nix" => ("nix", nix(out)),
        _ => ("wrapper", Verdict::Unclaimed),
    }
}

fn done(body: String) -> Verdict {
    if body.trim().is_empty() {
        Verdict::Passthrough
    } else {
        Verdict::Transformed(body)
    }
}

// --- smart (upstream local_llm heuristic shape) ---

fn smart_lang_patterns(
    ext: &str,
) -> (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
) {
    match ext {
        "rs" => (
            "Rust",
            &["fn "] as &[&str],
            &["struct ", "enum ", "trait "] as &[&str],
        ),
        "py" => ("Python", &["def "] as &[&str], &["class "] as &[&str]),
        "js" | "mjs" | "cjs" => (
            "JavaScript",
            &["function "] as &[&str],
            &["class "] as &[&str],
        ),
        "ts" | "tsx" => (
            "TypeScript",
            &["function "] as &[&str],
            &["interface ", "class ", "type "] as &[&str],
        ),
        "go" => ("Go", &["func "] as &[&str], &["type "] as &[&str]),
        "c" | "h" => ("C", &[] as &[&str], &["struct "] as &[&str]),
        "cpp" | "cc" | "hpp" => ("C++", &[] as &[&str], &["class ", "struct "] as &[&str]),
        "java" => ("Java", &[] as &[&str], &["class "] as &[&str]),
        "rb" => ("Ruby", &["def "] as &[&str], &["class "] as &[&str]),
        "sh" | "bash" | "fish" => ("Shell", &[] as &[&str], &[] as &[&str]),
        _ => (
            "Code",
            &["fn ", "def ", "function "] as &[&str],
            &["struct ", "class "] as &[&str],
        ),
    }
}

fn smart_scan(
    lines: &[&str],
    fn_pats: &[&str],
    type_pats: &[&str],
) -> (Vec<String>, usize, usize, Vec<String>) {
    let mut functions: Vec<String> = Vec::new();
    let mut types = 0usize;
    let mut traits = 0usize;
    let mut imports: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim_start();
        for pat in fn_pats.iter().copied() {
            if let Some(pos) = t.find(pat) {
                let name: String = t[pos + pat.len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty()
                    && !name.starts_with("test_")
                    && name != "main"
                    && name != "new"
                    && functions.len() < 10
                {
                    functions.push(name);
                }
                break;
            }
        }
        for pat in type_pats.iter().copied() {
            if t.contains(pat) {
                if pat == "trait " {
                    traits += 1;
                } else {
                    types += 1;
                }
                break;
            }
        }
        let import = if let Some(rest) = t.strip_prefix("use ") {
            Some(rest.split("::").next().unwrap_or("").trim().to_string())
        } else if let Some(rest) = t.strip_prefix("from ") {
            rest.split_whitespace().next().map(str::to_string)
        } else if t.starts_with("import ") && t.contains(" from ") {
            t.rsplit(" from ")
                .next()
                .map(|x| x.trim_matches(['\'', '"', ';']).to_string())
        } else {
            None
        };
        if let Some(imp) = import
            && !imp.is_empty()
            && !matches!(
                imp.as_str(),
                "std" | "core" | "alloc" | "os" | "sys" | "re" | "json"
            )
            && !imports.contains(&imp)
            && imports.len() < 5
        {
            imports.push(imp);
        }
    }
    (functions, types, traits, imports)
}

fn smart(args: &[String], out: &str) -> Verdict {
    if out.trim().is_empty() {
        return Verdict::Passthrough;
    }
    let file = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .map_or("", String::as_str);
    let ext = file.rsplit('.').next().unwrap_or("");
    let (lang, fn_pats, type_pats) = smart_lang_patterns(ext);
    let lines: Vec<&str> = out.lines().collect();
    let (functions, types, traits, imports) = smart_scan(&lines, fn_pats, type_pats);
    let main_type = if types > 0 && !functions.is_empty() {
        format!("{lang} module")
    } else if types > 0 {
        format!("{lang} data structures")
    } else if !functions.is_empty() {
        format!("{lang} functions")
    } else {
        format!("{lang} code")
    };
    let mut components = Vec::new();
    if !functions.is_empty() {
        components.push(format!("{} fn", functions.len()));
    }
    if types > 0 {
        components.push(format!("{types} struct"));
    }
    if traits > 0 {
        components.push(format!("{traits} trait"));
    }
    let first_line = if components.is_empty() {
        format!("{main_type} ({} lines)", lines.len())
    } else {
        format!(
            "{main_type} ({}) - {} lines",
            components.join(", "),
            lines.len()
        )
    };
    let mut patterns = Vec::new();
    if out.contains("async") && out.contains("await") {
        patterns.push("async");
    }
    if ext == "rs" {
        if out.contains("#[derive") {
            patterns.push("derive");
        }
        if out.contains("Result<") || out.contains("anyhow::") {
            patterns.push("error handling");
        }
        if out.contains("#[test]") {
            patterns.push("tests");
        }
    }
    let mut details = Vec::new();
    if !imports.is_empty() {
        details.push(format!(
            "uses: {}",
            imports
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !patterns.is_empty() {
        details.push(format!(
            "patterns: {}",
            patterns
                .iter()
                .take(3)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if details.is_empty() && !functions.is_empty() {
        details.push(format!(
            "defines: {}",
            functions
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let second_line = if details.is_empty() {
        "General purpose code file".to_string()
    } else {
        details.join(" | ")
    };
    done(format!("{first_line}\n{second_line}"))
}

// --- err / test ---

/// Diagnostics only: error/warning/failure lines with
/// one continuation line each, summary kept, cap 50
/// blocks. No diagnostics -> passthrough (never claim
/// success without an exit code).
fn err(out: &str) -> Verdict {
    let lines = clean_lines(out);
    let mut kept: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() && kept.len() < 100 {
        let line = &lines[i];
        let l = line.to_ascii_lowercase();
        let is_diag = l.contains("error")
            || l.contains("warning")
            || l.contains("failed")
            || l.contains("exception")
            || l.contains("panic")
            || line.trim_start().starts_with("Traceback ");
        if is_diag && !line.trim().is_empty() {
            kept.push(truncate(line.trim(), 200));
            // One indented continuation (location/source).
            if let Some(next) = lines.get(i + 1)
                && (next.starts_with(' ') || next.starts_with('\t'))
                && !next.trim().is_empty()
            {
                kept.push(format!("  {}", truncate(next.trim(), 200)));
                i += 1;
            }
        }
        i += 1;
    }
    if kept.is_empty() {
        return Verdict::Passthrough;
    }
    done(kept.join("\n"))
}

fn test_wrap(args: &[String], out: &str) -> Verdict {
    // Native test expression (`test -f file`): passthrough.
    if args
        .first()
        .is_some_and(|a| matches!(a.as_str(), "-f" | "-d" | "-e" | "-z" | "-n" | "!" | "("))
    {
        return Verdict::Passthrough;
    }
    if out.trim().is_empty() {
        return Verdict::Passthrough;
    }
    // Failures-only: reuse diag/summary extraction; a
    // clean all-pass summary survives as one line.
    if let Verdict::Transformed(body) = diag_summary(out) {
        done(body)
    } else {
        let lines = clean_lines(out);
        let summary: Vec<String> = lines
            .iter()
            .filter(|l| {
                let t = l.to_ascii_lowercase();
                t.contains("passed") || t.contains("ok") || t.contains("success")
            })
            .take(3)
            .cloned()
            .collect();
        if summary.is_empty() {
            Verdict::Passthrough
        } else {
            done(summary.join("\n"))
        }
    }
}

// --- format ---

fn format_wrap(args: &[String], out: &str) -> Verdict {
    let formatter = args
        .first()
        .map(String::as_str)
        .filter(|a| matches!(*a, "prettier" | "black" | "ruff" | "biome"))
        .unwrap_or("");
    // Shape-detect when formatter unnamed.
    let kind = if !formatter.is_empty() {
        formatter
    } else if out.contains("would reformat") || out.contains("All done!") {
        "black"
    } else if out.contains("files reformatted") || out.contains("files left unchanged") {
        "ruff"
    } else if out.contains("Checking formatting") || out.contains("[warn]") {
        "prettier"
    } else {
        ""
    };
    match kind {
        "black" => done(black_filter(out)),
        "ruff" | "prettier" | "biome" => {
            let lines = clean_lines(out);
            let kept: Vec<String> = lines
                .iter()
                .filter(|l| {
                    let t = l.trim();
                    !t.is_empty()
                        && !t.starts_with("Checking formatting")
                        && !t.ends_with("(unchanged)")
                })
                .cloned()
                .collect();
            if kept.is_empty() {
                if out.trim().is_empty() {
                    Verdict::Passthrough
                } else {
                    done(format!("Format ({kind}): All files formatted"))
                }
            } else {
                done(join_trimmed(&kept))
            }
        }
        _ => Verdict::Unclaimed,
    }
}

/// Upstream `filter_black_output`, exact shape.
fn black_filter(output: &str) -> String {
    let mut files: Vec<String> = Vec::new();
    let mut unchanged = 0usize;
    let mut would_reformat = 0usize;
    let mut all_done = false;
    let mut oh_no = false;
    for line in output.lines() {
        let t = line.trim();
        let lower = t.to_ascii_lowercase();
        if lower.starts_with("would reformat:")
            && let Some(name) = t.split(':').nth(1)
        {
            files.push(name.trim().to_string());
        }
        if lower.contains("would be reformatted") || lower.contains("would be left unchanged") {
            for part in t.split(',') {
                let words: Vec<&str> = part.split_whitespace().collect();
                for (i, word) in words.iter().enumerate() {
                    if (*word == "file" || *word == "files") && i > 0 {
                        if part.to_ascii_lowercase().contains("would be reformatted") {
                            would_reformat = words[i - 1].parse().unwrap_or(0);
                        } else {
                            unchanged = words[i - 1].parse().unwrap_or(0);
                        }
                    }
                }
            }
        }
        if lower.contains("left unchanged") && !lower.contains("would be") {
            let words: Vec<&str> = t.split_whitespace().collect();
            for (i, word) in words.iter().enumerate() {
                if (*word == "file" || *word == "files") && i > 0 {
                    unchanged = words[i - 1].parse().unwrap_or(unchanged);
                }
            }
        }
        if lower.contains("all done!") {
            all_done = true;
        }
        if lower.contains("oh no!") {
            oh_no = true;
        }
    }
    let needs = !files.is_empty() || would_reformat > 0 || oh_no;
    if !needs && (all_done || unchanged > 0) {
        let mut result = "Format (black): All files formatted".to_string();
        if unchanged > 0 {
            let _ = write!(result, " ({unchanged} files checked)");
        }
        return result;
    }
    if needs {
        let count = if files.is_empty() {
            would_reformat
        } else {
            files.len()
        };
        let mut result = format!("Format (black): {count} files need formatting\n");
        for (i, file) in files.iter().take(10).enumerate() {
            let _ = writeln!(result, "{}. {}", i + 1, compact_path(file));
        }
        if files.len() > 10 {
            let _ = writeln!(result, "\n... +{} more files", files.len() - 10);
        }
        if unchanged > 0 {
            let _ = writeln!(result, "\n{unchanged} files already formatted");
        }
        result.push_str("\n[hint] Run `black .` to format these files\n");
        return result.trim().to_string();
    }
    output.trim().to_string()
}

fn compact_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    if let Some(pos) = path.rfind("/src/") {
        format!("src/{}", &path[pos + 5..])
    } else if let Some(pos) = path.rfind("/lib/") {
        format!("lib/{}", &path[pos + 5..])
    } else if let Some(pos) = path.rfind("/tests/") {
        format!("tests/{}", &path[pos + 7..])
    } else if let Some(pos) = path.rfind('/') {
        path[pos + 1..].to_string()
    } else {
        path
    }
}

/// Graphite (`gt`) printed log/status: keep stack graph
/// and branch lines, drop hint/help noise. Semantic:
/// upstream reads repo state via exec.
fn gt(out: &str) -> Verdict {
    let kept: Vec<String> = clean_lines(out)
        .into_iter()
        .filter(|l| {
            let t = l.trim();
            !t.is_empty()
                && !t.starts_with("Hint:")
                && !t.starts_with("Run `gt")
                && !t.starts_with("gt: ")
        })
        .collect();
    if kept.is_empty() {
        Verdict::Passthrough
    } else {
        done(kept.join("\n"))
    }
}

/// ast-grep printed matches: `file:line:col: text`
/// grouped by file, cap 25/file + 200 total (grep-family
/// caps). Semantic: upstream runs the matcher itself.
fn ast_grep(out: &str) -> Verdict {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    let mut total = 0usize;
    for line in clean_lines(out) {
        let mut parts = line.splitn(4, ':');
        let (Some(file), Some(ln), Some(_col), Some(text)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if ln.trim().parse::<usize>().is_err() || file.trim().is_empty() {
            continue;
        }
        total += 1;
        let entry = format!("  {}: {}", ln.trim(), truncate(text.trim(), 160));
        if let Some((_, rows)) = groups.iter_mut().find(|(f, _)| f == file.trim()) {
            if rows.len() < 25 {
                rows.push(entry);
            }
        } else {
            groups.push((file.trim().to_string(), vec![entry]));
        }
    }
    if total == 0 {
        return Verdict::Unclaimed;
    }
    let mut lines = vec![format!("{total} matches")];
    let mut shown = 0usize;
    for (file, rows) in &groups {
        if shown >= 200 {
            break;
        }
        lines.push(file.clone());
        for row in rows {
            if shown >= 200 {
                break;
            }
            lines.push(row.clone());
            shown += 1;
        }
    }
    if total > shown {
        lines.push(format!("… +{} more", total - shown));
    }
    done(lines.join("\n"))
}

/// Nix printed build/develop log: drop copying/fetching
/// progress, keep builder/error/summary lines. Semantic:
/// upstream execs nix and streams.
fn nix(out: &str) -> Verdict {
    if out.trim().is_empty() {
        return Verdict::Passthrough;
    }
    let kept: Vec<String> = clean_lines(out)
        .into_iter()
        .filter(|l| {
            let t = l.trim_start();
            !(t.is_empty()
                || t.starts_with("copying path")
                || t.starts_with("downloading")
                || t.starts_with("fetching")
                || t.starts_with("unpacking")
                || t.starts_with("patching")
                || t.contains("MiB/s"))
        })
        .collect();
    if kept.is_empty() {
        Verdict::Transformed("ok".to_string())
    } else {
        done(kept.join("\n"))
    }
}
