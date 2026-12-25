//! gh/glab families, adapted from rtk-ai/rtk v1.4.0
//! `src/cmds/git/gh_cmd.rs` + `glab_cmd.rs` (Apache-2.0).
//! Upstream injects `--json <fields>` / `-F json` and formats
//! the JSON with the `format_*` functions below — those are
//! byte-exact here when the tool output is that JSON (minus
//! tee hints, which need raw retention). Plain table output
//! (no injection possible in-router) is semantic: same list
//! cap (`CAP_LIST`, CI `CAP_WARNINGS`) with a `… +N more`
//! marker, lines otherwise verbatim. Destructive/merge/api/
//! web shapes pass through, as upstream.

use super::diff::compact_diff;
use super::{CAP_LIST, CAP_WARNINGS, Verdict, asks_help, strip_ansi, truncate};
use serde_json::Value;
use std::fmt::Write as _;

pub(super) fn handle(prog: &str, args: &[String], stdout: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("forge", Verdict::Passthrough);
    }
    let out = strip_ansi(stdout);
    let path: Vec<&str> = args.iter().take(2).map(String::as_str).collect();
    let json = serde_json::from_str::<Value>(out.trim()).ok();
    let verdict = match (prog, path.as_slice()) {
        ("gh", ["pr", "list"]) => json_list(&out, json.as_ref(), "Pull Requests", pr_line),
        ("gh", ["pr", "view"]) => json_view(&out, json.as_ref(), format_pr_view),
        ("gh", ["pr", "checks"]) => Verdict::Transformed(format_pr_checks(&out)),
        ("gh", ["pr", "status"]) => json_view(&out, json.as_ref(), format_pr_status),
        ("gh", ["pr", "diff"]) | ("glab", ["mr", "diff"]) => diff_verdict(args, &out),
        ("gh", ["pr", "create"]) => created(&out, '#'),
        ("gh", ["issue", "list"]) => json_list(&out, json.as_ref(), "Issues", gh_issue_line),
        ("gh", ["issue", "view"]) => json_view(&out, json.as_ref(), format_gh_issue_view),
        ("gh", ["run", "list"]) => json_list(&out, json.as_ref(), "Workflow Runs", run_line),
        ("gh", ["run", "view"]) => {
            if args.iter().any(|a| a == "--log" || a == "--log-failed") {
                Verdict::Passthrough
            } else {
                let id = args.get(2).map_or("", String::as_str);
                Verdict::Transformed(format_run_view(&out, id))
            }
        }
        ("gh", ["repo", "view"] | ["repo"]) => json_view(&out, json.as_ref(), format_repo_view),
        ("glab", ["mr", "list"]) => json_list(&out, json.as_ref(), "Merge Requests", mr_line),
        ("glab", ["mr", "view"]) => json_view(&out, json.as_ref(), format_mr_view),
        ("glab", ["mr", "create"]) => created(&out, '!'),
        ("glab", ["issue", "list"]) => json_list(&out, json.as_ref(), "Issues", glab_issue_line),
        ("glab", ["issue", "view"]) => json_view(&out, json.as_ref(), format_glab_issue_view),
        ("glab", ["ci", "list"]) => ci_list(&out, json.as_ref()),
        ("glab", ["ci", "status"]) => Verdict::Transformed(format_ci_status(&out)),
        ("glab", ["ci", "trace"]) => Verdict::Transformed(filter_ci_trace(&out)),
        ("glab", ["release", "list"]) => match format_release_list(&out) {
            Some(s) => Verdict::Transformed(s),
            None => Verdict::Passthrough,
        },
        ("glab", ["release", "view"]) => Verdict::Transformed(filter_markdown_body(&out)),
        _ => Verdict::Unclaimed,
    };
    (if prog == "gh" { "gh" } else { "glab" }, verdict)
}

fn diff_verdict(args: &[String], out: &str) -> Verdict {
    if args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--name-only" | "--name-status" | "--stat" | "--numstat" | "--patch" | "--no-compact"
        )
    }) {
        return Verdict::Passthrough;
    }
    if out.trim().is_empty() {
        return Verdict::Transformed("No diff".to_string());
    }
    Verdict::Transformed(compact_diff(out, 500))
}

