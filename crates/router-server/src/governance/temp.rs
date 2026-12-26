//! Temporary budget raise fold (V4).

use super::KeyPolicy;

impl KeyPolicy {
    /// Effective period cost ceiling at `now_ms` (Go
    /// `budget.ApplyTempRaise`, folded at the one
    /// resolution every budget read uses): base + raise
    /// only while the RFC3339 expiry is strictly in the
    /// future; expired/unparseable/unset leaves base
    /// untouched (safe read of a hand-edited row).
    /// Saturating: a raise near `i64::MAX` cannot wrap the
    /// ceiling negative and silently unarm the budget.
    #[must_use]
    pub fn effective_limit_micros(&self, now_ms: i64) -> i64 {
        if self.temp_budget_increase_micros <= 0 || self.temp_budget_expiry.is_empty() {
            return self.limit_micros;
        }
        match crate::keys::rfc3339_ms(&self.temp_budget_expiry) {
            Some(expiry_ms) if now_ms < expiry_ms => self
                .limit_micros
                .saturating_add(self.temp_budget_increase_micros),
            _ => self.limit_micros,
        }
    }
}
