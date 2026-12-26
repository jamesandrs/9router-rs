//! Streaming transform/tap tests.
//! Split from `guardrails.rs` (slice C); moves only.

use serde_json::{Map, Value, json};

use super::stream::stream_transform;
use super::stream_extract::{split_event, split_sse_events};
use super::test_support::temp_store;
use super::*;

fn target(provider: &str, model: &str, api_key_id: &str) -> Target {
    Target {
        provider: provider.to_string(),
        model: model.to_string(),
        api_key_id: api_key_id.to_string(),
    }
}

fn zen() -> Target {
    target("zen", "big-pickle", "")
}

fn kilo() -> Target {
    target("kilo", "big-pickle", "")
}

fn zen_key() -> Target {
    target("zen", "big-pickle", "k1")
}

fn zen_other() -> Target {
    target("zen", "other", "")
}

fn kilo_other() -> Target {
    target("kilo", "other", "")
}

fn chat_frame(delta: &Value) -> String {
    format!(
        "data: {}\n\n",
        json!({"id":"chatcmpl-1","object":"chat.completion.chunk","model":"big-pickle",
               "choices":[{"index":0,"delta":delta,"finish_reason":null}]})
    )
}

fn stream_contents(sse: &str, field: &str) -> String {
    let mut out = String::new();
    for event in split_sse_events(sse) {
        let (_, data) = split_event(&event);
        let Some(data) = data else { continue };
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            continue;
        };
        if let Some(choices) = value.get("choices").and_then(Value::as_array) {
            for choice in choices {
                if let Some(text) = choice
                    .get("delta")
                    .and_then(|d| d.get(field))
                    .and_then(Value::as_str)
                {
                    out.push_str(text);
                }
                if field == "arguments"
                    && let Some(calls) = choice
                        .get("delta")
                        .and_then(|d| d.get("tool_calls"))
                        .and_then(Value::as_array)
                {
                    for call in calls {
                        if let Some(text) = call
                            .get("function")
                            .and_then(|f| f.get("arguments"))
                            .and_then(Value::as_str)
                        {
                            out.push_str(text);
                        }
                    }
                }
            }
        }
    }
    out
}

#[test]
fn stream_split_secret_every_boundary_mask_and_block() {
    let secret = "jane@example.com";
    for split in 1..secret.len() {
        let body = format!(
            "{}{}{}",
            chat_frame(&json!({"content": format!("mail {}", &secret[..split])})),
            chat_frame(&json!({"content": format!("{} end", &secret[split..])})),
            "data: [DONE]\n\n"
        );
        let mask = Engine::new(&["pii".to_string()], "mask", &[]);
        let outcome = stream_transform(&mask, &body);
        let StreamVerdict::Masked(masked) = &outcome.verdict else {
            panic!("split {split}: want Masked, got {:?}", outcome.verdict);
        };
        assert_eq!(
            stream_contents(masked, "content"),
            "mail [REDACTED] end",
            "split {split}"
        );
        assert!(!masked.contains("jane"), "split {split}: {masked}");
        assert_eq!(outcome.audits.len(), 1, "split {split} audit dedupe");

        let block = Engine::new(&["pii".to_string()], "block", &[]);
        let outcome = stream_transform(&block, &body);
        assert_eq!(
            outcome.verdict,
            StreamVerdict::Block {
                released: String::new(),
                committed: false
            },
            "split {split}: short stream blocks pre-commit, nothing released"
        );
        assert_eq!(outcome.audits.len(), 1);
        assert_eq!(outcome.audits[0].channel, "text:0");
    }
}

