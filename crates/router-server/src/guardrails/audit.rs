//! Audit rows and fail-open audit writes (never matched text).
//! Split from `guardrails.rs` (slice C); moves only.

use super::policy::LogRow;
use super::store::Store;
use super::types::{Decision, Finding, TENANT};

/// Comma-joined deduped detector names (Go `firstDetector`).
#[must_use]
pub fn detector_names(findings: &[Finding]) -> String {
    if findings.is_empty() {
        return "unknown".to_string();
    }
    let mut names: Vec<&str> = Vec::new();
    for finding in findings {
        if !names.contains(&finding.detector.as_str()) {
            names.push(&finding.detector);
        }
    }
    names.join(",")
}

/// Most severe finding (Go `highestSeverity`).
#[must_use]
pub fn highest_severity(findings: &[Finding]) -> &'static str {
    let rank = |severity: &str| match severity {
        "high" => 3,
        "medium" => 2,
        "low" => 1,
        _ => 0,
    };
    let mut best = "low";
    let mut best_rank = 0;
    for finding in findings {
        let r = rank(&finding.severity);
        if r > best_rank {
            best_rank = r;
            best = match finding.severity.as_str() {
                "high" => "high",
                "medium" => "medium",
                _ => "low",
            };
        }
    }
    best
}

/// Audit row for one firing decision: the real enforced
/// action, findings spans/labels only, never matched text.
/// Inbound rows carry no provider/resolved-scope (unchanged
/// shape; provider unknown pre-routing).
#[must_use]
pub fn audit_row(decision: &Decision, api_key_id: &str, model: &str) -> LogRow {
    audit_row_dir(decision, api_key_id, model, "", "inbound", None)
}

/// Audit row with explicit direction (`inbound`/`outbound`,
/// Go `Direction` parity). Outbound rows record the actual
/// final provider (Go `provider` column) and the resolved
/// scope in `reason` (`resolved scope provider (zen)`).
pub fn audit_row_dir(
    decision: &Decision,
    api_key_id: &str,
    model: &str,
    provider: &str,
    direction: &str,
    resolved: Option<(&str, &str)>,
) -> LogRow {
    let reason = resolved.map_or_else(String::new, |(scope, scope_id)| {
        if scope_id.is_empty() {
            format!("resolved scope {scope}")
        } else {
            format!("resolved scope {scope} ({scope_id})")
        }
    });
    LogRow {
        tenant_id: TENANT.to_string(),
        api_key_id: api_key_id.to_string(),
        provider: provider.to_string(),
        model: model.to_string(),
        detector: detector_names(&decision.findings),
        direction: direction.to_string(),
        action: decision.action.clone(),
        severity: highest_severity(&decision.findings).to_string(),
        reason,
        findings: serde_json::to_string(&decision.findings).unwrap_or_else(|_| "[]".to_string()),
        ..LogRow::default()
    }
}

/// Fail-open audit row: named reason, no detector, no
/// matched text. Best-effort like every audit write.
pub(super) fn audit_fail_open(store: &Store, api_key_id: &str, reason: &str, now_ms: i64) {
    audit_fail_open_dir(store, api_key_id, "", "", "inbound", reason, now_ms);
}

pub(super) fn audit_fail_open_dir(
    store: &Store,
    api_key_id: &str,
    model: &str,
    provider: &str,
    direction: &str,
    reason: &str,
    now_ms: i64,
) {
    let mut row = LogRow {
        tenant_id: TENANT.to_string(),
        api_key_id: api_key_id.to_string(),
        provider: provider.to_string(),
        model: model.to_string(),
        detector: "none".to_string(),
        direction: direction.to_string(),
        action: "fail_open".to_string(),
        severity: "low".to_string(),
        reason: format!("{reason} forwarded unscanned (fail-open)"),
        findings: "[]".to_string(),
        ..LogRow::default()
    };
    if let Err(error) = store.insert_log(&mut row, now_ms) {
        tracing::warn!(
            target: "router_server::guardrails",
            %error,
            "guardrails fail-open audit write failed"
        );
    }
}
