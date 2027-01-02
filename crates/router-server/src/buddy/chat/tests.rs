use super::*;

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
    assert_eq!(bare_model("workbuddy", "workbuddy/glm-5.2"), "glm-5.2");
    // Removed-provider prefixes never strip/resolve here.
    assert_eq!(bare_model("workbuddy", "cbcn/glm-5.2"), "cbcn/glm-5.2");
}
fn buddy_stub() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    buddy_stub_first(429, "{\"code\":6004,\"msg\":\"limit\"}")
}
fn buddy_stub_first(
    first_status: u16,
    first_body: &str,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read as _, Write as _};
    // Stub gateway: first account 429s (6004), second
    // account streams; a removed-provider account must
    // never dial.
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
            let first = req.contains("Bearer wb-first");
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
        ("workbuddy", "wb-first"),
        ("workbuddy", "wb-second"),
        // Stored removed-provider row: never dialed.
        ("codebuddy-cn", "removed-never"),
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
        id: "wb/glm-5.2".into(),
        source: "workbuddy".into(),
        ..Default::default()
    };
    let parsed = json!({"model":"wb/glm-5.2","stream":false,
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
    assert!(seen[0].contains("Bearer wb-first"), "{}", seen[0]);
    assert!(seen[1].contains("Bearer wb-second"), "{}", seen[1]);
    assert!(
        seen.iter().all(|r| !r.contains("removed-never")),
        "removed-provider dial: {seen:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn buddy_effort_max_normalized_from_output_config() {
    let parsed = json!({"output_config":{"effort":"max"},
        "messages":[{"role":"user","content":"hi"}]});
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
    for access in ["wb-first", "wb-second"] {
        let mut guard = state.providers.lock().expect("providers");
        guard
            .as_mut()
            .expect("store")
            .import_oauth(
                &crate::providers::oauth::OAuthImport {
                    id_prefix: "workbuddy-",
                    provider: "workbuddy",
                    auth_type: "oauth",
                    name: "workbuddy",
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
        id: "wb/glm-5.2".into(),
        source: "workbuddy".into(),
        ..Default::default()
    };
    let parsed =
        json!({"model":"wb/glm-5.2","stream":false,"messages":[{"role":"user","content":"hello"}]});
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
