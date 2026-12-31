//! Plan templates (V6, Go `db/plans.go` +
//! `handlers/dashboard/plans.go` @`82f140b`): CRUD in
//! the keys store, resolution in `governance::plan`.
//! Delete nulls out referencing keys (safer than Go's
//! 409-refuse / dangling read; stated divergence).

use serde_json::{Value, json};

use super::parse::{parse_model_list, parse_object, string_field};
use super::secret::mint;
use super::store::KeyStore;
use super::{Outcome, error, ok};
use crate::governance::PlanPolicy;

const MAX_PLAN_NAME: usize = 200;
const MAX_PLAN_DESC: usize = 2000;

pub(super) fn ensure_plans_table(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS plans (\
           id TEXT PRIMARY KEY, name TEXT NOT NULL, \
           description TEXT NOT NULL DEFAULT '', \
           limitMicros INTEGER NOT NULL DEFAULT 0, \
           limitTokens INTEGER NOT NULL DEFAULT 0, \
           rpmLimit INTEGER NOT NULL DEFAULT 0, \
           tpmLimit INTEGER NOT NULL DEFAULT 0, \
           rphLimit INTEGER NOT NULL DEFAULT 0, \
           rpdLimit INTEGER NOT NULL DEFAULT 0, \
           concurrencyLimit INTEGER NOT NULL DEFAULT 0, \
           period TEXT NOT NULL DEFAULT 'monthly', \
           alertPct INTEGER NOT NULL DEFAULT 0, \
           hardCutoff INTEGER NOT NULL DEFAULT 0, \
           allowedModels TEXT NOT NULL DEFAULT '[]', \
           createdAt TEXT NOT NULL DEFAULT '', \
           updatedAt TEXT NOT NULL DEFAULT '');",
    )
    .map_err(|e| e.to_string())?;
    // Go seed: default plan is table shape, not data.
    conn.execute(
        "INSERT OR IGNORE INTO plans (id, name, description, period, alertPct) \
         VALUES ('default', 'Default', 'Default plan for existing keys', 'monthly', 80)",
        [],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn plan_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PlanPolicy> {
    let allowed: String = row.get(13)?;
    // Corrupt stored allowlist fails closed: empty list
    // means allow-all, so an unparseable restriction must
    // never degrade to it. Empty string is the legacy
    // no-restriction spelling (key-side parity).
    let allowed_models: Vec<String> = if allowed.trim().is_empty() {
        Vec::new()
    } else {
        serde_json::from_str(&allowed).map_err(|_| {
            rusqlite::Error::InvalidColumnType(
                13,
                format!(
                    "plan {} allowedModels is corrupt (not a JSON string array);                      refusing to read it as allow-all",
                    row.get::<_, String>(0).unwrap_or_default()
                ),
                rusqlite::types::Type::Text,
            )
        })?
    };
    if allowed_models.len() > 200 || allowed_models.iter().any(|m| m.trim().is_empty()) {
        return Err(rusqlite::Error::InvalidColumnType(
            13,
            format!(
                "plan {} allowedModels is corrupt (empty or too many entries);                  refusing to read it as allow-all",
                row.get::<_, String>(0).unwrap_or_default()
            ),
            rusqlite::types::Type::Text,
        ));
    }
    let plan = PlanPolicy {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        limit_micros: row.get(3)?,
        limit_tokens: row.get(4)?,
        rpm_limit: row.get(5)?,
        tpm_limit: row.get(6)?,
        rph_limit: row.get(7)?,
        rpd_limit: row.get(8)?,
        concurrency_limit: row.get(9)?,
        period: row.get(10)?,
        alert_pct: row.get(11)?,
        hard_cutoff: row.get::<_, i64>(12)? != 0,
        allowed_models,
        created_at: row.get(14)?,
        updated_at: row.get(15)?,
    };
    // Stored values the write path would refuse are
    // corruption on read too: negative limits read as
    // unlimited downstream, a bogus period never windows.
    let invalid = plan.limit_micros < 0
        || plan.limit_tokens < 0
        || plan.rpm_limit < 0
        || plan.tpm_limit < 0
        || plan.rph_limit < 0
        || plan.rpd_limit < 0
        || plan.concurrency_limit < 0
        || !(0..=100).contains(&plan.alert_pct)
        || !matches!(
            plan.period.as_str(),
            "daily" | "weekly" | "monthly" | "total"
        );
    if invalid {
        return Err(rusqlite::Error::InvalidColumnType(
            0,
            format!(
                "plan {} stored limits/period are corrupt; refusing to resolve it",
                plan.id
            ),
            rusqlite::types::Type::Text,
        ));
    }
    Ok(plan)
}

const PLAN_COLS: &str = "id, name, description, limitMicros, limitTokens, \
    rpmLimit, tpmLimit, rphLimit, rpdLimit, concurrencyLimit, period, \
    alertPct, hardCutoff, allowedModels, createdAt, updatedAt";

impl KeyStore {
    pub(super) fn plan(&self, id: &str) -> Result<Option<PlanPolicy>, String> {
        match self.conn.query_row(
            &format!("SELECT {PLAN_COLS} FROM plans WHERE id = ?1"),
            [id],
            plan_from_row,
        ) {
            Ok(plan) => Ok(Some(plan)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn plans(&self) -> Result<Vec<PlanPolicy>, String> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT {PLAN_COLS} FROM plans ORDER BY createdAt DESC, rowid DESC"
            ))
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], plan_from_row)
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }

    fn plan_key_count(&self, id: &str) -> Result<i64, String> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM apiKeys WHERE planId = ?1",
                [id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())
    }
}

