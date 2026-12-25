use super::super::*;
use super::synced;

#[test]
fn parse_keys_aliases_and_zero() {
    let parsed = synced(
        r#"{
          "anthropic": {"models": {
            "claude-x": {"cost": {"input": 3, "output": 15, "cache_read": 0.3, "cache_write": 3.75}},
            "free-x": {"cost": {"input": 0, "output": 0}}
          }},
          "opencode": {"models": {
            "vendor/paid-x:free": {"cost": {"input": 1, "output": 2}}
          }}
        }"#,
    );
    // anthropic expands to claude/cc/ant spellings;
    // opencode to oc + the bridge/acp locals.
    for provider in ["anthropic", "claude", "cc", "ant"] {
        let p = parsed.lookup(provider, "claude-x").expect(provider);
        assert_eq!(p.input_per_1m, 3.0);
        assert_eq!(p.cached_per_1m, 0.3);
        assert_eq!(p.cache_creation_per_1m, 3.75);
    }
    assert!(
        parsed
            .lookup("anthropic", "free-x")
            .expect("zero")
            .is_zero()
    );
    // Base strips first segment + :suffix at write time.
    for provider in ["opencode", "oc", "opencode-acp"] {
        assert_eq!(
            parsed
                .lookup(provider, "paid-x")
                .expect(provider)
                .input_per_1m,
            1.0
        );
    }
    assert_eq!(parsed.malformed, 0);
}

#[test]
fn parse_drops_and_counts_bad_rows() {
    let parsed = synced(
        r#"{"p": {"models": {
          "ok": {"cost": {"input": 1, "output": 2}},
          "no-output": {"cost": {"input": 1}},
          "negative": {"cost": {"input": -1, "output": 2}},
          "text": {"cost": {"input": "1", "output": 2}},
          "no-cost": {},
          "null-cost": {"cost": null},
          "bad-tier-rate": {"cost": {"input": 1, "output": 2,
            "tiers": [{"input": -5, "output": 9, "tier": {"type": "context", "size": 100}}]}}
        }},
        "broken": 42}"#,
    );
    assert!(parsed.lookup("p", "ok").is_some());
    for model in ["no-output", "negative", "text", "no-cost", "bad-tier-rate"] {
        assert!(parsed.lookup("p", model).is_none(), "{model}");
    }
    // no-output + negative + text + bad-tier + broken
    // provider; no-cost/null-cost are not malformed.
    assert_eq!(parsed.malformed, 5);
    assert!(SyncedPricing::parse_models_dev(b"{nope", 0).is_err());
    assert!(SyncedPricing::parse_models_dev(b"[1]", 0).is_err());
}

#[test]
fn parse_tier_first_context_and_dedupe() {
    let parsed = synced(
        r#"{"p": {"models": {
          "a/m": {"cost": {"input": 1, "output": 2, "tiers": [
            {"input": 9, "output": 9, "tier": {"type": "other", "size": 10}},
            {"input": 8, "output": 8, "tier": {"type": "context", "size": 0}},
            {"input": 4, "output": 5, "cache_read": 0.4, "tier": {"type": "context", "size": 272000}},
            {"input": 6, "output": 7, "tier": {"type": "context", "size": 500000}}
          ]}},
          "b/m": {"cost": {"input": 99, "output": 99}}
        }}}"#,
    );
    let p = parsed.lookup("p", "m").expect("tiered");
    assert_eq!(p.input_per_1m, 1.0, "first-seen dedupe wins");
    let tier = p.long_context.expect("tier");
    assert_eq!(tier.threshold, 272_000);
    assert_eq!(tier.input_per_1m, 4.0);
    assert_eq!(tier.cached_per_1m, 0.4);
}

#[test]
fn lookup_candidates_and_bare_key() {
    let mut parsed = SyncedPricing::empty();
    let row = SyncedPrice {
        input: Some(7.0),
        output: Some(8.0),
        ..SyncedPrice::default()
    };
    parsed.prices.insert("p:b/c".to_string(), row);
    parsed.prices.insert("bare-x".to_string(), row);
    // base of a/b/c is b/c (first segment stripped).
    assert!(parsed.lookup("p", "a/b/c").is_some());
    assert!(parsed.lookup("p", "a/b/c:free").is_some());
    assert!(parsed.lookup("other", "bare-x").is_some());
    assert!(parsed.lookup("p", "").is_none());
    assert_eq!(catalog_base_id("Vendor/Model:X"), "model");
    assert_eq!(catalog_base_id("a/b/c"), "b/c");
}
