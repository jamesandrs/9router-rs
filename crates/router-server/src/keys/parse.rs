use serde_json::Value;

use super::auth::rfc3339_ms;
use super::store::{KeyRow, KeyStore};
use super::{GOVERNANCE_GAP, Outcome, error, gap};

pub(super) fn parse_object(body: &str) -> Option<serde_json::Map<String, Value>> {
    if body.trim().is_empty() {
        return Some(serde_json::Map::new());
    }
    match serde_json::from_str::<Value>(body) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// Governance fields that stay a named 501 when nonzero
/// (templates, V7). Explicit zeros pass.
const UNSUPPORTED_FIELDS: &[&str] = &[];

pub(super) fn unsupported_present(map: &serde_json::Map<String, Value>) -> Option<&'static str> {
    UNSUPPORTED_FIELDS
        .iter()
        .copied()
        .find(|field| match map.get(*field) {
            None | Some(Value::Null) => false,
            Some(Value::Number(n)) => n.as_f64().is_some_and(|v| v != 0.0),
            Some(Value::String(s)) => !s.trim().is_empty(),
            Some(Value::Bool(b)) => *b,
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::Object(o)) => !o.is_empty(),
        })
}

/// One governance write as a patch: `None` = omitted =
/// keep stored (update) / default (create).
#[derive(Debug, Default)]
pub(super) struct GovernancePatch {
    pub(super) expires_at: Option<String>,
    pub(super) allowed_models: Option<Vec<String>>,
    pub(super) rate_limit_rpm: Option<i64>,
    pub(super) rate_limit_tpm: Option<i64>,
    pub(super) rate_limit_rph: Option<i64>,
    pub(super) rate_limit_rpd: Option<i64>,
    pub(super) rate_limit_concurrency: Option<i64>,
    pub(super) context_limit: Option<i64>,
    pub(super) queue_timeout_ms: Option<i64>,
    pub(super) token_quota: Option<i64>,
    pub(super) limit_micros: Option<i64>,
    pub(super) temp_budget_increase_micros: Option<i64>,
    pub(super) temp_budget_expiry: Option<String>,
    pub(super) max_budget_per_session: Option<i64>,
    pub(super) max_iterations: Option<i64>,
    pub(super) require_session_id: Option<bool>,
    pub(super) limit_tokens: Option<i64>,
    pub(super) budget_period: Option<String>,
    pub(super) alert_pct: Option<i64>,
    pub(super) hard_cutoff: Option<bool>,
    pub(super) metadata: Option<String>,
    pub(super) plan_id: Option<String>,
}

fn non_negative_i64(
    map: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<i64>, Outcome> {
    match map.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_i64() {
            Some(n) if n >= 0 => Ok(Some(n)),
            Some(_) => Err(error(
                400,
                &format!("{field}: must be zero (unlimited) or a positive count"),
            )),
            None => Err(error(400, "invalid JSON")),
        },
    }
}

pub(super) fn parse_model_list(value: &Value) -> Result<Vec<String>, Outcome> {
    let Some(items) = value.as_array() else {
        return Err(error(400, "allowedModels: must be an array of model ids"));
    };
    if items.len() > 200 {
        return Err(error(400, "allowedModels: at most 200 entries"));
    }
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let Some(entry) = item.as_str().map(str::trim).filter(|e| !e.is_empty()) else {
            return Err(error(
                400,
                "allowedModels: entries must be non-empty strings",
            ));
        };
        if !out.iter().any(|e| e == entry) {
            out.push(entry.to_string());
        }
    }
    Ok(out)
}

/// Parse + validate the governance fields of a create/update
/// body. Unsupported nonzero fields are the named 501 gap;
/// supported fields validate strictly (a typo must never
/// silently store 0 = unlimited).
/// V4 temp raise fields (Go policy handler): omitted
/// keeps stored, explicit replaces wholesale (never
/// stacks); negative is Go's 400, a non-RFC3339 expiry
/// Go's 422 (a bare duration would store unparseable
/// and silently raise nothing). Empty expiry clears.
fn parse_temp_raise(
    map: &serde_json::Map<String, Value>,
) -> Result<(Option<i64>, Option<String>), Outcome> {
    let increase = match map.get("tempBudgetIncreaseMicros") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_i64() {
            Some(n) if n >= 0 => Some(n),
            Some(_) => {
                return Err(error(
                    400,
                    "tempBudgetIncreaseMicros: must be zero or a positive amount",
                ));
            }
            None => return Err(error(400, "invalid JSON")),
        },
    };
    let mut expiry = None;
    if let Some(raw) = string_field(map, "tempBudgetExpiry")? {
        let raw = raw.trim().to_string();
        if !raw.is_empty() && rfc3339_ms(&raw).is_none() {
            return Err(error(
                422,
                "tempBudgetExpiry: must be an RFC3339 timestamp \
                 (e.g. 2026-12-31T23:59:59Z), not a duration like 30d",
            ));
        }
        expiry = Some(raw);
    }
    Ok((increase, expiry))
}

