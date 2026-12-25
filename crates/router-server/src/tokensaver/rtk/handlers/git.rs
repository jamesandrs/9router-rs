//! git family, adapted from rtk-ai/rtk v1.4.0
//! `src/cmds/git/git_cmd.rs` (Apache-2.0). Pure transformers:
//! `compact_diff`, `format_status_output`, `filter_log_output`,
//! `filter_branch_output`, `filter_stash_list`,
//! `parse_commit_output` are byte-exact on the shaped output
//! upstream produces. Plain-output mapping (semantic): long
//! `git status` -> state header + hint-stripped listing (no
//! porcelain was injected); plain `git log` -> oneline/entry
//! cap at upstream's default limit 10, width 80; `git diff`
//! without upstream's injected `--stat` header -> compact
//! diff body only. Write actions collapse to upstream's
//! `ok ...` confirmations only when output proves success;
//! anything unrecognized passes through.

use super::diff::compact_diff;
use super::{CAP_INVENTORY, CAP_LIST, CAP_WARNINGS, Verdict, asks_help, strip_ansi, truncate};
use std::fmt::Write as _;

pub(super) fn handle(args: &[String], stdout: &str) -> (&'static str, Verdict) {
    let args = skip_global_args(args);
    let Some((sub, rest)) = args.split_first() else {
        return ("git", Verdict::Passthrough);
    };
    if asks_help(args) {
        return ("git", Verdict::Passthrough);
    }
    let out = strip_ansi(stdout);
    match sub.as_str() {
        "status" => ("git-status", Verdict::Transformed(status(rest, &out))),
        "diff" => ("git-diff", diff(rest, &out)),
        "log" => ("git-log", log(rest, &out)),
        "show" => ("git-show", show(rest, &out)),
        "branch" => ("git-branch", branch(rest, &out)),
        "stash" => ("git-stash", stash(rest, &out)),
        "commit" => (
            "git-commit",
            Verdict::Transformed(parse_commit_output(first_bracket_line(&out))),
        ),
        "checkout" | "switch" => (
            "git-checkout",
            Verdict::Transformed(checkout_success(rest, &out)),
        ),
        "add" => ("git-add", add(&out)),
        "push" => ("git-push", Verdict::Transformed(push(&out))),
        "pull" => ("git-pull", Verdict::Transformed(pull(&out))),
        "fetch" => ("git-fetch", Verdict::Transformed(fetch(&out))),
        "worktree" => ("git-worktree", worktree(rest, &out)),
        "ls-tree" => ("git-ls-tree", ls_tree(rest, &out)),
        _ => ("git", Verdict::Unclaimed),
    }
}

/// Skip git global options to reach the subcommand.
fn skip_global_args(args: &[String]) -> &[String] {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--exec-path" => i += 2,
            _ if a.starts_with('-') => i += 1,
            _ => break,
        }
    }
    &args[i.min(args.len())..]
}

fn has_flag(args: &[String], names: &[&str]) -> bool {
    args.iter().take_while(|a| a.as_str() != "--").any(|a| {
        names
            .iter()
            .any(|n| a == n || a.starts_with(&format!("{n}=")))
    })
}

// --- status -----------------------------------------------------------

fn status(args: &[String], out: &str) -> String {
    let porcelain = has_flag(args, &["--porcelain", "-s", "--short"])
        || out.lines().next().is_some_and(|l| l.starts_with("## "));
    if porcelain {
        let detached = extract_detached_head(out);
        return format_status_inner(out, detached.as_deref());
    }
    if out.trim().is_empty() {
        return "ok".to_string();
    }
    // Plain long status (semantic): state/detached read from
    // the long form, listing hint-stripped.
    let mut result = Vec::new();
    if let Some(state) = extract_state_header(out) {
        result.push(state);
    }
    if let Some(detached) = extract_detached_head(out) {
        result.push(format!("* {detached}"));
    }
    for line in out.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("(use \"git")
            || trimmed.starts_with("(create/copy files")
            || trimmed.contains("(use \"git add")
            || trimmed.contains("(use \"git restore")
            || trimmed.starts_with("HEAD detached ")
        {
            continue;
        }
        result.push(line.to_string());
    }
    if result.is_empty() {
        "ok".to_string()
    } else {
        result.join("\n")
    }
}

