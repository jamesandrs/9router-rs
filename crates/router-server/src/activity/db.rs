use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::jsonl::go_marshal;
use super::store::{DbReport, Store};
use super::types::{DayBucket, Event};
use super::tz::{civil_from_days, day_key_of, days_from_civil};
use super::{
    DB_BUSY_TIMEOUT_MS, DB_INIT_BUSY_TIMEOUT_MS, DETAIL_MAX_ROWS, DETAIL_RETENTION_MS,
    PAYLOAD_VERSION,
};

impl Store {
    pub(super) fn db_file(&self) -> PathBuf {
        self.activity_dir.join("activity.sqlite3")
    }

    /// Open/create the SQLite store and run the one-time
    /// JSONL migration (see [`Self::migrate_jsonl`]).
    /// Failure leaves an explicit error state
    /// (`db_state`/doctor) with the JSONL files untouched for
    /// manual recovery; there is no fallback store.
    pub(super) fn init_db(&mut self) {
        if router_core::config::env::value("ROUTER_ACTIVITY_DB").is_some_and(|v| v == "off") {
            // J1: the JSONL rollback this knob selected no
            // longer exists. Honest no-op, never silent.
            tracing::warn!(
                "ROUTER_ACTIVITY_DB=off ignored: JSONL writer removed, sqlite is the only activity store"
            );
        }
        let _ = std::fs::create_dir_all(&self.activity_dir);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(
                &self.activity_dir,
                std::fs::Permissions::from_mode(0o700),
            );
        }
        let file = self.db_file();
        if !file.exists() {
            self.backup_jsonl();
        }
        match open_activity_db(&file) {
            Ok(mut conn) => {
                // Corrupt DB: explicit error state before any
                // write touches it; JSONL stays unmigrated.
                let integrity: rusqlite::Result<String> =
                    conn.query_row("PRAGMA quick_check", [], |row| row.get(0));
                if !matches!(&integrity, Ok(text) if text == "ok") {
                    let detail = match integrity {
                        Ok(text) => text,
                        Err(error) => error.to_string(),
                    };
                    tracing::warn!(%detail, file = %file.display(), "activity db corrupt; no fallback store");
                    self.db_state = format!(
                        "error: corrupt db ({detail}); activity unavailable until repaired"
                    );
                    chmod_db_files(&file);
                    return;
                }
                if let Err(error) = self.migrate_jsonl(&mut conn) {
                    tracing::warn!(%error, "activity db migration backfill failed; JSONL left in place");
                    self.db_state = format!("error: migration backfill failed: {error}");
                    chmod_db_files(&file);
                    return;
                }
                // Bound the record-path lock stall (see
                // DB_BUSY_TIMEOUT_MS) now the store is about
                // to be shared under its mutex.
                match conn.execute_batch(&format!("PRAGMA busy_timeout={DB_BUSY_TIMEOUT_MS}")) {
                    Ok(()) => {
                        self.db = Some(conn);
                        self.db_state = "sqlite (only store, J1)".to_string();
                        // Rollups rebuild from the primary
                        // store so a lost/corrupt JSON rollup
                        // cannot skew stats; day keys stay
                        // local (no rebucket).
                        if let Some(conn) = &self.db
                            && let Ok(rows) = read_db_events(conn)
                        {
                            self.days.clear();
                            self.dirty_months.clear();
                            for event in &rows {
                                self.add_to_rollup(event);
                            }
                            self.dirty_months.clear();
                        }
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0));
                        self.retention_pass(now);
                    }
                    Err(error) => {
                        tracing::warn!(%error, "activity db busy_timeout failed");
                        self.db_state = format!("error: busy_timeout failed: {error}");
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error, file = %file.display(), "activity db open failed; no fallback store");
                self.db_state = format!("error: {error}; activity unavailable until repaired");
            }
        }
        chmod_db_files(&file);
    }

    /// One-time JSONL migration: unmigrated month files
    /// (pre-J1 installs, fresh or with an existing DB) are
    /// backfilled idempotently in one transaction, reconciled
    /// (every scanned event present in the DB), then renamed
    /// `.jsonl.migrated` — never deleted, corrupt lines
    /// counted and preserved in the renamed file. After the
    /// rename no JSONL exists and none is ever written, so
    /// the migration cannot run again and prune/clear cannot
    /// resurrect. `usageDaily` rebuilds from the full DB so
    /// migrated and pre-existing rows bucket together.
    fn migrate_jsonl(&mut self, conn: &mut rusqlite::Connection) -> rusqlite::Result<()> {
        let month_files = self.list_files("events-", ".jsonl");
        let (events, corrupt) = if month_files.is_empty() {
            (Vec::new(), 0)
        } else {
            self.scan_events()
        };
        self.corrupt_lines.set(corrupt);
        backfill_db(conn, &events, &BTreeMap::new())?;
        let db_rows = read_db_events(conn).unwrap_or_default();
        let present: std::collections::BTreeSet<i64> = db_rows.iter().map(|row| row.id).collect();
        let mut rebuilt: BTreeMap<String, DayBucket> = BTreeMap::new();
        for row in &db_rows {
            Self::rollup_add(&mut rebuilt, &self.tz, row);
        }
        let daily = (|| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            tx.execute("DELETE FROM usageDaily", [])?;
            for (day, bucket) in &rebuilt {
                tx.execute(
                    "INSERT INTO usageDaily(dateKey,data) VALUES(?1,?2)",
                    rusqlite::params![day, daily_payload(bucket)],
                )?;
            }
            tx.commit()
        })();
        if let Err(error) = daily {
            tracing::warn!(%error, "activity usageDaily rebuild failed");
        }
        if month_files.is_empty() {
            return Ok(());
        }
        if events.iter().all(|event| present.contains(&event.id)) {
            self.migrated_jsonl_events = events.len();
            for month_file in &month_files {
                rename_migrated(month_file);
            }
            tracing::info!(
                migrated = events.len(),
                corrupt,
                "activity JSONL migrated to sqlite; month files renamed .migrated"
            );
        } else {
            tracing::warn!("activity JSONL migration not reconciled; month files left in place");
        }
        Ok(())
    }

    /// Numbered 0600 backups of the JSONL month files before
    /// first DB creation; retention bound = 3 newest per file.
    fn backup_jsonl(&self) {
        let dir = self.activity_dir.join("backups");
        for file in self.list_files("events-", ".jsonl") {
            let Some(name) = file.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            if std::fs::create_dir_all(&dir).is_err() {
                return;
            }
            let mut n = 1;
            while dir.join(format!("{name}.bak{n}")).exists() {
                n += 1;
            }
            let dest = dir.join(format!("{name}.bak{n}"));
            if std::fs::copy(&file, &dest).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600));
                }
            }
            // Retention: keep the 3 newest numbered backups.
            let mut backups: Vec<PathBuf> = std::fs::read_dir(&dir).map_or_else(
                |_| Vec::new(),
                |entries| {
                    entries
                        .filter_map(Result::ok)
                        .map(|e| e.path())
                        .filter(|path| {
                            path.file_name().is_some_and(|f| {
                                f.to_string_lossy().starts_with(&format!("{name}.bak"))
                            })
                        })
                        .collect()
                },
            );
            backups.sort();
            while backups.len() > 3 {
                let _ = std::fs::remove_file(backups.remove(0));
            }
        }
    }

    pub(super) fn backup_count(&self) -> usize {
        std::fs::read_dir(self.activity_dir.join("backups"))
            .map_or(0, |entries| entries.filter_map(Result::ok).count())
    }

    /// Insert one event into SQLite; failure is logged and
    /// counted and blocks by at most [`DB_BUSY_TIMEOUT_MS`]
    /// under a locked DB. The event stays in the recent ring
    /// and rollups but is not persisted (insert-failure loss
    /// accepted-and-logged, per ledger: activity is
    /// observability, chat never blocks).
    pub(super) fn db_insert(&mut self, event: &Event) {
        // One transaction per record (history+detail+daily):
        // three autocommit writes measured ~10x the JSONL-only
        // record cost; batched it is one WAL commit.
        let day = day_key_of(&self.tz, event.timestamp);
        let bucket = self.days.get(&day).cloned();
        if self.db.is_none() {
            self.db_write_failures += 1;
            tracing::warn!(
                failures = self.db_write_failures,
                "activity db unavailable; event not persisted"
            );
            return;
        }
        let Some(conn) = &mut self.db else { return };
        let result = (|| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            insert_event_db(&tx, event)?;
            if let Some(bucket) = bucket {
                let data = daily_payload(&bucket);
                tx.execute(
                    "INSERT INTO usageDaily(dateKey,data) VALUES(?1,?2) \
                     ON CONFLICT(dateKey) DO UPDATE SET data=excluded.data",
                    rusqlite::params![day, data],
                )?;
            }
            tx.commit()
        })();
        if let Err(error) = result {
            self.db_write_failures += 1;
            tracing::warn!(%error, failures = self.db_write_failures, "activity db insert failed");
        }
    }

    /// Go detail-retention pass: drop `requestDetails` rows
    /// older than 30d, then oldest beyond newest 5000, in
    /// bounded chunks. Fail-open (counted+logged); history
    /// reads come from `usageHistory`, so nothing bills or
    /// reads from the pruned rows.
    pub(super) fn retention_pass(&mut self, now_ms: i64) {
        self.last_retention_ms = now_ms;
        let Some(conn) = &self.db else { return };
        let cutoff = rfc3339_ms(now_ms.saturating_sub(DETAIL_RETENTION_MS));
        let result = (|| -> rusqlite::Result<usize> {
            let mut removed = 0_usize;
            loop {
                let n = conn.execute(
                    "DELETE FROM requestDetails WHERE id IN \
                     (SELECT id FROM requestDetails WHERE timestamp < ?1 LIMIT 5000)",
                    rusqlite::params![cutoff],
                )?;
                removed += n;
                if n < 5000 {
                    break;
                }
            }
            loop {
                let total: i64 =
                    conn.query_row("SELECT COUNT(*) FROM requestDetails", [], |r| r.get(0))?;
                let overflow = total - DETAIL_MAX_ROWS;
                if overflow <= 0 {
                    break;
                }
                let n = conn.execute(
                    "DELETE FROM requestDetails WHERE id IN \
                     (SELECT id FROM requestDetails ORDER BY timestamp ASC, \
                      CAST(id AS INTEGER) ASC LIMIT ?1)",
                    rusqlite::params![overflow.min(5000)],
                )?;
                removed += n;
                if n == 0 {
                    break;
                }
            }
            Ok(removed)
        })();
        match result {
            Ok(0) => {}
            Ok(removed) => {
                tracing::info!(removed, "activity detail retention pruned");
            }
            Err(error) => {
                self.db_write_failures += 1;
                tracing::warn!(%error, "activity detail retention failed (fail-open)");
            }
        }
    }

    /// Store snapshot: DB counts/sums plus the one-time
    /// migration report from this open. `reconciled` only
    /// when the DB is open (migration, if any, reconciled
    /// before the month files were renamed).
    #[must_use]
    pub fn db_report(&self) -> DbReport {
        let mut report = DbReport {
            state: self.db_state.clone(),
            path: self.db_file(),
            sqlite_version: rusqlite::version().to_string(),
            jsonl_events: self.migrated_jsonl_events,
            corrupt_lines: self.corrupt_lines.get(),
            backups: self.backup_count(),
            write_failures: self.db_write_failures,
            read_source: self.read_source().to_string(),
            size_bytes: std::fs::metadata(self.db_file()).map_or(0, |m| m.len()),
            ..DbReport::default()
        };
        if let Some(conn) = &self.db {
            let row = conn.query_row(
                "SELECT (SELECT COUNT(*) FROM usageHistory), \
                        (SELECT COUNT(*) FROM requestDetails), \
                        (SELECT COUNT(*) FROM usageDaily), \
                        COALESCE((SELECT SUM(promptTokens) FROM usageHistory),0), \
                        COALESCE((SELECT SUM(completionTokens) FROM usageHistory),0), \
                        (SELECT freelist_count FROM pragma_freelist_count()), \
                        (SELECT page_size FROM pragma_page_size())",
                [],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                        row.get::<_, i64>(6)?,
                    ))
                },
            );
            if let Ok((history, details, daily, input, output, freelist, page)) = row {
                report.history_rows = history;
                report.detail_rows = details;
                report.daily_rows = daily;
                report.input_tokens = input;
                report.output_tokens = output;
                report.reclaimable_bytes =
                    u64::try_from(freelist.saturating_mul(page)).unwrap_or(0);
                report.reconciled = true;
            }
        }
        report
    }

    /// Real `VACUUM` (Go `database_maintenance.go` parity);
    /// returns `(size_bytes, reclaimable_bytes, ok)` after —
    /// a locked DB reports `ok: false`, never silent success.
    pub fn vacuum_db(&mut self) -> (u64, u64, bool) {
        let mut ok = true;
        if let Some(conn) = &self.db
            && let Err(error) = conn.execute_batch("VACUUM")
        {
            ok = false;
            self.db_write_failures += 1;
            tracing::warn!(%error, "activity db vacuum failed");
        }
        let report = self.db_report();
        (report.size_bytes, report.reclaimable_bytes, ok)
    }
}

