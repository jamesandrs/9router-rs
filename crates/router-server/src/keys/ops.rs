use serde_json::{Value, json};

use super::auth::rfc3339_ms;
use super::parse::{
    parse_governance, parse_model_list, parse_object, string_field, write_governance,
};
use super::secret::{mask_secret, rfc3339_utc};
use super::store::{KeyRow, KeyStore};
use super::{
    IMPORT_GAP, KeyPolicy, MAX_BULK_DELETE, MAX_NAME_LEN, MAX_NOTE_LEN, Outcome,
    WARN_AUTH_REOPENED, WARN_NO_ACTIVE_KEY, error, gap, ok, period_window,
};

/// The recorded core: one dashboard keys operation against the
/// store. `mint`/`now` are injected so recordings are
/// deterministic; HTTP passes [`super::secret::mint`] + wall clock.
pub fn apply_op(
    store: &mut KeyStore,
    op: &str,
    id: &str,
    body: &str,
    now_rfc3339: &str,
    mint: &dyn Fn() -> std::io::Result<(String, String)>,
) -> Outcome {
    let now = OpNow {
        rfc3339: now_rfc3339,
        ms: rfc3339_ms(now_rfc3339).unwrap_or(0),
    };
    let seams = UsageSeams {
        usage: &|_, _, _, _| (0, 0),
        activity_head: &|| 0,
    };
    apply_op_with_usage(store, op, id, body, now, mint, &seams)
}

/// Usage lookup for governance reads:
/// `(key_id, since_ms, reset_after_id, reset_at_ms)` ->
/// `(total_tokens, spent_micros)` from activity, main row
/// only (fusion legs excluded), free/unpriced cost 0.
/// The HTTP edge supplies it; recordings/tests use zeros.
pub type UsageFn<'a> = &'a dyn Fn(&str, i64, i64, i64) -> (i64, i64);

/// One operation instant: display string + precise ms.
/// The ms half is the wall clock itself, never re-derived
/// from the second-precision string.
#[derive(Clone, Copy)]
pub struct OpNow<'a> {
    pub rfc3339: &'a str,
    pub ms: i64,
}

/// Activity seams the HTTP edge supplies (usage reads +
/// head id for the reset marker); tests use zeros/stubs.
pub struct UsageSeams<'a> {
    pub usage: UsageFn<'a>,
    pub activity_head: &'a dyn Fn() -> i64,
}

