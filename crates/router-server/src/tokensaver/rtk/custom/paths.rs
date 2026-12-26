use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};

use super::types::SourceKind;
use super::{MAX_FILE_BYTES, MAX_TEXT_CHARS, PROJECT_PATH_KEY};

pub(super) fn trust_store_path(data_dir: &Path) -> PathBuf {
    data_dir.join("rtk").join("trusted.json")
}

pub(super) fn user_path(data_dir: &Path) -> PathBuf {
    data_dir.join("rtk").join("filters.toml")
}

/// Lexically normalize `.`/`..` without touching disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolve a source's configured file + containment root.
/// `Err(code)` = invalid configuration (never read).
pub(super) fn resolve_path(
    kind: SourceKind,
    data_dir: &Path,
    raw: &Map<String, Value>,
) -> Result<Option<(PathBuf, PathBuf)>, &'static str> {
    match kind {
        SourceKind::User => Ok(Some((user_path(data_dir), data_dir.join("rtk")))),
        SourceKind::Project => {
            let Some(setting) = raw.get(PROJECT_PATH_KEY).and_then(Value::as_str) else {
                return Ok(None);
            };
            let setting = setting.trim();
            if setting.is_empty() {
                return Ok(None);
            }
            if setting.chars().count() > MAX_TEXT_CHARS {
                return Err("path-too-long");
            }
            let configured = Path::new(setting);
            if configured.file_name().is_none_or(|n| n != "filters.toml") {
                return Err("path-not-filters-toml");
            }
            let joined = if configured.is_absolute() {
                normalize(configured)
            } else {
                // Relative project paths anchor at the data
                // dir and may not escape it lexically.
                let base = normalize(data_dir);
                let resolved = normalize(&base.join(configured));
                if !resolved.starts_with(&base) {
                    return Err("path-escapes-data-dir");
                }
                resolved
            };
            let root = joined
                .parent()
                .map_or_else(|| PathBuf::from("/"), Path::to_path_buf);
            Ok(Some((joined, root)))
        }
    }
}

/// Read a source file under containment + bounds.
/// `Ok(None)` = missing; `Err(code)` = invalid, skip whole.
pub(super) fn read_source(path: &Path, root: &Path) -> Result<Option<Vec<u8>>, &'static str> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("unreadable"),
    };
    if !meta.is_file() {
        return Err("not-a-file");
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err("file-too-large");
    }
    // Symlink containment: the canonical file must stay
    // under the canonical configured root and keep the
    // filters.toml basename.
    let (Ok(canon_file), Ok(canon_root)) =
        (std::fs::canonicalize(path), std::fs::canonicalize(root))
    else {
        return Err("unreadable");
    };
    if !canon_file.starts_with(&canon_root)
        || canon_file.file_name().is_none_or(|n| n != "filters.toml")
    {
        return Err("path-escapes-root");
    }
    match std::fs::read(&canon_file) {
        Ok(bytes) if bytes.len() as u64 <= MAX_FILE_BYTES => Ok(Some(bytes)),
        Ok(_) => Err("file-too-large"),
        Err(_) => Err("unreadable"),
    }
}
