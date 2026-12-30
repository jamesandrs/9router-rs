use super::*;
use crate::providers::oauth::OAuthImport;
use base64::Engine as _;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Stub {
    base: String,
    hits: Arc<Mutex<Vec<String>>>,
}

/// Loopback stub upstream: queued responses in order
/// (last repeats), optional per-hit delay, raw requests
/// recorded for shape assertions.
fn serve(responses: Vec<(u16, String)>, delay_ms: u64) -> Stub {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = Arc::new(Mutex::new(Vec::new()));
    let recorded = hits.clone();
    let counter = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let hits = recorded.clone();
            let counter = counter.clone();
            let responses = responses.clone();
            std::thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            let text = String::from_utf8_lossy(&buf);
                            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                                let want = head
                                    .lines()
                                    .find_map(|line| {
                                        line.to_ascii_lowercase()
                                            .strip_prefix("content-length:")
                                            .and_then(|v| v.trim().parse::<usize>().ok())
                                    })
                                    .unwrap_or(0);
                                if body.len() >= want {
                                    break;
                                }
                            }
                        }
                    }
                }
                hits.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf).to_string());
                if delay_ms > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                }
                let index = counter
                    .fetch_add(1, Ordering::SeqCst)
                    .min(responses.len() - 1);
                let (status, body) = &responses[index];
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    Stub {
        base: format!("http://{addr}"),
        hits,
    }
}

fn state(label: &str) -> (Arc<AppState>, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "oauth-refresh-{label}-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = crate::Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..crate::Config::default()
    };
    (crate::build_state(&config), dir)
}

fn import(
    state: &AppState,
    provider: &str,
    access: &str,
    refresh: &str,
    email: &str,
    expires_at_ms: i64,
    data: &str,
) -> OAuthCredentials {
    let cfg = pkce_config(provider).unwrap();
    let id = {
        let mut guard = state.providers.lock().unwrap();
        guard
            .as_mut()
            .unwrap()
            .import_oauth(
                &OAuthImport {
                    id_prefix: cfg.conn_prefix,
                    provider,
                    auth_type: "oauth",
                    name: provider,
                    access,
                    refresh,
                    email,
                    machine_id: "",
                    expires_at_ms,
                    data,
                },
                now_ms(),
            )
            .expect("import")
    };
    load(state, &id).expect("creds")
}

fn refresh_err(result: Result<OAuthCredentials, String>) -> String {
    match result {
        Ok(creds) => panic!("expected refresh error, got access {}", creds.access),
        Err(message) => message,
    }
}

fn id_token(payload: &Value) -> String {
    let encode = |v: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    format!(
        "{}.{}.sig",
        encode(&json!({"alg": "none"})),
        encode(payload)
    )
}