fn plan_view(plan: &PlanPolicy) -> Value {
    json!({
        "id": plan.id, "name": plan.name, "description": plan.description,
        "limitMicros": plan.limit_micros, "limitTokens": plan.limit_tokens,
        "rpmLimit": plan.rpm_limit, "tpmLimit": plan.tpm_limit,
        "rphLimit": plan.rph_limit, "rpdLimit": plan.rpd_limit,
        "concurrencyLimit": plan.concurrency_limit, "period": plan.period,
        "alertPct": plan.alert_pct, "hardCutoff": plan.hard_cutoff,
        "allowedModels": plan.allowed_models,
        "createdAt": plan.created_at, "updatedAt": plan.updated_at,
    })
}

/// Merge a partial plan write onto `base` (Go
/// `planFromRequest` validation messages verbatim).
fn plan_from_request(
    map: &serde_json::Map<String, Value>,
    base: PlanPolicy,
) -> Result<PlanPolicy, Outcome> {
    let mut plan = base;
    if let Some(name) = string_field(map, "name")? {
        plan.name = name.trim().to_string();
    }
    if plan.name.is_empty() {
        return Err(error(400, "name is required"));
    }
    if plan.name.len() > MAX_PLAN_NAME {
        return Err(error(400, "name is too long"));
    }
    if let Some(desc) = string_field(map, "description")? {
        plan.description = desc.trim().to_string();
    }
    if plan.description.len() > MAX_PLAN_DESC {
        return Err(error(400, "description is too long"));
    }
    for (field, slot) in [
        ("limitMicros", &mut plan.limit_micros),
        ("limitTokens", &mut plan.limit_tokens),
        ("rpmLimit", &mut plan.rpm_limit),
        ("tpmLimit", &mut plan.tpm_limit),
        ("rphLimit", &mut plan.rph_limit),
        ("rpdLimit", &mut plan.rpd_limit),
        ("concurrencyLimit", &mut plan.concurrency_limit),
        ("alertPct", &mut plan.alert_pct),
    ] {
        match map.get(field) {
            None | Some(Value::Null) => {}
            Some(v) => match v.as_i64() {
                Some(n) => *slot = n,
                None => return Err(error(400, "invalid JSON")),
            },
        }
    }
    match map.get("hardCutoff") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(b)) => plan.hard_cutoff = *b,
        Some(_) => return Err(error(400, "invalid JSON")),
    }
    if let Some(period) = string_field(map, "period")? {
        plan.period = period.trim().to_string();
    }
    if let Some(models) = map.get("allowedModels").filter(|v| !v.is_null()) {
        plan.allowed_models = parse_model_list(models)?;
    }
    if plan.limit_micros < 0 || plan.limit_tokens < 0 {
        return Err(error(
            400,
            "budget limits must be zero (unlimited) or positive",
        ));
    }
    if plan.rpm_limit < 0
        || plan.tpm_limit < 0
        || plan.rph_limit < 0
        || plan.rpd_limit < 0
        || plan.concurrency_limit < 0
    {
        return Err(error(
            400,
            "rate limits must be zero (unlimited) or positive",
        ));
    }
    if !matches!(
        plan.period.as_str(),
        "daily" | "weekly" | "monthly" | "total"
    ) {
        return Err(error(
            400,
            "period must be one of daily, weekly, monthly, total",
        ));
    }
    if !(0..=100).contains(&plan.alert_pct) {
        return Err(error(400, "alertPct must be between 0 and 100"));
    }
    Ok(plan)
}

