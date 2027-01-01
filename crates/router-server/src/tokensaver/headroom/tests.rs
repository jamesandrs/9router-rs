use super::*;

fn raw(text: &str) -> Map<String, Json> {
    serde_json::from_str(text).unwrap()
}

fn body_with(content: &str) -> Value {
    Value::parse(&format!(
        "{{\"model\":\"m\",\"messages\":[{{\"role\":\"user\",\"content\":\"{content}\"}}]}}"
    ))
    .unwrap()
}

#[test]
fn config_defaults_and_clamps() {
    let cfg = Config::from_raw(&raw("{}"));
    assert!(!cfg.enabled);
    assert_eq!(cfg.engine, Engine::Builtin);
    assert_eq!(cfg.url, DEFAULT_URL);
    assert_eq!(cfg.timeout_ms, DEFAULT_TIMEOUT_MS);
    assert!(!cfg.active_external());
    let cfg = Config::from_raw(&raw(
        "{\"headroomEnabled\":true,\"headroomEngine\":\"external\",\
         \"headroomUrl\":\" http://127.0.0.1:9999/ \",\"headroomTimeoutMs\":999999}",
    ));
    assert!(cfg.active_external());
    assert_eq!(cfg.url, "http://127.0.0.1:9999");
    assert_eq!(cfg.timeout_ms, MAX_TIMEOUT_MS);
    let cfg = Config::from_raw(&raw(
        "{\"headroomEnabled\":true,\"headroomEngine\":\"bogus\",\"headroomTimeoutMs\":0}",
    ));
    assert_eq!(cfg.engine, Engine::Builtin);
    assert_eq!(cfg.timeout_ms, DEFAULT_TIMEOUT_MS);
    assert!(is_loopback_url("http://localhost:8787"));
    assert!(is_loopback_url("http://[::1]:8787"));
    assert!(!is_loopback_url("http://headroom:8787"));
}

#[test]
fn unsafe_bodies_never_sent() {
    let plain = body_with("hello");
    assert!(!unsafe_for_compression(&plain));
    let error = Value::parse(
        "{\"messages\":[{\"role\":\"tool\",\"tool_call_id\":\"1\",\"is_error\":true,\
         \"content\":\"boom\"}]}",
    )
    .unwrap();
    assert!(unsafe_for_compression(&error));
    // Unknown tool result: no call name resolves.
    let unknown = Value::parse(
        "{\"messages\":[{\"role\":\"tool\",\"tool_call_id\":\"1\",\"content\":\"x\"}]}",
    )
    .unwrap();
    assert!(unsafe_for_compression(&unknown));
    // Known command tool with a resolving call is safe.
    let known = Value::parse(
        "{\"messages\":[{\"role\":\"assistant\",\"tool_calls\":[{\"id\":\"1\",\
         \"type\":\"function\",\"function\":{\"name\":\"bash\",\"arguments\":\"{}\"}}]},\
         {\"role\":\"tool\",\"tool_call_id\":\"1\",\"content\":\"ok\"}]}",
    )
    .unwrap();
    assert!(!unsafe_for_compression(&known));
    // Protected tool result is unsafe even when named.
    let protected = Value::parse(
        "{\"messages\":[{\"role\":\"assistant\",\"content\":[{\"type\":\"tool_use\",\
         \"id\":\"1\",\"name\":\"Read\",\"input\":{}}]},{\"role\":\"user\",\"content\":\
         [{\"type\":\"tool_result\",\"tool_use_id\":\"1\",\"content\":\"file\"}]}]}",
    )
    .unwrap();
    assert!(unsafe_for_compression(&protected));
    // read_file/write_file are protected exactly as in
    // RTK (they were once "known command tools" here).
    for name in ["read_file", "write_file", "view_file", "glob"] {
        let body = Value::parse(&format!(
            "{{\"messages\":[{{\"role\":\"assistant\",\"tool_calls\":[{{\"id\":\"1\",\
             \"type\":\"function\",\"function\":{{\"name\":\"{name}\",\"arguments\":\"{{}}\"}}}}]}},\
             {{\"role\":\"tool\",\"tool_call_id\":\"1\",\"content\":\"ok\"}}]}}"
        ))
        .unwrap();
        assert!(unsafe_for_compression(&body), "{name}");
    }
}

