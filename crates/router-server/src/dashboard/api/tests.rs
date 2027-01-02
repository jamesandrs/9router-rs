//! Dashboard API view tests (moved verbatim from `api.rs`).

use super::*;
use router_core::config_store::Combo;
use router_core::config_store::{Plugin, PluginsConfig};
use serde_json::{Map, Value, json};

fn plugins() -> PluginsConfig {
    let plugin = |enabled: bool, level: &str| Plugin {
        enabled,
        level: level.to_string(),
    };
    PluginsConfig {
        rtk: plugin(true, "lite"),
        caveman: plugin(true, "ultracave"),
        ponytail: plugin(false, "full"),
        adhd: plugin(true, "full"),
        mr_clean: plugin(true, "full"),
    }
}

fn raw(value: &Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

#[test]
fn settings_view_rtk_default_false_matches_effective() {
    // T1b device anomaly: fresh settings must read
    // rtkEnabled false, matching doctor/effective
    // default-off (UI defaults fixed to false likewise).
    let view = settings_view(
        &Map::new(),
        &router_core::config_store::normalize_plugins(None),
        &crate::auth::Snapshot {
            state: crate::auth::SetupState::Off,
            fresh: false,
            has_password: false,
            password_changed: true,
            totp: crate::auth::TotpState::Disarmed,
        },
        false,
    );
    assert_eq!(view["rtkEnabled"], json!(false));
    assert_eq!(view["guardrailsEnabled"], json!(false));
}

#[test]
fn settings_overlay_strips_secrets_and_round_trips_unknown() {
    let view = settings_view(
        &raw(&json!({
            "password": "hash",
            "oidcClientSecret": "s1",
            "webhookSecret": "s2",
            "ssoLastTestOk": true,
            "kiloApiKey": "s3",
            "mitmSudoEncrypted": "synthetic-mitm",
            "authToken": "synthetic-auth",
            "nested": { "apiKey": "synthetic-nested", "keep": 1 },
            "providerOverrides": { "kilocode": { "headers": {
                "x-api-key": "synthetic-override", "X-Custom": "1" } } },
            "localUpstreams": [{ "name": "x", "apiKey": "s4" }],
            "requireLogin": true,
            "customField": { "nested": [1, 2] },
            "navVisibility": { "hidden": ["Quota", "settings",
                "quota", "bad id!"], "order": ["settings", "quota"] },
            "displayCurrency": { "code": "idr",
                "rates": { "IDR": 16400.0, "bad": -1 },
                "showBoth": true,
                "updatedAt": "2026-12-22T00:00:00Z" },
            "appName": "  My Router  ",
            "appLogoUrl": "http://insecure.example/logo.png",
        })),
        &plugins(),
        &crate::auth::Snapshot {
            state: crate::auth::SetupState::Off,
            fresh: false,
            has_password: false,
            password_changed: true,
            totp: crate::auth::TotpState::Disarmed,
        },
        false,
    );
    let text = view.to_string();
    for secret in [
        "hash",
        "s1",
        "s2",
        "s3",
        "s4",
        "localUpstreams",
        "synthetic-mitm",
        "synthetic-auth",
        "synthetic-nested",
        "synthetic-override",
    ] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
    assert_eq!(view["customField"], json!({ "nested": [1, 2] }));
    assert_eq!(view["nested"], json!({ "keep": 1 }));
    assert!(text.contains("X-Custom"));
    assert_eq!(view["rtkEnabled"], json!(true));
    assert_eq!(view["rtkIntensity"], json!("standard")); // deprecated compat (R6)
    assert_eq!(view["cavemanEnabled"], json!(true));
    assert_eq!(view["cavemanLevel"], json!("ultracave"));
    assert_eq!(view["ponytailEnabled"], json!(false));
    assert_eq!(view["ponytailLevel"], json!("full"));
    assert_eq!(view["adhdEnabled"], json!(true));
    assert_eq!(view["mrCleanEnabled"], json!(true));
    assert_eq!(view["requireApiKey"], json!(false));
    assert_eq!(view["requireLogin"], json!(false));
    assert_eq!(view["hasPassword"], json!(false));
    assert_eq!(
        view["navVisibility"],
        json!({ "hidden": ["quota"], "order": ["settings", "quota"] })
    );
    assert_eq!(
        view["displayCurrency"],
        json!({
            "code": "IDR",
            "rates": { "IDR": 16400 },
            "showBoth": true,
            "updatedAt": "2026-12-22T00:00:00Z",
        })
    );
    assert_eq!(view["appName"], json!("My Router"));
    assert!(view.get("appLogoUrl").is_none());
}

#[test]
fn settings_view_strips_folded_secret_variants() {
    let view = settings_view(
        &raw(&json!({
            "KiloApiKey": "folded-kilo",
            "LocalUpstreams": [{ "name": "x", "ApiKey": "folded-local" }],
            "Password": "folded-hash",
            "OidcClientSecret": "folded-oidc",
            "WebhookSecret": "folded-webhook",
            "RequireLogin": true,
            "nested": { "ApiKey": "folded-nested", "keep": 1 },
            "theme": "dark",
        })),
        &plugins(),
        &crate::auth::Snapshot {
            state: crate::auth::SetupState::Off,
            fresh: false,
            has_password: false,
            password_changed: true,
            totp: crate::auth::TotpState::Disarmed,
        },
        false,
    );
    let text = view.to_string();
    for secret in [
        "folded-kilo",
        "folded-local",
        "folded-hash",
        "folded-oidc",
        "folded-webhook",
        "folded-nested",
        "KiloApiKey",
        "LocalUpstreams",
    ] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
    assert_eq!(view["theme"], json!("dark"));
    assert_eq!(view["nested"], json!({ "keep": 1 }));
    // Overlay auth state is the only requireLogin.
    assert_eq!(view["requireLogin"], json!(false));
}

#[test]
fn settings_fresh_is_overlay_only() {
    let view = settings_view(
        &Map::new(),
        &plugins(),
        &crate::auth::Snapshot {
            state: crate::auth::SetupState::On,
            fresh: false,
            has_password: true,
            password_changed: true,
            totp: crate::auth::TotpState::Disarmed,
        },
        true,
    );
    assert_eq!(view["requireLogin"], json!(true));
    assert_eq!(view["requireApiKey"], json!(true));
    assert_eq!(view["hasPassword"], json!(true));
    assert!(view.get("navVisibility").is_none());
    assert!(view.get("displayCurrency").is_none());
}

#[test]
fn connections_shape_and_no_key_material() {
    let zen = vec!["big-pickle".to_string(), "mimo-free".to_string()];
    let view = connections_view(&zen, &[], 1_700_000_000_000);
    let rows = view.as_array().expect("array");
    assert_eq!(rows.len(), 2);
    let first = &rows[0];
    assert_eq!(first["id"], json!("opencode"));
    assert_eq!(first["provider"], json!("opencode"));
    assert_eq!(first["authType"], json!("none"));
    assert_eq!(first["name"], json!("OpenCode Free"));
    assert_eq!(first["displayName"], json!("OpenCode Free"));
    assert_eq!(first["priority"], json!(1));
    assert_eq!(first["isActive"], json!(1));
    assert_eq!(first["createdAt"], json!(""));
    assert_eq!(
        first["providerSpecificData"]["enabledModels"],
        json!(["big-pickle", "mimo-free"])
    );
    assert_eq!(first["expiryStatus"], json!("unknown"));
    assert_eq!(first["mediaEnabled"], json!(true));
    assert_eq!(first["isMediaActive"], json!(true));
    assert_eq!(first["effectiveStatus"], json!("active"));
    assert_eq!(first["isEffectivelyActive"], json!(true));
    assert_eq!(first["statusVariant"], json!("success"));
    assert!(first.get("apiKeyMasked").is_none());
    let second = &rows[1];
    assert_eq!(second["id"], json!("kilocode"));
    assert_eq!(second["priority"], json!(2));
    assert_eq!(second["providerSpecificData"]["enabledModels"], json!([]));
    assert!(!view.to_string().contains("apiKey"));
}

#[test]
fn sanitize_masks_secret_and_filters_data() {
    let conn = ConnectionInput {
        id: "c1".to_string(),
        provider: "opencode".to_string(),
        auth_type: "apikey".to_string(),
        name: Some("n".to_string()),
        email: None,
        priority: None,
        is_active: 1,
        created_at: String::new(),
        updated_at: String::new(),
        data: json!({
            "apiKey": "sk-1234567890abcdef",
            "refreshToken": "never",
            "testStatus": "unavailable",
            "lastError": { "message": "quota exceeded", "model": "m1" },
            "providerSpecificData": { "enabledModels": ["a"], "secretField": "never" },
        }),
        expires_at: None,
        expiry_type: String::new(),
        alert_days: None,
        last_checked: None,
        note: None,
    };
    let view = sanitize_connection(&conn, 1_700_000_000_000);
    let text = view.to_string();
    assert!(!text.contains("never"), "{text}");
    assert!(!text.contains("sk-1234567890abcdef"), "{text}");
    assert_eq!(view["apiKeyMasked"], json!("sk-123•••••••••cdef"));
    assert_eq!(view["lastError"], json!("quota exceeded"));
    assert_eq!(view["lastErrorModel"], json!("m1"));
    assert_eq!(view["effectiveStatus"], json!("quota_exhausted"));
    assert_eq!(view["statusVariant"], json!("error"));
    assert_eq!(
        view["providerSpecificData"],
        json!({ "enabledModels": ["a"] })
    );
}

fn assert_buddy_auth(auth: &[Value]) {
    assert_eq!(auth[5]["id"], json!("workbuddy"));
    assert_eq!(auth[5]["modelPrefix"], json!("wb"));
    assert_eq!(auth[5]["authModes"], json!(["oauth"]));
    assert_eq!(auth[6]["id"], json!("codebuddy-cn"));
    assert_eq!(auth[6]["modelPrefix"], json!("cbcn"));
    assert_eq!(auth[6]["authModes"], json!(["oauth", "apikey"]));
    assert_eq!(auth[6]["name"], json!("CodeBuddy CN"));
    assert_eq!(auth[7]["id"], json!("codebuddy-intl"));
    assert_eq!(auth[7]["name"], json!("CodeBuddy Intl"));
    assert_eq!(auth[7]["modelPrefix"], json!("cbai"));
    assert_eq!(auth[7]["authModes"], json!(["oauth", "apikey"]));
}

fn assert_ovh_free(providers: &[Value]) {
    // OVHcloud AI: Free, optional API key (anonymous
    // without), connect
    // card shows (no noAuth flag), ovh/ prefix.
    assert_eq!(providers[3]["id"], json!("ovh"));
    assert_eq!(providers[3]["name"], json!("OVHcloud AI"));
    assert_eq!(providers[3]["category"], json!("free"));
    assert_eq!(providers[3]["modelPrefix"], json!("ovh"));
    assert_eq!(providers[3]["authType"], json!("apikey"));
    assert_eq!(providers[3]["apiKeyOptional"], json!(true));
    assert!(providers[3].get("noAuth").is_none());
    let notice = providers[3]["notice"]["text"].as_str().expect("ovh notice");
    assert!(notice.contains("optional"), "{notice}");
    assert!(notice.contains("anonymous"), "{notice}");
    assert!(notice.contains("rate limit"), "{notice}");
    assert!(notice.contains("never through Warp"), "{notice}");
}

fn assert_catalog_apikey(sections: &[Value]) {
    // Built-in API-key providers (gemini, tokenharbor,
    // cf, glm, ollama, openai, anthropic, openrouter).
    assert_eq!(sections[1]["key"], json!("apikey"));
    assert_eq!(sections[1]["count"], json!(8));
    let apikey = sections[1]["providers"].as_array().expect("apikey");
    assert_eq!(apikey[0]["id"], json!("gemini"));
    assert_eq!(apikey[0]["category"], json!("apikey"));
    assert_eq!(apikey[0]["modelPrefix"], json!("gemini"));
    assert!(apikey[0].get("modelsFetcher").is_none());
    assert!(apikey[0].get("noAuth").is_none());
    assert_eq!(apikey[1]["id"], json!("tokenharbor"));
    assert_eq!(apikey[1]["category"], json!("apikey"));
    // Cloudflare stays API Key category; the free
    // allocation rides the notice, not a Free section.
    assert_eq!(apikey[2]["id"], json!("cf"));
    assert_eq!(apikey[2]["category"], json!("apikey"));
    assert_eq!(apikey[2]["modelPrefix"], json!("cf"));
    assert!(
        apikey[2]["notice"]["text"]
            .as_str()
            .unwrap()
            .contains("10,000 Neurons/day")
    );
    assert!(
        apikey[2]["notice"]["text"]
            .as_str()
            .unwrap()
            .contains("00:00 UTC")
    );
    assert_eq!(apikey[3]["id"], json!("glm"));
    assert_eq!(apikey[3]["modelPrefix"], json!("glm"));
    assert!(
        apikey[3]["notice"]["text"]
            .as_str()
            .unwrap()
            .contains("officially supported tools")
    );
    assert_eq!(apikey[4]["id"], json!("ollama"));
    assert_eq!(apikey[4]["modelPrefix"], json!("ollama"));
}

#[test]
fn catalog_shape() {
    let view = catalog_view();
    let sections = view["sections"].as_array().expect("sections");
    assert_eq!(sections.len(), 3);
    assert_catalog_apikey(sections);
    assert_eq!(sections[0]["key"], json!("free"));
    assert_eq!(sections[0]["label"], json!("Free Tier Providers"));
    assert_eq!(sections[0]["count"], json!(4));
    let providers = sections[0]["providers"].as_array().expect("providers");
    assert_eq!(providers[0]["id"], json!("opencode"));
    assert_eq!(providers[0]["modelPrefix"], json!("oc"));
    assert_eq!(providers[0]["priority"], json!(40));
    assert_eq!(
        providers[0]["modelsFetcher"],
        json!({ "url": OPENCODE_FETCHER_URL, "type": "opencode-free" })
    );
    assert_eq!(providers[1]["id"], json!("kilocode"));
    assert_eq!(providers[1]["category"], json!("free"));
    assert_eq!(providers[1]["noAuth"], json!(true));
    assert_eq!(providers[1]["modelPrefix"], json!("kc"));
    // Ollama Local: Free section, category free, but NO
    // noAuth flag — it needs a connect step (loopback
    // opt-in + dashboard login), so the card shows.
    assert_eq!(providers[2]["id"], json!("ollama-local"));
    assert_eq!(providers[2]["category"], json!("free"));
    assert_eq!(providers[2]["modelPrefix"], json!("ollama-local"));
    assert!(providers[2].get("noAuth").is_none());
    assert!(providers[2].get("modelsFetcher").is_none());
    let notice = providers[2]["notice"]["text"].as_str().expect("notice");
    assert!(notice.contains("127.0.0.1:11434"), "{notice}");
    assert!(notice.contains("dashboard login"), "{notice}");
    assert!(notice.contains("No API key"), "{notice}");
    assert_ovh_free(providers);
    // Auth (OAuth) section: Kiro + Antigravity, not Free
    // (Harry recategorize, OmniRoute/9router parity).
    assert_eq!(sections[2]["key"], json!("oauth"));
    assert_eq!(sections[2]["label"], json!("OAuth Providers"));
    assert_eq!(sections[2]["count"], json!(9));
    let auth = sections[2]["providers"].as_array().expect("auth");
    assert_eq!(auth[0]["id"], json!("kiro"));
    assert_eq!(auth[0]["category"], json!("oauth"));
    assert_eq!(auth[0]["modelPrefix"], json!("kr"));
    assert!(auth[0].get("noAuth").is_none());
    assert!(
        auth[0]["notice"]["text"]
            .as_str()
            .unwrap()
            .contains("RISK_NOTICE")
    );
    assert_eq!(auth[1]["id"], json!("antigravity-cli"));
    assert_eq!(auth[1]["category"], json!("oauth"));
    assert_eq!(auth[1]["modelPrefix"], json!("agy"));
    assert_eq!(auth[1]["alias"], json!("agy"));
    assert_eq!(auth[1]["aliases"], json!(["antigravity", "ag", "agy"]));
    assert_eq!(auth[1]["name"], json!("Antigravity"));
    assert_eq!(auth[2]["id"], json!("qoder"));
    assert_eq!(auth[3]["id"], json!("minimax-code"));
    assert_eq!(auth[4]["id"], json!("minimax-code-global"));
    assert_buddy_auth(auth);
    assert_eq!(auth[8]["id"], json!("copilot"));
    assert!(providers.iter().all(|p| p["category"] == json!("free")));
    assert_eq!(view["noAuth"].as_array().map(Vec::len), Some(2));
    assert_eq!(view["kinds"]["llm"], json!("LLM"));
    assert_eq!(
        view["categories"],
        json!(["custom", "free", "freeTier", "apikey", "oauth", "webCookie"])
    );
    let reserved = view["reservedPrefixes"].as_array().expect("reserved");
    assert!(reserved.contains(&json!("oc")));
    assert!(reserved.contains(&json!("kilocode")));
    assert!(reserved.contains(&json!("ovh")));
    assert!(reserved.contains(&json!("ovhcloud")));
    let mut sorted = reserved.clone();
    sorted.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    assert_eq!(*reserved, sorted);
}

#[test]
fn combos_mapping_and_strategy_precedence() {
    let combos = vec![
        Combo {
            name: "fast".to_string(),
            models: vec!["big-pickle".to_string(), "kc/free".to_string()],
        },
        Combo {
            name: "slow".to_string(),
            models: vec!["big-pickle".to_string()],
        },
    ];
    let view = combos_view(
        &combos,
        &raw(&json!({
            "comboStrategy": "round-robin",
            "comboStrategies": { "fast": { "strategy": "sticky" } },
        })),
    );
    let rows = view.as_array().expect("array");
    assert_eq!(rows[0]["id"], json!("fast"));
    assert_eq!(rows[0]["models"], json!(r#"["big-pickle","kc/free"]"#));
    assert_eq!(rows[0]["strategy"], json!("sticky"));
    assert_eq!(rows[1]["strategy"], json!("round-robin"));
    assert_eq!(rows[0]["createdAt"], json!(""));
    assert!(rows[0].get("kind").is_none());
    assert!(rows[0].get("customPrompt").is_none());
    let fallback = combos_view(&combos, &Map::new());
    assert_eq!(fallback[0]["strategy"], json!("fallback"));
}

#[test]
fn client_pagination_and_filters() {
    let query = |provider: &'static str,
                 account_status: &'static str,
                 page: &'static str,
                 page_size: &'static str| ClientQuery {
        provider,
        account_status,
        sort: "",
        page,
        page_size,
    };
    let zen = vec!["big-pickle".to_string()];
    let view = providers_client_view(&zen, &[], &query("", "", "", ""), 0);
    assert_eq!(view["providerOptions"], json!(["kilocode", "opencode"]));
    assert_eq!(
        view["pagination"],
        json!({ "page": 1, "pageSize": 20, "total": 2, "totalPages": 1 })
    );
    assert_eq!(
        view["totals"],
        json!({ "eligibleConnections": 2, "providerFilteredConnections": 2 })
    );
    // Page beyond the end clamps to the last page.
    let view = providers_client_view(&zen, &[], &query("", "", "9", "1"), 0);
    assert_eq!(view["pagination"]["page"], json!(2));
    assert_eq!(view["pagination"]["totalPages"], json!(2));
    assert_eq!(view["connections"].as_array().map(Vec::len), Some(1));
    // Provider filter narrows totals; pageSize caps at 500.
    let view = providers_client_view(&zen, &[], &query("opencode", "", "1", "9999"), 0);
    assert_eq!(view["pagination"]["pageSize"], json!(500));
    assert_eq!(view["pagination"]["total"], json!(1));
    assert_eq!(view["totals"]["providerFilteredConnections"], json!(1));
    assert_eq!(view["connections"][0]["provider"], json!("opencode"));
    // Both lanes are effectively active.
    let view = providers_client_view(&zen, &[], &query("", "inactive", "", ""), 0);
    assert_eq!(view["pagination"]["total"], json!(0));
    assert_eq!(view["pagination"]["totalPages"], json!(1));
    assert_eq!(view["connections"], json!([]));
    // Garbage paging falls back like Go.
    assert_eq!(parse_positive_int_query("x", 7), 7);
    assert_eq!(parse_positive_int_query("0", 7), 7);
    assert_eq!(parse_positive_int_query(" 3 ", 7), 3);
}

#[test]
fn client_includes_oauth_quota_rows() {
    // Regression (2026-12-30): quota tracker eligible list was the two
    // synthetic lanes only, so Kiro/Antigravity connections never
    // rendered a quota card. OAuth rows with a usage route join;
    // providers without one stay out.
    let query = ClientQuery {
        provider: "",
        account_status: "",
        sort: "",
        page: "",
        page_size: "",
    };
    let extra = vec![
        json!({"id": "kiro-abc", "provider": "kiro", "authType": "oauth",
               "name": "Kiro", "isActive": 1, "isEffectivelyActive": true}),
        json!({"id": "antigravity-def", "provider": "antigravity",
               "authType": "oauth", "name": "AG", "isActive": 1,
               "isEffectivelyActive": true}),
        json!({"id": "qoder-mno", "provider": "qoder-cn", "authType": "oauth",
               "name": "Qoder CN", "isActive": 1, "isEffectivelyActive": true}),
        json!({"id": "claude-ghi", "provider": "claude", "authType": "oauth",
               "name": "Claude", "isActive": 1, "isEffectivelyActive": true}),
        json!({"id": "openai-jkl", "provider": "openai", "authType": "apikey",
               "name": "OpenAI", "isActive": 1, "isEffectivelyActive": true}),
    ];
    let view = providers_client_view_extra(&Map::new(), &[], &[], extra, &query, 0);
    assert_eq!(
        view["providerOptions"],
        json!([
            "antigravity-cli",
            "kilocode",
            "kiro",
            "openai",
            "opencode",
            "qoder-cn"
        ])
    );
    assert_eq!(view["totals"]["eligibleConnections"], json!(6));
    let ids: Vec<&str> = view["connections"]
        .as_array()
        .expect("connections")
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    assert!(ids.contains(&"kiro-abc"), "{ids:?}");
    assert!(ids.contains(&"antigravity-def"), "{ids:?}");
    assert!(ids.contains(&"qoder-mno"), "{ids:?}");
    assert!(!ids.contains(&"claude-ghi"), "{ids:?}");
    assert!(ids.contains(&"openai-jkl"), "{ids:?}");
}

#[test]
fn suggested_filters_and_allowlist() {
    assert_eq!(
        suggested_target(OPENCODE_FETCHER_URL, "opencode-free"),
        Some(SuggestedFilter::OpencodeFree)
    );
    assert_eq!(
        suggested_target(KILO_FETCHER_URL, "openrouter-free"),
        Some(SuggestedFilter::OpenRouterFree)
    );
    // Crossed pairs and anything else never fetch.
    assert_eq!(
        suggested_target(OPENCODE_FETCHER_URL, "openrouter-free"),
        None
    );
    assert_eq!(
        suggested_target("https://example.com/models", "opencode-free"),
        None
    );
    assert_eq!(
        error_view("Missing url or type"),
        json!({ "error": {
            "message": "Missing url or type",
            "type": "invalid_request_error",
            "code": "bad_request",
        }})
    );

    let models = suggested_models_from_payload(&json!({ "data": [
        { "id": "big-pickle" },
        { "id": "mimo-v2.5-free" },
        { "id": "deepseek-v4-flash-free" },
        { "id": "gpt-5" },
        { "id": "" },
        "junk",
    ]}));
    assert_eq!(
        filter_opencode_free(&models),
        vec![
            json!({ "id": "big-pickle", "name": "big-pickle" }),
            json!({ "id": "mimo-v2.5-free", "name": "mimo-v2.5-free" }),
        ]
    );

    let models = suggested_models_from_payload(&json!({ "data": [
        { "id": "a/free", "name": "A", "context_length": 262_144,
          "pricing": { "prompt": "0", "completion": "0" } },
        { "id": "b/free", "name": "B", "context_length": 1_000_000,
          "pricing": { "prompt": "0", "completion": "0" } },
        { "id": "c/paid", "name": "C", "context_length": 1_000_000,
          "pricing": { "prompt": "0.1", "completion": "0" } },
        { "id": "d/small", "name": "D", "context_length": 128_000,
          "pricing": { "prompt": "0", "completion": "0" } },
    ]}));
    let filtered = filter_openrouter_free(&models);
    assert_eq!(filtered.len(), 2);
    assert_eq!(filtered[0]["id"], json!("b/free"));
    assert_eq!(filtered[0]["contextLength"], json!(1_000_000));
    assert_eq!(filtered[1]["id"], json!("a/free"));
}

#[test]
fn version_and_health_shapes() {
    let view = version_view("0.1.0", "macos", "aarch64", 1_767_225_600_000);
    assert_eq!(view["currentVersion"], json!("0.1.0"));
    assert_eq!(view["latestVersion"], json!("0.1.0"));
    assert_eq!(view["hasUpdate"], json!(false));
    assert_eq!(view["os"], json!("darwin"));
    assert_eq!(view["arch"], json!("arm64"));
    assert_eq!(view["checkedAt"], json!("2026-01-01T00:00:00Z"));
    let view = version_view("0.1.0", "linux", "x86_64", 0);
    assert_eq!(view["os"], json!("linux"));
    assert_eq!(view["arch"], json!("amd64"));
    assert_eq!(view["checkedAt"], json!("1970-01-01T00:00:00Z"));
}

#[test]
fn rfc3339_round_trip_and_rejects() {
    assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(
        parse_rfc3339_ms("2026-01-01T07:00:00+07:00"),
        Some(1_767_225_600_000)
    );
    assert_eq!(
        parse_rfc3339_ms("2026-01-01T00:00:00.500Z"),
        Some(1_767_225_600_500)
    );
    assert_eq!(parse_rfc3339_ms("2026-02-31T00:00:00Z"), None);
    assert_eq!(parse_rfc3339_ms("2026-01-01 00:00:00Z"), None);
    assert_eq!(parse_rfc3339_ms("junk"), None);
    assert_eq!(format_rfc3339(1_767_225_600_000), "2026-01-01T00:00:00Z");
}
