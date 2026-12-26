use super::super::*;
use super::synced;

#[test]
fn cache_round_trip_and_epoch_ms() {
    let cache = CatalogCache {
        synced: synced(
            r#"{"anthropic": {"models": {"claude-x": {"cost": {"input": 0, "output": 2}}}}}"#,
        ),
        etag: Some("\"abc\"".to_string()),
        last_error: String::new(),
        ..CatalogCache::default()
    };
    let text = cache.to_cache_json();
    assert!(text.contains("\"models\": {}"), "{text}");
    assert!(
        text.contains("\"input\": 0"),
        "explicit zero emitted: {text}"
    );
    let back = CatalogCache::parse_cache(text.as_bytes()).expect("round trip");
    assert_eq!(back.etag.as_deref(), Some("\"abc\""));
    assert_eq!(back.synced.synced_at_ms, Some(1_767_225_600_000));
    assert_eq!(
        back.synced
            .lookup("claude", "claude-x")
            .expect("row")
            .output_per_1m,
        2.0
    );
    // JS epoch-ms syncedAt + bare key + bad row counted.
    let js = CatalogCache::parse_cache(
        br#"{"v":1,"etag":"e","syncedAt":1767225600000,"models":{},"providers":{},
             "prices":{"bare-x":{"input":1,"output":2},"p:neg":{"input":-1,"output":2},
                       "p:half":{"input":1}}}"#,
    )
    .expect("js cache");
    assert_eq!(js.synced.synced_at_ms, Some(1_767_225_600_000));
    assert_eq!(js.synced.malformed, 2);
    assert!(js.synced.lookup("any", "bare-x").is_some());
    assert!(CatalogCache::parse_cache(b"garbage").is_err());
    assert!(CatalogCache::parse_cache(br#"{"prices":42}"#).is_err());
}

#[test]
fn foreign_sections_preserved_verbatim() {
    // A Go/JS-written cache carries modalities/limits in
    // models/providers; a pricing-only rewrite must not
    // clobber them with empty maps.
    let foreign = br#"{"syncedAt":"2026-01-01T00:00:00Z",
      "models":{"claude-x":{"modalities":{"input":["text","image"]},"limit":{"context":200000}}},
      "providers":{"anthropic":{"name":"Anthropic","api":"https://api.anthropic.com"}},
      "prices":{"anthropic:claude-x":{"input":3,"output":15}}}"#;
    let cache = CatalogCache::parse_cache(foreign).expect("foreign cache");
    let text = cache.to_cache_json();
    assert!(
        text.contains(r#""models": {"claude-x":{"modalities":{"input":["text","image"]},"limit":{"context":200000}}}"#),
        "{text}"
    );
    assert!(
        text.contains(
            r#""providers": {"anthropic":{"name":"Anthropic","api":"https://api.anthropic.com"}}"#
        ),
        "{text}"
    );
    let back = CatalogCache::parse_cache(text.as_bytes()).expect("round trip");
    assert_eq!(back.models, cache.models);
    assert_eq!(back.providers, cache.providers);
    assert_eq!(
        back.synced
            .lookup("anthropic", "claude-x")
            .expect("row")
            .input_per_1m,
        3.0
    );
}

#[test]
fn modalities_limits_parse_and_lookup() {
    let parsed = synced(
        r#"{
          "anthropic": {"models": {
            "claude-x": {"modalities": {"input": ["text", "image", "pdf"]},
                         "limit": {"context": 200000, "output": 8192},
                         "cost": {"input": 3, "output": 15}},
            "text-x": {"modalities": {"input": ["text"]},
                       "limit": {"context": 0, "output": 0}}
          }},
          "kilo": {"models": {
            "kilo-x": {"modalities": {"input": ["audio", "video"]},
                       "limit": {"context": 262144, "output": 32768}}
          }},
          "opencode": {"models": {
            "vendor/zen-x:free": {"modalities": {"input": ["image"]},
                                  "limit": {"context": 128000}}
          }}
        }"#,
    );
    assert_eq!(parsed.malformed, 0);
    for provider in ["anthropic", "claude", "cc", "ant"] {
        let m = parsed
            .lookup_modalities(provider, "claude-x")
            .expect(provider);
        assert!(m.vision() && m.pdf() && !m.audio_input() && !m.video_input());
        let l = parsed
            .lookup_limits(provider, "vendor/claude-x:free")
            .expect(provider);
        assert_eq!((l.context_window, l.max_output), (200_000, 8_192));
    }
    // Text-only declaration stores nothing (Go).
    assert!(parsed.lookup_modalities("anthropic", "text-x").is_none());
    assert!(parsed.lookup_limits("anthropic", "text-x").is_none());
    // Kilo keying gap is exact for modalities/limits too:
    // kc/kilocode never reach models.dev kilo rows.
    for provider in ["kilocode", "kc"] {
        assert!(
            parsed.lookup_modalities(provider, "kilo-x").is_none(),
            "{provider}"
        );
        assert!(
            parsed.lookup_limits(provider, "kilo-x").is_none(),
            "{provider}"
        );
    }
    for provider in ["kilo", "kilo-gateway", "kgw"] {
        let m = parsed
            .lookup_modalities(provider, "kilo-x")
            .expect(provider);
        assert!(m.audio_input() && m.video_input());
        assert_eq!(
            parsed
                .lookup_limits(provider, "kilo-x")
                .expect(provider)
                .context_window,
            262_144
        );
    }
    // Zen lane via opencode canonicalization; direct zen misses.
    assert!(
        parsed
            .lookup_modalities("oc", "zen-x")
            .expect("oc")
            .vision()
    );
    assert_eq!(
        parsed
            .lookup_limits("opencode", "zen-x")
            .expect("oc")
            .max_output,
        0
    );
    assert!(parsed.lookup_modalities("zen", "zen-x").is_none());
    assert!(parsed.lookup_limits("zen", "zen-x").is_none());
}

