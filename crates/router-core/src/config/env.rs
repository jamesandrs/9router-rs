//! `<data_dir>/.env`: generated on first launch
//! (`serve`/`start`), loaded on every command, never
//! overwritten once present.
//!
//! Own 9router-rs surface (U1): no other router's config is
//! read or imported. Only the known keys below are honored;
//! the real process environment always wins over file
//! values, and a blank value counts as absent. The data
//! directory itself is resolved before this file can be
//! found, so `ROUTER_DATA_DIR` is deliberately not a file
//! key (no circular lookup).
//!
//! A fresh file carries a generated `ROUTER_MASTER_KEY`
//! (base64, 32 random bytes) so the credential vault seals
//! plaintext slots with zero manual setup. When sealed
//! slots already exist the master line is left blank and
//! commented instead: inventing a new master would imply
//! it can open material sealed under a different key. The
//! operator pastes the real master there (or keeps it in
//! the process environment, which wins).

use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Keys honored from `.env`. Anything else is ignored.
pub const KNOWN_KEYS: [&str; 11] = [
    "ROUTER_HOST",
    "ROUTER_PORT",
    "ROUTER_MASTER_KEY",
    "ROUTER_MASTER_KEY_PREVIOUS",
    "ROUTER_KILO_API_KEY",
    "ROUTER_KILO_MODELS",
    "ROUTER_CATALOG_SYNC",
    "ROUTER_ACTIVITY_DB",
    "ROUTER_ZEN_ROTATION",
    "ALLOW_PRIVATE_NETWORKING",
    "AUTH_COOKIE_SECURE",
];

/// File values loaded once per process (first config load
/// wins; the CLI runs one command per process). Readers go
/// through [`value`] so the process environment keeps
/// precedence without mutating it (`unsafe_code` is
/// forbidden workspace-wide, so no `set_var`).
static FILE_VALUES: OnceLock<BTreeMap<String, String>> = OnceLock::new();

/// Effective value for a known key: process environment
/// first, then the loaded `.env` file. Blank is absent.
#[must_use]
pub fn value(key: &str) -> Option<String> {
    if let Ok(raw) = std::env::var(key)
        && !raw.trim().is_empty()
    {
        return Some(raw);
    }
    FILE_VALUES
        .get()
        .and_then(|values| values.get(key))
        .filter(|raw| !raw.trim().is_empty())
        .cloned()
}

/// Whether the process environment itself sets `key`.
#[must_use]
pub fn process_sets(key: &str) -> bool {
    std::env::var(key).is_ok_and(|raw| !raw.trim().is_empty())
}

/// Install parsed file values for [`value`] readers.
pub fn install(values: &BTreeMap<String, String>) {
    let _ = FILE_VALUES.set(values.clone());
}

/// What one `.env` load/create found. Counts and presence
/// only — never a secret value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadReport {
    pub path: PathBuf,
    pub present: bool,
    pub created: bool,
    /// Unix mode bits (`0o777` mask) when present.
    pub mode: Option<u32>,
    /// A non-blank master key sits in the file.
    pub master_in_file: bool,
    /// Malformed-line warnings (line numbers, no content).
    pub warnings: Vec<String>,
    /// Parsed known-key values from the file.
    pub values: BTreeMap<String, String>,
}

impl LoadReport {
    /// Merged lookup: process environment wins.
    #[must_use]
    pub fn merged(&self, key: &str) -> Option<String> {
        if let Ok(raw) = std::env::var(key)
            && !raw.trim().is_empty()
        {
            return Some(raw);
        }
        self.values
            .get(key)
            .filter(|raw| !raw.trim().is_empty())
            .cloned()
    }
}

/// The `.env` location inside a data directory.
#[must_use]
pub fn file_path(data_dir: &Path) -> PathBuf {
    data_dir.join(".env")
}

