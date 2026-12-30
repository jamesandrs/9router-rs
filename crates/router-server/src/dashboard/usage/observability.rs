//! Observability & storage-retention status view: the exact
//! JSON shape the profile card (and a future
//! `/api/settings/database/stats` merge) consumes. Built from
//! the activity store's [`DbReport`]; field names are the
//! contract for the UI worker — do not rename casually.

use serde_json::{Value, json};

use crate::activity::DbReport;

use super::mapping::rfc3339_ms;

/// Status JSON: storage sizes (DB/WAL/SHM/rollups/activity
/// dir, detail vs ledger payload estimates, used/reclaimable),
/// row counts + oldest/newest, enforced retention settings,
/// last retention pass, and over-cap flag.
#[must_use]
pub fn observability_status_view(report: &DbReport) -> Value {
    let mut view = json!({
        "databaseSizeBytes": report.size_bytes,
        "walSizeBytes": report.wal_bytes,
        "shmSizeBytes": report.shm_bytes,
        "rollupSizeBytes": report.rollup_bytes,
        "activityDirSizeBytes": report.activity_dir_bytes,
        "usedBytes": report.used_bytes,
        "reclaimableBytes": report.reclaimable_bytes,
        "requestDetailsCount": report.detail_rows,
        "usageHistoryCount": report.history_rows,
        "usageDailyCount": report.daily_rows,
        "requestDetailsPayloadBytes": report.detail_payload_bytes,
        "usageHistoryPayloadBytes": report.history_payload_bytes,
        "dbState": report.state,
        "readSource": report.read_source,
        "writeFailures": report.write_failures,
        "overStorageCap": report.over_storage_cap,
        "lastPruned": report.last_pruned,
    });
    if let Some(oldest) = report.oldest_ms {
        view["usageHistoryOldestTimestamp"] = json!(rfc3339_ms(oldest));
    }
    if let Some(newest) = report.newest_ms {
        view["usageHistoryNewestTimestamp"] = json!(rfc3339_ms(newest));
    }
    if report.last_retention_ms > 0 {
        view["lastRetentionAt"] = json!(rfc3339_ms(report.last_retention_ms));
    }
    if let (Some(view), Some(settings)) = (
        view.as_object_mut(),
        report.retention.to_json().as_object().cloned(),
    ) {
        view.extend(settings);
    }
    view
}
