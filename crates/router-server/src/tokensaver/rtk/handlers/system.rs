//! diff/log/json/env/deps/summary families, adapted from
//! rtk-ai/rtk v1.4.0 `src/cmds/system/{log_cmd,json_cmd,
//! env_cmd,deps,summary}.rs` + `git/diff_cmd.rs` stdin shape
//! (Apache-2.0). Byte-exact where pure: log dedup summary,
//! JSON compact/schema (depth 5), env categorization, deps
//! manifest summaries, summary heuristics. Semantic maps:
//! standalone `diff` unified output -> `compact_diff` (file
//! comparison needs the files, excluded); `env` values of
//! secret-named vars are redacted (upstream prints them);
//! `summary` success is inferred from output (no exit code
//! in-router); `deps` reads the manifest text the tool
//! printed instead of scanning a directory.

use super::diff::compact_diff;
use super::{CAP_WARNINGS, Verdict, asks_help, contains_ignore_ascii_case, strip_ansi, truncate};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn handle(prog: &str, args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if asks_help(args) && prog != "summary" {
        return ("system", Verdict::Passthrough);
    }
    let out = strip_ansi(stdout);
    let verdict = match prog {
        "diff" => {
            if out.contains("diff --") || out.contains("\n@@ ") || out.starts_with("@@ ") {
                Verdict::Transformed(compact_diff(&out, 500))
            } else if out
                .lines()
                .any(|l| l.starts_with("--- ") || l.starts_with("+++ ") || l.starts_with("@@"))
            {
                Verdict::Transformed(compact_plain_diff(&out))
            } else {
                Verdict::Passthrough
            }
        }
        "log" => Verdict::Transformed(analyze_logs(&out)),
        "json" => json(args, &out),
        "env" => Verdict::Transformed(super::manifest::env(args, &out)),
        "deps" => super::manifest::deps(args, &out),
        "summary" => Verdict::Transformed(summarize(&out, &args.join(" "))),
        _ => Verdict::Unclaimed,
    };
    (
        match prog {
            "diff" => "diff",
            "log" => "log",
            "json" => "json",
            "env" => "env",
            "deps" => "deps",
            _ => "summary",
        },
        verdict,
    )
}

/// Plain unified diff without `diff --git` headers: keep
/// file headers + hunks, cap change lines per hunk at 100
/// like `compact_diff`.
fn compact_plain_diff(out: &str) -> String {
    let mut result: Vec<String> = Vec::new();
    let mut hunk_shown = 0usize;
    let mut skipped = 0usize;
    for line in out.lines() {
        if line.starts_with("@@") {
            if skipped > 0 {
                result.push(format!("  ... ({skipped} truncated)"));
                skipped = 0;
            }
            hunk_shown = 0;
            result.push(line.to_string());
        } else if line.starts_with("--- ") || line.starts_with("+++ ") {
            result.push(line.to_string());
        } else if line.starts_with('+') || line.starts_with('-') || line.starts_with(' ') {
            if hunk_shown < 100 {
                result.push(line.to_string());
                hunk_shown += 1;
            } else {
                skipped += 1;
            }
        }
    }
    if skipped > 0 {
        result.push(format!("  ... ({skipped} truncated)"));
    }
    result.join("\n")
}

// --- log --------------------------------------------------------------

