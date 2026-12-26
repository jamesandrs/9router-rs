use crate::convert::float64_from_i64;

use super::resolve::get_pricing;
use super::synced::SyncedPricing;
use super::types::{CostBreakdown, ModelPricing, TokenCounts, UserPricing};

/// Go `longContextPricing`: the tier applies only when the
/// prompt strictly exceeds the threshold; input/output are
/// overwritten outright, optional rates take the tier value
/// when nonzero, else the standard value when positive.
fn long_context_pricing(tokens: TokenCounts, pricing: ModelPricing) -> ModelPricing {
    let Some(tier) = pricing.long_context else {
        return pricing;
    };
    if tier.threshold <= 0 || tokens.prompt_tokens <= tier.threshold {
        return pricing;
    }
    let mut merged = pricing;
    merged.input_per_1m = tier.input_per_1m;
    merged.output_per_1m = tier.output_per_1m;
    if tier.cached_per_1m != 0.0 {
        merged.cached_per_1m = tier.cached_per_1m;
    } else if pricing.cached_per_1m <= 0.0 {
        merged.cached_per_1m = pricing.cached_per_1m;
    }
    if tier.reasoning_per_1m != 0.0 {
        merged.reasoning_per_1m = tier.reasoning_per_1m;
    } else if pricing.reasoning_per_1m <= 0.0 {
        merged.reasoning_per_1m = pricing.reasoning_per_1m;
    }
    if tier.cache_creation_per_1m != 0.0 {
        merged.cache_creation_per_1m = tier.cache_creation_per_1m;
    } else if pricing.cache_creation_per_1m <= 0.0 {
        merged.cache_creation_per_1m = pricing.cache_creation_per_1m;
    }
    merged.long_context = None;
    merged
}

/// Go `CalculateCostBreakdown`, term order preserved so the
/// total is bit-identical: input, cached, output, reasoning,
/// 1-hour write, remaining write.
#[must_use]
pub fn calculate_cost_breakdown(
    tokens: TokenCounts,
    pricing: ModelPricing,
) -> (CostBreakdown, f64) {
    let pricing = long_context_pricing(tokens, pricing);
    let non_cached_input =
        (tokens.prompt_tokens - tokens.cached_tokens - tokens.cache_creation_tokens).max(0);
    let input_term = float64_from_i64(non_cached_input) / 1_000_000.0 * pricing.input_per_1m;
    let cached_term = if tokens.cached_tokens > 0 {
        let rate = if pricing.cached_per_1m == 0.0 {
            pricing.input_per_1m
        } else {
            pricing.cached_per_1m
        };
        float64_from_i64(tokens.cached_tokens) / 1_000_000.0 * rate
    } else {
        0.0
    };
    let output_term =
        float64_from_i64(tokens.completion_tokens) / 1_000_000.0 * pricing.output_per_1m;
    let reasoning_term = if tokens.reasoning_tokens > 0 {
        let rate = if pricing.reasoning_per_1m == 0.0 {
            pricing.output_per_1m
        } else {
            pricing.reasoning_per_1m
        };
        float64_from_i64(tokens.reasoning_tokens) / 1_000_000.0 * rate
    } else {
        0.0
    };
    let (mut write_1h_term, mut write_rest_term) = (0.0, 0.0);
    if tokens.cache_creation_tokens > 0 {
        let rate = if pricing.cache_creation_per_1m == 0.0 {
            pricing.input_per_1m
        } else {
            pricing.cache_creation_per_1m
        };
        let hourly = tokens
            .cache_creation_1h_tokens
            .min(tokens.cache_creation_tokens);
        if hourly > 0 {
            // 2x input over 1.25x input is exactly 1.6x the
            // 5-minute rate (Go; JS diverges, Go wins).
            write_1h_term = float64_from_i64(hourly) / 1_000_000.0 * rate * 8.0 / 5.0;
        }
        write_rest_term =
            float64_from_i64(tokens.cache_creation_tokens - hourly) / 1_000_000.0 * rate;
    }
    let mut total = input_term;
    total += cached_term;
    total += output_term;
    total += reasoning_term;
    total += write_1h_term;
    total += write_rest_term;
    (
        CostBreakdown {
            prompt_cost: input_term + cached_term + write_1h_term + write_rest_term,
            completion_cost: output_term + reasoning_term,
        },
        total,
    )
}

/// Go `EstimateCostBreakdown`: `None` when nothing prices the
/// model.
#[must_use]
pub fn estimate_cost_breakdown(
    provider: &str,
    model: &str,
    tokens: TokenCounts,
    user: &UserPricing,
    synced: &SyncedPricing,
) -> Option<(CostBreakdown, f64)> {
    let pricing = get_pricing(provider, model, user, synced)?;
    Some(calculate_cost_breakdown(tokens, pricing))
}
