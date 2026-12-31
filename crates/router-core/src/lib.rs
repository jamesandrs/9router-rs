//! Core types shared by every 9router-rs crate: configuration and errors.
//!
//! Provider and translation behavior lives in its own crate and is
//! ported unit by unit under rust-anything (see `docs/PORTING.md`).
//! Stored configuration (`<data_dir>/config.json`) is
//! [`config_store`]; the first-launch `<data_dir>/.env`
//! file is [`config::env`]. Both are 9router-rs's own:
//! no other router's config is read or imported.

pub mod config;
pub mod convert;
/// Historical public path for [`config::store`].
pub use config::store as config_store;
pub mod pricing;
pub mod sha256;
pub mod vault;

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::PathBuf;

use serde::Serialize;

use config_store::StoredConfig;

/// Runtime configuration, resolved from the environment and the
/// stored config file with defaults that need no setup:
/// `9router-rs serve` works with zero configuration.
///
/// Precedence for the bind address: `ROUTER_HOST`/`ROUTER_PORT`
/// env (and the CLI `--port`, applied by the caller) win over the
/// config file; the file's `bind`/`port` apply only when the file
/// explicitly sets them, so a config file that only carries
/// combos/retry never moves the default `127.0.0.1:20128` bind,
/// and no config file changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Config {
    /// Address the HTTP server binds. Env: `ROUTER_HOST`, `ROUTER_PORT`.
    pub bind: SocketAddr,
    /// Directory for runtime state and `config.json`.
    /// Env: `ROUTER_DATA_DIR`; default `~/.9router-rs`.
    pub data_dir: PathBuf,
    /// Normalized stored config (`<data_dir>/config.json`, or
    /// defaults when absent/invalid).
    pub stored: StoredConfig,
    /// The config file existed but was not a valid config object;
    /// defaults are in effect.
    pub config_invalid: bool,
    /// Port pinned by CLI flag or `ROUTER_PORT` (dashboard
    /// `flags.port`; a restart would keep it).
    pub port_flag: bool,
    /// Bind pinned by `ROUTER_HOST` (dashboard `flags.bind`).
    pub bind_flag: bool,
    /// Credential vault (1b); master key from the process
    /// environment or `<data_dir>/.env` (process wins).
    #[serde(skip)]
    pub vault: vault::Vault,
    /// `.env` load/create report (presence/mode/counts).
    #[serde(skip)]
    pub env_file: config::env::LoadReport,
}

/// Default state directory: `~/.9router-rs`, so `start --bg`,
/// `stop` and `status` agree on the pid file with no env setup
/// (a relative `./data` default made `stop` miss the pid file
/// whenever `start` ran with `ROUTER_DATA_DIR` set). Falls back
/// to `./data` only when `HOME` is unset or empty.
fn default_data_dir(home: Option<std::ffi::OsString>) -> PathBuf {
    match home {
        Some(home) if !home.is_empty() => PathBuf::from(home).join(".9router-rs"),
        _ => PathBuf::from("data"),
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([127, 0, 0, 1], 20128)),
            data_dir: default_data_dir(std::env::var_os("HOME")),
            stored: config_store::default_config(),
            config_invalid: false,
            port_flag: false,
            bind_flag: false,
            vault: vault::Vault::disabled(),
            env_file: config::env::LoadReport::default(),
        }
    }
}

impl Config {
    /// Read configuration from the environment and the stored
    /// config file, falling back to defaults.
    ///
    /// # Errors
    /// Returns [`Error::Config`] when an env value is present but invalid.
    pub fn from_env() -> Result<Self, Error> {
        Self::from_env_inner(false, false)
    }

    /// Read-only variant for `doctor`: never creates
    /// `.env` and never migrates plaintext credential
    /// slots to sealed (that write belongs to
    /// serve/start); sealed slots are opened in memory
    /// only so counts/errors stay truthful.
    ///
    /// # Errors
    /// Returns [`Error::Config`] when an env value is present but invalid.
    pub fn from_env_readonly() -> Result<Self, Error> {
        Self::from_env_inner(false, true)
    }

    /// First-launch variant for `serve`/`start`: creates
    /// `<data_dir>/.env` (mode 0600, generated master key)
    /// when absent — fresh and existing installs alike —
    /// then loads it. Never overwrites an existing file.
    ///
    /// # Errors
    /// Returns [`Error::Config`] when an env value is present but invalid.
    pub fn from_env_launch() -> Result<Self, Error> {
        Self::from_env_inner(true, false)
    }

