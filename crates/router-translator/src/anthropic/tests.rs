use super::request::parse_anthropic_request;
use super::response::{
    openai_completion_to_anthropic_message, openai_completion_to_anthropic_message_priced,
};
use crate::json::value::Value;
use router_core::pricing::PricingSeed;

#[test]
fn parse_and_render_round_trip() {
    let body = Value::parse(
        r#"{"model":"m","max_tokens":10,"system":" be terse ","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .expect("parse");
    let out = parse_anthropic_request(&body).to_json_string();
    assert!(out.contains(r#""ok":true"#), "{out}");
    assert!(out.contains("be terse"), "{out}");
    let bad = parse_anthropic_request(&Value::parse("{}").expect("parse"));
    assert_eq!(
        bad.to_json_string(),
        r#"{"ok":false,"error":"missing required field: model"}"#
    );
    let resp = Value::parse(
        r#"{"id":"x","choices":[{"message":{"content":"yo"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#,
    )
    .expect("parse");
    let msg = openai_completion_to_anthropic_message(&resp, "m").to_json_string();
    assert!(msg.contains(r#""id":"x""#), "{msg}");
    assert!(msg.contains(r#""stop_reason":"end_turn""#), "{msg}");
}

#[test]
fn tr4_thinking_billing_validation() {
    let body = Value::parse(
        "{\"model\":\"m\",\"max_tokens\":0,\"thinking\":{\"type\":\"enabled\",\"budget_tokens\":8192},\"system\":\"x-anthropic-billing-header: v=1\\nYou are X\",\"stop_sequences\":\"END\",\"tool_choice\":{\"type\":\"auto\",\"disable_parallel_tool_use\":true},\"messages\":[{\"role\":\"user\",\"content\":\"hi\"},{\"role\":\"user\",\"content\":\"\"}]}",
    )
    .expect("parse");
    let out = parse_anthropic_request(&body).to_json_string();
    assert!(out.contains(r#""reasoning_effort":"medium""#), "{out}");
    assert!(!out.contains("billing-header"), "{out}");
    assert!(!out.contains(r#""max_tokens""#), "{out}");
    assert!(out.contains(r#""stop":["END"]"#), "{out}");
    assert!(out.contains(r#""parallel_tool_calls":false"#), "{out}");
    assert!(!out.contains(r#""content":"""#), "{out}");
}

#[test]
fn tr5_usage_reasoning_id() {
    let resp = Value::parse(
        r#"{"id":"chatcmpl-x","choices":[{"message":{"content":"hi","reasoning_content":"why"},"finish_reason":"content_filter"}],"usage":{"prompt_tokens":100,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":80},"cache_creation_input_tokens":10}}"#,
    )
    .expect("parse");
    let msg = openai_completion_to_anthropic_message(&resp, "m").to_json_string();
    assert!(msg.contains(r#""id":"x""#), "{msg}");
    assert!(msg.contains(r#""thinking":"why""#), "{msg}");
    assert!(msg.contains(r#""stop_reason":"refusal""#), "{msg}");
    assert!(msg.contains(r#""input_tokens":20"#), "{msg}");
    assert!(msg.contains(r#""cache_read_input_tokens":80"#), "{msg}");
}
#[test]
fn tr4_argumentless_drop_matches_go() {
    // Go DropArgumentlessToolCalls @82f140b: bare Bash drops
    // with its result when another Bash carries arguments;
    // a tool only ever bare (TodoRead) survives.
    let body = Value::parse(
        r#"{"model":"m","max_tokens":16,"messages":[{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"a b"}]},{"role":"assistant","content":[{"type":"tool_use","id":"t2","name":"Bash","input":{}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"t2","content":"missing required parameter"}]},{"role":"assistant","content":[{"type":"tool_use","id":"t3","name":"TodoRead","input":{}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"t3","content":"[]"}]}]}"#,
    )
    .expect("parse");
    let out = parse_anthropic_request(&body).to_json_string();
    assert!(out.contains("ls"), "{out}");
    assert!(!out.contains("missing required parameter"), "{out}");
    assert!(!out.contains("t2"), "{out}");
    assert!(out.contains("TodoRead"), "{out}");
}

#[test]
fn tr4_missing_result_insert_matches_go() {
    // Recorded Go @82f140b: partial answer inserts the
    // missing result at the tool block's end, before the
    // next user turn; a late result after a user turn does
    // not prevent the insert.
    let body = Value::parse(
        r#"{"model":"m","max_tokens":16,"messages":[{"role":"user","content":"hi"},{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}},{"type":"tool_use","id":"t2","name":"Read","input":{"path":"x"}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"ok"}]},{"role":"user","content":"next"}]}"#,
    )
    .expect("parse");
    let out = parse_anthropic_request(&body).to_json_string();
    assert_eq!(out.matches("[No response received]").count(), 1, "{out}");
    let ok = out.find(r#""tool_call_id":"t1""#).expect("t1 result");
    let ins = out.find("[No response received]").expect("insert");
    let next = out.find("next").expect("next turn");
    assert!(ok < ins && ins < next, "{out}");
    let ins_id = out.find(r#""tool_call_id":"t2""#).expect("t2 insert id");
    assert!(ok < ins_id && ins_id < ins, "{out}");
    let late = Value::parse(
        r#"{"model":"m","max_tokens":16,"messages":[{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]},{"role":"user","content":"wait"},{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"late"}]}]}"#,
    )
    .expect("parse");
    let out = parse_anthropic_request(&late).to_json_string();
    assert_eq!(out.matches("[No response received]").count(), 1, "{out}");
    assert!(
        out.find("[No response received]").expect("insert") < out.find("wait").expect("wait"),
        "{out}"
    );
}

#[test]
fn tr4_id_minting_matches_go() {
    // Recorded Go @82f140b: id-less calls mint
    // call_<seq>_<k> per assistant turn and their missing
    // results insert under the minted ids.
    let body = Value::parse(
        r#"{"model":"m","max_tokens":16,"system":"sys","messages":[{"role":"assistant","content":[{"type":"tool_use","name":"Bash","input":{"command":"ls"}},{"type":"tool_use","id":"","name":"Read","input":{"path":"x"}}]},{"role":"assistant","content":[{"type":"tool_use","name":"Bash","input":{"command":"pwd"}}]}]}"#,
    )
    .expect("parse");
    let out = parse_anthropic_request(&body).to_json_string();
    for id in ["call_0_0", "call_0_1", "call_1_0"] {
        assert_eq!(out.matches(id).count(), 2, "{id} in {out}");
    }
    assert_eq!(out.matches("[No response received]").count(), 3, "{out}");
    // Id-less result pairs with the pending minted call;
    // no insert. Orphan id-less result mints call_tool_<i>
    // counting the system turn; named orphan stays verbatim.
    let pair = Value::parse(
        r#"{"model":"m","max_tokens":16,"messages":[{"role":"assistant","content":[{"type":"tool_use","name":"Bash","input":{"command":"ls"}}]},{"role":"user","content":[{"type":"tool_result","content":"ok"}]}]}"#,
    )
    .expect("parse");
    let out = parse_anthropic_request(&pair).to_json_string();
    assert_eq!(out.matches("call_0_0").count(), 2, "{out}");
    assert!(!out.contains("[No response received]"), "{out}");
    let orphan = Value::parse(
        r#"{"model":"m","max_tokens":16,"system":"sys","messages":[{"role":"user","content":[{"type":"tool_result","content":"ok"}]}]}"#,
    )
    .expect("parse");
    let out = parse_anthropic_request(&orphan).to_json_string();
    assert!(out.contains(r#""tool_call_id":"call_tool_1""#), "{out}");
    let ghost = Value::parse(
        r#"{"model":"m","max_tokens":16,"messages":[{"role":"user","content":[{"type":"tool_result","tool_use_id":"ghost","content":"ok"}]}]}"#,
    )
    .expect("parse");
    let out = parse_anthropic_request(&ghost).to_json_string();
    assert!(out.contains(r#""tool_call_id":"ghost""#), "{out}");
    assert!(!out.contains("[No response received]"), "{out}");
}
#[test]
fn tr4_media_inline_sanitize_match_go() {
    // Document base64 -> file part; tool-result image lifts
    // behind its marker; order preserved.
    let body = Value::parse(
        r#"{"model":"m","max_tokens":16,"messages":[{"role":"user","content":[{"type":"text","text":"see"},{"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"QUJD"}},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"aGk="}}]},{"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"shot"},{"type":"image","source":{"type":"base64","data":"aGk="}}]}]}]}"#,
    )
    .expect("parse");
    let out = parse_anthropic_request(&body).to_json_string();
    assert!(
        out.contains(r#""type":"file","file":{"file_data":"data:application/pdf;base64,QUJD"}"#),
        "{out}"
    );
    assert!(out.contains("[Image from tool result t1]"), "{out}");
    assert!(out.contains("data:image/png;base64,aGk="), "{out}");
    assert!(
        out.find("see").expect("text") < out.find("application/pdf").expect("doc"),
        "{out}"
    );
    // Inline addition replaces + appends, removal deletes,
    // edit-only turn drops.
    let body = Value::parse(
        r#"{"model":"m","max_tokens":16,"tools":[{"name":"Bash","description":"old","input_schema":{"type":"object"}},{"name":"Read","input_schema":{"type":"object"}}],"messages":[{"role":"user","content":"hi"},{"role":"assistant","content":[{"type":"tool_addition","tool":{"type":"tool_definition","name":"Bash","description":"new","input_schema":{"type":"object","properties":{"command":{"type":"string"}}}}},{"type":"tool_addition","tool":{"name":"Grep"}},{"type":"tool_removal","name":"Read"}]}]}"#,
    )
    .expect("parse");
    let out = parse_anthropic_request(&body).to_json_string();
    assert!(
        out.contains(r#""name":"Bash","description":"new""#),
        "{out}"
    );
    assert!(out.contains(r#""name":"Grep""#), "{out}");
    assert!(!out.contains(r#""name":"Read""#), "{out}");
    assert!(!out.contains("tool_addition"), "{out}");
    // sanitizeToolArgs: Read clamp/pages, search fallback,
    // non-branch bytes untouched.
    let resp = Value::parse(
        r#"{"id":"x","choices":[{"message":{"tool_calls":[{"id":"c1","type":"function","function":{"name":"Read","arguments":"{\"limit\":\"5000\",\"offset\":\"-3\",\"file_path\":\"a.txt\",\"pages\":\"1-5\",\"thought\":\"x\"}"}},{"id":"c2","type":"function","function":{"name":"web_search","arguments":"{}"}},{"id":"c3","type":"function","function":{"name":"alpha","arguments":"{\"n\":9007199254740993}"}}]},"finish_reason":"tool_calls"}],"usage":{}}"#,
    )
    .expect("parse");
    let msg = openai_completion_to_anthropic_message(&resp, "m").to_json_string();
    assert!(msg.contains(r#""limit":2000"#), "{msg}");
    assert!(msg.contains(r#""offset":0"#), "{msg}");
    assert!(!msg.contains("pages"), "{msg}");
    assert!(msg.contains(r#""query":"search""#), "{msg}");
    assert!(msg.contains("9007199254740992"), "{msg}"); // Go map float64
    // Url image source retained (deliberate improvement
    // over Go/JS drop, excluded from recorded corpus).
    let body = Value::parse(
        r#"{"model":"m","max_tokens":16,"messages":[{"role":"user","content":[{"type":"image","source":{"type":"url","url":"https://example.com/a.png"}}]}]}"#,
    )
    .expect("parse");
    let out = parse_anthropic_request(&body).to_json_string();
    assert!(out.contains("https://example.com/a.png"), "{out}");
}

#[test]
fn priced_usage_stamp_and_omission() {
    let resp = Value::parse(
        r#"{"id":"x","model":"claude-sonnet-4.5","choices":[{"message":{"content":"yo"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1000000,"completion_tokens":100000,"cached_tokens":400000,"prompt_tokens_details":{"cached_tokens":1},"cache_creation_input_tokens":100000,"cache_creation_1h_input_tokens":25000,"completion_tokens_details":{"reasoning_tokens":10000}}}"#,
    )
    .expect("parse");
    let seed = PricingSeed::new(
        "zen",
        "claude-sonnet-4.5",
        router_core::pricing::UserPricing::empty(),
        router_core::pricing::SyncedPricing::empty_arc(),
    );
    let msg = openai_completion_to_anthropic_message_priced(&resp, &seed).to_json_string();
    // Flat cached wins over nested; input splits cached out.
    assert!(msg.contains(r#""input_tokens":600000"#), "{msg}");
    assert!(msg.contains(r#""cache_read_input_tokens":400000"#), "{msg}");
    assert!(msg.contains(r#""cost":"#), "{msg}");
    assert!(
        msg.contains(r#""upstream_inference_prompt_cost":"#),
        "{msg}"
    );
    assert!(
        msg.contains(r#""upstream_inference_completions_cost":"#),
        "{msg}"
    );
    // Free and unpriced omit cost exactly.
    for model in ["big-pickle", "no-such-model-xyz"] {
        let seed = PricingSeed::new(
            "zen",
            model,
            router_core::pricing::UserPricing::empty(),
            router_core::pricing::SyncedPricing::empty_arc(),
        );
        let msg = openai_completion_to_anthropic_message_priced(&resp, &seed).to_json_string();
        assert!(!msg.contains(r#""cost":"#), "{model}: {msg}");
    }
}
