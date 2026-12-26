//! Stored policy rows, policy config parsing/validation.
//! Split from `guardrails.rs` (slice C); moves only.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::types::{CustomPattern, SCOPE_NOTE, effective_action};

/// One stored policy row (Go `db.GuardrailPolicy`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Policy {
    pub id: String,
    pub tenant_id: String,
    pub scope: String,
    pub scope_id: String,
    pub name: String,
    pub enabled: bool,
    pub config: String,
    pub created_at: String,
    pub updated_at: String,
}

impl Policy {
    /// Wire view: Go shape plus the honest effective-action
    /// report — configured action for global/apikey (both
    /// directions) and model (outbound, scopeNote states
    /// it), `outbound:<action>` for provider (resolves
    /// outbound by actual final provider, never inbound),
    /// `stored_not_resolved` for dropped chain rows.
    #[must_use]
    pub fn view(&self) -> Value {
        let configured = parse_policy_config(&self.config)
            .map_or_else(|_| "log_only".to_string(), |cfg| cfg.action);
        let effective = match self.scope.as_str() {
            "global" | "apikey" | "model" => effective_action(&configured).to_string(),
            "provider" => format!("outbound:{}", effective_action(&configured)),
            _ => "stored_not_resolved".to_string(),
        };
        json!({
            "id": self.id,
            "tenantId": self.tenant_id,
            "scope": self.scope,
            "scopeId": self.scope_id,
            "name": self.name,
            "enabled": self.enabled,
            "config": self.config,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
            "effectiveAction": effective,
            "scopeNote": SCOPE_NOTE,
        })
    }
}

/// One audit row (Go `db.GuardrailLog`). Findings JSON never
/// contains matched text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogRow {
    pub id: String,
    pub tenant_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub request_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api_key_id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub chain_id: String,
    pub detector: String,
    pub direction: String,
    pub action: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub severity: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub findings: String,
    pub created_at: String,
}

/// Parsed `guardrail_policies.config` JSON (Go `policyConfig`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PolicyConfig {
    pub detectors: Vec<String>,
    pub action: String,
    pub custom_patterns: Vec<CustomPattern>,
}

/// Parse a stored guardrail policy config JSON document.
///
/// # Errors
/// When `raw` is blank, or is not JSON matching the `PolicyConfig`
/// shape (wrong field types or unknown structure serde rejects).
pub fn parse_policy_config(raw: &str) -> Result<PolicyConfig, String> {
    if raw.trim().is_empty() {
        return Err("guardrails: empty policy config".to_string());
    }
    serde_json::from_str(raw).map_err(|e| format!("guardrails: parse policy config: {e}"))
}

/// Scopes a stored row may carry / a list query may name.
/// `chain` stays listable so stored dropped rows remain
/// visible and deletable; writes into chain are refused
/// in `policy_from_body`.
#[must_use]
pub fn valid_scope(scope: &str) -> bool {
    matches!(scope, "global" | "provider" | "model" | "chain" | "apikey")
}

/// Go `validateGuardrailConfig` error strings, exact.
///
/// # Errors
/// With Go's exact message when the config is blank, not a JSON
/// object, or does not decode into the policy shape; when neither
/// detectors nor custom patterns are listed; when a detector name is
/// outside `pii`/`injection`/`secrets`/`custom`/`json_schema`; when `action` is outside
/// allow/`log_only`/`warn`/`mask`/block; or when a custom pattern regex is
/// blank or does not compile.
pub fn validate_config(raw: &str) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err("config is required".to_string());
    }
    // Go unmarshals into a struct: a non-object top level
    // (array/string/number) is a JSON error there.
    if !matches!(serde_json::from_str::<Value>(raw), Ok(Value::Object(_))) {
        return Err("config must be a JSON object".to_string());
    }
    let probe: PolicyConfig =
        serde_json::from_str(raw).map_err(|_| "config must be a JSON object".to_string())?;
    if probe.detectors.is_empty() && probe.custom_patterns.is_empty() {
        return Err(
            "config.detectors must list at least one detector or customPatterns must be provided"
                .to_string(),
        );
    }
    for detector in &probe.detectors {
        if !matches!(
            detector.as_str(),
            "pii" | "injection" | "secrets" | "custom" | "json_schema"
        ) {
            return Err(
                "config.detectors may only contain pii, injection, secrets, custom, and json_schema".to_string(),
            );
        }
    }
    if !matches!(
        probe.action.as_str(),
        "allow" | "log_only" | "warn" | "mask" | "block"
    ) {
        return Err("config.action must be one of allow, log_only, warn, mask, block".to_string());
    }
    for pattern in &probe.custom_patterns {
        if pattern.regex.trim().is_empty() {
            return Err("custom pattern regex cannot be empty".to_string());
        }
        if regex::Regex::new(&pattern.regex).is_err() {
            return Err("custom pattern regex is invalid".to_string());
        }
    }
    Ok(())
}

/// Typed `guardrailsEnabled` settings read: default `false`
/// (opt-in divergence from Go's default-on); only an explicit
/// boolean true or `"true"`/`"1"` enables the tap.
#[must_use]
pub fn guardrails_enabled(raw: &Map<String, Value>) -> bool {
    match raw.get("guardrailsEnabled") {
        Some(Value::Bool(value)) => *value,
        Some(Value::String(text)) => matches!(text.as_str(), "true" | "1"),
        _ => false,
    }
}

/// Typed `injectionGuardEnabled` settings read (tokensaver
/// S3): Go's injection guard defaults ON, flag-only. The
/// toggle maps onto this module's injection detector as a
/// synthetic warn-audit policy — no second detector set.
/// Only an explicit boolean false or `"false"`/`"0"` turns
/// it off; absent/garbage keeps the Go default.
#[must_use]
pub fn injection_guard_enabled(raw: &Map<String, Value>) -> bool {
    match raw.get("injectionGuardEnabled") {
        Some(Value::Bool(value)) => *value,
        Some(Value::String(text)) => !matches!(text.as_str(), "false" | "0"),
        _ => true,
    }
}