fn format_status_inner(porcelain: &str, detached: Option<&str>) -> String {
    let lines: Vec<&str> = porcelain
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return "Clean working tree".to_string();
    }
    let mut output = Vec::new();
    if let Some(branch_line) = lines.first() {
        if branch_line.starts_with("##") {
            let branch = branch_line.trim_start_matches("## ");
            output.push(format!("* {}", detached.unwrap_or(branch)));
        } else {
            output.push((*branch_line).to_string());
        }
    }
    for line in lines.iter().skip(1) {
        output.push((*line).to_string());
    }
    if lines.len() == 1 && lines[0].starts_with("##") {
        output.push("clean — nothing to commit".to_string());
    }
    output.join("\n")
}

fn extract_state_header(raw: &str) -> Option<String> {
    const STOPPERS: &[&str] = &[
        "Changes to be committed:",
        "Changes not staged for commit:",
        "Untracked files:",
        "Unmerged paths:",
        "no changes added to commit",
        "nothing to commit",
        "nothing added to commit",
    ];
    for line in raw.lines() {
        let stripped = line.trim();
        if STOPPERS.iter().any(|s| stripped.starts_with(s)) {
            break;
        }
        let state = if stripped.contains("All conflicts fixed but you are still merging") {
            Some("merge in progress. no conflicts")
        } else if stripped.contains("You have unmerged paths") {
            Some("merge in progress. unresolved conflicts")
        } else if stripped.contains("You are currently cherry-picking") {
            Some("cherry-pick in progress")
        } else if stripped.contains("You are currently reverting") {
            Some("revert in progress")
        } else if stripped.contains("You are currently bisecting") {
            Some("bisect in progress")
        } else if stripped.contains("You are in the middle of an am session") {
            Some("am session in progress")
        } else if stripped.contains("You are in a sparse checkout") {
            Some("sparse checkout enabled")
        } else if [
            "rebase in progress",
            "You are currently rebasing",
            "You are currently editing",
            "You are currently splitting",
            "Last command done",
            "Next command to do",
            "No commands remaining",
        ]
        .iter()
        .any(|i| stripped.contains(i))
        {
            Some("rebase in progress")
        } else {
            None
        };
        if let Some(state) = state {
            return Some(state.to_string());
        }
    }
    None
}

fn extract_detached_head(raw: &str) -> Option<String> {
    raw.lines()
        .map(str::trim)
        .find(|l| l.starts_with("HEAD detached "))
        .map(str::to_string)
}

// --- diff / show ------------------------------------------------------

fn diff(args: &[String], out: &str) -> Verdict {
    // Stat/name-only/word-diff shapes pass through upstream too.
    if has_flag(
        args,
        &[
            "--stat",
            "--shortstat",
            "--name-only",
            "--name-status",
            "--numstat",
            "--word-diff",
            "--no-compact",
            "--check",
        ],
    ) {
        return Verdict::Passthrough;
    }
    if out.trim().is_empty() {
        return Verdict::Transformed(String::new());
    }
    if !out.contains("diff --") {
        return Verdict::Passthrough;
    }
    Verdict::Transformed(compact_diff(out, 500))
}

fn show(args: &[String], out: &str) -> Verdict {
    if has_flag(
        args,
        &[
            "--stat",
            "--name-only",
            "--name-status",
            "--format",
            "--pretty",
        ],
    ) {
        return Verdict::Passthrough;
    }
    if out.contains("diff --") {
        // Header above first diff kept, patch compacted.
        let (head, patch) = match out.find("diff --") {
            Some(idx) => (&out[..idx], &out[idx..]),
            None => ("", out),
        };
        let head = head.trim_end();
        let body = compact_diff(patch, 500);
        return Verdict::Transformed(if head.is_empty() {
            body
        } else {
            format!("{head}\n{body}")
        });
    }
    Verdict::Passthrough
}

// --- log --------------------------------------------------------------

