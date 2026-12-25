//! Shaped-JSON renderers matching upstream formats where
//! the user already passed the reporter flag upstream
//! would inject (ruff/sqlfluff/eslint/phpstan/rspec/
//! rubocop/vitest/jest/playwright). Adapted from
//! rtk-ai/rtk v1.4.0 Apache `src/cmds/`. Failure lists
//! are uncapped here (upstream caps + tee hint; no tee
//! store in-router, never hide failures).

use super::super::{strip_ansi, truncate};
use super::diag::join_trimmed;
use std::collections::BTreeMap;
use std::fmt::Write as _;

struct RuffDiag {
    code: String,
    message: String,
    file: String,
    row: u64,
    col: u64,
    fixable: bool,
}

fn top_counts<'a>(items: impl Iterator<Item = &'a str>) -> Vec<(&'a str, usize)> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for item in items {
        *counts.entry(item).or_default() += 1;
    }
    let mut ordered: Vec<(&str, usize)> = counts.into_iter().collect();
    ordered.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    ordered
}

fn compact_path(path: &str) -> String {
    let p = path.replace('\\', "/");
    for marker in ["/src/", "/lib/", "/tests/", "/models/"] {
        if let Some(at) = p.rfind(marker) {
            return p[at + 1..].to_string();
        }
    }
    p.rsplit('/').next().unwrap_or(&p).to_string()
}

/// Ruff check JSON: header, Top rules, Top files,
/// Violations (upstream `filter_ruff_check_json`).
pub(super) fn ruff_json(items: &[serde_json::Value]) -> Option<String> {
    if items.is_empty() {
        return Some("Ruff: No issues found".to_string());
    }
    let diags: Vec<RuffDiag> = items
        .iter()
        .filter_map(|d| {
            Some(RuffDiag {
                code: d.get("code")?.as_str()?.to_string(),
                message: d.get("message")?.as_str()?.trim().to_string(),
                file: d.get("filename")?.as_str()?.to_string(),
                row: d.get("location")?.get("row")?.as_u64()?,
                col: d
                    .get("location")
                    .and_then(|l| l.get("column"))
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0),
                fixable: d.get("fix").is_some_and(|f| !f.is_null()),
            })
        })
        .collect();
    if diags.is_empty() {
        return None;
    }
    let files: Vec<&str> = {
        let mut v: Vec<&str> = diags.iter().map(|d| d.file.as_str()).collect();
        v.sort_unstable();
        v.dedup();
        v
    };
    let fixable = diags.iter().filter(|d| d.fixable).count();
    let mut out = vec![format!(
        "Ruff: {} issues in {} files{}",
        diags.len(),
        files.len(),
        if fixable > 0 {
            format!(" ({fixable} fixable)")
        } else {
            String::new()
        }
    )];
    out.push("Top rules:".to_string());
    let mut described: Vec<String> = Vec::new();
    for (code, count) in top_counts(diags.iter().map(|d| d.code.as_str())) {
        let messages: Vec<&str> = diags
            .iter()
            .filter(|d| d.code == code)
            .map(|d| d.message.as_str())
            .collect();
        if messages.iter().all(|m| *m == messages[0]) && !messages[0].is_empty() {
            out.push(format!(
                "  {code} ({count}x): {}",
                truncate(messages[0], 100)
            ));
            described.push(code.to_string());
        } else {
            out.push(format!("  {code} ({count}x)"));
        }
    }
    out.push(String::new());
    out.push("Top files:".to_string());
    for (file, count) in top_counts(diags.iter().map(|d| d.file.as_str())) {
        out.push(format!("  {} ({count} issues)", compact_path(file)));
        for (code, n) in top_counts(
            diags
                .iter()
                .filter(|d| d.file == file)
                .map(|d| d.code.as_str()),
        )
        .into_iter()
        .take(3)
        {
            out.push(format!("    {code} ({n})"));
        }
    }
    ruff_violations(&diags, &described, &mut out);
    if fixable > 0 {
        out.push(format!(
            "\n[hint] Run `ruff check --fix` to auto-fix {fixable} issues"
        ));
    }
    Some(join_trimmed(&out))
}

