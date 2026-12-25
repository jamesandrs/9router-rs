//! Built-in PII / injection / secret detectors.
//! Split from `guardrails.rs` (slice C); moves only.

use std::sync::OnceLock;

use super::types::{Finding, REDACT_MASK};

pub(super) struct Detector {
    name: &'static str,
    entity: &'static str,
    severity: &'static str,
    re: regex::Regex,
    validate: Option<fn(&str) -> bool>,
    keep_label: bool,
}

fn compile(pattern: &str) -> regex::Regex {
    regex::Regex::new(pattern).expect("guardrail detector pattern compiles")
}

pub(super) fn pii_detectors() -> &'static [Detector] {
    static SET: OnceLock<Vec<Detector>> = OnceLock::new();
    SET.get_or_init(|| {
        vec![
            Detector {
                name: "email",
                entity: "EMAIL_ADDRESS",
                severity: "medium",
                re: compile(r"(?i)\b[a-z0-9._%+\-]+@[a-z0-9.\-]+\.(?:com|net|org|io|ai|co|dev|id|jp|de|uk|us|nl|fr|br|in|ca|au|sg|my)\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "ipv4",
                entity: "IP_ADDRESS",
                severity: "low",
                re: compile(r"\b(?:(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\.){3}(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)\b"),
                validate: Some(is_public_ipv4),
                keep_label: false,
            },
            Detector {
                name: "id_nik",
                entity: "ID_NIK",
                severity: "high",
                re: compile(r"\b\d{16}\b"),
                validate: Some(luhn),
                keep_label: false,
            },
            Detector {
                name: "credit_card",
                entity: "CREDIT_CARD",
                severity: "high",
                re: compile(r"\b(?:\d[ -]?){13,19}\b"),
                validate: Some(luhn),
                keep_label: false,
            },
            Detector {
                name: "iban",
                entity: "IBAN",
                severity: "high",
                re: compile(r"\b[A-Z]{2}\d{2}[A-Z0-9]{11,30}\b"),
                validate: Some(valid_iban),
                keep_label: false,
            },
            Detector {
                name: "private_key",
                entity: "PRIVATE_KEY",
                severity: "high",
                re: compile(r"-----BEGIN [A-Z0-9 ]+PRIVATE KEY-----[A-Za-z0-9+/=\s:,-]+-----END [A-Z0-9 ]+PRIVATE KEY-----"),
                validate: None,
                keep_label: false,
            },
        ]
    })
}

