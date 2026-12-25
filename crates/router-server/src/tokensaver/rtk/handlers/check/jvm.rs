//! gradle/maven/sbt, adapted from rtk-ai/rtk v1.4.0
//! `src/cmds/jvm/{gradlew,mvn}_cmd.rs` + `scala/sbt_cmd.rs`
//! (Apache-2.0). Upstream runs quiet/JSON-report variants;
//! plain output maps semantically: failed tasks/tests,
//! `[ERROR]`/`[error]` diagnostics with `file:line`, and
//! the build/test summary lines exact. `mvn
//! spring-boot:run` stays unclaimed so its TOML filter
//! remains the fallback, exactly upstream routing.

use super::super::{Verdict, asks_help, truncate};
use super::diag::{cap_body, clean_lines, join_trimmed, parse_diag, transformed};
use std::fmt::Write as _;

pub(super) fn handle(prog: &str, args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("jvm", Verdict::Passthrough);
    }
    let lines = clean_lines(stdout);
    match prog {
        "gradle" | "gradlew" => {
            if args.iter().any(|a| {
                matches!(
                    a.as_str(),
                    "--stacktrace" | "--info" | "--debug" | "--full-stacktrace"
                )
            }) {
                ("gradle", Verdict::Passthrough)
            } else {
                ("gradle", gradle(&lines))
            }
        }
        "mvn" | "mvnw" => {
            if args.iter().any(|a| a.contains("spring-boot:run")) {
                ("maven", Verdict::Unclaimed)
            } else {
                ("maven", maven(&lines))
            }
        }
        "sbt" => ("sbt", sbt(&lines)),
        _ => ("jvm", Verdict::Unclaimed),
    }
}

fn gradle(lines: &[String]) -> Verdict {
    let mut kept: Vec<String> = Vec::new();
    let mut in_what = false;
    for line in lines {
        let t = line.trim();
        if t.starts_with("* What went wrong:") {
            in_what = true;
            kept.push(t.to_string());
            continue;
        }
        if t.starts_with("* Try:") || t.starts_with("* Exception is:") {
            in_what = false;
            continue;
        }
        let keep = in_what && !t.is_empty()
            || t.contains("FAILED")
                && (t.starts_with("> Task") || t.contains(" > ") || t.starts_with("FAILURE"))
            || t.starts_with("BUILD FAILED")
            || t.starts_with("BUILD SUCCESSFUL")
            || t.contains("tests completed") && t.contains("failed")
            || t.contains("test completed")
            || parse_diag(t).is_some()
                && (t.contains("error:")
                    || t.contains("warning:")
                    || t.contains(".java:")
                    || t.contains(".kt:"))
            || t.starts_with("e: ") && parse_diag(&t[3..]).is_some()
            || t.starts_with("Execution failed for task");
        if keep && kept.last().map(String::as_str) != Some(t) {
            kept.push(truncate(t, 240));
        }
    }
    if kept.is_empty() {
        return Verdict::Passthrough;
    }
    transformed(join_trimmed(&kept))
}

