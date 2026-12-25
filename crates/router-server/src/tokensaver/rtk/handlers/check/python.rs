//! pytest/ruff/mypy/flake8/sqlfluff, adapted from
//! rtk-ai/rtk v1.4.0 `src/cmds/python/{pytest,ruff,mypy,
//! sqlfluff}_cmd.rs` (Apache-2.0). Pytest plain output is
//! native upstream input (summary/failure format byte-
//! shaped; failure list uncapped here vs upstream cap+tee).
//! Ruff upstream injects `--output-format=json`: shaped
//! JSON and plain `path:line:col: CODE msg` both map to
//! the grouped header; mypy/flake8/sqlfluff diagnostics
//! group by rule with every `file:line` preserved and the
//! tool's own summary line kept exact.

use super::super::{Verdict, asks_help, truncate};
use super::diag::{
    Diag, cap_body, clean_lines, count_before, group_diags, join_trimmed, parse_diag, transformed,
};
use std::collections::BTreeSet;
use std::fmt::Write as _;

pub(super) fn handle(prog: &str, args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("python", Verdict::Passthrough);
    }
    let lines = clean_lines(stdout);
    match prog {
        "pytest" => ("pytest", pytest(&lines)),
        "ruff" => ("ruff", ruff(args, &lines)),
        "mypy" => ("mypy", mypy(&lines)),
        "flake8" => ("flake8", lint_grouped(&lines, "flake8")),
        "sqlfluff" => ("sqlfluff", sqlfluff(args, &lines)),
        _ => ("python", Verdict::Unclaimed),
    }
}

fn pytest(lines: &[String]) -> Verdict {
    let mut summary = String::new();
    let mut failures: Vec<(String, Vec<String>)> = Vec::new();
    let mut short: Vec<String> = Vec::new();
    let mut xfail: Vec<String> = Vec::new();
    let mut in_failures = false;
    let mut in_short = false;
    let mut cur: Option<(String, Vec<String>)> = None;
    for line in lines {
        let t = line.trim();
        if t.starts_with("===") && (t.contains("FAILURES") || t.contains("ERRORS")) {
            in_failures = true;
            in_short = false;
            continue;
        }
        if t.starts_with("===") && t.contains("short test summary") {
            in_failures = false;
            in_short = true;
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            continue;
        }
        if is_pytest_summary(t) {
            summary = t.trim_matches('=').trim().to_string();
            in_failures = false;
            in_short = false;
            continue;
        }
        if in_short {
            if t.starts_with("FAILED") || t.starts_with("ERROR") {
                short.push(t.to_string());
            } else if t.starts_with("XFAIL") || t.starts_with("XPASS") {
                xfail.push(t.to_string());
            }
            continue;
        }
        // R9 fuzz: `FAILED ...` lines outside the
        // FAILURES / short-summary sections (e.g.
        // `-q` output captured without section banners)
        // must still surface; rendering a failed summary
        // with an empty Failures list hides diagnostics.
        if !in_failures && !in_short && (t.starts_with("FAILED") || t.starts_with("ERROR")) {
            short.push(t.to_string());
            continue;
        }
        if in_failures {
            if is_block_header(t) {
                if let Some(f) = cur.take() {
                    failures.push(f);
                }
                cur = Some((t.trim_matches('_').trim().to_string(), Vec::new()));
            } else if t.starts_with("===") {
                if let Some(f) = cur.take() {
                    failures.push(f);
                }
                in_failures = false;
            } else if let Some((_, body)) = &mut cur
                && !t.is_empty()
            {
                body.push(line.clone());
            }
        }
    }
    if let Some(f) = cur.take() {
        failures.push(f);
    }
    if summary.is_empty() && failures.is_empty() && short.is_empty() {
        if lines.iter().any(|l| l.contains("no tests ran")) {
            return transformed("Pytest: no tests ran".to_string());
        }
        return Verdict::Passthrough;
    }
    pytest_render(&summary, &failures, &short, &xfail)
}

