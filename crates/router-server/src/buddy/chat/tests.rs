use super::*;

#[test]
fn codebuddy_transform() {
    let body = transform_codebuddy_body(
        &json!({"model":"cbcn/glm-5.2","stream":false,"reasoning_effort":"high",
        "messages":[
            {"role":"system","content":"You are Claude Code, Anthropic's official CLI for Claude. Be terse."},
            {"role":"user","content":"hi","reasoning_content":"r1"},
            {"role":"assistant","content":"You are Cursor, ok","reasoning_content":"r2"}
        ]}),
        "glm-5.2",
    );
    assert_eq!(body["model"], "glm-5.2");
    assert_eq!(body["stream"], true);
    assert_eq!(body["reasoning_summary"], "auto");
    let messages = body["messages"].as_array().expect("messages");
    assert_eq!(messages[0]["role"], "system");
    let system = messages[0]["content"].as_str().expect("system");
    assert!(system.starts_with(CODEBUDDY_SYSTEM), "{system}");
    assert!(system.contains("[external-client-identity]"), "{system}");
    assert_eq!(messages[1]["content"][0]["type"], "text");
    assert_eq!(messages[1]["reasoning"], "r1");
    assert!(messages[1].get("reasoning_content").is_none());
    assert!(
        messages[2]["content"]
            .as_str()
            .is_some_and(|s| s.contains("[external-client-identity]"))
    );
    // Reasoning opt-out strips, absent stays absent.
    let body = transform_codebuddy_body(&json!({"reasoning_effort":"none","messages":[]}), "m");
    assert!(body.get("reasoning_effort").is_none());
    assert!(body.get("reasoning_summary").is_none());
    let body = transform_codebuddy_body(&json!({"messages":[]}), "m");
    assert!(body.get("reasoning_summary").is_none());
}

#[test]
fn codebuddy_headers_derivation() {
    let cn = spec("codebuddy-cn").expect("cn");
    let body = json!({"model":"glm-5.2","messages":[{"role":"user","content":"hello"}]});
    let headers = codebuddy_headers(&cn, "oauth-token", &body);
    let get = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map_or_default(|(_, v)| v.clone())
    };
    assert_eq!(get("user-agent"), "CLI/2.133.1 CodeBuddy/2.133.1");
    assert_eq!(get("x-domain"), "www.codebuddy.cn");
    assert_eq!(
        get("x-conversation-id"),
        stable_conversation_uuid("codebuddy:hello")
    );
    assert_eq!(get("x-request-id"), get("x-conversation-message-id"));
    assert_eq!(get("x-trace-id"), "", "CN carries no trace id");
    let intl = spec("codebuddy-intl").expect("intl");
    let headers = codebuddy_headers(&intl, "oauth-token", &body);
    let get = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map_or_default(|(_, v)| v.clone())
    };
    assert_eq!(get("user-agent"), "CLI/2.108.1 CodeBuddy/2.108.1");
    assert_eq!(get("x-domain"), "www.codebuddy.ai");
    assert_eq!(get("x-model-id"), "glm-5.2");
    assert_ne!(get("x-trace-id"), "");
    // ck_ API key identity block.
    let headers = codebuddy_headers(&intl, "ck_1234567890abcdef", &body);
    let get = |name: &str| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map_or_default(|(_, v)| v.clone())
    };
    assert_eq!(get("x-api-key"), "ck_1234567890abcdef");
    assert_eq!(get("x-user-id"), "anonymous_90abcdef");
    assert_eq!(get("x-ide-type"), "WorkBuddy");
    assert_eq!(get("x-domain"), "");
    assert_eq!(get("x-trace-id"), "");
    // Non-ASCII ck_ suffix: byte-slicing the last 8
    // bytes panicked on a char boundary.
    let headers = codebuddy_headers(&intl, "ck_ééééé", &body);
    let user = headers
        .iter()
        .find(|(k, _)| k == "x-user-id")
        .map_or_default(|(_, v)| v.clone());
    assert!(user.starts_with("anonymous_"), "{user}");
}

#[test]
fn workbuddy_transform_and_rate_limit() {
    let body = transform_workbuddy_body(
        &json!({"model":"wb/glm-5.2","stream":false,"messages":[
            {"role":"user","content":"hi"}
        ]}),
        "glm-5.2",
    );
    assert_eq!(body["stream"], true);
    assert_eq!(body["messages"][0]["role"], "system");
    assert!(is_rate_limit(br#"{"code":6004,"msg":"x"}"#));
    assert!(is_rate_limit(
        "{\"code\":1,\"msg\":\"超出频率限制\"}".as_bytes()
    ));
    assert!(!is_rate_limit(br#"{"code":1,"msg":"bad model"}"#));
    let normalized = normalize_empty_finish(
        b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"\"}]}\n\ndata: [DONE]\n\n",
    );
    assert!(String::from_utf8_lossy(&normalized).contains("\"finish_reason\":null"));
}

#[test]
fn bare_model_prefixes() {
    assert_eq!(bare_model("workbuddy", "wb/glm-5.2"), "glm-5.2");
    assert_eq!(bare_model("codebuddy-cn", "cbcn/glm-5.2"), "glm-5.2");
    assert_eq!(
        bare_model("codebuddy-intl", "codebuddy-intl/glm-5.2"),
        "glm-5.2"
    );
    assert_eq!(bare_model("codebuddy-cn", "cbai/glm-5.2"), "cbai/glm-5.2");
}
fn buddy_stub() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    buddy_stub_first(429, "{\"code\":6004,\"msg\":\"limit\"}")
}
fn buddy_stub_first(
    first_status: u16,
    first_body: &str,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read as _, Write as _};
    // Stub gateway: first CN account 429s (6004), second
    // CN account streams; the intl account must never dial.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let seen_thread = seen.clone();
    let first_body = first_body.to_string();
    std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut sock, _)) = listener.accept() else {
                return;
            };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            let mut body_at = None;
            loop {
                let n = sock.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if body_at.is_none() {
                    body_at = buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
                }
                if let Some(at) = body_at {
                    let head = String::from_utf8_lossy(&buf[..at]).to_lowercase();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    if buf.len() >= at + len {
                        break;
                    }
                }
            }
            let req = String::from_utf8_lossy(&buf).into_owned();
            let first = req.contains("Bearer cn-first");
            seen_thread.lock().expect("seen").push(req);
            let (status, ct, body) = if first {
                (first_status, "application/json", first_body.clone())
            } else {
                (
                    200,
                    "text/event-stream",
                    "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"\"}]}\n\ndata: [DONE]\n\n".to_string(),
                )
            };
            let resp = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: {ct}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes());
        }
    });
    (base, seen)
}

