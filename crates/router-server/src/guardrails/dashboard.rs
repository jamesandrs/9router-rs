//! Dashboard guardrails CRUD/logs/stats operation.
//! Split from `guardrails.rs` (slice C); moves only.

use serde::Deserialize;
use serde_json::{Value, json};

use super::policy::{Policy, valid_scope, validate_config};
use super::store::Store;
use super::types::{MAX_LOG_LIMIT, TENANT};

/// Go `WriteJSONError` envelope for the statuses these
/// handlers emit (409 is unmapped in Go: code is `"409"`).
fn error_body(status: u16, message: &str) -> Value {
    let (typ, code) = match status {
        400 => ("invalid_request_error", "bad_request"),
        404 => ("invalid_request_error", "model_not_found"),
        409 => ("invalid_request_error", "409"),
        _ => ("server_error", "internal_server_error"),
    };
    json!({"error": {"message": message, "type": typ, "code": code}})
}

fn query_get(query: Option<&str>, key: &str) -> Option<String> {
    // Go `url.Values.Get` semantics via the dashboard helper;
    // absent and empty both read as empty, and every caller
    // here treats them alike (scope/limit/days).
    let value = crate::dashboard::query_get(query, key);
    (!value.is_empty()).then_some(value)
}

fn query_has(query: Option<&str>, key: &str) -> bool {
    query.is_some_and(|q| {
        q.split('&')
            .any(|pair| pair.split_once('=').unwrap_or((pair, "")).0 == key)
    })
}

/// Go `guardrailPolicyFromBody`: parse + validate; the
/// top-level `customPatterns` field is accepted and ignored
/// exactly as Go ignores it (patterns live in `config`).
/// Chain is dropped: creating a chain policy, or moving an
/// existing policy into chain (or renaming a stored chain
/// row's scope id), is a named 400; editing a stored chain
/// row in place (same scope + scope id: toggle/name/config)
/// stays tolerated so legacy rows remain manageable and
/// deletable, but they never resolve.
fn policy_from_body(
    body: &str,
    id: Option<&str>,
    existing: Option<&Policy>,
) -> Result<Policy, (u16, Value)> {
    #[derive(Deserialize, Default)]
    #[serde(rename_all = "camelCase", default)]
    struct Request {
        name: String,
        scope: String,
        scope_id: String,
        enabled: Option<bool>,
        config: String,
    }
    let mut req = Request::default();
    if !body.is_empty() {
        req = serde_json::from_str(body).map_err(|_| (400, error_body(400, "invalid JSON")))?;
    }
    req.name = req.name.trim().to_string();
    req.scope = req.scope.trim().to_string();
    req.scope_id = req.scope_id.trim().to_string();
    if req.name.is_empty() {
        return Err((400, error_body(400, "name is required")));
    }
    if req.scope == "chain"
        && !existing.is_some_and(|old| old.scope == "chain" && old.scope_id == req.scope_id)
    {
        return Err((
            400,
            error_body(
                400,
                "chain scope is dropped: stored chain policies are tolerated and deletable but never resolved; use global, provider, model, or apikey",
            ),
        ));
    }
    if !valid_scope(&req.scope) {
        return Err((
            400,
            error_body(400, "scope must be one of global, provider, model, apikey"),
        ));
    }
    validate_config(&req.config).map_err(|message| (400, error_body(400, &message)))?;
    Ok(Policy {
        id: id.unwrap_or_default().to_string(),
        tenant_id: TENANT.to_string(),
        scope: req.scope,
        scope_id: req.scope_id,
        name: req.name,
        enabled: req.enabled.unwrap_or(true),
        config: req.config,
        created_at: String::new(),
        updated_at: String::new(),
    })
}