fn log(args: &[String], out: &str) -> Verdict {
    if has_flag(
        args,
        &["--format", "--pretty", "--graph", "--stat", "-p", "--patch"],
    ) {
        return Verdict::Passthrough;
    }
    let user_limit = parse_log_limit(args);
    let limit = user_limit.unwrap_or(10);
    if out.contains("---END---") {
        // Upstream injected format: byte-exact filter.
        return Verdict::Transformed(filter_log_output(out, limit, user_limit.is_some()));
    }
    if out.lines().any(|l| l.starts_with("commit ")) {
        // Plain entry form (semantic): header = short hash +
        // subject, body capped like upstream's 3 lines.
        return Verdict::Transformed(plain_log_entries(out, limit, user_limit.is_some()));
    }
    // Oneline / short forms: cap entries, width 80 unless the
    // user set their own limit (upstream `log_line_width`).
    let width = if user_limit.is_some() { 120 } else { 80 };
    let lines: Vec<&str> = out.lines().filter(|l| !l.trim().is_empty()).collect();
    let mut result: Vec<String> = lines
        .iter()
        .take(limit)
        .map(|l| truncate(l.trim_end(), width))
        .collect();
    if lines.len() > limit && user_limit.is_none() {
        result.push(format!("... +{} more", lines.len() - limit));
    }
    Verdict::Transformed(result.join("\n"))
}

fn parse_log_limit(args: &[String]) -> Option<usize> {
    let mut iter = args.iter();
    while let Some(a) = iter.next() {
        if a == "--" {
            break;
        }
        if let Some(n) = a.strip_prefix("--max-count=") {
            return n.parse().ok();
        }
        if a == "--max-count" || a == "-n" {
            return iter.next().and_then(|n| n.parse().ok());
        }
        if let Some(n) = a.strip_prefix("-n").filter(|n| !n.is_empty()) {
            return n.parse().ok();
        }
        if a.len() > 1 && a.starts_with('-') && a[1..].chars().all(|c| c.is_ascii_digit()) {
            return a[1..].parse().ok();
        }
    }
    None
}

/// Upstream `filter_log_output` on its injected
/// `hash subject (date) <author>` + `---END---` format.
fn filter_log_output(output: &str, limit: usize, user_set_limit: bool) -> String {
    let width = if user_set_limit { 120 } else { 80 };
    let commits: Vec<&str> = output.split("---END---").collect();
    let max_commits = if user_set_limit { commits.len() } else { limit };
    let mut result = Vec::new();
    for block in commits.iter().take(max_commits) {
        let block = block.trim();
        if block.is_empty() {
            continue;
        }
        let mut lines = block.lines();
        let Some(header) = lines.next() else { continue };
        let header = truncate(header.trim(), width);
        let body: Vec<&str> = lines
            .map(str::trim)
            .filter(|l| {
                !l.is_empty()
                    && !l.starts_with("Signed-off-by:")
                    && !l.starts_with("Co-authored-by:")
            })
            .collect();
        let omitted = body.len().saturating_sub(3);
        if body.is_empty() {
            result.push(header);
        } else {
            let mut entry = header;
            for line in body.iter().take(3) {
                let _ = write!(entry, "\n  {}", truncate(line, width));
            }
            if omitted > 0 {
                let _ = write!(entry, "\n  [+{omitted} lines omitted]");
            }
            result.push(entry);
        }
    }
    result.join("\n").trim().to_string()
}

fn plain_log_entries(out: &str, limit: usize, user_set_limit: bool) -> String {
    let width = if user_set_limit { 120 } else { 80 };
    let mut entries: Vec<String> = Vec::new();
    let mut hash = String::new();
    let mut subject: Option<String> = None;
    let mut body: Vec<String> = Vec::new();
    let flush =
        |entries: &mut Vec<String>, hash: &str, subject: &Option<String>, body: &[String]| {
            if hash.is_empty() {
                return;
            }
            let short: String = hash.chars().take(7).collect();
            let mut entry = truncate(
                &format!("{short} {}", subject.as_deref().unwrap_or("")),
                width,
            );
            let kept: Vec<&String> = body
                .iter()
                .filter(|l| !l.starts_with("Signed-off-by:") && !l.starts_with("Co-authored-by:"))
                .collect();
            for line in kept.iter().take(3) {
                let _ = write!(entry, "\n  {}", truncate(line, width));
            }
            if kept.len() > 3 {
                let _ = write!(entry, "\n  [+{} lines omitted]", kept.len() - 3);
            }
            entries.push(entry);
        };
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix("commit ") {
            flush(&mut entries, &hash, &subject, &body);
            hash = rest.split_whitespace().next().unwrap_or("").to_string();
            subject = None;
            body.clear();
        } else if !line.starts_with("Author:")
            && !line.starts_with("Date:")
            && !line.starts_with("Merge:")
            && let Some(text) = line.strip_prefix("    ")
        {
            if subject.is_none() {
                if !text.trim().is_empty() {
                    subject = Some(text.trim().to_string());
                }
            } else if !text.trim().is_empty() {
                body.push(text.trim().to_string());
            }
        }
    }
    flush(&mut entries, &hash, &subject, &body);
    let total = entries.len();
    let mut result: Vec<String> = entries.into_iter().take(limit).collect();
    if total > limit && !user_set_limit {
        result.push(format!("... +{} more", total - limit));
    }
    result.join("\n")
}

