use std::path::Path;

use router_core::pricing::{CatalogCache, format_rfc3339_ms};

use super::state::{SYNC_INTERVAL, cache_path, now_ms, sync_disabled};

/// Doctor line: source, cache path, syncedAt/staleness,
/// price/modality/limit rows, malformed dropped, last
/// error — with
/// absent/malformed/off states explicit. Read-only; the
/// cache file is the state (the server persists
/// `lastError` there), so doctor needs no running server.
#[must_use]
pub fn doctor_line(data_dir: &Path) -> String {
    doctor_line_at(data_dir, now_ms(), sync_disabled())
}

/// Stated on every doctor line: synced coverage is not
/// both lanes (see module docs).
const KEYING_NOTE: &str = "synced keying: Zen lane via opencode rows only; kc/kilocode never reaches models.dev kilo rows (Go gap preserved), Kilo lane priced by static tables/overlay";

pub(super) fn doctor_line_at(data_dir: &Path, now_ms: i64, disabled: bool) -> String {
    format!(
        "{}; {KEYING_NOTE}",
        doctor_line_inner(data_dir, now_ms, disabled)
    )
}

fn doctor_line_inner(data_dir: &Path, now_ms: i64, disabled: bool) -> String {
    let path = cache_path(data_dir);
    let source = if disabled {
        "pricing catalog: models.dev sync off (ROUTER_CATALOG_SYNC=off)"
    } else {
        "pricing catalog: models.dev"
    };
    let body = match std::fs::read(&path) {
        Ok(body) => body,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let tail = if disabled {
                "static tables only"
            } else {
                "static tables only; first sync 30s after serve, then 24h"
            };
            return format!("{source} cache absent at {} ({tail})", path.display());
        }
        Err(error) => {
            return format!(
                "{source} cache UNREADABLE at {}: {error} (static tables fallback)",
                path.display()
            );
        }
    };
    let cache = match CatalogCache::parse_cache(&body) {
        Ok(cache) => cache,
        Err(error) => {
            return format!(
                "{source} cache MALFORMED at {}: {error} (static tables fallback)",
                path.display()
            );
        }
    };
    let staleness = match cache.synced.synced_at_ms {
        Some(ms) => {
            let age_ms = now_ms - ms;
            if age_ms < 0 {
                format!(
                    "synced {} (future-dated by {}, stale)",
                    format_rfc3339_ms(ms),
                    format_age(-age_ms)
                )
            } else if age_ms > i64::try_from(SYNC_INTERVAL.as_millis()).unwrap_or(i64::MAX) {
                format!(
                    "synced {} (age {}, stale)",
                    format_rfc3339_ms(ms),
                    format_age(age_ms)
                )
            } else {
                format!(
                    "synced {} (age {}, fresh)",
                    format_rfc3339_ms(ms),
                    format_age(age_ms)
                )
            }
        }
        None => "syncedAt absent (staleness unknown, stale)".to_string(),
    };
    let last_error = if cache.last_error.is_empty() {
        "none".to_string()
    } else {
        cache.last_error.clone()
    };
    let schema = if cache.needs_schema_resync() {
        if disabled {
            " schema pre-modalities (modalities/limits empty; resync pending but sync off)"
        } else {
            " schema pre-modalities (modalities/limits empty; unconditional resync on serve)"
        }
    } else if cache.schema_version.is_some() {
        " schema current"
    } else {
        ""
    };
    format!(
        "{source} cache {} {staleness} rows {} modalities {} limits {} malformed {}{schema} last error: {last_error}",
        path.display(),
        cache.synced.rows(),
        cache.synced.modality_rows(),
        cache.synced.limit_rows(),
        cache.synced.malformed,
    )
}

fn format_age(age_ms: i64) -> String {
    let seconds = age_ms / 1000;
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m", seconds / 60)
    } else if seconds < 48 * 3600 {
        format!("{}h {}m", seconds / 3600, seconds % 3600 / 60)
    } else {
        format!("{}d {}h", seconds / 86_400, seconds % 86_400 / 3600)
    }
}
