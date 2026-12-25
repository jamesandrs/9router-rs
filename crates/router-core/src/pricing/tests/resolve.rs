use super::super::tables::{MODEL_PRICING, PROVIDER_PRICING};
use super::super::*;
use super::overlay;

#[test]
fn tables_are_complete_and_sorted() {
    assert_eq!(table_counts(), (162, 239, 54));
    assert!(MODEL_PRICING.windows(2).all(|w| w[0].0 < w[1].0));
    assert!(
        PROVIDER_PRICING
            .windows(2)
            .all(|w| (w[0].0, w[0].1) < (w[1].0, w[1].1))
    );
}

#[test]
fn resolution_order_and_free() {
    let empty = UserPricing::empty();
    // Canonical exact.
    let p = get_pricing(
        "opencode",
        "claude-sonnet-4.5",
        &empty,
        &SyncedPricing::empty(),
    )
    .expect("canonical");
    assert_eq!(p.input_per_1m, 3.0);
    // Tail after vendor prefix.
    let p = get_pricing(
        "kilocode",
        "anthropic/claude-sonnet-4.5",
        &empty,
        &SyncedPricing::empty(),
    )
    .expect("tail");
    assert_eq!(p.input_per_1m, 3.0);
    // Provider table beats canonical.
    let p = get_pricing("gh", "gpt-5.3-codex", &empty, &SyncedPricing::empty()).expect("provider");
    assert_eq!(p.cache_creation_per_1m, 1.75);
    // Free namespace and known-free price at zero, priced.
    assert!(
        get_pricing("opencode", "big-pickle", &empty, &SyncedPricing::empty())
            .expect("big-pickle")
            .is_zero()
    );
    assert!(
        get_pricing(
            "opencode",
            "cline-free/claude-sonnet-4.5",
            &empty,
            &SyncedPricing::empty()
        )
        .expect("cline-free")
        .is_zero()
    );
    // Unpriced stays unpriced.
    assert!(
        get_pricing(
            "opencode",
            "no-such-model-xyz",
            &empty,
            &SyncedPricing::empty()
        )
        .is_none()
    );
    assert!(get_pricing("opencode", "", &empty, &SyncedPricing::empty()).is_none());
}

#[test]
fn pattern_order_case_and_shadowing() {
    let empty = UserPricing::empty();
    // Earlier pattern wins: *-codex-high before codex-*.
    let p = get_pricing(
        "opencode",
        "GPT-5-CODEX-HIGH",
        &empty,
        &SyncedPricing::empty(),
    )
    .expect("pattern");
    assert_eq!(p.input_per_1m, 8.0);
    // * crosses slashes.
    let p = get_pricing(
        "opencode",
        "vendor/claude-opus-9",
        &empty,
        &SyncedPricing::empty(),
    )
    .expect("slash");
    assert_eq!(p.input_per_1m, 5.0);
}

#[test]
fn suffix_stripping() {
    let empty = UserPricing::empty();
    assert!(
        get_pricing(
            "opencode",
            "claude-sonnet-4.5[1m]",
            &empty,
            &SyncedPricing::empty()
        )
        .is_some()
    );
    assert!(
        get_pricing(
            "opencode",
            " claude-sonnet-4.5 [1M] ",
            &empty,
            &SyncedPricing::empty()
        )
        .is_some()
    );
    assert!(
        get_pricing(
            "cx",
            "gpt-5.3-codex-review",
            &empty,
            &SyncedPricing::empty()
        )
        .is_some()
    );
    assert!(
        get_pricing(
            "codex",
            "gpt-5.3-codex[1m]-review",
            &empty,
            &SyncedPricing::empty()
        )
        .is_some()
    );
    // The slash / codex-auto-review exceptions only stop
    // the suffix retry; patterns may still price those ids
    // on their own (codex-* here), exactly as in Go.
    assert!(get_pricing("cx", "codex-auto-review", &empty, &SyncedPricing::empty()).is_some());
    // -free is never stripped to a paid rate via suffix,
    // though a pattern may still price the id itself.
    let p = get_pricing(
        "opencode",
        "claude-sonnet-4.5-free",
        &empty,
        &SyncedPricing::empty(),
    );
    assert!(p.is_none() || (p.expect("pattern").input_per_1m - 3.0).abs() < 1e-12);
}

