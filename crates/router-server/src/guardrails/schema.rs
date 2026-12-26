//! Response-schema check (Guardrails G1): the request's
//! `response_format.json_schema` judged against the final
//! answer. Ported from Go `internal/guardrails/schema.go`
//! @ `82f140b` (#2719).
//!
//! The schema is a property of what the CALLER asked for,
//! so the check is armed by the request alone — buffered
//! it runs even when no policy resolves (audit-only), and
//! only a policy naming the `json_schema` detector with
//! action `block` can refuse a buffered reply (451 via
//! the outbound tap); a schema verdict has nothing to
//! mask. Streaming is judged at stream end, audit-only by
//! construction (bytes already on the wire), and — Go
//! parity — only when a policy engine resolved, because
//! Go's stream tap is never built without one. The whole
//! check rides the `guardrailsEnabled` switch like every
//! other tap (Rust default-off divergence stands).
//!
//! Compilation is offline (`jsonschema` default features
//! off + `offline()`): a remote `$ref` fails compile and
//! the check is a no-op, never a dial-out and never a
//! request error. Uncompilable/absent/oversize schema =
//! no check. Findings carry locators only
//! (`instanceLocation: keywordLocation`, cap 10) — error
//! messages are excluded because they may embed the
//! offending value, and the audit log must not hold the
//! answer it judged.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;

use super::engine::Engine;
use super::types::{Decision, Finding};

/// Violations one decision lists (Go `maxSchemaFindings`).
const MAX_SCHEMA_FINDINGS: usize = 10;
/// Serialized schema size cap: a pathological schema is a
/// no-op rather than a compile-cost attack (stated
/// divergence; Go has no cap, the HTTP body cap bounds it
/// there — ours bounds it tighter).
const MAX_SCHEMA_BYTES: usize = 256 << 10;
/// Compiled-schema cache bound; cleared wholesale when
/// full (schemas repeat per client app, so the hit rate
/// is what matters, not eviction order).
const MAX_CACHED_SCHEMAS: usize = 64;

/// The request's compiled response schema, ready to judge
/// answers against. Cheap to clone (shared validator).
#[derive(Clone)]
pub struct ResponseSchema {
    validator: Arc<jsonschema::Validator>,
}

fn cache() -> &'static Mutex<HashMap<String, Arc<jsonschema::Validator>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<jsonschema::Validator>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Compile `json_schema.schema` from the request's
/// `response_format` value at ingress (Go
/// `CompileResponseSchemaFromBody`): `None` when the
/// request carries no `json_schema` format, the schema is
/// absent/oversize, or it does not compile offline — a
/// schema the gateway cannot read must not break the
/// request. Compiled validators are cached by serialized
/// schema (safe improvement over Go's per-request
/// compile; identical verdicts).
#[must_use]
pub fn compile_response_schema(format: &Value) -> Option<ResponseSchema> {
    if format.get("type").and_then(Value::as_str) != Some("json_schema") {
        return None;
    }
    let schema = format.get("json_schema")?.get("schema")?;
    if schema.is_null() {
        return None;
    }
    let key = schema.to_string();
    if key.len() > MAX_SCHEMA_BYTES {
        return None;
    }
    if let Ok(guard) = cache().lock()
        && let Some(validator) = guard.get(&key)
    {
        return Some(ResponseSchema {
            validator: Arc::clone(validator),
        });
    }
    let validator = jsonschema::options().offline().build(schema).ok()?;
    let validator = Arc::new(validator);
    if let Ok(mut guard) = cache().lock() {
        if guard.len() >= MAX_CACHED_SCHEMAS {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&validator));
    }
    Some(ResponseSchema { validator })
}

/// Action a schema verdict takes (Go `schemaActionFor`):
/// only a policy naming `json_schema` with `block`
/// supplies block; everything else flags `log_only`, the
/// default that cannot break traffic.
fn schema_action(engine: Option<&Engine>) -> &'static str {
    match engine {
        Some(engine)
            if engine.detector_names().iter().any(|d| d == "json_schema")
                && engine.configured_action() == "block" =>
        {
            "block"
        }
        _ => "log_only",
    }
}

