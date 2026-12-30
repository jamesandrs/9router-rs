use super::*;

#[test]
fn pkce_challenge_rfc7636_vector() {
    // RFC 7636 appendix B.
    assert_eq!(
        pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    let verifier = pkce_verifier().expect("urandom");
    assert_eq!(verifier.len(), 64);
}

#[test]
fn authorize_shapes_and_redirect_rules() {
    let none = |_: &str| String::new();
    let claude =
        authorize_view(pkce_config("claude").unwrap(), &none, "http", "h:20128").expect("view");
    assert_eq!(claude["redirectUri"], "http://h:20128/callback");
    assert!(claude["url"].as_str().unwrap().contains("code=true"));
    let codex =
        authorize_view(pkce_config("codex").unwrap(), &none, "http", "h:20128").expect("view");
    assert_eq!(codex["redirectUri"], "http://localhost:1455/auth/callback");
    let evil = |key: &str| {
        if key == "redirect_uri" {
            "javascript:alert(1)".into()
        } else {
            String::new()
        }
    };
    let view = authorize_view(pkce_config("claude").unwrap(), &evil, "http", "h").unwrap();
    assert_eq!(view["redirectUri"], "http://h/callback");
}

#[test]
fn exchange_resolve_and_token_parse() {
    let body: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "provider": "claude", "code": "abc#state", "codeVerifier": "v", "state": "s"
    }))
    .unwrap();
    let ex = resolve_exchange(&body, "http", "h").unwrap();
    assert!(ex.json_body);
    assert!(ex.body().0.contains("\"code\":\"abc\""));
    let bad: serde_json::Map<String, Value> =
        serde_json::from_value(json!({"provider": "nope"})).unwrap();
    assert_eq!(resolve_exchange(&bad, "http", "h").unwrap_err().0, 400);
    let tokens = parse_tokens(200, r#"{"access_token":"a","expires_in":60}"#, "https://x").unwrap();
    assert_eq!(tokens.access, "a");
    let err =
        parse_tokens(400, "<html>proxy</html>", "https://auth.x.ai/oauth2/token").unwrap_err();
    assert!(err.1.contains("auth.x.ai"), "{}", err.1);
    assert!(gitlab_base("http://169.254.169.254").is_err());
    assert!(gitlab_base("http://127.0.0.1:9").is_ok());
}

#[test]
fn relay_ttl_and_take_once() {
    let relay = Relay::default();
    relay.record("s1", "code1", "", "", 1000);
    assert_eq!(relay.take("s1", 2000).unwrap().raw, "code1");
    assert!(relay.take("s1", 2000).is_none());
    relay.record("s2", "code2", "", "", 1000);
    assert!(relay.take("s2", 1000 + RELAY_TTL_MS + 1).is_none());
}

#[test]
fn authorize_all_providers_and_gitlab_guard() {
    let none = |_: &str| String::new();
    for (provider, marker) in [
        ("claude", "claude.ai/oauth/authorize"),
        ("codex", "auth.openai.com/oauth/authorize"),
        ("xai", "auth.x.ai/oauth2/authorize"),
    ] {
        let view = authorize_view(pkce_config(provider).unwrap(), &none, "http", "h").unwrap();
        let url = view["url"].as_str().unwrap();
        assert!(url.contains(marker), "{provider}: {url}");
        assert!(url.contains("code_challenge_method=S256"));
        assert_eq!(view["codeVerifier"].as_str().unwrap().len(), 64);
        assert_eq!(view["state"].as_str().unwrap().len(), 32);
    }
    let xai = authorize_view(pkce_config("xai").unwrap(), &none, "http", "h").unwrap();
    assert_eq!(xai["nonce"].as_str().unwrap().len(), 32);
    // GitLab without clientId is a named 400, not a broken
    // authorize URL with an empty client_id.
    let err = authorize_view(pkce_config("gitlab").unwrap(), &none, "http", "h").unwrap_err();
    assert_eq!(err.0, 400);
    let gitlab = |key: &str| match key {
        "clientId" => "cid".into(),
        "baseUrl" => "https://git.example.com/sub".into(),
        _ => String::new(),
    };
    let view = authorize_view(pkce_config("gitlab").unwrap(), &gitlab, "http", "h").unwrap();
    assert!(
        view["url"]
            .as_str()
            .unwrap()
            .starts_with("https://git.example.com/sub/oauth/authorize?")
    );
    // Base smuggling / private / metadata all refused.
    for bad in [
        "https://user@git.example.com",
        "https://git.example.com?x=1",
        "https://git.example.com#frag",
        "https://10.0.0.1",
        "https://169.254.169.254",
        "http://git.example.com",
        "https://git.example.com:99999",
    ] {
        assert!(gitlab_base(bad).is_err(), "{bad}");
    }
    assert!(gitlab_base("http://localhost:8080").is_ok());
    assert!(gitlab_base("").is_ok());
}

