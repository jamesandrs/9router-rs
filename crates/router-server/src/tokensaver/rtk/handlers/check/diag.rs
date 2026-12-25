//! Shared pure helpers for R4 test/build/lint families.
//! Adapted behavior from rtk-ai/rtk v1.4.0 Apache
//! `src/cmds/` failure/summary handling: pass noise drops,
//! failure headers + `file:line` diagnostics + exact summary
//! counts survive. No success is synthesized from empty or
//! unrecognized output (stderr may carry the diagnostics;
//! the shell appends it verbatim).

use super::super::{Verdict, strip_ansi, truncate};
use std::collections::BTreeMap;

/// ANSI-stripped, CR-normalized lines.
pub(super) fn clean_lines(out: &str) -> Vec<String> {
    strip_ansi(out)
        .lines()
        .map(|l| l.trim_end_matches('\r').trim_end().to_string())
        .collect()
}

/// First integer immediately before `label` in `line`
/// (`15 passed` -> 15 for label `passed`).
pub(super) fn count_before(line: &str, label: &str) -> Option<usize> {
    let mut prev: Option<usize> = None;
    for word in line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-')) {
        if word == label {
            return prev;
        }
        if let Ok(n) = word.parse::<usize>() {
            prev = Some(n);
        } else if !word.is_empty() {
            // Keep prev across one filler word ("3 tests failed"
            // is handled by callers trying both labels).
            if prev.is_some() && word != "tests" && word != "test" {
                prev = None;
            }
        }
    }
    None
}

/// Any integer in the line, in order.
pub(super) fn numbers(line: &str) -> Vec<usize> {
    line.split(|c: char| !c.is_ascii_digit())
        .filter(|w| !w.is_empty())
        .filter_map(|w| w.parse().ok())
        .collect()
}

pub(super) fn join_trimmed(lines: &[String]) -> String {
    lines.join("\n").trim().to_string()
}

/// Cap a failure body: head lines kept, omission explicit.
/// Headers/locations are never capped by callers.
pub(super) fn cap_body(lines: &[String], cap: usize, indent: &str) -> Vec<String> {
    if lines.len() <= cap {
        return lines
            .iter()
            .map(|l| format!("{indent}{}", truncate(l.trim(), 200)))
            .collect();
    }
    let mut out: Vec<String> = lines[..cap]
        .iter()
        .map(|l| format!("{indent}{}", truncate(l.trim(), 200)))
        .collect();
    out.push(format!("{indent}… +{} more lines", lines.len() - cap));
    out
}

/// One parsed `path:line[:col][:|-] message` diagnostic.
pub(super) struct Diag {
    pub location: String,
    pub message: String,
}

/// Parse `path:line[:col]: message` / `path:line:col - message`
/// / `path(line,col): message`. Path must look like a file
/// (contains `.` or `/`), line must be numeric.
pub(super) fn parse_diag(line: &str) -> Option<Diag> {
    let t = line.trim();
    // path(line,col): message  (tsc / msbuild style)
    if let Some(open) = t.find('(')
        && let Some(close_rel) = t[open..].find("):")
    {
        let inside = &t[open + 1..open + close_rel];
        let mut it = inside.split(',');
        let ln: usize = it.next()?.trim().parse().ok()?;
        let path = &t[..open];
        if looks_like_path(path) {
            let col = it.next().and_then(|c| c.trim().parse::<usize>().ok());
            let location = match col {
                Some(c) => format!("{path}:{ln}:{c}"),
                None => format!("{path}:{ln}"),
            };
            return Some(Diag {
                location,
                message: t[open + close_rel + 2..].trim().to_string(),
            });
        }
    }
    // path:line[:col][:|-] message ; scan colon positions so
    // Windows drive / URL-ish prefixes do not misparse.
    let bytes: Vec<usize> = t.match_indices(':').map(|(i, _)| i).collect();
    for &i in &bytes {
        let rest = &t[i + 1..];
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            continue;
        }
        let path = &t[..i];
        if !looks_like_path(path) {
            continue;
        }
        let after = &rest[digits.len()..];
        // Optional :col
        let (col, msg) = if let Some(stripped) = after.strip_prefix(':') {
            let cd: String = stripped.chars().take_while(char::is_ascii_digit).collect();
            if cd.is_empty() {
                (None, stripped.trim().trim_start_matches('-').trim())
            } else {
                let tail = stripped[cd.len()..]
                    .trim()
                    .trim_start_matches(':')
                    .trim()
                    .trim_start_matches('-')
                    .trim();
                (cd.parse::<usize>().ok(), tail)
            }
        } else {
            (
                None,
                after
                    .trim()
                    .trim_start_matches(':')
                    .trim()
                    .trim_start_matches('-')
                    .trim(),
            )
        };
        if msg.is_empty() {
            continue;
        }
        let location = match col {
            Some(c) => format!("{path}:{digits}:{c}"),
            None => format!("{path}:{digits}"),
        };
        return Some(Diag {
            location,
            message: msg.to_string(),
        });
    }
    None
}

