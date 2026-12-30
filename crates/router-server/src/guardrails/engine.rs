//! Resolved policy engine: scan and mask JSON/text.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::Value;

use super::detectors::{
    injection_detectors, pii_detectors, resolve_detector_names, run_detectors, secret_detectors,
};
use super::mask::{mask_findings, split_map_findings};
use super::types::{
    CustomPattern, Decision, Finding, MaskAllow, REDACT_MASK, STRUCTURAL_OUTBOUND_TOP_LEVEL,
    STRUCTURAL_TOP_LEVEL, effective_action,
};

#[derive(Clone)]
struct CustomDetector {
    name: String,
    re: regex::Regex,
    replacement: String,
}

/// Recursive-walk state (bundled; findings/collect are
/// the outputs, allow is the G3 restore set).
struct WalkCtx<'a> {
    mutate: bool,
    outbound: bool,
    allow: Option<&'a MaskAllow>,
    collect: &'a mut MaskAllow,
    findings: &'a mut Vec<Finding>,
}

/// A resolved policy engine (Go `Engine`).
#[derive(Clone)]
pub struct Engine {
    detectors: Vec<String>,
    action: String,
    custom: Vec<CustomDetector>,
}

impl Engine {
    /// Go `NewEngineWithCustom`: empty action defaults to
    /// `log_only`; uncompilable/empty custom patterns are
    /// skipped (validation at write time rejects them).
    #[must_use]
    pub fn new(detectors: &[String], action: &str, custom: &[CustomPattern]) -> Self {
        let action = if action.is_empty() {
            "log_only".to_string()
        } else {
            action.to_string()
        };
        // Go keys replacements by detector name: a later
        // pattern sharing a name supplies the replacement
        // for every finding under that name.
        let mut replacements: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for pattern in custom {
            if !pattern.replacement.is_empty() {
                let name = if pattern.name.is_empty() {
                    "custom".to_string()
                } else {
                    pattern.name.clone()
                };
                replacements.insert(name, pattern.replacement.clone());
            }
        }
        let mut custom_detectors = Vec::new();
        for pattern in custom {
            if pattern.regex.is_empty() {
                continue;
            }
            let Ok(re) = regex::Regex::new(&pattern.regex) else {
                continue;
            };
            let name = if pattern.name.is_empty() {
                "custom".to_string()
            } else {
                pattern.name.clone()
            };
            custom_detectors.push(CustomDetector {
                replacement: replacements.get(&name).cloned().unwrap_or_default(),
                name,
                re,
            });
        }
        Self {
            detectors: resolve_detector_names(detectors),
            action,
            custom: custom_detectors,
        }
    }

    /// Go `Engine.Enabled`.
    #[must_use]
    pub fn enabled(&self) -> bool {
        (!self.detectors.is_empty() || !self.custom.is_empty()) && self.action != "allow"
    }

    #[must_use]
    pub fn configured_action(&self) -> &str {
        &self.action
    }

    #[must_use]
    pub fn detector_names(&self) -> &[String] {
        &self.detectors
    }

    #[must_use]
    pub fn custom_names(&self) -> Vec<String> {
        self.custom.iter().map(|d| d.name.clone()).collect()
    }

    fn runs(&self, group: &str) -> bool {
        self.detectors.iter().any(|d| d == group)
    }

    /// Go `Engine.Scan`: findings plus the configured
    /// action when anything fired (`allow` otherwise).
    /// Plain-text scan never mutates; JSON masking is
    /// `scan_json_masked`.
    #[must_use]
    pub fn scan(&self, text: &str) -> Decision {
        self.scan_allow(text, None)
    }

    /// Go `scanWith`: under a mask action, findings whose
    /// exact span is in the restore set are dropped, so an
    /// echo of a value the inbound tap masked passes
    /// unmasked (restoration for the sender, not a leak).
    /// Divergence from Go, safer: Go rewrites the finding
    /// redaction to the original value, which would enter
    /// audit serialization here; dropping the finding
    /// keeps originals out of every log/store. Block/warn
    /// actions never restore.
    #[must_use]
    pub fn scan_allow(&self, text: &str, allow: Option<&MaskAllow>) -> Decision {
        if !self.enabled() || text.is_empty() {
            return Decision::allow(&self.action);
        }
        let mut findings = Vec::new();
        if self.runs("pii") {
            run_detectors(pii_detectors(), text, &mut findings);
        }
        if self.runs("injection") {
            run_detectors(injection_detectors(), text, &mut findings);
        }
        if self.runs("secrets") {
            run_detectors(secret_detectors(), text, &mut findings);
        }
        for detector in &self.custom {
            for matched in detector.re.find_iter(text) {
                findings.push(Finding {
                    detector: detector.name.clone(),
                    entity: "CUSTOM_PATTERN".to_string(),
                    start: matched.start(),
                    end: matched.end(),
                    severity: "medium".to_string(),
                    redacted: if detector.replacement.is_empty() {
                        REDACT_MASK.to_string()
                    } else {
                        detector.replacement.clone()
                    },
                });
            }
        }
        if self.action == "mask"
            && let Some(allow) = allow
            && !allow.is_empty()
        {
            findings.retain(|finding| {
                !(finding.start < finding.end
                    && finding.end <= text.len()
                    && allow.contains(&text[finding.start..finding.end]))
            });
        }
        if findings.is_empty() {
            return Decision::allow(&self.action);
        }
        Decision {
            action: effective_action(&self.action).to_string(),
            configured_action: self.action.clone(),
            findings,
        }
    }

