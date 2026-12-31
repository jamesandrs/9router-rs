use std::net::IpAddr;

use serde_json::{Map, Value, json};

use super::config::{DEFAULT_TIMEOUT_MS, MAX_TIMEOUT_MS};

use super::url::{metadata_hostname, parse_hook_url, resolve_redirect};
use super::*;

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

#[test]
fn ssrf_classification() {
    // Loopback always allowed (operator local service).
    assert!(classify_ip(ip("127.0.0.1"), false).is_ok());
    assert!(classify_ip(ip("::1"), false).is_ok());
    assert!(classify_ip(ip("::ffff:127.0.0.1"), false).is_ok());
    // Metadata + link-local always blocked, even with
    // private networking allowed.
    for blocked in [
        "169.254.169.254",
        "169.254.1.1",
        "100.100.100.200",
        "fe80::1",
        "fd00:ec2::254",
        "0.0.0.0",
        "::",
        "224.0.0.1",
        "::ffff:169.254.169.254",
    ] {
        assert!(classify_ip(ip(blocked), true).is_err(), "{blocked}");
    }
    // Private blocked by default, allowed with env.
    for private in [
        "10.0.0.5",
        "172.16.1.1",
        "192.168.1.1",
        "100.64.1.1",
        "fd00::1",
    ] {
        assert!(classify_ip(ip(private), false).is_err(), "{private}");
        assert!(classify_ip(ip(private), true).is_ok(), "{private}");
    }
    assert!(classify_ip(ip("8.8.8.8"), false).is_ok());
    // Reserved/special v4 ranges: always blocked, even
    // with private networking allowed.
    for blocked in [
        "0.0.0.1",
        "0.1.2.3",
        "192.0.0.1",
        "192.0.0.170",
        "192.0.0.192",
        "240.0.0.1",
        "255.0.0.1",
    ] {
        assert!(classify_ip(ip(blocked), true).is_err(), "{blocked}");
    }
    // Transition-form embeddings of metadata are always
    // blocked: compatible, NAT64, 6to4, Teredo (server).
    for blocked in [
        "::a9fe:a9fe",
        "64:ff9b::a9fe:a9fe",
        "2002:a9fe:a9fe::",
        "2001:0:a9fe:a9fe:0:0:f7f7:f7f7",
        "::ffff:0.0.0.1",
        "64:ff9b::f000:1",
    ] {
        assert!(classify_ip(ip(blocked), true).is_err(), "{blocked}");
    }
    // Embeddings of private v4 follow allow_private:
    // compatible, NAT64, 6to4, Teredo (XOR client),
    // local-use NAT64.
    for private in [
        "::a00:1",
        "64:ff9b::a00:1",
        "2002:a00:1::",
        "2001:0:808:808:0:0:f5ff:fffe",
        "64:ff9b:1::808:808",
    ] {
        assert!(classify_ip(ip(private), false).is_err(), "{private}");
        assert!(classify_ip(ip(private), true).is_ok(), "{private}");
    }
    // Embeddings of public v4 stay dialable.
    for public in ["::808:808", "64:ff9b::808:808", "2002:808:808::"] {
        assert!(classify_ip(ip(public), false).is_ok(), "{public}");
    }
    assert!(metadata_hostname("metadata.google.internal"));
    assert!(metadata_hostname("Metadata."));
    assert!(!metadata_hostname("hooks.example.com"));
}

#[test]
fn url_parse_and_redirect() {
    let url = parse_hook_url("http://127.0.0.1:9999/hook?token=x").unwrap();
    assert_eq!(url.host, "127.0.0.1");
    assert_eq!(url.port, 9999);
    assert_eq!(url.path_query, "/hook?token=x");
    assert!(parse_hook_url("file:///etc/passwd").is_err());
    assert!(parse_hook_url("http://user:pass@127.0.0.1/").is_err());
    assert!(parse_hook_url("127.0.0.1/hook").is_err());
    let v6 = parse_hook_url("https://[::1]/h").unwrap();
    assert_eq!((v6.host.as_str(), v6.port), ("::1", 443));
    assert_eq!(
        resolve_redirect(&url, "/other"),
        "http://127.0.0.1:9999/other"
    );
    assert_eq!(resolve_redirect(&url, "next"), "http://127.0.0.1:9999/next");
    assert_eq!(
        resolve_redirect(&url, "http://169.254.169.254/latest"),
        "http://169.254.169.254/latest"
    );
}

#[test]
fn parse_lists_shape() {
    let raw: Map<String, Value> = serde_json::from_value(json!({
        "preCallHooks": [
            {"url": " http://127.0.0.1:1/a ", "timeoutMs": 999_999, "blocking": true},
            {"url": ""},
            {"timeoutMs": 5},
            "junk"
        ],
        "postCallHooks": [{"url": "https://hooks.example.com/x"}]
    }))
    .unwrap();
    let lists = from_raw(&raw);
    assert_eq!(lists.pre.len(), 1);
    assert_eq!(lists.pre[0].timeout_ms, MAX_TIMEOUT_MS);
    assert!(lists.pre[0].blocking);
    assert_eq!(lists.post[0].timeout_ms, DEFAULT_TIMEOUT_MS);
    assert!(doctor_line(&lists).contains("pre 1 post 1"));
    assert!(doctor_line(&HookLists::default()).contains("none configured"));
}

fn hook_ctx() -> HookContext {
    HookContext {
        request_id: "req-1".to_string(),
        api_key_id: "key-1".to_string(),
        model: "big-pickle".to_string(),
    }
}