fn write_plan(store: &KeyStore, plan: &PlanPolicy, now: &str) -> Result<(), String> {
    store
        .conn
        .execute(
            "INSERT INTO plans (id, name, description, limitMicros, limitTokens, \
             rpmLimit, tpmLimit, rphLimit, rpdLimit, concurrencyLimit, period, \
             alertPct, hardCutoff, allowedModels, createdAt, updatedAt) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?15) \
             ON CONFLICT(id) DO UPDATE SET name=?2, description=?3, \
             limitMicros=?4, limitTokens=?5, rpmLimit=?6, tpmLimit=?7, \
             rphLimit=?8, rpdLimit=?9, concurrencyLimit=?10, period=?11, \
             alertPct=?12, hardCutoff=?13, allowedModels=?14, updatedAt=?15",
            rusqlite::params![
                plan.id,
                plan.name,
                plan.description,
                plan.limit_micros,
                plan.limit_tokens,
                plan.rpm_limit,
                plan.tpm_limit,
                plan.rph_limit,
                plan.rpd_limit,
                plan.concurrency_limit,
                plan.period,
                plan.alert_pct,
                i64::from(plan.hard_cutoff),
                serde_json::to_string(&plan.allowed_models).unwrap_or_else(|_| "[]".into()),
                now,
            ],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// `/api/plans*` ops: list/get/create/update/delete/keys.
/// Mutations ride the keys backup via caller `mutate`.
pub(super) fn plan_op(store: &mut KeyStore, op: &str, id: &str, body: &str, now: &str) -> Outcome {
    match op {
        "plans_list" => match store.plans() {
            Ok(plans) => ok(json!({"plans": plans.iter().map(plan_view).collect::<Vec<_>>()})),
            Err(e) => error(500, &e),
        },
        "plans_get" => {
            if id.is_empty() {
                return error(400, "missing plan id");
            }
            match store.plan(id) {
                Ok(Some(plan)) => ok(plan_view(&plan)),
                Ok(None) => error(404, "plan not found"),
                Err(e) => error(500, &e),
            }
        }
        "plans_keys" => {
            if id.is_empty() {
                return error(400, "missing plan id");
            }
            match store.plan_key_count(id) {
                Ok(keys) => ok(json!({"id": id, "keys": keys})),
                Err(e) => error(500, &e),
            }
        }
        "plans_create" | "plans_update" => {
            let Some(map) = parse_object(body) else {
                return error(400, "invalid JSON");
            };
            let base = if op == "plans_create" {
                PlanPolicy {
                    period: "monthly".into(),
                    ..PlanPolicy::default()
                }
            } else {
                if id.is_empty() {
                    return error(400, "missing plan id");
                }
                match store.plan(id) {
                    Ok(Some(plan)) => plan,
                    Ok(None) => return error(404, "plan not found"),
                    Err(e) => return error(500, &e),
                }
            };
            let mut plan = match plan_from_request(&map, base) {
                Ok(plan) => plan,
                Err(outcome) => return outcome,
            };
            if op == "plans_create" {
                // Server-minted id (Go uuid; mint pair's id half).
                match mint() {
                    Ok((new_id, _)) => plan.id = new_id,
                    Err(e) => return error(500, &format!("mint plan id: {e}")),
                }
                plan.created_at = now.to_string();
            } else {
                plan.id = id.to_string();
            }
            plan.updated_at = now.to_string();
            if let Err(e) = store.backup() {
                return error(500, &e);
            }
            match write_plan(store, &plan, now) {
                Ok(()) => ok(plan_view(&plan)),
                Err(e) => error(500, &e),
            }
        }
        "plans_delete" => {
            if id.is_empty() {
                return error(400, "missing plan id");
            }
            if let Err(e) = store.backup() {
                return error(500, &e);
            }
            // Null-out referencing keys in the same mutation:
            // they fall back to own columns, never dangle.
            let cleared = store.conn.execute(
                "UPDATE apiKeys SET planId = '', updatedAt = ?1 WHERE planId = ?2",
                rusqlite::params![now, id],
            );
            match cleared {
                Ok(cleared) => match store.conn.execute("DELETE FROM plans WHERE id = ?1", [id]) {
                    Ok(_) => ok(json!({"status": "ok", "id": id, "keysCleared": cleared})),
                    Err(e) => error(500, &e.to_string()),
                },
                Err(e) => error(500, &e.to_string()),
            }
        }
        _ => error(404, "not found"),
    }
}
