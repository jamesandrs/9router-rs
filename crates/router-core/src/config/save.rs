//! Go-style JSON marshal and atomic config write.
//! Split from `config_store.rs` (slice C); moves only.

use std::collections::BTreeMap;
use std::path::Path;

use super::json::{Json, decode_char};

/// JSON string escaping, Go `encoding/json` style; `html` adds
/// the `<`/`>`/`&` escapes (marshal) vs jsonv's raw form.
pub(super) fn append_json_string(out: &mut String, text: &str, html: bool) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' if !html => out.push_str("\\b"),
            '\u{c}' if !html => out.push_str("\\f"),
            '<' if html => out.push_str("\\u003c"),
            '>' if html => out.push_str("\\u003e"),
            '&' if html => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Go `encoding/json` float64 formatting: shortest round-trip,
/// exponent form outside `[1e-6, 1e21)`.
fn go_json_float(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".to_string()
        } else {
            "0".to_string()
        };
    }
    let abs = value.abs();
    if !(1e-6..1e21).contains(&abs) {
        // Rust LowerExp is shortest round-trip like Go's; Go keeps
        // the exponent sign and drops its leading zero.
        let text = format!("{value:e}");
        let (mantissa, exponent) = text.split_once('e').unwrap_or((text.as_str(), "0"));
        let exponent: i32 = exponent.parse().unwrap_or(0);
        return format!("{mantissa}e{exponent:+}");
    }
    format!("{value}")
}

/// Compact a raw JSON message the way `json.RawMessage` marshals:
/// whitespace removed, HTML characters escaped inside strings,
fn compact_raw(raw: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    let mut in_string = false;
    while i < raw.len() {
        let byte = raw[i];
        if in_string {
            match byte {
                b'"' => {
                    in_string = false;
                    out.push('"');
                    i += 1;
                }
                b'\\' if i + 1 < raw.len() => {
                    out.push('\\');
                    out.push(raw[i + 1] as char);
                    i += 2;
                }
                b'<' => {
                    out.push_str("\\u003c");
                    i += 1;
                }
                b'>' => {
                    out.push_str("\\u003e");
                    i += 1;
                }
                b'&' => {
                    out.push_str("\\u0026");
                    i += 1;
                }
                _ if byte < 0x80 => {
                    out.push(byte as char);
                    i += 1;
                }
                _ => {
                    let (ch, len) = decode_char(&raw[i..]);
                    match ch {
                        '\u{2028}' => out.push_str("\\u2028"),
                        '\u{2029}' => out.push_str("\\u2029"),
                        '\u{fffd}' if len == 1 && raw[i] >= 0x80 => {
                            out.push_str("\\ufffd");
                        }
                        ch => out.push(ch),
                    }
                    i += len;
                }
            }
        } else {
            match byte {
                b' ' | b'\t' | b'\n' | b'\r' => i += 1,
                b'"' => {
                    in_string = true;
                    out.push('"');
                    i += 1;
                }
                _ => {
                    out.push(byte as char);
                    i += 1;
                }
            }
        }
    }
    out
}

/// Marshal a value as Go `encoding/json` marshals the decoded
/// `any` shape: object keys sorted, duplicate keys last-wins,
/// # Errors
/// Returns Go's `json: unsupported value: ...` message.
pub fn go_marshal(value: &Json) -> Result<String, String> {
    let mut out = String::new();
    marshal_into(value, None, 0, &mut out)?;
    Ok(out)
}

/// Marshal with two-space indent (`json.MarshalIndent(v, "", "  ")`),
/// the [`write_json_atomic`] body shape.
/// # Errors
/// Returns Go's `json: unsupported value: ...` message.
pub fn go_marshal_indent(value: &Json) -> Result<String, String> {
    let mut out = String::new();
    marshal_into(value, Some("  "), 0, &mut out)?;
    Ok(out)
}

fn push_indent(out: &mut String, indent: Option<&str>, depth: usize) {
    if let Some(indent) = indent {
        out.push('\n');
        for _ in 0..depth {
            out.push_str(indent);
        }
    }
}

fn marshal_into(
    value: &Json,
    indent: Option<&str>,
    depth: usize,
    out: &mut String,
) -> Result<(), String> {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(true) => out.push_str("true"),
        Json::Bool(false) => out.push_str("false"),
        Json::Number { literal, value } => {
            if value.is_nan() {
                return Err("json: unsupported value: NaN".to_string());
            }
            if value.is_infinite() {
                // A finite literal that overflowed float64 while
                // decoding into `any` is stored as 0 by Go (the
                // decode error is the caller's to check); a
                // genuinely infinite value cannot marshal.
                if literal.parse::<f64>().is_ok_and(f64::is_infinite) {
                    out.push('0');
                    return Ok(());
                }
                return Err(format!(
                    "json: unsupported value: {}Inf",
                    if value.is_sign_negative() { "-" } else { "+" }
                ));
            }
            out.push_str(&go_json_float(*value));
        }
        Json::String(text) => append_json_string(out, text, true),
        Json::Raw(raw) => out.push_str(&compact_raw(raw)),
        Json::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return Ok(());
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_indent(out, indent, depth + 1);
                marshal_into(item, indent, depth + 1, out)?;
            }
            push_indent(out, indent, depth);
            out.push(']');
        }
        Json::Object(members) => {
            // Map shape: last duplicate wins, keys sorted.
            let mut map: BTreeMap<&str, &Json> = BTreeMap::new();
            for (key, member) in members {
                map.insert(key.as_str(), member);
            }
            if map.is_empty() {
                out.push_str("{}");
                return Ok(());
            }
            out.push('{');
            for (i, (key, member)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_indent(out, indent, depth + 1);
                append_json_string(out, key, true);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                marshal_into(member, indent, depth + 1, out)?;
            }
            push_indent(out, indent, depth);
            out.push('}');
        }
    }
    Ok(())
}