fn created(out: &str, marker: char) -> Verdict {
    let url = out.trim();
    let num = url.rsplit('/').next().unwrap_or("");
    if !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()) {
        Verdict::Transformed(format!("ok created {marker}{num} {url}"))
    } else if url.is_empty() {
        Verdict::Passthrough
    } else {
        Verdict::Transformed(format!("ok created {url}"))
    }
}

/// JSON array -> upstream list format; plain table -> cap.
fn json_list(out: &str, json: Option<&Value>, title: &str, line: fn(&Value) -> String) -> Verdict {
    let Some(items) = json.and_then(Value::as_array) else {
        return cap_plain(out, CAP_LIST);
    };
    if items.is_empty() {
        return Verdict::Transformed(format!("No {title}\n"));
    }
    let lines: Vec<String> = items.iter().map(line).collect();
    Verdict::Transformed(capped(title, &lines, CAP_LIST))
}

fn capped(title: &str, lines: &[String], cap: usize) -> String {
    let mut out = format!("{title}\n");
    for line in lines.iter().take(cap) {
        out.push_str(line);
        out.push('\n');
    }
    if lines.len() > cap {
        {
            let _ = writeln!(out, "  … +{} more", lines.len() - cap);
        };
    }
    out
}

fn cap_plain(out: &str, cap: usize) -> Verdict {
    let lines: Vec<&str> = out.lines().collect();
    if lines.len() <= cap {
        return Verdict::Passthrough;
    }
    let mut result: Vec<String> = lines[..cap].iter().map(|s| (*s).to_string()).collect();
    result.push(format!("  … +{} more", lines.len() - cap));
    Verdict::Transformed(result.join("\n"))
}

fn json_view(out: &str, json: Option<&Value>, format: fn(&Value) -> String) -> Verdict {
    match json {
        Some(value) if value.is_object() => Verdict::Transformed(format(value)),
        _ => cap_plain(out, CAP_LIST),
    }
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("???")
}

fn gh_icon(state: &str) -> &'static str {
    match state {
        "OPEN" => "[open]",
        "MERGED" => "[merged]",
        "CLOSED" => "[closed]",
        _ => "[unknown]",
    }
}

fn glab_icon(state: &str) -> &'static str {
    match state {
        "opened" => "[open]",
        "merged" => "[merged]",
        "closed" => "[closed]",
        _ => "?",
    }
}

fn pr_line(pr: &Value) -> String {
    format!(
        "  {} #{} {} ({})",
        gh_icon(s(pr, "state")),
        pr["number"].as_i64().unwrap_or(0),
        truncate(s(pr, "title"), 60),
        pr["author"]["login"].as_str().unwrap_or("???")
    )
}

fn gh_issue_line(issue: &Value) -> String {
    let icon = if s(issue, "state") == "OPEN" {
        "[open]"
    } else {
        "[closed]"
    };
    format!(
        "  {icon} #{} {}",
        issue["number"].as_i64().unwrap_or(0),
        truncate(s(issue, "title"), 60)
    )
}

fn mr_line(mr: &Value) -> String {
    format!(
        "  {} !{} {} ({})",
        glab_icon(s(mr, "state")),
        mr["iid"].as_i64().unwrap_or(0),
        truncate(s(mr, "title"), 60),
        mr["author"]["username"].as_str().unwrap_or("???")
    )
}

fn glab_issue_line(issue: &Value) -> String {
    let icon = if s(issue, "state") == "opened" {
        "[open]"
    } else {
        "[closed]"
    };
    format!(
        "  {icon} #{} {}",
        issue["iid"].as_i64().unwrap_or(0),
        truncate(s(issue, "title"), 60)
    )
}

fn run_line(run: &Value) -> String {
    let icon = match s(run, "conclusion") {
        "success" => "[ok]",
        "failure" => "[FAIL]",
        "cancelled" => "[X]",
        _ if s(run, "status") == "in_progress" => "[time]",
        _ => "[pending]",
    };
    format!(
        "  {icon} {} [{}]",
        truncate(s(run, "name"), 50),
        run["databaseId"].as_i64().unwrap_or(0)
    )
}

