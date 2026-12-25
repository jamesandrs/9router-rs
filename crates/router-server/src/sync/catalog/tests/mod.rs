use std::path::PathBuf;

use router_core::pricing::{CatalogCache, SyncedPricing};

mod cache;
mod sync;

pub(super) fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("9router-synced-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

pub(super) fn seeded_cache(synced_at_ms: i64) -> CatalogCache {
    CatalogCache {
        synced: SyncedPricing::parse_models_dev(
            br#"{"opencode":{"models":{"synced-only-x":{"cost":{"input":1.5,"output":2.5}}}}}"#,
            synced_at_ms,
        )
        .expect("parse"),
        etag: Some("\"v1\"".to_string()),
        last_error: String::new(),
        ..CatalogCache::default()
    }
}