#[test]
fn modalities_limits_malformed_aspects_drop_and_count() {
    let parsed = synced(
        r#"{"p": {"models": {
          "bad-mod": {"modalities": {"input": "image"},
                      "limit": {"context": 1000, "output": 10},
                      "cost": {"input": 1, "output": 2}},
          "bad-limit": {"modalities": {"input": ["image"]},
                        "limit": {"context": 1.5, "output": 10}},
          "neg-ctx": {"limit": {"context": -5, "output": 1024}}
        }}}"#,
    );
    // Each bad aspect drops alone; the rest still lands.
    assert!(parsed.lookup_modalities("p", "bad-mod").is_none());
    assert_eq!(
        parsed
            .lookup_limits("p", "bad-mod")
            .expect("limit")
            .context_window,
        1000
    );
    assert!(parsed.lookup("p", "bad-mod").is_some());
    assert!(
        parsed
            .lookup_modalities("p", "bad-limit")
            .expect("mod")
            .vision()
    );
    assert!(parsed.lookup_limits("p", "bad-limit").is_none());
    // Go stores a negative side verbatim when the other
    // side is positive; only positive sides fill gaps.
    let neg = parsed.lookup_limits("p", "neg-ctx").expect("neg");
    assert_eq!((neg.context_window, neg.max_output), (-5, 1024));
    assert_eq!(parsed.malformed, 2);
}

#[test]
fn minimax_limits_never_lent() {
    let parsed = synced(
        r#"{"zai": {"models": {"glm-5": {"limit": {"context": 9999, "output": 999}}}},
            "minimax": {"models": {"own-x": {"limit": {"context": 1000, "output": 100}}}}}"#,
    );
    assert!(parsed.lookup_limits("minimax", "glm-5").is_none());
    assert_eq!(
        parsed
            .lookup_limits("minimax", "own-x")
            .expect("own")
            .context_window,
        1000
    );
    assert_eq!(
        parsed
            .lookup_limits("glm", "glm-5")
            .expect("glm")
            .context_window,
        9999
    );
}