fn checks_summary(checks: &[Value]) -> (usize, usize) {
    let passed = checks
        .iter()
        .filter(|c| {
            c["conclusion"].as_str() == Some("SUCCESS") || c["state"].as_str() == Some("SUCCESS")
        })
        .count();
    let failed = checks
        .iter()
        .filter(|c| {
            c["conclusion"].as_str() == Some("FAILURE") || c["state"].as_str() == Some("FAILURE")
        })
        .count();
    (passed, failed)
}

fn format_pr_view(json: &Value) -> String {
    let mut out = format!(
        "{} PR #{}: {}\n  {}\n",
        gh_icon(s(json, "state")),
        json["number"].as_i64().unwrap_or(0),
        s(json, "title"),
        json["author"]["login"].as_str().unwrap_or("???")
    );
    let mergeable = match s(json, "mergeable") {
        "MERGEABLE" => "[ok]",
        "CONFLICTING" => "[x]",
        _ => "?",
    };
    {
        let _ = writeln!(out, "  {} | {mergeable}", s(json, "state"));
    };
    if let Some(reviews) = json["reviews"]["nodes"].as_array() {
        let approved = reviews
            .iter()
            .filter(|r| r["state"].as_str() == Some("APPROVED"))
            .count();
        let changes = reviews
            .iter()
            .filter(|r| r["state"].as_str() == Some("CHANGES_REQUESTED"))
            .count();
        if approved > 0 || changes > 0 {
            {
                let _ = writeln!(
                    out,
                    "  Reviews: {approved} approved, {changes} changes requested"
                );
            };
        }
    }
    if let Some(checks) = json["statusCheckRollup"].as_array() {
        let (passed, failed) = checks_summary(checks);
        {
            let _ = writeln!(out, "  Checks: {passed}/{} passed", checks.len());
        };
        if failed > 0 {
            {
                let _ = writeln!(out, "  [warn] {failed} checks failed");
            };
        }
    }
    {
        let _ = writeln!(out, "  {}", json["url"].as_str().unwrap_or(""));
    };
    push_body(&mut out, json["body"].as_str(), "  ");
    out
}

fn push_body(out: &mut String, body: Option<&str>, indent: &str) {
    if let Some(body) = body.filter(|b| !b.is_empty()) {
        let filtered = filter_markdown_body(body);
        if filtered.is_empty() {
            {
                let _ = write!(
                    out,
                    "\n{indent}(body contained only badges/images/comments)\n"
                );
            };
        } else {
            out.push('\n');
            for line in filtered.lines() {
                {
                    let _ = writeln!(out, "{indent}{line}");
                };
            }
        }
    }
}

fn format_pr_status(json: &Value) -> String {
    let mut out = String::new();
    if !json["currentBranch"].is_null() {
        let entry = pr_status_entry(&json["currentBranch"]);
        if !entry.is_empty() {
            out.push_str("Current Branch\n");
            out.push_str(&entry);
            out.push('\n');
        }
    }
    if let Some(created) = json["createdBy"].as_array() {
        {
            let _ = writeln!(out, "Your PRs ({}):", created.len());
        };
        for pr in created.iter().take(5) {
            out.push_str(&pr_status_entry(pr));
        }
    }
    out
}

fn pr_status_entry(pr: &Value) -> String {
    if pr.is_null() {
        return String::new();
    }
    let mut out = format!(
        "  #{} {} [{}]",
        pr["number"].as_i64().unwrap_or(0),
        truncate(s(pr, "title"), 50),
        pr["reviewDecision"].as_str().unwrap_or("PENDING")
    );
    if let Some(checks) = pr["statusCheckRollup"].as_array()
        && !checks.is_empty()
    {
        let (passed, failed) = checks_summary(checks);
        {
            let _ = write!(out, " checks {passed}/{}", checks.len());
        };
        if failed > 0 {
            {
                let _ = write!(out, " fail {failed}");
            };
        }
    }
    out.push('\n');
    out
}

