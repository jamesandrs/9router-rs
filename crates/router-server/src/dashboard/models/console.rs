//! Console log tail/stream views.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::{Value, json};

use crate::dashboard::api::format_rfc3339;

// ---------- console logs ----------

/// Normalize a level spelling to debug/info/warn/error;
/// unknown spellings read as info (Go's zero-Level
/// fallback).
#[must_use]
pub fn normalize_console_level(level: &str) -> &'static str {
    match level.trim().to_lowercase().as_str() {
        "debug" | "trace" | "dbg" => "debug",
        "warn" | "warning" | "wrn" => "warn",
        "error" | "err" => "error",
        _ => "info",
    }
}

/// `GET /api/translator/console-logs/level`:
/// `{success: true, level}` for the configured level the
/// parent passes (`EnvFilter` spelling normalized).
#[must_use]
pub fn console_level_view(level: &str) -> Value {
    json!({ "success": true, "level": normalize_console_level(level) })
}

fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Shape raw log lines into Go console entries
/// `{time, level, line}`. Recognizes tracing-fmt lines
/// (`<rfc3339> LEVEL target: msg`), Go-rendered lines
/// (`INF [tag] msg`), and JSON lines; anything else is an
/// info entry stamped `fallback_time`.
pub fn console_entries_from_lines(lines: &[String], fallback_time: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut last_time = fallback_time.to_string();
    for raw_line in lines {
        let line = strip_ansi(raw_line);
        let line = line.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(line) {
            let text = |keys: &[&str]| {
                keys.iter()
                    .find_map(|key| obj.get(*key).and_then(Value::as_str))
                    .unwrap_or_default()
                    .to_string()
            };
            let time = text(&["time", "timestamp", "ts"]);
            if !time.is_empty() {
                last_time = time;
            }
            out.push(json!({
                "time": last_time,
                "level": normalize_console_level(&text(&["level"])),
                "line": text(&["line", "message", "msg"]),
            }));
            continue;
        }
        let mut parts = line.splitn(3, char::is_whitespace);
        let first = parts.next().unwrap_or_default();
        // Go-rendered: `INF [tag] msg`.
        if matches!(first, "DBG" | "INF" | "WRN" | "ERR") {
            out.push(json!({
                "time": last_time,
                "level": normalize_console_level(first),
                "line": line,
            }));
            continue;
        }
        // tracing-fmt: `<timestamp> LEVEL target: msg`
        // (level may be padded, producing empty splits).
        let rest = line[first.len()..].trim_start();
        let level_token = rest.split_whitespace().next().unwrap_or_default();
        if first.contains('T')
            && first.chars().next().is_some_and(|ch| ch.is_ascii_digit())
            && matches!(level_token, "DEBUG" | "INFO" | "WARN" | "ERROR" | "TRACE")
        {
            last_time = first.to_string();
            let message = rest[level_token.len()..].trim_start();
            out.push(json!({
                "time": last_time,
                "level": normalize_console_level(level_token),
                "line": message,
            }));
            continue;
        }
        out.push(json!({
            "time": last_time,
            "level": "info",
            "line": line,
        }));
    }
    out
}

/// Read the last `limit` lines of the daemon log file
/// (tail window 512KiB). A missing
/// or unreadable file is an empty tail, not an error
/// (Go's tail endpoint treats missing as empty).
pub fn console_log_tail(log_path: &Path, limit: usize) -> Vec<String> {
    let limit = if limit == 0 { 200 } else { limit.min(1000) };
    let Ok(mut file) = std::fs::File::open(log_path) else {
        return Vec::new();
    };
    let Ok(metadata) = file.metadata() else {
        return Vec::new();
    };
    let window = 512 * 1024_u64;
    let start = metadata.len().saturating_sub(window);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0); // partial first line of the window
    }
    if lines.len() > limit {
        lines.drain(..lines.len() - limit);
    }
    lines
}

/// `GET /api/translator/console-logs`: `{success: true,
/// logs: [entries]}` tailing `<data_dir>/9router-rs.log`.
#[must_use]
pub fn console_logs_view(log_path: &Path, limit: usize, now_ms: i64) -> Value {
    let lines = console_log_tail(log_path, limit);
    let entries = console_entries_from_lines(&lines, &format_rfc3339(now_ms));
    json!({ "success": true, "logs": entries })
}

/// SSE init frame for `GET /api/translator/console-logs/
/// stream`; Go sends it only when the buffer is nonempty.
/// The parent owns the transport (line/clear frames and
/// the 25s ping are its wiring).
#[must_use]
pub fn console_stream_init_frame(entries: &[Value]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    Some(format!(
        "data: {}\n\n",
        json!({ "type": "init", "entries": entries })
    ))
}

/// SSE line frame for one new console entry.
#[must_use]
pub fn console_stream_line_frame(entry: &Value) -> String {
    format!("data: {}\n\n", json!({ "type": "line", "entry": entry }))
}

/// SSE clear frame (console buffer cleared).
#[must_use]
pub fn console_stream_clear_frame() -> String {
    format!("data: {}\n\n", json!({ "type": "clear" }))
}
