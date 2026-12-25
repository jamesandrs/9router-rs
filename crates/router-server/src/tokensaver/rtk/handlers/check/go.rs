//! go test/build/vet + golangci-lint, adapted from
//! rtk-ai/rtk v1.4.0 `src/cmds/go/{go,golangci}_cmd.rs`
//! (Apache-2.0). Upstream injects `go test -json` and
//! golangci `--out-format=json`/`--output.json.path`:
//! those shaped inputs replay byte-shaped here. Plain
//! output (no injection possible in-router) is semantic:
//! failures + package/summary lines exact, pass noise
//! dropped, no counts invented that plain output does not
//! carry, no success synthesized from silence (diagnostics
//! may be in stderr, appended verbatim by the shell).

use super::super::{Verdict, asks_help, truncate};
use super::diag::{
    Diag, cap_body, clean_lines, group_diags, join_trimmed, parse_diag, transformed,
};
use std::collections::BTreeSet;

pub(super) fn handle_go(args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("go", Verdict::Passthrough);
    }
    let lines = clean_lines(stdout);
    match args.first().map(String::as_str) {
        Some("test") => ("go-test", go_test(&lines)),
        Some("build") => ("go-build", go_build(&lines, "Go build")),
        Some("vet") => ("go-vet", go_vet(&lines)),
        Some("tool") if args.get(1).map(String::as_str) == Some("golangci-lint") => {
            ("golangci-lint", golangci(&lines))
        }
        _ => ("go", Verdict::Unclaimed),
    }
}

pub(super) fn handle_golangci(args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("golangci-lint", Verdict::Passthrough);
    }
    match args.first().map(String::as_str) {
        Some("run") | None => ("golangci-lint", golangci(&clean_lines(stdout))),
        _ => ("golangci-lint", Verdict::Unclaimed),
    }
}

fn go_test(lines: &[String]) -> Verdict {
    if lines
        .iter()
        .any(|l| l.trim_start().starts_with("{\"Time\"") || l.contains("\"Action\""))
    {
        return go_test_json(lines);
    }
    let mut failures: Vec<(String, Vec<String>)> = Vec::new();
    let mut cur: Option<(String, Vec<String>)> = None;
    let mut packages: Vec<String> = Vec::new();
    let mut panic_lines: Vec<String> = Vec::new();
    let mut pending_detail: Vec<String> = Vec::new();
    let mut in_panic = false;
    for line in lines {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("--- FAIL:") {
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            // Plain go test prints detail BEFORE --- FAIL.
            cur = Some((rest.trim().to_string(), std::mem::take(&mut pending_detail)));
            in_panic = false;
        } else if t.starts_with("--- PASS:")
            || t.starts_with("--- SKIP:")
            || t.starts_with("=== RUN")
            || t.starts_with("=== PAUSE")
            || t.starts_with("=== CONT")
            || t.starts_with("=== NAME")
        {
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            pending_detail.clear();
            in_panic = false;
        } else if t.starts_with("panic:") || t.starts_with("FAIL") && t.contains('[') {
            in_panic = true;
            panic_lines.push(t.to_string());
        } else if t.starts_with("ok ")
            || t.starts_with("ok\t")
            || t == "FAIL"
            || t.starts_with("FAIL\t")
            || t.starts_with("FAIL ")
            || t.contains("[no test files]")
            || t.contains("[build failed]")
            || t.starts_with("coverage:")
            || t == "PASS"
        {
            if let Some(f) = cur.take() {
                failures.push(f);
            }
            in_panic = false;
            if t != "PASS" {
                packages.push(t.to_string());
            }
        } else if in_panic {
            if panic_lines.len() < 12 && !t.is_empty() {
                panic_lines.push(truncate(t, 200));
            }
        } else if let Some((_, body)) = &mut cur {
            if !t.is_empty() {
                body.push(line.clone());
            }
        } else if !t.is_empty() && parse_diag(t).is_some() {
            pending_detail.push(line.clone());
        }
    }
    if let Some(f) = cur.take() {
        failures.push(f);
    }
    go_test_render(&failures, &packages, &panic_lines)
}