/// Upstream `format_pr_checks`: tab-separated rows, latest
/// row per check wins, failures listed verbatim.
fn format_pr_checks(stdout: &str) -> String {
    #[derive(PartialEq, Clone, Copy)]
    enum Status {
        Passed,
        Failed,
        Pending,
        Other,
    }
    let mut checks: Vec<(String, String, Status, String)> = Vec::new();
    for line in stdout.lines() {
        let mut fields = line.split('\t');
        let Some(name) = fields.next().map(str::trim).filter(|n| !n.is_empty()) else {
            continue;
        };
        let Some(status_raw) = fields.next().map(str::trim) else {
            continue;
        };
        let status = match status_raw {
            "pass" => Status::Passed,
            "fail" => Status::Failed,
            "pending" | "*" => Status::Pending,
            _ => Status::Other,
        };
        let link = fields.nth(1).unwrap_or("").trim().to_string();
        match checks.iter_mut().find(|c| c.0 == name && c.1 == link) {
            Some(existing) => {
                existing.2 = status;
                existing.3 = line.trim().to_string();
            }
            None => checks.push((name.to_string(), link, status, line.trim().to_string())),
        }
    }
    if checks.is_empty() {
        return stdout.to_string();
    }
    let count = |st: Status| checks.iter().filter(|c| c.2 == st).count();
    let (passed, failed, pending, other) = (
        count(Status::Passed),
        count(Status::Failed),
        count(Status::Pending),
        count(Status::Other),
    );
    let mut out =
        format!("CI Checks Summary:\n  [ok] Passed: {passed}\n  [FAIL] Failed: {failed}\n");
    if pending > 0 {
        {
            let _ = writeln!(out, "  [pending] Pending: {pending}");
        };
    }
    if other > 0 {
        {
            let _ = writeln!(out, "  [skip] Skipped/cancelled: {other}");
        };
    }
    if failed > 0 {
        out.push_str("\n  Failed checks:\n");
        for check in checks.iter().filter(|c| c.2 == Status::Failed) {
            {
                let _ = writeln!(out, "    {}", check.3);
            };
        }
    }
    out
}

fn format_gh_issue_view(json: &Value) -> String {
    let icon = if s(json, "state") == "OPEN" {
        "[open]"
    } else {
        "[closed]"
    };
    let mut out = format!(
        "{icon} Issue #{}: {}\n  Author: @{}\n  Status: {}\n  URL: {}\n",
        json["number"].as_i64().unwrap_or(0),
        s(json, "title"),
        json["author"]["login"].as_str().unwrap_or("???"),
        s(json, "state"),
        json["url"].as_str().unwrap_or("")
    );
    if let Some(body) = json["body"].as_str().filter(|b| !b.is_empty()) {
        let filtered = filter_markdown_body(body);
        if filtered.is_empty() {
            out.push_str("\n  Description: (body contained only badges/images/comments)\n");
        } else {
            out.push_str("\n  Description:\n");
            for line in filtered.lines() {
                {
                    let _ = writeln!(out, "    {line}");
                };
            }
        }
    }
    out
}

fn format_run_view(stdout: &str, run_id: &str) -> String {
    let mut out = if run_id.is_empty() || !run_id.chars().all(|c| c.is_ascii_digit()) {
        "Workflow Run\n".to_string()
    } else {
        format!("Workflow Run #{run_id}\n")
    };
    let mut in_jobs = false;
    for line in stdout.lines() {
        if line.contains("JOBS") {
            in_jobs = true;
        }
        if in_jobs {
            if line.contains('✓') || line.contains("success") {
                continue;
            }
            if line.contains("[x]") || line.contains("fail") {
                {
                    let _ = writeln!(out, "  [FAIL] {}", line.trim());
                };
            }
        } else if line.contains("Status:") || line.contains("Conclusion:") {
            {
                let _ = writeln!(out, "  {}", line.trim());
            };
        }
    }
    out
}

fn format_repo_view(json: &Value) -> String {
    let mut out = format!(
        "{}/{}\n  {}\n",
        json["owner"]["login"].as_str().unwrap_or("???"),
        s(json, "name"),
        if json["isPrivate"].as_bool().unwrap_or(false) {
            "[private]"
        } else {
            "[public]"
        }
    );
    if let Some(desc) = json["description"].as_str().filter(|d| !d.is_empty()) {
        {
            let _ = writeln!(out, "  {}", truncate(desc, 80));
        };
    }
    {
        let _ = write!(
            out,
            "  {} stars | {} forks\n  {}\n",
            json["stargazerCount"].as_i64().unwrap_or(0),
            json["forkCount"].as_i64().unwrap_or(0),
            json["url"].as_str().unwrap_or("")
        );
    };
    out
}