/// V5 session caps (Go policy handler): omitted keeps
/// stored, explicit zero/false clears; negatives are
/// Go's 400 messages verbatim.
type SessionCapsPatch = (Option<i64>, Option<i64>, Option<bool>);

fn parse_session_caps(map: &serde_json::Map<String, Value>) -> Result<SessionCapsPatch, Outcome> {
    let mut require = None;
    let budget = match map.get("maxBudgetPerSession") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_i64() {
            Some(n) if n >= 0 => Some(n),
            Some(_) => {
                return Err(error(
                    400,
                    "maxBudgetPerSession: must be zero or a positive amount",
                ));
            }
            None => return Err(error(400, "invalid JSON")),
        },
    };
    let iterations = match map.get("maxIterations") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_i64() {
            Some(n) if n >= 0 => Some(n),
            Some(_) => {
                return Err(error(
                    400,
                    "maxIterations: must be zero or a positive count",
                ));
            }
            None => return Err(error(400, "invalid JSON")),
        },
    };
    match map.get("requireSessionID") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(b)) => require = Some(*b),
        Some(_) => return Err(error(400, "invalid JSON")),
    }
    Ok((budget, iterations, require))
}

pub(super) fn parse_governance(
    map: &serde_json::Map<String, Value>,
) -> Result<GovernancePatch, Outcome> {
    if let Some(field) = unsupported_present(map) {
        return Err(gap(&format!("{field}: {GOVERNANCE_GAP}")));
    }
    let mut patch = GovernancePatch {
        rate_limit_rpm: non_negative_i64(map, "rateLimitRpm")?,
        rate_limit_tpm: non_negative_i64(map, "rateLimitTpm")?,
        rate_limit_rph: non_negative_i64(map, "rateLimitRph")?,
        rate_limit_rpd: non_negative_i64(map, "rateLimitRpd")?,
        rate_limit_concurrency: non_negative_i64(map, "rateLimitConcurrency")?,
        context_limit: non_negative_i64(map, "contextLimit")?,
        queue_timeout_ms: non_negative_i64(map, "queueTimeoutMs")?,
        token_quota: non_negative_i64(map, "tokenQuota")?,
        limit_tokens: non_negative_i64(map, "limitTokens")?,
        ..GovernancePatch::default()
    };
    // Cost ceiling: limitMicros (Go/UI) or budgetUsd alias;
    // both at once is ambiguous, refuse rather than guess.
    let micros = non_negative_i64(map, "limitMicros")?;
    let usd = match map.get("budgetUsd") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64() {
            Some(n) if n.is_finite() && n >= 0.0 => Some(crate::governance::usd_to_micros(n)),
            _ => {
                return Err(error(
                    400,
                    "budgetUsd: must be zero (unlimited) or a positive dollar amount",
                ));
            }
        },
    };
    patch.limit_micros = match (micros, usd) {
        (Some(_), Some(_)) => {
            return Err(error(400, "limitMicros and budgetUsd: send only one"));
        }
        (m, u) => m.or(u),
    };
    (patch.temp_budget_increase_micros, patch.temp_budget_expiry) = parse_temp_raise(map)?;
    if let Some(period) = string_field(map, "budgetPeriod")? {
        let period = period.trim().to_ascii_lowercase();
        if !period.is_empty()
            && !matches!(period.as_str(), "daily" | "weekly" | "monthly" | "total")
        {
            return Err(error(
                400,
                "budgetPeriod: must be daily, weekly, monthly or total",
            ));
        }
        patch.budget_period = Some(period);
    }
    if let Some(alert) = non_negative_i64(map, "alertPct")? {
        if alert > 100 {
            return Err(error(400, "alertPct: must be between 0 and 100"));
        }
        patch.alert_pct = Some(alert);
    }
    (
        patch.max_budget_per_session,
        patch.max_iterations,
        patch.require_session_id,
    ) = parse_session_caps(map)?;
    match map.get("hardCutoff") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(b)) => patch.hard_cutoff = Some(*b),
        Some(_) => return Err(error(400, "invalid JSON")),
    }
    if let Some(expires) = string_field(map, "expiresAt")? {
        let expires = expires.trim().to_string();
        if !expires.is_empty() && rfc3339_ms(&expires).is_none() {
            return Err(error(
                400,
                "expiresAt: must be an RFC3339 timestamp or empty",
            ));
        }
        patch.expires_at = Some(expires);
    }
    if let Some(metadata) = string_field(map, "metadata")? {
        let metadata = metadata.trim().to_string();
        if !metadata.is_empty()
            && !matches!(
                serde_json::from_str::<Value>(&metadata),
                Ok(Value::Object(_))
            )
        {
            return Err(error(
                400,
                "metadata: must be a JSON object string or empty",
            ));
        }
        patch.metadata = Some(metadata);
    }
    patch.allowed_models = parse_allowlist(map)?;
    if let Some(plan_id) = string_field(map, "planId")? {
        patch.plan_id = Some(plan_id.trim().to_string());
    }
    Ok(patch)
}
/// Allowlist spellings: `allowedModels`, `models`, or
/// `access{restricted,allow}`. One spelling per write;
/// `access.restricted: false` clears the list.
pub(super) fn parse_allowlist(
    map: &serde_json::Map<String, Value>,
) -> Result<Option<Vec<String>>, Outcome> {
    let mut lists: Vec<Vec<String>> = Vec::new();
    for field in ["allowedModels", "models"] {
        if let Some(value) = map.get(field).filter(|v| !v.is_null()) {
            lists.push(parse_model_list(value)?);
        }
    }
    if let Some(access) = map.get("access").filter(|v| !v.is_null()) {
        let Some(access) = access.as_object() else {
            return Err(error(400, "access: must be an object"));
        };
        let restricted = access
            .get("restricted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let allow = match access.get("allow") {
            Some(value) => parse_model_list(value)?,
            None => Vec::new(),
        };
        lists.push(if restricted { allow } else { Vec::new() });
    }
    if lists.len() > 1 {
        return Err(error(
            400,
            "allowedModels/models/access: send only one allowlist spelling",
        ));
    }
    Ok(lists.into_iter().next())
}

