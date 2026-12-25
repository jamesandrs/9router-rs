//! dotnet test/format, phpunit/pest/paratest/phpstan/pint/
//! ecs/artisan test, rspec/rubocop/rake, ctest — adapted
//! from rtk-ai/rtk v1.4.0 `src/cmds/{dotnet,php,ruby}/` +
//! `system/ctest_cmd.rs` (Apache-2.0). Upstream injects
//! TRX/JSON reporters (dotnet/phpstan/rubocop) or quiet
//! flags; plain output maps semantically: failed test
//! names, error diagnostics `file:line`, and each tool's
//! summary line exact. `dotnet build` stays unclaimed so
//! the vendored `dotnet-build` TOML filter is the
//! fallback, exactly upstream routing (dotnet is not a
//! reserved name; only its test/format shapes claim here).

use super::super::{Verdict, asks_help, truncate};
use super::diag::{
    Diag, cap_body, clean_lines, group_diags, join_trimmed, numbers, parse_diag, transformed,
};
use std::collections::BTreeSet;
use std::fmt::Write as _;

pub(super) fn handle(prog: &str, args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("lang", Verdict::Passthrough);
    }
    let lines = clean_lines(stdout);
    match prog {
        "dotnet" => match args.first().map(String::as_str) {
            Some("test" | "vstest") => ("dotnet-test", dotnet_test(&lines)),
            Some("format") => ("dotnet-format", dotnet_format(&lines)),
            _ => ("dotnet", Verdict::Unclaimed),
        },
        "phpunit" | "paratest" => ("phpunit", phpunit(&lines)),
        "pest" => ("pest", pest(&lines)),
        "phpstan" => ("phpstan", phpstan(&lines)),
        "pint" | "ecs" => ("php-format", php_format(&lines, prog)),
        "artisan" => {
            if args.first().map(String::as_str) == Some("test") {
                ("artisan-test", phpunit(&lines))
            } else {
                ("artisan", Verdict::Unclaimed)
            }
        }
        "rspec" => ("rspec", rspec(&lines)),
        "rubocop" => ("rubocop", rubocop(&lines)),
        "rake" => ("rake", rake(args, &lines)),
        "ctest" => ("ctest", ctest(args, &lines)),
        _ => ("lang", Verdict::Unclaimed),
    }
}

fn dotnet_test(lines: &[String]) -> Verdict {
    let mut failures: Vec<(String, Vec<String>)> = Vec::new();
    let mut cur: Option<(String, Vec<String>)> = None;
    let mut summaries: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Failed ") {
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            cur = Some((rest.trim().to_string(), Vec::new()));
            continue;
        }
        if t.starts_with("Passed!")
            || t.starts_with("Failed!")
            || t.starts_with("Total tests:")
            || t.starts_with("Test Run Failed")
            || t.starts_with("Test Run Successful")
        {
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            summaries.push(t.to_string());
            continue;
        }
        if let Some((_, body)) = &mut cur
            && !t.is_empty()
            && (t.starts_with("Error Message:")
                || t.starts_with("Stack Trace:")
                || parse_diag(t).is_some()
                || t.contains("Assert.")
                || t.starts_with("at "))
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
        out.push(format!("dotnet test: {} failed", failures.len()));
        for (name, body) in &failures {
            out.push(format!("  [FAIL] {}", truncate(name, 200)));
            out.extend(cap_body(body, 6, "     "));
        }
    }
    out.extend(summaries);
    transformed(join_trimmed(&out))
}

fn dotnet_format(lines: &[String]) -> Verdict {
    let diags: Vec<Diag> = lines.iter().filter_map(|l| parse_diag(l)).collect();
    if !diags.is_empty() {
        return transformed(group_diags(
            &format!("dotnet format: {} issues", diags.len()),
            &diags,
        ));
    }
    let kept: Vec<String> = lines
        .iter()
        .map(|l| l.trim().to_string())
        .filter(|t| {
            t.contains("Formatted") || t.contains("files formatted") || t.contains("whitespace")
        })
        .collect();
    if kept.is_empty() {
        Verdict::Passthrough
    } else {
        transformed(join_trimmed(&kept))
    }
}

