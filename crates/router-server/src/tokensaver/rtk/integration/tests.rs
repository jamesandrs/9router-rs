//! R6 integration fixtures: command extraction across
//! chat/Responses/Anthropic shapes, passthrough policy,
//! secret legs, unified stats, API compat shape.

use super::super::api::{rtk_filters, rtk_filters_disabled, rtk_test, rtk_test_disabled};
use std::fmt::Write as _;

use super::*;

const CARGO_OK: &str = "running 15 tests\ntest a ... ok\n\ntest result: ok. 15 passed; \
                        0 failed; 0 ignored; 0 measured; 0 filtered out; \
                        finished in 0.01s\n";

fn chat_body(tool: &str, arguments: &str, content: &str) -> Value {
    Value::parse(&format!(
        r#"{{"messages":[{{"role":"assistant","tool_calls":[{{"id":"call_1","type":"function","function":{{"name":{},"arguments":{}}}}}]}},
        {{"role":"tool","tool_call_id":"call_1","content":{}}}]}}"#,
        serde_json::to_string(tool).unwrap(),
        serde_json::to_string(arguments).unwrap(),
        serde_json::to_string(content).unwrap(),
    ))
    .expect("body")
}

fn tool_content(body: &Value) -> String {
    body.get("messages")
        .and_then(|m| match m {
            Value::Array(items) => items.get(1).cloned(),
            _ => None,
        })
        .and_then(|msg| {
            msg.get("content")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .expect("tool content")
}

#[test]
fn small_output_transforms_no_floor_and_stats_unified() {
    // CARGO_OK is well under the legacy 500B floor;
    // original RTK has no floor and never-worse keeps
    // this a strict shrink.
    assert!(CARGO_OK.len() < 500);
    let body = chat_body("bash", r#"{"command":"cargo test"}"#, CARGO_OK);
    let outcome = compress_messages(&body);
    assert!(outcome.changed);
    assert_eq!(
        tool_content(&outcome.body),
        "cargo test: 15 passed (1 suite, 0.01s)"
    );
    let entry = outcome.categories["cargo-test"];
    assert_eq!(entry.count, 1);
    assert_eq!(entry.compressed_outputs, 1);
    // Unified bytes/4: total == per-leaf == category sum.
    let expected = estimate_tokens(CARGO_OK.len())
        - estimate_tokens("cargo test: 15 passed (1 suite, 0.01s)".len());
    assert_eq!(entry.tokens_saved, expected);
    assert_eq!(outcome.tokens_saved, expected);
    assert_eq!(outcome.original_tokens, estimate_tokens(CARGO_OK.len()));
}

#[test]
fn git_status_long_form_compresses() {
    let mut content = String::from(
        "On branch main\nChanges not staged for commit:\n  \
         (use \"git add <file>...\" to update what will be committed)\n",
    );
    for i in 0..30 {
        let _ = writeln!(content, "\tmodified:   src/file{i}.rs");
    }
    content.push_str("\nno changes added to commit (use \"git add\" and/or \"git commit -a\")\n");
    let body = chat_body("bash", r#"{"cmd":"git status"}"#, &content);
    let outcome = compress_messages(&body);
    assert!(outcome.changed);
    let next = tool_content(&outcome.body);
    assert!(next.len() < content.len(), "{next}");
    assert!(next.contains("src/file0.rs"), "{next}");
    assert!(
        outcome.categories.contains_key("git-status"),
        "{:?}",
        outcome.categories
    );
}

#[test]
fn unknown_no_command_protected_error_passthrough_verbatim() {
    // Unknown command: no content-detect, even though
    // the text is cargo-shaped.
    let body = chat_body("bash", r#"{"command":"frobnicate --all"}"#, CARGO_OK);
    let outcome = compress_messages(&body);
    assert!(!outcome.changed && outcome.body == body && outcome.categories.is_empty());
    // No command metadata at all.
    let body = chat_body("bash", r#"{"timeout":30}"#, CARGO_OK);
    assert!(!compress_messages(&body).changed);
    // Bare non-JSON arguments are never guessed.
    let body = chat_body("bash", "cargo test", CARGO_OK);
    assert!(!compress_messages(&body).changed);
    // Protected agent tool, command present.
    let body = chat_body("read_file", r#"{"command":"cargo test"}"#, CARGO_OK);
    assert!(!compress_messages(&body).changed);
    // Error-shaped result.
    let body = chat_body(
        "bash",
        r#"{"command":"cargo test"}"#,
        "Error: test harness exploded\n",
    );
    assert!(!compress_messages(&body).changed);
    // Small known-command output never grows
    // (never-worse); handler trim is the only change.
    let body = chat_body("bash", r#"{"command":"git status"}"#, "clean\n");
    let outcome = compress_messages(&body);
    assert!(tool_content(&outcome.body).len() <= "clean\n".len());
    // Small unclaimed shape untouched byte-for-byte.
    let body = chat_body("bash", r#"{"command":"git frobnicate"}"#, "hello\n");
    let outcome = compress_messages(&body);
    assert!(!outcome.changed);
    assert_eq!(tool_content(&outcome.body), "hello\n");
}

#[test]
fn command_extraction_script_argv_nested() {
    for arguments in [
        r#"{"script":"cargo test"}"#,
        r#"{"command":["cargo","test"]}"#,
        r#"{"input":{"command":"cargo test"}}"#,
        r#"{"CommandLine":"cargo test"}"#,
    ] {
        let body = chat_body("shell", arguments, CARGO_OK);
        let outcome = compress_messages(&body);
        assert!(outcome.changed, "{arguments}");
        assert_eq!(
            tool_content(&outcome.body),
            "cargo test: 15 passed (1 suite, 0.01s)"
        );
    }
}

#[test]
fn responses_and_anthropic_shapes() {
    let responses = Value::parse(&format!(
        r#"{{"input":[{{"type":"function_call","call_id":"c1","name":"bash","arguments":"{{\"command\":\"cargo test\"}}"}},
        {{"type":"function_call_output","call_id":"c1","output":{}}}]}}"#,
        serde_json::to_string(CARGO_OK).unwrap(),
    ))
    .expect("responses body");
    let outcome = compress_messages(&responses);
    assert!(outcome.changed);
    assert!(
        outcome
            .body
            .to_json_string()
            .contains("cargo test: 15 passed")
    );

    let anthropic = Value::parse(&format!(
        r#"{{"messages":[{{"role":"assistant","content":[{{"type":"tool_use","id":"t1","name":"bash","input":{{"command":"cargo test"}}}}]}},
        {{"role":"user","content":[{{"type":"tool_result","tool_use_id":"t1","content":[{{"type":"text","text":{}}}]}}]}}]}}"#,
        serde_json::to_string(CARGO_OK).unwrap(),
    ))
    .expect("anthropic body");
    let outcome = compress_messages(&anthropic);
    assert!(outcome.changed);
    assert!(
        outcome
            .body
            .to_json_string()
            .contains("cargo test: 15 passed")
    );
    assert_eq!(outcome.categories["cargo-test"].count, 1);
}

#[test]
fn secrets_redacted_transformed_verbatim_passthrough() {
    // Transformed leaf: secret in stdout masked.
    let content = format!("{CARGO_OK}api_key=supersecretvalue123\n");
    let body = chat_body("bash", r#"{"command":"cargo test"}"#, &content);
    let outcome = compress_messages(&body);
    let next = tool_content(&outcome.body);
    assert!(!next.contains("supersecretvalue123"), "{next}");
    // Unknown command passthrough is verbatim by design.
    let body = chat_body("bash", r#"{"command":"frobnicate"}"#, &content);
    let outcome = compress_messages(&body);
    assert!(!outcome.changed);
    assert!(tool_content(&outcome.body).contains("supersecretvalue123"));
}

#[test]
fn api_test_and_filters_compat_shape() {
    let (status, value) = rtk_test(&format!(
        r#"{{"text":{},"command":"cargo test","config":{{"intensity":"aggressive"}}}}"#,
        serde_json::to_string(CARGO_OK).unwrap(),
    ));
    assert_eq!(status, 200);
    assert_eq!(value["text"], "cargo test: 15 passed (1 suite, 0.01s)");
    assert_eq!(value["matchedFilter"], "cargo-test");
    assert_eq!(value["detectedCategory"], "cargo-test");
    assert_eq!(value["passthrough"], serde_json::Value::Null);
    assert_eq!(value["estimator"], "bytes/4");
    assert!(value["savedTokens"].as_i64().unwrap() > 0);
    // No command: passthrough stated, text verbatim.
    let (status, value) = rtk_test(&format!(
        r#"{{"text":{}}}"#,
        serde_json::to_string(CARGO_OK).unwrap(),
    ));
    assert_eq!(status, 200);
    assert_eq!(value["text"], CARGO_OK);
    assert_eq!(value["passthrough"], "no-command");
    assert!(value.get("matchedFilter").is_none());
    // Stderr appended to a transform is secret-redacted,
    // diagnostics preserved.
    let (status, value) = rtk_test(&format!(
        r#"{{"text":{},"command":"cargo test","stderr":"warning: slow\nAuthorization: Bearer abcdefgh12345678\n"}}"#,
        serde_json::to_string(CARGO_OK).unwrap(),
    ));
    assert_eq!(status, 200);
    let text = value["text"].as_str().unwrap();
    assert!(text.contains("warning: slow"), "{text}");
    assert!(!text.contains("abcdefgh12345678"), "{text}");
    assert_eq!(rtk_test("not json").0, 400);

    let (status, value) = rtk_filters();
    assert_eq!(status, 200);
    assert_eq!(value["tomlFilters"], 62);
    assert!(value["handlerCommands"].as_u64().unwrap() > 40);
    assert_eq!(value["deprecatedLevels"], true);
    let filters = value["filters"].as_array().unwrap();
    assert_eq!(filters.len() as u64, value["count"].as_u64().unwrap());
    assert!(
        filters
            .iter()
            .all(|f| f["enabled"] == true && f["priority"] == 0)
    );
    assert!(
        filters
            .iter()
            .any(|f| f["kind"] == "toml" && f["matchCommand"].is_string())
    );
    assert!(
        filters
            .iter()
            .any(|f| f["id"] == "cargo" && f["kind"] == "handler")
    );
}

#[test]
fn disabled_handler_and_toml_pass_through_verbatim() {
    // R7 enable map: disabled handler command leaves
    // the leaf byte-identical, no stats counted.
    let body = chat_body("bash", r#"{"command":"cargo test"}"#, CARGO_OK);
    let disabled: BTreeSet<String> = ["cargo".to_string()].into_iter().collect();
    let outcome = compress_messages_disabled(&body, &disabled);
    assert!(!outcome.changed);
    assert_eq!(tool_content(&outcome.body), CARGO_OK);
    assert_eq!(outcome.tokens_saved, 0);
    // Bench agrees and states the reason; enabled again
    // transforms (same sample as the compat test).
    let payload = format!(
        r#"{{"text":{},"command":"cargo test"}}"#,
        serde_json::to_string(CARGO_OK).unwrap(),
    );
    let (status, value) = rtk_test_disabled(&payload, &disabled);
    assert_eq!(status, 200);
    assert_eq!(value["text"], CARGO_OK);
    assert_eq!(value["passthrough"], "disabled");
    let (status, value) = rtk_test_disabled(&payload, &BTreeSet::new());
    assert_eq!(status, 200);
    assert_eq!(value["text"], "cargo test: 15 passed (1 suite, 0.01s)");
    // Filters API reflects the map + marker.
    let marker = serde_json::json!({"version":2,"estimator":"bytes/4","sinceMs":42});
    let (status, value) = rtk_filters_disabled(&disabled, Some(&marker));
    assert_eq!(status, 200);
    assert_eq!(value["count"], 144);
    assert_eq!(value["disabledCount"], 1);
    assert_eq!(value["statsMarker"]["sinceMs"], 42);
    let cargo = value["filters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == "cargo")
        .expect("cargo entry");
    assert_eq!(cargo["enabled"], false);
}

#[test]
fn prompt_text_never_compressed_only_tool_output() {
    // Original RTK compresses command output, never the
    // prompt: large system/user/assistant text that is
    // shaped exactly like compressible command output
    // stays byte-identical, with zero stats, even beside
    // a real tool result that does compress.
    let prompt = CARGO_OK.repeat(40);
    let body = Value::parse(&format!(
        r#"{{"messages":[
            {{"role":"system","content":{p}}},
            {{"role":"user","content":{p}}},
            {{"role":"assistant","content":{p}}},
            {{"role":"assistant","tool_calls":[{{"id":"call_1","type":"function","function":{{"name":"bash","arguments":"{{\"command\":\"cargo test\"}}"}}}}]}},
            {{"role":"tool","tool_call_id":"call_1","content":{c}}}
        ]}}"#,
        p = serde_json::to_string(&prompt).unwrap(),
        c = serde_json::to_string(CARGO_OK).unwrap(),
    ))
    .expect("body");
    let outcome = compress_messages(&body);
    assert!(outcome.changed);
    let messages = match outcome.body.get("messages") {
        Some(Value::Array(items)) => items.clone(),
        _ => panic!("messages"),
    };
    for item in &messages[..3] {
        assert_eq!(
            item.get("content").and_then(Value::as_str),
            Some(prompt.as_str()),
            "prompt text must stay verbatim"
        );
    }
    assert_eq!(
        messages[4].get("content").and_then(Value::as_str),
        Some("cargo test: 15 passed (1 suite, 0.01s)")
    );
    // Stats cover the one tool leaf only, never the
    // ~40x larger prompt text around it.
    assert_eq!(outcome.original_tokens, estimate_tokens(CARGO_OK.len()));
    // No tool result at all: untouched, zero stats.
    let prompt_only = Value::parse(&format!(
        r#"{{"messages":[{{"role":"system","content":{p}}},{{"role":"user","content":{p}}}]}}"#,
        p = serde_json::to_string(&prompt).unwrap(),
    ))
    .expect("body");
    let outcome = compress_messages(&prompt_only);
    assert!(!outcome.changed && outcome.body == prompt_only);
    assert_eq!(outcome.tokens_saved, 0);
    assert_eq!(outcome.original_tokens, 0);
}

#[test]
fn reused_call_id_never_hijacks_earlier_result() {
    // Sequential pairing: a protected read result keeps
    // its verbatim bytes even when a later shell call
    // reuses the same call id with a compressible
    // command (whole-history last-wins lookup compressed
    // the read output as cargo output). The later result
    // still compresses under its own command, and a
    // split second result for it resolves the same way.
    let file_text = CARGO_OK.repeat(10);
    let body = Value::parse(&format!(
        r#"{{"messages":[
            {{"role":"assistant","tool_calls":[{{"id":"call_1","type":"function","function":{{"name":"read","arguments":"{{\"path\":\"src/lib.rs\"}}"}}}}]}},
            {{"role":"tool","tool_call_id":"call_1","content":{f}}},
            {{"role":"assistant","tool_calls":[{{"id":"call_1","type":"function","function":{{"name":"bash","arguments":"{{\"command\":\"cargo test\"}}"}}}}]}},
            {{"role":"tool","tool_call_id":"call_1","content":{c}}},
            {{"role":"tool","tool_call_id":"call_1","content":{c}}}
        ]}}"#,
        f = serde_json::to_string(&file_text).unwrap(),
        c = serde_json::to_string(CARGO_OK).unwrap(),
    ))
    .expect("body");
    let outcome = compress_messages(&body);
    let messages = match outcome.body.get("messages") {
        Some(Value::Array(items)) => items.clone(),
        _ => panic!("messages"),
    };
    assert_eq!(
        messages[1].get("content").and_then(Value::as_str),
        Some(file_text.as_str()),
        "earlier read result must stay verbatim"
    );
    for item in &messages[3..] {
        assert_eq!(
            item.get("content").and_then(Value::as_str),
            Some("cargo test: 15 passed (1 suite, 0.01s)")
        );
    }
    assert_eq!(outcome.categories["cargo-test"].count, 2);
    assert_eq!(outcome.original_tokens, estimate_tokens(CARGO_OK.len()) * 2);
}

#[test]
fn mirrored_fields_counted_once_distinct_calls_counted_each() {
    // One result container mirroring the same payload in
    // output+text+content is one tool output: replaced
    // in every field, counted once. The same output from
    // a second distinct call is a second occurrence and
    // counts again.
    let body = Value::parse(&format!(
        r#"{{"input":[
            {{"type":"function_call","call_id":"c1","name":"bash","arguments":"{{\"command\":\"cargo test\"}}"}},
            {{"type":"function_call_output","call_id":"c1","output":{c},"text":{c},"content":{c}}},
            {{"type":"function_call","call_id":"c2","name":"bash","arguments":"{{\"command\":\"cargo test\"}}"}},
            {{"type":"function_call_output","call_id":"c2","output":{c}}}
        ]}}"#,
        c = serde_json::to_string(CARGO_OK).unwrap(),
    ))
    .expect("body");
    let outcome = compress_messages(&body);
    assert!(outcome.changed);
    let items = match outcome.body.get("input") {
        Some(Value::Array(items)) => items.clone(),
        _ => panic!("input"),
    };
    for key in ["output", "text", "content"] {
        assert_eq!(
            items[1].get(key).and_then(Value::as_str),
            Some("cargo test: 15 passed (1 suite, 0.01s)"),
            "{key} replaced"
        );
    }
    assert_eq!(outcome.categories["cargo-test"].count, 2);
    assert_eq!(outcome.original_tokens, estimate_tokens(CARGO_OK.len()) * 2);
}