/// Go `filepath.Clean` for slash-separated paths.
fn go_clean(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => match parts.last() {
                Some(&"..") | None if !rooted => parts.push(".."),
                Some(_) => {
                    parts.pop();
                }
                None => {}
            },
            part => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if rooted {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// Go `filepath.Dir`.
fn go_dir(path: &str) -> String {
    let split = path.rfind('/').map_or(0, |i| i + 1);
    go_clean(&path[..split])
}

/// Our config file location: `<data_dir>/config.json`.
#[must_use]
pub fn config_file(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("config.json")
}

fn errno_text(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(1) => "operation not permitted".to_string(),
        Some(2) => "no such file or directory".to_string(),
        Some(13) => "permission denied".to_string(),
        Some(17) => "file exists".to_string(),
        Some(20) => "not a directory".to_string(),
        Some(21) => "is a directory".to_string(),
        Some(28) => "no space left on device".to_string(),
        Some(30) => "read-only file system".to_string(),
        Some(36) => "file name too long".to_string(),
        _ => error.to_string(),
    }
}

/// Go `os.MkdirAll(dir, 0o755)` with Go's error shape
/// (`mkdir <path>: <errno>` naming the failing component).
fn mkdir_all_go(dir: &str) -> Result<(), String> {
    if dir.is_empty() || dir == "." {
        return Ok(());
    }
    // Fast path: already a directory. An existing non-directory
    // is Go's `mkdir <path>: not a directory`.
    if let Ok(meta) = std::fs::metadata(dir) {
        if meta.is_dir() {
            return Ok(());
        }
        return Err(format!("mkdir {dir}: not a directory"));
    }
    let parent = go_dir(dir);
    if parent != dir {
        mkdir_all_go(&parent)?;
    }
    match std::fs::create_dir(dir) {
        Ok(()) => Ok(()),
        Err(_) if std::fs::metadata(dir).is_ok_and(|meta| meta.is_dir()) => Ok(()),
        Err(error) => Err(format!("mkdir {dir}: {}", errno_text(&error))),
    }
}

/// Write `body` to `path` atomically, mode `0600`:
/// unique temp in the same directory opened `O_EXCL`
/// (`create_new`, mode set at creation), fsync, rename.
/// A pre-planted symlink at a predictable temp name is
/// never followed — the temp name carries pid + counter
/// plus time and `O_EXCL` refuses any existing entry, so a
/// planted link can at worst force a retry under a new
/// name. Temp is removed on failure.
/// # Errors
/// IO errors from mkdir, temp creation, write or rename.
pub fn write_atomic_0600(path: &Path, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    if let Some(dir) = dir {
        std::fs::create_dir_all(dir)?;
    }
    let name = path.file_name().map_or_else(
        || "config".to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let mut last_error = None;
    for _ in 0..16 {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{name}.{}.{seq}.{stamp}.tmp", std::process::id());
        let tmp = dir.map_or_else(|| Path::new(&tmp_name).to_path_buf(), |d| d.join(&tmp_name));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        match options.open(&tmp) {
            Ok(mut file) => {
                let written = file.write_all(body).and_then(|()| file.sync_all());
                drop(file);
                let result = written.and_then(|()| std::fs::rename(&tmp, path));
                if result.is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
                return result;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last_error = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::AlreadyExists, "temp name collision")
    }))
}

/// Write `data` as indented JSON via an `O_EXCL` temp file
/// + rename, mode `0600` (`config.WriteJSONAtomic`).
/// # Errors
/// Returns Go's error text for marshal, mkdir, write and rename
/// failures.
pub fn write_json_atomic(file: &str, data: &Json) -> Result<(), String> {
    mkdir_all_go(&go_dir(file))?;
    let body = go_marshal_indent(data)?;
    write_atomic_0600(Path::new(file), format!("{body}\n").as_bytes())
        .map_err(|error| format!("open {file}: {}", errno_text(&error)))
}

/// Write a temp file mode `0600` without following a
/// pre-planted symlink: `O_EXCL` creation; an existing
/// entry (stale temp or planted link) is unlinked —
/// unlinking a symlink never touches its target — and
/// creation retried once, still `O_EXCL`, so a link
/// re-planted in between fails instead of being followed.
#[cfg(unix)]
pub(super) fn write_file_0600(path: &str, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let open = || {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
    };
    let mut file = match open() {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::remove_file(path)?;
            open()?
        }
        Err(error) => return Err(error),
    };
    file.write_all(body)
}

#[cfg(not(unix))]
pub(super) fn write_file_0600(path: &str, body: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, body)
}
