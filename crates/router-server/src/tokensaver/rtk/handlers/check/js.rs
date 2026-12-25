//! vitest/jest/mocha/playwright/tsc/eslint/prettier/next/ng/
//! prisma, adapted from rtk-ai/rtk v1.4.0 `src/cmds/js/`
//! (Apache-2.0). Upstream injects JSON reporters for
//! vitest/jest/eslint/playwright and quiet flags elsewhere:
//! shaped JSON replays grouped; plain output is semantic —
//! failed test names + error diagnostics + the runner's
//! own summary lines exact, pass lists dropped. Mocha has
//! no upstream module; it maps through the same plain
//! failures-only shape (stated divergence).

use super::super::{Verdict, asks_help, truncate};
use super::diag::{
    Diag, cap_body, clean_lines, count_before, group_diags, join_trimmed, parse_diag, transformed,
};
use std::collections::BTreeSet;

pub(super) fn handle(prog: &str, args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("js", Verdict::Passthrough);
    }
    let lines = clean_lines(stdout);
    match prog {
        "vitest" => ("vitest", js_test(&lines, "Vitest")),
        "jest" => ("jest", js_test(&lines, "Jest")),
        "mocha" => ("mocha", mocha(&lines)),
        "playwright" => ("playwright", playwright(args, &lines)),
        "tsc" => ("tsc", tsc(&lines)),
        "eslint" | "lint" => ("eslint", eslint(&lines)),
        "prettier" => ("prettier", prettier(&lines)),
        "next" => ("next", next(args, &lines)),
        "ng" => ("ng", ng(args, &lines)),
        "prisma" => ("prisma", prisma(args, &lines)),
        _ => ("js", Verdict::Unclaimed),
    }
}

fn js_test(lines: &[String], label: &str) -> Verdict {
    // Shaped jest/vitest JSON reporter.
    let joined = lines.join("\n");
    if joined.trim_start().starts_with('{')
        && joined.contains("\"testResults\"")
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&joined)
    {
        return js_test_json(&v, label);
    }
    let mut failures: Vec<(String, Vec<String>)> = Vec::new();
    let mut cur: Option<(String, Vec<String>)> = None;
    let mut summaries: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim();
        let fail_head = t
            .strip_prefix("FAIL ")
            .or_else(|| t.strip_prefix("✕ "))
            .or_else(|| t.strip_prefix("× "))
            .or_else(|| t.strip_prefix("✗ "));
        if let Some(name) = fail_head {
            // Jest: FAIL suite header, then ✕ test under it.
            if let Some((suite, body)) = cur.take() {
                if body.is_empty() && !t.starts_with("FAIL ") {
                    cur = Some((format!("{suite} > {}", name.trim()), Vec::new()));
                    continue;
                }
                failures.push((suite, body));
            }
            cur = Some((name.trim().to_string(), Vec::new()));
            continue;
        }
        if is_js_summary(t) {
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            summaries.push(t.to_string());
            continue;
        }
        if t.starts_with("PASS ") || t.starts_with("✓ ") || t.starts_with("√ ") {
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            continue;
        }
        if let Some((_, body)) = &mut cur
            && !t.is_empty()
            && (parse_diag(t).is_some()
                || t.contains("Error")
                || t.contains("expect")
                || t.starts_with("at ")
                || t.starts_with("- Expected")
                || t.starts_with("+ Received")
                || t.starts_with("AssertionError"))
        {
            body.push(line.clone());
        }
    }
    if let Some(f) = cur.take() {
        failures.push(f);
    }
    if failures.is_empty() && summaries.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out: Vec<String> = Vec::new();
    if !failures.is_empty() {
        out.push(format!("{label}: {} failed", failures.len()));
        for (name, body) in &failures {
            out.push(format!("  [FAIL] {}", truncate(name, 200)));
            out.extend(cap_body(body, 6, "     "));
        }
    }
    out.extend(summaries);
    transformed(join_trimmed(&out))
}

fn is_js_summary(t: &str) -> bool {
    (t.starts_with("Test Files")
        || t.starts_with("Tests")
        || t.starts_with("Test Suites:")
        || t.starts_with("Snapshots:"))
        && (t.contains("passed") || t.contains("failed") || t.contains("total"))
        || t.starts_with("Duration")
}

