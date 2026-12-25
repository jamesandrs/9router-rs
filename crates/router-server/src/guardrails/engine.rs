//! Resolved policy engine: scan and mask JSON/text.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::Value;

use super::detectors::{
    injection_detectors, pii_detectors, resolve_detector_names, run_detectors, secret_detectors,
};
use super::mask::{mask_findings, split_map_findings};
use super::types::{
    CustomPattern, Decision, Finding, REDACT_MASK, STRUCTURAL_OUTBOUND_TOP_LEVEL,
    STRUCTURAL_TOP_LEVEL, effective_action,
};

struct CustomDetector {
    name: String,
    re: regex::Regex,
    replacement: String,
}

/// A resolved policy engine (Go `Engine`).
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
        if !self.enabled() {
            return Decision::allow(&self.action);
        }
        let mut findings = Vec::new();
        let mut scratch = payload.clone();
        self.walk(&mut scratch, true, false, outbound, &mut findings);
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
    /// No mask-restore set (Go #2189) is kept: masked
    /// originals are dropped, never stored or logged.
    #[must_use]
    pub fn scan_json_masked(&self, payload: &Value) -> (Decision, Option<Value>) {
        self.scan_json_masked_dir(payload, false)
    }

    /// Outbound mask half: same walk, response structural
    /// exclusion set (nested content/tool values masked).
    #[must_use]
    pub fn scan_json_masked_outbound(&self, payload: &Value) -> (Decision, Option<Value>) {
        self.scan_json_masked_dir(payload, true)
    }

    fn scan_json_masked_dir(&self, payload: &Value, outbound: bool) -> (Decision, Option<Value>) {
        if !self.enabled() {
            return (Decision::allow(&self.action), None);
        }
        let mut findings = Vec::new();
        let mut mutated_payload = payload.clone();
        let mutated = self.walk(&mut mutated_payload, true, true, outbound, &mut findings);
        if findings.is_empty() {
            return (Decision::allow(&self.action), None);
        }
        let decision = Decision {
            action: effective_action(&self.action).to_string(),
            configured_action: self.action.clone(),
            findings,
        };
        (decision, mutated.then_some(mutated_payload))
    }

    /// Recursive walk; returns whether any string changed.
    /// `top` marks the root object, where structural fields
    /// are skipped entirely (no findings, no mask).
    fn walk(
        &self,
        value: &mut Value,
        top: bool,
        mutate: bool,
        outbound: bool,
        findings: &mut Vec<Finding>,
    ) -> bool {
        let structural = if outbound {
            STRUCTURAL_OUTBOUND_TOP_LEVEL
        } else {
            STRUCTURAL_TOP_LEVEL
        };
        let mut mutated = false;
        match value {
            Value::String(text) => {
                let decision = self.scan(text);
                if mutate && !decision.findings.is_empty() {
                    let masked = mask_findings(text, &decision.findings);
                    if masked != *text {
                        *text = masked;
                        mutated = true;
                    }
                }
                findings.extend(decision.findings);
            }
            Value::Object(map) => {
                for (key, val) in map.iter_mut() {
                    if top && structural.contains(&key.as_str()) {
                        continue;
                    }
                    if let Value::String(text) = val {
                        let prefix = key.len() + 2;
                        let decision = self.scan(&format!("{key}: {text}"));
                        let (kept, spans) = split_map_findings(prefix, decision.findings);
                        if mutate && !spans.is_empty() {
                            let masked = mask_findings(text, &spans);
                            if masked != *text {
                                *text = masked;
                                mutated = true;
                            }
                        }
                        findings.extend(kept);
                    } else {
                        mutated |= self.walk(val, false, mutate, outbound, findings);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    mutated |= self.walk(item, false, mutate, outbound, findings);
                }
            }
            _ => {}
        }
        mutated
    }
}