fn analyze_logs(content: &str) -> String {
    const MAX_OTHER: usize = 3; // upstream reduced(CAP_WARNINGS, 7)
    let mut error_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut warn_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut info_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut unique_errors: Vec<String> = Vec::new();
    let mut unique_warnings: Vec<String> = Vec::new();
    let mut unclassified = 0usize;
    let mut examples: Vec<&str> = Vec::new();
    for line in content.lines() {
        // Alloc-free classification; the normalized
        // dedup key (five regex passes) is computed
        // only for classified lines, not every line.
        let is_error = [
            "error", "fatal", "panic", "critical", "alert", "emerg", "severe",
        ]
        .iter()
        .any(|k| contains_ignore_ascii_case(line, k));
        if is_error {
            let count = error_counts.entry(normalize_log_line(line)).or_insert(0);
            if *count == 0 {
                unique_errors.push(line.to_string());
            }
            *count += 1;
        } else if contains_ignore_ascii_case(line, "warn")
            || contains_ignore_ascii_case(line, "notice")
        {
            let count = warn_counts.entry(normalize_log_line(line)).or_insert(0);
            if *count == 0 {
                unique_warnings.push(line.to_string());
            }
            *count += 1;
        } else if contains_ignore_ascii_case(line, "info") {
            *info_counts.entry(normalize_log_line(line)).or_insert(0) += 1;
        } else if !line.trim().is_empty() {
            unclassified += 1;
            if examples.len() < MAX_OTHER && !examples.contains(&line) {
                examples.push(line);
            }
        }
    }

    let total_errors: usize = error_counts.values().sum();
    let total_warnings: usize = warn_counts.values().sum();
    let total_info: usize = info_counts.values().sum();
    let mut result = vec![
        "Log Summary".to_string(),
        format!(
            "   [error] {total_errors} errors ({} unique)",
            error_counts.len()
        ),
        format!(
            "   [warn] {total_warnings} warnings ({} unique)",
            warn_counts.len()
        ),
        format!("   [info] {total_info} info messages"),
    ];
    if unclassified > 0 {
        let unit = if unclassified == 1 { "line" } else { "lines" };
        result.push(format!("   [other] {unclassified} unclassified {unit}"));
        for line in examples {
            result.push(format!("      {}", truncate(line, 100)));
        }
    }
    result.push(String::new());
    push_log_section(
        &mut result,
        "[ERRORS]",
        &error_counts,
        &unique_errors,
        CAP_WARNINGS,
        "unique errors",
    );
    push_log_section(
        &mut result,
        "[WARNINGS]",
        &warn_counts,
        &unique_warnings,
        5,
        "unique warnings",
    );
    while result.last().is_some_and(std::string::String::is_empty) {
        result.pop();
    }
    result.join("\n")
}

fn push_log_section(
    result: &mut Vec<String>,
    title: &str,
    counts: &BTreeMap<String, usize>,
    uniques: &[String],
    cap: usize,
    noun: &str,
) {
    if uniques.is_empty() {
        return;
    }
    result.push(title.to_string());
    let mut list: Vec<_> = counts.iter().collect();
    list.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    for (normalized, count) in list.iter().take(cap) {
        let original = uniques
            .iter()
            .find(|e| normalize_log_line(e) == **normalized)
            .map_or(normalized.as_str(), String::as_str);
        let shown = truncate(original, 100);
        if **count > 1 {
            result.push(format!("   [×{count}] {shown}"));
        } else {
            result.push(format!("   {shown}"));
        }
    }
    if list.len() > cap {
        result.push(format!("   ... +{} more {noun}", list.len() - cap));
    }
    result.push(String::new());
}

fn normalize_log_line(line: &str) -> String {
    use std::sync::LazyLock;
    static TS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\d{4}[-/]\d{2}[-/]\d{2}[T ]\d{2}:\d{2}:\d{2}[.,]?\d*\s*")
            .expect("valid regex")
    });
    static UUID: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}",
        )
        .expect("valid regex")
    });
    static HEX: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"0x[0-9a-fA-F]+").expect("valid regex"));
    static NUM: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\b\d{4,}\b").expect("valid regex"));
    static PATH: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"/[\w./\-]+").expect("valid regex"));
    // Each stage is skipped when its trigger bytes are
    // absent (a regex scan per stage per line was the
    // log handler's whole cost); `replace_all` borrows
    // on no match, so stages chain without copying.
    let mut s: std::borrow::Cow<'_, str> = std::borrow::Cow::Borrowed(line);
    if s.as_bytes().first().is_some_and(u8::is_ascii_digit) {
        s = TS.replace_all(&s, "").into_owned().into();
    }
    if s.contains('-') {
        s = UUID.replace_all(&s, "<UUID>").into_owned().into();
    }
    if s.contains("0x") {
        s = HEX.replace_all(&s, "<HEX>").into_owned().into();
    }
    if s.bytes().any(|b| b.is_ascii_digit()) {
        s = NUM.replace_all(&s, "<NUM>").into_owned().into();
    }
    if s.contains('/') {
        s = PATH.replace_all(&s, "<PATH>").into_owned().into();
    }
    s.trim().to_string()
}

