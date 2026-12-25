use super::{
    chat_to_responses_body, extract_reasoning_text, integral_exact, parse_responses_turn,
    sanitize_chat_body, to_chat_json,
};
use crate::json::value::Value;

fn parse(s: &str) -> Value {
    Value::parse(s).expect("parse")
}

#[test]
fn integral_exact_edges() {
    // Former `f == f.trunc()` semantics, pinned exactly.
    assert!(integral_exact(0.0));
    assert!(integral_exact(-0.0));
    assert!(integral_exact(2.0));
    assert!(integral_exact(-2.0));
    assert!(integral_exact(f64::INFINITY));
    assert!(integral_exact(f64::NEG_INFINITY));
    assert!(!integral_exact(f64::NAN));
    assert!(!integral_exact(2.5));
    assert!(!integral_exact(-2.5));
    assert!(!integral_exact(f64::MIN_POSITIVE / 2.0));
}

#[test]
fn chat_to_responses_basic() {
    let body = parse(
        r#"{"model":"x","messages":[{"role":"system","content":"be terse"},{"role":"user","content":"hi"}],"max_tokens":10,"temperature":0.5}"#,
    );
    assert_eq!(
        chat_to_responses_body(&body, "m1").to_json_string(),
        r#"{"model":"m1","input":[{"role":"user","content":[{"type":"input_text","text":"hi"}]}],"instructions":"be terse","max_output_tokens":10,"temperature":0.5}"#
    );
}

#[test]
fn responses_round_trip_shape() {
    let resp = parse(
        r#"{"id":"resp_1","created_at":123,"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"yo"}]}],"usage":{"input_tokens":3,"output_tokens":2}}"#,
    );
    assert_eq!(
        to_chat_json(&resp, "m1").to_json_string(),
        r#"{"id":"resp_1","object":"chat.completion","created":123,"model":"m1","choices":[{"index":0,"message":{"role":"assistant","content":"yo"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#
    );
}