    fn from_env_inner(create_env: bool, read_only: bool) -> Result<Self, Error> {
        let mut config = Self::default();
        if let Ok(dir) = std::env::var("ROUTER_DATA_DIR") {
            config.data_dir = PathBuf::from(dir);
        }
        let (mut stored, invalid) =
            config_store::load_file(&config_store::config_file(&config.data_dir));
        config.config_invalid = invalid;
        // `.env` (U1): generated on first launch, loaded on
        // every command, process environment wins. Sealed
        // slots already present means no master is invented
        // (it could not open them); the file then carries a
        // blank commented master line and a warning.
        let sealed = config_store::sealed_slot_count(&config.data_dir);
        config.env_file = if create_env {
            config::env::ensure(&config.data_dir, sealed == 0)
        } else {
            config::env::load(&config.data_dir)
        };
        for warning in &config.env_file.warnings {
            let _ = writeln!(std::io::stderr().lock(), "9router-rs: {warning}");
        }
        if config.env_file.created {
            let _ = writeln!(
                std::io::stderr().lock(),
                "9router-rs: created {} (mode 600{})",
                config.env_file.path.display(),
                if config.env_file.master_in_file {
                    ", generated ROUTER_MASTER_KEY"
                } else {
                    ""
                }
            );
        }
        config::env::install(&config.env_file.values);
        // Vault (1b): open sealed slots, migrate plaintext
        // when a master key is set (process env or `.env`).
        config.vault = vault::Vault::from_values(
            config.env_file.merged(vault::MASTER_KEY_ENV).as_deref(),
            config
                .env_file
                .merged(vault::PREVIOUS_MASTER_KEY_ENV)
                .as_deref(),
        );
        if read_only {
            resolve_vault_readonly(&config.data_dir, &mut stored, &config.vault);
        } else {
            for line in config_store::apply_vault(&config.data_dir, &mut stored, &config.vault) {
                let _ = writeln!(std::io::stderr().lock(), "9router-rs: {line}");
            }
        }
        // File bind/port only when explicitly set and usable; an
        // unusable stored value keeps the default (doctor shows
        // the stored value next to the effective bind).
        if stored.file_sets("bind")
            && let Ok(ip) = stored.bind.parse()
        {
            config.bind.set_ip(ip);
        }
        if stored.file_sets("port")
            && let Ok(port) = u16::try_from(stored.port)
        {
            config.bind.set_port(port);
        }
        config.stored = stored;
        if let Some(host) = config.env_file.merged("ROUTER_HOST") {
            config.bind_flag = true;
            let ip = host
                .parse()
                .map_err(|_| Error::Config(format!("ROUTER_HOST is not an IP address: {host}")))?;
            config.bind.set_ip(ip);
        }
        if let Some(port) = config.env_file.merged("ROUTER_PORT") {
            config.port_flag = true;
            let port = port
                .parse()
                .map_err(|_| Error::Config(format!("ROUTER_PORT is not a port: {port}")))?;
            config.bind.set_port(port);
        }
        Ok(config)
    }
}

/// Go field-name folding for the read-only vault probe
/// (loader folds; a `KiloApiKey` slot is still a slot).
fn fold_eq(a: &str, b: &str) -> bool {
    fn fold(c: char) -> char {
        match c {
            'ſ' => 's',
            '\u{212a}' => 'k',
            _ => c.to_ascii_lowercase(),
        }
    }
    a.chars().count() == b.chars().count()
        && a.chars().zip(b.chars()).all(|(x, y)| fold(x) == fold(y))
}

fn canonicalize_folded(map: &mut serde_json::Map<String, serde_json::Value>, known: &[&str]) {
    let keys: Vec<String> = map.keys().cloned().collect();
    for key in keys {
        if let Some(canonical) = known.iter().copied().find(|k| fold_eq(&key, k))
            && key != canonical
            && let Some(value) = map.shift_remove(&key)
        {
            map.insert(canonical.to_string(), value);
        }
    }
}

fn sealed_pair<'a>(
    map: &'a serde_json::Map<String, serde_json::Value>,
    wrapped: &str,
    cipher: &str,
) -> Option<(&'a str, &'a str)> {
    let wrapped = map.get(wrapped).and_then(serde_json::Value::as_str)?;
    let cipher = map.get(cipher).and_then(serde_json::Value::as_str)?;
    (!wrapped.is_empty() && !cipher.is_empty()).then_some((wrapped, cipher))
}