// --- json -------------------------------------------------------------

fn json(args: &[String], out: &str) -> Verdict {
    let keys_only = args.iter().any(|a| a == "--keys-only" || a == "--schema");
    let depth = args
        .iter()
        .position(|a| a == "-d" || a == "--depth" || a == "--max-depth")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.parse().ok())
        .unwrap_or(5);
    let content = out.trim_start_matches('\u{feff}');
    let Ok(value) = serde_json::from_str::<Value>(content.trim()) else {
        return Verdict::Passthrough;
    };
    Verdict::Transformed(if keys_only {
        extract_schema(&value, 0, depth)
    } else {
        compact_json(&value, 0, depth)
    })
}

/// Upstream `compact_json`.
fn compact_json(value: &Value, depth: usize, max_depth: usize) -> String {
    let indent = "  ".repeat(depth);
    if depth > max_depth {
        return format!("{indent}...");
    }
    match value {
        Value::Null => format!("{indent}null"),
        Value::Bool(b) => format!("{indent}{b}"),
        Value::Number(n) => format!("{indent}{n}"),
        Value::String(s) => {
            if s.len() > 80 {
                let end = s.floor_char_boundary(77);
                format!("{indent}\"{s}...\"", s = &s[..end])
            } else {
                format!("{indent}\"{s}\"")
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                format!("{indent}[]")
            } else if arr.len() > 5 {
                let first = compact_json(&arr[0], depth + 1, max_depth);
                format!("{indent}[{}, ... +{} more]", first.trim(), arr.len() - 1)
            } else {
                let items: Vec<String> = arr
                    .iter()
                    .map(|v| compact_json(v, depth + 1, max_depth))
                    .collect();
                let all_simple = arr.iter().all(|v| {
                    matches!(
                        v,
                        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)
                    )
                });
                if all_simple {
                    let inline: Vec<&str> = items.iter().map(|s| s.trim()).collect();
                    format!("{indent}[{}]", inline.join(", "))
                } else {
                    let mut lines = vec![format!("{indent}[")];
                    for item in &items {
                        lines.push(format!("{item},"));
                    }
                    lines.push(format!("{indent}]"));
                    lines.join("\n")
                }
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                format!("{indent}{{}}")
            } else {
                let mut lines = vec![format!("{indent}{{")];
                let mut keys: Vec<_> = map.keys().collect();
                keys.sort();
                for (i, key) in keys.iter().enumerate() {
                    let val = &map[*key];
                    let simple = matches!(
                        val,
                        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)
                    );
                    if simple {
                        let rendered = compact_json(val, 0, max_depth);
                        lines.push(format!("{indent}  {key}: {}", rendered.trim()));
                    } else {
                        lines.push(format!("{indent}  {key}:"));
                        lines.push(compact_json(val, depth + 1, max_depth));
                    }
                    if i >= 20 {
                        lines.push(format!("{indent}  ... +{} more keys", keys.len() - i - 1));
                        break;
                    }
                }
                lines.push(format!("{indent}}}"));
                lines.join("\n")
            }
        }
    }
}

/// Upstream `extract_schema` (16 keys per object).
fn extract_schema(value: &Value, depth: usize, max_depth: usize) -> String {
    if depth > max_depth {
        return "...".to_string();
    }
    match value {
        Value::Null => "null".to_string(),
        Value::Bool(_) => "bool".to_string(),
        Value::Number(n) => if n.is_i64() { "int" } else { "float" }.to_string(),
        Value::String(s) => {
            if s.len() > 50 {
                format!("string[{}]", s.len())
            } else if s.starts_with("http") {
                "url".to_string()
            } else if s.contains('-') && s.len() == 10 {
                "date?".to_string()
            } else {
                "string".to_string()
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                "[]".to_string()
            } else {
                let first = extract_schema(&arr[0], depth + 1, max_depth);
                if arr.len() == 1 {
                    format!("[{first}]")
                } else {
                    format!("[{first}] ({})", arr.len())
                }
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                "{}".to_string()
            } else {
                let mut keys: Vec<_> = map.keys().collect();
                keys.sort();
                let mut parts = Vec::new();
                for (i, key) in keys.iter().enumerate() {
                    if i >= 16 {
                        parts.push(format!("...+{}", keys.len() - i));
                        break;
                    }
                    parts.push(format!(
                        "{}:{}",
                        schema_key(key),
                        extract_schema(&map[*key], depth + 1, max_depth)
                    ));
                }
                format!("{{{}}}", parts.join(","))
            }
        }
    }
}