/// Dashboard guardrails routes as one pure-ish core (the
/// `dashboard::writes` pattern): Go handler status/body
/// parity, `effectiveAction`/`scopeNote` on policy views.
/// `path` is the route path without query; `id` is the
/// `{id}` segment when present.
#[allow(clippy::too_many_lines)] // Go handler sequence
pub fn dashboard_op(
    store: &Store,
    method: &str,
    path: &str,
    id: Option<&str>,
    query: Option<&str>,
    body: &str,
    now_ms: i64,
) -> (u16, Value) {
    let path = path.trim_end_matches('/');
    match (method, path) {
        ("POST", "/api/guardrails/policies") => {
            let mut policy = match policy_from_body(body, None, None) {
                Ok(policy) => policy,
                Err(outcome) => return outcome,
            };
            policy.id = match crate::keys::mint() {
                Ok((id, _)) => id,
                Err(error) => return (500, error_body(500, &error.to_string())),
            };
            match store.create_policy(&mut policy, now_ms) {
                Ok(()) => (200, policy.view()),
                Err(error) if error.contains("UNIQUE constraint failed") => (
                    409,
                    error_body(
                        409,
                        "a policy already exists for this scope; edit or delete it first",
                    ),
                ),
                Err(error) => (500, error_body(500, &error)),
            }
        }
        ("PUT", "/api/guardrails/policies") => {
            let Some(id) = id.filter(|id| !id.is_empty()) else {
                return (400, error_body(400, "missing policy id"));
            };
            let existing = match store.get_policy(id) {
                Ok(Some(existing)) => existing,
                Ok(None) => return (404, error_body(404, "guardrail policy not found")),
                Err(error) => return (500, error_body(500, &error)),
            };
            let policy = match policy_from_body(body, Some(id), Some(&existing)) {
                Ok(policy) => policy,
                Err(outcome) => return outcome,
            };
            if let Err(error) = store.update_policy(&policy, now_ms) {
                return (500, error_body(500, &error));
            }
            match store.get_policy(id) {
                Ok(Some(updated)) => (200, updated.view()),
                _ => (
                    500,
                    error_body(500, "policy updated but could not be read back"),
                ),
            }
        }
        ("GET", "/api/guardrails/policies") => {
            let scope = query_get(query, "scope").unwrap_or_default();
            let scope = scope.trim().to_string();
            if scope.is_empty() {
                return (400, error_body(400, "scope is required"));
            }
            if !valid_scope(&scope) {
                return (400, error_body(400, &format!("unknown scope: {scope}")));
            }
            let result = if query_has(query, "scopeId") {
                let scope_id = query_get(query, "scopeId").unwrap_or_default();
                store.list_policies(&scope, scope_id.trim())
            } else {
                store.list_policies_for_scope(&scope)
            };
            match result {
                Ok(policies) => (
                    200,
                    Value::Array(policies.iter().map(Policy::view).collect()),
                ),
                Err(error) => (500, error_body(500, &error)),
            }
        }
        ("DELETE", "/api/guardrails/policies") => {
            let Some(id) = id.filter(|id| !id.is_empty()) else {
                return (400, error_body(400, "missing policy id"));
            };
            match store.delete_policy(id) {
                Ok(()) => (200, json!({"status": "ok", "id": id})),
                Err(error) => (500, error_body(500, &error)),
            }
        }
        ("GET", "/api/guardrails/logs") => {
            let mut limit = 100i64;
            if let Some(raw) = query_get(query, "limit").filter(|raw| !raw.is_empty()) {
                match raw.parse::<i64>() {
                    Ok(n) if n > 0 => limit = n.min(MAX_LOG_LIMIT),
                    _ => {
                        return (400, error_body(400, "limit must be a positive integer"));
                    }
                }
            }
            match store.list_logs(limit) {
                Ok(logs) => (
                    200,
                    serde_json::to_value(&logs).unwrap_or_else(|_| json!([])),
                ),
                Err(error) => (500, error_body(500, &error)),
            }
        }
        ("GET", "/api/guardrails/stats") => {
            let mut days = 14i64;
            if let Some(raw) = query_get(query, "days").filter(|raw| !raw.is_empty())
                && let Ok(n) = raw.parse::<i64>()
            {
                days = n;
            }
            match store.stats_at(days, now_ms) {
                Ok(stats) => (200, stats),
                Err(error) => (500, error_body(500, &error)),
            }
        }
        _ => (404, error_body(404, "guardrail policy not found")),
    }
}