#[test]
fn redirect_validation_matrix() {
    for good in [
        "http://localhost:20128/callback",
        "https://dash.example.com/callback?x=1",
        "http://[::1]:8080/callback",
    ] {
        assert!(valid_redirect_uri(good), "{good}");
    }
    for bad in [
        "javascript:alert(1)",
        "https://user@evil.example.com/callback",
        "https://evil.example.com/callback#frag",
        "https://evil.example.com:99999/callback",
        "https://evil.example.com:0/callback",
        "https:///callback",
        "http://exa mple.com/callback",
        "//evil.example.com/callback",
    ] {
        assert!(!valid_redirect_uri(bad), "{bad}");
    }
}

#[test]
fn exchange_matrix_and_chatgpt_gap() {
    let resolve = |value: Value| {
        let body: serde_json::Map<String, Value> = serde_json::from_value(value).unwrap();
        resolve_exchange(&body, "http", "h:20128")
    };
    // ChatGPT SIWC is the named 501 remainder.
    assert_eq!(
        resolve(json!({"provider": "chatgpt", "code": "c", "codeVerifier": "v"}))
            .unwrap_err()
            .0,
        501
    );
    // Form exchange (codex fixed redirect wins over input).
    let ex = resolve(json!({
        "provider": "codex", "code": "c", "codeVerifier": "v",
        "redirectUri": "https://evil.example.com/callback"
    }))
    .unwrap();
    assert!(!ex.json_body);
    assert!(ex.body().0.contains("localhost%3A1455"));
    // Invalid explicit redirect refused, not forwarded.
    assert_eq!(
        resolve(json!({
            "provider": "claude", "code": "c", "codeVerifier": "v",
            "redirectUri": "javascript:alert(1)"
        }))
        .unwrap_err()
        .0,
        400
    );
    // GitLab exchange needs clientId; secret rides form only.
    assert_eq!(
        resolve(json!({"provider": "gitlab", "code": "c", "codeVerifier": "v"}))
            .unwrap_err()
            .0,
        400
    );
    let ex = resolve(json!({
        "provider": "gitlab", "code": "c", "codeVerifier": "v",
        "clientId": "cid", "clientSecret": "sec"
    }))
    .unwrap();
    assert_eq!(ex.token_url, "https://gitlab.com/oauth/token");
    assert!(ex.body().0.contains("client_secret=sec"));
}