#[tokio::test]
async fn intra_provider_failover_never_crosses_lane() {
    let (base, seen) = buddy_stub();
    let dir = std::env::temp_dir().join(format!(
        "buddy-failover-{}-{}",
        std::process::id(),
        crate::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = crate::Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..crate::Config::default()
    };
    let state = crate::build_state(&config);
    for (provider, access) in [
        ("codebuddy-cn", "cn-first"),
        ("codebuddy-cn", "cn-second"),
        ("codebuddy-intl", "intl-never"),
    ] {
        let mut guard = state.providers.lock().expect("providers");
        guard
            .as_mut()
            .expect("store")
            .import_oauth(
                &crate::providers::oauth::OAuthImport {
                    id_prefix: &format!("{provider}-"),
                    provider,
                    auth_type: "oauth",
                    name: provider,
                    access,
                    refresh: "",
                    email: "",
                    machine_id: "",
                    expires_at_ms: 0,
                    data: "{}",
                },
                crate::now_ms(),
            )
            .expect("import");
    }
    let model = crate::ModelDef {
        id: "cbcn/glm-5.2".into(),
        source: "codebuddy-cn".into(),
        ..Default::default()
    };
    let parsed = json!({"model":"cbcn/glm-5.2","stream":false,
        "messages":[{"role":"user","content":"hello"}]});
    let capture = crate::new_provider_capture();
    // disable_fallback=true: cross-provider off, the
    // same-provider walk still runs.
    let reply = send_chat_at(&state, Some(&base), &model, &parsed, true, &capture)
        .await
        .unwrap_or_else(|e| panic!("send: {} {}", e.status, e.message));
    assert_eq!(reply.status, 200);
    assert!(String::from_utf8_lossy(&reply.body).contains("\"hi\""));
    let seen = seen.lock().expect("seen");
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(seen[0].contains("Bearer cn-first"), "{}", seen[0]);
    assert!(seen[1].contains("Bearer cn-second"), "{}", seen[1]);
    assert!(
        seen.iter().all(|r| !r.contains("intl-never")),
        "cross-lane dial: {seen:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn buddy_effort_max_normalized_from_output_config() {
    let parsed = json!({"output_config":{"effort":"max"},
        "messages":[{"role":"user","content":"hi"}]});
    let code = transform_codebuddy_body(&parsed, "glm");
    assert_eq!(code["reasoning_effort"], "max");
    assert!(code.get("output_config").is_none());
    let work = transform_workbuddy_body(&parsed, "glm");
    assert_eq!(work["reasoning_effort"], "max");
    assert!(work.get("output_config").is_none());
}

#[tokio::test]
async fn plain_400_does_not_dial_every_account() {
    // Request-shaped 400: every account would reject it
    // identically — walk must stop at the first.
    let (base, seen) = buddy_stub_first(400, "{\"error\":{\"message\":\"bad request\"}}");
    let dir = std::env::temp_dir().join(format!(
        "buddy-400-{}-{}",
        std::process::id(),
        crate::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = crate::Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..crate::Config::default()
    };
    let state = crate::build_state(&config);
    for access in ["cn-first", "cn-second"] {
        let mut guard = state.providers.lock().expect("providers");
        guard
            .as_mut()
            .expect("store")
            .import_oauth(
                &crate::providers::oauth::OAuthImport {
                    id_prefix: "codebuddy-cn-",
                    provider: "codebuddy-cn",
                    auth_type: "oauth",
                    name: "codebuddy-cn",
                    access,
                    refresh: "",
                    email: "",
                    machine_id: "",
                    expires_at_ms: 0,
                    data: "{}",
                },
                crate::now_ms(),
            )
            .expect("import");
    }
    let model = crate::ModelDef {
        id: "cbcn/glm-5.2".into(),
        source: "codebuddy-cn".into(),
        ..Default::default()
    };
    let parsed = json!({"model":"cbcn/glm-5.2","stream":false,"messages":[{"role":"user","content":"hello"}]});
    let capture = crate::new_provider_capture();
    let reply = send_chat_at(&state, Some(&base), &model, &parsed, false, &capture)
        .await
        .unwrap_or_else(|e| panic!("send: {} {}", e.status, e.message));
    assert_eq!(reply.status, 400);
    assert_eq!(
        seen.lock().expect("seen").len(),
        1,
        "400 must not dial all accounts"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