fn has_plain(map: &serde_json::Map<String, serde_json::Value>, key: &str) -> bool {
    map.get(key)
        .and_then(serde_json::Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
}

/// Raw config map with folded credential-slot keys
/// canonicalized, for the read-only vault probe.
fn canonical_raw_config(
    data_dir: &std::path::Path,
) -> Option<serde_json::Map<String, serde_json::Value>> {
    let content = std::fs::read(config_store::config_file(data_dir)).ok()?;
    let Ok(serde_json::Value::Object(mut raw)) =
        serde_json::from_slice::<serde_json::Value>(&content)
    else {
        return None;
    };
    canonicalize_folded(
        &mut raw,
        &[
            "kiloApiKey",
            "localUpstreams",
            config_store::KILO_WRAPPED_DEK,
            config_store::KILO_CIPHERTEXT,
        ],
    );
    if let Some(rows) = raw
        .get_mut("localUpstreams")
        .and_then(serde_json::Value::as_array_mut)
    {
        for row in rows.iter_mut().filter_map(serde_json::Value::as_object_mut) {
            canonicalize_folded(
                row,
                &["name", "apiKey", "apiKeyWrappedDek", "apiKeyCiphertext"],
            );
        }
    }
    Some(raw)
}

fn open_kilo_readonly(
    raw: &serde_json::Map<String, serde_json::Value>,
    stored: &mut StoredConfig,
    vault: &vault::Vault,
    state: &mut config_store::VaultState,
) {
    let Some((wrapped, cipher)) = sealed_pair(
        raw,
        config_store::KILO_WRAPPED_DEK,
        config_store::KILO_CIPHERTEXT,
    ) else {
        return;
    };
    let plain = has_plain(raw, "kiloApiKey");
    match vault.open(wrapped, cipher) {
        Ok(opened) if !plain => stored.kilo_api_key = opened,
        Ok(_) => {}
        Err(_) => {
            if !plain {
                stored.kilo_api_key.clear();
            }
            state.errors.push(
                "vault: kiloApiKey is sealed but cannot open (wrong or absent ROUTER_MASTER_KEY); Kilo key unavailable, sealed material preserved"
                    .into(),
            );
        }
    }
}

fn open_upstreams_readonly(
    raw: &serde_json::Map<String, serde_json::Value>,
    stored: &mut StoredConfig,
    vault: &vault::Vault,
    state: &mut config_store::VaultState,
) {
    let Some(rows) = raw
        .get("localUpstreams")
        .and_then(serde_json::Value::as_array)
    else {
        return;
    };
    for (index, row) in rows.iter().enumerate() {
        let Some(row) = row.as_object() else { continue };
        let Some((wrapped, cipher)) = sealed_pair(row, "apiKeyWrappedDek", "apiKeyCiphertext")
        else {
            continue;
        };
        let name = row
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let plain = has_plain(row, "apiKey");
        match vault.open(wrapped, cipher) {
            Ok(opened) if !plain => {
                if let Some(slot) = stored.local_upstreams.get_mut(index) {
                    slot.api_key = opened;
                }
            }
            Ok(_) => {}
            Err(_) => {
                if !plain && let Some(slot) = stored.local_upstreams.get_mut(index) {
                    slot.api_key.clear();
                }
                state.errors.push(format!(
                    "vault: localUpstreams[{name}] apiKey is sealed but cannot open (wrong or absent ROUTER_MASTER_KEY); upstream key unavailable, sealed material preserved"
                ));
            }
        }
    }
}

/// `doctor` vault resolution: counts + open-check in
/// memory, no migration write. Mirrors `apply_vault`'s
/// error wording so doctor reports the same state a
/// serve boot would, without changing the file.
fn resolve_vault_readonly(
    data_dir: &std::path::Path,
    stored: &mut StoredConfig,
    vault: &vault::Vault,
) {
    let mut state = config_store::VaultState {
        enabled: vault.enabled(),
        previous_only: vault.previous_only(),
        malformed: vault.malformed.clone(),
        ..config_store::VaultState::default()
    };
    if let Some(raw) = canonical_raw_config(data_dir) {
        open_kilo_readonly(&raw, stored, vault, &mut state);
        open_upstreams_readonly(&raw, stored, vault, &mut state);
        let (sealed, plaintext) = config_store::vault_counts(&raw);
        state.sealed = sealed;
        state.plaintext = plaintext;
    }
    stored.vault = state;
}

/// Errors shared across crates. Each crate wraps this with its own context
/// where a caller needs to tell failures apart.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_need_no_setup() {
        let config = Config::default();
        assert_eq!(config.bind.port(), 20128);
        assert!(config.bind.ip().is_loopback());
        assert_eq!(config.stored.combos.len(), 0);
        assert!(!config.config_invalid);
    }

    #[test]
    fn default_data_dir_is_home_dotdir() {
        assert_eq!(
            default_data_dir(Some("/home/x".into())),
            PathBuf::from("/home/x/.9router-rs")
        );
        assert_eq!(default_data_dir(None), PathBuf::from("data"));
        assert_eq!(default_data_dir(Some("".into())), PathBuf::from("data"));
    }
}