#[tokio::test]
async fn claude_refresh_json_keeps_omitted_refresh() {
    let (state, dir) = state("claude");
    // Due inside the 4h lead, not yet expired.
    let creds = import(
        &state,
        "claude",
        "access-old",
        "refresh-old",
        "claude-refresh@example.com",
        now_ms() + 60 * 60 * 1000,
        "",
    );
    let stub = serve(
        vec![(
            200,
            r#"{"access_token":"access-new","expires_in":3600}"#.into(),
        )],
        0,
    );
    let fresh = ensure_fresh_with(&state, creds, false, Some(&stub.base))
        .await
        .expect("refresh");
    assert_eq!(fresh.access, "access-new");
    assert_eq!(fresh.refresh, "refresh-old", "omitted refresh kept");
    let stored = load(&state, &fresh.id).unwrap();
    assert_eq!(stored.access, "access-new");
    assert_eq!(stored.refresh, "refresh-old");
    let hits = stub.hits.lock().unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].starts_with("POST /claude/token"), "{}", hits[0]);
    let body = hits[0].split("\r\n\r\n").nth(1).unwrap();
    let sent: Value = serde_json::from_str(body).expect("claude refresh is JSON");
    assert_eq!(sent["grant_type"], "refresh_token");
    assert_eq!(sent["refresh_token"], "refresh-old");
    assert_eq!(sent["client_id"], pkce_config("claude").unwrap().client_id);
    drop(hits);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn codex_refresh_form_rotates_and_stores_claims() {
    let (state, dir) = state("codex");
    let creds = import(
        &state,
        "codex",
        "access-old",
        "refresh-old",
        "",
        now_ms() + 5 * 60 * 1000,
        "",
    );
    let token = id_token(&json!({
        "email": "cx@example.com",
        "https://api.openai.com/auth": {
            "chatgpt_account_id": "acct-123",
            "chatgpt_plan_type": "plus"
        }
    }));
    let stub = serve(
        vec![(
            200,
            json!({
                "access_token": "access-new",
                "refresh_token": "refresh-new",
                "expires_in": 3600,
                "id_token": token
            })
            .to_string(),
        )],
        0,
    );
    let fresh = ensure_fresh_with(&state, creds, false, Some(&stub.base))
        .await
        .expect("refresh");
    assert_eq!(fresh.refresh, "refresh-new", "rotated refresh stored");
    assert_eq!(fresh.email, "cx@example.com");
    let stored = load(&state, &fresh.id).unwrap();
    assert_eq!(stored.refresh, "refresh-new");
    assert_eq!(data_text(&stored.data, "chatgptAccountId"), "acct-123");
    assert_eq!(data_text(&stored.data, "chatgptPlanType"), "plus");
    let hits = stub.hits.lock().unwrap();
    let body = hits[0].split("\r\n\r\n").nth(1).unwrap();
    assert!(body.contains("grant_type=refresh_token"), "{body}");
    assert!(body.contains("scope=openid+profile+email"), "{body}");
    drop(hits);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn gitlab_refresh_uses_stored_client_pair() {
    let (state, dir) = state("gitlab");
    let data = connection_data(
        "gitlab",
        "",
        "gl-client",
        "gl-secret",
        "https://git.example.com",
    );
    let creds = import(
        &state,
        "gitlab",
        "access-old",
        "refresh-old",
        "g@example.com",
        now_ms() + 60 * 1000,
        &data,
    );
    let stub = serve(
        vec![(
            200,
            r#"{"access_token":"access-new","refresh_token":"refresh-new","expires_in":7200}"#
                .into(),
        )],
        0,
    );
    let fresh = ensure_fresh_with(&state, creds, false, Some(&stub.base))
        .await
        .expect("refresh");
    assert_eq!(fresh.access, "access-new");
    let hits = stub.hits.lock().unwrap();
    assert!(hits[0].starts_with("POST /gitlab/token"), "{}", hits[0]);
    let body = hits[0].split("\r\n\r\n").nth(1).unwrap();
    assert!(body.contains("client_id=gl-client"), "{body}");
    assert!(body.contains("client_secret=gl-secret"), "{body}");
    drop(hits);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn not_due_and_single_flight() {
    let (state, dir) = state("flight");
    // Claude beyond the 4h lead: no upstream hit.
    let calm = import(
        &state,
        "claude",
        "access-calm",
        "refresh-calm",
        "c@example.com",
        now_ms() + 5 * 60 * 60 * 1000,
        "",
    );
    let stub = serve(
        vec![(
            200,
            r#"{"access_token":"access-new","expires_in":3600}"#.into(),
        )],
        400,
    );
    let same = ensure_fresh_with(&state, calm, false, Some(&stub.base))
        .await
        .expect("not due");
    assert_eq!(same.access, "access-calm");
    assert_eq!(stub.hits.lock().unwrap().len(), 0);
    // Four concurrent due refreshes share one flight.
    let due = import(
        &state,
        "codex",
        "access-old",
        "refresh-old",
        "cx@example.com",
        now_ms() + 60 * 1000,
        "",
    );
    let (a, b, c, d) = tokio::join!(
        ensure_fresh_with(&state, due.clone(), false, Some(&stub.base)),
        ensure_fresh_with(&state, due.clone(), false, Some(&stub.base)),
        ensure_fresh_with(&state, due.clone(), false, Some(&stub.base)),
        ensure_fresh_with(&state, due, false, Some(&stub.base)),
    );
    for result in [a, b, c, d] {
        assert_eq!(result.expect("flight").access, "access-new");
    }
    assert_eq!(stub.hits.lock().unwrap().len(), 1, "one upstream refresh");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn failure_cools_down_with_backoff() {
    assert_eq!(cooldown_secs(1), 30);
    assert_eq!(cooldown_secs(2), 60);
    assert_eq!(cooldown_secs(9), 900);
    let (state, dir) = state("cooldown");
    let stub = serve(
        vec![(
            400,
            r#"{"error":"invalid_grant","error_description":"refresh revoked"}"#.into(),
        )],
        0,
    );
    // Due but still valid: first failure errors, the
    // cooling retry returns the valid token, no new hit.
    let creds = import(
        &state,
        "claude",
        "access-old",
        "refresh-old",
        "cooldown@example.com",
        now_ms() + 60 * 60 * 1000,
        "",
    );
    let err = refresh_err(ensure_fresh_with(&state, creds.clone(), false, Some(&stub.base)).await);
    assert!(err.contains("token refresh returned status 400"), "{err}");
    assert!(!err.contains("refresh-old"), "secret in error: {err}");
    let kept = ensure_fresh_with(&state, creds, false, Some(&stub.base))
        .await
        .expect("cooling returns valid token");
    assert_eq!(kept.access, "access-old");
    assert_eq!(stub.hits.lock().unwrap().len(), 1);
    // Expired: cooling retry is the named cooldown error.
    let expired = import(
        &state,
        "xai",
        "access-dead",
        "refresh-dead",
        "x@example.com",
        now_ms() - 1000,
        "",
    );
    refresh_err(ensure_fresh_with(&state, expired.clone(), false, Some(&stub.base)).await);
    let err = refresh_err(ensure_fresh_with(&state, expired, false, Some(&stub.base)).await);
    assert!(err.contains("cooling down"), "{err}");
    assert_eq!(stub.hits.lock().unwrap().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn email_backfill_fills_once() {
    assert_eq!(
        parse_userinfo_email("claude", r#"{"account":{"email":"a@example.com"}}"#),
        "a@example.com"
    );
    assert_eq!(
        parse_userinfo_email("gitlab", r#"{"email":"","public_email":"g@example.com"}"#),
        "g@example.com"
    );
    assert_eq!(parse_userinfo_email("claude", r#"{"account":{}}"#), "");
    assert_eq!(
        parse_userinfo_email("codex", r#"{"email":"x@example.com"}"#),
        ""
    );
    let (state, dir) = state("backfill");
    let creds = import(
        &state,
        "claude",
        "access-live",
        "refresh-live",
        "",
        now_ms() + 60 * 60 * 1000,
        "",
    );
    let stub = serve(
        vec![(200, r#"{"account":{"email":"filled@example.com"}}"#.into())],
        0,
    );
    let filled = backfill_email_with(&state, &creds, Some(&stub.base)).await;
    assert_eq!(filled.as_deref(), Some("filled@example.com"));
    let stored = load(&state, &creds.id).unwrap();
    assert_eq!(stored.email, "filled@example.com");
    // Fill-only: a second backfill never overwrites and
    // does not even fetch.
    let again = backfill_email_with(&state, &stored, Some(&stub.base)).await;
    assert_eq!(again, None);
    let hits = stub.hits.lock().unwrap();
    assert_eq!(hits.len(), 1);
    let request = hits[0].to_ascii_lowercase();
    assert!(request.starts_with("get /claude/userinfo"), "{request}");
    assert!(
        request.contains("anthropic-beta: oauth-2025-04-20"),
        "{request}"
    );
    assert!(request.contains("authorization: bearer access-live"));
    drop(hits);
    let _ = std::fs::remove_dir_all(&dir);
}
