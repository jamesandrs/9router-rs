use super::super::*;

#[test]
fn cost_formula_terms_and_fallbacks() {
    let pricing = ModelPricing::new(3.0, 15.0, 0.3, 0.0, 3.75);
    let tokens = TokenCounts {
        prompt_tokens: 1_000_000,
        completion_tokens: 100_000,
        cached_tokens: 400_000,
        cache_creation_tokens: 100_000,
        cache_creation_1h_tokens: 25_000,
        reasoning_tokens: 10_000,
    };
    let (breakdown, total) = calculate_cost_breakdown(tokens, pricing);
    // input 500k*3 + cached 400k*0.3 + write1h 25k*3.75*1.6
    // + writeRest 75k*3.75, all /1M.
    let prompt = 1.5 + 0.12 + 0.15 + 0.28125;
    // output 100k*15 + reasoning 10k*15 (fallback) /1M.
    let completion = 1.5 + 0.15;
    assert!((breakdown.prompt_cost - prompt).abs() < 1e-12);
    assert!((breakdown.completion_cost - completion).abs() < 1e-12);
    assert!((total - (prompt + completion)).abs() < 1e-12);
    // Cached+creation beyond prompt clamps non-cached to 0;
    // 1h subset clamps to total creation.
    let tokens = TokenCounts {
        prompt_tokens: 100,
        completion_tokens: 0,
        cached_tokens: 90,
        cache_creation_tokens: 50,
        cache_creation_1h_tokens: 500,
        reasoning_tokens: 0,
    };
    let (_, total) = calculate_cost_breakdown(tokens, pricing);
    let expected = 90.0 / 1e6 * 0.3 + 50.0 / 1e6 * 3.75 * 8.0 / 5.0;
    assert!((total - expected).abs() < 1e-15);
}

#[test]
fn long_context_threshold_boundary() {
    let empty = UserPricing::empty();
    let pricing =
        get_pricing("opencode", "gpt-6-sol", &empty, &SyncedPricing::empty()).expect("tiered");
    let at = TokenCounts {
        prompt_tokens: 272_000,
        ..TokenCounts::default()
    };
    let over = TokenCounts {
        prompt_tokens: 272_001,
        ..TokenCounts::default()
    };
    let (_, total_at) = calculate_cost_breakdown(at, pricing);
    let (_, total_over) = calculate_cost_breakdown(over, pricing);
    assert!((total_at - 272_000.0 / 1e6 * 2.0).abs() < 1e-12);
    assert!((total_over - 272_001.0 / 1e6 * 4.0).abs() < 1e-12);
}
