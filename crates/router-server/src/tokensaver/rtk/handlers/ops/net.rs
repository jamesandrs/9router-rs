//! curl/wget. Adapted from pin `src/cmds/cloud/
//! {curl,wget}_cmd.rs`. curl: JSON bodies pass through
//! (key-redacted), non-JSON bodies cap at 500 bytes +
//! total (upstream TTY-only; the router reader is the
//! agent, semantic), `-i`/`-v` headers kept with auth/
//! cookie values redacted by the ops shell, progress
//! meter dropped, request echo (`>` lines) dropped so
//! credentials in request headers never surface. wget:
//! success/failure one-liner from the printed log
//! (upstream stats the file; size parsed from `Length:`
//! / `saved [n/n]`, semantic), `-O -` body head cap.

use super::super::{Verdict, asks_help};
use super::{clean_lines, redact_json};
use router_core::convert::float64_from_u64;
use serde_json::Value;
use std::fmt::Write as _;

const MAX_RESPONSE_SIZE: usize = 500;

pub(super) fn handle(prog: &str, args: &[String], out: &str) -> (&'static str, Verdict) {
    if asks_help(args) {
        return ("net", Verdict::Passthrough);
    }
    match prog {
        "curl" => ("curl", curl(args, out)),
        "wget" => ("wget", wget(args, out)),
        _ => ("net", Verdict::Unclaimed),
    }
}

fn done(body: String) -> Verdict {
    if body.trim().is_empty() {
        Verdict::Passthrough
    } else {
        Verdict::Transformed(body)
    }
}

fn curl(args: &[String], out: &str) -> Verdict {
    if out.trim().is_empty() {
        return Verdict::Passthrough;
    }
    // Split header block(s) from body: HTTP/ status line,
    // headers, blank line. `-v` prefixes `< ` / `> ` / `* `.
    let mut headers: Vec<String> = Vec::new();
    let mut body_lines: Vec<String> = Vec::new();
    let mut in_headers = false;
    let mut saw_status = false;
    for line in clean_lines(out) {
        let t = line.trim_end();
        if t.starts_with("> ") || t == ">" {
            continue; // request echo: may carry credentials
        }
        let stripped = t
            .strip_prefix("< ")
            .or_else(|| t.strip_prefix("* "))
            .unwrap_or(t);
        if stripped.starts_with("HTTP/") {
            in_headers = true;
            saw_status = true;
            headers.push(stripped.to_string());
            continue;
        }
        if in_headers {
            if stripped.trim().is_empty() {
                in_headers = false;
                continue;
            }
            if stripped.contains(':') && !stripped.starts_with(' ') {
                headers.push(stripped.to_string());
                continue;
            }
            in_headers = false;
        }
        // Progress meter rows.
        let trimmed = stripped.trim_start();
        if trimmed.starts_with("% Total")
            || (trimmed.contains('%')
                && trimmed
                    .split_whitespace()
                    .next()
                    .is_some_and(|w| w.chars().all(|c| c.is_ascii_digit())))
        {
            continue;
        }
        body_lines.push(stripped.to_string());
    }
    let body = body_lines.join("\n");
    let trimmed = body.trim();
    let body_out = if let Ok(mut v) = serde_json::from_str::<Value>(trimmed) {
        redact_json(&mut v);
        serde_json::to_string(&v).unwrap_or_else(|_| trimmed.to_string())
    } else if trimmed.len() < MAX_RESPONSE_SIZE {
        trimmed.to_string()
    } else {
        let mut end = MAX_RESPONSE_SIZE;
        while !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}... ({} bytes total)", &trimmed[..end], trimmed.len())
    };
    let _ = args;
    if saw_status && !headers.is_empty() {
        if body_out.is_empty() {
            done(headers.join("\n"))
        } else {
            done(format!("{}\n\n{}", headers.join("\n"), body_out))
        }
    } else {
        done(body_out)
    }
}

fn compact_url(url: &str) -> String {
    // Strip credentials + query secrets before display.
    let no_userinfo = match url.find("://") {
        Some(pos) => {
            let after = &url[pos + 3..];
            match after.rfind('@') {
                Some(at) if !after[..at].contains('/') => {
                    format!("{}://{}", &url[..pos], &after[at + 1..])
                }
                _ => url.to_string(),
            }
        }
        None => url.to_string(),
    };
    let no_query = no_userinfo
        .split(['?', '#'])
        .next()
        .unwrap_or(&no_userinfo)
        .to_string();
    let without_proto = no_query
        .strip_prefix("https://")
        .or_else(|| no_query.strip_prefix("http://"))
        .unwrap_or(&no_query);
    let chars: Vec<char> = without_proto.chars().collect();
    if chars.len() <= 50 {
        without_proto.to_string()
    } else {
        let prefix: String = chars[..25].iter().collect();
        let suffix: String = chars[chars.len() - 20..].iter().collect();
        format!("{prefix}...{suffix}")
    }
}