#[test]
fn parse_turns_and_sanitize() {
    let turn = parse_responses_turn(&parse(
        r#"{"model":"m","input":"hello","instructions":"sys"}"#,
    ));
    assert_eq!(
        turn.to_json_string(),
        r#"{"ok":true,"value":{"model":"m","system":"sys","messages":[{"role":"user","content":"hello"}],"stream":false}}"#
    );
    let sanitized = sanitize_chat_body(
        &parse(r#"{"preserve_thinking":true,"messages":[{"role":"developer","content":"x","thought":"t"}]}"#),
        false,
    )
    .expect("sanitize");
    assert_eq!(
        sanitized.to_json_string(),
        r#"{"messages":[{"role":"system","content":"x"}]}"#
    );
}

/// TR2 missing-role exact rule, recorded from real Go
/// `ResponsesToChatRequest` @`82f140b` (18 cases, evidence
/// local only). Go passthrough shapes (non-string role/type,
/// non-object item: normalize fails, body unconverted) stay a
/// local reject here — fail-open remainder, never forwarded.
#[test]
fn missing_role_exact_rule() {
    let reject = [
        (
            r#"{"model":"m","input":[{"type":"message","content":[{"type":"input_text","text":"hi"}]}]}"#,
            "input[0].role",
        ),
        (
            r#"{"model":"m","input":[{"type":"message","role":null,"content":"hi"}]}"#,
            "input[0].role",
        ),
        (
            r#"{"model":"m","input":[{"type":"message","role":"","content":"hi"}]}"#,
            "input[0].role",
        ),
        (
            r#"{"model":"m","input":[{"content":[{"type":"input_text","text":"hi"}]}]}"#,
            "input[0].role",
        ),
        (
            r#"{"model":"m","input":[{"type":"message","role":"user","content":"ok"},{"content":"hi"}]}"#,
            "input[1].role",
        ),
        (
            r#"{"model":"m","input":[{"type":null,"content":"hi"}]}"#,
            "input[0].role",
        ),
        (
            r#"{"model":"m","input":[{"content":null}]}"#,
            "input[0].role",
        ),
    ];
    for (body, param) in reject {
        let turn = parse_responses_turn(&parse(body));
        assert_eq!(
            turn.to_json_string(),
            format!(
                r#"{{"ok":false,"error":"missing message role: Missing required parameter: '{param}'"}}"#
            ),
            "{body}"
        );
    }
    // Typeless item without content is skipped (Go consumeItems
    // matches no case), the valid message still converts.
    let turn = parse_responses_turn(&parse(
        r#"{"model":"m","input":[{"id":"item_1"},{"type":"message","role":"user","content":"hi"}]}"#,
    ));
    assert_eq!(
        turn.to_json_string(),
        r#"{"ok":true,"value":{"model":"m","messages":[{"role":"user","content":"hi"}],"stream":false}}"#
    );
    // Tool/reasoning items carry no role and still convert.
    for body in [
        r#"{"model":"m","input":[{"type":"function_call","call_id":"c1","name":"f","arguments":"{}"},{"type":"function_call_output","call_id":"c1","output":"x"}]}"#,
        r#"{"model":"m","input":[{"type":"reasoning","summary":[{"type":"summary_text","text":"thinking"}]},{"type":"message","role":"user","content":"hi"}]}"#,
        r#"{"model":"m","input":[{"role":"user","content":"hi"}]}"#,
    ] {
        let turn = parse_responses_turn(&parse(body));
        assert!(turn.to_json_string().starts_with(r#"{"ok":true"#), "{body}");
    }
}

#[test]
fn fail_open_shape_errors_reject_locally() {
    // Go normalizeResponsesInput @82f140b: these shapes fail
    // the typed decode and Go forwards the body unconverted;
    // here they reject locally, never forwarded.
    for body in [
        r#"{"model":"m","input":42}"#,
        r#"{"model":"m","input":true}"#,
        r#"{"model":"m","input":null}"#,
        r#"{"model":"m","input":{"role":"user","content":"hi"}}"#,
        r#"{"model":"m","input":["hi"]}"#,
        r#"{"model":"m","input":[[{"role":"user"}]]}"#,
        r#"{"model":"m","input":[{"type":7,"role":"user","content":"hi"}]}"#,
        r#"{"model":"m","input":[{"role":7,"content":"hi"}]}"#,
        r#"{"model":"m","input":[{"type":"function_call","call_id":7,"name":"f","arguments":"{}"}]}"#,
        r#"{"model":"m","input":[{"type":"function_call","call_id":"c","name":7,"arguments":"{}"}]}"#,
        r#"{"model":"m","input":[{"type":"function_call","call_id":"c","name":"f","arguments":{"a":1}}]}"#,
        r#"{"model":"m","input":[{"type":"reasoning","encrypted_content":7}]}"#,
        r#"{"model":"m","input":[{"type":"reasoning","summary":"x"}]}"#,
        r#"{"model":"m","input":[{"type":"reasoning","summary":[{"text":7}]}]}"#,
        r#"{"model":"m","input":[{"type":"additional_tools","tools":{}}]}"#,
        r#"{"model":"m","input":[{"type":"additional_tools","tools":[7]}]}"#,
        // Duplicate keys: Go decode is last-wins, so the bad
        // second role is the shape error.
        r#"{"model":"m","input":[{"role":"user","role":7,"content":"hi"}]}"#,
    ] {
        let turn = parse_responses_turn(&parse(body));
        assert!(
            turn.to_json_string().starts_with(r#"{"ok":false"#),
            "{body} -> {}",
            turn.to_json_string()
        );
    }
    // Null decodes to Go's zero value: null item skipped,
    // null typed fields are absent, not errors.
    for body in [
        r#"{"model":"m","input":[null,{"role":"user","content":"hi"}]}"#,
        r#"{"model":"m","input":[{"type":null,"role":"user","content":"hi"}]}"#,
        r#"{"model":"m","input":[{"type":"reasoning","summary":[null,{"type":null,"text":null}],"encrypted_content":null},{"role":"user","content":"hi"}]}"#,
        r#"{"model":"m","input":[{"type":"additional_tools","tools":[null]}]}"#,
        r#"{"model":"m","input":"hi"}"#,
    ] {
        let turn = parse_responses_turn(&parse(body));
        assert!(
            turn.to_json_string().starts_with(r#"{"ok":true"#),
            "{body} -> {}",
            turn.to_json_string()
        );
    }
}

/// TR2 `CustomToolNames` threading, recorded from real Go
/// `ResponsesToChatRequest` + stream bridge @`82f140b` (38
/// hand + 200 generator cases, evidence local only): history
/// marks first, then body/additional declarations; the names
/// ride the turn as `customToolNames`, never the chat body.
#[test]
fn custom_tool_names_threading() {
    let names = |body: &str| {
        let turn = parse_responses_turn(&parse(body));
        turn.get("value")
            .and_then(|value| value.get("customToolNames"))
            .map(Value::to_json_string)
    };
    // Declared custom + namespace + additional_tools, deduped.
    assert_eq!(
        names(
            r#"{"model":"m","input":[{"type":"custom_tool_call","call_id":"c0","name":"hist","input":"x"},{"type":"additional_tools","tools":[{"type":"custom","name":"extra"},{"type":"custom","name":"exec"}]}],"tools":[{"type":"custom","name":"functions.exec"},{"type":"namespace","tools":[{"type":"custom","name":"nested"}]}]}"#
        )
        .as_deref(),
        Some(r#"["hist","exec","nested","extra"]"#)
    );
    // functions.-prefixed history function_call marks; plain
    // function history and chat-shaped custom do not.
    assert_eq!(
        names(
            r#"{"model":"m","input":[{"type":"function_call","call_id":"c0","name":"functions.exec","arguments":"{}"}]}"#
        )
        .as_deref(),
        Some(r#"["exec"]"#)
    );
    assert_eq!(
        names(
            r#"{"model":"m","input":[{"type":"function_call","call_id":"c0","name":"exec","arguments":"{}"}],"tools":[{"type":"custom","name":"exec","function":{"name":"exec"}}]}"#
        ),
        None
    );
    // allowed_tools filtering the declaration out cannot
    // unmark the name (Go marks before the filter).
    assert_eq!(
        names(
            r#"{"model":"m","input":"hi","tools":[{"type":"custom","name":"exec"},{"type":"function","name":"alpha","parameters":{"type":"object"}}],"tool_choice":{"type":"allowed_tools","mode":"auto","tools":[{"type":"function","name":"alpha"}]}}"#
        )
        .as_deref(),
        Some(r#"["exec"]"#)
    );
}

#[test]
fn blank_name_history_drops_per_item_no_empty_turn() {
    // Pax acceptance / decolua #444 @44e0aa4: a blank-name
    // history call drops per item; sibling calls and turns
    // survive, and no empty tool_calls assistant turn is
    // flushed (Go/JS create the turn before the blank
    // check — that quirk is deliberately not copied).
    let body = parse(
        r#"{"model":"m","input":[{"role":"user","content":"hi"},{"type":"function_call","call_id":"c1","name":"alpha","arguments":"{}"},{"type":"function_call","call_id":"c2","name":"  ","arguments":"{}"},{"type":"function_call","call_id":"c3","name":"beta","arguments":"{}"},{"type":"function_call_output","call_id":"c1","output":"x"}]}"#,
    );
    let out = parse_responses_turn(&body).to_json_string();
    assert!(out.contains(r#""name":"alpha""#), "{out}");
    assert!(out.contains(r#""name":"beta""#), "{out}");
    assert!(!out.contains("c2"), "{out}");
    // Blank-only history: no assistant turn at all.
    let body = parse(
        r#"{"model":"m","input":[{"role":"user","content":"hi"},{"type":"function_call","call_id":"c9","name":"","arguments":"{}"}]}"#,
    );
    let out = parse_responses_turn(&body).to_json_string();
    assert!(!out.contains("toolCalls"), "{out}");
    assert!(!out.contains("c9"), "{out}");
    assert!(out.contains(r#""content":"hi""#), "{out}");
}

#[test]
fn reasoning_extraction() {
    let message = parse(r#"{"reasoning":"thinking...\n\nThe answer is 42"}"#);
    assert_eq!(extract_reasoning_text(&message), "42");
    let message = parse(r#"{"reasoning":"first\n\nlast para"}"#);
    assert_eq!(extract_reasoning_text(&message), "last para");
}