fn schema_key(key: &str) -> String {
    let bare = !key.is_empty()
        && !key.starts_with("...")
        && !key.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, ',' | ':' | '{' | '}' | '[' | ']' | '"' | '\\')
        });
    if bare {
        key.to_string()
    } else {
        Value::from(key).to_string()
    }
}

// --- summary ----------------------------------------------------------

fn summarize(output: &str, command: &str) -> String {
    let lines: Vec<&str> = output.lines().collect();
    let success = !contains_ignore_ascii_case(output, "error:")
        && !output.contains("[FAIL]")
        && !contains_ignore_ascii_case(output, "panic");
    let mut result = vec![
        format!(
            "{} Command: {}",
            if success { "[ok]" } else { "[FAIL]" },
            truncate(command, 60)
        ),
        format!("   {} lines of output", lines.len()),
        String::new(),
    ];
    if contains_ignore_ascii_case(command, "test")
        || (contains_ignore_ascii_case(output, "passed")
            && contains_ignore_ascii_case(output, "failed"))
    {
        summarize_tests(output, &mut result);
    } else if contains_ignore_ascii_case(command, "build")
        || contains_ignore_ascii_case(command, "compile")
        || contains_ignore_ascii_case(output, "compiling")
    {
        summarize_build(output, &mut result);
    } else if contains_ignore_ascii_case(output, "error:")
        || contains_ignore_ascii_case(output, "warn:")
        || contains_ignore_ascii_case(output, "[info]")
    {
        result.push("Log Summary:".to_string());
        let (mut errors, mut warnings, mut info) = (0, 0, 0);
        for line in output.lines() {
            if contains_ignore_ascii_case(line, "error")
                || contains_ignore_ascii_case(line, "fatal")
            {
                errors += 1;
            } else if contains_ignore_ascii_case(line, "warn") {
                warnings += 1;
            } else if contains_ignore_ascii_case(line, "info") {
                info += 1;
            }
        }
        result.push(format!("   [error] {errors} errors"));
        result.push(format!("   [warn] {warnings} warnings"));
        result.push(format!("   [info] {info} info"));
    } else if output.trim_start().starts_with('{') || output.trim_start().starts_with('[') {
        result.push("JSON Output:".to_string());
        match serde_json::from_str::<Value>(output.trim()) {
            Ok(Value::Array(arr)) => {
                result.push(format!("   Array with {} items", arr.len()));
            }
            Ok(Value::Object(obj)) => {
                result.push(format!("   Object with {} keys:", obj.len()));
                for key in obj.keys().take(CAP_WARNINGS) {
                    result.push(format!("   • {key}"));
                }
                if obj.len() > CAP_WARNINGS {
                    result.push(format!("   ... +{} more keys", obj.len() - CAP_WARNINGS));
                }
            }
            Ok(value) => result.push(format!("   {}", truncate(&value.to_string(), 100))),
            Err(_) => result.push("   (Invalid JSON)".to_string()),
        }
    } else if output
        .lines()
        .all(|l| l.len() < 200 && !l.contains('\t') && l.split_whitespace().count() < 10)
    {
        let items: Vec<&str> = output.lines().filter(|l| !l.trim().is_empty()).collect();
        result.push(format!("List ({} items):", items.len()));
        for line in items.iter().take(CAP_WARNINGS) {
            result.push(format!("   • {}", truncate(line, 70)));
        }
        if items.len() > CAP_WARNINGS {
            result.push(format!("   ... +{} more", items.len() - CAP_WARNINGS));
        }
    } else {
        result.push("Output:".to_string());
        for line in lines.iter().take(5) {
            if !line.trim().is_empty() {
                result.push(format!("   {}", truncate(line, 75)));
            }
        }
        if lines.len() > 10 {
            result.push("   ...".to_string());
            for line in lines.iter().skip(lines.len() - 3) {
                if !line.trim().is_empty() {
                    result.push(format!("   {}", truncate(line, 75)));
                }
            }
        }
    }
    result.join("\n")
}