#[test]
fn reply_guards() {
    let long = "word ".repeat(200);
    let body = body_with(&long);
    let messages = match body.get("messages") {
        Some(Value::Array(items)) => items.clone(),
        _ => unreachable!(),
    };
    let good = "{\"messages\":[{\"role\":\"user\",\"content\":\"short\"}],\"tokens_saved\":42}";
    let out = accept_reply(&body, &messages, good.as_bytes()).unwrap();
    assert_eq!(out.tokens_saved, 42);
    assert!(out.body.to_json_string().contains("\"short\""));
    // Skipped / CCR / non-positive / phantom gain /
    // role drift all fail open.
    for reply in [
        "{\"messages\":[{\"role\":\"user\",\"content\":\"s\"}],\"compression_skipped\":true}",
        "{\"messages\":[{\"role\":\"user\",\"content\":\"<<ccr:abc>>\"}]}",
        "{\"messages\":[{\"role\":\"user\",\"content\":\"s\"}],\"ccr_hashes\":[\"x\"]}",
        "{\"messages\":[{\"role\":\"user\",\"content\":\"s\"}],\"tokens_saved\":0}",
        "{\"messages\":[{\"role\":\"assistant\",\"content\":\"s\"}]}",
        "{\"messages\":[]}",
        "not json",
    ] {
        assert!(
            accept_reply(&body, &messages, reply.as_bytes()).is_none(),
            "{reply}"
        );
    }
    let phantom = format!(
        "{{\"messages\":[{{\"role\":\"user\",\"content\":\"{long}\"}}],\"tokens_saved\":999}}"
    );
    assert!(accept_reply(&body, &messages, phantom.as_bytes()).is_none());
}

// One-shot loopback headroom stub: /health 200,
// /v1/compress shrinks the user content.
fn serve_stub() -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for _ in 0..3 {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut buf = [0u8; 16384];
            let read = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..read]);
            let (status, reply) = if request.contains("/health") {
                (200, "{\"ok\":true}".to_string())
            } else if request.contains("/dashboard") {
                (200, "<html>dash</html>".to_string())
            } else {
                assert!(request.contains("\"mode\":\"lossy_inline\""), "{request}");
                (
                    200,
                    "{\"messages\":[{\"role\":\"user\",\"content\":\"short\"}],\
                     \"tokens_saved\":100}"
                        .to_string(),
                )
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            );
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn external_roundtrip_probe_and_proxy() {
    let cfg = Config {
        enabled: true,
        engine: Engine::External,
        url: serve_stub(),
        timeout_ms: 2_000,
    };
    assert!(probe_running(&cfg).await);
    let body = body_with(&"word ".repeat(200));
    let out = compress_external(&body, "m", &cfg).await.unwrap();
    assert_eq!(out.tokens_saved, 100);
    assert!(out.body.to_json_string().contains("\"short\""));
    let page = proxy_get(&cfg, "dashboard", None).await.unwrap();
    assert_eq!(page.status, 200);
    assert!(String::from_utf8_lossy(&page.body).contains("dash"));
    // Builtin never dials.
    let builtin = Config {
        engine: Engine::Builtin,
        ..cfg.clone()
    };
    assert!(compress_external(&body, "m", &builtin).await.is_none());
}

#[tokio::test]
async fn ssrf_metadata_and_private_blocked() {
    for url in [
        "http://169.254.169.254:8787",
        "http://metadata.google.internal:8787",
        "http://192.168.1.5:8787",
        "file:///etc/passwd",
        "http://user:pass@127.0.0.1:8787",
    ] {
        let cfg = Config {
            enabled: true,
            engine: Engine::External,
            url: url.to_string(),
            timeout_ms: 500,
        };
        assert!(!probe_running(&cfg).await, "{url}");
        assert!(proxy_get(&cfg, "dashboard", None).await.is_err(), "{url}");
    }
}

#[test]
fn builtin_compresses_large_tool_result_not_silent_noop() {
    let cfg = Config {
        enabled: true,
        engine: Engine::Builtin,
        url: DEFAULT_URL.to_string(),
        timeout_ms: DEFAULT_TIMEOUT_MS,
    };
    let repeated = "same output line\n".repeat(400);
    let body = Value::parse(&format!(
        "{{\"messages\":[{{\"role\":\"assistant\",\"tool_calls\":[{{\"id\":\"1\",\"type\":\"function\",\"function\":{{\"name\":\"bash\",\"arguments\":\"{{}}\"}}}}]}},{{\"role\":\"tool\",\"tool_call_id\":\"1\",\"content\":{}}}]}}",
        serde_json::to_string(&repeated).unwrap()
    ))
    .unwrap();
    let out = compress_builtin(&body, &cfg).expect("builtin compresses");
    assert!(out.tokens_saved > 0);
    assert!(out.body.to_json_string().contains("repeated"));
    // Disabled / external / small bodies pass through.
    let off = Config {
        enabled: false,
        ..cfg.clone()
    };
    assert!(compress_builtin(&body, &off).is_none());
    let small = body_with("short");
    assert!(compress_builtin(&small, &cfg).is_none());
}
