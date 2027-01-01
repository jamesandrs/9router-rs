//! R5 package/cloud/system handler families.
//!
//! Pure transformers adapted from rtk-ai/rtk v1.4.0
//! (`53db0fe`, Apache-2.0 `src/cmds/{js,python,cloud,
//! system}`; see root `NOTICE`, `docs/rtk/README.md`).
//! Claimed names route before TOML; unclaimed shapes fall
//! back to TOML (`uv sync`, `poetry install`); unknown
//! commands pass through. Flag-injection families (JSON
//! reporters, `--format`, `-o json`) are byte-shaped on
//! shaped input and semantic on plain output; the
//! divergence table lives in `docs/rtk/README.md`.
//! Safety shell in `super`: 10MiB cap, never-worse,
//! fail-open, stderr appended secret-redacted with the
//! transform (R6), no content logging. Extra over upstream: transformed output is
//! secret-redacted (auth headers, credential key=value,
//! AWS access-key ids, URL userinfo, Bearer tokens) —
//! upstream filters redact nothing. CLI-meta names
//! (`init gain config discover rewrite bypass verify
//! learn`) are deliberately unclaimed: hooks/stats/
//! config/discovery/exec, excluded in-router. Wired
//! by R6 integration.

mod cloud;
mod container;
mod net;
mod package;
mod wrapper;

#[cfg(test)]
mod tests;

use super::{Verdict, contains_ignore_ascii_case, strip_ansi};
use std::borrow::Cow;
use std::fmt::Write as _;

/// R5 claimed command names: 14 upstream reserved names
/// (`smart aws psql pnpm err test docker kubectl wget
/// format npm npx curl pip`) plus plain spellings
/// upstream rewrites into those handlers (`yarn bun bunx
/// deno pip3 uv oc`). `poetry` stays TOML upstream.
pub const OPS_COMMANDS: &[&str] = &[
    "smart", "aws", "psql", "pnpm", "err", "test", "docker", "kubectl", "wget", "format", "npm",
    "npx", "curl", "pip", "yarn", "bun", "bunx", "deno", "pip3", "uv", "oc", "gt", "ast-grep",
    "nix",
];

/// Reserved names excluded in-router with reason (see
/// coverage table in `docs/rtk/README.md`).
pub const EXCLUDED_RESERVED: &[&str] = &[
    "init", "gain", "config", "discover", "rewrite", "bypass", "verify", "learn",
];

pub(super) fn handle(prog: &str, args: &[String], stdout: &str) -> (&'static str, Verdict) {
    let (name, verdict) = match prog {
        "npm" | "npx" | "bunx" | "pnpm" | "yarn" | "bun" | "deno" | "pip" | "pip3" | "uv" => {
            package::handle(prog, args, stdout)
        }
        "aws" | "docker" | "kubectl" | "oc" | "psql" => cloud::handle(prog, args, stdout),
        "curl" | "wget" => net::handle(prog, args, stdout),
        "smart" | "err" | "test" | "format" | "gt" | "ast-grep" | "nix" => {
            wrapper::handle(prog, args, stdout)
        }
        _ => ("ops", Verdict::Unclaimed),
    };
    // Redaction is part of the transform: a claimed shape
    // whose output carries credentials comes back with
    // the credential values masked, never verbatim.
    let verdict = match verdict {
        Verdict::Transformed(body) => Verdict::Transformed(redact(&body)),
        other => other,
    };
    (name, verdict)
}

/// ANSI-stripped, CR-normalized lines, trailing space cut.
pub(super) fn clean_lines(out: &str) -> Vec<String> {
    strip_ansi(out)
        .lines()
        .map(|l| l.trim_end_matches('\r').trim_end().to_string())
        .collect()
}

pub(super) fn join_trimmed(lines: &[String]) -> String {
    lines.join("\n").trim().to_string()
}

/// Upstream `join_with_overflow`: items plus
/// `… +N more <label>` when total exceeds the cap.
pub(super) fn join_overflow(items: &[String], total: usize, max: usize, label: &str) -> String {
    let mut out = items.join("\n");
    if total > max {
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = write!(out, "… +{} more {label}", total - max);
    }
    out
}

/// True for a key naming credential material.
pub(super) fn secret_key(key: &str) -> bool {
    let k = key.trim_matches(|c: char| !c.is_ascii_alphanumeric());
    // Non-ASCII keys keep the exact lowercase semantics;
    // ASCII keys (the overwhelming common case, checked
    // per `key=value` pair in every transformed line)
    // compare case-insensitively without allocating.
    if !k.is_ascii() {
        let lowered = k.to_lowercase();
        return SECRET_NEEDLES.iter().any(|needle| lowered.contains(needle));
    }
    SECRET_NEEDLES
        .iter()
        .any(|needle| contains_ignore_ascii_case(k, needle))
}

