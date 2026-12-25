//! Package managers: npm/npx/bunx, pnpm, yarn, bun, deno,
//! pip/pip3, uv. Adapted from pin `src/cmds/js/{npm,pnpm,
//! bun,deno}_cmd.rs` + `src/cmds/python/{pip,uv}_cmd.rs`.
//! Byte-shaped: npm line filter, pnpm install/failure,
//! bun pkg/pm-ls, deno lint/check, pip JSON list/outdated,
//! pnpm JSON list/outdated. Semantic: plain pnpm/pip
//! tables (upstream injects `--json`/`--format=json`),
//! yarn (no upstream handler; npm-shaped filter), pip
//! install, uv run without exit code (error-shaped output
//! takes the diagnostics branch, else 50-line/500-char
//! cap). Empty-to-`ok` only where output is non-empty
//! noise; truly empty stdout stays empty (no exit code
//! in-router, never synthesize success from nothing).

use super::super::{Verdict, asks_help, strip_ansi, truncate};
use super::{clean_lines, join_overflow, join_trimmed};
use serde_json::Value;

pub(super) fn handle(prog: &str, args: &[String], out: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("package", Verdict::Passthrough);
    }
    match prog {
        "npm" => ("npm", npm_filter(out)),
        "npx" | "bunx" => ("npx", npx(args, out)),
        "pnpm" => ("pnpm", pnpm(args, out)),
        "yarn" => ("yarn", yarn(args, out)),
        "bun" => ("bun", bun(args, out)),
        "deno" => ("deno", deno(args, out)),
        "pip" | "pip3" => ("pip", pip(args, out)),
        "uv" => ("uv", uv(args, out)),
        _ => ("package", Verdict::Unclaimed),
    }
}

fn done(body: String) -> Verdict {
    if body.trim().is_empty() {
        Verdict::Passthrough
    } else {
        Verdict::Transformed(body)
    }
}

/// Upstream `filter_npm_output`, exact: drop `> pkg@ver`
/// banner lines, `npm WARN`/`npm notice`, spinner glyphs,
/// short `...` lines, blanks; empty result is `ok`
/// (only when there was output to filter).
fn npm_filter(out: &str) -> Verdict {
    if out.trim().is_empty() {
        return Verdict::Passthrough;
    }
    let kept: Vec<String> = clean_lines(out)
        .into_iter()
        .filter(|line| {
            let t = line.trim_start();
            !(line.starts_with('>') && line.contains('@')
                || t.starts_with("npm WARN")
                || t.starts_with("npm notice")
                || line.contains('⸩')
                || line.contains('⸨')
                || (line.contains("...") && line.len() < 10)
                || line.trim().is_empty())
        })
        .collect();
    if kept.is_empty() {
        Verdict::Transformed("ok".to_string())
    } else {
        Verdict::Transformed(kept.join("\n"))
    }
}

/// npx/bunx tool routing upstream: tsc/eslint/prisma/
/// next/prettier/playwright delegate to check families;
/// in-router those shapes keep diagnostics + summary
/// lines, everything else takes the npm filter.
fn npx(args: &[String], out: &str) -> Verdict {
    let tool = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .map_or("", |a| a.rsplit('/').next().unwrap_or(a));
    if matches!(
        tool,
        "tsc" | "eslint" | "prisma" | "next" | "prettier" | "playwright" | "vitest" | "jest"
    ) {
        return diag_summary(out);
    }
    npm_filter(out)
}

/// Keep error/warning/failure/summary lines, drop pass
/// noise. Shared by delegated tools and deno test.
pub(super) fn diag_summary(out: &str) -> Verdict {
    let lines = clean_lines(out);
    let kept: Vec<String> = lines
        .iter()
        .filter(|line| {
            let l = line.to_ascii_lowercase();
            l.contains("error")
                || l.contains("warning")
                || l.contains("failed")
                || l.contains("fail ")
                || l.contains("passed")
                || l.contains("tests")
                || l.contains("problem")
                || line.contains(": error")
                || line.trim_start().starts_with("at ")
        })
        .cloned()
        .collect();
    if kept.is_empty() || kept.len() == lines.iter().filter(|l| !l.trim().is_empty()).count() {
        return done(join_trimmed(&lines));
    }
    done(kept.join("\n"))
}

