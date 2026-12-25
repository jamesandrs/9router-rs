use super::super::*;

#[test]
fn openrouter_format_and_free_zero() {
    let empty = UserPricing::empty();
    let p = build_openrouter_pricing(
        "anthropic",
        "claude-sonnet-4.5",
        &empty,
        &SyncedPricing::empty(),
    )
    .expect("priced");
    assert_eq!(p.prompt, "0.000003");
    assert_eq!(p.completion, "0.000015");
    assert_eq!(p.input_cache_read.as_deref(), Some("0.0000003"));
    assert_eq!(p.input, 3.0);
    assert_eq!(p.cached, Some(0.3));
    let free = build_openrouter_pricing("opencode", "iceman-free", &empty, &SyncedPricing::empty())
        .expect("free");
    assert_eq!(free.prompt, "0");
    assert_eq!(free.input, 0.0);
    assert!(
        build_openrouter_pricing(
            "opencode",
            "no-such-model-xyz",
            &empty,
            &SyncedPricing::empty()
        )
        .is_none()
    );
    assert_eq!(format_per_token_price(0.0), "0");
    assert_eq!(format_per_token_price(1.25), "0.00000125");
    assert_eq!(format_per_token_price(0.0028), "0.0000000028");
}