#[test]
fn stream_tool_and_thinking_channels_split() {
    let key = "sk-abcdefghijklmnopqrstuvwxyz0123456789";
    for field in ["reasoning_content", "thinking"] {
        let body = format!(
            "{}{}",
            chat_frame(&json!({field: format!("key {}", &key[..10])})),
            chat_frame(&json!({field: &key[10..]}))
        );
        let mask = Engine::new(&["secrets".to_string()], "mask", &[]);
        let StreamVerdict::Masked(masked) = stream_transform(&mask, &body).verdict else {
            panic!("{field}: want Masked");
        };
        assert_eq!(stream_contents(&masked, field), "key [REDACTED]", "{field}");
        assert!(!masked.contains("sk-abc"), "{field}");
    }
    // Tool-call argument deltas: partial args must never
    // reconstruct the secret under mask or block.
    let args = format!("{{\"api_key\":\"{key}\"}}");
    for split in [5, 15, 25, 40] {
        let frame = |part: &str| {
            chat_frame(
                &json!({"tool_calls":[{"index":0,"id":"call_1","type":"function",
                "function":{"name":"lookup","arguments":part}}]}),
            )
        };
        let body = format!("{}{}", frame(&args[..split]), frame(&args[split..]));
        let mask = Engine::new(&["secrets".to_string()], "mask", &[]);
        let StreamVerdict::Masked(masked) = stream_transform(&mask, &body).verdict else {
            panic!("tool split {split}: want Masked");
        };
        let joined = stream_contents(&masked, "arguments");
        assert!(!joined.contains(key), "tool split {split}: {joined}");
        assert!(
            joined.contains("[REDACTED]"),
            "tool split {split}: {joined}"
        );
        let block = Engine::new(&["secrets".to_string()], "block", &[]);
        let outcome = stream_transform(&block, &body);
        let StreamVerdict::Block { released, .. } = &outcome.verdict else {
            panic!("tool split {split}: want Block");
        };
        assert!(
            !stream_contents(released, "arguments").contains(&key[..12]),
            "tool split {split}: released partial args leak"
        );
        assert_eq!(outcome.audits[0].channel, "tool:0:0");
    }
}

#[test]
fn stream_reasoning_details_duplicate_masked() {
    // Device-found 2026-12-24: providers repeat the
    // reasoning delta in `reasoning_details[].text`;
    // masking `reasoning` alone left the duplicate
    // readable on the wire.
    let frame = |part: &str| {
        chat_frame(&json!({
            "reasoning": part,
            "reasoning_details": [{
                "type": "reasoning.text", "text": part,
                "format": "unknown", "index": 0
            }]
        }))
    };
    let body = format!("{}{}", frame("mail jane@exa"), frame("mple.com"));
    let mask = Engine::new(&["pii".to_string()], "mask", &[]);
    let outcome = stream_transform(&mask, &body);
    let StreamVerdict::Masked(masked) = &outcome.verdict else {
        panic!("want Masked, got {:?}", outcome.verdict);
    };
    assert!(!masked.contains("jane"), "duplicate leaked: {masked}");
    assert_eq!(masked.matches("[REDACTED]").count(), 2, "{masked}");
    assert_eq!(stream_contents(masked, "reasoning"), "mail [REDACTED]");
    // Both channels audited, deduped per channel.
    assert_eq!(outcome.audits.len(), 2);
    let block = Engine::new(&["pii".to_string()], "block", &[]);
    let outcome = stream_transform(&block, &body);
    assert_eq!(
        outcome.verdict,
        StreamVerdict::Block {
            released: String::new(),
            committed: false
        }
    );
}