/// Number before a case-insensitive needle,
/// without lowercasing the line first.
fn extract_number_ci(text: &str, after: &str) -> Option<usize> {
    let (h, n) = (text.as_bytes(), after.as_bytes());
    let idx = h
        .iter()
        .enumerate()
        .filter(|(_, byte)| byte.eq_ignore_ascii_case(&n[0]))
        .find(|(i, _)| {
            h.get(*i..*i + n.len())
                .is_some_and(|window| window.eq_ignore_ascii_case(n))
        })
        .map(|(i, _)| i)?;
    text[..idx].split_whitespace().next_back()?.parse().ok()
}

fn summarize_tests(output: &str, result: &mut Vec<String>) {
    result.push("Test Results:".to_string());
    let (mut passed, mut failed, mut skipped) = (0usize, 0usize, 0usize);
    let mut failures = Vec::new();
    for line in output.lines() {
        if contains_ignore_ascii_case(line, "passed")
            || line.contains('✓')
            || contains_ignore_ascii_case(line, "ok")
        {
            match extract_number_ci(line, "passed") {
                Some(n) => passed = n,
                None => passed += 1,
            }
        }
        if contains_ignore_ascii_case(line, "failed")
            || line.contains("[x]")
            || contains_ignore_ascii_case(line, "fail")
        {
            if let Some(n) = extract_number_ci(line, "failed") {
                failed = n;
            }
            if !line.contains("0 failed") {
                failures.push(line.to_string());
            }
        }
        if (contains_ignore_ascii_case(line, "skipped")
            || contains_ignore_ascii_case(line, "ignored"))
            && let Some(n) =
                extract_number_ci(line, "skipped").or_else(|| extract_number_ci(line, "ignored"))
        {
            skipped = n;
        }
    }
    result.push(format!("   [ok] {passed} passed"));
    if failed > 0 {
        result.push(format!("   [FAIL] {failed} failed"));
    }
    if skipped > 0 {
        result.push(format!("   skip {skipped} skipped"));
    }
    if !failures.is_empty() {
        result.push(String::new());
        result.push("   Failures:".to_string());
        for failure in failures.iter().take(5) {
            result.push(format!("   • {}", truncate(failure, 70)));
        }
    }
}

fn summarize_build(output: &str, result: &mut Vec<String>) {
    result.push("Build Summary:".to_string());
    let (mut errors, mut warnings, mut compiled) = (0usize, 0usize, 0usize);
    let mut error_msgs = Vec::new();
    for line in output.lines() {
        if contains_ignore_ascii_case(line, "error") && !contains_ignore_ascii_case(line, "0 error")
        {
            errors += 1;
            if error_msgs.len() < 5 {
                error_msgs.push(line.to_string());
            }
        }
        if contains_ignore_ascii_case(line, "warning")
            && !contains_ignore_ascii_case(line, "0 warning")
        {
            warnings += 1;
        }
        if contains_ignore_ascii_case(line, "compiling")
            || contains_ignore_ascii_case(line, "compiled")
        {
            compiled += 1;
        }
    }
    if compiled > 0 {
        result.push(format!("   {compiled} crates/files compiled"));
    }
    if errors > 0 {
        result.push(format!("   [error] {errors} errors"));
        for msg in &error_msgs {
            result.push(format!("   • {}", truncate(msg, 75)));
        }
    }
    if warnings > 0 {
        result.push(format!("   [warn] {warnings} warnings"));
    }
    if errors == 0 && warnings == 0 {
        result.push("   [ok] Build succeeded".to_string());
    }
}

#[cfg(test)]
mod tests;
