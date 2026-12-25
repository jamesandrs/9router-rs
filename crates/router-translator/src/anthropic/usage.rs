use crate::json::value::Value;
use crate::responses::{coalesce, get, mem, obj};
use router_core::pricing::PricingSeed;
use router_core::pricing::TokenCounts;

/// Go `GetCachedTokens`: flat `cached_tokens` wins when
/// positive, else nested `prompt_tokens_details.cached_tokens`
/// when positive, else zero.
fn cached_tokens(usage: &Value) -> i64 {
    let int = |v: Value| crate::responses::go_int64(v.as_f64().unwrap_or(0.0));
    let flat = int(get(usage, "cached_tokens"));
    if flat > 0 {
        return flat;
    }
    let nested = int(get(&get(usage, "prompt_tokens_details"), "cached_tokens"));
    if nested > 0 { nested } else { 0 }
}

/// Pricing token counts from a chat usage object (Go
/// `OpenAIUsage.PricingTokens`): prompt/completion, cached via
/// [`cached_tokens`], flat cache-creation and its 1-hour share,
/// reasoning from `completion_tokens_details` only.
fn pricing_tokens(usage: &Value) -> TokenCounts {
    let int = |v: Value| crate::responses::go_int64(v.as_f64().unwrap_or(0.0));
    TokenCounts {
        prompt_tokens: int(get(usage, "prompt_tokens")),
        completion_tokens: int(get(usage, "completion_tokens")),
        cached_tokens: cached_tokens(usage),
        cache_creation_tokens: int(get(usage, "cache_creation_input_tokens")),
        cache_creation_1h_tokens: int(get(usage, "cache_creation_1h_input_tokens")),
        reasoning_tokens: int(get(
            &get(usage, "completion_tokens_details"),
            "reasoning_tokens",
        )),
    }
}

/// Go `StampCost` wire members: `cost` plus `cost_details`
/// with each zero side omitted (`omitempty`). Empty when the
/// seed is unset, nothing prices the model, or the total is
/// exactly zero — an invented zero is worse than an absent
/// field. Shared by the non-stream message and the stream
/// terminal so both read one calculation.
pub(crate) fn cost_members(seed: &PricingSeed, tokens: TokenCounts) -> Vec<(String, Value)> {
    let Some((breakdown, total)) = seed.estimate(tokens) else {
        return Vec::new();
    };
    if total == 0.0 || !total.is_finite() {
        return Vec::new();
    }
    let mut details = Vec::new();
    if breakdown.prompt_cost != 0.0 {
        details.push(mem(
            "upstream_inference_prompt_cost",
            Value::float(breakdown.prompt_cost),
        ));
    }
    if breakdown.completion_cost != 0.0 {
        details.push(mem(
            "upstream_inference_completions_cost",
            Value::float(breakdown.completion_cost),
        ));
    }
    vec![
        mem("cost", Value::float(total)),
        mem("cost_details", obj(details)),
    ]
}

/// Go usage split: cached tokens move out of `input_tokens`
/// into `cache_read_input_tokens` (Claude Code sums them;
/// leaving them in double-counts), creation preserved, then
/// the priced cost stamp when the seed prices the turn.
pub(super) fn anthropic_usage(usage: &Value, seed: &PricingSeed) -> Value {
    let tokens = pricing_tokens(usage);
    let input = (tokens.prompt_tokens - tokens.cached_tokens).max(0);
    let mut members = vec![
        mem("input_tokens", Value::from(input)),
        mem(
            "output_tokens",
            coalesce(get(usage, "completion_tokens"), Value::from(0_i64)),
        ),
    ];
    if tokens.cached_tokens > 0 {
        members.push(mem(
            "cache_read_input_tokens",
            Value::from(tokens.cached_tokens),
        ));
    }
    if tokens.cache_creation_tokens > 0 {
        members.push(mem(
            "cache_creation_input_tokens",
            Value::from(tokens.cache_creation_tokens),
        ));
    }
    members.extend(cost_members(seed, tokens));
    obj(members)
}
