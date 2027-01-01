use super::*;

#[test]
fn credential_candidates_owners_first_then_rest() {
    let active = vec![
        "antigravity-a".to_string(),
        "antigravity-b".to_string(),
        "antigravity-c".to_string(),
    ];
    // Owner b first, then remaining active in order;
    // stale owner ids never resurrect a disabled row.
    assert_eq!(
        order_credential_ids(&active, &["antigravity-b".to_string()]),
        vec!["antigravity-b", "antigravity-a", "antigravity-c"]
    );
    assert_eq!(
        order_credential_ids(
            &active,
            &[
                "antigravity-c".to_string(),
                "antigravity-a".to_string(),
                "gone".to_string()
            ]
        ),
        vec!["antigravity-c", "antigravity-a", "antigravity-b"]
    );
    assert_eq!(order_credential_ids(&active, &[]), active);
    assert_eq!(order_credential_ids(&[], &active), Vec::<String>::new());
}

#[test]
fn warp_client_builder_with_and_without_port() {
    assert!(client_timeout_port(120, None).is_ok());
    assert!(client_timeout_port(120, Some(10_880)).is_ok());
    assert!(client_timeout(120).is_ok());
}

#[test]
fn userinfo_email_parse() {
    assert_eq!(
        email_from_userinfo(&json!({ "email": "harry@example.com", "name": "Harry" })),
        "harry@example.com"
    );
    assert_eq!(email_from_userinfo(&json!({ "email": "nope" })), "");
    assert_eq!(email_from_userinfo(&json!({})), "");
    assert_eq!(email_from_userinfo(&Value::Null), "");
}

#[test]
fn models_free_truth() {
    let body = json!({ "models": {
        "gemini-3-flash": { "displayName": "Gemini 3 Flash" },
        "claude-sonnet-4-6": { "displayName": "Claude Sonnet" },
        "gpt-oss-120b-medium": {},
    }});
    let models = parse_models(&body);
    assert_eq!(models.len(), 3);
    assert!(!models.iter().find(|m| m.id.contains("flash")).unwrap().paid);
    assert!(
        models
            .iter()
            .find(|m| m.id.contains("claude"))
            .unwrap()
            .paid
    );
    assert!(static_free_models().iter().all(|m| !m.paid));
}

#[test]
fn models_selector_groups_and_disabled() {
    // OmniRoute discovery shape: models map + agentModelSorts
    // selector groups + tiered/default ids; disabled/internal
    // rows drop. Harry device: listing returned no models.
    let body = json!({
        "models": {
            "gemini-3-flash": { "displayName": "Gemini 3 Flash" },
            "internal-x": { "isInternal": true },
            "disabled-x": { "disabled": true }
        },
        "agentModelSorts": [{ "displayName": "Agent", "groups": [
            { "modelIds": ["gemini-3-flash", "claude-sonnet-4-6"] }
        ]}],
        "tieredModelIds": { "flash": ["gemini-3-flash-lite"] },
        "defaultAgentModelId": "gemini-3-flash"
    });
    let ids: Vec<String> = parse_models(&body).into_iter().map(|m| m.id).collect();
    assert_eq!(
        ids,
        vec!["claude-sonnet-4-6", "gemini-3-flash", "gemini-3-flash-lite"]
    );
}

