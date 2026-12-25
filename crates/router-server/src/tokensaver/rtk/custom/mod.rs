//! R8 user/project TOML filters + SHA-256 trust.
//!
//! Original registry order is project `.rtk/filters.toml`
//! -> user `~/.config/rtk/filters.toml` -> builtin,
//! first-match, custom files trust-gated by SHA-256
//! consent (`rtk trust`); untrusted or edited files are
//! silently skipped on the command path, shadowing a
//! builtin name warns, parse/compile errors warn + skip,
//! never block. The router has no cwd project, so the
//! mapping is: user = `<data_dir>/rtk/filters.toml`,
//! project = the operator-configured raw setting
//! `rtkProjectFiltersPath` (a `filters.toml` file path,
//! absolute or relative to the data dir; unset = no
//! project source). Trust hashes persist in
//! `<data_dir>/rtk/trusted.json` (0600, atomic replace);
//! dashboard trust/revoke actions ride the existing
//! `/api/*` auth + CSRF gate. Editing a trusted file
//! changes its hash and silently un-trusts it until
//! re-trusted. Filter ids are namespaced `user:<name>` /
//! `project:<name>` for the enable map and stats.
//!
//! Safety: configured-root containment (canonical path
//! must stay under the source root, basename must be
//! `filters.toml`, relative project paths may not escape
//! the data dir), file/filter/regex bounds, structured
//! warnings that never echo file content, no exec/shell.
//! A corrupt trust store fails open to builtin-only
//! (everything untrusted), never blocks. Reload is a
//! content-hash check per load behind a process cache
//! (mtime+length alone misses same-length edits inside
//! one coarse Android/Termux mtime tick — the device
//! trust-then-bench failure); dashboard reads and
//! trust actions force a fresh load and invalidate the
//! cache so edits surface immediately there.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};

use super::catalog::builtin;
use super::handlers::{CHECK_COMMANDS, HANDLER_COMMANDS, OPS_COMMANDS};
use super::registry::{LoadWarning, Registry};
use super::schema::FilterFile;

/// Raw-config key naming the project filters file.
pub const PROJECT_PATH_KEY: &str = "rtkProjectFiltersPath";
/// Bounds for untrusted-by-default custom sources.
pub const MAX_FILE_BYTES: u64 = 256 * 1024;
pub const MAX_FILTERS: usize = 64;
const MAX_PATTERN_CHARS: usize = 1024;
const MAX_TEXT_CHARS: usize = 1024;
const MAX_RULES: usize = 64;
const MAX_LINE_CAP: usize = 1_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    Project,
    User,
}

impl SourceKind {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
        }
    }

    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "project" => Some(Self::Project),
            "user" => Some(Self::User),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceStatus {
    /// No file (or no project path configured).
    Missing,
    /// Valid file, no trust hash recorded.
    Untrusted,
    /// Valid file, hash matches the trust store.
    Trusted,
    /// Valid file, hash differs from the trust store
    /// (edited after trust): silently skipped.
    Changed,
    /// File present but unusable (path escape, oversize,
    /// non-UTF8, parse/schema error): skipped whole.
    Invalid,
}

impl SourceStatus {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Untrusted => "untrusted",
            Self::Trusted => "trusted",
            Self::Changed => "changed",
            Self::Invalid => "invalid",
        }
    }
}

/// One structured warning. Codes + filter names only;
/// never file content, patterns, or parser snippets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceWarning {
    pub code: &'static str,
    pub filter: Option<String>,
    pub detail: Option<String>,
}

impl SourceWarning {
    fn new(code: &'static str) -> Self {
        Self {
            code,
            filter: None,
            detail: None,
        }
    }