fn pytest_render(
    summary: &str,
    failures: &[(String, Vec<String>)],
    short: &[String],
    xfail: &[String],
) -> Verdict {
    let passed = count_before(summary, "passed").unwrap_or(0);
    let failed = count_before(summary, "failed").unwrap_or(0);
    let skipped = count_before(summary, "skipped").unwrap_or(0);
    let xfailed = count_before(summary, "xfailed").unwrap_or(0);
    let xpassed = count_before(summary, "xpassed").unwrap_or(0);
    let errors = count_before(summary, "error")
        .or_else(|| count_before(summary, "errors"))
        .unwrap_or(0);
    let duration = summary
        .rsplit(" in ")
        .next()
        .filter(|d| summary.contains(" in ") && d.ends_with('s'))
        .map_or_default(|d| format!(" in {d}"));
    if failed == 0 && errors == 0 && failures.is_empty() && short.is_empty() {
        if passed == 0 && skipped == 0 && xfailed == 0 {
            return Verdict::Passthrough;
        }
        let mut head = format!("Pytest: {passed} passed");
        if skipped > 0 {
            let _ = write!(head, ", {skipped} skipped");
        }
        if xfailed > 0 {
            let _ = write!(head, ", {xfailed} xfailed");
        }
        if xpassed > 0 {
            let _ = write!(head, ", {xpassed} xpassed");
        }
        head.push_str(&duration);
        let mut out = vec![head];
        if !xfail.is_empty() {
            out.push("Expected-failure outcomes:".to_string());
            out.extend(xfail.iter().map(|l| format!("  {}", truncate(l, 120))));
        }
        return transformed(join_trimmed(&out));
    }
    let mut head = format!("Pytest: {passed} passed, {failed} failed");
    if skipped > 0 {
        let _ = write!(head, ", {skipped} skipped");
    }
    if xfailed > 0 {
        let _ = write!(head, ", {xfailed} xfailed");
    }
    if xpassed > 0 {
        let _ = write!(head, ", {xpassed} xpassed");
    }
    if errors > 0 {
        let noun = if errors == 1 { "error" } else { "errors" };
        let _ = write!(head, ", {errors} {noun}");
    }
    head.push_str(&duration);
    let mut out = vec![head];
    if !xfail.is_empty() {
        out.push(String::new());
        out.push("Expected-failure outcomes:".to_string());
        out.extend(xfail.iter().map(|l| format!("  {}", truncate(l, 120))));
    }
    out.push(String::new());
    out.push("Failures:".to_string());
    if failures.is_empty() {
        for (i, line) in short.iter().enumerate() {
            let (label, rest) = match line.strip_prefix("ERROR ") {
                Some(r) => ("ERROR", r),
                None => ("FAIL", line.trim_start_matches("FAILED ")),
            };
            let (name, msg) = match rest.split_once(" - ") {
                Some((n, m)) => (n, Some(m)),
                None => (rest, None),
            };
            out.push(format!("{}. [{label}] {name}", i + 1));
            if let Some(m) = msg {
                out.push(format!("     {}", truncate(m, 100)));
            }
        }
    } else {
        for (i, (name, body)) in failures.iter().enumerate() {
            match name.strip_prefix("ERROR ") {
                Some(what) => out.push(format!("{}. [ERROR] {what}", i + 1)),
                None => out.push(format!("{}. [FAIL] {name}", i + 1)),
            }
            let detail: Vec<String> = body
                .iter()
                .filter(|l| {
                    let t = l.trim();
                    t.starts_with("E ")
                        || t.starts_with('>')
                        || parse_diag(t).is_some()
                        || t.to_ascii_lowercase().contains("assert")
                })
                .cloned()
                .collect();
            let shown = if detail.is_empty() {
                body.clone()
            } else {
                detail
            };
            out.extend(cap_body(&shown, 8, "     "));
        }
    }
    transformed(join_trimmed(&out))
}

fn is_pytest_summary(t: &str) -> bool {
    let s = t.trim_matches('=').trim();
    (s.contains(" passed") || s.contains(" failed") || s.contains(" error"))
        && (s.contains(" in ") || s.ends_with("passed") || s.contains("no tests ran"))
        && s.chars().next().is_some_and(|c| c.is_ascii_digit())
}

fn is_block_header(t: &str) -> bool {
    t.starts_with("___") && t.ends_with("___") && t.trim_matches('_').trim().len() > 2
}