fn ruff_violations(diags: &[RuffDiag], described: &[String], out: &mut Vec<String>) {
    out.push(String::new());
    out.push("Violations:".to_string());
    for d in diags {
        if described.contains(&d.code) {
            out.push(format!(
                "  {}:{}:{} {}",
                compact_path(&d.file),
                d.row,
                d.col,
                d.code
            ));
        } else {
            out.push(format!(
                "  {}:{}:{} {} {}",
                compact_path(&d.file),
                d.row,
                d.col,
                d.code,
                truncate(&d.message, 100)
            ));
        }
    }
}

/// `SQLFluff` lint JSON (upstream `filter_sqlfluff_lint_json`,
/// simplified top sections, all violations listed).
pub(super) fn sqlfluff_json(files: &[serde_json::Value]) -> String {
    #[derive(Clone)]
    struct D {
        code: String,
        desc: String,
        file: String,
        line: u64,
        pos: u64,
        fixable: bool,
    }
    let mut diags: Vec<D> = Vec::new();
    for f in files {
        let path = f.get("filepath").and_then(|p| p.as_str()).unwrap_or("");
        if let Some(violations) = f.get("violations").and_then(|v| v.as_array()) {
            for v in violations {
                diags.push(D {
                    code: v
                        .get("code")
                        .and_then(|c| c.as_str())
                        .unwrap_or("")
                        .to_string(),
                    desc: v
                        .get("description")
                        .and_then(|d| d.as_str())
                        .unwrap_or("")
                        .to_string(),
                    file: path.to_string(),
                    line: v
                        .get("start_line_no")
                        .or_else(|| v.get("line_no"))
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0),
                    pos: v
                        .get("start_line_pos")
                        .or_else(|| v.get("line_pos"))
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0),
                    fixable: v
                        .get("fixes")
                        .and_then(|x| x.as_array())
                        .is_some_and(|a| !a.is_empty()),
                });
            }
        }
    }
    if diags.is_empty() {
        return "✓ SQLFluff: No violations found".to_string();
    }
    let file_count = {
        let mut v: Vec<&str> = diags.iter().map(|d| d.file.as_str()).collect();
        v.sort_unstable();
        v.dedup();
        v.len()
    };
    let fixable = diags.iter().filter(|d| d.fixable).count();
    let mut out = vec![
        format!(
            "SQLFluff: {} violations in {file_count} files{}",
            diags.len(),
            if fixable > 0 {
                format!(" ({fixable} fixable)")
            } else {
                String::new()
            }
        ),
        "═".repeat(39),
        "Top rules:".to_string(),
    ];
    for (code, count) in top_counts(diags.iter().map(|d| d.code.as_str())) {
        let first = diags.iter().find(|d| d.code == code);
        let at = first.map_or(String::new(), |d| {
            format!("first at {}:{}", compact_path(&d.file), d.line)
        });
        out.push(format!("  {code} ({count}x, {at})"));
    }
    out.push(String::new());
    out.push("Violations:".to_string());
    for d in &diags {
        out.push(format!(
            "  {}:{}:{} {} {}",
            compact_path(&d.file),
            d.line,
            d.pos,
            d.code,
            truncate(&d.desc, 100)
        ));
    }
    if fixable > 0 {
        out.push(format!(
            "💡 Run `sqlfluff fix` to auto-fix {fixable} violations"
        ));
    }
    join_trimmed(&out)
}