#[test]
fn stream_wire_shapes_anthropic_and_responses() {
    // Anthropic thinking + partial_json (tool args).
    let body = concat!(
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"mail jane@exa\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"mple.com\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"to\\\":\\\"jane@exa\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"mple.com\\\"}\"}}\n\n",
    );
    let mask = Engine::new(&["pii".to_string()], "mask", &[]);
    let outcome = stream_transform(&mask, body);
    let StreamVerdict::Masked(masked) = &outcome.verdict else {
        panic!("anthropic: want Masked, got {:?}", outcome.verdict);
    };
    assert!(!masked.contains("jane"), "{masked}");
    assert_eq!(masked.matches("[REDACTED]").count(), 2, "{masked}");
    // Event envelope prefix survives on touched frames.
    assert!(masked.contains("event: content_block_delta"), "{masked}");

    // Responses text + function-call-arguments deltas,
    // plus a done/full-text frame carrying the secret
    // again (Go leaks this; masked here).
    let body = concat!(
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"mail jane@exa\"}\n\n",
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"mple.com\"}\n\n",
        "event: response.output_text.done\ndata: {\"type\":\"response.output_text.done\",\"output_index\":0,\"text\":\"mail jane@example.com\"}\n\n",
        "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":1,\"delta\":\"{\\\"to\\\":\\\"jane@exa\"}\n\n",
        "event: response.function_call_arguments.delta\ndata: {\"type\":\"response.function_call_arguments.delta\",\"output_index\":1,\"delta\":\"mple.com\\\"}\"}\n\n",
        "event: response.function_call_arguments.done\ndata: {\"type\":\"response.function_call_arguments.done\",\"output_index\":1,\"arguments\":\"{\\\"to\\\":\\\"jane@example.com\\\"}\"}\n\n",
    );
    let outcome = stream_transform(&mask, body);
    let StreamVerdict::Masked(masked) = &outcome.verdict else {
        panic!("responses: want Masked, got {:?}", outcome.verdict);
    };
    assert!(!masked.contains("jane"), "{masked}");
    assert!(masked.matches("[REDACTED]").count() >= 4, "{masked}");
    let block = Engine::new(&["pii".to_string()], "block", &[]);
    assert!(matches!(
        stream_transform(&block, body).verdict,
        StreamVerdict::Block {
            committed: false,
            ..
        }
    ));
}

#[test]
fn stream_commit_semantics_and_clean_byte_identity() {
    let clean_long = "a".repeat(600);
    // Clean stream under mask/block/warn: Pass (caller
    // forwards original bytes), no audits.
    let body = format!(
        "{}{}{}",
        chat_frame(&json!({"content": clean_long.clone()})),
        chat_frame(&json!({"content": " done"})),
        "data: [DONE]\n\n"
    );
    for action in ["mask", "block", "warn", "log_only", "allow"] {
        let engine = Engine::new(&["pii".to_string()], action, &[]);
        let outcome = stream_transform(&engine, &body);
        assert_eq!(outcome.verdict, StreamVerdict::Pass, "{action}");
        assert!(outcome.audits.is_empty(), "{action}");
    }
    // Post-commit block: settled clean prefix released,
    // secret frame + held tail dropped.
    let body = format!(
        "{}{}{}",
        chat_frame(&json!({"content": clean_long.clone()})),
        chat_frame(&json!({"content": "b".repeat(600)})),
        chat_frame(&json!({"content": " mail jane@example.com"}))
    );
    let block = Engine::new(&["pii".to_string()], "block", &[]);
    let outcome = stream_transform(&block, &body);
    let StreamVerdict::Block {
        released,
        committed,
    } = &outcome.verdict
    else {
        panic!("want Block, got {:?}", outcome.verdict);
    };
    assert!(*committed, "clean prefix settled before secret");
    assert!(released.contains(&clean_long), "released prefix kept");
    assert!(!released.contains("jane"), "secret never released");
    // Warn: frames untouched (Pass), audit deduped per
    // detector+channel across repeated windows.
    let body = format!(
        "{}{}{}",
        chat_frame(&json!({"content": "jane@example.com "})),
        chat_frame(&json!({"content": "jane@example.com "})),
        chat_frame(&json!({"content": "bob@example.com"}))
    );
    for action in ["warn", "log_only"] {
        let engine = Engine::new(&["pii".to_string()], action, &[]);
        let outcome = stream_transform(&engine, &body);
        assert_eq!(outcome.verdict, StreamVerdict::Pass, "{action}");
        assert_eq!(
            outcome.audits.len(),
            1,
            "{action} dedupe: {:?}",
            outcome.audits.len()
        );
        assert_eq!(outcome.audits[0].decision.action, action);
    }
    // Mask: clean settled frame relays raw byte-identical
    // inside a masked stream; only touched frames change.
    let clean_frame = chat_frame(&json!({"content": clean_long.clone()}));
    let body = format!(
        "{}{}{}{}",
        clean_frame,
        chat_frame(&json!({"content": "c".repeat(600)})),
        chat_frame(&json!({"content": " jane@example.com"})),
        "data: [DONE]\n\n"
    );
    let mask = Engine::new(&["pii".to_string()], "mask", &[]);
    let StreamVerdict::Masked(masked) = stream_transform(&mask, &body).verdict else {
        panic!("want Masked");
    };
    assert!(
        masked.starts_with(&clean_frame),
        "clean frame raw: {masked:.200}"
    );
    assert!(!masked.contains("jane"));
    // Unparseable frame: fail-open named, raw relayed
    // (Pass when nothing else fires).
    let body = "data: {not json\n\ndata: [DONE]\n\n";
    let outcome = stream_transform(&mask, body);
    assert_eq!(outcome.verdict, StreamVerdict::Pass);
    assert_eq!(outcome.fail_open, ["streaming frame parse"]);
}

