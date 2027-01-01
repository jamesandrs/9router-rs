use super::super::doctor::doctor_line_at;
use super::super::state::{
    SyncedState, cache_path, load_cache, load_cache_async, write_cache_atomic,
};
use super::{seeded_cache, temp_dir};

#[test]
fn doctor_states_are_explicit() {
    let dir = temp_dir("doctor");
    let now = 1_767_225_600_000;
    let absent = doctor_line_at(&dir, now, false);
    assert!(absent.contains("models.dev cache absent"), "{absent}");
    assert!(
        absent.contains("kc/kilocode never reaches models.dev kilo rows"),
        "{absent}"
    );
    assert!(absent.contains("static tables only"), "{absent}");
    let off_absent = doctor_line_at(&dir, now, true);
    assert!(
        off_absent.contains("sync off (ROUTER_CATALOG_SYNC=off)"),
        "{off_absent}"
    );

    write_cache_atomic(&cache_path(&dir), &seeded_cache(now - 2 * 3_600_000)).expect("write cache");
    let fresh = doctor_line_at(&dir, now, false);
    assert!(fresh.contains("age 2h 0m, fresh"), "{fresh}");
    // opencode expands to oc/opencode-acp/bridge keys.
    assert!(fresh.contains("rows 4"), "{fresh}");
    assert!(fresh.contains("malformed 0"), "{fresh}");
    assert!(fresh.contains("last error: none"), "{fresh}");
    let stale = doctor_line_at(&dir, now + 25 * 3_600_000, false);
    assert!(stale.contains("stale"), "{stale}");
    let off = doctor_line_at(&dir, now, true);
    assert!(off.contains("sync off"), "{off}");
    assert!(off.contains("rows 4"), "{off}");

    std::fs::write(cache_path(&dir), b"garbage{").expect("seed malformed");
    let malformed = doctor_line_at(&dir, now, false);
    assert!(malformed.contains("MALFORMED"), "{malformed}");
    assert!(malformed.contains("static tables fallback"), "{malformed}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cache_write_is_0600_and_loads() {
    let dir = temp_dir("mode");
    write_cache_atomic(&cache_path(&dir), &seeded_cache(1_767_225_600_000)).expect("write cache");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(cache_path(&dir))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    let state = load_cache(&dir);
    assert_eq!(state.rows, 4);
    assert_eq!(state.etag.as_deref(), Some("\"v1\""));
    assert!(state.pricing.lookup("opencode", "synced-only-x").is_some());
    // Malformed cache loads empty with a named error.
    std::fs::write(cache_path(&dir), b"nope").expect("seed malformed");
    let state = load_cache(&dir);
    assert_eq!(state.rows, 0);
    assert!(
        state.last_error.contains("malformed"),
        "{}",
        state.last_error
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn load_cache_async_swaps_snapshot_without_blocking_boot() {
    // Boot must bind before the 13k-row cache parse finishes
    // (device: bind 20-52s after catalog load); the snapshot
    // swaps in from a background thread instead.
    let dir = temp_dir("async-load");
    write_cache_atomic(&cache_path(&dir), &seeded_cache(1_767_225_600_000)).expect("write cache");
    let synced = std::sync::Arc::new(std::sync::Mutex::new(SyncedState::default()));
    let handle = load_cache_async(dir.clone(), std::sync::Arc::clone(&synced));
    handle.join().expect("loader thread");
    let state = synced.lock().unwrap();
    assert_eq!(state.rows, 4);
    assert!(state.pricing.lookup("opencode", "synced-only-x").is_some());
    drop(state);
    // A fresher snapshot already live (background sync won
    // the race) is never clobbered by the boot load.
    let handle = load_cache_async(dir.clone(), std::sync::Arc::clone(&synced));
    handle.join().expect("loader thread");
    assert_eq!(synced.lock().unwrap().rows, 4);
    let _ = std::fs::remove_dir_all(&dir);
}