/// `ESLint` JSON: upstream header + Top rules/files, plus
/// violation locations (upstream drops them; in-router
/// never hides a diagnostic location).
pub(super) fn eslint_json(files: &[serde_json::Value]) -> String {
    let (mut errors, mut warnings) = (0u64, 0u64);
    let mut rules: Vec<String> = Vec::new();
    let mut file_counts: Vec<(String, usize)> = Vec::new();
    let mut violations: Vec<String> = Vec::new();
    for f in files {
        errors += f
            .get("errorCount")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        warnings += f
            .get("warningCount")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let path = f.get("filePath").and_then(|p| p.as_str()).unwrap_or("");
        if let Some(msgs) = f.get("messages").and_then(|m| m.as_array()) {
            if !msgs.is_empty() {
                file_counts.push((path.to_string(), msgs.len()));
            }
            for m in msgs {
                let rule = m.get("ruleId").and_then(|r| r.as_str()).unwrap_or("");
                if !rule.is_empty() {
                    rules.push(rule.to_string());
                }
                violations.push(format!(
                    "  {}:{}:{} {} {}",
                    compact_path(path),
                    m.get("line")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0),
                    m.get("column")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0),
                    rule,
                    truncate(m.get("message").and_then(|t| t.as_str()).unwrap_or(""), 100)
                ));
            }
        }
    }
    if errors == 0 && warnings == 0 {
        return "ESLint: No issues found".to_string();
    }
    let mut out = vec![
        format!(
            "ESLint: {errors} errors, {warnings} warnings in {} files",
            file_counts.len()
        ),
        "Top rules:".to_string(),
    ];
    for (rule, count) in top_counts(rules.iter().map(String::as_str)) {
        out.push(format!("  {rule} ({count}x)"));
    }
    out.push(String::new());
    out.push("Top files:".to_string());
    file_counts.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    for (path, count) in &file_counts {
        out.push(format!("  {} ({count} issues)", compact_path(path)));
    }
    out.push(String::new());
    out.push("Violations:".to_string());
    out.extend(violations);
    join_trimmed(&out)
}

/// `PHPStan` JSON (upstream `filter_phpstan_json`).
pub(super) fn phpstan_json(v: &serde_json::Value) -> Option<String> {
    let totals = v.get("totals")?;
    let file_errors = totals
        .get("file_errors")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let global = totals
        .get("errors")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if file_errors == 0 && global == 0 {
        return Some("phpstan: ok".to_string());
    }
    let files = v.get("files").and_then(|f| f.as_object());
    let mut out = vec![format!(
        "phpstan: {file_errors} errors in {} files",
        files.map_or(0, serde_json::Map::len)
    )];
    if let Some(errors) = v.get("errors").and_then(|e| e.as_array())
        && !errors.is_empty()
    {
        out.push(String::new());
        out.push("Global errors:".to_string());
        for e in errors.iter().filter_map(|e| e.as_str()) {
            out.push(format!("  {e}"));
        }
    }
    if let Some(files) = files {
        let mut entries: Vec<(&String, &serde_json::Value)> = files.iter().collect();
        entries.sort_by(|a, b| {
            let count = |v: &serde_json::Value| {
                v.get("messages")
                    .and_then(|m| m.as_array())
                    .map_or(0, Vec::len)
            };
            count(b.1).cmp(&count(a.1)).then(a.0.cmp(b.0))
        });
        for (path, file) in entries {
            let messages = file
                .get("messages")
                .and_then(|m| m.as_array())
                .cloned()
                .unwrap_or_default();
            out.push(String::new());
            out.push(format!(
                "{} ({} errors)",
                compact_path(path),
                messages.len()
            ));
            for m in &messages {
                let line = m
                    .get("line")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                let text = m.get("message").and_then(|t| t.as_str()).unwrap_or("");
                out.push(format!("  :{line} {}", text.lines().next().unwrap_or("")));
            }
        }
    }
    Some(join_trimmed(&out))
}

