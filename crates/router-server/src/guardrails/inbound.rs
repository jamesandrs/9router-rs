//! Inbound enforcement tap.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::{Map, Value};

use super::audit::{audit_fail_open, audit_row};
use super::engine::Engine;
use super::policy::{guardrails_enabled, injection_guard_enabled};
use super::resolver::{ResolvedEngine, Target, resolve_engine};
use super::store::Store;
use super::types::{MAX_SCAN_BODY, MaskAllow, Verdict};

/// Audit one firing decision (best-effort; never fails the
/// request, error carries no matched text).
fn audit_decision(
    store: &Store,
    decision: &super::types::Decision,
    api_key_id: &str,
    model: &str,
    now_ms: i64,
) {
    let mut row = audit_row(decision, api_key_id, model);
    if let Err(error) = store.insert_log(&mut row, now_ms) {
        tracing::warn!(
            target: "router_server::guardrails",
            %error,
            "guardrails audit write failed"
        );
    }
}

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
///
/// Tokensaver S3: `injectionGuardEnabled` (Go default on,
/// flag-only) maps onto the guardrails injection detector
/// as a synthetic warn-audit scan — no duplicate detector
/// set. It runs even when `guardrailsEnabled` is off or no
/// policy resolves, and is skipped when the resolved
/// policy already runs the injection detector (its
/// warn/mask/block action supersedes; one audit row, never
/// two for the same finding). It never blocks or masks.
pub fn inbound_scan(
    store: &Store,
    raw_settings: &Map<String, Value>,
    api_key_id: &str,
    body: &str,
    now_ms: i64,
) -> (Verdict, MaskAllow) {
    if body.is_empty() {
        return (Verdict::Pass, MaskAllow::default());
    }
    let guard = injection_guard_enabled(raw_settings);
    let mut engine: Option<Engine> = None;
    if guardrails_enabled(raw_settings) {
        match store.all_enabled_policies() {
            Ok(policies) => {
                let target = Target {
                    api_key_id: api_key_id.to_string(),
                    ..Target::default()
                };
                if let Some(ResolvedEngine {
                    engine: resolved, ..
                }) = resolve_engine(&policies, &target)
                    && resolved.enabled()
                {
                    engine = Some(resolved);
                }
            }
            Err(error) => {
                // Store unreadable: audit is best-effort into
                // the same store (usually fails too), server
                // log is the record; never matched text.
                tracing::warn!(
                    target: "router_server::guardrails",
                    %error,
                    "guardrails policy load failed; forwarding unscanned (fail-open)"
                );
                audit_fail_open(store, api_key_id, "policy store error", now_ms);
                if !guard {
                    return (Verdict::Pass, MaskAllow::default());
                }
            }
        }
    }
    let covered = engine
        .as_ref()
        .is_some_and(|e| e.detector_names().iter().any(|d| d == "injection"));
    if engine.is_none() && !guard {
        return (Verdict::Pass, MaskAllow::default());
    }
    if body.len() > MAX_SCAN_BODY {
        audit_fail_open(store, api_key_id, "oversize body", now_ms);
        return (Verdict::Pass, MaskAllow::default());
    }
    let payload = match serde_json::from_str::<Value>(body) {
        Ok(payload) if payload.is_object() => payload,
        Ok(_) => {
            audit_fail_open(store, api_key_id, "non-object JSON body", now_ms);
            return (Verdict::Pass, MaskAllow::default());
        }
        Err(_) => {
            audit_fail_open(store, api_key_id, "non-JSON body", now_ms);
            return (Verdict::Pass, MaskAllow::default());
        }
    };
    let model = payload
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    // S3 synthetic warn scan first (Go pipeline order:
    // injection flag before enforcement), unless covered.
    if guard && !covered {
        let synthetic = Engine::new(&["injection".to_string()], "warn", &[]);
        let decision = synthetic.scan_json(&payload);
        if !decision.findings.is_empty() {
            audit_decision(store, &decision, api_key_id, &model, now_ms);
        }
    }
    let Some(engine) = engine else {
        return (Verdict::Pass, MaskAllow::default());
    };
    let (decision, masked, allow) = if engine.configured_action() == "mask" {
        engine.scan_json_masked(&payload)
    } else {
        (engine.scan_json(&payload), None, MaskAllow::default())
    };
    if decision.findings.is_empty() {
        return (Verdict::Pass, MaskAllow::default());
    }
    audit_decision(store, &decision, api_key_id, &model, now_ms);
    match decision.action.as_str() {
        "block" => (Verdict::Block, MaskAllow::default()),
        // G3: the restore set rides with a mask verdict
        // only; originals live in request memory and are
        // dropped with it.
        "mask" => masked.map_or((Verdict::Pass, MaskAllow::default()), |value| {
            (Verdict::Masked(value.to_string()), allow)
        }),
        // warn is audit-only (Go parity, no client signal);
        // log_only/allow forward byte-identical.
        _ => (Verdict::Pass, MaskAllow::default()),
    }
}
