use super::super::*;
use super::synced;

#[test]
fn lane_keying_gap_is_exact() {
    // Consequence stated in doctor/docs: Zen lane prices
    // via opencode canonicalization; Kilo lane
    // (kc/kilocode) never reaches models.dev kilo rows.
    let parsed = synced(
        r#"{"opencode":{"models":{"zen-x":{"cost":{"input":1,"output":2}}}},
            "kilo":{"models":{"kilo-x":{"cost":{"input":3,"output":4}}}}}"#,
    );
    for provider in ["opencode", "oc", "opencode-acp"] {
        assert!(parsed.lookup(provider, "zen-x").is_some(), "{provider}");
    }
    assert!(parsed.lookup("zen", "zen-x").is_none(), "direct zen misses");
    for provider in ["kilocode", "kc"] {
        assert!(parsed.lookup(provider, "kilo-x").is_none(), "{provider}");
    }
    for provider in ["kilo", "kilo-gateway", "kgw"] {
        assert!(parsed.lookup(provider, "kilo-x").is_some(), "{provider}");
    }
}

#[test]
fn rfc3339_round_trip() {
    assert_eq!(format_rfc3339_ms(0), "1970-01-01T00:00:00Z");
    assert_eq!(
        parse_rfc3339_ms("2026-01-01T00:00:00Z"),
        Some(1_767_225_600_000)
    );
    assert_eq!(
        parse_rfc3339_ms("2026-01-01T07:00:00.500+07:00"),
        Some(1_767_225_600_500)
    );
    assert_eq!(parse_rfc3339_ms("2026-02-31T00:00:00Z"), None);
}
