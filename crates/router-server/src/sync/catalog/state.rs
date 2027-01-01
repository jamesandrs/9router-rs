use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use router_core::pricing::{CatalogCache, SyncedPricing, format_rfc3339_ms};

/// Cache file name inside the data dir (Go/JS shared name).
pub const CACHE_FILE: &str = "model-catalog.json";
/// First background sync delay after boot (Go 30s).
pub const FIRST_SYNC_DELAY: Duration = Duration::from_secs(30);
/// First sync delay when the loaded cache is pre-schema:
/// heal promptly instead of waiting out the boot delay
/// (and never the 24h TTL). Once per boot; failures fall
/// back to the normal cadence.
pub const SCHEMA_RESYNC_DELAY: Duration = Duration::from_secs(2);
/// Refresh cadence after the first sync (Go 24h).
pub const SYNC_INTERVAL: Duration = Duration::from_hours(24);
/// Response body cap (Go 50MiB `LimitReader`; here an
/// over-cap body is a named error retaining the old
/// snapshot instead of a truncated decode failure).
pub const MAX_BODY_BYTES: usize = 50 << 20;
pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Live synced-pricing state: the snapshot pricing reads
/// clone (`Arc`, no map copy per turn) plus the sync
/// bookkeeping `doctor`/logs label.
#[derive(Debug, Clone)]
pub struct SyncedState {
    pub pricing: Arc<SyncedPricing>,
    pub last_sync: Option<String>,
    pub last_error: String,
    pub etag: Option<String>,
    pub schema_version: Option<u64>,
    pub rows: usize,
    pub malformed: usize,
    /// Foreign cache sections preserved verbatim across
    /// rewrites (see module docs); shared, never copied.
    pub models: Option<Arc<str>>,
    pub providers: Option<Arc<str>>,
    pub(super) running: bool,
}

impl Default for SyncedState {
    fn default() -> Self {
        Self {
            pricing: SyncedPricing::empty_arc(),
            last_sync: None,
            last_error: String::new(),
            etag: None,
            schema_version: None,
            rows: 0,
            malformed: 0,
            models: None,
            providers: None,
            running: false,
        }
    }
}

impl SyncedState {
    fn from_cache(cache: CatalogCache) -> Self {
        let rows = cache.synced.rows();
        let malformed = cache.synced.malformed;
        let last_sync = cache.synced.synced_at_ms.map(format_rfc3339_ms);
        Self {
            pricing: Arc::new(cache.synced),
            last_sync,
            last_error: cache.last_error,
            etag: cache.etag,
            schema_version: cache.schema_version,
            rows,
            malformed,
            models: cache.models,
            providers: cache.providers,
            running: false,
        }
    }

    fn to_cache(&self) -> CatalogCache {
        CatalogCache {
            synced: (*self.pricing).clone(),
            etag: self.etag.clone(),
            schema_version: self.schema_version,
            last_error: self.last_error.clone(),
            models: self.models.clone(),
            providers: self.providers.clone(),
        }
    }
    /// Pre-schema cache (see
    /// `CatalogCache::needs_schema_resync`): the next sync
    /// must be unconditional and prompt.
    #[must_use]
    pub fn needs_schema_resync(&self) -> bool {
        self.to_cache().needs_schema_resync()
    }
}

/// Delay before the first background sync: prompt when
/// the boot cache is pre-schema, Go's 30s otherwise.
#[must_use]
pub fn first_sync_delay(synced: &Mutex<SyncedState>) -> Duration {
    match synced.lock() {
        Ok(state) if state.needs_schema_resync() => SCHEMA_RESYNC_DELAY,
        _ => FIRST_SYNC_DELAY,
    }
}

/// `ROUTER_CATALOG_SYNC=off` kill-switch (JS parity).
#[must_use]
pub fn sync_disabled() -> bool {
    router_core::config::env::value("ROUTER_CATALOG_SYNC").is_some_and(|value| value == "off")
}

#[must_use]
pub fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join(CACHE_FILE)
}

pub(super) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Load the cache at boot. Absent is the normal first-run
/// state (static tables until the first sync); malformed is
/// a named warning and an empty snapshot, never a boot
/// failure and never a silent half-load.
#[must_use]
pub fn load_cache(data_dir: &Path) -> SyncedState {
    let path = cache_path(data_dir);
    let body = match std::fs::read(&path) {
        Ok(body) => body,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return SyncedState::default();
        }
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                %error,
                "pricing catalog cache unreadable; static tables fallback"
            );
            return SyncedState {
                last_error: format!("cache unreadable: {error}"),
                ..SyncedState::default()
            };
        }
    };
    match CatalogCache::parse_cache(&body) {
        Ok(cache) => {
            let state = SyncedState::from_cache(cache);
            if state.needs_schema_resync() {
                tracing::warn!(
                    path = %path.display(),
                    rows = state.rows,
                    "pricing catalog cache is pre-schema (modalities/limits empty); unconditional resync scheduled"
                );
            }
            tracing::info!(
                path = %path.display(),
                rows = state.rows,
                malformed = state.malformed,
                last_sync = state.last_sync.as_deref().unwrap_or("unknown"),
                "pricing catalog cache loaded (models.dev)"
            );
            state
        }
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                %error,
                "pricing catalog cache malformed; static tables fallback"
            );
            SyncedState {
                last_error: format!("cache malformed: {error}"),
                ..SyncedState::default()
            }
        }
    }
}

/// Boot load off the bind path: parsing a 13k-row cache
/// on a slow phone delayed `listening` by tens of seconds
/// (device 2027-01-01). The server binds with the static
/// fallback snapshot (the designed absent-cache state) and
/// this thread swaps the loaded snapshot in. A snapshot a
/// background sync already populated is never clobbered.
pub fn load_cache_async(
    data_dir: PathBuf,
    synced: Arc<Mutex<SyncedState>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let loaded = load_cache(&data_dir);
        if let Ok(mut state) = synced.lock()
            && state.rows == 0
            && state.last_sync.is_none()
        {
            *state = loaded;
        }
    })
}

/// Atomic cache write, mode 0600: temp file in the same
/// directory, fsync, rename (Go `atomicfile` shape, tighter
/// mode).
pub(super) fn write_cache_atomic(path: &Path, cache: &CatalogCache) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(cache.to_cache_json().as_bytes())?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub(super) fn persist(state: &SyncedState, data_dir: &Path) {
    let path = cache_path(data_dir);
    if let Err(error) = write_cache_atomic(&path, &state.to_cache()) {
        // The in-memory snapshot is already live; a disk
        // failure must not fail the sync (Go parity).
        tracing::warn!(
            path = %path.display(),
            %error,
            "pricing catalog cache write failed"
        );
    }
}