fn go_test_render(
    failures: &[(String, Vec<String>)],
    packages: &[String],
    panic_lines: &[String],
) -> Verdict {
    if failures.is_empty() && packages.is_empty() && panic_lines.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out: Vec<String> = Vec::new();
    if !failures.is_empty() {
        out.push(format!("Go test: {} failed", failures.len()));
        for (name, body) in failures {
            out.push(format!("  [FAIL] {name}"));
            let detail: Vec<String> = body
                .iter()
                .filter(|l| {
                    let t = l.trim();
                    parse_diag(t).is_some()
                        || [
                            "panic:",
                            "error:",
                            "expected",
                            "got",
                            "want",
                            "actual",
                            "assert",
                            "mismatch",
                            "unexpected",
                            "fatal",
                        ]
                        .iter()
                        .any(|k| t.to_ascii_lowercase().contains(k))
                })
                .cloned()
                .collect();
            let shown = if detail.is_empty() {
                body.clone()
            } else {
                detail
            };
            out.extend(cap_body(&shown, 5, "     "));
        }
    }
    out.extend(panic_lines.iter().cloned());
    out.extend(packages.iter().cloned());
    transformed(join_trimmed(&out))
}

fn go_test_json(lines: &[String]) -> Verdict {
    let (mut passed, mut failed, mut skipped) = (0usize, 0usize, 0usize);
    let mut packages: BTreeSet<String> = BTreeSet::new();
    let mut failures: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut outputs: Vec<(String, String, String)> = Vec::new();
    for line in lines {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        let action = v.get("Action").and_then(|a| a.as_str()).unwrap_or("");
        let pkg = v.get("Package").and_then(|p| p.as_str()).unwrap_or("");
        let test = v.get("Test").and_then(|t| t.as_str()).unwrap_or("");
        if !pkg.is_empty() {
            packages.insert(pkg.to_string());
        }
        match action {
            "pass" if !test.is_empty() => passed += 1,
            "skip" if !test.is_empty() => skipped += 1,
            "fail" if !test.is_empty() => {
                failed += 1;
                let detail: Vec<String> = outputs
                    .iter()
                    .filter(|(p, t, _)| p == pkg && t == test)
                    .map(|(_, _, o)| o.clone())
                    .filter(|o| {
                        let t = o.trim();
                        !t.starts_with("=== RUN") && !t.starts_with("--- FAIL")
                    })
                    .collect();
                failures.push((pkg.to_string(), test.to_string(), detail));
            }
            "output" => {
                if let Some(o) = v.get("Output").and_then(|o| o.as_str()) {
                    outputs.push((pkg.to_string(), test.to_string(), o.trim_end().to_string()));
                }
            }
            _ => {}
        }
    }
    if passed == 0 && failed == 0 && skipped == 0 {
        return Verdict::Passthrough;
    }
    if failed == 0 {
        return transformed(format!(
            "Go test: {passed} passed in {} packages",
            packages.len()
        ));
    }
    let mut header = format!(
        "Go test: {passed} passed, {failed} failed in {} packages",
        packages.len()
    );
    if skipped > 0 {
        header = format!(
            "Go test: {passed} passed, {failed} failed, {skipped} skipped in {} packages",
            packages.len()
        );
    }
    let mut out = vec![header];
    for (pkg, test, detail) in &failures {
        let short = pkg.rsplit('/').next().unwrap_or(pkg);
        out.push(format!("{short} [FAIL] {test}"));
        out.extend(cap_body(detail, 5, "     "));
    }
    transformed(join_trimmed(&out))
}

