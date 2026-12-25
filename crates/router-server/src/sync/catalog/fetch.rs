use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use router_core::pricing::{CatalogCache, SyncedPricing, format_rfc3339_ms};
use router_providers::zen_catalog::MODELS_DEV_URL;

use super::state::{MAX_BODY_BYTES, REQUEST_TIMEOUT, SyncedState, now_ms, persist};

/// One sync pass against models.dev. Failure retains the
/// old snapshot and records/persists the last error; the
/// caller (background loop) only logs.
///
/// # Errors
/// When a sync is already in progress, the shared state lock is
/// poisoned, the HTTP client cannot be built, the models.dev request
/// fails or answers non-200 (a 304 during a pending schema resync
/// also errors), the body exceeds the size cap or cannot be read, or
/// the body does not parse as a catalog. Every failure records
/// `last_error` and keeps the previous snapshot serving.
pub async fn sync_once(synced: &Mutex<SyncedState>, data_dir: &Path) -> Result<(), String> {
    sync_once_at(synced, data_dir, MODELS_DEV_URL).await
}

pub(super) async fn sync_once_at(
    synced: &Mutex<SyncedState>,
    data_dir: &Path,
    url: &str,
) -> Result<(), String> {
    let etag = {
        let mut state = synced.lock().map_err(|_| "synced state poisoned")?;
        if state.running {
            return Err("sync already in progress".to_string());
        }
        state.running = true;
        if state.needs_schema_resync() {
            // JS parity: only ask for a 304 when the file
            // schema is current; a pre-schema cache must
            // rebuild even if upstream is unchanged.
            tracing::info!(
                rows = state.rows,
                "pricing catalog schema resync: unconditional fetch (ETag withheld)"
            );
            None
        } else {
            state.etag.clone()
        }
    };
    let result = sync_inner(synced, data_dir, url, etag.as_deref()).await;
    if let Ok(mut state) = synced.lock() {
        state.running = false;
    }
    result
}

fn handle_not_modified(
    synced: &Mutex<SyncedState>,
    data_dir: &Path,
    fail: &impl Fn(String) -> String,
) -> Result<(), String> {
    let heal_pending = synced.lock().is_ok_and(|state| state.needs_schema_resync());
    if heal_pending {
        return Err(fail(
            "catalog sync 304 during schema resync; keeping previous snapshot".to_string(),
        ));
    }
    tracing::info!("pricing catalog not modified (304)");
    if let Ok(mut state) = synced.lock()
        && !state.last_error.is_empty()
    {
        state.last_error.clear();
        persist(&state, data_dir);
    }
    Ok(())
}

async fn sync_inner(
    synced: &Mutex<SyncedState>,
    data_dir: &Path,
    url: &str,
    etag: Option<&str>,
) -> Result<(), String> {
    let fail = |message: String| -> String {
        if let Ok(mut state) = synced.lock() {
            state.last_error.clone_from(&message);
            persist(&state, data_dir);
        }
        tracing::warn!(error = %message, "pricing catalog sync failed; keeping previous snapshot");
        message
    };
    let client = wreq::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|error| fail(format!("catalog client: {error}")))?;
    let mut request = client.get(url).header("user-agent", "9router-rs");
    if let Some(etag) = etag {
        request = request.header("if-none-match", etag);
    }
    let response = request
        .send()
        .await
        .map_err(|error| fail(format!("catalog request failed: {error}")))?;
    let status = response.status().as_u16();
    if status == 304 {
        return handle_not_modified(synced, data_dir, &fail);
    }
    if status != 200 {
        return Err(fail(format!("catalog sync non-200 status: {status}")));
    }
    let new_etag = response
        .headers()
        .get("etag")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    // Body under the 50MiB cap: a declared content-length
    // over the cap refuses before reading, and the read
    // body is checked again (a chunked/lying length still
    // cannot publish an over-cap catalog). wreq's streaming
    // body needs its `stream` feature, which stays off to
    // keep the fingerprint client's surface unchanged. The
    // buffer moves into the parse task as-is, no copy, so
    // peak stays near body + price map.
    if let Some(length) = response.content_length()
        && length > MAX_BODY_BYTES as u64
    {
        return Err(fail(format!(
            "catalog body exceeds {}MiB cap",
            MAX_BODY_BYTES >> 20
        )));
    }
    let body = response
        .bytes()
        .await
        .map_err(|error| fail(format!("read catalog body: {error}")))?;
    if body.len() > MAX_BODY_BYTES {
        return Err(fail(format!(
            "catalog body exceeds {}MiB cap",
            MAX_BODY_BYTES >> 20
        )));
    }
    let synced_at = now_ms();
    let parsed =
        tokio::task::spawn_blocking(move || SyncedPricing::parse_models_dev(&body, synced_at))
            .await
            .map_err(|error| fail(format!("catalog parse task: {error}")))?
            .map_err(&fail)?;
    if let Ok(mut state) = synced.lock() {
        state.rows = parsed.rows();
        state.malformed = parsed.malformed;
        state.last_sync = Some(format_rfc3339_ms(synced_at));
        state.last_error.clear();
        // Go sets the ETag from the response even when the
        // header is absent (clearing it); keep that.
        state.etag = new_etag;
        state.schema_version = Some(CatalogCache::CURRENT_SCHEMA_VERSION);
        // Typed rows supersede any raw foreign section; an
        // aspect the new sync carries none of keeps the raw
        // section preserved (no-clobber).
        if !parsed.modalities.is_empty() {
            state.models = None;
        }
        if !parsed.limits.is_empty() {
            state.providers = None;
        }
        let modality_rows = parsed.modality_rows();
        let limit_rows = parsed.limit_rows();
        state.pricing = Arc::new(parsed);
        persist(&state, data_dir);
        tracing::info!(
            rows = state.rows,
            modality_rows,
            limit_rows,
            malformed = state.malformed,
            "pricing catalog synchronized (models.dev)"
        );
    }
    Ok(())
}
