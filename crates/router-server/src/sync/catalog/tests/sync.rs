use std::io::{Read, Write};
use std::sync::Mutex;

use super::super::fetch::sync_once_at;
use router_core::pricing::CatalogCache;

use super::super::doctor::doctor_line_at;
use super::super::state::{
    FIRST_SYNC_DELAY, SCHEMA_RESYNC_DELAY, SyncedState, cache_path, first_sync_delay, load_cache,
    now_ms,
};
use super::temp_dir;

/// One-shot HTTP server answering queued raw responses,
/// recording request heads.
fn serve_responses(responses: Vec<String>) -> (String, std::sync::Arc<Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let requests = std::sync::Arc::new(Mutex::new(Vec::new()));
    let recorded = requests.clone();
    std::thread::spawn(move || {
        for response in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut head = Vec::new();
            let mut byte = [0_u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                match stream.read(&mut byte) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => head.push(byte[0]),
                }
            }
            recorded
                .lock()
                .expect("requests lock")
                .push(String::from_utf8_lossy(&head).to_string());
            let _ = stream.write_all(response.as_bytes());
        }
    });
    (format!("http://{addr}/api.json"), requests)
}

fn http_response(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[tokio::test]
async fn sync_success_etag_304_and_failure_retention() {
    let dir = temp_dir("sync");
    let body = r#"{"opencode":{"models":{"synced-only-x":{"cost":{"input":1.5,"output":2.5}}}}}"#;
    let (url, requests) = serve_responses(vec![
        http_response("200 OK", "etag: \"v1\"\r\n", body),
        http_response("304 Not Modified", "", ""),
        http_response("503 Service Unavailable", "", "down"),
        http_response("200 OK", "", "{bad json"),
    ]);
    let synced = Mutex::new(SyncedState::default());

    sync_once_at(&synced, &dir, &url).await.expect("first sync");
    {
        let state = synced.lock().expect("lock");
        assert_eq!(state.rows, 4);
        assert_eq!(state.etag.as_deref(), Some("\"v1\""));
        assert_eq!(state.last_error, "");
        assert!(state.pricing.lookup("oc", "synced-only-x").is_some());
    }
    // Cache persisted with the ETag for restart restore.
    let restored = load_cache(&dir);
    assert_eq!(restored.etag.as_deref(), Some("\"v1\""));
    assert_eq!(restored.rows, 4);

    sync_once_at(&synced, &dir, &url).await.expect("304 sync");
    assert_eq!(synced.lock().expect("lock").rows, 4);
    let heads = requests.lock().expect("requests").clone();
    assert!(
        heads[1].to_lowercase().contains("if-none-match: \"v1\""),
        "{}",
        heads[1]
    );

    // Non-200 and malformed body retain the snapshot and
    // persist the last error for doctor.
    let error = sync_once_at(&synced, &dir, &url).await.expect_err("503");
    assert!(error.contains("non-200 status: 503"), "{error}");
    assert_eq!(synced.lock().expect("lock").rows, 4);
    let error = sync_once_at(&synced, &dir, &url)
        .await
        .expect_err("bad json");
    assert!(error.contains("decode catalog json"), "{error}");
    let state = synced.lock().expect("lock");
    assert_eq!(state.rows, 4);
    assert!(state.pricing.lookup("oc", "synced-only-x").is_some());
    drop(state);
    let doctor = doctor_line_at(&dir, now_ms(), false);
    assert!(
        doctor.contains("last error: decode catalog json"),
        "{doctor}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn etag_restart_304_and_foreign_sections_survive_rewrites() {
    let dir = temp_dir("preserve");
    // Foreign (Go/JS-shaped) cache: populated
    // models/providers, persisted ETag, one price row.
    std::fs::write(
        cache_path(&dir),
        r#"{"etag":"\"v9\"","syncedAt":"2026-01-01T00:00:00Z",
            "models":{"synced-only-x":{"limit":{"context":128000}}},
            "providers":{"opencode":{"name":"OpenCode"}},
            "prices":{"opencode:synced-only-x":{"input":1.5,"output":2.5}}}"#,
    )
    .expect("seed foreign cache");
    // Restart: state comes only from the cache file.
    let synced = Mutex::new(load_cache(&dir));
    assert_eq!(synced.lock().expect("lock").etag.as_deref(), Some("\"v9\""));

    let body = r#"{"opencode":{"models":{"fresh-x":{"cost":{"input":9,"output":9}}}}}"#;
    let (url, requests) = serve_responses(vec![
        http_response("304 Not Modified", "", ""),
        http_response("200 OK", "etag: \"v10\"\r\n", body),
        http_response("503 Service Unavailable", "", "down"),
    ]);

    // Persisted ETag is sent after restart; 304 keeps rows.
    sync_once_at(&synced, &dir, &url)
        .await
        .expect("restart 304");
    let heads = requests.lock().expect("requests").clone();
    assert!(
        heads[0].to_lowercase().contains("if-none-match: \"v9\""),
        "{}",
        heads[0]
    );
    assert_eq!(synced.lock().expect("lock").rows, 1);

    // Pricing-only sync success must not clobber the
    // foreign models/providers sections.
    sync_once_at(&synced, &dir, &url).await.expect("sync 200");
    let text = std::fs::read_to_string(cache_path(&dir)).expect("cache text");
    assert!(
        text.contains(r#""models": {"synced-only-x":{"limit":{"context":128000}}}"#),
        "{text}"
    );
    assert!(
        text.contains(r#""providers": {"opencode":{"name":"OpenCode"}}"#),
        "{text}"
    );
    assert!(text.contains("fresh-x"), "{text}");

    // Failure persist (lastError) preserves them too.
    sync_once_at(&synced, &dir, &url).await.expect_err("503");
    let text = std::fs::read_to_string(cache_path(&dir)).expect("cache text");
    assert!(text.contains(r#""limit":{"context":128000}"#), "{text}");
    assert!(text.contains("lastError"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}
#[tokio::test]
async fn pre_schema_cache_heals_unconditionally() {
    let dir = temp_dir("heal");
    // Pricing-only-era cache: prices + ETag, empty
    // modalities/limits sections, no schema stamp.
    std::fs::write(
        cache_path(&dir),
        r#"{"etag":"\"v1\"","syncedAt":"2026-01-01T00:00:00Z","models":{},"providers":{},
            "prices":{"opencode:synced-only-x":{"input":1.5,"output":2.5}}}"#,
    )
    .expect("seed pre-schema cache");
    let synced = Mutex::new(load_cache(&dir));
    assert!(synced.lock().expect("lock").needs_schema_resync());
    assert_eq!(first_sync_delay(&synced), SCHEMA_RESYNC_DELAY);
    let doctor = doctor_line_at(&dir, now_ms(), false);
    assert!(doctor.contains("schema pre-modalities"), "{doctor}");
    assert!(doctor.contains("unconditional resync on serve"), "{doctor}");
    let doctor_off = doctor_line_at(&dir, now_ms(), true);
    assert!(
        doctor_off.contains("resync pending but sync off"),
        "{doctor_off}"
    );

    let body = r#"{"opencode":{"models":{"synced-only-x":{"modalities":{"input":["text","image"]},"limit":{"context":262144,"output":131072},"cost":{"input":1.5,"output":2.5}}}}}"#;
    let (url, requests) = serve_responses(vec![
        http_response("200 OK", "etag: \"v2\"\r\n", body),
        http_response("304 Not Modified", "", ""),
    ]);
    sync_once_at(&synced, &dir, &url).await.expect("heal sync");
    {
        let state = synced.lock().expect("lock");
        assert!(!state.needs_schema_resync());
        assert_eq!(
            state.schema_version,
            Some(CatalogCache::CURRENT_SCHEMA_VERSION)
        );
        assert!(state.pricing.modality_rows() > 0);
        assert!(state.pricing.limit_rows() > 0);
        assert!(state.pricing.lookup("opencode", "synced-only-x").is_some());
    }
    // ETag withheld on the heal fetch despite the
    // persisted one; sent again once current (304 ok).
    let heads = requests.lock().expect("requests").clone();
    assert!(
        !heads[0].to_lowercase().contains("if-none-match"),
        "{}",
        heads[0]
    );
    assert_eq!(first_sync_delay(&synced), FIRST_SYNC_DELAY);
    sync_once_at(&synced, &dir, &url)
        .await
        .expect("304 after heal");
    let heads = requests.lock().expect("requests").clone();
    assert!(
        heads[1].to_lowercase().contains("if-none-match: \"v2\""),
        "{}",
        heads[1]
    );
    // Restart from the healed cache: current, no resync.
    let restored = load_cache(&dir);
    assert!(!restored.needs_schema_resync());
    assert!(restored.pricing.modality_rows() > 0);
    let doctor = doctor_line_at(&dir, now_ms(), false);
    assert!(doctor.contains("schema current"), "{doctor}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn pre_schema_heal_failure_keeps_pricing_and_stamp_absent() {
    let dir = temp_dir("heal-fail");
    std::fs::write(
        cache_path(&dir),
        r#"{"etag":"\"v1\"","syncedAt":"2026-01-01T00:00:00Z","models":{},"providers":{},
            "prices":{"opencode:synced-only-x":{"input":1.5,"output":2.5}}}"#,
    )
    .expect("seed pre-schema cache");
    let synced = Mutex::new(load_cache(&dir));
    assert!(synced.lock().expect("lock").needs_schema_resync());
    let (url, requests) = serve_responses(vec![
        http_response("503 Service Unavailable", "", "down"),
        http_response("304 Not Modified", "", ""),
    ]);
    // Failure: old pricing kept, no stamp written,
    // still heal-pending
    // for the next cadence/boot (no in-process loop:
    // the loop only calls once per interval).
    sync_once_at(&synced, &dir, &url).await.expect_err("503");
    {
        let state = synced.lock().expect("lock");
        assert!(state.needs_schema_resync());
        assert_eq!(state.schema_version, None);
        assert!(state.pricing.lookup("opencode", "synced-only-x").is_some());
    }
    let text = std::fs::read_to_string(cache_path(&dir)).expect("cache text");
    assert!(text.contains("synced-only-x"), "{text}");
    assert!(!text.contains("schemaVersion"), "{text}");
    assert!(text.contains("lastError"), "{text}");
    // Unsolicited 304 during heal is a named failure,
    // never a silent keep-empty.
    let error = sync_once_at(&synced, &dir, &url).await.expect_err("304");
    assert!(error.contains("304 during schema resync"), "{error}");
    let heads = requests.lock().expect("requests").clone();
    assert!(
        heads
            .iter()
            .all(|head| !head.to_lowercase().contains("if-none-match")),
        "{heads:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