fn pnpm(args: &[String], out: &str) -> Verdict {
    // Skip pnpm globals (-r/-w/-F <v>/--filter[=v]).
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-r" | "-w" | "--recursive" | "--workspace-root" => i += 1,
            "-F" | "--filter" => i += 2,
            a if a.starts_with("--filter=") => i += 1,
            _ => break,
        }
    }
    let sub = args.get(i).map_or("", String::as_str);
    match sub {
        "list" | "ls" => pnpm_list(out),
        "outdated" => pnpm_outdated(out),
        "install" | "i" | "add" | "remove" | "update" | "up" => pnpm_install(out),
        "typecheck" => diag_summary(out),
        "exec" | "run" | "run-script" | "dlx" => npm_filter(out),
        _ => Verdict::Unclaimed,
    }
}

/// Upstream JSON tier exact; plain text tier semantic
/// (tree rows carry name@version in plain output).
fn pnpm_list(out: &str) -> Verdict {
    let mut prod: Vec<String> = Vec::new();
    let mut dev: Vec<String> = Vec::new();
    if let Ok(Value::Array(roots)) = serde_json::from_str::<Value>(out.trim()) {
        fn collect(
            node: &Value,
            fallback_name: Option<&str>,
            is_dev: bool,
            prod: &mut Vec<String>,
            dev: &mut Vec<String>,
        ) {
            if let Some(ver) = node["version"].as_str()
                && let Some(name) = node["name"].as_str().or(fallback_name)
            {
                let entry = format!("{name} {ver}");
                if is_dev {
                    dev.push(entry);
                } else {
                    prod.push(entry);
                }
            }
            for (key, child_dev) in [("dependencies", is_dev), ("devDependencies", true)] {
                if let Some(deps) = node[key].as_object() {
                    let mut names: Vec<&String> = deps.keys().collect();
                    names.sort();
                    for name in names {
                        collect(&deps[name], Some(name), child_dev, prod, dev);
                    }
                }
            }
        }
        for root in &roots {
            collect(root, None, false, &mut prod, &mut dev);
        }
    } else {
        let mut is_dev = false;
        for line in clean_lines(out) {
            let t = line.trim();
            if t.starts_with("devDependencies") {
                is_dev = true;
                continue;
            }
            if t.starts_with("dependencies") {
                is_dev = false;
                continue;
            }
            if t.is_empty() || t.starts_with("Legend:") || t.starts_with("Lockfile") {
                continue;
            }
            let token = t
                .trim_start_matches(['│', '├', '└', '─', ' '])
                .split_whitespace()
                .next()
                .unwrap_or("");
            if let Some((name, ver)) = token.rsplit_once('@')
                && !name.is_empty()
                && ver.chars().next().is_some_and(|c| c.is_ascii_digit())
            {
                let entry = format!("{name} {ver}");
                if is_dev {
                    dev.push(entry);
                } else {
                    prod.push(entry);
                }
            }
        }
    }
    if prod.is_empty() && dev.is_empty() {
        return Verdict::Unclaimed;
    }
    let total = prod.len() + dev.len();
    let mut lines = vec![format!(
        "{total} packages ({} prod / {} dev)",
        prod.len(),
        dev.len()
    )];
    for (label, items) in [("[prod]", &prod), ("[dev]", &dev)] {
        if items.is_empty() {
            continue;
        }
        lines.push(label.to_string());
        for item in items.iter().take(20) {
            lines.push(format!("  {item}"));
        }
        if items.len() > 20 {
            lines.push(format!("  … +{} more", items.len() - 20));
        }
    }
    done(lines.join("\n"))
}

fn pnpm_outdated(out: &str) -> Verdict {
    let mut rows: Vec<(String, String, String)> = Vec::new();
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(out.trim()) {
        let mut names: Vec<&String> = map.keys().collect();
        names.sort();
        for name in names {
            let cur = map[name]["current"].as_str().unwrap_or("?");
            let latest = map[name]["latest"].as_str().unwrap_or("?");
            rows.push((name.clone(), cur.to_string(), latest.to_string()));
        }
    } else {
        for line in clean_lines(out) {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 4
                && parts[1].chars().next().is_some_and(|c| c.is_ascii_digit())
                && !line.contains('│')
            {
                rows.push((
                    parts[0].to_string(),
                    parts[1].to_string(),
                    parts[3].to_string(),
                ));
            }
        }
    }
    if rows.is_empty() {
        return if out.trim().is_empty() || out.trim() == "{}" {
            Verdict::Transformed("All packages up-to-date".to_string())
        } else {
            Verdict::Unclaimed
        };
    }
    let outdated: Vec<_> = rows.iter().filter(|(_, c, l)| c != l).collect();
    if outdated.is_empty() {
        return Verdict::Transformed("All packages up-to-date".to_string());
    }
    let mut lines = vec![format!(
        "{} outdated packages (of {})",
        outdated.len(),
        rows.len()
    )];
    for (name, cur, latest) in outdated.iter().take(10) {
        lines.push(format!("{name}: {cur} → {latest}"));
    }
    if outdated.len() > 10 {
        lines.push(format!("... +{} more", outdated.len() - 10));
    }
    done(lines.join("\n"))
}