/// `RSpec` JSON (upstream `build_rspec_summary`).
pub(super) fn rspec_json(v: &serde_json::Value) -> Option<String> {
    let summary = v.get("summary")?;
    let examples = summary
        .get("example_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let failures = summary
        .get("failure_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let pending = summary
        .get("pending_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let outside = summary
        .get("errors_outside_of_examples_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let duration = summary
        .get("duration")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    if examples == 0 {
        return Some(if outside > 0 {
            format!("RSpec: {outside} errors outside of examples ({duration:.2}s)")
        } else {
            "RSpec: No examples found".to_string()
        });
    }
    let passed = examples.saturating_sub(failures + pending);
    if failures == 0 {
        return Some(format!(
            "✓ RSpec: {passed} passed{} ({duration:.2}s)",
            if pending > 0 {
                format!(", {pending} pending")
            } else {
                String::new()
            }
        ));
    }
    let mut out = vec![
        format!(
            "RSpec: {passed} passed, {failures} failed{} ({duration:.2}s)",
            if pending > 0 {
                format!(", {pending} pending")
            } else {
                String::new()
            }
        ),
        String::new(),
        "Failures:".to_string(),
    ];
    if let Some(list) = v.get("examples").and_then(|e| e.as_array()) {
        let mut i = 0;
        for ex in list {
            if ex.get("status").and_then(|s| s.as_str()) != Some("failed") {
                continue;
            }
            i += 1;
            let name = ex
                .get("full_description")
                .and_then(|n| n.as_str())
                .unwrap_or("");
            out.push(format!("{i}. ✗ {name}"));
            let file = ex.get("file_path").and_then(|f| f.as_str()).unwrap_or("");
            let line = ex
                .get("line_number")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            out.push(format!("   {file}:{line}"));
            if let Some(exception) = ex.get("exception") {
                let class = exception
                    .get("class")
                    .and_then(|c| c.as_str())
                    .unwrap_or("")
                    .rsplit("::")
                    .next()
                    .unwrap_or("")
                    .to_string();
                let message = exception
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
                out.push(format!("   {class}: {}", truncate(&message, 120)));
                if let Some(backtrace) = exception.get("backtrace").and_then(|b| b.as_array())
                    && let Some(frame) = backtrace
                        .iter()
                        .filter_map(|f| f.as_str())
                        .find(|f| !f.contains("/gems/") && !f.contains("lib/rspec"))
                {
                    out.push(format!("   {}", truncate(frame, 120)));
                }
            }
            out.push(String::new());
        }
    }
    Some(join_trimmed(&out))
}

/// `RuboCop` JSON (upstream grouped-by-file format).
pub(super) fn rubocop_json(v: &serde_json::Value) -> Option<String> {
    let summary = v.get("summary")?;
    let offenses = summary
        .get("offense_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let inspected = summary
        .get("target_file_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if offenses == 0 {
        return Some(format!("ok ✓ rubocop ({inspected} files)"));
    }
    let mut out = vec![format!("rubocop: {offenses} offenses ({inspected} files)")];
    let mut correctable = 0usize;
    if let Some(files) = v.get("files").and_then(|f| f.as_array()) {
        for file in files {
            let Some(list) = file.get("offenses").and_then(|o| o.as_array()) else {
                continue;
            };
            if list.is_empty() {
                continue;
            }
            let path = file.get("path").and_then(|p| p.as_str()).unwrap_or("");
            out.push(String::new());
            out.push(compact_path(path));
            for offense in list {
                if offense
                    .get("correctable")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
                {
                    correctable += 1;
                }
                let line = offense
                    .get("location")
                    .and_then(|l| l.get("line"))
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(0);
                let cop = offense
                    .get("cop_name")
                    .and_then(|c| c.as_str())
                    .unwrap_or("");
                let message = offense
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string();
                out.push(format!("  :{line} {cop} — {message}"));
            }
        }
    }
    if correctable > 0 {
        out.push(format!("({correctable} correctable, run `rubocop -A`)"));
    }
    Some(join_trimmed(&out))
}

/// Vitest/Jest/Playwright compact rendering (upstream
/// `format_test_output`): `PASS (p) FAIL (f)[ skipped]`,
/// numbered failures, dependency frames stripped.
pub(super) fn test_result_render(
    passed: u64,
    failed: u64,
    skipped: u64,
    failures: &[(String, String)],
) -> String {
    let mut head = format!("PASS ({passed}) FAIL ({failed})");
    if skipped > 0 {
        let _ = write!(head, " skipped ({skipped})");
    }
    let mut out = vec![head];
    if !failures.is_empty() {
        out.push(String::new());
        for (i, (name, message)) in failures.iter().enumerate() {
            out.push(format!("{}. {name}", i + 1));
            let mut dep_frame: Option<String> = None;
            let mut kept: Vec<String> = Vec::new();
            for line in strip_ansi(message).lines() {
                let t = line.trim();
                let is_dep = t.starts_with("at ")
                    && (t.contains("node_modules")
                        || t.contains("node:internal")
                        || t.contains("(<anonymous>)"));
                if is_dep {
                    if dep_frame.is_none() {
                        dep_frame = Some(t.to_string());
                    }
                } else if !t.is_empty() {
                    kept.push(t.to_string());
                }
            }
            if kept.iter().all(|l| !l.starts_with("at "))
                && let Some(frame) = dep_frame
            {
                kept.push(frame);
            }
            for line in kept.iter().take(8) {
                out.push(format!("   {}", truncate(line, 240)));
            }
        }
    }
    join_trimmed(&out)
}