fn phpunit(lines: &[String]) -> Verdict {
    let mut failures: Vec<(String, Vec<String>)> = Vec::new();
    let mut cur: Option<(String, Vec<String>)> = None;
    let mut summaries: Vec<String> = Vec::new();
    let mut in_failures = false;
    for line in lines {
        let t = line.trim();
        if t.starts_with("FAILURES!")
            || t.starts_with("ERRORS!")
            || t.starts_with("OK (")
            || t.starts_with("OK,")
            || t.starts_with("Tests:")
        {
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            summaries.push(t.to_string());
            in_failures = false;
            continue;
        }
        if t.starts_with("There was") || t.starts_with("There were") {
            in_failures = true;
            continue;
        }
        let numbered = t
            .split_once(") ")
            .filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if in_failures {
            if let Some((_, name)) = numbered {
                if let Some(f) = cur.take() {
                    failures.push(f);
                }
                cur = Some((name.trim().to_string(), Vec::new()));
                continue;
            }
            if let Some((_, body)) = &mut cur
                && !t.is_empty()
                && (parse_diag(t).is_some()
                    || (t.contains(".php:")
                        && t.rsplit(':')
                            .next()
                            .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit())))
                    || t.contains("Failed asserting")
                    || t.contains("Exception")
                    || t.starts_with("--- Expected")
                    || t.starts_with("+++ Actual"))
            {
                body.push(line.clone());
            }
        }
    }
    if let Some(f) = cur.take() {
        failures.push(f);
    }
    if failures.is_empty() && summaries.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out: Vec<String> = Vec::new();
    // Upstream header shape from the Tests: summary counts.
    if let Some(tests_line) = summaries.iter().find(|l| l.starts_with("Tests:")) {
        use super::diag::count_before;
        let tests = count_before(tests_line, "Tests:").unwrap_or(0);
        let assertions = count_before(tests_line, "Assertions:").unwrap_or(0);
        let fails = count_before(tests_line, "Failures:").unwrap_or(failures.len());
        let tests = if tests == 0 {
            super::diag::numbers(tests_line)
                .first()
                .copied()
                .unwrap_or(0)
        } else {
            tests
        };
        let assertions = if assertions == 0 {
            super::diag::numbers(tests_line)
                .get(1)
                .copied()
                .unwrap_or(0)
        } else {
            assertions
        };
        out.push(format!(
            "PHPUnit: {tests} tests, {assertions} assertions, {fails} failures"
        ));
        out.push(String::new());
    }
    for (i, (name, body)) in failures.iter().enumerate() {
        out.push(format!("{}. [FAIL] {}", i + 1, truncate(name, 200)));
        out.extend(cap_body(body, 6, "     "));
    }
    out.extend(summaries);
    transformed(join_trimmed(&out))
}

fn pest(lines: &[String]) -> Verdict {
    let mut failures: Vec<String> = Vec::new();
    let mut summaries: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim();
        if t.starts_with("FAIL ") || t.starts_with("⨯") || t.starts_with("✗") {
            failures.push(truncate(t, 240));
        } else if t.starts_with("Tests:") || t.starts_with("Duration:") {
            summaries.push(t.to_string());
        } else if !failures.is_empty()
            && (parse_diag(t).is_some() || t.contains("Failed asserting"))
        {
            failures.push(format!("   {}", truncate(t, 200)));
        }
    }
    if failures.is_empty() && summaries.is_empty() {
        return phpunit(lines);
    }
    let mut out = failures;
    out.extend(summaries);
    transformed(join_trimmed(&out))
}