impl GovernancePatch {
    pub(super) fn apply(&self, row: &mut KeyRow) {
        let g = &mut row.governance;
        if let Some(v) = &self.allowed_models {
            g.allowed_models.clone_from(v);
        }
        if let Some(v) = self.rate_limit_rpm {
            g.rate_limit_rpm = v;
        }
        if let Some(v) = self.rate_limit_tpm {
            g.rate_limit_tpm = v;
        }
        if let Some(v) = self.rate_limit_rph {
            g.rate_limit_rph = v;
        }
        if let Some(v) = self.rate_limit_rpd {
            g.rate_limit_rpd = v;
        }
        if let Some(v) = self.rate_limit_concurrency {
            g.rate_limit_concurrency = v;
        }
        if let Some(v) = self.context_limit {
            g.context_limit = v;
        }
        if let Some(v) = self.queue_timeout_ms {
            g.queue_timeout_ms = v;
        }
        if let Some(v) = self.token_quota {
            g.token_quota = v;
        }
        if let Some(v) = self.limit_micros {
            g.limit_micros = v;
        }
        if let Some(v) = self.temp_budget_increase_micros {
            g.temp_budget_increase_micros = v;
        }
        if let Some(v) = &self.temp_budget_expiry {
            g.temp_budget_expiry.clone_from(v);
        }
        if let Some(v) = self.max_budget_per_session {
            g.max_budget_per_session = v;
        }
        if let Some(v) = self.max_iterations {
            g.max_iterations = v;
        }
        if let Some(v) = self.require_session_id {
            g.require_session_id = v;
        }
        if let Some(v) = self.limit_tokens {
            g.limit_tokens = v;
        }
        if let Some(v) = &self.budget_period {
            g.budget_period.clone_from(v);
        }
        if let Some(v) = self.alert_pct {
            g.alert_pct = v;
        }
        if let Some(v) = self.hard_cutoff {
            g.hard_cutoff = v;
        }
        if let Some(v) = &self.expires_at {
            row.expires_at.clone_from(v);
        }
        if let Some(v) = &self.metadata {
            row.metadata.clone_from(v);
        }
        if let Some(v) = &self.plan_id {
            g.plan_id.clone_from(v);
        }
    }
}

/// Persist one row's governance columns (inside `mutate`).
pub(super) fn write_governance(store: &KeyStore, row: &KeyRow, now: &str) -> Result<(), String> {
    let g = &row.governance;
    store
        .conn
        .execute(
            "UPDATE apiKeys SET expiresAt = ?1, allowedModels = ?2, \
             rateLimitRpm = ?3, rateLimitConcurrency = ?4, tokenQuota = ?5, \
             limitMicros = ?6, limitTokens = ?7, budgetPeriod = ?8, \
             alertPct = ?9, hardCutoff = ?10, metadata = ?11, \
             rateLimitTpm = ?12, rateLimitRph = ?13, rateLimitRpd = ?14, \
             contextLimit = ?15, queueTimeoutMs = ?16, \
             tempBudgetIncreaseMicros = ?17, tempBudgetExpiry = ?18, \
             maxBudgetPerSession = ?19, maxIterations = ?20, \
             requireSessionID = ?21, planId = ?22, \
             updatedAt = ?23 WHERE id = ?24",
            rusqlite::params![
                row.expires_at,
                serde_json::to_string(&g.allowed_models).unwrap_or_else(|_| "[]".to_string()),
                g.rate_limit_rpm,
                g.rate_limit_concurrency,
                g.token_quota,
                g.limit_micros,
                g.limit_tokens,
                g.budget_period,
                g.alert_pct,
                i64::from(g.hard_cutoff),
                row.metadata,
                g.rate_limit_tpm,
                g.rate_limit_rph,
                g.rate_limit_rpd,
                g.context_limit,
                g.queue_timeout_ms,
                g.temp_budget_increase_micros,
                g.temp_budget_expiry,
                g.max_budget_per_session,
                g.max_iterations,
                i64::from(g.require_session_id),
                g.plan_id,
                now,
                row.id,
            ],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub(super) fn string_field(
    map: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<String>, Outcome> {
    match map.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(error(400, "invalid JSON")),
    }
}