#[test]
fn overlay_wins_and_normalizes() {
    let user = overlay(
        " Zen ",
        "Paid-Model",
        ModelPricing::new(2.0, 4.0, 0.0, 0.0, 0.0),
    );
    // Lane spellings all hit the same row.
    for provider in ["zen", "oc", "opencode", "OPENCODE"] {
        let p =
            get_pricing(provider, "paid-model", &user, &SyncedPricing::empty()).expect(provider);
        assert_eq!(p.input_per_1m, 2.0);
    }
    // Overlay beats the free check and canonical table.
    let user = overlay(
        "opencode",
        "big-pickle",
        ModelPricing::new(1.0, 1.0, 0.0, 0.0, 0.0),
    );
    assert_eq!(
        get_pricing("opencode", "big-pickle", &user, &SyncedPricing::empty())
            .expect("overlay free")
            .input_per_1m,
        1.0
    );
    // -cn fallback, dot/hyphen, tail.
    let user = overlay(
        "minimax",
        "MiniMax-M4",
        ModelPricing::new(9.0, 9.0, 0.0, 0.0, 0.0),
    );
    assert_eq!(
        get_pricing(
            "minimax-cn",
            "vendor/minimax-m4",
            &user,
            &SyncedPricing::empty()
        )
        .expect("cn tail")
        .input_per_1m,
        9.0
    );
    // Zero and invalid rows drop.
    assert!(overlay("opencode", "m", ModelPricing::default()).is_empty());
    assert!(overlay("opencode", "m", ModelPricing::new(-1.0, 1.0, 0.0, 0.0, 0.0)).is_empty());
    assert!(
        overlay(
            "opencode",
            "m",
            ModelPricing::new(f64::INFINITY, 1.0, 0.0, 0.0, 0.0)
        )
        .is_empty()
    );
}

#[test]
fn synced_resolution_order() {
    // Synced rows for: a canonical model, a provider-table
    // model, both free ids, and a pattern-only model.
    let synced = SyncedPricing::parse_models_dev(
        br#"{
          "opencode": {"models": {
            "claude-sonnet-4.5": {"cost": {"input": 99, "output": 99}},
            "big-pickle": {"cost": {"input": 5, "output": 5}},
            "cline-free/claude-sonnet-4.5": {"cost": {"input": 6, "output": 6}},
            "gpt-5-codex-high": {"cost": {"input": 7, "output": 7}},
            "synced-only-x": {"cost": {"input": 1.5, "output": 2.5}}
          }},
          "gh": {"models": {
            "gpt-5.3-codex": {"cost": {"input": 88, "output": 88}}
          }}
        }"#,
        0,
    )
    .expect("synced parse");
    let empty = UserPricing::empty();
    // Synced beats canonical (99, not the table's 3) and
    // patterns (7, not *-codex-high's 8).
    assert_eq!(
        get_pricing("opencode", "claude-sonnet-4.5", &empty, &synced)
            .expect("synced canonical")
            .input_per_1m,
        99.0
    );
    assert_eq!(
        get_pricing("opencode", "gpt-5-codex-high", &empty, &synced)
            .expect("synced pattern")
            .input_per_1m,
        7.0
    );
    // Provider table beats synced (gh row, not 88).
    assert_eq!(
        get_pricing("gh", "gpt-5.3-codex", &empty, &synced)
            .expect("provider beats synced")
            .cache_creation_per_1m,
        1.75
    );
    // Free beats synced: the deliberate Go divergence.
    // big-pickle and cline-free/<paid> stay zero even
    // with a paid synced row under the same base.
    assert!(
        get_pricing("opencode", "big-pickle", &empty, &synced)
            .expect("big-pickle free")
            .is_zero()
    );
    assert!(
        get_pricing("opencode", "cline-free/claude-sonnet-4.5", &empty, &synced)
            .expect("cline-free free")
            .is_zero()
    );
    // Overlay beats synced.
    let user = overlay(
        "opencode",
        "synced-only-x",
        ModelPricing::new(3.0, 4.0, 0.0, 0.0, 0.0),
    );
    assert_eq!(
        get_pricing("opencode", "synced-only-x", &user, &synced)
            .expect("overlay beats synced")
            .input_per_1m,
        3.0
    );
    // Synced-only model prices; suffix retry reruns the
    // chain into the synced layer; miss falls through.
    assert_eq!(
        get_pricing("oc", "synced-only-x", &empty, &synced)
            .expect("synced only")
            .input_per_1m,
        1.5
    );
    assert_eq!(
        get_pricing("opencode", "synced-only-x[1m]", &empty, &synced)
            .expect("suffix retry synced")
            .input_per_1m,
        1.5
    );
    assert!(get_pricing("opencode", "no-such-model-xyz", &empty, &synced).is_none());
    // Seed carries the snapshot into the estimate.
    let seed = PricingSeed::new(
        "zen",
        "synced-only-x",
        UserPricing::empty(),
        std::sync::Arc::new(synced),
    );
    let (_, total) = seed
        .estimate(TokenCounts {
            prompt_tokens: 1_000_000,
            completion_tokens: 1_000_000,
            ..TokenCounts::default()
        })
        .expect("seed estimate");
    assert!((total - 4.0).abs() < 1e-12);
}