pub fn apply_op_with_usage(
    store: &mut KeyStore,
    op: &str,
    id: &str,
    body: &str,
    now: OpNow<'_>,
    mint: &dyn Fn() -> std::io::Result<(String, String)>,
    seams: &UsageSeams<'_>,
) -> Outcome {
    let (now_rfc3339, now_ms, usage) = (now.rfc3339, now.ms, seams.usage);
    // Land coalesced usage counts before any read or row
    // change (Go flushes on toggle/delete; list/rotate too so
    // the dashboard count is never stale). Direct UPDATE, no
    // credential backup.
    store.flush_pending_usage();
    match op {
        "list" => match store.rows() {
            // A dangling/corrupt plan fails the read
            // closed (500) instead of silently showing
            // own-column ceilings as if unplanned.
            Ok(rows)
                if rows
                    .iter()
                    .any(|row| resolve_row_checked(store, row).is_err()) =>
            {
                let message = rows
                    .iter()
                    .find_map(|row| resolve_row_checked(store, row).err())
                    .unwrap_or_default();
                error(500, &message)
            }
            Ok(rows) => ok(Value::Array(
                rows.iter()
                    .map(|row| {
                        let mut view = row.view();
                        // V6: remaining/usage arms read resolved
                        // (plan-under-key) ceilings; view columns
                        // stay stored truth + planId.
                        let resolved = resolve_row(store, row);
                        let g = &resolved;
                        let effective_micros = g.effective_limit_micros(now_ms);
                        if g.token_quota > 0 || effective_micros > 0 || g.limit_tokens > 0 {
                            let (used_tokens, _) =
                                usage(&row.id, 0, g.quota_reset_after_id, g.quota_reset_at_ms);
                            let (window_start, window_end) =
                                period_window(&g.budget_period, now_ms);
                            let (period_tokens, spent_micros) = usage(
                                &row.id,
                                window_start,
                                g.quota_reset_after_id,
                                g.quota_reset_at_ms,
                            );
                            view["usedTokens"] = json!(used_tokens);
                            view["spentMicros"] = json!(spent_micros);
                            view["spentTokens"] = json!(period_tokens);
                            view["remainingTokens"] = json!(if g.token_quota > 0 {
                                (g.token_quota - used_tokens).max(0)
                            } else if g.limit_tokens > 0 {
                                (g.limit_tokens - period_tokens).max(0)
                            } else {
                                0
                            });
                            view["remainingMicros"] = json!(if effective_micros > 0 {
                                (effective_micros - spent_micros).max(0)
                            } else {
                                0
                            });
                            view["budgetResetAt"] =
                                json!(window_end.map_or_else(String::new, rfc3339_utc));
                        }
                        view
                    })
                    .collect(),
            )),
            Err(e) => error(500, &e),
        },
        "create" => create(store, body, now, mint),
        "delete" => {
            if id.is_empty() {
                return error(400, "missing apiKey id");
            }
            mutate(store, |store| {
                let removed = store
                    .conn
                    .execute("DELETE FROM apiKeys WHERE id = ?1", [id])
                    .map_err(|e| e.to_string())?;
                let mut body = json!({"status": "ok", "success": true, "id": id});
                if removed > 0 && store.counts().is_ok_and(|(total, _)| total == 0) {
                    tracing::warn!(stored = 0, "last client key deleted, auth reopened");
                    body["warning"] = json!(WARN_AUTH_REOPENED);
                }
                Ok(ok(body))
            })
        }
        "bulk_delete" => bulk_delete(store, body),
        "toggle" => toggle(store, id, body, now_rfc3339),
        "rotate" => rotate(store, id, now_rfc3339, mint),
        "update" => update_labels(store, id, body, now_rfc3339),
        "import" => gap(IMPORT_GAP),
        "reset_quota" => reset_quota(store, id, now_rfc3339, now_ms, (seams.activity_head)()),
        "models_get" => models_get(store, id),
        "models_put" => models_put(store, id, body, now_rfc3339),
        "budget" => budget_view(store, id, now_ms, usage),
        op if op.starts_with("plans_") => super::plans::plan_op(store, op, id, body, now_rfc3339),
        op if op.starts_with("templates_") => {
            super::templates::template_op(store, op, body, now_rfc3339, now_ms)
        }
        _ => error(404, "not found"),
    }
}

fn mutate(
    store: &mut KeyStore,
    f: impl FnOnce(&mut KeyStore) -> Result<Outcome, String>,
) -> Outcome {
    if let Err(e) = store.backup() {
        return error(500, &e);
    }
    match f(store) {
        Ok(outcome) => outcome,
        Err(e) => error(500, &e),
    }
}