fn format_mr_view(json: &Value) -> String {
    let mergeable = match s(json, "merge_status") {
        "can_be_merged" => "[ok]",
        "cannot_be_merged" => "[conflict]",
        _ => "[?]",
    };
    let mut out = format!(
        "{} MR !{}: {}\n  {}\n  {} | {mergeable}\n  {} -> {}\n",
        glab_icon(s(json, "state")),
        json["iid"].as_i64().unwrap_or(0),
        s(json, "title"),
        json["author"]["username"].as_str().unwrap_or("???"),
        s(json, "state"),
        s(json, "source_branch"),
        s(json, "target_branch")
    );
    if let Some(labels) = json["labels"].as_array() {
        let joined: Vec<&str> = labels.iter().filter_map(Value::as_str).collect();
        if !joined.is_empty() {
            {
                let _ = writeln!(out, "  Labels: {}", joined.join(", "));
            };
        }
    }
    if let Some(reviewers) = json["reviewers"].as_array() {
        let names: Vec<String> = reviewers
            .iter()
            .filter_map(|r| r["username"].as_str())
            .map(|u| format!("@{u}"))
            .collect();
        if !names.is_empty() {
            {
                let _ = writeln!(out, "  Reviewers: {}", names.join(", "));
            };
        }
    }
    if let Some(pipeline) = json.get("head_pipeline").filter(|p| !p.is_null()) {
        let status = pipeline["status"].as_str().unwrap_or("unknown");
        {
            let _ = writeln!(out, "  Pipeline: {} {status}", pipeline_icon(status));
        };
    }
    {
        let _ = writeln!(out, "  {}", json["web_url"].as_str().unwrap_or(""));
    };
    push_body(&mut out, json["description"].as_str(), "  ");
    out
}

fn pipeline_icon(status: &str) -> &'static str {
    match status {
        "success" => "[ok]",
        "failed" => "[fail]",
        "canceled" | "cancelled" => "[cancel]",
        "running" => "[run]",
        "pending" => "[pend]",
        "skipped" => "[skip]",
        _ => "?",
    }
}

fn format_glab_issue_view(json: &Value) -> String {
    let icon = if s(json, "state") == "opened" {
        "[open]"
    } else {
        "[closed]"
    };
    let mut out = format!(
        "{icon} Issue #{}: {}\n  Author: @{}\n  Status: {}\n  URL: {}\n",
        json["iid"].as_i64().unwrap_or(0),
        s(json, "title"),
        json["author"]["username"].as_str().unwrap_or("???"),
        s(json, "state"),
        json["web_url"].as_str().unwrap_or("")
    );
    if let Some(desc) = json["description"].as_str().filter(|d| !d.is_empty()) {
        let filtered = filter_markdown_body(desc);
        if !filtered.is_empty() {
            out.push_str("\n  Description:\n");
            for line in filtered.lines() {
                {
                    let _ = writeln!(out, "    {line}");
                };
            }
        }
    }
    out
}

fn ci_list(out: &str, json: Option<&Value>) -> Verdict {
    let Some(items) = json.and_then(Value::as_array) else {
        return cap_plain(out, CAP_WARNINGS);
    };
    if items.is_empty() {
        return Verdict::Transformed("No Pipelines\n".to_string());
    }
    let lines: Vec<String> = items
        .iter()
        .map(|p| {
            format!(
                "  {} #{} {} ({})",
                pipeline_icon(s(p, "status")),
                p["id"].as_i64().unwrap_or(0),
                s(p, "status"),
                s(p, "ref")
            )
        })
        .collect();
    Verdict::Transformed(capped("Pipelines", &lines, CAP_WARNINGS))
}

fn format_ci_status(raw: &str) -> String {
    let mut out = String::new();
    let mut matched = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let icon = if lower.contains("success") || lower.contains("passed") {
            Some("[ok]")
        } else if lower.contains("failed") || lower.contains("failure") {
            Some("[fail]")
        } else if lower.contains("running") {
            Some("[run]")
        } else if lower.contains("pending") {
            Some("[pend]")
        } else if lower.contains("canceled") || lower.contains("cancelled") {
            Some("[cancel]")
        } else if lower.contains("skipped") {
            Some("[skip]")
        } else {
            None
        };
        match icon {
            Some(icon) => {
                matched = true;
                {
                    let _ = writeln!(out, "{icon} {trimmed}");
                };
            }
            None => {
                let _ = writeln!(out, "  {trimmed}");
            }
        }
    }
    if matched { out } else { raw.to_string() }
}

