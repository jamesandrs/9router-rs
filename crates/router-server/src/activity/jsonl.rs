use std::path::Path;
use std::path::PathBuf;

use serde::Serialize;
use serde_json::Value;

use super::types::Event;

/// One persisted event line, with the original's validation:
/// timestamp number, model/upstream strings, status ok|error,
/// and typed fields (a quoted number rejects the line).
pub(super) fn parse_event_line(line: &str) -> Option<Event> {
    if line.is_empty() {
        return None;
    }
    let raw: Value = serde_json::from_str(line).ok()?;
    let object = raw.as_object()?;
    if !object.get("timestamp")?.is_number()
        || !object.get("model")?.is_string()
        || !object.get("upstream")?.is_string()
    {
        return None;
    }
    let event: Event = serde_json::from_value(raw).ok()?;
    if event.status != "ok" && event.status != "error" {
        return None;
    }
    Some(event)
}

/// Go `json.Marshal`: compact, HTML-escaping `<`, `>`, `&`.
pub(super) fn go_marshal<T: Serialize>(value: &T) -> Option<String> {
    let text = serde_json::to_string(value).ok()?;
    Some(html_escape(&text))
}

pub(super) fn html_escape(text: &str) -> String {
    text.replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
}

/// Indented JSON, temp + rename, mode 0600 (`writeJsonAtomic`).
pub(super) fn write_json_atomic<T: Serialize>(file: &Path, data: &T) -> std::io::Result<()> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_string_pretty(data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    // Go appends ".<pid>.tmp" to the full name, keeping ".json".
    let tmp = PathBuf::from(format!("{}.{}.tmp", file.display(), std::process::id()));
    std::fs::write(&tmp, format!("{}\n", html_escape(&body)))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, file)
}
