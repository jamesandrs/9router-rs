use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use super::super::catalog::builtin;
use super::super::registry::Registry;
use super::super::schema::FilterFile;
use super::bounds::{bound_filters, map_load_warnings, shadow_handler_warnings};
use super::paths::{read_source, resolve_path, trust_store_path, user_path};
use super::trust::{read_trust_store, write_trust_store};
use super::types::{
    FilterSummary, LoadedSources, SourceInfo, SourceKind, SourceStatus, SourceWarning,
};
use super::{MAX_FILE_BYTES, MAX_FILTERS, PROJECT_PATH_KEY};

struct LoadedSource {
    info: SourceInfo,
    registry: Registry,
}

fn load_source(
    kind: SourceKind,
    data_dir: &Path,
    raw: &Map<String, Value>,
    trust: &BTreeMap<String, String>,
    trust_corrupt: bool,
) -> LoadedSource {
    let label = kind.label();
    let trusted_hash = trust.get(label).cloned();
    let invalid = |path: Option<String>, code: &'static str, hash: Option<String>| {
        let mut info = SourceInfo::missing(kind, path);
        info.status = SourceStatus::Invalid;
        info.hash = hash;
        info.trusted_hash.clone_from(&trusted_hash);
        info.warnings.push(SourceWarning::new(code));
        LoadedSource {
            info,
            registry: Registry::empty(),
        }
    };
    let (path, root) = match resolve_path(kind, data_dir, raw) {
        Ok(Some(pair)) => pair,
        Ok(None) => {
            let mut info = SourceInfo::missing(kind, None);
            info.trusted_hash = trusted_hash;
            return LoadedSource {
                info,
                registry: Registry::empty(),
            };
        }
        Err(code) => return invalid(None, code, None),
    };
    let display = path.display().to_string();
    let bytes = match read_source(&path, &root) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            let mut info = SourceInfo::missing(kind, Some(display));
            info.trusted_hash = trusted_hash;
            return LoadedSource {
                info,
                registry: Registry::empty(),
            };
        }
        Err(code) => return invalid(Some(display), code, None),
    };
    let hash = router_core::sha256::hex_digest(&bytes);
    let Ok(text) = String::from_utf8(bytes) else {
        return invalid(Some(display), "not-utf8", Some(hash));
    };
    let mut file: FilterFile = match toml::from_str(&text) {
        Ok(file) => file,
        Err(_) => return invalid(Some(display), "parse-error", Some(hash)),
    };
    if file.schema_version != 1 {
        let mut loaded = invalid(Some(display), "unsupported-schema", Some(hash));
        loaded.info.warnings[0].detail = Some(file.schema_version.to_string());
        return loaded;
    }
    if file.filters.len() > MAX_FILTERS {
        return invalid(Some(display), "too-many-filters", Some(hash));
    }
    let mut warnings = Vec::new();
    if trust_corrupt {
        warnings.push(SourceWarning::new("trust-store-corrupt"));
    }
    bound_filters(&mut file, &mut warnings);
    // Shadow warnings: builtin namesake + handler claim.
    let builtin_names: Vec<&str> = builtin().inventory().iter().map(|i| i.name).collect();
    for name in file.filters.keys() {
        if builtin_names.contains(&name.as_str()) {
            warnings.push(SourceWarning::filter("shadow-builtin", name));
        }
    }
    let mut registry = Registry::empty();
    let load_warnings = registry.extend_parsed(file, label, Some(label));
    map_load_warnings(load_warnings, &mut warnings);
    shadow_handler_warnings(&registry, &mut warnings);
    let filters = registry
        .inventory()
        .into_iter()
        .map(|info| FilterSummary {
            id: info.name.to_string(),
            name: info
                .name
                .strip_prefix(&format!("{label}:"))
                .unwrap_or(info.name)
                .to_string(),
            description: info.description.map(str::to_string),
            match_command: info.match_command.to_string(),
        })
        .collect();
    let status = match &trusted_hash {
        Some(trusted) if *trusted == hash => SourceStatus::Trusted,
        Some(_) => SourceStatus::Changed,
        None => SourceStatus::Untrusted,
    };
    LoadedSource {
        info: SourceInfo {
            kind,
            path: Some(display),
            status,
            hash: Some(hash),
            trusted_hash,
            filters,
            warnings,
        },
        registry,
    }
}

/// Fresh load: trusted project -> trusted user ->
/// builtin merged registry. Never fails; every problem
/// degrades that source to skipped (fail-open).
#[must_use]
pub fn load(data_dir: &Path, raw: &Map<String, Value>) -> LoadedSources {
    let (trust, trust_corrupt) = read_trust_store(data_dir);
    let project = load_source(SourceKind::Project, data_dir, raw, &trust, trust_corrupt);
    let user = load_source(SourceKind::User, data_dir, raw, &trust, trust_corrupt);
    let mut registry = Registry::empty();
    if project.info.status == SourceStatus::Trusted {
        registry.extend_registry(&project.registry);
    }
    if user.info.status == SourceStatus::Trusted {
        registry.extend_registry(&user.registry);
    }
    registry.extend_registry(builtin());
    LoadedSources {
        registry,
        sources: vec![project.info, user.info],
    }
}