const SECRET_NEEDLES: &[&str] = &[
    "secret",
    "password",
    "passwd",
    "token",
    "apikey",
    "api_key",
    "api-key",
    "accesskey",
    "access_key",
    "privatekey",
    "private_key",
    "credential",
    "authorization",
    "cookie",
    "sessionkey",
    "session_key",
    "clientsecret",
    "client_secret",
];

/// Mask credential values in transformed output. Line
/// oriented: auth/cookie headers, `key=value` /
/// `key: value` with a secret-named key, AWS access-key
/// ids (`AKIA`/`ASIA` + 16), `Bearer <token>`, and URL
/// userinfo (`scheme://user:pass@host`). Values already
/// masked or empty stay. Everything else verbatim.
pub(super) fn redact(text: &str) -> String {
    // Word-splitting renders can put `Bearer` and its
    // token on separate lines (R9 fuzz, ls): a bare
    // token line right after a Bearer/Authorization
    // line is masked too.
    //
    // This runs over every transformed tool output in
    // history on every request, so clean lines (no
    // `:`/`=` separator, no AWS-id or Bearer marker —
    // nothing any stage below could mask) are copied
    // verbatim into the one output buffer instead of
    // allocating per stage per line.
    let mut mask_next = false;
    let mut out = String::with_capacity(text.len());
    let mut first = true;
    for line in text.lines() {
        if !first {
            out.push('\n');
        }
        first = false;
        let trimmed = line.trim();
        if mask_next
            && trimmed.len() >= 8
            && !trimmed.contains(char::is_whitespace)
            && trimmed != "[REDACTED]"
        {
            mask_next = false;
            out.push_str("[REDACTED]");
            continue;
        }
        mask_next = trimmed.eq_ignore_ascii_case("bearer")
            || trimmed.eq_ignore_ascii_case("authorization: [redacted]")
            || trimmed.eq_ignore_ascii_case("authorization:");
        if line.contains([':', '='])
            || line.contains("AKIA")
            || line.contains("ASIA")
            || contains_ignore_ascii_case(line, "bearer")
        {
            out.push_str(&redact_line(line));
        } else {
            out.push_str(line);
        }
    }
    if text.ends_with('\n') && !text.is_empty() {
        out.push('\n');
    }
    out
}

fn redact_line(line: &str) -> Cow<'_, str> {
    let mut out = redact_url_userinfo(line);
    if let Cow::Owned(next) = redact_aws_key_ids(&out) {
        out = Cow::Owned(next);
    }
    if let Cow::Owned(next) = redact_bearer(&out) {
        out = Cow::Owned(next);
    }
    // Header form: `Name: value` (curl -i/-v, env dumps).
    if let Some((name, _)) = out.split_once(':') {
        let n = name.trim().trim_start_matches(['<', '>', '*', ' ']);
        if secret_key(n) && !n.contains(' ') && n.len() <= 40 && !out.contains("://") {
            let idx = out.find(':').unwrap_or(0);
            return Cow::Owned(format!("{}: [REDACTED]", &out[..idx]));
        }
    }
    if let Cow::Owned(masked) = redact_secret_values(&out) {
        out = Cow::Owned(masked);
    }
    out
}

/// Mask every `key=value` / `"key": "value"` pair with a
/// secret-named key anywhere in the line. R9 fuzz found
/// the first-separator-only check leaked when a handler
/// joined lines (`===` banner before `api_key=...` on
/// one rendered line); scan all separators, mask each
/// value token, keep the rest of the line verbatim.
fn redact_secret_values(line: &str) -> Cow<'_, str> {
    // Lazily allocated: `out` stays `None` (borrowed
    // passthrough) until the first value actually masks.
    let mut out: Option<String> = None;
    let mut rest = line;
    loop {
        let Some(pos) = rest.find(['=', ':']) else {
            return match out {
                Some(mut out) => {
                    out.push_str(rest);
                    Cow::Owned(out)
                }
                None => Cow::Borrowed(line),
            };
        };
        let sep = rest[pos..].chars().next().unwrap_or('=');
        let key = rest[..pos]
            .rsplit(|c: char| c.is_whitespace() || matches!(c, '{' | ',' | ';' | '('))
            .next()
            .unwrap_or("");
        let after = &rest[pos + sep.len_utf8()..];
        let value = after.trim_start_matches([' ', '\t', '"', '\'']);
        if !secret_key(key) || key.len() > 48 || value.is_empty() || value.starts_with("[REDACTED]")
        {
            if let Some(out) = &mut out {
                out.push_str(&rest[..pos + sep.len_utf8()]);
            }
            rest = after;
            continue;
        }
        let value_len = value
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '}' | ')'))
            .unwrap_or(value.len());
        let out = out.get_or_insert_with(|| line[..line.len() - rest.len()].to_string());
        out.push_str(&rest[..pos]);
        out.push(sep);
        out.push_str(" [REDACTED]");
        rest = &value[value_len..];
    }
}