fn js_test_json(v: &serde_json::Value, _label: &str) -> Verdict {
    let passed = v
        .get("numPassedTests")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let failed = v
        .get("numFailedTests")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let skipped = v
        .get("numPendingTests")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let total = v
        .get("numTotalTests")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if total == 0 && passed == 0 && failed == 0 {
        return Verdict::Passthrough;
    }
    let mut failures: Vec<(String, String)> = Vec::new();
    if let Some(suites) = v.get("testResults").and_then(|r| r.as_array()) {
        for suite in suites {
            let mut suite_failures = 0usize;
            if let Some(assertions) = suite.get("assertionResults").and_then(|a| a.as_array()) {
                for a in assertions {
                    if a.get("status").and_then(|s| s.as_str()) == Some("failed") {
                        suite_failures += 1;
                        let name = a
                            .get("fullName")
                            .or_else(|| a.get("title"))
                            .and_then(|n| n.as_str())
                            .unwrap_or("")
                            .to_string();
                        let message = a
                            .get("failureMessages")
                            .and_then(|m| m.as_array())
                            .map_or_default(|msgs| {
                                msgs.iter()
                                    .filter_map(|m| m.as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            });
                        failures.push((name, message));
                    }
                }
            }
            if suite_failures == 0
                && suite.get("status").and_then(|s| s.as_str()) == Some("failed")
                && let Some(message) = suite.get("message").and_then(|m| m.as_str())
            {
                let name = suite
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string();
                failures.push((name, message.to_string()));
            }
        }
    }
    transformed(super::shaped::test_result_render(
        passed, failed, skipped, &failures,
    ))
}

fn mocha(lines: &[String]) -> Verdict {
    let mut summaries: Vec<String> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    let mut in_failures = false;
    for line in lines {
        let t = line.trim();
        if (t.contains("passing") || t.contains("failing") || t.contains("pending"))
            && t.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            summaries.push(t.to_string());
            continue;
        }
        // Numbered failure entries after the summary.
        let numbered = t
            .split_once(") ")
            .is_some_and(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if numbered {
            in_failures = true;
            failures.push(t.to_string());
            continue;
        }
        if in_failures
            && !t.is_empty()
            && (parse_diag(t).is_some()
                || t.contains("Error")
                || t.starts_with("at ")
                || t.starts_with("+ expected")
                || t.starts_with("- actual"))
        {
            failures.push(format!("   {}", truncate(t, 200)));
        }
    }
    if summaries.is_empty() && failures.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out = summaries;
    out.extend(failures);
    transformed(join_trimmed(&out))
}

fn playwright(args: &[String], lines: &[String]) -> Verdict {
    let joined = lines.join("\n");
    if joined.trim_start().starts_with('{')
        && joined.contains("\"stats\"")
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&joined)
        && let Some(verdict) = playwright_json(&v)
    {
        return verdict;
    }
    if args.first().map(String::as_str) != Some("test") && !args.is_empty() {
        // install/show-report etc: not a test result shape.
        if !lines
            .iter()
            .any(|l| l.contains("passed") || l.contains("failed"))
        {
            return Verdict::Unclaimed;
        }
    }
    let mut failures: Vec<String> = Vec::new();
    let mut summaries: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim();
        let numbered = t.split_once(") ").is_some_and(|(n, r)| {
            !n.is_empty()
                && n.chars().all(|c| c.is_ascii_digit())
                && (r.contains('›') || r.contains('['))
        });
        if numbered || t.starts_with("✘") || t.starts_with("×") {
            failures.push(truncate(t, 240));
        } else if (t.contains(" passed")
            || t.contains(" failed")
            || t.contains(" flaky")
            || t.contains(" skipped")
            || t.contains(" did not run"))
            && t.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            summaries.push(t.to_string());
        } else if parse_diag(t).is_some()
            && (t.contains("Error") || t.contains(".spec.") || t.contains(".test."))
            && !failures.is_empty()
        {
            failures.push(format!("   {}", truncate(t, 200)));
        }
    }
    if failures.is_empty() && summaries.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out: Vec<String> = Vec::new();
    if !failures.is_empty() {
        out.push("Playwright failures:".to_string());
        out.extend(failures.iter().map(|f| format!("  {f}")));
    }
    out.extend(summaries);
    transformed(join_trimmed(&out))
}