#[test]
fn stream_mask_crossing_release_boundary() {
    // Secret straddles the frame that settles first: the
    // release scan must see held lookahead and strip the
    // held remainder (Go's released-window scan leaks).
    let head = "a".repeat(600);
    let tail = "b".repeat(600);
    let body = format!(
        "{}{}{}",
        chat_frame(&json!({"content": format!("{head} jane@exa")})),
        chat_frame(&json!({"content": format!("mple.com {tail}")})),
        chat_frame(&json!({"content": " end"}))
    );
    let mask = Engine::new(&["pii".to_string()], "mask", &[]);
    let StreamVerdict::Masked(masked) = stream_transform(&mask, &body).verdict else {
        panic!("want Masked");
    };
    assert_eq!(
        stream_contents(&masked, "content"),
        format!("{head} [REDACTED] {tail} end")
    );
}

#[test]
fn stream_fuzz_split_invariants() {
    // Deterministic LCG splits of a secret-bearing text
    // into 1..=6 frames: masked concatenation is exact,
    // block never releases the secret.
    let secret = "jane@example.com";
    let full = format!("{} mail {secret} {}", "x".repeat(300), "y".repeat(300));
    let mut seed = 0x9e37_79b9u64;
    let mut next = move || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize
    };
    for case in 0..240 {
        let frames = 1 + next() % 6;
        let mut cuts: Vec<usize> = (0..frames - 1).map(|_| next() % (full.len() + 1)).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let mut body = String::new();
        let mut prev = 0;
        for cut in cuts.iter().chain([full.len()].iter()) {
            body.push_str(&chat_frame(&json!({"content": &full[prev..*cut]})));
            prev = *cut;
        }
        body.push_str("data: [DONE]\n\n");
        let mask = Engine::new(&["pii".to_string()], "mask", &[]);
        let StreamVerdict::Masked(masked) = stream_transform(&mask, &body).verdict else {
            panic!("case {case}: want Masked");
        };
        assert_eq!(
            stream_contents(&masked, "content"),
            full.replace(secret, "[REDACTED]"),
            "case {case}"
        );
        let block = Engine::new(&["pii".to_string()], "block", &[]);
        let outcome = stream_transform(&block, &body);
        let StreamVerdict::Block { released, .. } = &outcome.verdict else {
            panic!("case {case}: want Block");
        };
        assert!(
            !stream_contents(released, "content").contains(secret),
            "case {case}: released reconstructs secret"
        );
        assert!(!released.contains(secret), "case {case}");
    }
}