    fn filter(code: &'static str, filter: &str) -> Self {
        Self {
            code,
            filter: Some(filter.to_string()),
            detail: None,
        }
    }

    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "filter": self.filter,
            "detail": self.detail,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterSummary {
    /// Namespaced id: `user:<name>` / `project:<name>`.
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub match_command: String,
}

#[derive(Debug, Clone)]
pub struct SourceInfo {
    pub kind: SourceKind,
    /// Configured/display path (never file content).
    pub path: Option<String>,
    pub status: SourceStatus,
    /// Full SHA-256 of the current file, when readable.
    pub hash: Option<String>,
    /// Trust-store hash for this source, when recorded.
    pub trusted_hash: Option<String>,
    pub filters: Vec<FilterSummary>,
    pub warnings: Vec<SourceWarning>,
}

impl SourceInfo {
    fn missing(kind: SourceKind, path: Option<String>) -> Self {
        Self {
            kind,
            path,
            status: SourceStatus::Missing,
            hash: None,
            trusted_hash: None,
            filters: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "source": self.kind.label(),
            "path": self.path,
            "status": self.status.label(),
            "hash": self.hash,
            "hashPrefix": self.hash.as_deref().map(|h| &h[..12.min(h.len())]),
            "trustedHashPrefix":
                self.trusted_hash.as_deref().map(|h| &h[..12.min(h.len())]),
            "filterCount": self.filters.len(),
            "filters": self.filters.iter().map(|f| json!({
                "id": f.id,
                "name": f.name,
                "description": f.description.clone().unwrap_or_default(),
                "matchCommand": f.match_command,
            })).collect::<Vec<_>>(),
            "warnings": self.warnings.iter().map(SourceWarning::to_json).collect::<Vec<_>>(),
        })
    }
}

/// Loaded custom sources + the merged registry
/// (trusted project -> trusted user -> builtin).
#[derive(Debug)]
pub struct LoadedSources {
    pub registry: Registry,
    /// Project first, then user (precedence order).
    pub sources: Vec<SourceInfo>,
}

impl LoadedSources {
    #[must_use]
    pub fn source(&self, kind: SourceKind) -> Option<&SourceInfo> {
        self.sources.iter().find(|s| s.kind == kind)
    }

    #[must_use]
    pub fn custom_filter_count(&self) -> usize {
        self.sources
            .iter()
            .filter(|s| s.status == SourceStatus::Trusted)
            .map(|s| s.filters.len())
            .sum()
    }

    #[must_use]
    pub fn warning_count(&self) -> usize {
        self.sources.iter().map(|s| s.warnings.len()).sum()
    }

    /// Doctor fragment: per-source status/counts/warnings.
    #[must_use]
    pub fn doctor_fragment(&self) -> String {
        let parts: Vec<String> = self
            .sources
            .iter()
            .map(|s| {
                format!(
                    "{} {} ({} filters, {} warnings)",
                    s.kind.label(),
                    s.status.label(),
                    s.filters.len(),
                    s.warnings.len()
                )
            })
            .collect();
        format!("custom filters {}", parts.join(", "))
    }
}

fn trust_store_path(data_dir: &Path) -> PathBuf {
    data_dir.join("rtk").join("trusted.json")
}