#[test]
fn compound_agent_commands_compress_not_zero_percent() {
    // Real agent shell calls are almost never bare: a
    // `cd` prefix, stderr merge, and a `tail` cap are
    // the norm. Each of these is one producing command
    // whose output blob is that command's output, so it
    // must compress (and count) exactly like the bare
    // form instead of passing through at 0%.
    for command in [
        "cd /repo && cargo test",
        "cd /repo && cargo test 2>&1 | tail -50",
        "cargo test 2>&1 | tail -n 50",
        "cargo test --workspace 2>&1 | head -100",
        "export RUSTFLAGS=-Awarnings; cargo test",
        "timeout 120 cargo test",
        "bash -lc 'cargo test'",
        "FOO=1 cargo test 2>/dev/null",
        "(cd /repo && cargo test)",
        "cargo test || true",
    ] {
        let arguments = serde_json::json!({ "command": command }).to_string();
        let body = chat_body("bash", &arguments, CARGO_OK);
        let outcome = compress_messages(&body);
        assert!(outcome.changed, "{command}");
        assert_eq!(
            tool_content(&outcome.body),
            "cargo test: 15 passed (1 suite, 0.01s)",
            "{command}"
        );
        assert!(outcome.tokens_saved > 0, "{command} stats");
        assert_eq!(outcome.categories["cargo-test"].count, 1, "{command}");
    }
    // `cd` + git, the other everyday shape.
    let mut content = String::new();
    for i in 0..40 {
        let _ = writeln!(
            content,
            "abc{i:04} feat: change number {i} in the repository history"
        );
    }
    let body = chat_body(
        "bash",
        r#"{"command":"cd /repo && git log --oneline 2>&1 | head -40"}"#,
        &content,
    );
    let outcome = compress_messages(&body);
    assert!(outcome.changed);
    assert!(outcome.tokens_saved > 0);
}