/// Success filter exact; failure-shaped output (ERR_)
/// takes the failure filter (drop progress + update
/// frame), since no exit code is available in-router.
fn pnpm_install(out: &str) -> Verdict {
    if out.trim().is_empty() {
        return Verdict::Passthrough;
    }
    let lines = clean_lines(out);
    if lines
        .iter()
        .any(|l| l.contains("ERR_PNPM") || l.contains("ERR!"))
    {
        let mut kept: Vec<String> = Vec::new();
        let mut in_frame = false;
        let frame_is_update = lines.iter().any(|l| l.contains("Update available"));
        for line in &lines {
            if line.contains("Progress") && line.contains('%') {
                continue;
            }
            if frame_is_update && line.trim_start().starts_with('╭') {
                in_frame = true;
                continue;
            }
            if in_frame {
                if line.trim_start().starts_with('╰') {
                    in_frame = false;
                }
                continue;
            }
            if !line.trim().is_empty() || !kept.last().is_some_and(|l: &String| l.is_empty()) {
                kept.push(line.clone());
            }
        }
        return done(join_trimmed(&kept));
    }
    let kept: Vec<String> = lines
        .into_iter()
        .filter_map(|line| {
            if line.contains("Progress") || line.contains('│') || line.contains('%') {
                return None;
            }
            if line.contains("ERR") || line.contains("error") || line.contains("ERROR") {
                return Some(line);
            }
            let t = line.trim();
            if t.contains("packages in") || t.contains("dependencies") {
                return Some(t.to_string());
            }
            if line.starts_with('+') || line.starts_with('-') {
                return Some(t.to_string());
            }
            None
        })
        .collect();
    if kept.is_empty() {
        Verdict::Transformed("ok".to_string())
    } else {
        done(kept.join("\n"))
    }
}

/// No upstream yarn handler; npm-shaped semantic filter
/// plus yarn classic noise (`[1/4] Resolving...`).
fn yarn(args: &[String], out: &str) -> Verdict {
    match args.first().map_or("", String::as_str) {
        "install" | "add" | "remove" | "upgrade" | "list" | "outdated" | "run" | "" => {
            if out.trim().is_empty() {
                return Verdict::Passthrough;
            }
            let kept: Vec<String> = clean_lines(out)
                .into_iter()
                .filter(|line| {
                    let t = line.trim();
                    !(t.is_empty()
                        || t.starts_with("yarn ")
                        || t.starts_with("info ")
                        || t.starts_with("warning ")
                        || (t.starts_with('[') && t.contains("] ")))
                })
                .collect();
            if kept.is_empty() {
                Verdict::Transformed("ok".to_string())
            } else {
                done(kept.join("\n"))
            }
        }
        _ => Verdict::Unclaimed,
    }
}

fn bun(args: &[String], out: &str) -> Verdict {
    match args.first().map_or("", String::as_str) {
        "install" | "add" | "remove" => {
            if out.trim().is_empty() {
                return Verdict::Passthrough;
            }
            let kept: Vec<String> = clean_lines(out)
                .into_iter()
                .filter(|line| {
                    let t = line.trim();
                    !(t.is_empty()
                        || t == "Resolving dependencies"
                        || t.starts_with("Resolved, downloaded")
                        || ((t.starts_with("bun install v")
                            || t.starts_with("bun add v")
                            || t.starts_with("bun remove v"))
                            && t.split_whitespace().count() <= 4))
                })
                .collect();
            if kept.is_empty() {
                Verdict::Transformed("ok".to_string())
            } else {
                done(kept.join("\n"))
            }
        }
        "pm" if args.get(1).map(String::as_str) == Some("ls") => bun_pm_ls(out),
        "x" => npx(&args[1..], out),
        "test" => diag_summary(out),
        _ => Verdict::Unclaimed,
    }
}