fn user_path(data_dir: &Path) -> PathBuf {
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
fn resolve_path(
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
fn read_source(path: &Path, root: &Path) -> Result<Option<Vec<u8>>, &'static str> {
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

fn valid_filter_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
}

/// Per-filter bounds; over-bound filters drop with a
/// warning, the rest of the file still loads.
fn bound_filters(file: &mut FilterFile, warnings: &mut Vec<SourceWarning>) {
    file.filters.retain(|name, def| {
        let patterns = 1
            + usize::from(def.exclude_command.is_some())
            + def.replace.len()
            + def.match_output.len()
            + def.strip_lines_matching.len()
            + def.keep_lines_matching.len();
        let too_long = |text: &str| text.chars().count() > MAX_PATTERN_CHARS;
        let bad = if !valid_filter_name(name) {
            Some("name")
        } else if patterns > MAX_RULES
            || def.replace.len() > MAX_RULES
            || def.match_output.len() > MAX_RULES
            || def.strip_lines_matching.len() > MAX_RULES
            || def.keep_lines_matching.len() > MAX_RULES
        {
            Some("rule-count")
        } else if too_long(&def.match_command)
            || def.exclude_command.as_deref().is_some_and(too_long)
            || def.replace.iter().any(|r| too_long(&r.pattern))
            || def
                .match_output
                .iter()
                .any(|r| too_long(&r.pattern) || r.unless.as_deref().is_some_and(too_long))
            || def.strip_lines_matching.iter().any(|p| too_long(p))
            || def.keep_lines_matching.iter().any(|p| too_long(p))
        {
            Some("pattern-length")
        } else if def
            .description
            .as_deref()
            .is_some_and(|t| t.chars().count() > MAX_TEXT_CHARS)
            || def
                .on_empty
                .as_deref()
                .is_some_and(|t| t.chars().count() > MAX_TEXT_CHARS)
            || def
                .replace
                .iter()
                .any(|r| r.replacement.chars().count() > MAX_TEXT_CHARS)
            || def
                .match_output
                .iter()
                .any(|r| r.message.chars().count() > MAX_TEXT_CHARS)
        {
            Some("text-length")
        } else if [
            def.truncate_lines_at,
            def.head_lines,
            def.tail_lines,
            def.max_lines,
        ]
        .iter()
        .any(|cap| cap.is_some_and(|n| n > MAX_LINE_CAP))
        {
            Some("line-cap")
        } else {
            None
        };
        if let Some(field) = bad {
            let mut warning = SourceWarning::filter("bound-exceeded", name);
            warning.detail = Some(field.to_string());
            warnings.push(warning);
            false
        } else {
            true
        }
    });
    // Inline tests are dashboard-irrelevant here and a
    // content-echo risk in warnings; drop them.
    file.tests.clear();
}

fn map_load_warnings(warnings: Vec<LoadWarning>, out: &mut Vec<SourceWarning>) {
    for warning in warnings {
        out.push(match warning {
            LoadWarning::ParseError { .. } => SourceWarning::new("parse-error"),
            LoadWarning::UnsupportedSchema { version, .. } => {
                let mut w = SourceWarning::new("unsupported-schema");
                w.detail = Some(version.to_string());
                w
            }
            LoadWarning::UnanchoredMatch { filter, .. } => {
                SourceWarning::filter("unanchored-match", &filter)
            }
            LoadWarning::CompileError { filter, .. } => {
                SourceWarning::filter("compile-error", &filter)
            }
            LoadWarning::ShadowedReserved {
                filter, command, ..
            } => {
                let mut w = SourceWarning::filter("shadowed-reserved", &filter);
                w.detail = Some(command);
                w
            }
        });
    }
}

/// Trust store: source label -> SHA-256 hex. Corrupt or
/// malformed content reads as empty (fail-open to
/// builtin-only) with a flag for doctor/API warnings.
fn read_trust_store(data_dir: &Path) -> (BTreeMap<String, String>, bool) {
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

fn write_trust_store(data_dir: &Path, store: &BTreeMap<String, String>) -> std::io::Result<()> {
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

/// A custom filter matching a claimed handler command
/// only fires on shapes the handler leaves unclaimed.
fn shadow_handler_warnings(registry: &Registry, warnings: &mut Vec<SourceWarning>) {
    let claimed: Vec<&str> = HANDLER_COMMANDS
        .iter()
        .chain(CHECK_COMMANDS)
        .chain(OPS_COMMANDS)
        .copied()
        .collect();
    for filter in registry.filters() {
        if let Some(prog) = claimed.iter().find(|p| filter.match_regex.is_match(p)) {
            let mut w = SourceWarning::filter("shadow-handler", &filter.name);
            w.detail = Some((*prog).to_string());
            warnings.push(w);
        }
    }
}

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

#[cfg(test)]
mod tests;
