use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};

use super::paths::trust_store_path;
use super::types::SourceKind;

/// Trust store: source label -> SHA-256 hex. Corrupt or
/// malformed content reads as empty (fail-open to
/// builtin-only) with a flag for doctor/API warnings.
pub(super) fn read_trust_store(data_dir: &Path) -> (BTreeMap<String, String>, bool) {
    let path = trust_store_path(data_dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return (BTreeMap::new(), false);
    };
    let parsed = serde_json::from_slice::<Value>(&bytes).ok();
    let Some(sources) = parsed
        .as_ref()
        .and_then(|v| v.get("sources"))
        .and_then(Value::as_object)
    else {
        return (BTreeMap::new(), true);
    };
    let mut out = BTreeMap::new();
    for (label, hash) in sources {
        if let Some(hash) = hash.as_str()
            && hash.len() == 64
            && hash.chars().all(|c| c.is_ascii_hexdigit())
            && SourceKind::parse(label).is_some()
        {
            out.insert(label.clone(), hash.to_ascii_lowercase());
        }
    }
    (out, false)
}

pub(super) fn write_trust_store(
    data_dir: &Path,
    store: &BTreeMap<String, String>,
) -> std::io::Result<()> {
    let dir = data_dir.join("rtk");
    std::fs::create_dir_all(&dir)?;
    let body = json!({ "version": 1, "sources": store }).to_string();
    let tmp = dir.join(format!("trusted.json.tmp-{}", std::process::id()));
    {
        use std::io::Write as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, trust_store_path(data_dir))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(
            trust_store_path(data_dir),
            std::fs::Permissions::from_mode(0o600),
        );
    }
    Ok(())
}