/// Upstream `bun pm ls`: JSON map or tree, sorted dedup,
/// `{n} deps` header, no cap.
fn bun_pm_ls(out: &str) -> Verdict {
    let mut deps: Vec<String> = Vec::new();
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(out.trim()) {
        for (name, node) in &map {
            if let Some(ver) = node["version"].as_str() {
                deps.push(format!("{name}@{ver}"));
            }
        }
    }
    if deps.is_empty() {
        for line in clean_lines(out) {
            let t = line.trim_start();
            if t.starts_with(['├', '└', '│']) {
                let entry = t
                    .trim_start_matches(['├', '└', '│', '─', ' '])
                    .trim_end()
                    .to_string();
                if !entry.is_empty() {
                    deps.push(entry);
                }
            }
        }
    }
    if deps.is_empty() {
        return Verdict::Unclaimed;
    }
    deps.sort();
    deps.dedup();
    done(format!("{} deps\n{}", deps.len(), deps.join("\n")))
}

fn deno(args: &[String], out: &str) -> Verdict {
    match args.first().map_or("", String::as_str) {
        "lint" | "check" => {
            if args
                .iter()
                .any(|a| a == "--watch" || a.starts_with("--watch="))
            {
                return Verdict::Passthrough;
            }
            if out.trim().is_empty() {
                return Verdict::Passthrough;
            }
            let kept: Vec<String> = clean_lines(out)
                .into_iter()
                .filter(|line| {
                    let t = line.trim();
                    !t.is_empty() && !t.starts_with("Download ")
                })
                .collect();
            if kept.is_empty() {
                Verdict::Transformed("ok".to_string())
            } else {
                done(kept.join("\n"))
            }
        }
        "test" => diag_summary(out),
        _ => Verdict::Unclaimed,
    }
}

fn pip(args: &[String], out: &str) -> Verdict {
    let sub = args.first().map_or("", String::as_str);
    let outdated_flag = args.iter().any(|a| a == "--outdated" || a == "-o");
    match sub {
        "list" if outdated_flag => pip_outdated(out),
        "list" => pip_list(out),
        "outdated" => pip_outdated(out),
        "install" | "uninstall" => pip_install(out),
        "show" => pip_show(out),
        _ => Verdict::Unclaimed,
    }
}

/// JSON tier byte-shaped upstream (letter groups, cap
/// 50/letter); plain table semantic (name/version cols).
fn pip_list(out: &str) -> Verdict {
    let mut pkgs: Vec<(String, String)> = Vec::new();
    if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(out.trim()) {
        for item in &items {
            if let (Some(name), Some(ver)) = (item["name"].as_str(), item["version"].as_str()) {
                pkgs.push((name.to_string(), ver.to_string()));
            }
        }
        if items.is_empty() {
            return Verdict::Transformed("pip list: No packages installed".to_string());
        }
    } else {
        for line in clean_lines(out) {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 2
                && parts[0] != "Package"
                && !parts[0].starts_with('-')
                && parts[1].chars().next().is_some_and(|c| c.is_ascii_digit())
            {
                pkgs.push((parts[0].to_string(), parts[1].to_string()));
            }
        }
    }
    if pkgs.is_empty() {
        return Verdict::Unclaimed;
    }
    let mut lines = vec![format!("pip list: {} packages", pkgs.len())];
    let mut letters: Vec<char> = pkgs
        .iter()
        .filter_map(|(n, _)| n.chars().next().map(|c| c.to_ascii_uppercase()))
        .collect();
    letters.sort_unstable();
    letters.dedup();
    for letter in letters {
        let group: Vec<_> = pkgs
            .iter()
            .filter(|(n, _)| {
                n.chars()
                    .next()
                    .is_some_and(|c| c.to_ascii_uppercase() == letter)
            })
            .collect();
        lines.push(String::new());
        lines.push(format!("[{letter}]"));
        for (name, ver) in group.iter().take(50) {
            lines.push(format!("  {name} ({ver})"));
        }
        if group.len() > 50 {
            lines.push(format!("  ... +{} more", group.len() - 50));
        }
    }
    done(lines.join("\n"))
}

fn pip_outdated(out: &str) -> Verdict {
    let mut rows: Vec<(String, String, String)> = Vec::new();
    if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(out.trim()) {
        if items.is_empty() {
            return Verdict::Transformed("pip outdated: All packages up to date".to_string());
        }
        for item in &items {
            if let Some(name) = item["name"].as_str() {
                rows.push((
                    name.to_string(),
                    item["version"].as_str().unwrap_or("?").to_string(),
                    item["latest_version"]
                        .as_str()
                        .unwrap_or("unknown")
                        .to_string(),
                ));
            }
        }
    } else {
        for line in clean_lines(out) {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 3
                && parts[0] != "Package"
                && !parts[0].starts_with('-')
                && parts[1].chars().next().is_some_and(|c| c.is_ascii_digit())
            {
                rows.push((
                    parts[0].to_string(),
                    parts[1].to_string(),
                    parts[2].to_string(),
                ));
            }
        }
    }
    if rows.is_empty() {
        return Verdict::Unclaimed;
    }
    let mut lines = vec![format!("pip outdated: {} packages", rows.len())];
    for (i, (name, cur, latest)) in rows.iter().take(20).enumerate() {
        lines.push(format!("{}. {name} ({cur} → {latest})", i + 1));
    }
    if rows.len() > 20 {
        lines.push(format!("... +{} more packages", rows.len() - 20));
    }
    lines.push(String::new());
    lines.push("[hint] Run `pip install --upgrade <package>` to update".to_string());
    done(lines.join("\n"))
}

