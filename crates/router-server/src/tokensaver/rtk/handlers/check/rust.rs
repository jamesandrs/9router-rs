//! cargo build/check/clippy/test/nextest/install, adapted
//! from rtk-ai/rtk v1.4.0 `src/cmds/rust/cargo_cmd.rs`
//! (Apache-2.0). Upstream injects no flags; it detects a
//! user `--message-format=json`. Plain diagnostic blocks,
//! test aggregate, clippy grouping, and nextest summary are
//! byte-shaped upstream. Divergences (no tee store in-router,
//! never hide failures): failure/diagnostic blocks are not
//! capped at upstream `CAP_*` with a tee hint — every header
//! and location survives, bodies are line-capped with an
//! explicit marker; clippy rule ties sort by name (upstream
//! `HashMap` order); success needs a positive marker
//! (`Finished`/`Compiling`/summary) because stderr is
//! separate and appended verbatim by the shell.

use super::super::{Verdict, asks_help, truncate};
use super::diag::{cap_body, clean_lines, count_before, join_trimmed, numbers, transformed};
use std::collections::BTreeMap;

pub(super) fn handle(args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("cargo", Verdict::Passthrough);
    }
    let Some(sub_at) = subcommand_at(args) else {
        return ("cargo", Verdict::Unclaimed);
    };
    let sub = args[sub_at].as_str();
    let rest = &args[sub_at + 1..];
    if asks_help(rest) {
        return ("cargo", Verdict::Passthrough);
    }
    let lines = clean_lines(stdout);
    if lines.iter().all(|l| l.trim().is_empty()) {
        return ("cargo", Verdict::Passthrough);
    }
    let json = rest
        .iter()
        .any(|a| a.contains("message-format") && a.contains("json"))
        || lines
            .iter()
            .any(|l| l.trim_start().starts_with("{\"reason\""));
    let verdict = match sub {
        "build" | "check" => build(&lines, sub, json),
        "clippy" => {
            if json {
                build(&lines, "clippy", true)
            } else {
                clippy(&lines)
            }
        }
        "test" => test(&lines),
        "nextest" => nextest(&lines),
        "install" => install(&lines),
        _ => Verdict::Unclaimed,
    };
    (
        match sub {
            "build" => "cargo-build",
            "check" => "cargo-check",
            "clippy" => "cargo-clippy",
            "test" => "cargo-test",
            "nextest" => "cargo-nextest",
            _ => "cargo-install",
        },
        verdict,
    )
}

/// Canonical subcommand after `+toolchain` and cargo global
/// options; aliases/unknown prefixes stay unclaimed exactly
/// like upstream.
fn subcommand_at(args: &[String]) -> Option<usize> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "build" | "check" | "clippy" | "test" | "nextest" | "install" => return Some(i),
            "-C" | "--color" | "--config" | "-Z" => i += 2,
            "--frozen" | "--locked" | "--offline" | "-q" | "--quiet" | "-v" | "--verbose" => {
                i += 1;
            }
            _ if a.starts_with('+') && i == 0 => i += 1,
            _ if a.starts_with("--color=") || a.starts_with("--config=") => i += 1,
            _ => return None,
        }
    }
    None
}

fn is_progress(t: &str) -> bool {
    [
        "Compiling",
        "Checking",
        "Downloading",
        "Downloaded",
        "Locking",
        "Updating",
        "Blocking waiting for file lock",
    ]
    .iter()
    .any(|p| t.starts_with(p))
}