#[test]
fn cache_typed_sections_round_trip() {
    let cache = CatalogCache {
        synced: synced(
            r#"{"anthropic": {"models": {"claude-x": {
                "modalities": {"input": ["image"]},
                "limit": {"context": 200000, "output": 8192},
                "cost": {"input": 3, "output": 15}}}}}"#,
        ),
        ..CatalogCache::default()
    };
    let text = cache.to_cache_json();
    assert!(text.contains("\"vision\": true"), "{text}");
    assert!(text.contains("\"contextWindow\": 200000"), "{text}");
    let back = CatalogCache::parse_cache(text.as_bytes()).expect("round trip");
    assert_eq!(back.synced.modalities, cache.synced.modalities);
    assert_eq!(back.synced.limits, cache.synced.limits);
    assert_eq!(back.synced.malformed, 0);
    // Bare modality key + all-false row from a foreign
    // writer still resolve (Go load keeps both).
    let foreign = CatalogCache::parse_cache(
        br#"{"models":{"bare-x":{"vision":false,"pdf":false,"audioInput":true,"videoInput":false}},
             "providers":{"kilo":{"kilo-x":{"contextWindow":262144}}},"prices":{}}"#,
    )
    .expect("foreign typed");
    assert!(
        foreign
            .synced
            .lookup_modalities("any", "bare-x")
            .expect("bare")
            .audio_input()
    );
    assert_eq!(
        foreign
            .synced
            .lookup_limits("kilo", "kilo-x")
            .expect("kilo")
            .max_output,
        0
    );
}

#[test]
fn schema_resync_detection_matrix() {
    // Pre-schema pricing-only cache: prices, empty
    // sections, persisted ETag, no stamp.
    let pre = CatalogCache::parse_cache(
        br#"{"etag":"\"v1\"","syncedAt":"2026-01-01T00:00:00Z","models":{},"providers":{},
             "prices":{"opencode:x":{"input":1,"output":2}}}"#,
    )
    .expect("pre-schema");
    assert!(pre.needs_schema_resync());
    assert_eq!(pre.schema_version, None);
    // Healed stamp round-trips and clears detection
    // even with pricing-only content.
    let healed = CatalogCache {
        schema_version: Some(CatalogCache::CURRENT_SCHEMA_VERSION),
        ..pre.clone()
    };
    let back = CatalogCache::parse_cache(healed.to_cache_json().as_bytes()).expect("healed");
    assert_eq!(
        back.schema_version,
        Some(CatalogCache::CURRENT_SCHEMA_VERSION)
    );
    assert!(!back.needs_schema_resync());
    // Populated foreign sections are current by content.
    let foreign = CatalogCache::parse_cache(
        br#"{"models":{"bare-x":{"vision":true}},"providers":{},
             "prices":{"opencode:x":{"input":1,"output":2}}}"#,
    )
    .expect("foreign");
    assert!(!foreign.needs_schema_resync());
    // Raw-preserved foreign sections exempt too.
    let raw_foreign = CatalogCache::parse_cache(
        br#"{"models":{"x":{"limit":{"context":128000}}},"providers":{"p":{"name":"P"}},
             "prices":{"opencode:x":{"input":1,"output":2}}}"#,
    )
    .expect("raw foreign");
    assert!(!raw_foreign.needs_schema_resync());
    // Empty cache takes the normal first sync.
    assert!(!CatalogCache::default().needs_schema_resync());
    // Bad stamp counts malformed and still detects.
    let bad = CatalogCache::parse_cache(
        br#"{"schemaVersion":"two","models":{},"providers":{},
             "prices":{"opencode:x":{"input":1,"output":2}}}"#,
    )
    .expect("bad stamp");
    assert_eq!(bad.schema_version, None);
    assert_eq!(bad.synced.malformed, 1);
    assert!(bad.needs_schema_resync());
}