fn looks_like_path(path: &str) -> bool {
    let p = path.trim();
    !p.is_empty()
        && !p.contains(char::is_whitespace)
        && (p.contains('/') || p.contains('.') || p.contains('\\'))
        && !p.starts_with("http")
}

/// Group diagnostics by trailing rule code when present
/// (`... (no-unused-vars)`, `... [E501]`, `error TS2304:`),
/// else by message. Every location is listed (never hide a
/// failure); identical message text is shown once per group.
pub(super) fn group_diags(header: &str, diags: &[Diag]) -> String {
    let mut groups: BTreeMap<String, Vec<&Diag>> = BTreeMap::new();
    for d in diags {
        groups.entry(rule_key(&d.message)).or_default().push(d);
    }
    let mut out = vec![header.to_string()];
    let mut ordered: Vec<(&String, &Vec<&Diag>)> = groups.iter().collect();
    ordered.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
    for (rule, items) in ordered {
        // Rule header carries the first message; locations
        // comma-join per distinct message (every location
        // survives, repeated message text does not).
        let mut by_message: Vec<(&str, Vec<&str>)> = Vec::new();
        for d in items {
            match by_message.iter_mut().find(|(m, _)| *m == d.message) {
                Some((_, locs)) => locs.push(&d.location),
                None => by_message.push((&d.message, vec![&d.location])),
            }
        }
        for (i, (message, locs)) in by_message.iter().enumerate() {
            if i == 0 {
                if *message == rule.as_str() {
                    out.push(format!("  {rule} ({}x)", items.len()));
                } else {
                    out.push(format!(
                        "  {rule} ({}x): {}",
                        items.len(),
                        truncate(message, 120)
                    ));
                }
            } else {
                out.push(format!("    {}", truncate(message, 120)));
            }
            out.push(format!("    {}", locs.join(", ")));
        }
    }
    join_trimmed(&out)
}

fn rule_key(message: &str) -> String {
    let m = message.trim();
    // trailing (rule) or [rule]
    for (open, close) in [('(', ')'), ('[', ']')] {
        if m.ends_with(close)
            && let Some(at) = m.rfind(open)
        {
            let inner = &m[at + 1..m.len() - 1];
            if !inner.is_empty()
                && inner.len() <= 60
                && inner
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_/@.".contains(c))
            {
                return inner.to_string();
            }
        }
    }
    // leading bare code: F401 / E501 / LT01 / TS2304 ...
    if let Some(first) = m.split_whitespace().next() {
        let code = first.trim_end_matches(':');
        if code.len() >= 3
            && code.len() <= 12
            && code.chars().all(|c| c.is_ascii_alphanumeric())
            && code.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && code.chars().any(|c| c.is_ascii_digit())
            && code
                .chars()
                .filter(char::is_ascii_alphabetic)
                .all(|c| c.is_ascii_uppercase())
        {
            return code.to_string();
        }
    }
    // rubocop: C: [Correctable] Style/Rule: message
    if let Some(at) = m.find("] ") {
        let rest = &m[at + 2..];
        if let Some((rule, _)) = rest.split_once(':')
            && rule.contains('/')
            && !rule.contains(char::is_whitespace)
        {
            return rule.to_string();
        }
    }
    // leading CODE: / error CODE: / warning CODE:
    let stripped = m
        .strip_prefix("error ")
        .or_else(|| m.strip_prefix("warning "))
        .unwrap_or(m);
    if let Some((code, _)) = stripped.split_once(':') {
        let code = code.trim();
        if code.len() >= 2
            && code.len() <= 20
            && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && code.chars().any(|c| c.is_ascii_digit())
        {
            return code.to_string();
        }
    }
    truncate(m, 120)
}

pub(super) fn transformed(s: String) -> Verdict {
    if s.trim().is_empty() {
        Verdict::Passthrough
    } else {
        Verdict::Transformed(s)
    }
}