fn create(
    store: &mut KeyStore,
    body: &str,
    now: OpNow<'_>,
    mint: &dyn Fn() -> std::io::Result<(String, String)>,
) -> Outcome {
    let now_rfc3339 = now.rfc3339;
    let Some(map) = parse_object(body) else {
        return error(400, "invalid JSON");
    };
    // Divergence: no caller-supplied secret or id.
    for field in ["key", "id"] {
        match string_field(&map, field) {
            Ok(Some(s)) if !s.is_empty() => {
                return error(
                    400,
                    "caller-supplied key/id is not accepted; the secret is minted server-side",
                );
            }
            Ok(_) => {}
            Err(outcome) => return outcome,
        }
    }
    let name = match string_field(&map, "name") {
        Ok(name) => name.unwrap_or_default().trim().to_string(),
        Err(outcome) => return outcome,
    };
    if name.len() > MAX_NAME_LEN {
        return error(400, "name is too long");
    }
    let machine_id = match string_field(&map, "machineId") {
        Ok(machine_id) => machine_id.unwrap_or_default(),
        Err(outcome) => return outcome,
    };
    let mut patch = match parse_governance(&map) {
        Ok(patch) => patch,
        Err(outcome) => return outcome,
    };
    // V7 create-time preset: template fills unset fields,
    // explicit body values win.
    match string_field(&map, "templateId") {
        Ok(Some(template_id)) if !template_id.trim().is_empty() => {
            if let Err(outcome) =
                super::templates::apply_preset(store, &mut patch, template_id.trim(), now.ms)
            {
                return outcome;
            }
        }
        Ok(_) => {}
        Err(outcome) => return outcome,
    }
    if let Some(outcome) = unknown_plan(store, patch.plan_id.as_deref()) {
        return outcome;
    }
    let (id, secret) = match mint() {
        Ok(pair) => pair,
        Err(e) => return error(500, &format!("mint key: {e}")),
    };
    let hash = router_core::sha256::hex_digest(secret.as_bytes());
    let display = mask_secret(&secret);
    mutate(store, |store| {
        store
            .conn
            .execute(
                "INSERT INTO apiKeys (id, keyHash, keyDisplay, name, machineId, \
                 isActive, createdAt, updatedAt) VALUES (?1, ?2, ?3, ?4, ?5, 1, ?6, ?6)",
                rusqlite::params![
                    id,
                    hash,
                    display,
                    if name.is_empty() { None } else { Some(name) },
                    machine_id,
                    now_rfc3339
                ],
            )
            .map_err(|e| e.to_string())?;
        // Governance columns ride the same mutation/backup.
        let mut row = KeyRow {
            id: id.clone(),
            key_display: String::new(),
            name: None,
            note: String::new(),
            machine_id: String::new(),
            is_active: 1,
            created_at: String::new(),
            expires_at: String::new(),
            last_used_at: String::new(),
            used_count: 0,
            governance: KeyPolicy {
                hard_cutoff: true,
                ..KeyPolicy::default()
            },
            metadata: String::new(),
            quota_reset_id: 0,
        };
        patch.apply(&mut row);
        write_governance(store, &row, now_rfc3339)?;
        // The secret appears here and in rotate, nowhere else.
        Ok(ok(json!({
            "status": "ok", "success": true, "id": id, "key": secret,
        })))
    })
}

fn bulk_delete(store: &mut KeyStore, body: &str) -> Outcome {
    let Some(map) = parse_object(body) else {
        return error(400, "invalid JSON");
    };
    let ids: Vec<String> = match map.get("ids") {
        Some(Value::Array(items)) => {
            let mut ids = Vec::new();
            for item in items {
                match item.as_str() {
                    Some(s) => ids.push(s.to_string()),
                    None => return error(400, "invalid JSON"),
                }
            }
            ids
        }
        _ => Vec::new(),
    };
    if ids.is_empty() {
        return error(400, "ids[] is required");
    }
    if ids.len() > MAX_BULK_DELETE {
        return error(400, "Bulk delete is limited to 50 keys per request");
    }
    // Per-key semantics (Go): one bad id never aborts the rest.
    mutate(store, |store| {
        let mut deleted: Vec<String> = Vec::new();
        let mut failed: Vec<Value> = Vec::new();
        for id in &ids {
            match store.exists(id) {
                Ok(true) => match store
                    .conn
                    .execute("DELETE FROM apiKeys WHERE id = ?1", [id])
                {
                    Ok(_) => deleted.push(id.clone()),
                    Err(e) => failed.push(json!({"id": id, "error": e.to_string()})),
                },
                Ok(false) => failed.push(json!({"id": id, "error": "Key not found"})),
                Err(e) => failed.push(json!({"id": id, "error": e})),
            }
        }
        // Audit counts only; ids/secrets never logged.
        tracing::info!(
            deleted = deleted.len(),
            failed = failed.len(),
            "bulk key delete"
        );
        let mut body = json!({"deleted": deleted, "failed": failed});
        if !deleted.is_empty() && store.counts().is_ok_and(|(total, _)| total == 0) {
            tracing::warn!(stored = 0, "last client key deleted, auth reopened");
            body["warning"] = json!(WARN_AUTH_REOPENED);
        }
        Ok(ok(body))
    })
}