    /// Go `Engine.ScanJSON` findings half: walk every string
    /// value (map values scanned with their key in front so
    /// the labelled detector fires), never mutate the payload.
    /// Top-level structural fields are skipped (divergence,
    /// see `STRUCTURAL_TOP_LEVEL`).
    #[must_use]
    pub fn scan_json(&self, payload: &Value) -> Decision {
        self.scan_json_dir(payload, false)
    }

    /// Outbound findings half: same walk, response
    /// structural exclusion set.
    #[must_use]
    pub fn scan_json_outbound(&self, payload: &Value) -> Decision {
        self.scan_json_dir(payload, true)
    }

    fn scan_json_dir(&self, payload: &Value, outbound: bool) -> Decision {
        self.scan_json_dir_allow(payload, outbound, None)
    }

    fn scan_json_dir_allow(
        &self,
        payload: &Value,
        outbound: bool,
        allow: Option<&MaskAllow>,
    ) -> Decision {
        if !self.enabled() {
            return Decision::allow(&self.action);
        }
        let mut findings = Vec::new();
        let mut scratch = payload.clone();
        self.walk(
            &mut scratch,
            true,
            &mut WalkCtx {
                mutate: false,
                outbound,
                allow,
                collect: &mut MaskAllow::default(),
                findings: &mut findings,
            },
        );
        if findings.is_empty() {
            return Decision::allow(&self.action);
        }
        Decision {
            action: effective_action(&self.action).to_string(),
            configured_action: self.action.clone(),
            findings,
        }
    }

    /// Go `Engine.ScanJSON` mask half: walk a clone,
    /// rewriting matched string values in place (keys never
    /// renamed; key-only matches audited, not masked;
    /// label-spanning matches mask the value flat; overlaps
    /// merge widest-at-start). Returns the decision plus the
    /// mutated payload only when a value actually changed —
    /// `None` means forward the original bytes untouched.
    /// G3: also returns the restore set — originals of
    /// every span actually masked, for request-scoped
    /// memory only (never stored or logged).
    #[must_use]
    pub fn scan_json_masked(&self, payload: &Value) -> (Decision, Option<Value>, MaskAllow) {
        self.scan_json_masked_dir(payload, false, None)
    }

    /// Outbound mask half: same walk, response structural
    /// exclusion set (nested content/tool values masked),
    /// restore set permitted (see `scan_allow`).
    #[must_use]
    pub fn scan_json_masked_outbound_allow(
        &self,
        payload: &Value,
        allow: &MaskAllow,
    ) -> (Decision, Option<Value>) {
        let (decision, masked, _) = self.scan_json_masked_dir(payload, true, Some(allow));
        (decision, masked)
    }

    /// Outbound findings half with restore set.
    #[must_use]
    pub fn scan_json_outbound_allow(&self, payload: &Value, allow: &MaskAllow) -> Decision {
        self.scan_json_dir_allow(payload, true, Some(allow))
    }

    fn scan_json_masked_dir(
        &self,
        payload: &Value,
        outbound: bool,
        allow: Option<&MaskAllow>,
    ) -> (Decision, Option<Value>, MaskAllow) {
        if !self.enabled() {
            return (Decision::allow(&self.action), None, MaskAllow::default());
        }
        let mut findings = Vec::new();
        let mut masked_values = MaskAllow::default();
        let mut mutated_payload = payload.clone();
        let mutated = self.walk(
            &mut mutated_payload,
            true,
            &mut WalkCtx {
                mutate: true,
                outbound,
                allow,
                collect: &mut masked_values,
                findings: &mut findings,
            },
        );
        if findings.is_empty() {
            return (Decision::allow(&self.action), None, MaskAllow::default());
        }
        let decision = Decision {
            action: effective_action(&self.action).to_string(),
            configured_action: self.action.clone(),
            findings,
        };
        (decision, mutated.then_some(mutated_payload), masked_values)
    }

    /// Recursive walk; returns whether any string changed.
    /// `top` marks the root object, where structural fields
    /// are skipped entirely (no findings, no mask).
    fn walk(&self, value: &mut Value, top: bool, ctx: &mut WalkCtx<'_>) -> bool {
        let structural = if ctx.outbound {
            STRUCTURAL_OUTBOUND_TOP_LEVEL
        } else {
            STRUCTURAL_TOP_LEVEL
        };
        let mut mutated = false;
        match value {
            Value::String(text) => {
                let decision = self.scan_allow(text, ctx.allow);
                if ctx.mutate && !decision.findings.is_empty() {
                    let masked = mask_findings(text, &decision.findings);
                    if masked != *text {
                        for finding in &decision.findings {
                            if finding.start < finding.end && finding.end <= text.len() {
                                ctx.collect
                                    .insert(text[finding.start..finding.end].to_string());
                            }
                        }
                        *text = masked;
                        mutated = true;
                    }
                }
                ctx.findings.extend(decision.findings);
            }
            Value::Object(map) => {
                for (key, val) in map.iter_mut() {
                    if top && structural.contains(&key.as_str()) {
                        continue;
                    }
                    if let Value::String(text) = val {
                        let prefix = key.len() + 2;
                        let decision = self.scan_allow(&format!("{key}: {text}"), ctx.allow);
                        let (kept, spans) = split_map_findings(prefix, decision.findings);
                        if ctx.mutate && !spans.is_empty() {
                            let masked = mask_findings(text, &spans);
                            if masked != *text {
                                for span in &spans {
                                    if span.start < span.end && span.end <= text.len() {
                                        ctx.collect.insert(text[span.start..span.end].to_string());
                                    }
                                }
                                *text = masked;
                                mutated = true;
                            }
                        }
                        ctx.findings.extend(kept);
                    } else {
                        mutated |= self.walk(val, false, ctx);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    mutated |= self.walk(item, false, ctx);
                }
            }
            _ => {}
        }
        mutated
    }
}