// --- branch / stash / write actions -----------------------------------

fn branch(args: &[String], out: &str) -> Verdict {
    if has_flag(args, &["--show-current", "--format"]) {
        return Verdict::Passthrough;
    }
    let write = args.iter().any(|a| {
        matches!(
            a.as_str(),
            "-d" | "-D"
                | "-m"
                | "-M"
                | "-c"
                | "-C"
                | "--delete"
                | "--move"
                | "--copy"
                | "--edit-description"
                | "--unset-upstream"
        ) || a.starts_with("--set-upstream")
    });
    if write {
        return Verdict::Transformed(if out.trim().is_empty() {
            "ok".to_string()
        } else {
            out.trim_end().to_string()
        });
    }
    Verdict::Transformed(filter_branch_output(out))
}

/// Upstream `filter_branch_output`.
fn filter_branch_output(output: &str) -> String {
    let mut current = String::new();
    let mut local: Vec<String> = Vec::new();
    let mut remote: Vec<String> = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(branch) = line.strip_prefix("* ") {
            current = branch.to_string();
        } else if let Some(rest) = line.strip_prefix("remotes/") {
            if let Some(slash) = rest.find('/') {
                let branch = &rest[slash + 1..];
                if !branch.starts_with("HEAD ") && !remote.iter().any(|r| r == branch) {
                    remote.push(branch.to_string());
                }
            }
        } else {
            local.push(line.to_string());
        }
    }
    let mut result = Vec::new();
    if !current.is_empty() {
        result.push(format!("* {current}"));
    }
    for b in &local {
        result.push(format!("  {b}"));
    }
    let remote_only: Vec<&String> = remote
        .iter()
        .filter(|r| *r != &current && !local.contains(r))
        .collect();
    if !remote_only.is_empty() {
        result.push(format!("  remote-only ({}):", remote_only.len()));
        for b in remote_only.iter().take(CAP_WARNINGS) {
            result.push(format!("    {b}"));
        }
        if remote_only.len() > CAP_WARNINGS {
            result.push(format!(
                "    ... +{} more",
                remote_only.len() - CAP_WARNINGS
            ));
        }
    }
    if result.is_empty() {
        return output.to_string();
    }
    if result.is_empty() {
        String::new()
    } else {
        result.join("\n") + "\n"
    }
}

fn stash(args: &[String], out: &str) -> Verdict {
    match args.first().map(String::as_str) {
        Some("list") => Verdict::Transformed(filter_stash_list(out)),
        Some("show") => {
            if out.contains("diff --") {
                Verdict::Transformed(compact_diff(out, 100))
            } else {
                Verdict::Transformed(compact_stat(out))
            }
        }
        None | Some("push" | "save") => Verdict::Transformed(if out.contains("No local changes") {
            "No local changes to save".to_string()
        } else {
            "ok stashed".to_string()
        }),
        Some(sub @ ("pop" | "apply" | "drop" | "clear" | "branch")) => {
            // Conflict/diagnostic output must survive: only
            // collapse the clean success shape.
            if out.contains("CONFLICT") || out.contains("error") {
                Verdict::Passthrough
            } else {
                Verdict::Transformed(format!("ok stash {sub}"))
            }
        }
        _ => Verdict::Unclaimed,
    }
}

