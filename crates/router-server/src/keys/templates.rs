//! Key templates (V7, Go `db/keytemplates.go` +
//! `handlers/dashboard/apikeys_keytemplates.go`
//! @`82f140b`): named policy snapshots, list/create/
//! preview. A template is a value, not a link. Apply
//! is create-time only: key create `templateId` fills
//! governance fields the body left unset (Go leaves
//! preset application to the client; server-side fill
//! is the stated divergence, same preset semantics).
use super::auth::rfc3339_ms;
use super::parse::{GovernancePatch, parse_object, string_field};
use super::secret::{mint, rfc3339_utc};
use super::store::{KeyRow, KeyStore};
use super::{Outcome, ok};
use serde_json::{Map, Value, json};
const MAX_NAME: usize = 200;
const MAX_DESC: usize = 2000;
const MAX_TTL_SECS: i64 = 315_360_000;
pub(super) fn ensure_templates_table(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS key_templates (\
           id TEXT PRIMARY KEY, name TEXT NOT NULL, \
           description TEXT NOT NULL DEFAULT '', \
           policy TEXT NOT NULL, \
           source_key_id TEXT NOT NULL DEFAULT '', \
           created_at TEXT NOT NULL, updated_at TEXT NOT NULL);\
         CREATE UNIQUE INDEX IF NOT EXISTS \
           idx_key_templates_name \
           ON key_templates(name COLLATE NOCASE);",
    )
    .map_err(|e| e.to_string())
}
#[derive(Default, Clone)]
pub(super) struct PolicyDoc {
    rpm: i64,
    tpm: i64,
    rph: i64,
    rpd: i64,
    concurrency: i64,
    token_quota: i64,
    queue_timeout_ms: i64,
    limit_micros: i64,
    limit_tokens: i64,
    period: String,
    alert_pct: i64,
    hard_cutoff: bool,
    context_limit: i64,
    expiry_mode: String,
    ttl_seconds: i64,
    plan_id: String,
    allowed_models: Vec<String>,
}
impl PolicyDoc {
    fn view(&self) -> Value {
        let mut expiry = json!({"mode": self.expiry_mode});
        if self.ttl_seconds != 0 {
            expiry["ttlSeconds"] = json!(self.ttl_seconds);
        }
        let mut doc = json!({
            "schemaVersion": 1,
            "rateLimit": {"rpm": self.rpm, "tpm": self.tpm,
                "rph": self.rph, "rpd": self.rpd,
                "concurrency": self.concurrency},
            "tokenQuota": self.token_quota,
            "queueTimeoutMs": self.queue_timeout_ms,
            "budget": {"limitMicros": self.limit_micros,
                "limitTokens": self.limit_tokens,
                "period": self.period,
                "alertPct": self.alert_pct,
                "hardCutoff": self.hard_cutoff},
            "contextLimit": self.context_limit,
            "expiry": expiry,
            "allowedModels": self.allowed_models,
        });
        if !self.plan_id.is_empty() {
            doc["planId"] = json!(self.plan_id);
        }
        doc
    }
}
fn int_field(map: &Map<String, Value>, field: &str) -> Result<i64, ()> {
    match map.get(field) {
        None | Some(Value::Null) => Ok(0),
        Some(v) => v.as_i64().ok_or(()),
    }
}
fn sub(map: &Map<String, Value>, field: &str) -> Result<Map<String, Value>, ()> {
    match map.get(field) {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(o)) => Ok(o.clone()),
        Some(_) => Err(()),
    }
}
fn str_of(map: &Map<String, Value>, field: &str) -> Result<String, ()> {
    match map.get(field) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(()),
    }
}
/// Parse a submitted/stored policy document. Type errors
fn parse_doc(value: &Value) -> Result<(PolicyDoc, i64), ()> {
    let map = value.as_object().ok_or(())?;
    // Strict schema-v1 shape: an unknown field is a typo
    // whose limit would otherwise silently drop to
    // unlimited, so it refuses instead of ignoring.
    let known = |map: &Map<String, Value>, fields: &[&str]| {
        map.keys().all(|key| fields.contains(&key.as_str()))
    };
    if !known(
        map,
        &[
            "schemaVersion",
            "rateLimit",
            "tokenQuota",
            "queueTimeoutMs",
            "budget",
            "contextLimit",
            "expiry",
            "allowedModels",
            "planId",
        ],
    ) {
        return Err(());
    }
    let rate = sub(map, "rateLimit")?;
    let budget = sub(map, "budget")?;
    let expiry = sub(map, "expiry")?;
    if !known(&rate, &["rpm", "tpm", "rph", "rpd", "concurrency"])
        || !known(
            &budget,
            &[
                "limitMicros",
                "limitTokens",
                "period",
                "alertPct",
                "hardCutoff",
            ],
        )
        || !known(&expiry, &["mode", "ttlSeconds"])
    {
        return Err(());
    }
    let allowed = match map.get("allowedModels") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|i| i.as_str().map(str::to_string).ok_or(()))
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(()),
    };
    let hard_cutoff = match budget.get("hardCutoff") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(()),
    };
    Ok((
        PolicyDoc {
            rpm: int_field(&rate, "rpm")?,
            tpm: int_field(&rate, "tpm")?,
            rph: int_field(&rate, "rph")?,
            rpd: int_field(&rate, "rpd")?,
            concurrency: int_field(&rate, "concurrency")?,
            token_quota: int_field(map, "tokenQuota")?,
            queue_timeout_ms: int_field(map, "queueTimeoutMs")?,
            limit_micros: int_field(&budget, "limitMicros")?,
            limit_tokens: int_field(&budget, "limitTokens")?,
            period: str_of(&budget, "period")?,
            alert_pct: int_field(&budget, "alertPct")?,
            hard_cutoff,
            context_limit: int_field(map, "contextLimit")?,
            expiry_mode: str_of(&expiry, "mode")?,
            ttl_seconds: int_field(&expiry, "ttlSeconds")?,
            plan_id: str_of(map, "planId")?,
            allowed_models: allowed,
        },
        int_field(map, "schemaVersion")?,
    ))
}
fn issue(path: &str, code: &str, message: &str, blocking: bool) -> Value {
    json!({"path": path, "code": code,
        "message": message, "blocking": blocking})
}
fn warn(code: &str, message: &str, ack: bool) -> Value {
    json!({"code": code, "message": message,
        "requiresAcknowledgement": ack})
}
fn tpl_error(status: u16, code: &str, message: &str) -> Outcome {
    Outcome {
        status,
        body: json!({"error": message, "code": code}),
    }
}
fn tpl_error_full(
    status: u16,
    code: &str,
    message: &str,
    warnings: Option<Vec<Value>>,
    issues: Option<Vec<Value>>,
) -> Outcome {
    let mut body = json!({"error": message, "code": code});
    if let Some(w) = warnings {
        body["warnings"] = json!(w);
    }
    if let Some(i) = issues {
        body["issues"] = json!(i);
    }
    Outcome { status, body }
}
fn plan_issue(store: &KeyStore, doc: &PolicyDoc) -> Vec<Value> {
    if doc.plan_id.is_empty() {
        return Vec::new();
    }
    match store.plan(&doc.plan_id) {
        Ok(Some(_)) => Vec::new(),
        _ => vec![issue(
            "policy.planId",
            "UNKNOWN_PLAN",
            "the referenced plan does not exist; refusing \
             to save or apply a template that would silently \
             drop its plan limits",
            true,
        )],
    }
}
/// Go `normalizeKeyTemplatePolicy`: validation messages
fn normalize_allowlist(doc: &mut PolicyDoc, issues: &mut Vec<Value>) {
    let cleaned: Vec<String> = doc
        .allowed_models
        .iter()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .collect();
    if cleaned.len() > 200 {
        issues.push(issue(
            "policy.allowedModels",
            "INVALID_FIELD",
            &format!("too many model patterns: {}, maximum is 200", cleaned.len()),
            true,
        ));
    } else if let Some(long) = cleaned.iter().find(|m| m.len() > 256) {
        let head: String = long.chars().take(32).collect();
        issues.push(issue(
            "policy.allowedModels",
            "INVALID_FIELD",
            &format!("model pattern exceeds 256 characters: \"{head}…\""),
            true,
        ));
    } else {
        doc.allowed_models = cleaned;
    }
}
fn normalize_counts(doc: &PolicyDoc, issues: &mut Vec<Value>) {
    let mut add = |path: &str, msg: &str| {
        issues.push(issue(path, "INVALID_FIELD", msg, true));
    };
    for (name, value) in [
        ("rpm", doc.rpm),
        ("tpm", doc.tpm),
        ("rph", doc.rph),
        ("rpd", doc.rpd),
        ("concurrency", doc.concurrency),
    ] {
        if value < 0 {
            add(
                &format!("policy.rateLimit.{name}"),
                &format!("{name} must be zero (unlimited) or a positive count"),
            );
        }
    }
    if doc.token_quota < 0 {
        add(
            "policy.tokenQuota",
            "tokenQuota must be zero (unlimited) or a positive count",
        );
    }
    if doc.queue_timeout_ms < 0 {
        add(
            "policy.queueTimeoutMs",
            "queueTimeoutMs must be zero or a positive count",
        );
    }
    if doc.context_limit < 0 {
        add(
            "policy.contextLimit",
            "contextLimit must be zero (model default) or a positive count",
        );
    }
}
fn normalize(store: Option<&KeyStore>, mut doc: PolicyDoc, schema: i64) -> (PolicyDoc, Vec<Value>) {
    let mut issues = Vec::new();
    let add = |issues: &mut Vec<Value>, path: &str, msg: String| {
        issues.push(issue(path, "INVALID_FIELD", &msg, true));
    };
    if schema != 1 {
        add(
            &mut issues,
            "policy.schemaVersion",
            "schemaVersion must be 1".into(),
        );
    }
    normalize_counts(&doc, &mut issues);
    if doc.limit_micros < 0 || doc.limit_tokens < 0 {
        add(
            &mut issues,
            "policy.budget.limitMicros",
            "budget limits must be zero (unlimited) or positive".into(),
        );
    }
    if doc.period.is_empty() {
        doc.period = "monthly".into();
    } else if !matches!(
        doc.period.as_str(),
        "daily" | "weekly" | "monthly" | "total"
    ) {
        add(
            &mut issues,
            "policy.budget.period",
            "budget period must be daily, weekly, monthly or total".into(),
        );
    }
    if !(0..=100).contains(&doc.alert_pct) {
        add(
            &mut issues,
            "policy.budget.alertPct",
            "alertPct must be between 0 and 100".into(),
        );
    }
    match doc.expiry_mode.as_str() {
        "none" => {
            if doc.ttl_seconds != 0 {
                add(
                    &mut issues,
                    "policy.expiry.ttlSeconds",
                    "ttlSeconds is only valid with relative expiry".into(),
                );
            }
        }
        "relative" => {
            if doc.ttl_seconds <= 0 || doc.ttl_seconds > MAX_TTL_SECS {
                add(
                    &mut issues,
                    "policy.expiry.ttlSeconds",
                    "ttlSeconds must be a positive lifetime of at most ten years".into(),
                );
            }
        }
        _ => add(
            &mut issues,
            "policy.expiry.mode",
            "expiry mode must be none or relative".into(),
        ),
    }
    if let Some(store) = store {
        issues.extend(plan_issue(store, &doc));
    }
    normalize_allowlist(&mut doc, &mut issues);
    (doc, issues)
}
fn has_blocking(issues: &[Value]) -> bool {
    issues
        .iter()
        .any(|i| i["blocking"].as_bool().unwrap_or(false))
}
/// Snapshot one key's governance columns (Go
fn snapshot(row: &KeyRow, now_ms: i64) -> (PolicyDoc, Vec<Value>) {
    let g = &row.governance;
    let mut warnings = Vec::new();
    let mut doc = PolicyDoc {
        rpm: g.rate_limit_rpm,
        tpm: g.rate_limit_tpm,
        rph: g.rate_limit_rph,
        rpd: g.rate_limit_rpd,
        concurrency: g.rate_limit_concurrency,
        token_quota: g.token_quota,
        queue_timeout_ms: g.queue_timeout_ms,
        limit_micros: g.limit_micros,
        limit_tokens: g.limit_tokens,
        period: if g.budget_period.is_empty() {
            "monthly".into()
        } else {
            g.budget_period.clone()
        },
        alert_pct: g.alert_pct,
        hard_cutoff: g.hard_cutoff,
        context_limit: g.context_limit,
        expiry_mode: "none".into(),
        ttl_seconds: 0,
        plan_id: g.plan_id.clone(),
        allowed_models: g.allowed_models.clone(),
    };
    if !row.expires_at.is_empty() {
        match rfc3339_ms(&row.expires_at) {
            None => warnings.push(warn(
                "EXPIRY_NOT_DERIVABLE",
                "The source expiry cannot be expressed as a lifetime. \
                 The template has no expiry; set one in the editor if needed.",
                true,
            )),
            Some(expires_ms) => {
                if expires_ms <= now_ms {
                    warnings.push(warn(
                        "KEY_EXPIRED",
                        "The source key has expired. Keys created \
                         from the template get a fresh lifetime.",
                        true,
                    ));
                }
                let ttl = rfc3339_ms(&row.created_at)
                    .map_or(0, |created| (expires_ms - created).div_euclid(1000));
                if ttl > 0 {
                    doc.expiry_mode = "relative".into();
                    doc.ttl_seconds = ttl;
                    warnings.push(warn(
                        "EXPIRY_CONVERTED_TO_RELATIVE",
                        &format!(
                            "The fixed expiry date becomes a lifetime of \
                             {ttl} seconds from creation."
                        ),
                        false,
                    ));
                } else {
                    warnings.push(warn(
                        "EXPIRY_NOT_DERIVABLE",
                        "The source expiry cannot be expressed as a lifetime. \
                         The template has no expiry; set one in the editor if needed.",
                        true,
                    ));
                }
            }
        }
    }
    (doc, warnings)
}
struct Stored {
    id: String,
    name: String,
    description: String,
    policy: String,
    source_key_id: String,
    created_at: String,
    updated_at: String,
}
impl KeyStore {
    fn templates(&self) -> Result<Vec<Stored>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, name, description, policy, \
                 source_key_id, created_at, updated_at \
                 FROM key_templates ORDER BY LOWER(name), id",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Stored {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    description: r.get(2)?,
                    policy: r.get(3)?,
                    source_key_id: r.get(4)?,
                    created_at: r.get(5)?,
                    updated_at: r.get(6)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())
    }
    pub(super) fn template_doc(&self, id: &str) -> Result<Option<PolicyDoc>, String> {
        let row = self.conn.query_row(
            "SELECT policy FROM key_templates WHERE id = ?1",
            [id],
            |r| r.get::<_, String>(0),
        );
        match row {
            Ok(raw) => {
                let value: Value = serde_json::from_str(&raw)
                    .map_err(|_| "stored template policy is unreadable".to_string())?;
                let (doc, schema) = parse_doc(&value)
                    .map_err(|()| "stored template policy is unreadable".to_string())?;
                // Stored docs validate on read too: a torn
                // or hand-edited policy (negative limits,
                // bogus period/expiry) must never apply as
                // unlimited. Plan existence is checked by
                // the apply path, which can name it.
                let (doc, issues) = normalize(None, doc, schema);
                if has_blocking(&issues) {
                    let messages: Vec<&str> = issues
                        .iter()
                        .filter_map(|i| i["message"].as_str())
                        .collect();
                    return Err(format!(
                        "stored template policy is invalid: {}",
                        messages.join("; ")
                    ));
                }
                Ok(Some(doc))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
}
fn view(stored: &Stored) -> Result<Value, ()> {
    let value: Value = serde_json::from_str(&stored.policy).map_err(|_| ())?;
    let (doc, schema) = parse_doc(&value)?;
    // Invalid stored policies list as unreadable, never
    // as a usable template.
    let (doc, issues) = normalize(None, doc, schema);
    if has_blocking(&issues) {
        return Err(());
    }
    Ok(json!({
        "id": stored.id, "name": stored.name,
        "description": stored.description,
        "policy": doc.view(),
        "sourceKeyId": stored.source_key_id,
        "createdAt": stored.created_at,
        "updatedAt": stored.updated_at,
    }))
}
fn snapshot_from_key(
    store: &KeyStore,
    key_id: &str,
    now_ms: i64,
) -> Result<(PolicyDoc, Vec<Value>), Outcome> {
    match store.rows() {
        Ok(rows) => match rows.iter().find(|r| r.id == key_id) {
            Some(row) => Ok(snapshot(row, now_ms)),
            None => Err(tpl_error(404, "KEY_NOT_FOUND", "key not found")),
        },
        Err(_) => Err(tpl_error(
            500,
            "STORAGE_FAILED",
            "failed to read the source key",
        )),
    }
}
/// `/api/key-templates*` ops: list/create/preview (Go
pub(super) fn template_op(
    store: &mut KeyStore,
    op: &str,
    body: &str,
    now: &str,
    now_ms: i64,
) -> Outcome {
    match op {
        "templates_list" => match store.templates() {
            Ok(rows) => {
                let mut templates = Vec::new();
                let mut unreadable = Vec::new();
                for row in &rows {
                    match view(row) {
                        Ok(v) => templates.push(v),
                        Err(()) => unreadable.push(json!({
                            "id": row.id, "name": row.name,
                            "code": "VALIDATION_FAILED",
                        })),
                    }
                }
                ok(json!({"templates": templates,
                    "unreadable": unreadable}))
            }
            Err(_) => tpl_error(500, "STORAGE_FAILED", "failed to list key templates"),
        },
        "templates_preview" => preview(store, body, now_ms),
        "templates_create" => create(store, body, now, now_ms),
        _ => tpl_error(404, "VALIDATION_FAILED", "not found"),
    }
}
fn preview(store: &KeyStore, body: &str, now_ms: i64) -> Outcome {
    let map = if body.trim().is_empty() {
        Map::new()
    } else {
        match parse_object(body) {
            Some(map) => map,
            None => {
                return tpl_error(400, "VALIDATION_FAILED", "invalid JSON");
            }
        }
    };
    let from_key = string_field(&map, "fromKeyId")
        .ok()
        .flatten()
        .unwrap_or_default();
    if let Some(policy) = map.get("policy").filter(|v| !v.is_null()) {
        let Ok((doc, schema)) = parse_doc(policy) else {
            return tpl_error(400, "VALIDATION_FAILED", "invalid JSON");
        };
        let (doc, issues) = normalize(Some(store), doc, schema);
        if has_blocking(&issues) {
            return tpl_error_full(
                400,
                "VALIDATION_FAILED",
                "The policy is invalid",
                None,
                Some(issues),
            );
        }
        return ok(json!({"policy": doc.view(),
            "warnings": [], "issues": issues}));
    }
    if !from_key.is_empty() {
        return match snapshot_from_key(store, &from_key, now_ms) {
            Ok((doc, warnings)) => {
                let (doc, issues) = normalize(Some(store), doc, 1);
                if has_blocking(&issues) {
                    return tpl_error_full(
                        400,
                        "VALIDATION_FAILED",
                        "The policy is invalid",
                        Some(warnings),
                        Some(issues),
                    );
                }
                ok(json!({
                    "policy": doc.view(), "warnings": warnings,
                    "issues": issues,
                }))
            }
            Err(outcome) => outcome,
        };
    }
    tpl_error(
        400,
        "VALIDATION_FAILED",
        "Provide exactly one of policy or fromKeyId",
    )
}
type ResolvedDoc = Result<(PolicyDoc, Vec<Value>, Vec<Value>), Outcome>;
fn resolve_create_doc(
    store: &KeyStore,
    policy: Option<&Value>,
    from_key: &str,
    acknowledge: &[String],
    now_ms: i64,
) -> ResolvedDoc {
    if let Some(policy) = policy {
        let Ok((doc, schema)) = parse_doc(policy) else {
            return Err(tpl_error(400, "VALIDATION_FAILED", "invalid JSON"));
        };
        let (doc, issues) = normalize(Some(store), doc, schema);
        if has_blocking(&issues) {
            return Err(tpl_error_full(
                400,
                "VALIDATION_FAILED",
                "The policy is invalid",
                None,
                Some(issues),
            ));
        }
        Ok((doc, Vec::new(), issues))
    } else {
        let (doc, warnings) = snapshot_from_key(store, from_key, now_ms)?;
        let pending: Vec<Value> = warnings
            .iter()
            .filter(|w| {
                w["requiresAcknowledgement"].as_bool().unwrap_or(false)
                    && !acknowledge
                        .iter()
                        .any(|c| c == w["code"].as_str().unwrap_or_default())
            })
            .cloned()
            .collect();
        if !pending.is_empty() {
            let codes: Vec<&str> = pending.iter().filter_map(|w| w["code"].as_str()).collect();
            return Err(tpl_error_full(
                409,
                "ACKNOWLEDGEMENT_REQUIRED",
                &format!("Acknowledge before saving: {}", codes.join(", ")),
                Some(pending),
                None,
            ));
        }
        let (doc, issues) = normalize(Some(store), doc, 1);
        if has_blocking(&issues) {
            return Err(tpl_error_full(
                400,
                "VALIDATION_FAILED",
                "The policy is invalid",
                Some(warnings),
                Some(issues),
            ));
        }
        Ok((doc, warnings, issues))
    }
}
fn create(store: &mut KeyStore, body: &str, now: &str, now_ms: i64) -> Outcome {
    let Some(map) = parse_object(body) else {
        return tpl_error(400, "VALIDATION_FAILED", "invalid JSON");
    };
    let name = string_field(&map, "name")
        .ok()
        .flatten()
        .unwrap_or_default()
        .trim()
        .to_string();
    if name.is_empty() {
        return tpl_error(400, "VALIDATION_FAILED", "Name is required");
    }
    if name.len() > MAX_NAME {
        return tpl_error(400, "VALIDATION_FAILED", "name is too long");
    }
    let description = string_field(&map, "description")
        .ok()
        .flatten()
        .unwrap_or_default()
        .trim()
        .to_string();
    if description.len() > MAX_DESC {
        return tpl_error(400, "VALIDATION_FAILED", "description is too long");
    }
    let from_key = string_field(&map, "fromKeyId")
        .ok()
        .flatten()
        .unwrap_or_default();
    let policy = map.get("policy").filter(|v| !v.is_null());
    if policy.is_none() == from_key.is_empty() {
        return tpl_error(
            400,
            "VALIDATION_FAILED",
            "Provide exactly one of policy or fromKeyId",
        );
    }
    let acknowledge: Vec<String> = match map.get("acknowledge") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|i| i.as_str().map(str::to_string))
            .collect(),
        Some(_) => return tpl_error(400, "VALIDATION_FAILED", "invalid JSON"),
    };
    if !acknowledge.is_empty() && from_key.is_empty() {
        return tpl_error(
            400,
            "VALIDATION_FAILED",
            "acknowledge is only accepted with fromKeyId",
        );
    }
    let (doc, warnings, issues) =
        match resolve_create_doc(store, policy, &from_key, &acknowledge, now_ms) {
            Ok(triple) => triple,
            Err(outcome) => return outcome,
        };
    // Case-insensitive name conflict (Go typed 409).
    match store.templates() {
        Ok(rows) if rows.iter().any(|r| r.name.eq_ignore_ascii_case(&name)) => {
            return tpl_error(
                409,
                "TEMPLATE_NAME_CONFLICT",
                &format!("A template named \"{name}\" already exists"),
            );
        }
        Ok(_) => {}
        Err(_) => {
            return tpl_error(500, "STORAGE_FAILED", "failed to create key template");
        }
    }
    insert_template(
        store,
        name,
        description,
        from_key,
        &doc,
        (&warnings, &issues),
        now,
    )
}
fn insert_template(
    store: &mut KeyStore,
    name: String,
    description: String,
    from_key: String,
    doc: &PolicyDoc,
    notes: (&[Value], &[Value]),
    now: &str,
) -> Outcome {
    let Ok((id, _)) = mint() else {
        return tpl_error(500, "STORAGE_FAILED", "failed to create key template");
    };
    if let Err(e) = store.backup() {
        return tpl_error(500, "STORAGE_FAILED", &e);
    }
    let policy_json = doc.view().to_string();
    let inserted = store.conn.execute(
        "INSERT INTO key_templates (id, name, description, \
         policy, source_key_id, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        rusqlite::params![id, name, description, policy_json, from_key, now],
    );
    match inserted {
        Ok(_) => {}
        Err(e) if e.to_string().contains("UNIQUE") => {
            return tpl_error(
                409,
                "TEMPLATE_NAME_CONFLICT",
                &format!("A template named \"{name}\" already exists"),
            );
        }
        Err(_) => {
            return tpl_error(500, "STORAGE_FAILED", "failed to create key template");
        }
    }
    let stored = Stored {
        id,
        name,
        description,
        policy: policy_json,
        source_key_id: from_key,
        created_at: now.to_string(),
        updated_at: now.to_string(),
    };
    match view(&stored) {
        Ok(template) => Outcome {
            status: 201,
            body: json!({"template": template,
                "warnings": notes.0, "issues": notes.1}),
        },
        Err(()) => tpl_error(
            500,
            "STORAGE_FAILED",
            "stored template policy is unreadable",
        ),
    }
}
/// Create-time preset apply: fill patch fields the create
pub(super) fn apply_preset(
    store: &KeyStore,
    patch: &mut GovernancePatch,
    template_id: &str,
    now_ms: i64,
) -> Result<(), Outcome> {
    let doc = match store.template_doc(template_id) {
        Ok(Some(doc)) => doc,
        Ok(None) => {
            return Err(super::error(
                400,
                &format!("unknown template: {template_id}"),
            ));
        }
        Err(e) => return Err(super::error(500, &e)),
    };
    let fill = |slot: &mut Option<i64>, value: i64| {
        if slot.is_none() {
            *slot = Some(value);
        }
    };
    fill(&mut patch.rate_limit_rpm, doc.rpm);
    fill(&mut patch.rate_limit_tpm, doc.tpm);
    fill(&mut patch.rate_limit_rph, doc.rph);
    fill(&mut patch.rate_limit_rpd, doc.rpd);
    fill(&mut patch.rate_limit_concurrency, doc.concurrency);
    fill(&mut patch.token_quota, doc.token_quota);
    fill(&mut patch.queue_timeout_ms, doc.queue_timeout_ms);
    fill(&mut patch.context_limit, doc.context_limit);
    fill(&mut patch.limit_micros, doc.limit_micros);
    fill(&mut patch.limit_tokens, doc.limit_tokens);
    fill(&mut patch.alert_pct, doc.alert_pct);
    if patch.budget_period.is_none() && !doc.period.is_empty() {
        patch.budget_period = Some(doc.period.clone());
    }
    if patch.hard_cutoff.is_none() {
        patch.hard_cutoff = Some(doc.hard_cutoff);
    }
    if patch.allowed_models.is_none() {
        patch.allowed_models = Some(doc.allowed_models.clone());
    }
    if patch.plan_id.is_none() && !doc.plan_id.is_empty() {
        // Unknown/corrupt plan is refused by name, never
        // silently dropped to an unplanned key.
        match store.plan(&doc.plan_id) {
            Ok(Some(_)) => patch.plan_id = Some(doc.plan_id.clone()),
            Ok(None) => {
                return Err(super::error(
                    400,
                    &format!("template references unknown plan: {}", doc.plan_id),
                ));
            }
            Err(e) => return Err(super::error(500, &e)),
        }
    }
    if patch.expires_at.is_none() && doc.expiry_mode == "relative" && doc.ttl_seconds > 0 {
        patch.expires_at = Some(rfc3339_utc(
            now_ms.saturating_add(doc.ttl_seconds.saturating_mul(1000)),
        ));
    }
    Ok(())
}