fn phpstan(lines: &[String]) -> Verdict {
    let joined = lines.join("\n");
    if joined.trim_start().starts_with('{')
        && joined.contains("\"totals\"")
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&joined)
        && let Some(rendered) = super::shaped::phpstan_json(&v)
    {
        return transformed(rendered);
    }
    if lines.iter().any(|l| l.contains("[OK] No errors")) {
        return transformed("phpstan: No errors".to_string());
    }
    // Table shape: `Line 42` rows under a file header, or
    // raw `path:line:message` (--error-format=raw).
    let mut file = String::new();
    let mut diags: Vec<Diag> = Vec::new();
    let mut summary = String::new();
    for line in lines {
        let t = line.trim();
        if t.contains("[ERROR] Found") {
            summary = t.trim_start_matches("[ERROR] ").to_string();
            continue;
        }
        if let Some(d) = parse_diag(t) {
            diags.push(d);
            continue;
        }
        let cells: Vec<&str> = t.split('|').map(str::trim).collect();
        if cells.len() >= 3 && cells[1].chars().all(|c| c.is_ascii_digit()) && !cells[1].is_empty()
        {
            diags.push(Diag {
                location: format!("{file}:{}", cells[1]),
                message: cells[2..].join(" | "),
            });
            continue;
        }
        if let Some(rest) = t.strip_prefix("Line") {
            let rest = rest.trim();
            if rest.contains(".php") {
                file = rest.to_string();
                continue;
            }
        }
        // Table row without pipes: `20     Call to ...`
        if !file.is_empty()
            && let Some((num, msg)) = t.split_once(char::is_whitespace)
            && !num.is_empty()
            && num.chars().all(|c| c.is_ascii_digit())
            && msg.trim().len() > 3
        {
            diags.push(Diag {
                location: format!("{file}:{num}"),
                message: msg.trim().to_string(),
            });
            continue;
        }
        if t.contains(".php") && !t.contains(char::is_whitespace) {
            file = t.trim_matches(|c| c == '-' || c == ' ').to_string();
        }
    }
    if diags.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out = group_diags(&format!("phpstan: {} errors", diags.len()), &diags);
    if !summary.is_empty() {
        out.push('\n');
        out.push_str(&summary);
    }
    transformed(out)
}

fn php_format(lines: &[String], prog: &str) -> Verdict {
    let kept: Vec<String> = lines
        .iter()
        .map(|l| l.trim().to_string())
        .filter(|t| {
            t.starts_with('⨯')
                || t.starts_with('✗')
                || t.contains("files fixed")
                || t.contains("file fixed")
                || t.contains("errors found")
                || t.contains("no errors")
                || parse_diag(t).is_some()
        })
        .collect();
    if kept.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out = vec![format!("{prog}:")];
    out.extend(kept);
    transformed(join_trimmed(&out))
}

fn rspec(lines: &[String]) -> Verdict {
    let joined = lines.join("\n");
    if joined.trim_start().starts_with('{')
        && joined.contains("\"summary\"")
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&joined)
        && let Some(rendered) = super::shaped::rspec_json(&v)
    {
        return transformed(rendered);
    }
    let mut failures: Vec<(String, Vec<String>)> = Vec::new();
    let mut cur: Option<(String, Vec<String>)> = None;
    let mut summaries: Vec<String> = Vec::new();
    let mut failed_examples: Vec<String> = Vec::new();
    let mut in_failed_examples = false;
    for line in lines {
        let t = line.trim();
        if t.starts_with("Failed examples:") {
            in_failed_examples = true;
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            continue;
        }
        if t.contains("example") && t.contains("failure") || t.starts_with("Finished in") {
            summaries.push(t.to_string());
            in_failed_examples = false;
            continue;
        }
        if in_failed_examples {
            if t.starts_with("rspec ") {
                failed_examples.push(t.to_string());
            }
            continue;
        }
        let numbered = t
            .split_once(") ")
            .filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if let Some((_, name)) = numbered {
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            cur = Some((name.trim().to_string(), Vec::new()));
            continue;
        }
        if let Some((_, body)) = &mut cur
            && !t.is_empty()
            && (parse_diag(t).is_some()
                || t.contains("Failure/Error:")
                || t.contains("expected")
                || t.starts_with("got:"))
        {
            body.push(line.clone());
        }
    }
    if let Some(f) = cur.take() {
        failures.push(f);
    }
    if failures.is_empty() && summaries.is_empty() && failed_examples.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out: Vec<String> = Vec::new();
    // Upstream header shape from the Tests: summary counts.
    if let Some(tests_line) = summaries.iter().find(|l| l.starts_with("Tests:")) {
        use super::diag::count_before;
        let tests = count_before(tests_line, "Tests:").unwrap_or(0);
        let assertions = count_before(tests_line, "Assertions:").unwrap_or(0);
        let fails = count_before(tests_line, "Failures:").unwrap_or(failures.len());
        let tests = if tests == 0 {
            super::diag::numbers(tests_line)
                .first()
                .copied()
                .unwrap_or(0)
        } else {
            tests
        };
        let assertions = if assertions == 0 {
            super::diag::numbers(tests_line)
                .get(1)
                .copied()
                .unwrap_or(0)
        } else {
            assertions
        };
        out.push(format!(
            "PHPUnit: {tests} tests, {assertions} assertions, {fails} failures"
        ));
        out.push(String::new());
    }
    for (i, (name, body)) in failures.iter().enumerate() {
        out.push(format!("{}. [FAIL] {}", i + 1, truncate(name, 200)));
        out.extend(cap_body(body, 6, "     "));
    }
    out.extend(summaries);
    if !failed_examples.is_empty() {
        out.push("Failed examples:".to_string());
        out.extend(failed_examples.iter().map(|f| format!("  {f}")));
    }
    transformed(join_trimmed(&out))
}