#[test]
fn envelope_and_sse() {
    let parsed = json!({
        "messages": [
            { "role": "system", "content": "Be terse" },
            { "role": "user", "content": "hi" },
        ],
        "tools": [{ "type": "function", "function": {
            "name": "read", "parameters": { "type": "object" } } }],
    });
    let env = build_envelope(&parsed, "ag/gemini-3-flash", "proj-1");
    assert_eq!(env["project"], "proj-1");
    assert_eq!(env["model"], "gemini-3-flash");
    assert_eq!(env["userAgent"], "antigravity");
    // Identity first (fingerprint parity), caller system second.
    assert!(
        env["request"]["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("You are Antigravity Agent")
    );
    assert_eq!(
        env["request"]["systemInstruction"]["parts"][1]["text"],
        "Be terse"
    );
    let sse = b"data: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hel\"}]}}]}}\n\ndata: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lo\"},{\"functionCall\":{\"name\":\"read\",\"args\":{\"p\":1}}}]}}]}}\n\ndata: [DONE]\n";
    let (content, _, tools, _) = decode_sse(sse).expect("sse");
    assert_eq!(content, "Hello");
    assert_eq!(tools[0]["function"]["name"], "read");
    assert!(decode_sse(b"data: [DONE]\n").is_err());
    // Tiered Helium: clean wire id + thinkingLevel
    // (Harry device: -high 502 via API, -low ok,
    // model test passed; no thinkingConfig sent).
    for (id, level) in [
        ("ag/gemini-helium-high", "HIGH"),
        ("ag/gemini-helium-low", "LOW"),
        ("ag/gemini-helium-medium", "MEDIUM"),
        ("ag/gemini-helium-xhigh", "HIGH"),
        ("ag/gemini-helium", "HIGH"),
        ("ag/gemini-helium-high(high)", "HIGH"),
    ] {
        let env = build_envelope(&parsed, id, "proj-1");
        assert!(!env["model"].as_str().unwrap().contains('('), "{id}");
        assert_eq!(
            env["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"], level,
            "{id}"
        );
        assert_eq!(
            env["request"]["generationConfig"]["thinkingConfig"]["includeThoughts"],
            true
        );
    }
    // Explicit effort maps when the id has no tier;
    // tier wins over a conflicting caller effort;
    // max output clamps to the CCA wire cap.
    let effort = json!({
        "messages": [{ "role": "user", "content": "hi" }],
        "reasoning_effort": "low",
        "max_tokens": 131_072,
    });
    let env = build_envelope(&effort, "ag/gemini-3-flash", "proj-1");
    assert_eq!(
        env["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "LOW"
    );
    assert_eq!(env["request"]["generationConfig"]["maxOutputTokens"], 65536);
    let env = build_envelope(&effort, "ag/gemini-helium-high", "proj-1");
    assert_eq!(
        env["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "HIGH"
    );
}

#[test]
fn pkce_verifier_length_and_authorize_shape() {
    assert_eq!(random_token().len(), 64);
    assert_ne!(random_token(), random_token());
    let view = authorize("http://localhost:20128/callback").unwrap();
    let url = view["url"].as_str().unwrap();
    assert!(url.contains("code_challenge_method=S256"));
    assert!(url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A20128%2Fcallback"));
    assert_eq!(view["redirectUri"], "http://localhost:20128/callback");
    // Session stored server-side keyed by state.
    let state = view["state"].as_str().unwrap();
    let session = sessions().lock().unwrap().remove(state).unwrap();
    assert_eq!(session.verifier.len(), 64);
    assert_eq!(session.redirect, "http://localhost:20128/callback");
}

#[test]
fn project_and_tier_field_paths() {
    // Harry device: load returned no top-level project
    // string; onboard/re-load shapes must all parse.
    assert_eq!(
        extract_project(&json!({"cloudaicompanionProject": "p1"})),
        "p1"
    );
    assert_eq!(
        extract_project(&json!({"cloudaicompanionProject": {"id": "p2"}})),
        "p2"
    );
    assert_eq!(extract_project(&json!({"projectId": "p3"})), "p3");
    assert_eq!(extract_project(&json!({"project": {"id": "p4"}})), "p4");
    assert_eq!(
        extract_project(&json!({"done": true, "response": {
            "cloudaicompanionProject": "p5"}})),
        "p5"
    );
    assert_eq!(
        extract_project(&json!({"currentTier": {"id": "free-tier"}})),
        ""
    );
    assert_eq!(
        extract_tier(&json!({"paidTier": {"id": "pro"},
            "currentTier": {"id": "free-tier"}})),
        "pro"
    );
    assert_eq!(
        extract_tier(&json!({"allowedTiers": [
            {"id": "free-tier"}, {"id": "pro", "isDefault": true}]})),
        "pro"
    );
    let err = rpc_error(
        "loadCodeAssist",
        403,
        &json!({"error": {"status": "PERMISSION_DENIED",
            "message": "caller does not have permission"}}),
    );
    assert!(err.contains("(403)"), "{err}");
    assert!(err.contains("PERMISSION_DENIED"), "{err}");
}

#[test]
fn usage_groups_parse() {
    let view = parse_usage(
        &json!({ "groups": [{ "displayName": "Gemini", "buckets": [
            { "window": "5h", "remainingFraction": 0.5, "resetTime": "2026-12-30T00:00:00Z" },
            { "window": "weekly", "remainingFraction": 0.9 },
        ]}]}),
        "free-tier",
    );
    assert_eq!(view["groups"][0]["buckets"][0]["remainingFraction"], 0.5);
    assert_eq!(view["tier"], "free-tier");
    assert_eq!(view["quotas"]["gemini_session"]["used"], 50.0);
    assert_eq!(
        view["quotas"]["gemini_session"]["remainingPercentage"],
        50.0
    );
    assert_eq!(
        view["quotas"]["gemini_session"]["resetAt"],
        "2026-12-30T00:00:00Z"
    );
    assert_eq!(view["quotas"]["gemini_weekly"]["used"], 10.0);
    assert_eq!(view["quotas"]["gemini_session"]["family"], "gemini");
    assert_eq!(view["quotas"]["gemini_session"]["familyLabel"], "Gemini");
    assert_eq!(view["groups"][0]["family"], "gemini");
}

#[test]
fn usage_claude_gpt_bucket_separate_from_gemini() {
    // Generic group, family named only by bucket text:
    // Claude/GPT must not merge into the Gemini bucket.
    let view = parse_usage(
        &json!({ "groups": [
            { "displayName": "Gemini Models", "buckets": [
                { "window": "5h", "remainingFraction": 0.5 } ] },
            { "displayName": "All Models", "buckets": [
                { "displayName": "Claude and GPT 5h limit",
                  "remainingFraction": 0.2 },
                { "displayName": "Claude weekly limit",
                  "remainingFraction": 0.7 } ] },
        ]}),
        "free-tier",
    );
    assert_eq!(view["quotas"]["gemini_session"]["used"], 50.0);
    assert_eq!(view["quotas"]["claude_gpt_session"]["used"], 80.0);
    assert_eq!(view["quotas"]["claude_gpt_weekly"]["used"], 30.0);
    assert_eq!(
        view["quotas"]["claude_gpt_session"]["familyLabel"],
        "Claude/GPT"
    );
    assert_eq!(view["groups"][1]["buckets"][0]["family"], "claude_gpt");
    let models = parse_model_quotas(&json!({ "models": {
        "claude-sonnet-4-6": { "quotaInfo": { "remainingFraction": 0.4 } },
        "gemini-3-pro": { "quotaInfo": { "remainingFraction": 0.9 } },
    }}));
    assert_eq!(models["claude-sonnet-4-6"]["family"], "claude_gpt");
    assert_eq!(models["gemini-3-pro"]["familyLabel"], "Gemini");
}

#[test]
fn usage_nested_remaining_and_bucket_ids() {
    // OmniRoute shape: quotaSummary.groups, bucketId
    // window text, remaining{} nested fraction/reset.
    let view = parse_usage(
        &json!({ "quotaSummary": { "groups": [
            { "groupId": "gemini", "displayName": "Gemini Models", "buckets": [
                { "bucketId": "gemini-5h", "remaining": {
                    "remainingFraction": 0.25, "resetTime": "2026-12-30T05:00:00Z" } },
                { "bucketId": "gemini-weekly", "remaining": {
                    "remainingFraction": 0.8 } },
            ]},
            { "displayName": "All Models", "buckets": [
                { "displayName": "Weekly limit", "remaining": {
                    "remainingFraction": 0.6 } },
            ]},
        ]}}),
        "free-tier",
    );
    assert_eq!(view["quotas"]["gemini_session"]["used"], 75.0);
    assert_eq!(view["quotas"]["gemini_weekly"]["remainingPercentage"], 80.0);
    assert_eq!(view["quotas"]["all_models_weekly"]["used"], 40.0);
    let empty = parse_usage(&json!({ "unexpected": true }), "");
    assert!(empty["message"].as_str().unwrap().contains("unexpected"));
    let models = parse_model_quotas(&json!({ "models": {
        "gemini-3-flash": { "displayName": "Flash", "quotaInfo": {
            "remainingFraction": 0.5, "resetTime": "2026-12-30T00:00:00Z" } },
        "internal-x": { "isInternal": true, "quotaInfo": {
            "remainingFraction": 1.0 } },
    }}));
    assert_eq!(models["gemini-3-flash"]["used"], 50.0);
    assert!(!models.contains_key("internal-x"));
}

#[test]
fn resolve_circuit_breaker_math() {
    assert_eq!(resolve_cooldown_secs(1, None), 60);
    assert_eq!(resolve_cooldown_secs(2, None), 120);
    assert_eq!(resolve_cooldown_secs(9, None), 900);
    assert_eq!(resolve_cooldown_secs(1, Some(300)), 300);
    assert_eq!(resolve_cooldown_secs(1, Some(99999)), 900);
    assert_eq!(
        retry_after_from_error("antigravity onboardUser failed (429); retry after 42s"),
        Some(42)
    );
    assert_eq!(retry_after_from_error("boom"), None);
    // Old stored data without circuit fields parses.
    let old = AgData::parse(r#"{"clientId":"x","project":"","tier":""}"#);
    assert_eq!(old.resolve_cooldown_until_ms, 0);
    assert_eq!(old.resolve_failures, 0);
}

#[test]
fn consumer_track_and_manual_project() {
    // Harry device: untracked load tier-only, onboard
    // 429 attempt 2 — tracked load/listing is the
    // no-onboard path; manual id is the escape hatch.
    let tracked = ag_headers_track("tok", true);
    assert!(
        tracked
            .iter()
            .any(|(k, v)| k == "x-aicode-account-track" && v == "consumer")
    );
    assert!(
        !ag_headers_track("tok", false)
            .iter()
            .any(|(k, _)| k == "x-aicode-account-track")
    );
    assert_eq!(CONSUMER_PROJECT, "aicode-consumers");
    // False-429 identity: control-plane headers carry
    // no fingerprint pair; metadata is CLI shape only.
    for (k, _) in ag_headers_track("tok", true) {
        assert!(k != "x-goog-api-client" && k != "client-metadata", "{k}");
    }
    assert_eq!(cli_metadata(), json!({ "ideType": "ANTIGRAVITY" }));
    assert_eq!(
        valid_project_id(" aicode-consumers ").unwrap(),
        "aicode-consumers"
    );
    assert_eq!(valid_project_id("").unwrap(), "");
    assert!(valid_project_id("https://evil.example/x").is_err());
    assert!(valid_project_id(&"x".repeat(129)).is_err());
    // Onboard tier is allowed-default, never paid tier.
    assert_eq!(
        allowed_default_tier(&json!({
            "paidTier": { "id": "standard-tier" },
            "allowedTiers": [{ "id": "free-tier", "isDefault": true }]
        })),
        "free-tier"
    );
    // Bounded Google error body carries details reason.
    let err = rpc_error(
        "onboardUser",
        429,
        &json!({ "error": {
            "status": "RESOURCE_EXHAUSTED",
            "message": "Quota exceeded",
            "details": [{ "reason": "RATE_LIMIT_EXCEEDED" }]
        }}),
    );
    assert!(err.contains("RESOURCE_EXHAUSTED"), "{err}");
    assert!(err.contains("RATE_LIMIT_EXCEEDED"), "{err}");
}

#[test]
fn listing_empty_body_and_attempts() {
    // Harry: omitted + aicode-consumers listing keys
    // empty while breaker cooling 900s. Root class:
    // manual gzip header, wreq without gzip feature.
    assert!(
        !ag_headers_track("tok", true)
            .iter()
            .any(|(k, _)| k == "accept-encoding")
    );
    assert!(empty_rpc_body(b""));
    assert!(empty_rpc_body(b"{}"));
    assert!(empty_rpc_body(b"null"));
    assert!(empty_rpc_body(&[0x1f, 0x8b, 0x08, 0x00])); // gzip magic
    assert!(!empty_rpc_body(br#"{"models":{}}"#));
    assert!(!empty_rpc_body(br#"{"error":{"status":"X"}}"#));
    // Breaker gates resolve, listing attempts still run.
    let data = AgData {
        resolve_cooldown_until_ms: 1_900_000,
        ..AgData::default()
    };
    assert_eq!(cooldown_left_secs(&data, 1_000_000), 900);
    assert_eq!(cooldown_left_secs(&data, 2_000_000), 0);
    let attempts = listing_attempts("");
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0].0, json!({}));
    assert!(attempts.iter().all(|(_, track, _, _)| *track));
    let stored = listing_attempts(CONSUMER_PROJECT);
    // stored untracked, stored tracked, omitted;
    // consumer tracked dedupes with stored tracked.
    assert_eq!(stored.len(), 3);
    assert!(!stored[0].1 && stored[1].1);
    assert_eq!(hosts().len(), 3);
    assert!(hosts()[1].contains("sandbox"));
}

#[test]
fn onboard_backoff_bounded() {
    assert!(onboard_backoff(0, None) >= std::time::Duration::from_secs(2));
    assert!(onboard_backoff(9, None) <= std::time::Duration::from_millis(15_400));
    assert!(onboard_backoff(0, Some(3600)) <= std::time::Duration::from_millis(20_400));
    assert!(onboard_backoff(0, Some(3)) >= std::time::Duration::from_secs(3));
}

#[test]
fn sse_tool_call_ids_unique_across_frames() {
    // Device 2027-01-01 (Helium via omp): four parallel
    // `read` calls arrived in separate SSE frames, each
    // synthesized as `call_0`; omp merges streaming tool
    // calls by id, so the four argument objects
    // concatenated into one invalid-JSON blob. Ids must
    // be unique per turn, upstream ids verbatim.
    let frame = |args: &str| {
        format!(
            "data: {{\"response\":{{\"candidates\":[{{\"content\":{{\"parts\":[{{\"functionCall\":{{\"name\":\"read\",\"args\":{args}}}}}]}}}}]}}}}\n\n"
        )
    };
    let mut sse = String::new();
    for path in ["a", "b", "c", "d"] {
        sse.push_str(&frame(&format!("{{\"path\":\"{path}\"}}")));
    }
    sse.push_str(
        "data: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"functionCall\":{\"id\":\"call_upstream_9\",\"name\":\"todo\",\"args\":{\"op\":\"init\"}}}]}}]}}\n\ndata: [DONE]\n",
    );
    let (_, _, tools, _) = decode_sse(sse.as_bytes()).expect("sse");
    let ids: Vec<&str> = tools
        .iter()
        .map(|t| t["id"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(
        ids,
        ["call_0", "call_1", "call_2", "call_3", "call_upstream_9"]
    );
    // Each call keeps only its own arguments.
    assert_eq!(tools[1]["function"]["arguments"], "{\"path\":\"b\"}");
}