fn format_size(bytes: u64) -> String {
    if bytes == 0 {
        "?".to_string()
    } else if bytes < 1024 {
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1}KB", float64_from_u64(bytes) / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1}MB", float64_from_u64(bytes) / (1024.0 * 1024.0))
    } else {
        format!(
            "{:.1}GB",
            float64_from_u64(bytes) / (1024.0 * 1024.0 * 1024.0)
        )
    }
}

fn parse_wget_error(text: &str) -> String {
    for (needle, label) in [
        ("404", "404 Not Found"),
        ("403", "403 Forbidden"),
        ("401", "401 Unauthorized"),
        ("500", "500 Server Error"),
        ("Connection refused", "Connection refused"),
        ("unable to resolve", "DNS lookup failed"),
        ("Name or service not known", "DNS lookup failed"),
        ("timed out", "Connection timed out"),
        ("SSL", "SSL/TLS error"),
        ("certificate", "SSL/TLS error"),
    ] {
        if text.contains(needle) {
            return label.to_string();
        }
    }
    for line in text.lines() {
        let t = line.trim();
        if !t.is_empty() && !t.starts_with("--") {
            return t.chars().take(60).collect::<String>()
                + if t.chars().count() > 60 { "..." } else { "" };
        }
    }
    "Unknown error".to_string()
}

fn wget_stdout(url: &str, out: &str) -> Verdict {
    // Body on stdout; upstream head-10 when >20 lines.
    let lines: Vec<&str> = out.lines().collect();
    if lines.len() > 20 {
        let mut body = format!(
            "{} ok | {} lines | {}\nfirst 10 lines:\n",
            compact_url(url),
            lines.len(),
            format_size(out.len() as u64)
        );
        for line in lines.iter().take(10) {
            let _ = writeln!(body, "{}", truncate_line(line, 100));
        }
        let _ = write!(body, "... +{} more lines", lines.len() - 10);
        return done(body);
    }
    Verdict::Passthrough
}

fn wget_filename(args: &[String], out: &str, url: &str) -> String {
    // Filename: -O arg, `Saving to: 'x'`, else URL tail.
    let mut filename = String::new();
    for (i, arg) in args.iter().enumerate() {
        if (arg == "-O" || arg == "--output-document")
            && let Some(name) = args.get(i + 1)
        {
            filename.clone_from(name);
        }
    }
    if filename.is_empty() {
        for line in out.lines() {
            if (line.contains("Saving to") || line.contains("Sauvegarde en"))
                && let Some(start) = line.find(['\'', '‘', '«'])
                && let Some(end_rel) = line[start + 1..].find(['\'', '’', '»'])
            {
                filename = line[start + 1..start + 1 + end_rel].trim().to_string();
            }
        }
    }
    if filename.is_empty() {
        let tail = url
            .split(['?', '#'])
            .next()
            .unwrap_or(url)
            .rsplit('/')
            .next()
            .unwrap_or("");
        filename = if tail.contains('.') {
            tail.to_string()
        } else {
            "index.html".to_string()
        };
    }
    filename
}

fn wget_size(out: &str) -> u64 {
    // Size: `Length: 1234 (1.2K)` or `saved [1234/1234]`.
    let mut size = 0u64;
    for line in out.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("Length:") {
            size = rest
                .split_whitespace()
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
        }
        if let Some(pos) = line.find("saved [") {
            let inner = &line[pos + 7..];
            if let Some(end) = inner.find(']') {
                size = inner[..end]
                    .split('/')
                    .next()
                    .and_then(|n| n.trim().parse().ok())
                    .unwrap_or(size);
            }
        }
    }
    size
}

fn wget(args: &[String], out: &str) -> Verdict {
    let url = args
        .iter()
        .rev()
        .find(|a| a.contains("://"))
        .map_or("", String::as_str);
    let to_stdout = args
        .windows(2)
        .any(|w| (w[0] == "-O" || w[0] == "--output-document") && w[1] == "-")
        || args.iter().any(|a| a == "-O-" || a == "-qO-");
    if to_stdout {
        return wget_stdout(url, out);
    }
    if out.trim().is_empty() {
        return Verdict::Passthrough;
    }
    let failed = out.contains("ERROR")
        || out.contains("failed:")
        || out.contains("Connection refused")
        || out.contains("unable to resolve");
    if failed {
        return done(format!(
            "{} FAILED: {}",
            compact_url(url),
            parse_wget_error(out)
        ));
    }
    let filename = wget_filename(args, out, url);
    let size = wget_size(out);
    if filename.is_empty() && size == 0 && !out.contains("saved") {
        return Verdict::Unclaimed;
    }
    done(format!(
        "{} ok | {} | {}",
        compact_url(url),
        filename,
        format_size(size)
    ))
}

fn truncate_line(line: &str, max: usize) -> String {
    if line.len() <= max {
        line.to_string()
    } else {
        let t: String = line.chars().take(max.saturating_sub(3)).collect();
        format!("{t}...")
    }
}
