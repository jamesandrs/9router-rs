use serde::Serialize;

use super::resolve::{get_pricing, is_free_model};
use super::synced::SyncedPricing;
use super::types::UserPricing;

/// OpenRouter-shaped pricing for the models list (Go
/// `OpenRouterPricing`): per-token strings plus per-1M
/// numbers, optional rates only when positive.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OpenRouterPricing {
    pub prompt: String,
    pub completion: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_cache_read: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_cache_write: Option<String>,
    pub input: f64,
    pub output: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_creation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<f64>,
}

/// Go `FormatPerTokenPrice`: fixed 12 decimals, trailing
/// zeros/dot trimmed, zero is `"0"`.
#[must_use]
pub fn format_per_token_price(rate_per_1m: f64) -> String {
    if rate_per_1m == 0.0 {
        return "0".to_string();
    }
    let text = format!("{:.12}", rate_per_1m / 1_000_000.0);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text.is_empty() {
        "0".to_string()
    } else {
        text.to_string()
    }
}

/// Go `BuildOpenRouterPricing`: free models (namespace,
/// known-free, `-free`/`:free` suffix) publish zero pricing
/// before the overlay is consulted — preserved exactly, so an
/// overlay row pricing a free-suffixed id stamps cost on the
/// wire but still lists as zero here. `None` when unpriced.
#[must_use]
pub fn build_openrouter_pricing(
    provider: &str,
    model: &str,
    user: &UserPricing,
    synced: &SyncedPricing,
) -> Option<OpenRouterPricing> {
    let lower = model.to_lowercase();
    if is_free_model(model) || lower.ends_with("-free") || lower.ends_with(":free") {
        return Some(OpenRouterPricing {
            prompt: "0".to_string(),
            completion: "0".to_string(),
            input_cache_read: None,
            input_cache_write: None,
            input: 0.0,
            output: 0.0,
            cached: None,
            cache_creation: None,
            reasoning: None,
        });
    }
    let pricing = get_pricing(provider, model, user, synced)?;
    Some(OpenRouterPricing {
        prompt: format_per_token_price(pricing.input_per_1m),
        completion: format_per_token_price(pricing.output_per_1m),
        input_cache_read: (pricing.cached_per_1m > 0.0)
            .then(|| format_per_token_price(pricing.cached_per_1m)),
        input_cache_write: (pricing.cache_creation_per_1m > 0.0)
            .then(|| format_per_token_price(pricing.cache_creation_per_1m)),
        input: pricing.input_per_1m,
        output: pricing.output_per_1m,
        cached: (pricing.cached_per_1m > 0.0).then_some(pricing.cached_per_1m),
        cache_creation: (pricing.cache_creation_per_1m > 0.0)
            .then_some(pricing.cache_creation_per_1m),
        reasoning: (pricing.reasoning_per_1m > 0.0).then_some(pricing.reasoning_per_1m),
    })
}