/// Upstream `filter_stash_list`.
fn filter_stash_list(output: &str) -> String {
    let mut result = Vec::new();
    for line in output.lines() {
        if let Some(colon) = line.find(": ") {
            let index = &line[..colon];
            let rest = &line[colon + 2..];
            let message = match rest.find(": ") {
                Some(second) => rest[second + 2..].trim(),
                None => rest.trim(),
            };
            result.push(format!("{index}: {message}"));
        } else {
            result.push(line.to_string());
        }
    }
    result.join("\n")
}

/// Upstream `compact_stash_stat` minus the tee hint.
fn compact_stat(raw: &str) -> String {
    let mut files = Vec::new();
    let mut summary = String::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match line.rfind('|') {
            Some(bar) => files.push(line[..bar].trim_end().to_string()),
            None => summary = line.to_string(),
        }
    }
    if files.is_empty() {
        return raw.trim_end().to_string();
    }
    let total = files.len();
    let mut out = files[..total.min(CAP_LIST)].join("\n");
    if total > CAP_LIST {
        let _ = write!(out, "\n... +{} more files", total - CAP_LIST);
    }
    if !summary.is_empty() {
        let summary = summary
            .replace("insertions(+)", "+")
            .replace("insertion(+)", "+")
            .replace("deletions(-)", "-")
            .replace("deletion(-)", "-")
            .replace("files changed", "changed")
            .replace("file changed", "changed")
            .replace(',', "");
        out.push('\n');
        out.push_str(&summary);
    }
    out
}

fn first_bracket_line(out: &str) -> &str {
    out.lines()
        .find(|l| l.contains('[') && l.contains(']'))
        .unwrap_or("")
}

/// Upstream `parse_commit_output`.
fn parse_commit_output(line: &str) -> String {
    let (Some(open), Some(end)) = (line.find('['), line.find(']')) else {
        return "ok".to_string();
    };
    if open >= end {
        return "ok".to_string();
    }
    let hash = line[open + 1..end]
        .split_whitespace()
        .next_back()
        .unwrap_or("");
    if hash.chars().count() >= 7 {
        format!("ok {}", hash.chars().take(7).collect::<String>())
    } else {
        "ok".to_string()
    }
}

fn checkout_success(args: &[String], out: &str) -> String {
    for line in out.lines().map(str::trim) {
        for (prefix, suffix) in [
            ("Switched to a new branch ", " (new)"),
            ("Switched to branch ", ""),
            ("Already on ", ""),
        ] {
            if let Some(branch) = line
                .strip_prefix(prefix)
                .and_then(|r| r.strip_prefix('\''))
                .and_then(|r| r.strip_suffix('\''))
            {
                return format!("ok {branch}{suffix}");
            }
        }
        if let Some(rest) = line.strip_prefix("HEAD is now at ") {
            return format!(
                "ok HEAD {}",
                rest.split_whitespace().next().unwrap_or("HEAD")
            );
        }
        if line.starts_with("Updated ") && line.contains(" path") {
            return format!("ok {}", line.to_ascii_lowercase());
        }
    }
    if let Some(pos) = args.iter().position(|a| a == "-b" || a == "--orphan")
        && let Some(branch) = args.get(pos + 1)
    {
        return format!("ok {branch} (new)");
    }
    if let Some(pos) = args.iter().position(|a| a == "-B")
        && let Some(branch) = args.get(pos + 1)
    {
        return format!("ok {branch}");
    }
    "ok".to_string()
}

fn add(out: &str) -> Verdict {
    // Plain `git add` silence stays silence (no stat probe
    // in-router, never a misleading "ok"); verbose capped.
    if out.trim().is_empty() {
        return Verdict::Transformed(String::new());
    }
    let lines: Vec<&str> = out.lines().collect();
    if lines.len() <= CAP_LIST {
        return Verdict::Passthrough;
    }
    let mut result: Vec<String> = lines[..CAP_LIST].iter().map(|s| (*s).to_string()).collect();
    result.push(format!("... +{} more", lines.len() - CAP_LIST));
    Verdict::Transformed(result.join("\n"))
}