#[test]
fn outbound_stream_scan_store_audit_and_resolution() {
    let (store, dir) = temp_store("stream");
    let mut policy = Policy {
        id: "p1".to_string(),
        tenant_id: TENANT.to_string(),
        scope: "global".to_string(),
        scope_id: String::new(),
        name: "probe".to_string(),
        enabled: true,
        config: r#"{"detectors":["pii"],"action":"mask"}"#.to_string(),
        created_at: String::new(),
        updated_at: String::new(),
    };
    store.create_policy(&mut policy, 1_000).expect("policy");
    let body = format!(
        "{}{}",
        chat_frame(&json!({"content": "mail jane@exa"})),
        chat_frame(&json!({"content": "mple.com"}))
    );
    // Disabled switch: Pass, no audit.
    let raw = Map::new();
    assert_eq!(
        outbound_stream_scan(&store, &raw, &zen(), &body, None, 2_000),
        StreamVerdict::Pass
    );
    let mut raw = Map::new();
    raw.insert("guardrailsEnabled".to_string(), json!(true));
    let verdict = outbound_stream_scan(&store, &raw, &zen(), &body, None, 3_000);
    let StreamVerdict::Masked(masked) = verdict else {
        panic!("want Masked, got {verdict:?}");
    };
    assert!(!masked.contains("jane"));
    let logs = store.list_logs(10).expect("logs");
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].direction, "outbound");
    assert_eq!(logs[0].action, "mask");
    assert_eq!(logs[0].provider, "zen");
    assert_eq!(
        logs[0].reason,
        "streaming text channel; resolved scope global"
    );
    assert!(
        !logs[0].findings.contains("jane"),
        "matched text never logged"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn resolver_precedence_provider_chain_dropped() {
    let policy = |scope: &str, scope_id: &str, detectors: &str, action: &str| Policy {
        id: format!("{scope}-{scope_id}"),
        tenant_id: TENANT.to_string(),
        scope: scope.to_string(),
        scope_id: scope_id.to_string(),
        name: "n".to_string(),
        enabled: true,
        config: format!(r#"{{"detectors":[{detectors}],"action":"{action}"}}"#),
        created_at: String::new(),
        updated_at: String::new(),
    };
    let policies = vec![
        policy("global", "", r#""pii""#, "mask"),
        policy("provider", "zen", r#""secrets""#, "block"),
        policy("model", "big-pickle", r#""injection""#, "warn"),
        policy("apikey", "k1", r#""pii""#, "log_only"),
        policy("chain", "combo-x", r#""secrets""#, "block"),
    ];
    // Precedence global -> provider -> model -> apikey,
    // last wins, replace-not-merge (winning detectors
    // only, never a union across scopes).
    let cases = [
        ("zen", "big-pickle", "k1", "apikey", "log_only"),
        ("zen", "big-pickle", "", "model", "warn"),
        ("zen", "other", "", "provider", "block"),
        ("kilo", "other", "", "global", "mask"),
        ("", "big-pickle", "", "model", "warn"),
        // Inbound-style target (no provider/model): only
        // global + apikey can ever win.
        ("", "", "k1", "apikey", "log_only"),
        ("", "", "", "global", "mask"),
    ];
    for (provider, model, key, want_scope, want_action) in cases {
        let resolved = resolve_engine(&policies, &target(provider, model, key))
            .unwrap_or_else(|| panic!("{provider}/{model}/{key} resolves"));
        assert_eq!(resolved.scope, want_scope, "{provider}/{model}/{key}");
        assert_eq!(
            resolved.engine.configured_action(),
            want_action,
            "{provider}/{model}/{key}"
        );
    }
    // Provider win carries provider detectors only.
    let resolved = resolve_engine(&policies, &zen_other()).expect("provider resolves");
    assert_eq!(resolved.scope_id, "zen");
    assert_eq!(resolved.engine.detector_names(), ["secrets"]);
    // Disabled provider row is skipped, global applies.
    let mut disabled = policies.clone();
    disabled[1].enabled = false;
    let resolved = resolve_engine(
        &disabled,
        &Target {
            provider: "zen".to_string(),
            model: "other".to_string(),
            api_key_id: String::new(),
        },
    )
    .expect("global resolves");
    assert_eq!(resolved.scope, "global");
    // Chain alone never resolves, whatever the target.
    let chain_only = vec![policy("chain", "combo-x", r#""pii""#, "block")];
    assert!(
        resolve_engine(
            &chain_only,
            &Target {
                provider: "combo-x".to_string(),
                model: "combo-x".to_string(),
                api_key_id: "combo-x".to_string(),
            },
        )
        .is_none()
    );
}

fn seed_policy(store: &Store, now: i64, scope: &str, scope_id: &str, action: &str) {
    let mut policy = Policy {
        id: format!("{scope}-{scope_id}"),
        tenant_id: TENANT.to_string(),
        scope: scope.to_string(),
        scope_id: scope_id.to_string(),
        name: "n".to_string(),
        enabled: true,
        config: format!(r#"{{"detectors":["pii"],"action":"{action}"}}"#),
        created_at: String::new(),
        updated_at: String::new(),
    };
    store.create_policy(&mut policy, now).expect("seed policy");
}

fn provider_resolution_phase(store: &Store, raw: &Map<String, Value>, body: &str, now: i64) {
    seed_policy(store, now, "provider", "zen", "block");
    // Actual provider matches: block + audit attribution.
    assert_eq!(
        outbound_scan(store, raw, &zen(), body, None, now),
        Verdict::Block
    );
    let logs = store.list_logs(10).expect("logs");
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].provider, "zen");
    assert_eq!(logs[0].action, "block");
    assert_eq!(logs[0].reason, "resolved scope provider (zen)");
    // Non-matching actual provider: no policy resolves,
    // pass byte-identical, no audit.
    assert_eq!(
        outbound_scan(store, raw, &kilo(), body, None, now),
        Verdict::Pass
    );
    assert_eq!(store.list_logs(10).expect("logs").len(), 1);
    // Streaming: same provider resolution.
    let stream = chat_frame(&json!({"content": "mail jane@example.com"}));
    assert!(matches!(
        outbound_stream_scan(store, raw, &zen(), &stream, None, now),
        StreamVerdict::Block { .. }
    ));
    assert_eq!(
        outbound_stream_scan(store, raw, &kilo(), &stream, None, now),
        StreamVerdict::Pass
    );
    // Inbound never resolves provider (unknown
    // pre-routing): request passes, no inbound audit.
    let before = store.list_logs(20).expect("logs").len();
    assert_eq!(
        inbound_scan(
            store,
            raw,
            "",
            r#"{"model":"big-pickle","messages":[{"content":"mail jane@example.com"}]}"#,
            now,
        )
        .0,
        Verdict::Pass
    );
    let logs = store.list_logs(20).expect("logs");
    assert_eq!(logs.len(), before);
    assert!(logs.iter().all(|row| row.direction == "outbound"));
}

fn provider_override_phase(store: &Store, raw: &Map<String, Value>, body: &str, now: i64) {
    // Model overrides provider; apikey overrides model.
    seed_policy(store, now, "model", "big-pickle", "warn");
    assert_eq!(
        outbound_scan(store, raw, &zen(), body, None, now),
        Verdict::Pass
    );
    seed_policy(store, now, "apikey", "k1", "log_only");
    assert_eq!(
        outbound_scan(store, raw, &zen_key(), body, None, now),
        Verdict::Pass
    );
    let logs = store.list_logs(20).expect("logs");
    let reasons: Vec<&str> = logs.iter().map(|row| row.reason.as_str()).collect();
    assert!(
        reasons.contains(&"resolved scope model (big-pickle)"),
        "{reasons:?}"
    );
    assert!(
        reasons.contains(&"resolved scope apikey (k1)"),
        "{reasons:?}"
    );
    assert!(
        !serde_json::to_string(&logs)
            .expect("logs json")
            .contains("jane@example.com"),
        "matched text never logged"
    );
}

fn chain_drop_phase(store: &Store, raw: &Map<String, Value>, body: &str, now: i64) {
    // Chain create refused with the named 400.
    let chain_body = r#"{"name":"c","scope":"chain","scopeId":"combo-x","config":"{\"detectors\":[\"pii\"],\"action\":\"block\"}"}"#;
    let (status, view) = dashboard_op(
        store,
        "POST",
        "/api/guardrails/policies",
        None,
        None,
        chain_body,
        now,
    );
    assert_eq!(status, 400);
    assert!(
        view["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("chain scope is dropped")),
        "{view}"
    );
    // Stored chain row (legacy/imported): listed with
    // honest effectiveAction, never resolved, editable
    // in place (toggle), deletable.
    seed_policy(store, now, "chain", "combo-x", "block");
    let (status, view) = dashboard_op(
        store,
        "GET",
        "/api/guardrails/policies",
        None,
        Some("scope=chain"),
        "",
        now,
    );
    assert_eq!(status, 200);
    assert_eq!(view.as_array().map(Vec::len), Some(1));
    assert_eq!(view[0]["effectiveAction"], json!("stored_not_resolved"));
    assert_eq!(
        outbound_scan(store, raw, &kilo_other(), body, None, now),
        Verdict::Pass,
        "stored chain row never resolves"
    );
    let toggle = r#"{"name":"c","scope":"chain","scopeId":"combo-x","enabled":false,"config":"{\"detectors\":[\"pii\"],\"action\":\"block\"}"}"#;
    let (status, _) = dashboard_op(
        store,
        "PUT",
        "/api/guardrails/policies",
        Some("chain-combo-x"),
        None,
        toggle,
        now,
    );
    assert_eq!(status, 200, "stored chain toggle in place tolerated");
    // Moving an existing policy INTO chain is refused.
    let (status, view) = dashboard_op(
        store,
        "PUT",
        "/api/guardrails/policies",
        Some("provider-zen"),
        None,
        chain_body,
        now,
    );
    assert_eq!(status, 400);
    assert!(
        view["error"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("chain scope is dropped")),
        "{view}"
    );
    let (status, _) = dashboard_op(
        store,
        "DELETE",
        "/api/guardrails/policies",
        Some("chain-combo-x"),
        None,
        "",
        now,
    );
    assert_eq!(status, 200);
    let (status, view) = dashboard_op(
        store,
        "GET",
        "/api/guardrails/policies",
        None,
        Some("scope=chain"),
        "",
        now,
    );
    assert_eq!(status, 200);
    assert_eq!(view.as_array().map(Vec::len), Some(0));
}

#[test]
fn provider_outbound_stream_inbound_exempt_chain_drop() {
    let (store, dir) = temp_store("provider-chain");
    let now = 1_767_225_600_000i64;
    let mut raw = Map::new();
    raw.insert("guardrailsEnabled".to_string(), json!(true));
    let body = r#"{"id":"chatcmpl-1","object":"chat.completion","model":"big-pickle","choices":[{"message":{"role":"assistant","content":"mail jane@example.com please"},"finish_reason":"stop"}]}"#;
    provider_resolution_phase(&store, &raw, body, now);
    provider_override_phase(&store, &raw, body, now);
    chain_drop_phase(&store, &raw, body, now);
    let _ = std::fs::remove_dir_all(dir);
}

/// Executed Go streaming recording replay (2026-12-24,
/// Go 1.27.5, pin `82f140b`, harness over
/// `NewOutboundFor` + `Write`/`Close` with audit capture):
/// 14 cases — 6 byte-exact (mask text split, block
/// pre-commit 502 body, block post-commit terminals
/// OpenAI/Claude/Responses, clean byte-identical), 3
/// content-exact with touched-frame key-order byte
/// differences (Anthropic `thinking`/`partial_json`,
/// Responses delta; Rust preserves order), 1 audit-shape
/// divergence (warn: Go one row carrying both findings,
/// Rust dedupes per detector+channel), 4 safer
/// divergences where Go leaks and Rust redacts (chat
/// tool-call arguments and reasoning deltas — Jayden's
/// tool/thinking inclusion — Responses done/full-text,
/// mask crossing the release boundary). Harness removed
/// from the ref clone after recording; clone clean.
#[test]
fn go_recording_stream_cases() {
    let long = "a".repeat(600);
    let long_b = "b".repeat(600);
    // Block post-commit released prefix: first settled
    // frame only, held second frame dropped (Go exact).
    let body = format!(
        "{}{}{}",
        chat_frame(&json!({"content": long.clone()})),
        chat_frame(&json!({"content": long_b})),
        chat_frame(&json!({"content": " jane@example.com"}))
    );
    let block = Engine::new(&["pii".to_string()], "block", &[]);
    let StreamVerdict::Block {
        released,
        committed,
    } = stream_transform(&block, &body).verdict
    else {
        panic!("want Block");
    };
    assert!(committed);
    assert_eq!(released, chat_frame(&json!({"content": long})));
    // Terminal frames byte-exact vs Go constants.
    assert_eq!(
        STREAM_STOP_TERMINAL,
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n"
    );
    assert_eq!(CLAUDE_BLOCK_FRAME, "data: {\"type\":\"message_stop\"}\n\n");
    assert!(RESPONSES_BLOCK_FRAMES.contains("\"code\":\"guardrail_blocked\""));
    assert_eq!(
        format!("{STREAM_BLOCK_MESSAGE}.\n"),
        "Response blocked by a configured guardrail policy.\n"
    );
}