/// Parse `.env` text: `KEY=value` lines, `#` comments,
/// optional `export ` prefix, optional single/double
/// quotes around the value. Unknown keys are ignored;
/// malformed lines warn by line number only (the line may
/// carry a secret, so it is never echoed). Inline comments
/// are not stripped — values may contain `#`.
#[must_use]
pub fn parse(text: &str) -> (BTreeMap<String, String>, Vec<String>) {
    let mut values = BTreeMap::new();
    let mut warnings = Vec::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map_or(line, str::trim_start);
        let Some((key, raw_value)) = line.split_once('=') else {
            warnings.push(format!(".env line {} ignored (want KEY=value)", index + 1));
            continue;
        };
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            warnings.push(format!(".env line {} ignored (bad key)", index + 1));
            continue;
        }
        if !KNOWN_KEYS.contains(&key) {
            continue;
        }
        let mut value = raw_value.trim();
        if value.len() >= 2
            && ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
        {
            value = &value[1..value.len() - 1];
        }
        values.insert(key.to_string(), value.to_string());
    }
    (values, warnings)
}

fn mode_of(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path)
            .ok()
            .map(|meta| meta.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn read_report(path: PathBuf, created: bool) -> LoadReport {
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let (values, mut warnings) = parse(&text);
    let mode = mode_of(&path);
    if let Some(mode) = mode
        && mode & 0o077 != 0
    {
        warnings.push(format!(
            ".env mode {mode:o} is group/other accessible; chmod 600 {}",
            path.display()
        ));
    }
    let master_in_file = values
        .get("ROUTER_MASTER_KEY")
        .is_some_and(|raw| !raw.trim().is_empty());
    LoadReport {
        path,
        present: true,
        created,
        mode,
        master_in_file,
        warnings,
        values,
    }
}

/// Load `<data_dir>/.env` if present (no creation).
#[must_use]
pub fn load(data_dir: &Path) -> LoadReport {
    let path = file_path(data_dir);
    if path.exists() {
        read_report(path, false)
    } else {
        LoadReport {
            path,
            ..LoadReport::default()
        }
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(B64[(b[0] >> 2) as usize] as char);
        out.push(B64[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn generated_master() -> Option<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .ok()?
        .read_exact(&mut bytes)
        .ok()?;
    Some(base64(&bytes))
}

fn fresh_content(master: Option<&str>) -> String {
    let master_line = match master {
        Some(key) => format!("ROUTER_MASTER_KEY={key}"),
        None => "# Sealed credential slots already exist, so no master\n\
                 # key was generated: a new one could not open them.\n\
                 # Paste the existing master key here to use the file.\n\
                 #ROUTER_MASTER_KEY="
            .to_string(),
    };
    format!(
        "# 9router-rs environment — generated on first launch.\n\
         # Edit freely; this file is never overwritten. Values in\n\
         # the real process environment win over values here.\n\
         # The data directory is resolved before this file loads,\n\
         # so ROUTER_DATA_DIR belongs in the process environment.\n\
         \n\
         # Credential vault master key (base64, 32 bytes). Keep\n\
         # this file private (mode 600): whoever holds the key\n\
         # and config.json can open sealed credential slots.\n\
         {master_line}\n\
         #ROUTER_MASTER_KEY_PREVIOUS=\n\
         \n\
         # Bind (defaults 127.0.0.1:20128). Non-loopback binds\n\
         # need login on, a changed password and an active key.\n\
         #ROUTER_HOST=127.0.0.1\n\
         #ROUTER_PORT=20128\n\
         \n\
         # Optional lanes and switches.\n\
         #ROUTER_KILO_API_KEY=\n\
         #ROUTER_KILO_MODELS=\n\
         #ROUTER_CATALOG_SYNC=\n\
         # ROUTER_ACTIVITY_DB is deprecated/ignored (activity is sqlite-only; =off no longer selects JSONL).\n\
         #ROUTER_ACTIVITY_DB=\n\
         #ROUTER_ZEN_ROTATION=\n\
         #ALLOW_PRIVATE_NETWORKING=\n\
         #AUTH_COOKIE_SECURE=\n"
    )
}

/// First-launch creation: write `<data_dir>/.env` mode
/// 0600 when absent, never overwrite an existing file.
/// `generate_master` is false when sealed slots already
/// exist (see module docs); the master line then stays
/// blank/commented and the report warns.
#[must_use]
pub fn ensure(data_dir: &Path, generate_master: bool) -> LoadReport {
    let path = file_path(data_dir);
    if path.exists() {
        return read_report(path, false);
    }
    if std::fs::create_dir_all(data_dir).is_err() {
        return LoadReport {
            path,
            warnings: vec![".env not created (data dir unwritable)".to_string()],
            ..LoadReport::default()
        };
    }
    let master = if generate_master {
        generated_master()
    } else {
        None
    };
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    match options.open(&path) {
        Ok(mut file) => {
            if file
                .write_all(fresh_content(master.as_deref()).as_bytes())
                .is_err()
            {
                return LoadReport {
                    path,
                    warnings: vec![".env write failed".to_string()],
                    ..LoadReport::default()
                };
            }
            let mut report = read_report(path, true);
            if !generate_master {
                report.warnings.push(
                    ".env created without a master key: sealed slots \
                     already exist; paste the existing \
                     ROUTER_MASTER_KEY into .env or keep it in the \
                     process environment"
                        .to_string(),
                );
            }
            report
        }
        // Lost a create race: the winner's file stands.
        Err(_) if path.exists() => read_report(path, false),
        Err(_) => LoadReport {
            path,
            warnings: vec![".env not created (open failed)".to_string()],
            ..LoadReport::default()
        },
    }
}

/// Doctor line: presence, mode and master-set counts only.
#[must_use]
pub fn doctor_line(data_dir: &Path) -> String {
    let report = load(data_dir);
    if !report.present {
        return format!(
            "env:      {} absent (generated mode 600 on first serve/start)",
            report.path.display()
        );
    }
    let mode = report
        .mode
        .map_or_else(|| "unknown".to_string(), |mode| format!("{mode:o}"));
    let master = if process_sets("ROUTER_MASTER_KEY") {
        "master key set (process env wins)"
    } else if report.master_in_file {
        "master key set (.env)"
    } else {
        "no master key (vault sealing off)"
    };
    let warn = if report.mode.is_some_and(|mode| mode & 0o077 != 0) {
        " WARNING group/other accessible, chmod 600"
    } else {
        ""
    };
    format!(
        "env:      {} present mode {mode}, {master}{warn}",
        report.path.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "env-file-test-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn parse_known_quotes_comments_and_malformed() {
        let (values, warnings) = parse(
            "# comment\n\
             ROUTER_PORT=17070\n\
             export ROUTER_HOST=\"127.0.0.1\"\n\
             UNKNOWN_KEY=ignored\n\
             not-a-pair secret-value\n\
             ROUTER_MASTER_KEY='abc#def'\n\
             bad-key=1\n",
        );
        assert_eq!(values["ROUTER_PORT"], "17070");
        assert_eq!(values["ROUTER_HOST"], "127.0.0.1");
        assert_eq!(values["ROUTER_MASTER_KEY"], "abc#def");
        assert!(!values.contains_key("UNKNOWN_KEY"));
        assert_eq!(warnings.len(), 2);
        assert!(warnings.iter().all(|w| !w.contains("secret-value")));
    }

    #[test]
    fn ensure_creates_0600_idempotent_never_overwrites() {
        let dir = temp_dir("create");
        let first = ensure(&dir, true);
        assert!(first.created && first.present && first.master_in_file);
        #[cfg(unix)]
        assert_eq!(first.mode, Some(0o600));
        let body = std::fs::read(&first.path).expect("read env");
        let master = first.values["ROUTER_MASTER_KEY"].clone();
        assert_eq!(master.len(), 44, "base64 32 bytes");
        let second = ensure(&dir, true);
        assert!(!second.created);
        assert_eq!(std::fs::read(&second.path).expect("reread"), body);
        assert_eq!(second.values["ROUTER_MASTER_KEY"], master);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_sealed_existing_leaves_master_blank() {
        let dir = temp_dir("sealed");
        let report = ensure(&dir, false);
        assert!(report.created && !report.master_in_file);
        assert!(report.warnings.iter().any(|w| w.contains("sealed")));
        let body = std::fs::read_to_string(&report.path).expect("read env");
        assert!(body.contains("#ROUTER_MASTER_KEY="));
        assert!(!body.lines().any(|l| l.starts_with("ROUTER_MASTER_KEY=")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