/// Rename a migrated month file to `<name>.migrated`,
/// never overwriting an earlier migration (`<name>.migrated.1`
/// etc.) and never deleting operator data. Failure is
/// logged; the next open re-runs the idempotent migration
/// and retries the rename.
fn rename_migrated(file: &Path) {
    let mut dest = PathBuf::from(format!("{}.migrated", file.display()));
    let mut n = 1;
    while dest.exists() {
        dest = PathBuf::from(format!("{}.migrated.{n}", file.display()));
        n += 1;
    }
    if let Err(error) = std::fs::rename(file, &dest) {
        tracing::warn!(%error, file = %file.display(), "activity JSONL rename to .migrated failed");
    }
}

/// timestamp shape; history rows here use the same, stated
/// divergence from Go's second-precision history stamps).
pub(super) fn rfc3339_ms(ts_ms: i64) -> String {
    let days = ts_ms.div_euclid(86_400_000);
    let rem = ts_ms.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3_600_000,
        (rem / 60_000) % 60,
        (rem / 1000) % 60,
        rem % 1000
    )
}

pub(super) fn chmod_db_files(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let path = PathBuf::from(format!("{}{suffix}", file.display()));
            if path.exists() {
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = file;
}

/// Open the activity store with Go pragmas (`internal/db/client.go`:
/// WAL, synchronous NORMAL, cache -8000, `foreign_keys` ON;
/// single connection under the store mutex, so no pool).
/// `busy_timeout` starts at Go's 5000 for DDL/backfill, then
/// `init_db` drops it to [`DB_BUSY_TIMEOUT_MS`] for the
/// record path. Schema is additive-only, Go-named tables with
/// DDL-compatible columns; no settings/connections tables, so
/// this is not a full Go database — stated precisely.
pub(super) fn open_activity_db(file: &Path) -> rusqlite::Result<rusqlite::Connection> {
    let conn = rusqlite::Connection::open(file)?;
    conn.execute_batch(&format!(
        "PRAGMA journal_mode=WAL; \
         PRAGMA busy_timeout={DB_INIT_BUSY_TIMEOUT_MS}; \
         PRAGMA synchronous=NORMAL; \
         PRAGMA temp_store=MEMORY; \
         PRAGMA cache_size=-8000; \
         PRAGMA foreign_keys=ON; \
         CREATE TABLE IF NOT EXISTS usageHistory (\
           id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp TEXT NOT NULL, \
           provider TEXT, model TEXT, connectionId TEXT, apiKey TEXT, \
           endpoint TEXT, promptTokens INTEGER DEFAULT 0, \
           completionTokens INTEGER DEFAULT 0, cost REAL DEFAULT 0, \
           status TEXT, tokens TEXT, meta TEXT, \
           clientKey TEXT DEFAULT '', sessionTag TEXT DEFAULT '', \
           tags TEXT DEFAULT ''); \
         CREATE INDEX IF NOT EXISTS idx_uh_ts ON usageHistory(timestamp DESC); \
         CREATE INDEX IF NOT EXISTS idx_uh_model ON usageHistory(model); \
         CREATE INDEX IF NOT EXISTS idx_uh_analytics \
           ON usageHistory(timestamp,provider,model,status,promptTokens,completionTokens,cost); \
         CREATE TABLE IF NOT EXISTS usageDaily (\
           dateKey TEXT PRIMARY KEY, data TEXT NOT NULL); \
         CREATE TABLE IF NOT EXISTS requestDetails (\
           id TEXT PRIMARY KEY, timestamp TEXT NOT NULL, provider TEXT, \
           model TEXT, connectionId TEXT, status TEXT, data TEXT NOT NULL); \
         CREATE INDEX IF NOT EXISTS idx_rd_ts ON requestDetails(timestamp DESC); \
         CREATE INDEX IF NOT EXISTS idx_rd_provider ON requestDetails(provider); \
         CREATE INDEX IF NOT EXISTS idx_rd_model ON requestDetails(model);"
    ))?;
    Ok(conn)
}

/// `usageDaily.data` payload: the day bucket plus the `_v`
/// shape marker (see [`PAYLOAD_VERSION`]).
pub(super) fn daily_payload(bucket: &DayBucket) -> String {
    let mut value = serde_json::to_value(bucket).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(object) = value.as_object_mut() {
        object.insert("_v".to_string(), PAYLOAD_VERSION.into());
    }
    value.to_string()
}

/// One event into history+detail. Credential columns stay
/// empty; `tokens`/`meta` carry only counters and routing
/// labels already in the JSONL event — no bodies, no keys.
pub(super) fn insert_event_db(conn: &rusqlite::Connection, event: &Event) -> rusqlite::Result<()> {
    let tokens = serde_json::json!({
        "_v": PAYLOAD_VERSION,
        "cachedTokens": event.cached_tokens,
        "cacheCreationTokens": event.cache_creation_tokens,
        "cacheCreation1hTokens": event.cache_creation_1h_tokens,
        "reasoningTokens": event.reasoning_tokens,
        "tokensSaved": event.tokens_saved,
        "rtkOriginalTokens": event.rtk_original_tokens,
    })
    .to_string();
    let meta = serde_json::json!({
        "_v": PAYLOAD_VERSION,
        "kind": event.kind,
        "requestedModel": event.requested_model,
        "durationMs": event.duration_ms,
        "statusCode": event.status_code,
        "finishReason": event.finish_reason,
        "toolCalls": event.tool_calls,
        "failoverFrom": event.failover_from,
        "client": event.client,
        "apiKeyId": event.api_key_id,
        "apiKeyName": event.api_key_name,
        "leg": event.leg,
        "rtkCategoryCounts": event.rtk_category_counts,
    })
    .to_string();
    let stamp = rfc3339_ms(event.timestamp);
    conn.execute(
        "INSERT OR IGNORE INTO usageHistory(id,timestamp,provider,model,connectionId,\
         apiKey,endpoint,promptTokens,completionTokens,cost,status,tokens,meta,\
         clientKey,sessionTag,tags) \
         VALUES(?1,?2,?3,?4,'','',?5,?6,?7,?8,?9,?10,?11,?12,'','')",
        rusqlite::params![
            event.id,
            stamp,
            event.upstream,
            event.model,
            event.kind,
            event.input_tokens,
            event.output_tokens,
            event.cost,
            event.status,
            tokens,
            meta,
            event.api_key_display,
        ],
    )?;
    let data = go_marshal(event).unwrap_or_else(|| "{}".to_string());
    conn.execute(
        "INSERT INTO requestDetails(id,timestamp,provider,model,connectionId,status,data) \
         VALUES(?1,?2,?3,?4,'',?5,?6) ON CONFLICT(id) DO NOTHING",
        rusqlite::params![
            event.id.to_string(),
            stamp,
            event.upstream,
            event.model,
            event.status,
            data,
        ],
    )?;
    Ok(())
}

/// Idempotent one-time migration backfill in one
/// transaction: existing rows are kept (`INSERT OR IGNORE` /
/// detail `DO NOTHING`, Go detail conflict semantics), so a
/// crash mid-migration rolls back and the next open resumes
/// to the same state before renaming the month files.
pub(super) fn backfill_db(
    conn: &mut rusqlite::Connection,
    events: &[Event],
    days: &BTreeMap<String, DayBucket>,
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for event in events {
        insert_event_db(&tx, event)?;
    }
    for (day, bucket) in days {
        let data = daily_payload(bucket);
        tx.execute(
            "INSERT INTO usageDaily(dateKey,data) VALUES(?1,?2) \
             ON CONFLICT(dateKey) DO UPDATE SET data=excluded.data",
            rusqlite::params![day, data],
        )?;
    }
    tx.commit()
}

/// Parse our RFC3339-millis stamp back to epoch ms.
pub(super) fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let num = |from: usize, len: usize| text.get(from..from + len)?.parse::<i64>().ok();
    let year = num(0, 4)?;
    let month = u32::try_from(num(5, 2)?).ok()?;
    let day = u32::try_from(num(8, 2)?).ok()?;
    let mut ms = days_from_civil(year, month, day) * 86_400_000
        + num(11, 2)? * 3_600_000
        + num(14, 2)? * 60_000
        + num(17, 2)? * 1000;
    if bytes.get(19) == Some(&b'.') {
        let frac: String = text[20..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if !frac.is_empty() {
            let scale = 10_i64.pow(u32::try_from(3usize.saturating_sub(frac.len())).unwrap_or(0));
            ms += frac.parse::<i64>().ok()? * scale;
        }
    }
    Some(ms)
}

/// Primary read: reconstruct every event from `usageHistory`
/// (columns + `tokens`/`meta` payloads carry the full event;
/// detail rows are diagnostics only and retention-pruned).
/// Any unparseable row errors the whole read — never a
/// silent partial history.
pub(super) fn read_db_events(conn: &rusqlite::Connection) -> rusqlite::Result<Vec<Event>> {
    let mut stmt = conn.prepare(
        "SELECT id,timestamp,provider,model,endpoint,promptTokens,\
         completionTokens,cost,status,tokens,meta,clientKey \
         FROM usageHistory ORDER BY id ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
            row.get::<_, Option<String>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, f64>(7)?,
            row.get::<_, Option<String>>(8)?,
            row.get::<_, Option<String>>(9)?,
            row.get::<_, Option<String>>(10)?,
            row.get::<_, Option<String>>(11)?,
        ))
    })?;
    let mut events = Vec::new();
    for row in rows {
        events.push(event_from_history_row(row?)?);
    }
    Ok(events)
}

