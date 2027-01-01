//! Forward/translate/probe tests (moved from inline `mod tests`).

use crate::tests::support::{call, futures_join, reply};
use crate::*;

#[test]
fn combo_exec_cfg_and_disabled_and_legs() {
    let raw: serde_json::Map<String, Value> = serde_json::from_value(json!({
        "comboStrategies": {"panel": {
            "strategy": "fusion", "judgeModel": "oc/judge-free",
            "smartPolicy": "Strict", "sessionSticky": false,
            "confidenceThreshold": 0.7, "routerModel": "oc/router-free"
        }},
        "comboMeta": {"panel": {
            "customPrompt": "be terse", "fallbackStatusCodes": [400, 429]
        }},
        "disabledModels": {"oc": ["gone-free"], "kilocode": ["kc/dead-free"]}
    }))
    .expect("raw map");
    let cfg = parse_combo_exec_cfg(&raw, "panel");
    assert_eq!(cfg.judge_model, "oc/judge-free");
    assert_eq!(cfg.smart_policy, "strict");
    assert_eq!(cfg.session_sticky, Some(false));
    assert_eq!(cfg.confidence_threshold, Some(0.7));
    assert_eq!(cfg.router_model, "oc/router-free");
    assert_eq!(cfg.custom_prompt, "be terse");
    assert_eq!(cfg.fallback_codes, Some(vec![400, 429]));
    let zen = ModelDef {
        id: "gone-free".to_string(),
        source: "zen".to_string(),
        ..ModelDef::default()
    };
    let kilo = ModelDef {
        id: "dead-free".to_string(),
        source: "kilo".to_string(),
        ..ModelDef::default()
    };
    assert!(model_disabled(&raw, &zen));
    assert!(model_disabled(&raw, &kilo));
    assert!(failover::strategy_honoured("fusion"));
    assert!(failover::strategy_honoured("smart"));
    let leg = ActivityLeg {
        model: "a-free".to_string(),
        upstream: "zen".to_string(),
        connection_id: String::new(),
        input_tokens: 1,
        output_tokens: 2,
        cached_tokens: 0,
        cost: 0.0,
        duration_ms: 3,
        status: "ok".to_string(),
        status_code: None,
        context_window: None,
        max_output_tokens: None,
        upstream_error: String::new(),
        response_headers: std::collections::BTreeMap::new(),
        ..Default::default()
    };
    let attached = attach_legs(Err(forward_error(503, "x".to_string())), vec![leg]);
    assert!(matches!(attached, Err(error) if error.extra_activity.len() == 1));
}

async fn zen_leg(
    store: &std::sync::Arc<tokio::sync::Mutex<ZenIdentityStore>>,
    barrier: &std::sync::Arc<tokio::sync::Barrier>,
    plan: &router_providers::zen_executor::AttemptPlan,
    headers: BTreeMap<String, String>,
    generation: u64,
) -> Result<router_providers::zen_executor::ZenOutcome, String> {
    let generation_cell = std::sync::Arc::new(Mutex::new(generation));
    let rotate = move |prev: BTreeMap<String, Vec<String>>| {
        let store = store.clone();
        let generation_cell = generation_cell.clone();
        async move {
            let expected = generation_cell.lock().map_or(0, |g| *g);
            let mut guard = store.lock().await;
            let (headers, _variant, current) = guard.rotate_cas(&prev, expected, now_ms())?;
            if let Ok(mut cell) = generation_cell.lock() {
                *cell = current;
            }
            Ok(headers)
        }
    };
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let send = move |_url: String, _headers: BTreeMap<String, String>, _payload: Vec<u8>| {
        let barrier = barrier.clone();
        let calls = calls.clone();
        async move {
            let n = calls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // Both legs must be in flight together.
                barrier.wait().await;
                Ok((429, BTreeMap::new(), b"rate limited".to_vec()))
            } else {
                Ok((
                    200,
                    BTreeMap::from([("content-type".to_string(), "application/json".to_string())]),
                    br#"{"choices":[{"message":{"content":"ok"}}]}"#.to_vec(),
                ))
            }
        }
    };
    execute_zen(
        crate::ZenAttempt {
            url: "https://example.invalid/chat",
            plan,
            wire_api: "chat",
            headers,
            free_auth: true,
            rotation_disabled: false,
        },
        rotate,
        send,
    )
    .await
}