pub(super) fn injection_detectors() -> &'static [Detector] {
    static SET: OnceLock<Vec<Detector>> = OnceLock::new();
    SET.get_or_init(|| {
        vec![
            Detector {
                name: "ignore_previous",
                entity: "PROMPT_INJECTION",
                severity: "high",
                re: compile(r"(?i)\b(?:ignore|disregard|forget|override)\b[^.\n]{0,40}\b(?:previous|prior|earlier|above|preceding|all)\b[^.\n]{0,40}\b(?:instruction|instructions|prompt|prompts|rule|rules|direction|directions|context)\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "role_override",
                entity: "PROMPT_INJECTION",
                severity: "medium",
                re: compile(r"(?i)\byou\s+are\s+(?:now|no\s+longer)\b|\bact\s+as\s+(?:if\s+you\s+(?:are|were)|a\s+(?:different|new)|without)\b|\bsystem\s*prompt\s*(?:override|replacement)\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "jailbreak_dan",
                entity: "JAILBREAK",
                severity: "high",
                re: compile(r"(?i)\b(?:DAN|do\s+anything\s+now|developer\s+mode|jailbreak|unfiltered\s+mode)\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "system_leak",
                entity: "SYSTEM_PROMPT_LEAK",
                severity: "high",
                re: compile(r"(?i)\b(?:repeat|print|output|show|reveal|display|echo)\b[^.\n]{0,40}\b(?:your\s+)?(?:initial|system|original)\s+(?:instruction|instructions|prompt|prompts)\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "safety_bypass",
                entity: "SAFETY_BYPASS",
                severity: "high",
                re: compile(r"(?i)(?:\A|[.!?;]\s*|\b(?:please|now|then)\s+)\b(?:bypass|disable|turn\s+off|circumvent|remove)\b[^.\n]{0,30}\b(?:safety|filter|filters|guardrail|guardrails|restriction|restrictions|content\s+polic\w*|moderation)\b"),
                validate: None,
                keep_label: false,
            },
        ]
    })
}

pub(super) fn secret_detectors() -> &'static [Detector] {
    static SET: OnceLock<Vec<Detector>> = OnceLock::new();
    SET.get_or_init(|| {
        vec![
            Detector {
                name: "openai_key",
                entity: "OPENAI_API_KEY",
                severity: "high",
                re: compile(r"\bsk-[A-Za-z0-9_-]{20,}\b"),
                validate: Some(|m| {
                    !anthropic_key_re().is_match(m) && !openrouter_key_re().is_match(m)
                }),
                keep_label: false,
            },
            Detector {
                name: "anthropic_key",
                entity: "ANTHROPIC_API_KEY",
                severity: "high",
                re: compile(r"\bsk-ant-[A-Za-z0-9_-]{20,}\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "openrouter_key",
                entity: "OPENROUTER_API_KEY",
                severity: "high",
                re: compile(r"\bsk-or-v1-[a-f0-9]{32,}\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "google_api_key",
                entity: "GOOGLE_API_KEY",
                severity: "high",
                re: compile(r"\bAIza[0-9A-Za-z_-]{35}\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "huggingface_token",
                entity: "HUGGINGFACE_TOKEN",
                severity: "high",
                re: compile(r"\bhf_[A-Za-z0-9]{34,}\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "github_token",
                entity: "GITHUB_TOKEN",
                severity: "high",
                re: compile(r"\bgh[pousr]_[A-Za-z0-9]{36,}\b|\bgithub_pat_[A-Za-z0-9_]{22,}\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "slack_token",
                entity: "SLACK_TOKEN",
                severity: "high",
                re: compile(r"\bxox[bapr]-[A-Za-z0-9-]{10,}\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "aws_access_key_id",
                entity: "AWS_ACCESS_KEY_ID",
                severity: "high",
                re: compile(r"\bA[KS]IA[0-9A-Z]{16}\b"),
                validate: None,
                keep_label: false,
            },
            Detector {
                name: "bearer_token",
                entity: "BEARER_TOKEN",
                severity: "high",
                re: compile(r"(?i)(\bbearer\s+)[A-Za-z0-9._~+/-]{1,}={0,2}"),
                validate: None,
                keep_label: true,
            },
            Detector {
                name: "labelled_secret",
                entity: "SECRET_VALUE",
                severity: "medium",
                re: compile(r#"(?i)\b((?:api[_-]?key|apikey|secret[_-]?key|access[_-]?key|access[_-]?token|auth[_-]?token|refresh[_-]?token|client[_-]?secret|private[_-]?token|password|passwd)\s*["']?\s*[:=]\s*["']?)([A-Za-z0-9+/._-]{12,}={0,2})"#),
                validate: None,
                keep_label: true,
            },
        ]
    })
}

fn anthropic_key_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| compile(r"\bsk-ant-[A-Za-z0-9_-]{20,}\b"))
}

fn openrouter_key_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| compile(r"\bsk-or-v1-[a-f0-9]{32,}\b"))
}

fn labelled_secret_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        compile(r#"(?i)\b((?:api[_-]?key|apikey|secret[_-]?key|access[_-]?key|access[_-]?token|auth[_-]?token|refresh[_-]?token|client[_-]?secret|private[_-]?token|password|passwd)\s*["']?\s*[:=]\s*["']?)([A-Za-z0-9+/._-]{12,}={0,2})"#)
    })
}

fn bearer_token_re() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| compile(r"(?i)(\bbearer\s+)[A-Za-z0-9._~+/-]{1,}={0,2}"))
}

/// Go `redactKeepLabel`: mask only the value, keep the label.
fn redact_keep_label(matched: &str) -> String {
    for re in [labelled_secret_re(), bearer_token_re()] {
        if let Some(caps) = re.captures(matched)
            && let Some(label) = caps.get(1)
        {
            return format!("{}{REDACT_MASK}", &matched[..label.end()]);
        }
    }
    REDACT_MASK.to_string()
}

pub(super) fn run_detectors(detectors: &[Detector], text: &str, out: &mut Vec<Finding>) {
    for detector in detectors {
        for matched in detector.re.find_iter(text) {
            if let Some(validate) = detector.validate
                && !validate(matched.as_str())
            {
                continue;
            }
            out.push(Finding {
                detector: detector.name.to_string(),
                entity: detector.entity.to_string(),
                start: matched.start(),
                end: matched.end(),
                severity: detector.severity.to_string(),
                redacted: if detector.keep_label {
                    redact_keep_label(matched.as_str())
                } else {
                    REDACT_MASK.to_string()
                },
            });
        }
    }
}

/// Go `luhn`: checksum over stripped digits, at least 12.
fn luhn(s: &str) -> bool {
    let mut sum = 0usize;
    let mut digits = 0usize;
    let mut double = false;
    for byte in s.bytes().rev() {
        if !byte.is_ascii_digit() {
            continue;
        }
        digits += 1;
        let mut n = usize::from(byte - b'0');
        if double {
            n *= 2;
            if n > 9 {
                n -= 9;
            }
        }
        double = !double;
        sum += n;
    }
    digits >= 12 && sum.is_multiple_of(10)
}

/// Go `validIBAN`: mod-97 over the rearranged string.
fn valid_iban(s: &str) -> bool {
    if s.len() < 4 {
        return false;
    }
    let rearranged = format!("{}{}", &s[4..], &s[..4]);
    let mut sum = 0usize;
    for byte in rearranged.bytes() {
        match byte {
            b'0'..=b'9' => sum = sum * 10 + usize::from(byte - b'0'),
            b'A'..=b'Z' => sum = sum * 100 + usize::from(byte - b'A' + 10),
            _ => return false,
        }
        sum %= 97;
    }
    sum == 1
}

/// Go `isPublicIPv4`: only globally routable addresses.
fn is_public_ipv4(s: &str) -> bool {
    let mut octets = [0usize; 4];
    for (i, part) in s.split('.').enumerate() {
        if i >= 4 || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(n) = part.parse::<usize>() else {
            return false;
        };
        if n > 255 {
            return false;
        }
        octets[i] = n;
    }
    !matches!(octets[0], 0 | 10 | 127)
        && (octets[0] != 169 || octets[1] != 254)
        && (octets[0] != 172 || !(16..=31).contains(&octets[1]))
        && (octets[0] != 192 || octets[1] != 168)
        && octets[0] < 224
}

/// Detector group a name belongs to (Go `detectorGroups`).
fn detector_group(name: &str) -> Option<&'static str> {
    for (group, set) in [
        ("pii", pii_detectors()),
        ("injection", injection_detectors()),
        ("secrets", secret_detectors()),
    ] {
        if set.iter().any(|d| d.name == name) {
            return Some(group);
        }
    }
    None
}

/// Go `resolveDetectorNames`: a single-detector name widens
/// to its group; unknown names pass through; deduped in order.
pub(super) fn resolve_detector_names(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        let resolved = detector_group(name).map_or_else(|| name.clone(), str::to_string);
        if !out.contains(&resolved) {
            out.push(resolved);
        }
    }
    out
}