#[test]
fn compound_multi_producer_and_redirected_stdout_passthrough() {
    // Two producing commands share one blob: no single
    // handler may claim it. Stdout redirected to a file
    // means the blob is not the command's stdout.
    for command in [
        "cargo test && git status",
        "git status; git diff",
        "cargo test > /tmp/out.txt",
        "cargo test | grep passed",
        "for i in 1 2; do cargo test; done",
        "echo $(cargo test)",
        // Marker/source/mutating output lives in the
        // blob: claiming it would drop that output.
        "cargo test; echo done",
        "source ./env.sh && cargo test",
        "mkdir -p out && cargo test",
    ] {
        let arguments = serde_json::json!({ "command": command }).to_string();
        let body = chat_body("bash", &arguments, CARGO_OK);
        let outcome = compress_messages(&body);
        assert!(!outcome.changed, "{command}");
        assert_eq!(tool_content(&outcome.body), CARGO_OK, "{command}");
        assert_eq!(outcome.tokens_saved, 0, "{command}");
    }
}

#[test]
fn pi_family_and_double_encoded_shapes_compress() {
    // pi/omp-native blocks (`toolCall` + `toolResult`
    // role with `toolCallId`/`toolName`, text parts)
    // and double-encoded chat arguments resolve to
    // their command like the standard shapes.
    let body = Value::parse(&format!(
        r#"{{"messages":[
            {{"role":"assistant","content":[{{"type":"toolCall","id":"c1","name":"bash","arguments":{{"command":"cd /repo && cargo test 2>&1 | tail -20"}}}}]}},
            {{"role":"toolResult","toolCallId":"c1","toolName":"bash","content":[{{"type":"text","text":{c}}}]}}
        ]}}"#,
        c = serde_json::to_string(CARGO_OK).unwrap(),
    ))
    .expect("pi body");
    let outcome = compress_messages(&body);
    assert!(outcome.changed);
    assert!(outcome.tokens_saved > 0);
    assert!(
        outcome
            .body
            .to_json_string()
            .contains("cargo test: 15 passed")
    );

    let double = serde_json::to_string(r#"{"command":"cargo test"}"#).unwrap();
    let body = chat_body("bash", &double, CARGO_OK);
    let outcome = compress_messages(&body);
    assert!(outcome.changed);
    assert_eq!(
        tool_content(&outcome.body),
        "cargo test: 15 passed (1 suite, 0.01s)"
    );
}

