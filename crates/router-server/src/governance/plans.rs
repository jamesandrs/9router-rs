//! Plan resolution (V6, Go `internal/policy` +
//! `ratelimit_limits.go` @`82f140b`): global settings
//! default -> assigned plan -> key columns (>0/non-empty
//! wins). Allowlist unions plan+key. Temp raise folds
//! onto the resolved base; context/queue/session stay
//! key-only (plan shape has no such columns, Go parity).

use super::KeyPolicy;

/// One stored plan template (Go `db.Plan` wire fields).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlanPolicy {
    pub id: String,
    pub name: String,
    pub description: String,
    pub limit_micros: i64,
    pub limit_tokens: i64,
    pub rpm_limit: i64,
    pub tpm_limit: i64,
    pub rph_limit: i64,
    pub rpd_limit: i64,
    pub concurrency_limit: i64,
    pub period: String,
    pub alert_pct: i64,
    pub hard_cutoff: bool,
    pub allowed_models: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Operator global fallback (Go `RateLimitDefaults`,
/// settings `rateLimitEnabled` + `default*`): only
/// RPM/TPM/concurrency, only where plan+key leave 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GlobalDefaults {
    pub rpm: i64,
    pub tpm: i64,
    pub concurrency: i64,
}

impl KeyPolicy {
    /// Resolve `plan` under this key's own columns (key
    /// wins where set). No plan = identity, byte-identical
    /// ungoverned behaviour.
    #[must_use]
    pub fn resolved_with_plan(&self, plan: Option<&PlanPolicy>) -> KeyPolicy {
        let mut out = self.clone();
        // Queue 60s branch: cap is key's own or plan's,
        // never global-only (Go `limitsFor`).
        out.global_concurrency_only = false;
        let Some(plan) = plan else {
            return out;
        };
        out.plan_id.clone_from(&plan.id);
        let fill = |key: i64, plan_v: i64| if key > 0 { key } else { plan_v };
        out.rate_limit_rpm = fill(self.rate_limit_rpm, plan.rpm_limit);
        out.rate_limit_tpm = fill(self.rate_limit_tpm, plan.tpm_limit);
        out.rate_limit_rph = fill(self.rate_limit_rph, plan.rph_limit);
        out.rate_limit_rpd = fill(self.rate_limit_rpd, plan.rpd_limit);
        out.rate_limit_concurrency = fill(self.rate_limit_concurrency, plan.concurrency_limit);
        out.global_concurrency_only = false;
        out.limit_micros = fill(self.limit_micros, plan.limit_micros);
        out.limit_tokens = fill(self.limit_tokens, plan.limit_tokens);
        if out.budget_period.is_empty() {
            out.budget_period.clone_from(&plan.period);
        }
        out.alert_pct = fill(self.alert_pct, plan.alert_pct);
        // Go: plan value, key `true` overrides; key false
        // cannot unset a plan true (bool column, no tri-state).
        out.hard_cutoff = plan.hard_cutoff || self.hard_cutoff;
        // Allowlist union, stable order, deduped (Go
        // `unionModelPatterns`); empty either side = other.
        let mut merged = self.allowed_models.clone();
        for model in &plan.allowed_models {
            if !merged.contains(model) {
                merged.push(model.clone());
            }
        }
        out.allowed_models = merged;
        out
    }

    /// Fill still-zero RPM/TPM/concurrency from the global
    /// default (least specific tier). Global concurrency
    /// does not acquire the 60s queue default.
    #[must_use]
    pub fn resolved_with_global(&self, global: GlobalDefaults) -> KeyPolicy {
        let mut out = self.clone();
        if out.rate_limit_rpm <= 0 && global.rpm > 0 {
            out.rate_limit_rpm = global.rpm;
        }
        if out.rate_limit_tpm <= 0 && global.tpm > 0 {
            out.rate_limit_tpm = global.tpm;
        }
        if out.rate_limit_concurrency <= 0 && global.concurrency > 0 {
            out.rate_limit_concurrency = global.concurrency;
            out.global_concurrency_only = true;
        }
        out
    }
}