fn ruff(args: &[String], lines: &[String]) -> Verdict {
    if args.first().map(String::as_str) == Some("format") {
        let kept: Vec<String> = lines
            .iter()
            .map(|l| l.trim().to_string())
            .filter(|t| {
                t.starts_with("Would reformat")
                    || t.contains("files already formatted")
                    || t.contains("file already formatted")
                    || t.contains("files reformatted")
                    || t.contains("file reformatted")
                    || parse_diag(t).is_some()
            })
            .collect();
        if kept.is_empty() {
            return Verdict::Passthrough;
        }
        return transformed(join_trimmed(&kept));
    }
    // Shaped JSON array (user reporter flag).
    let joined = lines.join("\n");
    if joined.trim_start().starts_with('[')
        && let Ok(serde_json::Value::Array(items)) =
            serde_json::from_str::<serde_json::Value>(&joined)
        && let Some(rendered) = super::shaped::ruff_json(&items)
    {
        return transformed(rendered);
    }
    if lines.iter().any(|l| l.trim() == "All checks passed!") {
        return transformed("Ruff: No issues found".to_string());
    }
    lint_grouped(lines, "Ruff")
}

fn grouped_header(label: &str, diags: &[Diag]) -> String {
    let files: BTreeSet<String> = diags
        .iter()
        .map(|d| {
            d.location
                .rsplit(':')
                .nth(2)
                .unwrap_or(&d.location)
                .to_string()
        })
        .collect();
    group_diags(
        &format!("{label}: {} issues in {} files", diags.len(), files.len()),
        diags,
    )
}

fn lint_grouped(lines: &[String], label: &str) -> Verdict {
    let diags: Vec<Diag> = lines.iter().filter_map(|l| parse_diag(l)).collect();
    if diags.is_empty() {
        return Verdict::Passthrough;
    }
    transformed(grouped_header(label, &diags))
}

fn mypy(lines: &[String]) -> Verdict {
    if let Some(success) = lines.iter().find(|l| l.trim().starts_with("Success:")) {
        return transformed(success.trim().to_string());
    }
    let diags: Vec<Diag> = lines
        .iter()
        .filter(|l| {
            let t = l.trim();
            t.contains(": error:") || t.contains(": warning:")
        })
        .filter_map(|l| parse_diag(l))
        .collect();
    if diags.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out = grouped_header("mypy", &diags);
    if let Some(found) = lines.iter().find(|l| l.trim().starts_with("Found ")) {
        out.push('\n');
        out.push_str(found.trim());
    }
    transformed(out)
}

fn sqlfluff(args: &[String], lines: &[String]) -> Verdict {
    let joined = lines.join("\n");
    if joined.trim_start().starts_with('[')
        && joined.contains("\"violations\"")
        && let Ok(serde_json::Value::Array(files)) =
            serde_json::from_str::<serde_json::Value>(&joined)
        && let rendered = super::shaped::sqlfluff_json(&files)
    {
        return transformed(rendered);
    }
    match args.first().map(String::as_str) {
        Some("lint" | "fix" | "parse") | None => {}
        _ => return Verdict::Unclaimed,
    }
    let mut file = String::new();
    let mut diags: Vec<Diag> = Vec::new();
    for line in lines {
        let t = line.trim();
        if t.starts_with("== [") {
            file = t
                .trim_start_matches("== [")
                .split(']')
                .next()
                .unwrap_or("")
                .to_string();
            continue;
        }
        // L:   1 | P:   5 | LT01 | message
        let parts: Vec<&str> = t.split('|').map(str::trim).collect();
        if parts.len() >= 4 && parts[0].starts_with("L:") && parts[1].starts_with("P:") {
            let ln = parts[0].trim_start_matches("L:").trim();
            let col = parts[1].trim_start_matches("P:").trim();
            diags.push(Diag {
                location: format!("{file}:{ln}:{col}"),
                message: format!("{} {}", parts[2], parts[3..].join(" | ")),
            });
        }
    }
    if diags.is_empty() {
        if lines.iter().any(|l| l.contains("All Finished")) {
            return transformed("sqlfluff: No issues found".to_string());
        }
        return lint_grouped(lines, "sqlfluff");
    }
    transformed(grouped_header("sqlfluff", &diags))
}