fn redact_url_userinfo(line: &str) -> Cow<'_, str> {
    if !line.contains("://") {
        return Cow::Borrowed(line);
    }
    let mut out: Option<String> = None;
    let mut rest = line;
    while let Some(pos) = rest.find("://") {
        let after = &rest[pos + 3..];
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']'))
            .unwrap_or(after.len());
        let authority = &after[..end];
        if let Some(at) = authority.rfind('@') {
            let out = out.get_or_insert_with(|| line[..line.len() - rest.len()].to_string());
            out.push_str(&rest[..pos + 3]);
            out.push_str("[REDACTED]@");
            rest = &after[at + 1..];
        } else {
            if let Some(out) = &mut out {
                out.push_str(&rest[..pos + 3]);
            }
            rest = after;
        }
    }
    match out {
        Some(mut out) => {
            out.push_str(rest);
            Cow::Owned(out)
        }
        None => Cow::Borrowed(line),
    }
}

fn redact_aws_key_ids(line: &str) -> Cow<'_, str> {
    if !line.contains("AKIA") && !line.contains("ASIA") {
        return Cow::Borrowed(line);
    }
    let mut out: Option<String> = None;
    let mut rest = line;
    loop {
        let candidate = ["AKIA", "ASIA"]
            .iter()
            .filter_map(|prefix| rest.find(prefix))
            .min();
        let Some(pos) = candidate else {
            break;
        };
        let is_id = pos + 20 <= rest.len()
            && rest.as_bytes()[pos + 4..pos + 20]
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        if is_id {
            let out = out.get_or_insert_with(|| line[..line.len() - rest.len()].to_string());
            out.push_str(&rest[..pos]);
            out.push_str("[REDACTED-AWS-KEY-ID]");
            rest = &rest[pos + 20..];
        } else {
            if let Some(out) = &mut out {
                out.push_str(&rest[..=pos]);
            }
            rest = &rest[pos + 1..];
        }
    }
    match out {
        Some(mut out) => {
            out.push_str(rest);
            Cow::Owned(out)
        }
        None => Cow::Borrowed(line),
    }
}

fn redact_bearer(line: &str) -> Cow<'_, str> {
    // All occurrences: joined-line renders can carry
    // several Authorization values on one line (R9).
    // Case-insensitive search without lowercasing the
    // whole line first; allocation only on a real mask.
    let mut out: Option<String> = None;
    let mut rest = line;
    while let Some(pos) = find_ignore_ascii_case(rest, "bearer ") {
        let start = pos + "bearer ".len();
        let tail = &rest[start..];
        let tok_len = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\''))
            .unwrap_or(tail.len());
        if tok_len < 8 {
            if let Some(out) = &mut out {
                out.push_str(&rest[..start]);
            }
            rest = tail;
            continue;
        }
        let out = out.get_or_insert_with(|| line[..line.len() - rest.len()].to_string());
        out.push_str(&rest[..pos]);
        out.push_str("Bearer [REDACTED]");
        rest = &tail[tok_len..];
    }
    match out {
        Some(mut out) => {
            out.push_str(rest);
            Cow::Owned(out)
        }
        None => Cow::Borrowed(line),
    }
}

/// Byte offset of the first case-insensitive ASCII
/// match; `needle` must already be lowercase ASCII.
fn find_ignore_ascii_case(haystack: &str, needle: &str) -> Option<usize> {
    let (h, n) = (haystack.as_bytes(), needle.as_bytes());
    if n.len() > h.len() {
        return None;
    }
    h.iter()
        .enumerate()
        .filter(|(_, byte)| byte.eq_ignore_ascii_case(&n[0]))
        .find(|(i, _)| {
            h.get(*i..*i + n.len())
                .is_some_and(|window| window.eq_ignore_ascii_case(n))
        })
        .map(|(i, _)| i)
}

/// Recursively mask secret-named JSON values in place
/// (aws generic / curl JSON bodies).
pub(super) fn redact_json(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, val) in map.iter_mut() {
                if secret_key(key) {
                    *val = serde_json::Value::String("[REDACTED]".to_string());
                } else {
                    redact_json(val);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_json(item);
            }
        }
        serde_json::Value::String(s) => {
            *s = redact_line(s).into_owned();
        }
        _ => {}
    }
}

/// Cap a list at 20 with upstream overflow line.
pub(super) fn capped(lines: Vec<String>, label: &str) -> String {
    let total = lines.len();
    join_overflow(
        &lines.into_iter().take(20).collect::<Vec<_>>(),
        total,
        20,
        label,
    )
}
