//! Shared guardrails test helpers.
//! Split from `guardrails.rs` (slice C); moves only.

use std::path::PathBuf;

use super::store::Store;

pub(super) fn temp_store(tag: &str) -> (Store, PathBuf) {
    let dir = std::env::temp_dir().join(format!("9router-guardrails-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = Store::open(&dir).expect("store opens");
    (store, dir)
}