fn hook(url: String, blocking: bool) -> HookConfig {
    HookConfig {
        url,
        timeout_ms: 2_000,
        blocking,
    }
}

// One-shot loopback hook server: answers each
// connection with the next queued response.
fn serve_hooks(responses: Vec<(u16, &'static str)>) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for (status, body) in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://{addr}/hook?token=secret-token")
}

/// Decision-table invariants over synthetic hook
/// outcomes, exercised through a loopback server:
/// mutation chaining, non-object ignored, verdict,
/// fail-open vs blocking. Deterministic LCG fuzz over
/// status/body shapes asserts the stage never panics,
/// never returns a non-object mutation, and a verdict
/// is always terminal.
#[tokio::test]
async fn stage_decision_table() {
    let ctx = hook_ctx();
    // Mutation chain: second hook sees first mutation.
    let url = serve_hooks(vec![
        (200, r#"{"model":"m","step":1}"#),
        (200, r#"{"model":"m","step":2}"#),
    ]);
    let out = run_stage(
        STAGE_PRE,
        &[hook(url.clone(), false), hook(url, false)],
        &ctx,
        br#"{"model":"m"}"#.to_vec(),
    )
    .await
    .unwrap();
    assert_eq!(out, br#"{"model":"m","step":2}"#.to_vec());
    // Non-object mutation ignored, original stands.
    let url = serve_hooks(vec![(200, "[1,2]"), (200, r#""text""#), (204, "")]);
    let out = run_stage(
        STAGE_PRE,
        &[
            hook(url.clone(), false),
            hook(url.clone(), false),
            hook(url, false),
        ],
        &ctx,
        br#"{"model":"m"}"#.to_vec(),
    )
    .await
    .unwrap();
    assert_eq!(out, br#"{"model":"m"}"#.to_vec());
    // Pre verdict verbatim terminal.
    let url = serve_hooks(vec![(403, r#"{"error":"no"}"#)]);
    let err = run_stage(STAGE_PRE, &[hook(url, false)], &ctx, b"{}".to_vec())
        .await
        .unwrap_err();
    assert_eq!((err.status, err.kind), (403, "hook_rejected"));
    assert_eq!(err.body, br#"{"error":"no"}"#.to_vec());
    // Post 4xx is infra failure, not verdict: fail-open
    // passes, blocking withholds with 503 hook_error.
    let url = serve_hooks(vec![(403, "no"), (500, "boom")]);
    let out = run_stage(
        STAGE_POST,
        &[hook(url.clone(), false)],
        &ctx,
        b"{}".to_vec(),
    )
    .await
    .unwrap();
    assert_eq!(out, b"{}".to_vec());
    let err = run_stage(STAGE_POST, &[hook(url, true)], &ctx, b"{}".to_vec())
        .await
        .unwrap_err();
    assert_eq!((err.status, err.kind), (503, "hook_error"));
    assert!(!String::from_utf8_lossy(&err.body).contains("secret-token"));
}

#[tokio::test]
async fn stage_ssrf_and_redirect() {
    use std::io::{Read, Write};
    let ctx = hook_ctx();
    // SSRF: metadata literal blocked before dial;
    // fail-open passes, blocking 503s, no URL in body.
    let meta = hook(
        "http://169.254.169.254/latest/meta-data?token=secret-token".to_string(),
        true,
    );
    let err = run_stage(STAGE_PRE, &[meta], &ctx, b"{}".to_vec())
        .await
        .unwrap_err();
    assert_eq!(err.status, 503);
    assert!(!String::from_utf8_lossy(&err.body).contains("169.254"));
    // Redirect to metadata revalidated + blocked.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let _ = write!(
                stream,
                "HTTP/1.1 302 X\r\nlocation: http://169.254.169.254/latest\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            );
        }
    });
    let err = run_stage(
        STAGE_PRE,
        &[hook(format!("http://{addr}/r"), true)],
        &ctx,
        b"{}".to_vec(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, 503);
}

#[tokio::test]
async fn stage_fuzz_invariants() {
    let ctx = hook_ctx();
    // Fuzz: random status/body shapes, invariants hold.
    let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let bodies: [&'static str; 6] = ["", "{}", r#"{"a":1}"#, "[1]", "null", "not json"];
    for _ in 0..240 {
        let status = [200u16, 201, 204, 301, 400, 403, 404, 500, 503][(next() % 9) as usize];
        let body = bodies[(next() % 6) as usize];
        let blocking = next() % 2 == 0;
        let stage = if next() % 2 == 0 {
            STAGE_PRE
        } else {
            STAGE_POST
        };
        let url = serve_hooks(vec![(status, body)]);
        let result = run_stage(stage, &[hook(url, blocking)], &ctx, br#"{"m":1}"#.to_vec()).await;
        match result {
            Ok(out) => {
                // Returned body is always a JSON object.
                assert!(matches!(
                    serde_json::from_slice::<Value>(&out),
                    Ok(Value::Object(_))
                ));
            }
            Err(rejection) => {
                if rejection.kind == "hook_rejected" {
                    assert_eq!(stage, STAGE_PRE);
                    assert!((400..500).contains(&rejection.status));
                } else {
                    assert_eq!(rejection.status, 503);
                    assert!(blocking);
                }
                assert!(!String::from_utf8_lossy(&rejection.body).contains("secret-token"));
            }
        }
    }
}