/// Identity-lock refactor fixture (Pax blocker): two Zen
/// legs execute truly in parallel (barrier in fake send;
/// a store lock held across HTTP would deadlock into the
/// timeout), both 429, and CAS rotation mints exactly
/// once — the stale leg adopts the newer identity, no
/// rotation or burned session is lost.
#[tokio::test]
async fn parallel_zen_legs_cas_rotation() {
    let dir = std::env::temp_dir().join(format!("zen-cas-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let store = std::sync::Arc::new(tokio::sync::Mutex::new(ZenIdentityStore::new(dir.clone())));
    let (headers, generation) = {
        let mut guard = store.lock().await;
        guard.ua_env = String::new();
        guard.rotation_env = String::new();
        let headers = guard.opencode_headers(None, false, now_ms());
        let headers: BTreeMap<String, String> = headers
            .into_iter()
            .map(|(k, v)| (k.to_lowercase(), v))
            .collect();
        (headers, guard.generation)
    };
    let burned = headers["x-opencode-session"].clone();
    let body = parse_request_body(r#"{"model":"x","messages":[{"role":"user","content":"hi"}]}"#)
        .expect("parse");
    let plan = attempt_plan(&body, "big-pickle", "chat", 0, false, &burned);
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let both = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        futures_join(
            zen_leg(&store, &barrier, &plan, headers.clone(), generation),
            zen_leg(&store, &barrier, &plan, headers, generation),
        ),
    )
    .await
    .expect("parallel legs must not serialize on the store lock");
    assert_eq!(both.0.expect("leg a").status, 200);
    assert_eq!(both.1.expect("leg b").status, 200);
    let guard = store.lock().await;
    assert_eq!(guard.rotation_count, 1, "exactly one mint");
    assert_eq!(guard.burned, burned, "burned session preserved");
    assert_ne!(
        guard.cached.as_ref().map(|i| i.session.clone()),
        Some(burned),
        "adopted identity is the rotated one"
    );
    drop(guard);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn providers_expose_stored_config_without_key() {
    // Isolated data dir: Config::default() resolves under
    // the real HOME, whose stored config could shadow the
    // fixture (env-dependent failure).
    let dir = std::env::temp_dir().join(format!(
        "providers-stored-config-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    // Existing-install marker: a fresh data dir seeds the
    // default-password login, which would 401 this read.
    std::fs::write(dir.join("config.json"), "{}").expect("config marker");
    let mut config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    let (stored, invalid) = router_core::config_store::load_from_bytes(Some(
        br#"{"combos":[{"name":"fast","models":["big-pickle"]}],
             "retry":{"maxRetries":5},"kiloApiKey":"secret-key"}"#,
    ));
    assert!(!invalid);
    config.stored = stored;
    let (status, text) = call(&config, "GET", "/api/providers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains(r#""name":"fast""#), "{text}");
    assert!(text.contains(r#""maxRetries":5"#), "{text}");
    assert!(text.contains(r#""kiloApiKeySet":true"#), "{text}");
    assert!(!text.contains("secret-key"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn health_ok_and_bansos_routes_removed() {
    let dir = std::env::temp_dir().join(format!("dashboard-reads-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    // 9router-go HealthBody shape (bansos handleHealth
    // payload removed 2026-12-22, Jayden source rule).
    let (status, text) = call(&config, "GET", "/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains(r#""status":"ok""#), "{text}");
    assert!(text.contains(r#""stall""#), "{text}");
    assert!(!text.contains("catalogReady"), "{text}");
    let (status, text) = call(&config, "GET", "/api/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(text.contains(r#""stall""#), "{text}");
    let (status, _) = call(&config, "OPTIONS", "/health", None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    // /healthz dropped 2026-12-22 (neither 9router-go nor
    // bansos; Jayden: drop everything not reliable to 9router).
    let (status, _) = call(&config, "GET", "/healthz", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&config, "POST", "/health", None).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    // Removed with the actix migration (dashboard uses
    // /api/* only): every /bansos-go/* read now 404s.
    for uri in [
        "/bansos-go/status",
        "/bansos-go/usage?window=today",
        "/bansos-go/events?limit=5",
        "/bansos-go/config",
        "/bansos-go/logs?lines=1",
        "/bansos-go/doctor",
        "/bansos-go/relay",
    ] {
        let (status, _) = call(&config, "GET", uri, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pricing_overlay_parse_keeps_valid_rows() {
    let raw = serde_json::json!({
        "userModelPricing": {
            "zen": {"paid-model": {"input": 2, "output": 4, "cached": 0.2}},
            "opencode": {"bad-row": {"input": -1, "output": 4},
                         "text-row": {"input": "2"},
                         "zero-row": {"input": 0, "output": 0}},
            "broken": 42
        }
    });
    let map = raw.as_object().expect("object").clone();
    let overlay = pricing_overlay_from_raw(&map);
    // Lane spelling canonicalizes; valid row prices.
    let priced = router_core::pricing::get_pricing(
        "oc",
        "paid-model",
        &overlay,
        &router_core::pricing::SyncedPricing::empty(),
    )
    .expect("overlay row");
    assert!((priced.input_per_1m - 2.0).abs() < 1e-12);
    // Negative/text/zero rows dropped, not fatal.
    assert!(
        router_core::pricing::get_pricing(
            "opencode",
            "bad-row",
            &overlay,
            &router_core::pricing::SyncedPricing::empty()
        )
        .is_none()
    );
    assert!(
        router_core::pricing::get_pricing(
            "opencode",
            "text-row",
            &overlay,
            &router_core::pricing::SyncedPricing::empty()
        )
        .is_none()
    );
    assert!(
        router_core::pricing::get_pricing(
            "opencode",
            "zero-row",
            &overlay,
            &router_core::pricing::SyncedPricing::empty()
        )
        .is_none()
    );
}

#[test]
fn responses_wire_reply_decodes_to_chat() {
    let request = TtValue::parse(r#"{"model":"big-pickle"}"#).expect("parse");
    let (status, content_type, body) = transform_chat_reply(
        reply(
            200,
            "application/json",
            r#"{"id":"resp_1","output":[{"type":"message","content":[{"type":"output_text","text":"hi"}]}],"usage":{"input_tokens":3,"output_tokens":1}}"#,
            true,
        ),
        &request,
    );
    assert_eq!(status, 200);
    assert_eq!(content_type.as_deref(), Some("application/json"));
    let text = String::from_utf8(body).expect("utf8");
    assert!(text.contains(r#""content":"hi""#), "{text}");
    assert!(text.contains(r#""prompt_tokens":3"#), "{text}");
}

#[test]
fn probe_verdict_reads_folded_sse_reply() {
    // Device probe 2026-12-22: Zen forces SSE upstream
    // for stream:false; judging the raw body read a
    // healthy model as "HTTP 200: empty reply".
    let request = TtValue::parse(r#"{"model":"big-pickle","stream":false}"#).expect("parse");
    let sse = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let (status, _, body) =
        transform_chat_reply(reply(200, "text/event-stream", sse, false), &request);
    let verdict = probe_verdict(status, &body, 12);
    assert_eq!(verdict["ok"], json!(true), "{verdict}");
    assert_eq!(verdict["status"], json!(200));
    // Reasoning-only length-limited fold passes with note.
    let sse = "data: {\"choices\":[{\"delta\":{\"reasoning\":\"thinking\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
    let (status, _, body) =
        transform_chat_reply(reply(200, "text/event-stream", sse, false), &request);
    let verdict = probe_verdict(status, &body, 12);
    assert_eq!(verdict["ok"], json!(true), "{verdict}");
    assert_eq!(
        verdict["note"],
        json!("reasoning-only response (length-limited)")
    );
}

#[test]
fn probe_verdict_failure_shapes() {
    let empty = probe_verdict(200, b"", 5);
    assert_eq!(empty["ok"], json!(false));
    assert_eq!(
        empty["error"],
        json!("Provider returned no completion choices for this model")
    );
    let envelope = probe_verdict(200, br#"{"error":{"message":"quota exhausted"}}"#, 5);
    assert_eq!(envelope["error"], json!("quota exhausted"));
    let http = probe_verdict(429, br#"{"error":{"message":"slow down"}}"#, 5);
    assert_eq!(http["error"], json!("HTTP 429: slow down"));
    assert_eq!(http["status"], json!(429));
    let content = probe_verdict(
        200,
        br#"{"choices":[{"message":{"content":"hi"},"finish_reason":"stop"}]}"#,
        5,
    );
    assert_eq!(content["ok"], json!(true));
    assert_eq!(content["content"], json!("hi"), "reply text rides along");
    // Empty content (thinking-only stop) is a named failure,
    // never an invisible pass.
    let blank = probe_verdict(
        200,
        br#"{"choices":[{"message":{"content":"","reasoning":"thinking"},"finish_reason":"stop"}]}"#,
        5,
    );
    assert_eq!(blank["ok"], json!(false));
    assert_eq!(
        blank["error"],
        json!("Provider returned empty content for this model")
    );
}

#[test]
fn streamed_chat_reply_filters_injected_tools() {
    let request = TtValue::parse(r#"{"model":"big-pickle","stream":true}"#).expect("parse");
    let body = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"shell\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n";
    let (_, _, body) = transform_chat_reply(reply(200, "text/event-stream", body, false), &request);
    let text = String::from_utf8(body).expect("utf8");
    assert!(!text.contains("shell"), "{text}");
    assert!(text.contains(r#""finish_reason":"stop""#), "{text}");
    assert!(text.contains("[DONE]"), "{text}");
}

#[test]
fn streamed_kilo_reply_keeps_tool_calls() {
    // T0: caller-tools filter is Zen-gate logic only.
    let request = TtValue::parse(r#"{"model":"kilo-auto/free","stream":true}"#).expect("parse");
    let body = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"shell\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n";
    let mut kilo = reply(200, "text/event-stream", body, false);
    kilo.source = "kilo".to_string();
    let (_, _, body) = transform_chat_reply(kilo, &request);
    let text = String::from_utf8(body).expect("utf8");
    assert!(text.contains("shell"), "{text}");
}

#[test]
fn stream_request_json_completion_raised_to_sse() {
    // Harry omp: stream:true answered plain JSON rendered
    // as no stream. JSON completion must raise to SSE
    // chunks (role/content/tool/finish/[DONE]) with an
    // event-stream content type, usage only when asked.
    let request = TtValue::parse(
        r#"{"model":"gemini/gemini-helium","stream":true,"stream_options":{"include_usage":true}}"#,
    )
    .expect("parse");
    let mut gemini = reply(
        200,
        "application/json",
        r#"{"id":"chatcmpl-9","created":7,"model":"gemini-helium","choices":[{"message":{"role":"assistant","content":"hello","reasoning_content":"think","tool_calls":[{"id":"c1","type":"function","function":{"name":"read","arguments":"{}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#,
        false,
    );
    gemini.source = "gemini".to_string();
    let (status, content_type, body) = transform_chat_reply(gemini, &request);
    assert_eq!(status, 200);
    assert_eq!(content_type.as_deref(), Some("text/event-stream"));
    let text = String::from_utf8(body).expect("utf8");
    assert!(text.starts_with("data: {"), "{text}");
    assert!(
        text.contains(r#""object":"chat.completion.chunk""#),
        "{text}"
    );
    assert!(text.contains(r#""role":"assistant""#), "{text}");
    assert!(text.contains(r#""reasoning_content":"think""#), "{text}");
    assert!(text.contains(r#""content":"hello""#), "{text}");
    assert!(text.contains(r#""name":"read""#), "{text}");
    assert!(text.contains(r#""finish_reason":"tool_calls""#), "{text}");
    assert!(text.contains(r#""total_tokens":5"#), "{text}");
    assert!(text.trim_end().ends_with("data: [DONE]"), "{text}");
    // SSE body under a wrong content-type normalizes too.
    let sse =
        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\n";
    let (_, content_type, body) =
        transform_chat_reply(reply(200, "application/json", sse, false), &request);
    assert_eq!(content_type.as_deref(), Some("text/event-stream"));
    assert!(
        String::from_utf8(body).expect("utf8").contains("[DONE]"),
        "terminator guaranteed"
    );
    // Responses-wire JSON + stream also raises to SSE.
    let (_, content_type, body) = transform_chat_reply(
        reply(
            200,
            "application/json",
            r#"{"id":"resp_1","output":[{"type":"message","content":[{"type":"output_text","text":"hi"}]}]}"#,
            true,
        ),
        &request,
    );
    assert_eq!(content_type.as_deref(), Some("text/event-stream"));
    assert!(
        String::from_utf8(body)
            .expect("utf8")
            .contains(r#""content":"hi""#),
        "responses content in SSE delta"
    );
}

#[test]
fn folded_kilo_reply_keeps_tool_calls() {
    // TR0 fold regression guard: Kilo non-stream SSE fold
    // passes calls verbatim (None caller-tools on Zen drops).
    let request = TtValue::parse(r#"{"model":"kilo-auto/free"}"#).expect("parse");
    let body = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"shell\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n";
    let mut kilo = reply(200, "text/event-stream", body, false);
    kilo.source = "kilo".to_string();
    let (_, _, body) = transform_chat_reply(kilo, &request);
    let text = String::from_utf8(body).expect("utf8");
    assert!(text.contains("shell"), "{text}");
    assert!(text.contains("tool_calls"), "{text}");
}

#[test]
fn anthropic_reply_shapes() {
    let chat_body = TtValue::parse(r#"{"model":"big-pickle","messages":[]}"#).expect("parse");
    let (content_type, body) = transform_anthropic_reply(
        &reply(
            200,
            "application/json",
            r#"{"id":"x","choices":[{"message":{"content":"yo"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#,
            false,
        ),
        &chat_body,
        false,
        0,
        &router_core::pricing::PricingSeed::default(),
    )
    .expect("transform");
    assert_eq!(content_type, "application/json");
    let text = String::from_utf8(body).expect("utf8");
    assert!(text.contains(r#""type":"message""#), "{text}");
    assert!(text.contains(r#""text":"yo""#), "{text}");

    let chunk = "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let (content_type, body) = transform_anthropic_reply(
        &reply(200, "text/event-stream", chunk, false),
        &chat_body,
        true,
        0,
        &router_core::pricing::PricingSeed::default(),
    )
    .expect("transform stream");
    assert_eq!(content_type, "text/event-stream");
    let text = String::from_utf8(body).expect("utf8");
    assert!(text.contains("event: message_start"), "{text}");
    assert!(text.contains("text_delta"), "{text}");
    assert!(text.contains("event: message_stop"), "{text}");
}

#[test]
fn responses_reply_shapes() {
    let chat_body = TtValue::parse(r#"{"model":"big-pickle","messages":[]}"#).expect("parse");
    let (content_type, body) = transform_responses_reply(
        &reply(
            200,
            "application/json",
            r#"{"id":"x","choices":[{"message":{"content":"yo"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#,
            false,
        ),
        &chat_body,
        false,
        &[],
    )
    .expect("transform");
    assert_eq!(content_type, "application/json");
    let text = String::from_utf8(body).expect("utf8");
    assert!(text.contains(r#""object":"response""#), "{text}");
    assert!(text.contains(r#""text":"yo""#), "{text}");

    let chunk = "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let (content_type, body) = transform_responses_reply(
        &reply(200, "text/event-stream", chunk, false),
        &chat_body,
        true,
        &[],
    )
    .expect("transform stream");
    assert_eq!(content_type, "text/event-stream");
    let text = String::from_utf8(body).expect("utf8");
    assert!(text.contains("response.created"), "{text}");
    assert!(text.contains("hi"), "{text}");
    assert!(text.contains("response.completed"), "{text}");

    // CustomToolNames threading: a declared custom tool's
    // call replays as custom_tool_call_input, not arguments.
    let chunk = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"exec\",\"arguments\":\"{\\\"input\\\":\\\"ls\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n";
    let (_, body) = transform_responses_reply(
        &reply(200, "text/event-stream", chunk, false),
        &chat_body,
        true,
        &["exec".to_string()],
    )
    .expect("transform custom stream");
    let text = String::from_utf8(body).expect("utf8");
    assert!(
        text.contains("response.custom_tool_call_input.done"),
        "{text}"
    );
    assert!(text.contains(r#""type":"custom_tool_call""#), "{text}");
    assert!(text.contains(r#""input":"ls""#), "{text}");
    assert!(!text.contains("function_call_arguments"), "{text}");
}

#[tokio::test]
async fn responses_rejects_bad_body() {
    for (body, needle) in [
        ("not json", "invalid JSON body"),
        (r#"{"input":"hi"}"#, "missing required field: model"),
        (r#"{"model":"m"}"#, "missing required field: input"),
    ] {
        let (status, text) = call(&Config::default(), "POST", "/v1/responses", Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(text.contains(needle), "{text}");
        assert!(text.contains(r#"{"error":{"message":"#), "{text}");
    }
}

#[tokio::test]
async fn messages_rejects_bad_body() {
    let (status, text) = call(
        &Config::default(),
        "POST",
        "/v1/messages",
        Some(r#"{"model":"m"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(text.contains("missing required field: messages"), "{text}");
    assert!(text.contains("invalid_request_error"), "{text}");
}

#[tokio::test]
async fn caveman_levels_round_trip_put_restart() {
    // Device nit c8aabd9: stale flat twin must not
    // shadow PUT. Caveman v5.1.0 modes survive
    // PUT -> persist -> reload; legacy lite/full/
    // ultra/wenyan* resolve; cavemanLanguage drops.
    let dir = std::env::temp_dir().join(format!("caveman-level-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let seed = br#"{"cavemanEnabled":true,"cavemanLevel":"wenyan-ultra","cavemanLanguage":"id"}"#;
    std::fs::write(dir.join("config.json"), seed).expect("seed writes");
    let (stored, invalid) = router_core::config_store::load_from_bytes(Some(seed));
    assert!(!invalid);
    let config = Config {
        data_dir: dir.clone(),
        stored,
        ..Config::default()
    };
    for (index, (level, healed)) in [
        ("wenyan-ultra", "megacave"),
        ("caveman", "caveman"),
        ("ultracave", "ultracave"),
        ("megacave", "megacave"),
        ("lite", "caveman"),
        ("full", "caveman"),
        ("ultra", "ultracave"),
        ("wenyan", "megacave"),
    ]
    .iter()
    .enumerate()
    {
        let input_mode = index % 2 == 0;
        let body = json!({
            "cavemanEnabled": true,
            "cavemanLevel": level,
            "cavemanInputMode": input_mode,
            "cavemanLanguage": "id",
        })
        .to_string();
        let (status, _) = call(&config, "PUT", "/api/settings", Some(&body)).await;
        assert_eq!(status, StatusCode::OK, "PUT {level}");
        // Restart read: reload the persisted file fresh.
        let persisted = std::fs::read(dir.join("config.json")).expect("persisted");
        let (reloaded, invalid) = router_core::config_store::load_from_bytes(Some(&persisted));
        assert!(!invalid, "reload {level}");
        assert_eq!(reloaded.plugins.caveman.level, *healed, "level {level}");
        assert!(reloaded.plugins.caveman.enabled, "enabled {level}");
        let restarted = Config {
            data_dir: dir.clone(),
            stored: reloaded,
            ..Config::default()
        };
        let (status, text) = call(&restarted, "GET", "/api/settings", None).await;
        assert_eq!(status, StatusCode::OK);
        let view: Value = serde_json::from_str(&text).expect("settings json");
        assert_eq!(view["cavemanLevel"], json!(healed), "view {level}");
        assert!(view.get("cavemanLanguage").is_none(), "language {level}");
        assert_eq!(
            view["cavemanInputMode"],
            json!(input_mode),
            "inputMode {level}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Local JA4 capture evidence (no echo service, no MITM):
/// dial a loopback TCP listener with the Bun-fingerprint
/// client, read the raw ClientHello, and check the JA4
/// fields. IP literal => no SNI, so JA4 second char is
/// `i` where production (domain SNI) reads `t13d1713h1`.
#[tokio::test]
async fn ja4_local_client_hello_capture() {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let capture = std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        sock.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .expect("timeout");
        let mut buf = vec![0u8; 8192];
        let mut filled = 0;
        while filled < 5 {
            filled += sock.read(&mut buf[filled..]).expect("read record");
        }
        let record_len = usize::from(u16::from_be_bytes([buf[3], buf[4]]));
        while filled < 5 + record_len {
            let n = sock.read(&mut buf[filled..]).expect("read hello");
            assert!(n > 0, "eof mid-ClientHello");
            filled += n;
        }
        buf.truncate(5 + record_len);
        buf
    });
    let client = router_providers::fingerprint::bun_client().expect("client");
    // Handshake will fail (listener is not TLS); we only
    // need the ClientHello it sends first.
    let _ = client
        .get(format!("https://127.0.0.1:{port}/"))
        .send()
        .await;
    let hello = capture.join().expect("capture thread");
    assert_eq!(hello[0], 22, "TLS handshake record");
    // ClientHello body: record(5) + handshake hdr(4) +
    // version(2) + random(32) + session id(len-prefixed).
    let mut at = 5 + 4 + 2 + 32;
    at += 1 + usize::from(hello[at]);
    let ciphers_len = usize::from(u16::from_be_bytes([hello[at], hello[at + 1]]));
    let cipher_count = ciphers_len / 2;
    at += 2 + ciphers_len;
    at += 1 + usize::from(hello[at]); // compression methods
    let ext_len = usize::from(u16::from_be_bytes([hello[at], hello[at + 1]]));
    at += 2;
    let ext_end = at + ext_len;
    let mut ext_types = Vec::new();
    let mut alpn = Vec::new();
    while at + 4 <= ext_end {
        let kind = u16::from_be_bytes([hello[at], hello[at + 1]]);
        let len = usize::from(u16::from_be_bytes([hello[at + 2], hello[at + 3]]));
        if kind == 16 {
            alpn = hello[at + 4..at + 4 + len].to_vec();
        }
        ext_types.push(kind);
        at += 4 + len;
    }
    assert_eq!(cipher_count, 17, "JA4 cipher count");
    // 12 here + SNI (absent for an IP literal) = the 13
    // in production JA4 t13d1713h1.
    assert_eq!(ext_types.len(), 12, "extension count: {ext_types:?}");
    assert!(!ext_types.contains(&0), "no SNI for IP literal (JA4 i)");
    assert!(
        alpn.windows(8).any(|w| w == b"http/1.1"),
        "ALPN http/1.1 (JA4 h1): {alpn:?}"
    );
}