fn toggle(store: &mut KeyStore, id: &str, body: &str, now: &str) -> Outcome {
    if id.is_empty() {
        return error(400, "missing apiKey id");
    }
    // Go ignores an unparseable toggle body and flips; a
    // present non-bool isActive leaves the *bool allocated
    // false in encoding/json/v2, so it sets false (fuzz-found).
    let explicit = parse_object(body).and_then(|map| match map.get("isActive") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_bool().unwrap_or(false)),
    });
    let new_status = match explicit {
        Some(status) => status,
        None => match store.rows() {
            Ok(rows) => match rows.iter().find(|row| row.id == id) {
                Some(row) => row.is_active != 1,
                None => return error(404, "api key not found"),
            },
            Err(e) => return error(500, &e),
        },
    };
    mutate(store, |store| {
        let changed = store
            .conn
            .execute(
                "UPDATE apiKeys SET isActive = ?1, updatedAt = ?2 WHERE id = ?3",
                rusqlite::params![i64::from(new_status), now, id],
            )
            .map_err(|e| e.to_string())?;
        let mut body = json!({
            "status": "ok", "success": true, "id": id, "isActive": new_status,
        });
        if changed > 0
            && !new_status
            && store
                .counts()
                .is_ok_and(|(total, active)| total > 0 && active == 0)
        {
            tracing::warn!(active = 0, "last active client key toggled off");
            body["warning"] = json!(WARN_NO_ACTIVE_KEY);
        }
        Ok(ok(body))
    })
}

fn rotate(
    store: &mut KeyStore,
    id: &str,
    now: &str,
    mint: &dyn Fn() -> std::io::Result<(String, String)>,
) -> Outcome {
    if id.is_empty() {
        return error(400, "missing apiKey id");
    }
    match store.exists(id) {
        Ok(true) => {}
        Ok(false) => return error(404, "api key not found"),
        Err(e) => return error(500, &e),
    }
    let (_, secret) = match mint() {
        Ok(pair) => pair,
        Err(e) => return error(500, &format!("mint key: {e}")),
    };
    let hash = router_core::sha256::hex_digest(secret.as_bytes());
    let display = mask_secret(&secret);
    // Old hash replaced in the same statement: the leaked secret
    // stops resolving on the very next lookup (no cache).
    mutate(store, |store| {
        store
            .conn
            .execute(
                "UPDATE apiKeys SET keyHash = ?1, keyDisplay = ?2, updatedAt = ?3 \
                 WHERE id = ?4",
                rusqlite::params![hash, display, now, id],
            )
            .map_err(|e| e.to_string())?;
        Ok(ok(json!({"status": "ok", "id": id, "key": secret})))
    })
}

fn update_labels(store: &mut KeyStore, id: &str, body: &str, now: &str) -> Outcome {
    if id.is_empty() {
        return error(400, "missing apiKey id");
    }
    let Some(map) = parse_object(body) else {
        return error(400, "invalid JSON");
    };
    let name = match string_field(&map, "name") {
        Ok(name) => name.map(|s| s.trim().to_string()),
        Err(outcome) => return outcome,
    };
    let note = match string_field(&map, "note") {
        Ok(note) => note.map(|s| s.trim().to_string()),
        Err(outcome) => return outcome,
    };
    // Go checks existence before caps (recorded): a missing id
    // is 404 even with an over-long note.
    let existing = match store.rows() {
        Ok(rows) => match rows.into_iter().find(|row| row.id == id) {
            Some(row) => row,
            None => return error(404, "api key not found"),
        },
        Err(e) => return error(500, &e),
    };
    let patch = match parse_governance(&map) {
        Ok(patch) => patch,
        Err(outcome) => return outcome,
    };
    if let Some(outcome) = unknown_plan(store, patch.plan_id.as_deref()) {
        return outcome;
    }
    if name.as_ref().is_some_and(|n| n.len() > MAX_NAME_LEN) {
        return error(400, "name is too long");
    }
    if note.as_ref().is_some_and(|n| n.len() > MAX_NOTE_LEN) {
        return error(400, "note is too long");
    }
    mutate(store, |store| {
        if let Some(name) = &name {
            store
                .conn
                .execute(
                    "UPDATE apiKeys SET name = ?1, updatedAt = ?2 WHERE id = ?3",
                    rusqlite::params![name, now, id],
                )
                .map_err(|e| e.to_string())?;
        }
        if let Some(note) = &note {
            store
                .conn
                .execute(
                    "UPDATE apiKeys SET note = ?1, updatedAt = ?2 WHERE id = ?3",
                    rusqlite::params![note, now, id],
                )
                .map_err(|e| e.to_string())?;
        }
        let mut row = existing;
        patch.apply(&mut row);
        write_governance(store, &row, now)?;
        let g = &row.governance;
        Ok(ok(json!({
            "status": "ok", "id": id, "planId": g.plan_id,
            "limits": {
                "rpm": g.rate_limit_rpm, "tpm": g.rate_limit_tpm,
                "concurrency": g.rate_limit_concurrency,
                "rph": g.rate_limit_rph, "rpd": g.rate_limit_rpd,
                "tokenQuota": g.token_quota, "queueTimeoutMs": g.queue_timeout_ms,
                "contextLimit": g.context_limit,
            },
            "governance": {
                "allowedModels": g.allowed_models,
                "expiresAt": row.expires_at,
                "limitMicros": g.limit_micros,
                "tempBudgetIncreaseMicros": g.temp_budget_increase_micros,
                "tempBudgetExpiry": g.temp_budget_expiry,
                "maxBudgetPerSession": g.max_budget_per_session,
                "maxIterations": g.max_iterations,
                "requireSessionID": g.require_session_id,
                "budgetUsd": crate::governance::micros_to_usd(g.limit_micros),
                "limitTokens": g.limit_tokens,
                "budgetPeriod": g.budget_period,
                "alertPct": g.alert_pct,
                "hardCutoff": g.hard_cutoff,
            },
        })))
    })
}