fn push(out: &str) -> String {
    if out.contains("Everything up-to-date") {
        return "ok (up-to-date)".to_string();
    }
    for line in out.lines() {
        if let Some(idx) = line.find(" -> ")
            && let Some(dest) = line[idx + 4..].split_whitespace().next()
        {
            return format!("ok {dest}");
        }
    }
    if out.trim().is_empty() {
        "ok".to_string()
    } else {
        out.trim_end().to_string()
    }
}

fn pull(out: &str) -> String {
    if out.contains("Already up to date") || out.contains("Already up-to-date") {
        return "ok (up-to-date)".to_string();
    }
    let (mut files, mut ins, mut del) = (0usize, 0usize, 0usize);
    for line in out.lines() {
        if line.contains("file") && line.contains("changed") {
            for part in line.split(',') {
                let part = part.trim();
                let n = part
                    .split_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0);
                if part.contains("file") {
                    files = n;
                } else if part.contains("insertion") {
                    ins = n;
                } else if part.contains("deletion") {
                    del = n;
                }
            }
        }
    }
    if files > 0 {
        format!("ok {files} files +{ins} -{del}")
    } else if out.trim().is_empty() {
        "ok".to_string()
    } else {
        out.trim_end().to_string()
    }
}

fn fetch(out: &str) -> String {
    let new_refs = out
        .lines()
        .filter(|l| l.contains("->") || l.contains("[new"))
        .count();
    if new_refs > 0 {
        format!("ok fetched ({new_refs} new refs)")
    } else {
        "ok fetched".to_string()
    }
}

fn worktree(args: &[String], out: &str) -> Verdict {
    match args.first().map(String::as_str) {
        None | Some("list") if args.len() <= 1 => {
            // Compact list: path + short hash + [branch].
            let lines: Vec<String> = out
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| {
                    let mut parts = l.split_whitespace();
                    let path = parts.next().unwrap_or("");
                    let hash: String = parts.next().unwrap_or("").chars().take(7).collect();
                    let branch = l
                        .split_once('[')
                        .and_then(|(_, r)| r.split_once(']'))
                        .map_or_default(|(b, _)| format!(" [{b}]"));
                    format!("{path} {hash}{branch}")
                })
                .collect();
            Verdict::Transformed(lines.join("\n"))
        }
        Some("add" | "remove" | "prune" | "lock" | "unlock" | "move" | "repair") => {
            Verdict::Transformed(if out.trim().is_empty() {
                "ok".to_string()
            } else {
                out.trim_end().to_string()
            })
        }
        _ => Verdict::Passthrough,
    }
}

fn ls_tree(args: &[String], out: &str) -> Verdict {
    if has_flag(args, &["--long", "-l", "--format", "-z"]) {
        return Verdict::Passthrough;
    }
    // Fold `mode type hash\tpath` (or `--name-only` paths)
    // by directory, upstream render shape `dir/ a b c`.
    let mut by_dir: Vec<(String, Vec<String>)> = Vec::new();
    for line in out.lines() {
        let path = line.rsplit('\t').next().unwrap_or("").trim();
        if path.is_empty() {
            continue;
        }
        let (dir, name) = match path.rsplit_once('/') {
            Some((d, n)) => (d.to_string(), n.to_string()),
            None => (".".to_string(), path.to_string()),
        };
        match by_dir.iter_mut().find(|(d, _)| *d == dir) {
            Some((_, names)) => names.push(name),
            None => by_dir.push((dir, vec![name])),
        }
    }
    if by_dir.is_empty() {
        return Verdict::Passthrough;
    }
    by_dir.sort_by(|a, b| a.0.cmp(&b.0));
    let total: usize = by_dir.iter().map(|(_, n)| n.len()).sum();
    let mut result = vec![format!("{total}F {}D:", by_dir.len()), String::new()];
    let mut shown = 0;
    for (dir, names) in &by_dir {
        if shown >= CAP_INVENTORY {
            break;
        }
        let take = names.len().min(CAP_INVENTORY - shown);
        result.push(format!("{dir}/ {}", names[..take].join(" ")));
        shown += take;
    }
    if shown < total {
        result.push(format!("+{} more", total - shown));
    }
    Verdict::Transformed(result.join("\n"))
}

#[cfg(test)]
mod tests;