fn rubocop(lines: &[String]) -> Verdict {
    let joined = lines.join("\n");
    if joined.trim_start().starts_with('{')
        && joined.contains("\"offense_count\"")
        && let Ok(v) = serde_json::from_str::<serde_json::Value>(&joined)
        && let Some(rendered) = super::shaped::rubocop_json(&v)
    {
        return transformed(rendered);
    }
    let mut diags: Vec<Diag> = Vec::new();
    let mut summary = String::new();
    for line in lines {
        let t = line.trim();
        if t.contains("files inspected") {
            summary = t.to_string();
            continue;
        }
        if t.contains("no offenses detected") {
            return transformed(format!("rubocop: {t}"));
        }
        if let Some(d) = parse_diag(t) {
            // path:line:col: C: [Correctable] Style/Rule: msg
            diags.push(d);
        }
    }
    if diags.is_empty() {
        return Verdict::Passthrough;
    }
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
    let mut out = group_diags(
        &format!("rubocop: {} offenses in {} files", diags.len(), files.len()),
        &diags,
    );
    if !summary.is_empty() {
        out.push('\n');
        out.push_str(&summary);
    }
    transformed(out)
}

fn rake(args: &[String], lines: &[String]) -> Verdict {
    let task = args.first().map_or("", String::as_str);
    if !(task.contains("test") || task.contains("spec") || task.is_empty()) {
        return Verdict::Unclaimed;
    }
    // RSpec shape first, then minitest shape.
    let verdict = rspec(lines);
    if matches!(verdict, Verdict::Transformed(_)) {
        return verdict;
    }
    let mut kept: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim();
        if t.starts_with("Failure:")
            || t.starts_with("Error:")
            || t.contains("runs,") && t.contains("assertions")
            || parse_diag(t).is_some() && t.contains(".rb:")
        {
            kept.push(truncate(t, 240));
        }
    }
    if kept.is_empty() {
        Verdict::Passthrough
    } else {
        transformed(join_trimmed(&kept))
    }
}

fn ctest(args: &[String], lines: &[String]) -> Verdict {
    // Upstream passthrough shapes: verbose/debug/show-only.
    if args.iter().any(|a| {
        matches!(
            a.as_str(),
            "-V" | "-VV" | "--verbose" | "--extra-verbose" | "--debug" | "-N"
        ) || a.starts_with("--show-only")
            || a.starts_with("--print-labels")
    }) {
        return Verdict::Passthrough;
    }
    if lines.iter().any(|l| l.trim() == "No tests were found!!!") {
        let mut out = vec!["ctest: no tests found".to_string()];
        for l in lines {
            let t = l.trim();
            if t.starts_with("Errors while running") {
                out.push(t.to_string());
            }
        }
        return transformed(join_trimmed(&out));
    }
    // Result lines: `1/3 Test #1: name ....   Passed    0.01 sec`
    let mut cases: Vec<CtestCase> = Vec::new();
    let mut total_time = String::new();
    let mut trailer: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim();
        if t.starts_with("Total Test time") {
            total_time = t.split('=').nth(1).map_or_default(|s| s.trim().to_string());
            continue;
        }
        if t.starts_with("Errors while running") || t.contains("--rerun-failed") {
            trailer.push(t.to_string());
            continue;
        }
        if let Some(case) = parse_ctest_result(t) {
            cases.push(case);
            continue;
        }
        if let Some(last) = cases.last_mut() {
            let failed = !matches!(last.status.as_str(), "Passed" | "Skipped");
            if failed
                && !t.is_empty()
                && !t.starts_with("Test project")
                && !t.contains("tests passed,")
                && !t.starts_with("Start ")
                && last.detail.len() < 10
            {
                last.detail.push(line.clone());
            }
        }
    }
    if cases.is_empty() {
        return Verdict::Passthrough;
    }
    ctest_render(&cases, &total_time, &trailer)
}

