//! Outbound (buffered response) enforcement tap.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::{Map, Value};

use super::audit::{audit_fail_open_dir, audit_row_dir};
use super::mask::mask_findings;
use super::policy::guardrails_enabled;
use super::resolver::{Target, resolve_engine};
use super::schema::ResponseSchema;
use super::store::Store;
use super::types::{MAX_SCAN_BODY, MaskAllow, Verdict};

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
///
/// G1 response-schema: when the request armed a compiled
/// `response_format.json_schema` (`schema`), the final
/// (post-mask) body is judged after the detector scan —
/// even when no policy resolves (audit-only flag, Go
/// parity); only a `json_schema`+`block` policy refuses
/// (451). A detector block returns before the schema
/// check, exactly as Go `ApplyBuffered`.
pub fn outbound_scan(
    store: &Store,
    raw_settings: &Map<String, Value>,
    target: &Target,
    body: &str,
    schema: Option<&ResponseSchema>,
    now_ms: i64,
) -> Verdict {
    outbound_scan_allow(
        store,
        raw_settings,
        target,
        body,
        schema,
        &MaskAllow::default(),
        now_ms,
    )
}

/// G3: buffered outbound with the inbound restore set —
/// echoes of inbound-masked values pass under a mask
/// policy; block never restores.
pub fn outbound_scan_allow(
    store: &Store,
    raw_settings: &Map<String, Value>,
    target: &Target,
    body: &str,
    schema: Option<&ResponseSchema>,
    allow: &MaskAllow,
    now_ms: i64,
) -> Verdict {
    let (api_key_id, provider, requested_model) = (
        target.api_key_id.as_str(),
        target.provider.as_str(),
        target.model.as_str(),
    );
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
    let resolved = resolve_engine(&policies, target);
    let engine = resolved.as_ref().map(|resolved| &resolved.engine);
    let scan_live = engine.is_some_and(super::engine::Engine::enabled);
    if !scan_live && schema.is_none() {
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
    // Detector scan first (Go order); a block returns
    // before the schema check, a mask hands the schema
    // the masked body the caller will actually parse.
    let mut masked_body: Option<String> = None;
    if scan_live && let (Some(engine), Some(resolved)) = (engine, resolved.as_ref()) {
        let verdict = scan_body(store, engine, resolved, target, body, allow, now_ms);
        match verdict {
            Verdict::Block => return Verdict::Block,
            Verdict::Masked(masked) => masked_body = Some(masked),
            Verdict::Pass => {}
        }
    }
    if let Some(schema) = schema {
        let judged = masked_body.as_deref().unwrap_or(body);
        if let Some((decision, reason)) = schema.check_body(engine, judged) {
            let scope = resolved
                .as_ref()
                .map(|resolved| (resolved.scope, resolved.scope_id.as_str()));
            let mut row = audit_row_dir(
                &decision,
                api_key_id,
                requested_model,
                provider,
                "outbound",
                scope,
            );
            row.reason = if row.reason.is_empty() {
                reason
            } else {
                format!("{reason}; {}", row.reason)
            };
            if let Err(error) = store.insert_log(&mut row, now_ms) {
                tracing::warn!(
                    target: "router_server::guardrails",
                    %error,
                    "guardrails schema audit write failed"
                );
            }
            if decision.action == "block" {
                return Verdict::Block;
            }
        }
    }
    masked_body.map_or(Verdict::Pass, Verdict::Masked)
}

/// Detector-scan half of the outbound tap: scan, audit a
/// firing, map to the verdict. Split out so the schema
/// check composes after it without duplicating the walk.
fn scan_body(
    store: &Store,
    engine: &super::engine::Engine,
    resolved: &super::resolver::ResolvedEngine,
    target: &Target,
    body: &str,
    allow: &MaskAllow,
    now_ms: i64,
) -> Verdict {
    let (api_key_id, provider, requested_model) = (
        target.api_key_id.as_str(),
        target.provider.as_str(),
        target.model.as_str(),
    );
    let mask = engine.configured_action() == "mask";
    let (decision, masked) = match serde_json::from_str::<Value>(body) {
        Ok(payload) if payload.is_object() || payload.is_array() => {
            if mask {
                let (decision, masked) = engine.scan_json_masked_outbound_allow(&payload, allow);
                (decision, masked.map(|value| value.to_string()))
            } else {
                (engine.scan_json_outbound_allow(&payload, allow), None)
            }
        }
        // Go ScanResponseBody plain-text fallback: a bare-text
        // (or JSON-string) body is scanned as text, masked in
        // place under a mask policy.
        _ => {
            let decision = engine.scan_allow(body, Some(allow));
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