fn go_build(lines: &[String], label: &str) -> Verdict {
    let errors: Vec<String> = lines
        .iter()
        .map(|l| l.trim().to_string())
        .filter(|t| {
            !t.is_empty()
                && !t.starts_with('#')
                && !t.starts_with("go: downloading")
                && !t.starts_with("go: finding")
                && (parse_diag(t).is_some()
                    || t.starts_with("undefined:")
                    || t.contains("import cycle")
                    || t.contains("build constraints exclude")
                    || t.contains("no required module")
                    || t.contains("cannot find package"))
        })
        .collect();
    if errors.is_empty() {
        return Verdict::Passthrough;
    }
    let mut out = vec![format!("{label}: {} errors", errors.len())];
    for (i, e) in errors.iter().enumerate() {
        out.push(format!("{}. {}", i + 1, truncate(e, 200)));
    }
    transformed(join_trimmed(&out))
}

fn go_vet(lines: &[String]) -> Verdict {
    let issues: Vec<String> = lines
        .iter()
        .map(|l| l.trim().to_string())
        .filter(|t| t.contains(".go:") && parse_diag(t).is_some())
        .collect();
    if issues.is_empty() {
        if lines.iter().any(|l| l.contains("no issues")) {
            return transformed("Go vet: No issues found".to_string());
        }
        return Verdict::Passthrough;
    }
    let mut out = vec![format!("Go vet: {} issues", issues.len())];
    for (i, e) in issues.iter().enumerate() {
        out.push(format!("{}. {}", i + 1, truncate(e, 200)));
    }
    transformed(join_trimmed(&out))
}

fn golangci(lines: &[String]) -> Verdict {
    // Shaped JSON (user passed the reporter flag upstream
    // would inject): upstream grouped format.
    for line in lines {
        let t = line.trim();
        if t.starts_with('{')
            && t.contains("\"Issues\"")
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(t)
        {
            return golangci_json(&v);
        }
    }
    if lines
        .iter()
        .any(|l| l.contains("0 issues") || l.to_ascii_lowercase().contains("no issues found"))
    {
        return transformed("golangci-lint: No issues found".to_string());
    }
    let diags: Vec<Diag> = lines.iter().filter_map(|l| parse_diag(l)).collect();
    if diags.is_empty() {
        return Verdict::Passthrough;
    }
    let files: BTreeSet<&str> = diags
        .iter()
        .map(|d| d.location.rsplit(':').nth(2).unwrap_or(&d.location))
        .collect();
    transformed(group_diags(
        &format!(
            "golangci-lint: {} issues in {} files",
            diags.len(),
            files.len()
        ),
        &diags,
    ))
}

fn golangci_json(v: &serde_json::Value) -> Verdict {
    let Some(issues) = v.get("Issues").and_then(|i| i.as_array()) else {
        return Verdict::Passthrough;
    };
    if issues.is_empty() {
        return transformed("golangci-lint: No issues found".to_string());
    }
    let diags: Vec<Diag> = issues
        .iter()
        .filter_map(|issue| {
            let pos = issue.get("Pos")?;
            let file = pos.get("Filename")?.as_str()?;
            let line = pos.get("Line")?.as_u64()?;
            let col = pos
                .get("Column")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0);
            let linter = issue
                .get("FromLinter")
                .and_then(|l| l.as_str())
                .unwrap_or("lint");
            let text = issue.get("Text").and_then(|t| t.as_str()).unwrap_or("");
            let source = issue
                .get("SourceLines")
                .and_then(|s| s.as_array())
                .and_then(|a| a.first())
                .and_then(|s| s.as_str())
                .map_or_default(|s| format!(" → {}", truncate(s.trim(), 80)));
            Some(Diag {
                location: format!("{file}:{line}:{col}{source}"),
                message: format!("{text} ({linter})"),
            })
        })
        .collect();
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
    transformed(group_diags(
        &format!(
            "golangci-lint: {} issues in {} files",
            diags.len(),
            files.len()
        ),
        &diags,
    ))
}