fn ctest_render(cases: &[CtestCase], total_time: &str, trailer: &[String]) -> Verdict {
    let total = cases.len();
    let passed = cases.iter().filter(|c| c.status == "Passed").count();
    let skipped = cases.iter().filter(|c| c.status == "Skipped").count();
    let failed: Vec<&CtestCase> = cases
        .iter()
        .filter(|c| c.status != "Passed" && c.status != "Skipped")
        .collect();
    let time_suffix = if total_time.is_empty() {
        String::new()
    } else {
        format!(" ({total_time})")
    };
    let mut out: Vec<String> = Vec::new();
    if failed.is_empty() {
        let mut head = format!("ctest: {passed}/{total} passed");
        if skipped > 0 {
            let _ = write!(head, ", {skipped} skipped");
        }
        head.push_str(&time_suffix);
        out.push(head);
        let mut slowest: Vec<&CtestCase> = cases.iter().filter(|c| c.status == "Passed").collect();
        slowest.sort_by(|a, b| {
            b.dur
                .trim_end_matches(" sec")
                .parse::<f64>()
                .unwrap_or(0.0)
                .partial_cmp(&a.dur.trim_end_matches(" sec").parse::<f64>().unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if slowest.len() > 1 {
            out.push("slowest:".to_string());
            for c in slowest.iter().take(3) {
                out.push(format!("  {} {}", c.name, c.dur));
            }
        }
    } else {
        let mut head = format!("ctest: {passed}/{total} passed, {} failed", failed.len());
        if skipped > 0 {
            let _ = write!(head, ", {skipped} skipped");
        }
        head.push_str(&time_suffix);
        out.push(head);
        out.push("failed:".to_string());
        for c in &failed {
            out.push(format!("  #{} {} ({}, {})", c.num, c.name, c.status, c.dur));
            out.extend(cap_body(&c.detail, 10, "    "));
        }
        if !trailer.is_empty() {
            out.push(String::new());
            out.extend(trailer.iter().cloned());
        }
    }
    transformed(join_trimmed(&out))
}

fn parse_ctest_result(t: &str) -> Option<CtestCase> {
    // `2/2 Test #2: failing_case ..........***Failed    0.02 sec`
    let hash = t.find("Test #")?;
    let before = &t[..hash];
    if !before.contains('/') {
        return None;
    }
    let rest = &t[hash + 6..];
    let (num_s, rest) = rest.split_once(':')?;
    let num: usize = num_s.trim().parse().ok()?;
    let rest = rest.trim();
    // Status word before the duration.
    let statuses = [
        "Passed",
        "Failed",
        "Skipped",
        "Timeout",
        "Not Run",
        "Subprocess aborted",
        "SEGFAULT",
        "Exception",
    ];
    for status in statuses {
        if let Some(at) = rest.rfind(status) {
            let name = rest[..at]
                .trim_end_matches(['.', '*', ' '])
                .trim()
                .to_string();
            let dur = rest[at + status.len()..].trim().to_string();
            if name.is_empty() || !dur.ends_with("sec") {
                continue;
            }
            return Some(CtestCase {
                num,
                name,
                status: status.to_string(),
                dur,
                detail: Vec::new(),
            });
        }
    }
    let _ = numbers(t);
    None
}

pub(super) struct CtestCase {
    num: usize,
    name: String,
    status: String,
    dur: String,
    detail: Vec<String>,
}