fn diag_blocks(lines: &[String]) -> (Vec<Vec<String>>, usize, usize, usize, Option<String>) {
    let mut blocks: Vec<Vec<String>> = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let (mut errors, mut warnings, mut compiled) = (0, 0, 0);
    let mut finished = None;
    for line in lines {
        let t = line.trim_start();
        if t.starts_with("Compiling") || t.starts_with("Checking") {
            compiled += 1;
            continue;
        }
        if t.starts_with("Finished") {
            finished = Some(t.to_string());
            continue;
        }
        if is_progress(t)
            || (t.starts_with("warning:") && t.contains("generated") && t.contains("warning"))
            || ((t.starts_with("error:") || t.starts_with("error["))
                && (t.contains("aborting due to") || t.contains("could not compile")))
        {
            continue;
        }
        let is_err = line.starts_with("error:") || line.starts_with("error[");
        let is_warn = line.starts_with("warning:") || line.starts_with("warning[");
        if is_err || is_warn {
            if !cur.is_empty() {
                blocks.push(std::mem::take(&mut cur));
            }
            if is_err {
                errors += 1;
            } else {
                warnings += 1;
            }
            cur.push(line.clone());
        } else if !cur.is_empty() {
            if line.trim().is_empty() && cur.len() > 3 {
                blocks.push(std::mem::take(&mut cur));
            } else if !line.trim().is_empty() {
                cur.push(line.clone());
            }
        }
    }
    if !cur.is_empty() {
        blocks.push(cur);
    }
    (blocks, errors, warnings, compiled, finished)
}

fn build(lines: &[String], label: &str, json: bool) -> Verdict {
    if json {
        return build_json(lines, label);
    }
    let (blocks, errors, warnings, compiled, finished) = diag_blocks(lines);
    if errors == 0 && warnings == 0 {
        // Positive marker required: empty/foreign stdout with
        // diagnostics in stderr must not read as success.
        if finished.is_none() && compiled == 0 {
            return Verdict::Passthrough;
        }
        let mut out = format!("cargo {label} ({compiled} crates compiled)");
        if let Some(f) = finished {
            out.push('\n');
            out.push_str(&f);
        }
        return transformed(out);
    }
    let mut out = vec![format!(
        "cargo {label}: {errors} errors, {warnings} warnings ({compiled} crates)"
    )];
    for blk in &blocks {
        out.push(String::new());
        out.extend(cap_body(blk, 15, ""));
    }
    transformed(join_trimmed(&out))
}