fn tsc(lines: &[String]) -> Verdict {
    let diags: Vec<Diag> = lines
        .iter()
        .filter(|l| l.contains("error TS") || l.contains("warning TS"))
        .filter_map(|l| parse_diag(l))
        .collect();
    if diags.is_empty() {
        // tsc success is silent / watch-mode line only.
        if lines
            .iter()
            .any(|l| l.contains("Found 0 errors") || l.contains("no errors"))
        {
            return transformed("TypeScript: No errors found".to_string());
        }
        return Verdict::Passthrough;
    }
    let mut out = group_diags(&format!("TypeScript: {} errors", diags.len()), &diags);
    if let Some(found) = lines.iter().find(|l| l.trim().starts_with("Found ")) {
        out.push('\n');
        out.push_str(found.trim());
    }
    transformed(out)
}

fn eslint(lines: &[String]) -> Verdict {
    // Shaped JSON formatter output.
    let joined = lines.join("\n");
    if joined.trim_start().starts_with('[')
        && joined.contains("\"filePath\"")
        && let Ok(serde_json::Value::Array(files)) =
            serde_json::from_str::<serde_json::Value>(&joined)
        && let rendered = super::shaped::eslint_json(&files)
    {
        return transformed(rendered);
    }
    // Plain stylish: file header, then `line:col severity msg rule`.
    let mut diags: Vec<Diag> = Vec::new();
    let mut file = String::new();
    let (mut errors, mut warnings) = (0usize, 0usize);
    for line in lines {
        let t = line.trim();
        if t.starts_with("✖") || t.contains("problems (") {
            errors = count_before(t, "errors")
                .or_else(|| count_before(t, "error"))
                .unwrap_or(errors);
            warnings = count_before(t, "warnings")
                .or_else(|| count_before(t, "warning"))
                .unwrap_or(warnings);
            continue;
        }
        let parts: Vec<&str> = t.split_whitespace().collect();
        if parts.len() >= 3
            && parts[0].contains(':')
            && parts[0]
                .split(':')
                .all(|p| p.chars().all(|c| c.is_ascii_digit()))
            && matches!(parts[1], "error" | "warning")
        {
            let rule = parts.last().copied().unwrap_or("");
            let msg = parts[2..parts.len().saturating_sub(1)].join(" ");
            diags.push(Diag {
                location: format!("{file}:{}", parts[0]),
                message: format!("{msg} ({rule})"),
            });
            continue;
        }
        if let Some(d) = parse_diag(t) {
            diags.push(d);
            continue;
        }
        if !t.is_empty() && !t.contains(char::is_whitespace) && (t.contains('/') || t.contains('.'))
        {
            file = t.to_string();
        }
    }
    if diags.is_empty() {
        if lines
            .iter()
            .any(|l| l.contains("No issues") || l.contains("0 problems"))
        {
            return transformed("Lint: No issues found".to_string());
        }
        return Verdict::Passthrough;
    }
    if errors == 0 && warnings == 0 {
        errors = diags.len();
    }
    transformed(group_diags(
        &format!("Lint: {errors} errors, {warnings} warnings"),
        &diags,
    ))
}

fn prettier(lines: &[String]) -> Verdict {
    let mut files: Vec<String> = Vec::new();
    let mut summaries: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("[warn] ") {
            if rest.starts_with("Code style") {
                summaries.push(t.to_string());
            } else {
                files.push(rest.to_string());
            }
        } else if t.contains("All matched files use Prettier")
            || t.contains("Code style issues found")
        {
            summaries.push(t.to_string());
        }
    }
    if files.is_empty() && summaries.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out: Vec<String> = Vec::new();
    if !files.is_empty() {
        out.push(format!("Prettier: {} files need formatting", files.len()));
        out.extend(files.iter().map(|f| format!("  {f}")));
    }
    out.extend(summaries);
    transformed(join_trimmed(&out))
}

fn build_like(lines: &[String], label: &str, success_marks: &[&str]) -> Verdict {
    let mut kept: Vec<String> = Vec::new();
    let mut success: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let lower = t.to_ascii_lowercase();
        if success_marks.iter().any(|m| t.contains(m)) {
            success.push(t.to_string());
        } else if (lower.starts_with("error")
            || t.contains("Failed to compile")
            || t.contains("Type error")
            || t.contains("Build failed")
            || t.contains("ELIFECYCLE")
            || parse_diag(t).is_some() && (lower.contains("error") || lower.contains("warning")))
            && kept.last().map(String::as_str) != Some(t)
        {
            kept.push(truncate(t, 240));
        }
    }
    if kept.is_empty() && success.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out: Vec<String> = Vec::new();
    if !kept.is_empty() {
        out.push(format!("{label}: {} errors", kept.len()));
        out.extend(kept.iter().map(|l| format!("  {l}")));
    }
    out.extend(success);
    transformed(join_trimmed(&out))
}

