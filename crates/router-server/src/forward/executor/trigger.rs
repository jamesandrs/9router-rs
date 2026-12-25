//! Combo fallback trigger-set cores.

/// Global fallback trigger set (Go `RetryableStatusCodes`).
pub const GLOBAL_TRIGGER_CODES: [i64; 7] = [401, 402, 403, 429, 502, 503, 504];

/// Effective fallback trigger set (Go `FallbackTriggerSet`):
/// a valid non-empty per-combo override replaces the global
/// set wholesale (widen or narrow); absent/empty/invalid
/// fails open to global.
#[must_use]
pub fn fallback_trigger_set(override_codes: Option<&[i64]>) -> Vec<i64> {
    match override_codes {
        Some(codes) if !codes.is_empty() => {
            let mut set: Vec<i64> = Vec::new();
            for code in codes {
                if !set.contains(code) {
                    set.push(*code);
                }
            }
            set
        }
        _ => GLOBAL_TRIGGER_CODES.to_vec(),
    }
}

/// Whether a combo member failure advances to the next
/// member under the trigger set: 5xx always advances
/// (bansos transient semantics kept); 4xx advances only
/// when listed. Without an override the caller keeps the
/// recorded transient classification — this core governs
/// the override case and the recorded trigger table.
#[must_use]
pub fn trigger_advances(status: i64, triggers: &[i64]) -> bool {
    status >= 500 || triggers.contains(&status)
}