/// One `usageHistory` row as read by [`read_db_events`].
type HistoryRow = (
    i64,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
    f64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Reconstruct one event from its `usageHistory` row; any
/// unparseable field errors the whole read.
fn event_from_history_row(row: HistoryRow) -> rusqlite::Result<Event> {
    let (
        id,
        stamp,
        provider,
        model,
        endpoint,
        input,
        output,
        cost,
        status,
        tokens,
        meta,
        client_key,
    ) = row;
    let invalid = || {
        rusqlite::Error::InvalidColumnType(
            0,
            "usageHistory row".to_string(),
            rusqlite::types::Type::Text,
        )
    };
    let timestamp = parse_rfc3339_ms(&stamp).ok_or_else(invalid)?;
    let tokens: Value = tokens
        .as_deref()
        .map_or(Ok(Value::Null), serde_json::from_str)
        .map_err(|_| invalid())?;
    let meta: Value = meta
        .as_deref()
        .map_or(Ok(Value::Null), serde_json::from_str)
        .map_err(|_| invalid())?;
    let opt = |value: &Value, key: &str| value.get(key).and_then(Value::as_i64);
    let text = |value: &Value, key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let status = status.unwrap_or_default();
    if status != "ok" && status != "error" {
        return Err(invalid());
    }
    Ok(Event {
        id,
        timestamp,
        kind: {
            let kind = text(&meta, "kind");
            if kind.is_empty() {
                endpoint.unwrap_or_default()
            } else {
                kind
            }
        },
        model: model.unwrap_or_default(),
        requested_model: text(&meta, "requestedModel"),
        upstream: provider.unwrap_or_default(),
        input_tokens: input,
        output_tokens: output,
        cached_tokens: opt(&tokens, "cachedTokens"),
        cache_creation_tokens: opt(&tokens, "cacheCreationTokens"),
        cache_creation_1h_tokens: opt(&tokens, "cacheCreation1hTokens"),
        reasoning_tokens: opt(&tokens, "reasoningTokens"),
        cost,
        duration_ms: opt(&meta, "durationMs").unwrap_or(0),
        status,
        status_code: opt(&meta, "statusCode"),
        finish_reason: text(&meta, "finishReason"),
        tool_calls: opt(&meta, "toolCalls"),
        failover_from: text(&meta, "failoverFrom"),
        client: text(&meta, "client"),
        tokens_saved: opt(&tokens, "tokensSaved").unwrap_or(0),
        rtk_original_tokens: opt(&tokens, "rtkOriginalTokens").unwrap_or(0),
        rtk_category_counts: meta
            .get("rtkCategoryCounts")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default(),
        api_key_id: text(&meta, "apiKeyId"),
        api_key_name: text(&meta, "apiKeyName"),
        api_key_display: client_key.unwrap_or_default(),
        leg: meta.get("leg").and_then(Value::as_bool).unwrap_or(false),
    })
}
