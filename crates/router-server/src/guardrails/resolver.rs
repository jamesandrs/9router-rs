//! Scope resolution: global -> provider -> model -> apikey.
//! Split from `guardrails.rs` (slice C); moves only.

use super::engine::Engine;
use super::policy::{Policy, PolicyConfig, parse_policy_config};

/// What a request is headed for (Go `Target`). The inbound
/// tap resolves global + apikey only, exactly as Go's
/// middleware target carries no provider/model (provider
/// unknown pre-routing); the outbound taps populate
/// provider with the actual final provider identity.
#[derive(Debug, Clone, Default)]
pub struct Target {
    pub provider: String,
    pub model: String,
    pub api_key_id: String,
}

/// Resolved engine plus the scope that won, for audit
/// attribution (scope + scope id, never matched text).
pub struct ResolvedEngine {
    pub engine: Engine,
    pub scope: &'static str,
    pub scope_id: String,
}

/// Go `resolve`: last-wins down global -> provider -> model
/// -> apikey, replace-not-merge (the winning row's config
/// is the whole engine; detectors never union across
/// scopes); malformed/empty rows skipped, never fatal.
/// Chain rows are never consulted (dropped scope).
#[must_use]
pub fn resolve_engine(policies: &[Policy], target: &Target) -> Option<ResolvedEngine> {
    let mut chain: Vec<(&str, &str)> = vec![("global", "")];
    if !target.provider.is_empty() {
        chain.push(("provider", &target.provider));
    }
    if !target.model.is_empty() {
        chain.push(("model", &target.model));
    }
    if !target.api_key_id.is_empty() {
        chain.push(("apikey", &target.api_key_id));
    }
    let mut resolved: Option<(PolicyConfig, &'static str, String)> = None;
    for (scope, scope_id) in chain {
        let mut rows: Vec<&Policy> = policies
            .iter()
            .filter(|p| p.enabled && p.scope == scope && p.scope_id == scope_id)
            .collect();
        rows.sort_by(|a, b| a.id.cmp(&b.id));
        for row in rows {
            let Ok(cfg) = parse_policy_config(&row.config) else {
                continue;
            };
            if cfg.detectors.is_empty() && cfg.custom_patterns.is_empty() {
                continue;
            }
            resolved = Some((cfg, scope, scope_id.to_string()));
        }
    }
    resolved.map(|(cfg, scope, scope_id)| ResolvedEngine {
        engine: Engine::new(&cfg.detectors, &cfg.action, &cfg.custom_patterns),
        scope,
        scope_id,
    })
}