#[test]
fn token_parse_bounds_and_shapes() {
    // Multibyte body crossing the byte cap: shaped error,
    // never a char-boundary panic.
    let body = "é".repeat(9000);
    assert!(parse_tokens(400, &body, "https://x").is_err());
    assert!(parse_tokens(200, &"x".repeat(70_000), "https://x").is_err());
    let tokens = parse_tokens(
        200,
        r#"{"access_token":"a","refresh_token":"r","expires_in":99999999999}"#,
        "https://x",
    )
    .unwrap();
    assert!(tokens.expires_in <= 10 * 365 * 24 * 60 * 60);
    let err = parse_tokens(
        400,
        r#"{"error":"invalid_grant","error_description":"bad code"}"#,
        "https://x",
    )
    .unwrap_err();
    assert!(err.1.contains("bad code (invalid_grant)"), "{}", err.1);
    assert!(parse_tokens(200, r#"{"refresh_token":"r"}"#, "https://x").is_err());
}

#[test]
fn relay_bounds_eviction_and_oversize() {
    let relay = Relay::default();
    relay.record("big", &"x".repeat(RELAY_MAX_LEN + 1), "", "", 1000);
    assert!(relay.take("big", 1000).is_none());
    for i in 0..RELAY_MAX {
        relay.record(
            &format!("s{i}"),
            "code",
            "",
            "",
            1000 + i64::try_from(i).unwrap(),
        );
    }
    relay.record("new", "code", "", "", 5000);
    assert!(relay.take("s0", 5000).is_none(), "oldest evicted");
    assert!(relay.take("new", 5000).is_some());
}

#[test]
fn ack_gate_shapes() {
    for provider in ["claude", "codex", "xai", "gitlab"] {
        assert!(ack_required(provider), "{provider}");
        let error = ack_error(provider);
        assert!(error.contains("tosAck"), "{error}");
        assert!(error.contains("Default off"), "{error}");
    }
    assert!(!ack_required("kiro"));
    assert!(!ack_required("antigravity"));
    assert!(ack_error("claude").starts_with("Claude "));
    assert!(ack_error("codex").starts_with("Codex "));
    let map =
        |value: Value| -> serde_json::Map<String, Value> { serde_json::from_value(value).unwrap() };
    assert!(ack_ok_map(&map(json!({"tosAck": true}))));
    assert!(ack_ok_map(&map(json!({"acknowledgeRisk": true}))));
    assert!(!ack_ok_map(&map(json!({"tosAck": false}))));
    assert!(!ack_ok_map(&map(json!({"tosAck": "true"}))));
    assert!(!ack_ok_map(&map(json!({}))));
    let query = |pairs: &[(&str, &str)]| {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| k == key)
                .map_or_else(String::new, |(_, v)| v.clone())
        }
    };
    assert!(ack_ok_query(&query(&[("ack", "1")])));
    assert!(ack_ok_query(&query(&[("tosAck", "true")])));
    assert!(!ack_ok_query(&query(&[("ack", "0")])));
    assert!(!ack_ok_query(&query(&[])));
}

#[test]
fn codex_claim_extraction_and_merge() {
    let encode = |v: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    let token = format!(
        "{}.{}.sig",
        encode(&json!({"alg": "none"})),
        encode(&json!({
            "email": "cx@example.com",
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "acct-123",
                "chatgpt_plan_type": "plus"
            }
        }))
    );
    assert_eq!(
        codex_claims(&token),
        ("acct-123".to_string(), "plus".to_string())
    );
    assert_eq!(jwt_email(&token), "cx@example.com");
    // Merge preserves unrelated keys, reports no-change.
    let merged = merge_codex_data(r#"{"other":1}"#, &token).expect("merged");
    let value: Value = serde_json::from_str(&merged).unwrap();
    assert_eq!(value["chatgptAccountId"], "acct-123");
    assert_eq!(value["chatgptPlanType"], "plus");
    assert_eq!(value["other"], 1);
    assert!(merge_codex_data(&merged, &token).is_none());
    // Claimless / malformed tokens extract nothing.
    assert_eq!(codex_claims("not-a-jwt"), (String::new(), String::new()));
    assert!(merge_codex_data("", "not-a-jwt").is_none());
    let bare = format!(
        "{}.{}.sig",
        encode(&json!({"alg": "none"})),
        encode(&json!({"email": "cx@example.com"}))
    );
    assert!(merge_codex_data("", &bare).is_none());
    // Refresh lead times: claude 4h, codex 10min, rest 5min.
    assert_eq!(refresh::lead_ms("claude"), 4 * 60 * 60 * 1000);
    assert_eq!(refresh::lead_ms("codex"), 10 * 60 * 1000);
    assert_eq!(refresh::lead_ms("xai"), 5 * 60 * 1000);
    assert_eq!(refresh::lead_ms("gitlab"), 5 * 60 * 1000);
}