fn reset_quota(store: &mut KeyStore, id: &str, now: &str, now_ms: i64, after_id: i64) -> Outcome {
    if id.is_empty() {
        return error(400, "missing apiKey id");
    }
    let row = match store.rows() {
        Ok(rows) => match rows.into_iter().find(|row| row.id == id) {
            Some(row) => row,
            None => return error(404, "api key not found"),
        },
        Err(e) => return error(500, &e),
    };
    // Reset marker: (activity head id, precise now_ms).
    // Rows at/below the head stop counting toward
    // tokenQuota and the period budget even when they
    // share the reset's second/ms; history is untouched.
    // `now_ms` is the caller's wall clock, never re-derived
    // from the second-precision RFC3339 string (that
    // truncation was the device reset-race root).
    mutate(store, |store| {
        store
            .conn
            .execute(
                "UPDATE apiKeys SET quotaResetAtMs = ?1, \
                 quotaResetAfterId = ?2, \
                 quotaResetId = quotaResetId + 1, updatedAt = ?3 WHERE id = ?4",
                rusqlite::params![now_ms, after_id, now, id],
            )
            .map_err(|e| e.to_string())?;
        Ok(ok(json!({
            "status": "ok", "id": id, "usedTokens": 0,
            "tokenQuota": row.governance.token_quota,
            "quotaResetId": row.quota_reset_id + 1,
        })))
    })
}

fn models_get(store: &mut KeyStore, id: &str) -> Outcome {
    if id.is_empty() {
        return error(400, "missing apiKey id");
    }
    match store.rows() {
        Ok(rows) => match rows.into_iter().find(|row| row.id == id) {
            Some(row) => ok(json!({"id": id, "models": row.governance.allowed_models})),
            None => error(404, "api key not found"),
        },
        Err(e) => error(500, &e),
    }
}

fn models_put(store: &mut KeyStore, id: &str, body: &str, now: &str) -> Outcome {
    if id.is_empty() {
        return error(400, "missing apiKey id");
    }
    let Some(map) = parse_object(body) else {
        return error(400, "invalid JSON");
    };
    let models = match map.get("models") {
        Some(value) => match parse_model_list(value) {
            Ok(models) => models,
            Err(outcome) => return outcome,
        },
        None => return error(400, "models: must be an array of model ids"),
    };
    let mut row = match store.rows() {
        Ok(rows) => match rows.into_iter().find(|row| row.id == id) {
            Some(row) => row,
            None => return error(404, "api key not found"),
        },
        Err(e) => return error(500, &e),
    };
    mutate(store, |store| {
        row.governance.allowed_models.clone_from(&models);
        write_governance(store, &row, now)?;
        Ok(ok(json!({"id": id, "models": models})))
    })
}

/// V6 resolution, fail-closed: plan under key. A named
/// plan that is missing or corrupt is an error, never a
/// silent fall back to own columns (that would drop the
/// plan's limits/allowlist). Delete nulls referencing
/// keys, so a dangling id is corruption.
pub(super) fn resolve_row_checked(store: &KeyStore, row: &KeyRow) -> Result<KeyPolicy, String> {
    if row.governance.plan_id.is_empty() {
        return Ok(row.governance.clone());
    }
    match store.plan(&row.governance.plan_id) {
        Ok(Some(plan)) => Ok(row.governance.resolved_with_plan(Some(&plan))),
        Ok(None) => Err(format!(
            "api key {} references unknown plan {}; refusing to resolve it as unplanned",
            row.id, row.governance.plan_id
        )),
        Err(e) => Err(e),
    }
}