#[test]
fn repeat_history_cache_respects_disabled_scope() {
    // Same body twice: second pass is cache-served and
    // must produce byte-identical output and stats. A
    // disabled handler is a different cache scope, so
    // the cached transform must not leak into it (and
    // vice versa on re-enable).
    let body = chat_body("bash", r#"{"command":"cargo test"}"#, CARGO_OK);
    let first = compress_messages(&body);
    let second = compress_messages(&body);
    assert!(first.changed && second.changed);
    assert_eq!(tool_content(&first.body), tool_content(&second.body));
    assert_eq!(first.tokens_saved, second.tokens_saved);
    assert_eq!(first.categories, second.categories);

    let disabled: BTreeSet<String> = ["cargo".to_string()].into_iter().collect();
    let off = compress_messages_disabled(&body, &disabled);
    assert!(!off.changed);
    assert_eq!(tool_content(&off.body), CARGO_OK);

    let third = compress_messages(&body);
    assert!(third.changed);
    assert_eq!(tool_content(&third.body), tool_content(&first.body));
}

#[test]
fn hash128_distinguishes_inputs() {
    assert_ne!(hash128(b""), hash128(b"a"));
    assert_ne!(hash128(b"cargo test"), hash128(b"cargo test "));
    assert_ne!(hash128(&[0_u8; 64]), hash128(&[0_u8; 63]));
    let mut a = vec![b'x'; 4096];
    let before = hash128(&a);
    a[4095] = b'y';
    assert_ne!(before, hash128(&a));
    assert_eq!(hash128(b"same"), hash128(b"same"));
}

#[test]
fn in_place_walk_matches_clone_walk() {
    let body = chat_body("bash", r#"{"command":"cargo test"}"#, CARGO_OK);
    let cloned = compress_messages(&body);
    let mut in_place = body.clone();
    let stats = compress_messages_registry_mut(&mut in_place, &BTreeSet::new(), builtin());
    assert!(stats.changed);
    assert_eq!(in_place, cloned.body);
    assert_eq!(stats.tokens_saved, cloned.tokens_saved);
    assert_eq!(stats.categories, cloned.categories);
}