/// Decision for a set of violations (Go `schemaDecision`):
/// findings are locators, capped, with the unlisted count
/// folded into the summary the audit row carries as its
/// reason.
fn schema_decision(violations: &[String], action: &str, summary: &str) -> (Decision, String) {
    let shown = &violations[..violations.len().min(MAX_SCHEMA_FINDINGS)];
    let findings = shown
        .iter()
        .map(|locator| Finding {
            detector: "json_schema".to_string(),
            entity: locator.clone(),
            start: 0,
            end: 0,
            severity: "medium".to_string(),
            redacted: String::new(),
        })
        .collect();
    let mut reason = summary.to_string();
    if violations.len() > shown.len() {
        use std::fmt::Write as _;
        let _ = write!(
            reason,
            " ({} more not listed)",
            violations.len() - shown.len()
        );
    }
    (
        Decision {
            action: action.to_string(),
            configured_action: action.to_string(),
            findings,
        },
        reason,
    )
}

/// Unwrap a Markdown-fenced answer document before
/// judging (Go judges the jsonfence-unwrapped document
/// the caller will parse; the fence strip itself is not
/// ported, so the wire keeps the fence — stated
/// divergence — but the verdict matches Go's).
fn unfence(content: &str) -> &str {
    let trimmed = content.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return content;
    };
    let Some(body) = rest
        .split_once('\n')
        .map(|(_, body)| body)
        .and_then(|body| body.trim_end().strip_suffix("```"))
    else {
        return content;
    };
    body.trim()
}

impl ResponseSchema {
    /// Validate one answer document, returning locators
    /// of the form `instanceLocation: keywordLocation`
    /// (Go `contentViolations` + `leafLocators`; the
    /// validator's error tree differs from Go's
    /// santhosh-tekuri leaves, so locator sets can differ
    /// in shape — never in content, messages excluded).
    fn content_violations(&self, content: &str) -> Vec<String> {
        let Ok(doc) = serde_json::from_str::<Value>(unfence(content)) else {
            return vec!["(content): not valid JSON".to_string()];
        };
        self.validator
            .iter_errors(&doc)
            .map(|error| {
                let instance = error.instance_path().to_string();
                let instance = if instance.is_empty() {
                    "(root)".to_string()
                } else {
                    instance
                };
                format!("{instance}: {}", error.evaluation_path())
            })
            .collect()
    }

    /// Judge a whole buffered response (Go `checkBody`):
    /// every choice's message content validated, tool-call
    /// and empty choices skipped, a non-JSON body flagged
    /// log-only, never refused. `None` when the body
    /// conforms or carries no answer the schema applies
    /// to. Returns the decision plus the audit reason.
    #[must_use]
    pub fn check_body(&self, engine: Option<&Engine>, body: &str) -> Option<(Decision, String)> {
        let Ok(payload) = serde_json::from_str::<Value>(body) else {
            return Some(schema_decision(
                &["(response): not JSON-parseable".to_string()],
                "log_only",
                "response is not JSON-parseable; response_format json_schema not checked",
            ));
        };
        let choices = payload.get("choices").and_then(Value::as_array)?;
        let mut violations = Vec::new();
        for (index, choice) in choices.iter().enumerate() {
            let Some(message) = choice.get("message") else {
                continue;
            };
            if message
                .get("tool_calls")
                .and_then(Value::as_array)
                .is_some_and(|calls| !calls.is_empty())
            {
                continue;
            }
            let Some(content) = message.get("content").and_then(Value::as_str) else {
                continue;
            };
            if content.trim().is_empty() {
                continue;
            }
            for violation in self.content_violations(content) {
                violations.push(format!("(choices/{index}/content) {violation}"));
            }
        }
        if violations.is_empty() {
            return None;
        }
        Some(schema_decision(
            &violations,
            schema_action(engine),
            "response does not match response_format json_schema",
        ))
    }