fn next(args: &[String], lines: &[String]) -> Verdict {
    match args.first().map(String::as_str) {
        Some("build" | "lint") => build_like(
            lines,
            "next build",
            &[
                "Compiled successfully",
                "Generating static pages",
                "Finalizing page optimization",
            ],
        ),
        _ => Verdict::Unclaimed,
    }
}

fn ng(args: &[String], lines: &[String]) -> Verdict {
    match args.first().map(String::as_str) {
        Some("build" | "test" | "lint") => {
            let label = format!("ng {}", args[0]);
            // Karma/Jasmine summary lines survive exact.
            let summaries: Vec<String> = lines
                .iter()
                .map(|l| l.trim().to_string())
                .filter(|t| {
                    t.contains("Executed") && t.contains("of")
                        || t.starts_with("TOTAL:")
                        || t.contains("Application bundle generation complete")
                        || t.contains("Build at:")
                })
                .collect();
            let verdict = build_like(lines, &label, &["Application bundle generation complete"]);
            match verdict {
                Verdict::Transformed(body) => {
                    let mut out = body;
                    for s in summaries {
                        if !out.contains(&s) {
                            out.push('\n');
                            out.push_str(&s);
                        }
                    }
                    transformed(out)
                }
                _ if !summaries.is_empty() => transformed(join_trimmed(&summaries)),
                other => other,
            }
        }
        _ => Verdict::Unclaimed,
    }
}

fn prisma(args: &[String], lines: &[String]) -> Verdict {
    match args.first().map(String::as_str) {
        Some("generate" | "migrate" | "db" | "validate" | "format") => {}
        _ => return Verdict::Unclaimed,
    }
    let mut kept: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim();
        let lower = t.to_ascii_lowercase();
        if (t.starts_with("Error")
            || lower.starts_with("error:")
            || t.contains("P1001")
            || t.contains("P300")
            || t.starts_with("✔ Generated")
            || t.starts_with("Generated Prisma Client")
            || t.contains("migration(s) applied")
            || t.contains("migrations applied")
            || t.contains("The schema at")
            || t.contains("is valid")
            || t.contains("Formatted")
            || parse_diag(t).is_some() && lower.contains("error"))
            && kept.last().map(String::as_str) != Some(t)
        {
            kept.push(truncate(t, 240));
        }
    }
    if kept.is_empty() {
        return Verdict::Passthrough;
    }
    let files: BTreeSet<String> = BTreeSet::new();
    let _ = files;
    transformed(join_trimmed(&kept))
}

fn playwright_json(v: &serde_json::Value) -> Option<Verdict> {
    fn collect(suite: &serde_json::Value, failures: &mut Vec<(String, String)>) {
        if let Some(specs) = suite.get("specs").and_then(|s| s.as_array()) {
            for spec in specs {
                if spec.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
                    let name = spec
                        .get("title")
                        .and_then(|t| t.as_str())
                        .unwrap_or("")
                        .to_string();
                    let mut message = String::new();
                    if let Some(tests) = spec.get("tests").and_then(|t| t.as_array()) {
                        for test in tests {
                            if let Some(results) = test.get("results").and_then(|r| r.as_array()) {
                                for result in results {
                                    if let Some(error) = result
                                        .get("error")
                                        .and_then(|e| e.get("message"))
                                        .and_then(|m| m.as_str())
                                    {
                                        message = error.to_string();
                                    }
                                }
                            }
                        }
                    }
                    failures.push((
                        name,
                        if message.is_empty() {
                            "Test failed".to_string()
                        } else {
                            message
                        },
                    ));
                }
            }
        }
        if let Some(suites) = suite.get("suites").and_then(|s| s.as_array()) {
            for child in suites {
                collect(child, failures);
            }
        }
    }
    let stats = v.get("stats")?;
    let passed = stats
        .get("expected")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let failed = stats
        .get("unexpected")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let skipped = stats
        .get("skipped")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let mut failures: Vec<(String, String)> = Vec::new();
    if let Some(suites) = v.get("suites").and_then(|s| s.as_array()) {
        for suite in suites {
            collect(suite, &mut failures);
        }
    }
    Some(transformed(super::shaped::test_result_render(
        passed, failed, skipped, &failures,
    )))
}