/// Dashboard-count resolution (doctor governed count
/// only): a missing/corrupt plan leaves stored columns
/// for the count; every enforcement/read surface uses
/// [`resolve_row_checked`].
pub(super) fn resolve_row(store: &KeyStore, row: &KeyRow) -> KeyPolicy {
    resolve_row_checked(store, row).unwrap_or_else(|_| row.governance.clone())
}

/// Go policy handler: unknown plan refused 400, never stored dangling.
fn unknown_plan(store: &KeyStore, plan_id: Option<&str>) -> Option<Outcome> {
    let plan_id = plan_id.filter(|id| !id.is_empty())?;
    match store.plan(plan_id) {
        Ok(Some(_)) => None,
        Ok(None) => Some(error(400, &format!("unknown plan: {plan_id}"))),
        Err(e) => Some(error(500, &e)),
    }
}

/// Period budget read for the policy modal (Go
/// `ApiKeyBudget` shape). Spend is activity cost/tokens in
/// the open UTC window since the later of window start and
/// the quota-reset marker, main row only; free/unpriced
/// turns cost 0, so the cost axis never trips on free
/// lanes (note says so when armed).
fn budget_view(store: &mut KeyStore, id: &str, now_ms: i64, usage: UsageFn<'_>) -> Outcome {
    if id.is_empty() {
        return error(400, "missing apiKey id");
    }
    let row = match store.rows() {
        Ok(rows) => match rows.into_iter().find(|row| row.id == id) {
            Some(row) => row,
            None => return error(404, "api key not found"),
        },
        Err(e) => return error(500, &e),
    };
    let resolved = match resolve_row_checked(store, &row) {
        Ok(resolved) => resolved,
        Err(e) => return error(500, &e),
    };
    let g = &resolved;
    let period = if g.budget_period.is_empty() {
        "monthly".to_string()
    } else {
        g.budget_period.clone()
    };
    let (window_start, window_end) = period_window(&period, now_ms);
    let (spent_tokens, spent_micros) = usage(
        id,
        window_start,
        g.quota_reset_after_id,
        g.quota_reset_at_ms,
    );
    // V4: budget view reads the same effective ceiling
    // the gate enforces (temp raise folded, read-time
    // reversion); stored base + raise echo alongside.
    let effective_micros = g.effective_limit_micros(now_ms);
    let armed = effective_micros > 0 || g.limit_tokens > 0;
    let exhausted = (effective_micros > 0 && spent_micros >= effective_micros)
        || (g.limit_tokens > 0 && spent_tokens >= g.limit_tokens);
    let approaching = !exhausted
        && g.alert_pct > 0
        && ((effective_micros > 0 && spent_micros * 100 >= effective_micros * g.alert_pct)
            || (g.limit_tokens > 0 && spent_tokens * 100 >= g.limit_tokens * g.alert_pct));
    let mut body = json!({
        "id": id,
        "limitMicros": effective_micros,
        "tempBudgetIncreaseMicros": g.temp_budget_increase_micros,
        "tempBudgetExpiry": g.temp_budget_expiry,
        "limitTokens": g.limit_tokens,
        "period": period,
        "alertPct": g.alert_pct,
        "hardCutoff": g.hard_cutoff,
        "armed": armed,
        "spentMicros": spent_micros,
        "spentTokens": spent_tokens,
        "remainingMicros": if effective_micros > 0 {
            (effective_micros - spent_micros).max(0)
        } else { 0 },
        "remainingTokens": if g.limit_tokens > 0 {
            (g.limit_tokens - spent_tokens).max(0)
        } else { 0 },
        "resetAt": window_end.map_or_else(String::new, rfc3339_utc),
        "status": if exhausted {
            "exhausted"
        } else if approaching {
            "approaching"
        } else {
            "ok"
        },
    });
    if armed {
        body["note"] = json!(
            "spend counts priced activity cost in the UTC window; free/unpriced turns cost 0"
        );
    }
    ok(body)
}
