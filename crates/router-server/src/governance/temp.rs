//! Temporary budget raise fold (V4).

use super::{DAY_MS, KeyPolicy};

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

/// Budget window `(start_ms, end_ms)` in UTC for a period
/// (Go plan periods daily/weekly/monthly/total; weekly is
/// the ISO week, Monday 00:00 UTC — stated divergence risk
/// vs Go's window anchor, which the pin does not expose in
/// the budget read path). Empty period reads as monthly
/// (the policy modal's default). `total` never resets.
#[must_use]
pub fn period_window(period: &str, now_ms: i64) -> (i64, Option<i64>) {
    // Civil-date conversion reuses activity's helpers
    // (single implementation in the crate).
    use crate::activity::{civil_from_days, days_from_civil};

    let day_ms = DAY_MS;
    let days = now_ms.div_euclid(day_ms);
    match period {
        "daily" => (days * day_ms, Some((days + 1) * day_ms)),
        "weekly" => {
            // Epoch day 0 (1970-01-01) was a Thursday; ISO
            // weekday Mon=0..Sun=6 is (days + 3) mod 7.
            let weekday = (days + 3).rem_euclid(7);
            let start = days - weekday;
            (start * day_ms, Some((start + 7) * day_ms))
        }
        "total" => (0, None),
        _ => {
            let (year, month, _) = civil_from_days(days);
            let start = days_from_civil(year, month, 1);
            let (next_year, next_month) = if month == 12 {
                (year + 1, 1)
            } else {
                (year, month + 1)
            };
            let end = days_from_civil(next_year, next_month, 1);
            (start * day_ms, Some(end * day_ms))
        }
    }
}