/// Semantic (upstream passthrough): drop Collecting/
/// Downloading/cache noise, keep success + errors.
fn pip_install(out: &str) -> Verdict {
    if out.trim().is_empty() {
        return Verdict::Passthrough;
    }
    let kept: Vec<String> = clean_lines(out)
        .into_iter()
        .filter(|line| {
            let t = line.trim_start();
            !(t.starts_with("Collecting ")
                || t.starts_with("Downloading ")
                || t.starts_with("Using cached ")
                || t.starts_with("Requirement already satisfied")
                || t.starts_with("Installing collected packages")
                || t.contains("━")
                || t.is_empty())
        })
        .collect();
    if kept.is_empty() {
        Verdict::Transformed("ok".to_string())
    } else {
        done(kept.join("\n"))
    }
}

/// `pip show`: keep Name/Version/Requires, drop
/// Location/Home-page/Author noise; credential-bearing
/// index URLs are redacted by the ops shell.
fn pip_show(out: &str) -> Verdict {
    let kept: Vec<String> = clean_lines(out)
        .into_iter()
        .filter(|line| {
            ["Name:", "Version:", "Summary:", "Requires:", "Required-by:"]
                .iter()
                .any(|k| line.starts_with(k))
                || line.starts_with("---")
        })
        .collect();
    if kept.is_empty() {
        Verdict::Unclaimed
    } else {
        done(kept.join("\n"))
    }
}

/// `uv run` only; other shapes fall back to TOML
/// (`uv sync` filter). No exit code: error-shaped output
/// extracts diagnostics, else upstream success cap
/// (50 lines head/tail 25, 500 chars/line).
fn uv(args: &[String], out: &str) -> Verdict {
    if args.first().map(String::as_str) != Some("run") {
        return Verdict::Unclaimed;
    }
    if out.trim().is_empty() {
        return Verdict::Passthrough;
    }
    let text = strip_ansi(out);
    let error_shaped = text.lines().any(|l| {
        let t = l.trim_start();
        t.starts_with("Traceback ")
            || t.contains("Error:")
            || t.starts_with("FAILED")
            || t.starts_with("error:")
    });
    if error_shaped {
        return uv_diagnostics(&text);
    }
    let lines: Vec<String> = text
        .lines()
        .map(|l| truncate(l.trim_end_matches('\r'), 500))
        .collect();
    let mut lines = lines;
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    if lines.len() <= 50 {
        return done(lines.join("\n"));
    }
    let omitted = lines.len() - 50;
    let mut kept: Vec<String> = lines[..25].to_vec();
    kept.push(format!("... ({omitted} lines omitted)"));
    kept.extend(lines[lines.len() - 25..].iter().cloned());
    done(kept.join("\n"))
}

/// Upstream failure extractor, simplified: traceback
/// header + `File "..."` frames (cap 10) + last 2 lines;
/// else error/FAILED lines + summary.
fn uv_diagnostics(text: &str) -> Verdict {
    let lines = clean_lines(text);
    if lines
        .iter()
        .any(|l| l.trim_start().starts_with("Traceback "))
    {
        let mut kept: Vec<String> = Vec::new();
        let mut frames = 0usize;
        for line in &lines {
            let t = line.trim_start();
            if t.starts_with("Traceback ") {
                kept.push(truncate(t, 200));
            } else if t.starts_with("File \"") && t.contains(", line ") {
                frames += 1;
                if frames <= 10 {
                    kept.push(truncate(t, 160));
                }
            }
        }
        if frames > 10 {
            kept.push(format!("... +{} more frames", frames - 10));
        }
        let tail: Vec<&String> = lines
            .iter()
            .filter(|l| {
                let t = l.trim_start();
                !t.is_empty() && !t.starts_with("File \"") && !t.starts_with("Traceback ")
            })
            .collect();
        for line in tail
            .iter()
            .rev()
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            kept.push(truncate(line.trim(), 200));
        }
        return done(join_overflow(&kept, kept.len(), usize::MAX, ""));
    }
    diag_summary(text)
}