fn build_json(lines: &[String], label: &str) -> Verdict {
    let (mut errors, mut warnings) = (Vec::new(), Vec::new());
    let mut compiled = 0usize;
    for line in lines {
        let t = line.trim();
        if !t.starts_with('{') {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(t) else {
            continue;
        };
        match v.get("reason").and_then(|r| r.as_str()) {
            Some("compiler-artifact") => compiled += 1,
            Some("compiler-message") => {
                let msg = v.get("message");
                let level = msg.and_then(|m| m.get("level")).and_then(|l| l.as_str());
                let text = msg
                    .and_then(|m| m.get("rendered"))
                    .and_then(|r| r.as_str())
                    .map(|r| super::super::strip_ansi(r).trim_end().to_string())
                    .or_else(|| {
                        msg.and_then(|m| m.get("message"))
                            .and_then(|m| m.as_str())
                            .map(str::to_string)
                    });
                let Some(text) = text else { continue };
                if text.contains("aborting due to")
                    || text.contains("could not compile")
                    || (text.contains("generated") && text.contains("warning"))
                {
                    continue;
                }
                match level {
                    Some("error") => errors.push(text),
                    Some("warning") => warnings.push(text),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    if errors.is_empty() && warnings.is_empty() {
        if compiled == 0 {
            return Verdict::Passthrough;
        }
        return transformed(format!("cargo {label} ({compiled} crates compiled)"));
    }
    let mut out = vec![format!(
        "cargo {label}: {} errors, {} warnings ({compiled} crates)",
        errors.len(),
        warnings.len()
    )];
    for text in errors.iter().chain(warnings.iter()) {
        out.push(String::new());
        out.extend(cap_body(
            &text.lines().map(str::to_string).collect::<Vec<_>>(),
            15,
            "",
        ));
    }
    transformed(join_trimmed(&out))
}

fn clippy(lines: &[String]) -> Verdict {
    let (blocks, errors, warnings, compiled, finished) = diag_blocks(lines);
    if errors == 0 && warnings == 0 {
        if finished.is_none() && compiled == 0 {
            return Verdict::Passthrough;
        }
        return transformed("cargo clippy: No issues found".to_string());
    }
    let mut out = vec![format!(
        "cargo clippy: {errors} errors, {warnings} warnings"
    )];
    let error_blocks: Vec<&Vec<String>> = blocks
        .iter()
        .filter(|b| b[0].starts_with("error"))
        .collect();
    if !error_blocks.is_empty() {
        out.push(String::new());
        out.push("Errors:".to_string());
        for blk in &error_blocks {
            for l in blk.iter().take(15) {
                out.push(format!("  {}", truncate(l, 160)));
            }
            out.push(String::new());
        }
    }
    // Group every diagnostic by rule with all locations.
    let mut by_rule: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for blk in &blocks {
        let head = &blk[0];
        let rule = match (head.rfind('['), head.rfind(']')) {
            (Some(a), Some(b)) if b > a => head[a + 1..b].to_string(),
            _ => head
                .strip_prefix("warning: ")
                .or_else(|| head.strip_prefix("error: "))
                .unwrap_or(head)
                .to_string(),
        };
        let locs: Vec<String> = blk
            .iter()
            .filter_map(|l| l.trim_start().strip_prefix("--> ").map(str::to_string))
            .collect();
        by_rule.entry(rule).or_default().extend(locs);
    }
    let mut rules: Vec<(&String, &Vec<String>)> = by_rule.iter().collect();
    rules.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
    for (rule, locs) in rules {
        out.push(format!("  {rule} ({}x)", locs.len().max(1)));
        for loc in locs {
            out.push(format!("    {loc}"));
        }
    }
    transformed(join_trimmed(&out))
}

fn test(lines: &[String]) -> Verdict {
    let mut summaries: Vec<String> = Vec::new();
    let mut failures: Vec<Vec<String>> = Vec::new();
    let mut failed_names: Vec<String> = Vec::new();
    let mut in_failures = false;
    let mut cur: Vec<String> = Vec::new();
    let mut saw_harness = false;
    for line in lines {
        let t = line.trim();
        if t.starts_with("test result:") {
            in_failures = false;
            if !cur.is_empty() {
                failures.push(std::mem::take(&mut cur));
            }
            summaries.push(t.to_string());
            saw_harness = true;
            continue;
        }
        if t == "failures:" {
            in_failures = true;
            saw_harness = true;
            continue;
        }
        if t.starts_with("running ") && t.ends_with("tests") || t.starts_with("running 1 test") {
            saw_harness = true;
            continue;
        }
        if line.starts_with("test ") && t.ends_with("... FAILED") {
            failed_names.push(t.trim_end_matches("... FAILED").trim().to_string());
            saw_harness = true;
            continue;
        }
        if in_failures {
            if t.starts_with("---- ") && t.ends_with("----") {
                if !cur.is_empty() {
                    failures.push(std::mem::take(&mut cur));
                }
                cur.push(t.trim_matches('-').trim().to_string());
            } else if t.is_empty() {
                if !cur.is_empty() {
                    failures.push(std::mem::take(&mut cur));
                }
            } else if !cur.is_empty() {
                cur.push(line.clone());
            } else if !t.is_empty() {
                // Second `failures:` name list.
                failed_names.push(t.to_string());
            }
        }
    }
    if !cur.is_empty() {
        failures.push(cur);
    }
    if summaries.is_empty() {
        // Compile errors in a merged blob: build-shaped.
        let (blocks, errors, warnings, ..) = diag_blocks(lines);
        if errors > 0 || warnings > 0 {
            let mut out = vec![format!("cargo test: {errors} errors, {warnings} warnings")];
            for blk in &blocks {
                out.push(String::new());
                out.extend(cap_body(blk, 15, ""));
            }
            return transformed(join_trimmed(&out));
        }
        return Verdict::Passthrough;
    }
    let _ = saw_harness;
    // All-ok aggregate, byte-shaped upstream.
    test_render(&summaries, &failures, failed_names)
}

fn test_render(
    summaries: &[String],
    failures: &[Vec<String>],
    mut failed_names: Vec<String>,
) -> Verdict {
    let all_ok = summaries.iter().all(|s| s.starts_with("test result: ok."));
    if all_ok && failures.is_empty() && failed_names.is_empty() {
        let (mut passed, mut ignored, mut filtered, mut dur) = (0, 0, 0, 0.0f64);
        let mut has_dur = true;
        for s in summaries {
            passed += count_before(s, "passed").unwrap_or(0);
            ignored += count_before(s, "ignored").unwrap_or(0);
            filtered += count_before(s, "filtered").unwrap_or(0);
            match s
                .rsplit("finished in ")
                .next()
                .and_then(|d| d.trim_end_matches('s').parse::<f64>().ok())
            {
                Some(d) if s.contains("finished in ") => dur += d,
                _ => has_dur = false,
            }
        }
        let mut parts = vec![format!("{passed} passed")];
        if ignored > 0 {
            parts.push(format!("{ignored} ignored"));
        }
        if filtered > 0 {
            parts.push(format!("{filtered} filtered out"));
        }
        let suites = summaries.len();
        let suite_text = if suites == 1 {
            "1 suite".to_string()
        } else {
            format!("{suites} suites")
        };
        let counts = parts.join(", ");
        return transformed(if has_dur {
            format!("cargo test: {counts} ({suite_text}, {dur:.2}s)")
        } else {
            format!("cargo test: {counts} ({suite_text})")
        });
    }
    let mut out: Vec<String> = Vec::new();
    if !failures.is_empty() {
        out.push(format!("FAILURES ({}):", failures.len()));
        for (i, blk) in failures.iter().enumerate() {
            out.push(format!("{}. {}", i + 1, blk[0]));
            let body: Vec<String> = blk[1..]
                .iter()
                .filter(|l| {
                    let t = l.trim();
                    t.starts_with("thread '")
                        || t.contains("panicked")
                        || t.starts_with("assertion")
                        || t.contains("left:")
                        || t.contains("right:")
                        || t.starts_with("note:")
                        || super::diag::parse_diag(t).is_some()
                })
                .cloned()
                .collect();
            let shown = if body.is_empty() {
                blk[1..].to_vec()
            } else {
                body
            };
            out.extend(cap_body(&shown, 8, "   "));
        }
        out.push(String::new());
    } else if !failed_names.is_empty() {
        failed_names.sort();
        failed_names.dedup();
        out.push(format!("FAILURES ({}):", failed_names.len()));
        for (i, n) in failed_names.iter().enumerate() {
            out.push(format!("{}. {n}", i + 1));
        }
        out.push(String::new());
    }
    out.extend(summaries.iter().cloned());
    transformed(join_trimmed(&out))
}

fn nextest(lines: &[String]) -> Verdict {
    let mut summary: Option<String> = None;
    let mut binaries = 0usize;
    let mut failures: Vec<(String, Vec<String>)> = Vec::new();
    let mut cur: Option<(String, Vec<String>)> = None;
    let mut cancelling = false;
    for line in lines {
        let t = line.trim();
        if t.starts_with("Starting") {
            if let Some(at) = t.find("across ") {
                binaries = numbers(&t[at..]).first().copied().unwrap_or(0);
            }
            continue;
        }
        if t.starts_with("Summary") {
            summary = Some(t.to_string());
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            break; // post-summary recap dropped upstream
        }
        if t.starts_with("Cancelling") || t.starts_with("Canceling") {
            cancelling = true;
            continue;
        }
        let status = t.strip_prefix("TRY ").map_or_else(
            || t.split_whitespace().next().unwrap_or(""),
            |r| r.split_whitespace().nth(1).unwrap_or(""),
        );
        if matches!(status, "FAIL" | "TIMEOUT" | "TMT") {
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            cur = Some((t.to_string(), Vec::new()));
        } else if status == "PASS" {
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            // Retry pass removes earlier failure of same test:
            // name is the token after the bracketed timing.
            let name = t.split_whitespace().last().unwrap_or("");
            failures.retain(|(h, _)| !h.ends_with(name));
        } else if let Some((_, body)) = &mut cur
            && !t.is_empty()
            && !is_progress(t)
            && !t.starts_with("Nextest run ID")
        {
            body.push(line.clone());
        }
    }
    if let Some(f) = cur.take() {
        failures.push(f);
    }
    // Dedup retries: last failing attempt per header name.
    let mut deduped: Vec<(String, Vec<String>)> = Vec::new();
    for f in failures {
        let name = f.0.split_whitespace().last().unwrap_or("").to_string();
        deduped.retain(|(h, _)| h.split_whitespace().last() != Some(name.as_str()));
        deduped.push(f);
    }
    let Some(summary) = summary else {
        return Verdict::Passthrough;
    };
    nextest_render(&summary, binaries, &deduped, cancelling)
}

fn nextest_render(
    summary: &str,
    binaries: usize,
    deduped: &[(String, Vec<String>)],
    cancelling: bool,
) -> Verdict {
    let passed = count_before(summary, "passed").unwrap_or(0);
    let failed = count_before(summary, "failed").unwrap_or(0);
    let exec_failed = count_before(summary, "exec").unwrap_or(0);
    let timed_out = summary
        .split("timed out")
        .next()
        .and_then(|p| numbers(p).last().copied())
        .filter(|_| summary.contains("timed out"))
        .unwrap_or(0);
    let skipped = count_before(summary, "skipped").unwrap_or(0);
    let duration = summary
        .strip_prefix("Summary [")
        .and_then(|r| r.split(']').next())
        .unwrap_or("")
        .trim()
        .to_string();
    let mut parts = vec![format!("{passed} passed")];
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if exec_failed > 0 {
        parts.push(format!("{exec_failed} exec failed"));
    }
    if timed_out > 0 {
        parts.push(format!("{timed_out} timed out"));
    }
    if skipped > 0 {
        parts.push(format!("{skipped} skipped"));
    }
    let meta = match binaries.cmp(&1) {
        std::cmp::Ordering::Greater => format!("{binaries} binaries, {duration}"),
        std::cmp::Ordering::Equal => format!("1 binary, {duration}"),
        std::cmp::Ordering::Less => duration.clone(),
    };
    let mut out: Vec<String> = Vec::new();
    for (head, body) in deduped {
        out.push(head.clone());
        out.extend(cap_body(body, 12, "  "));
    }
    if cancelling && !deduped.is_empty() {
        out.push("Cancelling due to test failure".to_string());
    }
    out.push(format!("cargo nextest: {} ({meta})", parts.join(", ")));
    transformed(join_trimmed(&out))
}

fn install(lines: &[String]) -> Verdict {
    for line in lines {
        let t = line.trim();
        if t.contains("already installed") {
            let info = t
                .split('`')
                .nth(1)
                .unwrap_or(t)
                .trim()
                .trim_end_matches(',')
                .to_string();
            return transformed(format!("cargo install: {info} already installed"));
        }
    }
    let (blocks, errors, warnings, compiled, finished) = diag_blocks(lines);
    let installed = lines.iter().find(|l| {
        let t = l.trim_start();
        t.starts_with("Installed package") || t.starts_with("Replaced package")
    });
    if errors == 0 && warnings == 0 && installed.is_none() && finished.is_none() {
        return Verdict::Passthrough;
    }
    if errors > 0 {
        let mut out = vec![format!(
            "cargo install: {errors} errors, {compiled} deps compiled"
        )];
        for blk in &blocks {
            out.push(String::new());
            out.extend(cap_body(blk, 15, ""));
        }
        return transformed(join_trimmed(&out));
    }
    let info = installed
        .and_then(|l| l.split('`').nth(1))
        .unwrap_or("package");
    let mut out = vec![format!("cargo install ({info}, {compiled} deps compiled)")];
    for blk in &blocks {
        out.extend(cap_body(blk, 4, "  "));
    }
    transformed(join_trimmed(&out))
}