/// Upstream `filter_ci_trace`: drop runner noise, keep
/// job markers and error/warning lines, cap the tail.
fn filter_ci_trace(raw: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.starts_with("Running with gitlab-runner")
            || trimmed.starts_with("Preparing the")
            || trimmed.starts_with("Getting source")
            || trimmed.starts_with("Executing \"step_")
            || trimmed.starts_with("section_start:")
            || trimmed.starts_with("section_end:")
        {
            continue;
        }
        if lower.contains("error")
            || lower.contains("warning")
            || lower.contains("failed")
            || trimmed.starts_with('$')
            || trimmed.starts_with("Job succeeded")
            || trimmed.starts_with("Job failed")
        {
            kept.push(trimmed);
        }
    }
    if kept.is_empty() {
        return raw.to_string();
    }
    let total = kept.len();
    let mut result: Vec<String> = kept[..total.min(50)]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    if total > 50 {
        result.push(format!("... +{} more", total - 50));
    }
    result.join("\n")
}

fn format_release_list(raw: &str) -> Option<String> {
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return None;
    }
    let mut out = String::from("Releases\n");
    for line in lines.iter().take(CAP_WARNINGS) {
        {
            let _ = writeln!(out, "  {}", truncate(line.trim(), 80));
        };
    }
    if lines.len() > CAP_WARNINGS {
        {
            let _ = writeln!(out, "  … +{} more", lines.len() - CAP_WARNINGS);
        };
    }
    Some(out)
}

/// Upstream `filter_markdown_body`: strip HTML comments,
/// badge/image-only lines and rules outside code fences.
pub(crate) fn filter_markdown_body(body: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    let mut result = String::new();
    let mut remaining = body;
    loop {
        let fence_pos = remaining
            .find("```")
            .or_else(|| remaining.find("~~~"))
            .map(|pos| {
                (
                    pos,
                    if remaining[pos..].starts_with("```") {
                        "```"
                    } else {
                        "~~~"
                    },
                )
            });
        if let Some((start, fence)) = fence_pos {
            result.push_str(&filter_markdown_segment(&remaining[..start]));
            let after_open = start + fence.len();
            let code_start = remaining[after_open..]
                .find('\n')
                .map_or(remaining.len(), |p| after_open + p + 1);
            if let Some(end) = remaining[code_start..]
                .find(fence)
                .map(|p| code_start + p + fence.len())
            {
                result.push_str(&remaining[start..end]);
                let after_close = remaining[end..]
                    .find('\n')
                    .map_or(remaining.len(), |p| end + p + 1);
                result.push_str(&remaining[end..after_close]);
                remaining = &remaining[after_close..];
            } else {
                result.push_str(&remaining[start..]);
                remaining = "";
            }
        } else {
            result.push_str(&filter_markdown_segment(remaining));
            break;
        }
    }
    result.trim().to_string()
}

fn filter_markdown_segment(text: &str) -> String {
    use std::sync::LazyLock;
    static COMMENT: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?s)<!--.*?-->").expect("valid regex"));
    static BADGE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)^\s*\[!\[[^\]]*\]\([^)]*\)\]\([^)]*\)\s*$").expect("valid regex")
    });
    static IMAGE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)^\s*!\[[^\]]*\]\([^)]*\)\s*$").expect("valid regex")
    });
    static RULE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)^\s*(?:---+|\*\*\*+|___+)\s*$").expect("valid regex")
    });
    static BLANK: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\n{3,}").expect("valid regex"));
    let s = COMMENT.replace_all(text, "");
    let s = BADGE.replace_all(&s, "");
    let s = IMAGE.replace_all(&s, "");
    let s = RULE.replace_all(&s, "");
    BLANK.replace_all(&s, "\n\n").into_owned()
}

#[cfg(test)]
mod tests;