    /// Judge a streamed answer at stream end (Go
    /// `checkStream`): the joined model text validated as
    /// one document, audit-only by construction — a
    /// block-action policy records that verdict honestly
    /// even though the wire could not be cut. Empty text
    /// (tool calls, keep-alive) carries nothing to judge.
    #[must_use]
    pub fn check_stream(
        &self,
        engine: Option<&Engine>,
        content: &str,
    ) -> Option<(Decision, String)> {
        if content.trim().is_empty() {
            return None;
        }
        let violations = self.content_violations(content);
        if violations.is_empty() {
            return None;
        }
        Some(schema_decision(
            &violations,
            schema_action(engine),
            "streamed content does not match response_format json_schema",
        ))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{compile_response_schema, unfence};
    use crate::guardrails::Engine;

    fn schema() -> super::ResponseSchema {
        compile_response_schema(&json!({
            "type": "json_schema",
            "json_schema": {
                "name": "answer",
                "schema": {
                    "type": "object",
                    "properties": {"name": {"type": "string"}},
                    "required": ["name"],
                    "additionalProperties": false
                }
            }
        }))
        .expect("schema compiles")
    }

    fn body(content: &str) -> String {
        json!({"choices": [{"message": {"role": "assistant", "content": content}}]}).to_string()
    }

    #[test]
    fn compile_gates() {
        assert!(compile_response_schema(&json!({})).is_none());
        assert!(compile_response_schema(&json!({"type": "json_object"})).is_none());
        // Remote $ref: offline compile fails, no-op (Go parity).
        assert!(
            compile_response_schema(&json!({
                "type": "json_schema", "json_schema": {
                    "schema": {"$ref": "https://example.com/schema.json"}}
            }))
            .is_none()
        );
        // Uncompilable schema: no-op, never an error.
        assert!(
            compile_response_schema(&json!({
                "type": "json_schema", "json_schema": {
                    "schema": {"type": "nope"}}
            }))
            .is_none()
        );
    }

    #[test]
    fn buffered_verdicts() {
        let schema = schema();
        assert!(schema.check_body(None, &body(r#"{"name":"x"}"#)).is_none());
        // Violating, no policy: log_only flag with locators,
        // no answer content in findings.
        let (decision, reason) = schema
            .check_body(None, &body(r#"{"name":7,"extra":"secret-value"}"#))
            .expect("violation");
        assert_eq!(decision.action, "log_only");
        assert!(reason.contains("does not match"));
        assert!(
            decision
                .findings
                .iter()
                .all(|f| f.detector == "json_schema" && !f.entity.contains("secret-value"))
        );
        // Fenced conforming answer passes (unwrapped judge).
        assert!(
            schema
                .check_body(None, &body("```json\n{\"name\":\"x\"}\n```"))
                .is_none()
        );
        // Non-JSON content is a violation locator; a
        // non-JSON body is log-only even under block.
        let block = Engine::new(&["json_schema".to_string()], "block", &[]);
        let (decision, _) = schema
            .check_body(Some(&block), &body("not json"))
            .expect("violation");
        assert_eq!(decision.action, "block");
        let (decision, _) = schema
            .check_body(Some(&block), "plain text body")
            .expect("flag");
        assert_eq!(decision.action, "log_only");
        // Tool-call and empty choices carry no document.
        let tool = json!({"choices": [{"message": {
            "content": null,
            "tool_calls": [{"id": "1"}]
        }}]})
        .to_string();
        assert!(schema.check_body(Some(&block), &tool).is_none());
        assert!(schema.check_body(Some(&block), &body("  ")).is_none());
    }

    #[test]
    fn action_resolution() {
        let schema = schema();
        let violating = body(r#"{"name":7}"#);
        // Policy without json_schema: flags, never blocks.
        let pii_block = Engine::new(&["pii".to_string()], "block", &[]);
        let (decision, _) = schema.check_body(Some(&pii_block), &violating).unwrap();
        assert_eq!(decision.action, "log_only");
        // json_schema + warn/mask: nothing to mask, flags.
        for action in ["warn", "mask", "log_only"] {
            let engine = Engine::new(&["json_schema".to_string()], action, &[]);
            let (decision, _) = schema.check_body(Some(&engine), &violating).unwrap();
            assert_eq!(decision.action, "log_only", "{action}");
        }
        let block = Engine::new(&["json_schema".to_string()], "block", &[]);
        let (decision, _) = schema.check_body(Some(&block), &violating).unwrap();
        assert_eq!(decision.action, "block");
    }

    #[test]
    fn stream_verdicts() {
        let schema = schema();
        assert!(schema.check_stream(None, "").is_none());
        assert!(schema.check_stream(None, r#"{"name":"x"}"#).is_none());
        let (decision, reason) = schema.check_stream(None, r#"{"name":7}"#).unwrap();
        assert_eq!(decision.action, "log_only");
        assert!(reason.contains("streamed content"));
    }

    #[test]
    fn unfence_shapes() {
        assert_eq!(unfence("```json\n{}\n```"), "{}");
        assert_eq!(unfence("```\n{}\n```"), "{}");
        assert_eq!(unfence("{}"), "{}");
        assert_eq!(unfence("```json {}"), "```json {}");
    }
}