fn maven(lines: &[String]) -> Verdict {
    // Upstream guard: no English BUILD footer (localized or
    // truncated output) passes through unfiltered.
    if !lines
        .iter()
        .any(|l| l.trim_end().ends_with("BUILD SUCCESS") || l.trim_end().ends_with("BUILD FAILURE"))
    {
        return Verdict::Passthrough;
    }
    let mut kept: Vec<String> = Vec::new();
    let mut in_failure = false;
    for line in lines {
        let t = line.trim();
        let body = t
            .strip_prefix("[ERROR] ")
            .or_else(|| t.strip_prefix("[ERROR]"))
            .map(str::trim);
        if let Some(b) = body {
            if b.starts_with("Tests run:")
                || b.contains("FAILURE!")
                || b.starts_with("Failures:")
                || parse_diag(b).is_some()
                || b.contains("BUILD FAILURE")
                || b.contains("Failed to execute goal")
                || b.contains("COMPILATION ERROR")
                || b.contains("<<< FAILURE")
                || b.contains("<<< ERROR")
            {
                in_failure = true;
                kept.push(truncate(b, 240));
            } else if in_failure && !b.is_empty() && kept.len() < 200 {
                // Assertion detail under a failure header.
                if b.contains("expected") || b.contains("but was") || b.starts_with("at ") {
                    kept.push(format!("   {}", truncate(b, 200)));
                }
            }
            continue;
        }
        if t.starts_with("Tests run:") || t.contains("[INFO] BUILD SUCCESS") || t == "BUILD SUCCESS"
        {
            kept.push(t.trim_start_matches("[INFO] ").to_string());
            in_failure = false;
        } else if t.contains("<<< FAILURE") || t.contains("<<< ERROR") {
            kept.push(truncate(t.trim_start_matches("[INFO] "), 240));
            in_failure = true;
        }
    }
    if kept.is_empty() {
        return Verdict::Passthrough;
    }
    transformed(join_trimmed(&kept))
}

fn sbt(lines: &[String]) -> Verdict {
    if let Some(rendered) = sbt_test_summary(lines) {
        return transformed(rendered);
    }
    let mut kept: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim();
        let error = t.strip_prefix("[error] ").map(str::trim);
        let info = t.strip_prefix("[info] ").map(str::trim);
        let keep = match (error, info) {
            (Some(b), _) => (!b.is_empty()
                && (parse_diag(b).is_some()
                    || b.contains("FAILED")
                    || b.contains("error")
                    || b.contains("Tests unsuccessful")
                    || b.starts_with("Failed tests:")))
            .then(|| truncate(b, 240)),
            (_, Some(b)) => (b.starts_with("Tests: succeeded")
                || b.starts_with("All tests passed")
                || b.contains("*** FAILED ***")
                || b.starts_with("- ") && b.contains("FAILED"))
            .then(|| truncate(b, 240)),
            _ => (t.starts_with("[success]") || t.contains("*** FAILED ***"))
                .then(|| truncate(t, 240)),
        };
        if let Some(k) = keep
            && kept.last() != Some(&k)
        {
            kept.push(k);
        }
    }
    if kept.is_empty() {
        return Verdict::Passthrough;
    }
    let _ = cap_body;
    transformed(join_trimmed(&kept))
}

/// Upstream sbt test summary shape: `sbt test: {p} passed
/// [, {f} failed]` plus `[FAIL] name` blocks.
fn sbt_test_summary(lines: &[String]) -> Option<String> {
    use super::diag::count_before;
    let mut passed = None;
    let mut failed = 0usize;
    let mut ignored = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for line in lines {
        let t = line.trim().trim_start_matches("[info] ").trim();
        if t.starts_with("Tests: succeeded") {
            passed = count_before(t, "succeeded,").or_else(|| {
                t.split("succeeded")
                    .nth(1)
                    .and_then(|r| super::diag::numbers(r).first().copied())
            });
            failed = t
                .split("failed")
                .nth(1)
                .and_then(|r| super::diag::numbers(r).first().copied())
                .unwrap_or(0);
            ignored = t
                .split("ignored")
                .nth(1)
                .and_then(|r| super::diag::numbers(r).first().copied())
                .unwrap_or(0);
        }
        if t.contains("*** FAILED ***") {
            failures.push(
                t.trim_start_matches("- ")
                    .replace("*** FAILED ***", "")
                    .trim()
                    .to_string(),
            );
        }
    }
    let passed = passed?;
    let mut head = format!("sbt test: {passed} passed");
    if failed > 0 {
        let _ = write!(head, ", {failed} failed");
    }
    if ignored > 0 {
        let _ = write!(head, ", {ignored} ignored");
    }
    let mut out = vec![head];
    for name in &failures {
        out.push(format!("  [FAIL] {name}"));
    }
    Some(join_trimmed(&out))
}
