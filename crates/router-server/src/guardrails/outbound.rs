//! Outbound (buffered response) enforcement tap.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::{Map, Value};

use super::audit::{audit_fail_open_dir, audit_row_dir};
use super::mask::mask_findings;
use super::policy::guardrails_enabled;
use super::resolver::{Target, resolve_engine};
use super::store::Store;
use super::types::{MAX_SCAN_BODY, Verdict};

/// Outbound enforcement tap (Go `ApplyBuffered` +
/// `ScanResponseBody`): resolve global -> provider ->
/// model -> apikey on the requested model identity and
/// the actual final provider (`provider`, activity
/// `upstream` naming), scan the buffered
/// non-streaming response body once, audit any firing with
/// direction `outbound`, and return the verdict — `Pass`
/// (original bytes, incl. warn/log_only/allow/no-policy/
/// disabled), `Masked` (rewritten body, only when a value
/// changed), or `Block` (lane answers the 451 envelope;
/// the caller records the activity error row retaining
/// provider usage/cost). Streaming responses go through
/// `outbound_stream_scan` instead (caller gates on the
/// request stream flag). JSON objects/arrays walk
/// string values with the response structural exclusion
/// set; plain-text bodies scan as text (Go parity).
/// Fail-open: oversize / store error forward unscanned,
/// audited where a policy resolved and the store is
/// writable. Matched text never enters the audit row.
pub fn outbound_scan(
    store: &Store,
    raw_settings: &Map<String, Value>,
    api_key_id: &str,
    provider: &str,
    requested_model: &str,
    body: &str,
    now_ms: i64,
) -> Verdict {
    if !guardrails_enabled(raw_settings) || body.is_empty() {
        return Verdict::Pass;
    }
    let policies = match store.all_enabled_policies() {
        Ok(policies) => policies,
        Err(error) => {
            tracing::warn!(
                target: "router_server::guardrails",
                %error,
                "guardrails policy load failed; forwarding response unscanned (fail-open)"
            );
            audit_fail_open_dir(
                store,
                api_key_id,
                requested_model,
                provider,
                "outbound",
                "policy store error",
                now_ms,
            );
            return Verdict::Pass;
        }
    };
    let target = Target {
        provider: provider.to_string(),
        model: requested_model.to_string(),
        api_key_id: api_key_id.to_string(),
    };
    let Some(resolved) = resolve_engine(&policies, &target) else {
        return Verdict::Pass;
    };
    let engine = &resolved.engine;
    if !engine.enabled() {
        return Verdict::Pass;
    }
    if body.len() > MAX_SCAN_BODY {
        audit_fail_open_dir(
            store,
            api_key_id,
            requested_model,
            provider,
            "outbound",
            "oversize body",
            now_ms,
        );
        return Verdict::Pass;
    }
    let mask = engine.configured_action() == "mask";
    let (decision, masked) = match serde_json::from_str::<Value>(body) {
        Ok(payload) if payload.is_object() || payload.is_array() => {
            if mask {
                let (decision, masked) = engine.scan_json_masked_outbound(&payload);
                (decision, masked.map(|value| value.to_string()))
            } else {
                (engine.scan_json_outbound(&payload), None)
            }
        }
        // Go ScanResponseBody plain-text fallback: a bare-text
        // (or JSON-string) body is scanned as text, masked in
        // place under a mask policy.
        _ => {
            let decision = engine.scan(body);
            let masked = if mask && !decision.findings.is_empty() {
                let text = mask_findings(body, &decision.findings);
                (text != body).then_some(text)
            } else {
                None
            };
            (decision, masked)
        }
    };
    if decision.findings.is_empty() {
        return Verdict::Pass;
    }
    let mut row = audit_row_dir(
        &decision,
        api_key_id,
        requested_model,
        provider,
        "outbound",
        Some((resolved.scope, &resolved.scope_id)),
    );
    if let Err(error) = store.insert_log(&mut row, now_ms) {
        tracing::warn!(
            target: "router_server::guardrails",
            %error,
            "guardrails outbound audit write failed"
        );
    }
    match decision.action.as_str() {
        "block" => Verdict::Block,
        "mask" => masked.map_or(Verdict::Pass, Verdict::Masked),
        _ => Verdict::Pass,
    }
}
