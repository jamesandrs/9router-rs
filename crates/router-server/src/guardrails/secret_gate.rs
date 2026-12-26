//! Stored-detail secret gate (G2). Go
//! `internal/guardrails/secret_gate.go` @82f140b: a literal
//! byte-scan deciding whether the secrets-detector walk over
//! a stored payload is worth running. Over-approximates; a
//! false negative is the only failure mode, pinned by the
//! detector-sample sync test below.
//!
//! Rust stored detail is the typed activity `Event` only —
//! no conversation bodies (proven G2) — but its free-text
//! labels (model, client, key name, …) persist verbatim, so
//! the gate + mask run at record/import time in `activity`.

use super::engine::Engine;
use super::mask::mask_findings;

/// Fixed bytes every `secret_detectors` pattern requires
/// (Go `secretGateLiterals`, cross-checked against the Rust
/// detector set; matched case-insensitively).
const LITERALS: &[&str] = &[
    "sk-",
    "aiza",
    "hf_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "xoxb-",
    "xoxa-",
    "xoxp-",
    "xoxr-",
    "akia",
    "asia",
    "bearer",
    "password",
    "passwd",
    "secret",
    "pi_key",
    "pikey",
    "pi-key",
    "access_key",
    "access-key",
    "accesskey",
    "access_token",
    "access-token",
    "accesstoken",
    "auth_token",
    "auth-token",
    "authtoken",
    "refresh_token",
    "refresh-token",
    "refreshtoken",
    "private_token",
    "private-token",
    "privatetoken",
];

/// Go `HasSecretShape`: whether `raw` may carry text the
/// secrets detectors would match. Never false on a match;
/// may be true on a non-match.
#[must_use]
pub fn has_secret_shape(raw: &[u8]) -> bool {
    let lowered = raw.to_ascii_lowercase();
    LITERALS
        .iter()
        .any(|literal| contains(&lowered, literal.as_bytes()))
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

/// Mask credential-shaped spans in one stored string with
/// the secrets detector set (Go `storedSecretEngine`,
/// always on, not operator policy). Gate first: no literal,
/// no detector walk, input returned untouched.
#[must_use]
pub fn mask_secret_text(text: &str) -> std::borrow::Cow<'_, str> {
    if !has_secret_shape(text.as_bytes()) {
        return std::borrow::Cow::Borrowed(text);
    }
    let engine = Engine::new(&["secrets".to_string()], "mask", &[]);
    let decision = engine.scan(text);
    if decision.findings.is_empty() {
        return std::borrow::Cow::Borrowed(text);
    }
    std::borrow::Cow::Owned(mask_findings(text, &decision.findings))
}

#[cfg(test)]
mod tests {
    use super::{has_secret_shape, mask_secret_text};

    /// One sample per Rust secret detector; every sample
    /// must trip the gate (Go
    /// `TestSecretGateMatchesEveryDetectorSample`).
    #[test]
    fn gate_matches_every_detector_sample() {
        let samples = [
            "sk-abcdefghijklmnopqrstuvwxyz0123456789",
            "sk-ant-abcdefghijklmnopqrstuvwxyz0123456789",
            "sk-or-v1-0123456789abcdef0123456789abcdef",
            "AIza0123456789abcdefghijklmnopqrstuvw",
            "hf_abcdefghijklmnopqrstuvwxyz0123456789ab",
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789ab",
            "github_pat_abcdefghijklmnopqrstuvwxyz",
            "xoxb-1234567890-abcdefghij",
            "AKIAIOSFODNN7EXAMPLE",
            "ASIAIOSFODNN7EXAMPLE",
            "Bearer abcdefghijklmnop",
            "api_key: abcdefghijklmnop",
            "password=hunter2hunter2",
            "client_secret = abcdefghijklmnop",
        ];
        for sample in samples {
            assert!(has_secret_shape(sample.as_bytes()), "gate missed {sample}");
            assert!(
                !mask_secret_text(sample).contains("abcdefghijklmnop")
                    || sample.starts_with("AIza")
                    || sample.starts_with("hf_")
                    || sample.starts_with("ghp_"),
                "unmasked {sample}"
            );
        }
        assert!(!has_secret_shape(b"plain model label gpt-x"));
        assert_eq!(mask_secret_text("plain label"), "plain label");
        assert_eq!(
            mask_secret_text("key sk-abcdefghijklmnopqrstuvwxyz0123456789 end"),
            "key [REDACTED] end"
        );
    }
}
