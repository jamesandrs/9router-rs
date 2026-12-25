//! Inbound enforcement tap.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::{Map, Value};

use super::audit::{audit_fail_open, audit_row};
use super::policy::guardrails_enabled;
use super::resolver::{ResolvedEngine, Target, resolve_engine};
use super::store::Store;
use super::types::{MAX_SCAN_BODY, Verdict};

/// Inbound enforcement tap (Go `guardrails.Inbound`):
/// resolve global + apikey, scan the JSON-object body, audit
/// any firing with the real action, and return the lane
/// verdict — `Pass` (original bytes, incl. `warn`/`log_only`/
/// allow/no-policy/disabled), `Masked` (rewritten body,
/// only when a value changed), or `Block` (lane answers
/// the 400 envelope before parse/provider/activity, so a
/// blocked request writes no activity row, only this audit
/// row). Fail-open: oversize / non-JSON / non-object /
/// store error forward unscanned; where a policy resolved
/// and the store is writable that fail-open is itself
/// audited (`action: "fail_open"`, reason named, no matched
/// text). Playground chat shares this path with no apikey
/// identity, so global policies apply there too.
pub fn inbound_scan(
    store: &Store,
    raw_settings: &Map<String, Value>,
    api_key_id: &str,
    body: &str,
    now_ms: i64,
) -> Verdict {
    if !guardrails_enabled(raw_settings) || body.is_empty() {
        return Verdict::Pass;
    }
    let policies = match store.all_enabled_policies() {
        Ok(policies) => policies,
        Err(error) => {
            // Store unreadable: audit is best-effort into the
            // same store (usually fails too), server log is
            // the record; never matched text either way.
            tracing::warn!(
                target: "router_server::guardrails",
                %error,
                "guardrails policy load failed; forwarding unscanned (fail-open)"
            );
            audit_fail_open(store, api_key_id, "policy store error", now_ms);
            return Verdict::Pass;
        }
    };
    let target = Target {
        api_key_id: api_key_id.to_string(),
        ..Target::default()
    };
    let Some(ResolvedEngine { engine, .. }) = resolve_engine(&policies, &target) else {
        return Verdict::Pass;
    };
    if !engine.enabled() {
        return Verdict::Pass;
    }
    if body.len() > MAX_SCAN_BODY {
        audit_fail_open(store, api_key_id, "oversize body", now_ms);
        return Verdict::Pass;
    }
    let payload = match serde_json::from_str::<Value>(body) {
        Ok(payload) if payload.is_object() => payload,
        Ok(_) => {
            audit_fail_open(store, api_key_id, "non-object JSON body", now_ms);
            return Verdict::Pass;
        }
        Err(_) => {
            audit_fail_open(store, api_key_id, "non-JSON body", now_ms);
            return Verdict::Pass;
        }
    };
    let model = payload
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let (decision, masked) = if engine.configured_action() == "mask" {
        engine.scan_json_masked(&payload)
    } else {
        (engine.scan_json(&payload), None)
    };
    if decision.findings.is_empty() {
        return Verdict::Pass;
    }
    let mut row = audit_row(&decision, api_key_id, &model);
    if let Err(error) = store.insert_log(&mut row, now_ms) {
        // Best-effort audit (Go guardrailAudit): visible in
        // the error log, never fails the request, and the
        // error carries no matched text. Enforcement still
        // applies — a broken audit sink must not unblock or
        // unmask.
        tracing::warn!(
            target: "router_server::guardrails",
            %error,
            "guardrails audit write failed"
        );
    }
    match decision.action.as_str() {
        "block" => Verdict::Block,
        "mask" => masked.map_or(Verdict::Pass, |value| Verdict::Masked(value.to_string())),
        // warn is audit-only (Go parity, no client signal);
        // log_only/allow forward byte-identical.
        _ => Verdict::Pass,
    }
}
