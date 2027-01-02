//! Observability & storage-retention settings, read from the
//! persisted raw config (`<data_dir>/config.json`, the same map
//! the dashboard settings write merges into). The activity store
//! owns enforcement, so it parses the keys itself instead of
//! depending on a route wiring the values in; the dashboard
//! settings view overlays the same normalization so what the UI
//! shows is what is enforced.
//!
//! Keys (all optional; absent = default):
//! - `observabilityMode`: `full` (default) |
//!   `errors_warnings` | `off`. `full` keeps the
//!   diagnostic detail row for successes and failures
//!   alike. `errors_warnings` keeps detail only for
//!   errors and warn rows (succeeded but degraded:
//!   failover or an upstream error on an ok row — the
//!   same definition as the Request Logs warn filter);
//!   clean successes keep their ledger row only. `off`
//!   records nothing (zero-trace, as the UI promises).
//!   The retired `errors_only` value heals to `full` on
//!   read — only the explicit new mode hides clean
//!   successes.
//! - `retentionDays`: diagnostic detail rows older than this
//!   are pruned. Default 30 (the pre-existing bound); `0` =
//!   unlimited.
//! - `maxRequestRecords`: newest detail rows kept. Default
//!   and hard maximum 1000; `0`, negative, non-integer, and
//!   over-maximum values heal/clamp to 1000 (there is no
//!   unlimited setting — detail rows carry payloads).
//! - `maxStorageMb`: activity DB used-bytes cap (`MiB`) enforced
//!   by pruning oldest detail rows first. Default `0` =
//!   unlimited. The usage ledger is never size-pruned
//!   automatically; if details alone cannot reach the cap the
//!   status reports over-cap and the operator prunes/vacuums.
//! - `usageHistoryRetentionDays`: ledger retention the manual
//!   prune endpoint defaults to. Default `0` = keep forever;
//!   never auto-pruned (billing/quota history).

use serde_json::{Map, Value};

/// Normalized retention settings (bounded; see module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionSettings {
    /// `full` | `errors_warnings` | `off` (legacy
    /// `errors_only` heals to `full`).
    pub mode: String,
    pub retention_days: i64,
    pub max_rows: i64,
    pub max_storage_mb: i64,
    pub usage_history_retention_days: i64,
}

impl Default for RetentionSettings {
    fn default() -> Self {
        Self {
            mode: "full".to_string(),
            retention_days: 30,
            max_rows: 1000,
            max_storage_mb: 0,
            usage_history_retention_days: 0,
        }
    }
}

fn bounded(raw: &Map<String, Value>, key: &str, default: i64, max: i64) -> i64 {
    match raw.get(key).and_then(Value::as_i64) {
        // Negative is unusable input, not "unlimited": heal to
        // the default rather than silently disabling a bound.
        Some(value) if value >= 0 => value.min(max),
        _ => default,
    }
}

impl RetentionSettings {
    /// Normalize from a raw config map. Unknown mode heals to
    /// `full` (never silently stop recording on a typo).
    #[must_use]
    pub fn from_raw(raw: &Map<String, Value>) -> Self {
        let mode = match raw.get("observabilityMode").and_then(Value::as_str) {
            Some("off") => "off",
            Some("errors_warnings") => "errors_warnings",
            // Absent, unknown, and the retired
            // `errors_only` all mean every request.
            _ => "full",
        };
        Self {
            mode: mode.to_string(),
            retention_days: bounded(raw, "retentionDays", 30, 3650),
            // 1000 is the hard maximum: the pre-cap default
            // 5000 persisted into config.json on settings
            // saves, and `0` was documented as unlimited —
            // both contradict the cap, so `0` heals to 1000
            // and anything above clamps to 1000.
            max_rows: match bounded(raw, "maxRequestRecords", 1000, 1000) {
                0 => 1000,
                value => value,
            },
            max_storage_mb: bounded(raw, "maxStorageMb", 0, 1_000_000),
            usage_history_retention_days: bounded(raw, "usageHistoryRetentionDays", 0, 3650),
        }
    }

    /// Read `<data_dir>/config.json`; `None` when absent or
    /// unparsable (caller keeps the previous settings).
    #[must_use]
    pub fn from_data_dir(dir: &std::path::Path) -> Option<Self> {
        let text = std::fs::read_to_string(dir.join("config.json")).ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        Some(Self::from_raw(value.as_object()?))
    }

    /// Whether an event keeps its diagnostic detail row.
    /// `degraded` is the warn definition: failover or an
    /// upstream error recorded on an ok row. The
    /// ledger/rollup record is separate: only `off`
    /// suppresses it, so clean successes in
    /// `errors_warnings` still count for usage/quota.
    #[must_use]
    pub fn records_detail(&self, status: &str, degraded: bool) -> bool {
        match self.mode.as_str() {
            "off" => false,
            "errors_warnings" => status != "ok" || degraded,
            _ => true,
        }
    }

    /// JSON shape shared by the settings overlay and the
    /// observability status view (exact field names for UI).
    #[must_use]
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "observabilityMode": self.mode,
            "enableObservability": self.mode != "off",
            "retentionDays": self.retention_days,
            "maxRequestRecords": self.max_rows,
            "maxStorageMb": self.max_storage_mb,
            "usageHistoryRetentionDays": self.usage_history_retention_days,
        })
    }
}