/// Cache key: the project-path setting verbatim plus,
/// per source/trust file, its content SHA-256 (bounded
/// read). Content, not mtime+length: a same-length
/// edit or trust-store rewrite inside one coarse
/// mtime tick (Android/Termux) must still invalidate —
/// mtime+length served the pre-trust registry on
/// device after trust returned 200. Missing/unreadable
/// and over-bound files key by a distinct marker so
/// appearing/shrinking also invalidates.
type Fingerprint = (String, Vec<(PathBuf, Option<String>)>);

fn fingerprint(data_dir: &Path, raw: &Map<String, Value>) -> Fingerprint {
    let setting = raw
        .get(PROJECT_PATH_KEY)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut paths = vec![user_path(data_dir), trust_store_path(data_dir)];
    if let Ok(Some((path, _))) = resolve_path(SourceKind::Project, data_dir, raw) {
        paths.push(path);
    } else if !setting.is_empty() {
        paths.push(PathBuf::from(&setting));
    }
    let stamps = paths
        .into_iter()
        .map(|path| {
            let stamp = match std::fs::metadata(&path) {
                Ok(meta) if meta.is_file() && meta.len() <= MAX_FILE_BYTES => std::fs::read(&path)
                    .ok()
                    .filter(|bytes| bytes.len() as u64 <= MAX_FILE_BYTES)
                    .map(|bytes| router_core::sha256::hex_digest(&bytes)),
                Ok(meta) => Some(format!("over-bound:{}", meta.len())),
                Err(_) => None,
            };
            (path, stamp)
        })
        .collect();
    (setting, stamps)
}

static CACHE: Mutex<Option<(Fingerprint, Arc<LoadedSources>)>> = Mutex::new(None);

/// Drop the cached registry outright. Trust/revoke
/// call this after writing the store so no fingerprint
/// collision (same length, same mtime tick, coarse
/// filesystem) can serve the pre-action registry.
pub fn invalidate_cache() {
    if let Ok(mut cache) = CACHE.lock() {
        *cache = None;
    }
}

/// Cached load for the request path: content-hash
/// check (both sources + trust store + project-path
/// setting) per call, reparse only on change.
#[must_use]
pub fn load_cached(data_dir: &Path, raw: &Map<String, Value>) -> Arc<LoadedSources> {
    let print = fingerprint(data_dir, raw);
    if let Ok(cache) = CACHE.lock()
        && let Some((cached_print, state)) = cache.as_ref()
        && *cached_print == print
    {
        return Arc::clone(state);
    }
    let state = Arc::new(load(data_dir, raw));
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((print, Arc::clone(&state)));
    }
    state
}

/// Fresh load + cache refresh (dashboard reads, trust
/// actions): edits surface immediately there.
#[must_use]
pub fn load_fresh(data_dir: &Path, raw: &Map<String, Value>) -> Arc<LoadedSources> {
    let state = Arc::new(load(data_dir, raw));
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((fingerprint(data_dir, raw), Arc::clone(&state)));
    }
    state
}

/// Trust or revoke one source. Trust pins the current
/// file hash (valid files only); revoke drops the pin.
/// Returns the source's fresh info after the action.
///
/// # Errors
/// `(500, _)` when the source cannot be loaded at all or the trust
/// store write fails; `(400, _)` when trusting a missing filters
/// file or one whose contents are invalid (fix it before trusting).
/// Revoking a source with no pin is `Ok`.
pub fn trust_action(
    data_dir: &Path,
    raw: &Map<String, Value>,
    kind: SourceKind,
    trust: bool,
) -> Result<SourceInfo, (u16, String)> {
    let state = load(data_dir, raw);
    let info = state
        .source(kind)
        .cloned()
        .ok_or((500, "source unavailable".to_string()))?;
    let (mut store, _) = read_trust_store(data_dir);
    if trust {
        match info.status {
            SourceStatus::Untrusted | SourceStatus::Changed | SourceStatus::Trusted => {}
            SourceStatus::Missing => {
                return Err((400, "no filters file to trust".to_string()));
            }
            SourceStatus::Invalid => {
                return Err((
                    400,
                    "filters file is invalid; fix it before trusting".to_string(),
                ));
            }
        }
        let hash = info
            .hash
            .clone()
            .ok_or((400, "no filters file to trust".to_string()))?;
        store.insert(kind.label().to_string(), hash);
    } else {
        store.remove(kind.label());
    }
    write_trust_store(data_dir, &store)
        .map_err(|e| (500, format!("trust store write failed: {e}")))?;
    // Same-length store rewrite inside one mtime tick
    // must not serve the pre-action registry (device
    // FAIL: trust 200, bench still untrusted).
    invalidate_cache();
    let fresh = load_fresh(data_dir, raw);
    fresh
        .source(kind)
        .cloned()
        .ok_or((500, "source unavailable".to_string()))
}
