use super::*;
use std::collections::BTreeMap;

use router_translator::value::Value;

fn parse(text: &str) -> Value {
    Value::parse(text).expect("parse")
}

#[test]
fn flatten_and_panel_body() {
    let body = parse(
        r#"{"model":"combo/x","stream":true,"tools":[{"type":"function"}],"tool_choice":"auto","stream_options":{"include_usage":true},"messages":[{"role":"user","content":"hi"},{"role":"assistant","content":"checking","tool_calls":[{"function":{"name":"read","arguments":"{\"p\":1}"}}]},{"role":"tool","content":"file body"}]}"#,
    );
    let panel = panel_body(&body);
    let text = panel.to_json_string();
    assert!(!text.contains("\"tools\""), "{text}");
    assert!(!text.contains("stream_options"), "{text}");
    assert!(text.contains(r#""stream":false"#), "{text}");
    assert!(text.contains("[Call tool read({\\\"p\\\":1})]"), "{text}");
    assert!(text.contains("[Tool result]\\nfile body"), "{text}");
    // input[] flatten (JS adoption).
    let body = parse(r#"{"input":[{"role":"tool","content":"r"}]}"#);
    assert!(
        panel_body(&body)
            .to_json_string()
            .contains("[Tool result]\\nr")
    );
}

#[test]
fn judge_prompt_and_append() {
    let prompt = build_judge_prompt(&[
        ("a".to_string(), "first".to_string()),
        ("b".to_string(), "second".to_string()),
    ]);
    assert!(prompt.contains("2 expert models"), "{prompt}");
    assert!(
        prompt.contains("[Source 1]\nfirst\n\n[Source 2]\nsecond\n\n=== END"),
        "{prompt}"
    );
    let body = parse(r#"{"messages":[{"role":"user","content":"hi"}]}"#);
    let judged = append_user_turn(&body, &prompt);
    assert_eq!(
        judged.get("messages").map(|m| match m {
            Value::Array(items) => items.len(),
            _ => 0,
        }),
        Some(2)
    );
    let body = parse(r#"{"input":[{"role":"user","content":"hi"}]}"#);
    assert!(append_user_turn(&body, "j").get("input").is_some());
    let body = parse(r#"{"model":"x"}"#);
    assert!(append_user_turn(&body, "j").get("messages").is_some());
}

#[test]
fn extract_text_shapes() {
    assert_eq!(
        extract_panel_text(br#"{"choices":[{"message":{"content":"hello"}}]}"#),
        "hello"
    );
    assert_eq!(
        extract_panel_text(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"he\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"llo\"}}]}\n\ndata: [DONE]\n\n"
        ),
        "hello"
    );
    assert_eq!(
        extract_panel_text(
            br#"{"output":[{"type":"message","content":[{"type":"output_text","text":"resp"}]}]}"#
        ),
        "resp"
    );
    assert_eq!(extract_panel_text(b"not json"), "");
    assert_eq!(extract_panel_text(br#"{"choices":[]}"#), "");
}

#[test]
fn cap_and_collector_fake_clock() {
    let members: Vec<i64> = (0..7).collect();
    let (panel, skipped) = select_panel(&members, PANEL_CAP);
    assert_eq!(panel, [0, 1, 2, 3, 4]);
    assert_eq!(skipped, [5, 6]);
    // Quorum at 2nd success starts 8s grace; hard 90s.
    let mut collector =
        PanelCollector::new(5, FUSION_MIN_PANEL, FUSION_GRACE_MS, FUSION_HARD_MS, 0);
    assert!(!collector.on_settled(true, 1_000));
    assert_eq!(collector.next_deadline(), FUSION_HARD_MS);
    assert!(!collector.on_settled(false, 2_000));
    assert!(!collector.on_settled(true, 3_000));
    assert_eq!(collector.next_deadline(), 11_000);
    assert!(!collector.expired(10_999));
    assert!(collector.expired(11_000));
    // All settled completes before timers.
    let mut collector = PanelCollector::new(2, 2, FUSION_GRACE_MS, FUSION_HARD_MS, 0);
    assert!(!collector.on_settled(true, 0));
    assert!(collector.on_settled(true, 0));
    // Quorum clamps to panel size (JS).
    let mut collector = PanelCollector::new(1, 2, FUSION_GRACE_MS, FUSION_HARD_MS, 0);
    assert!(collector.on_settled(true, 5));
    assert_eq!(collector.ok_count(), 1);
}

#[test]
fn smart_cores() {
    let body = parse(
        r#"{"messages":[{"role":"user","content":"first"},{"role":"assistant","content":"a"},{"role":"user","content":[{"type":"text","text":"latest"},{"type":"image_url","image_url":{}}]}]}"#,
    );
    assert_eq!(extract_smart_state(&body), "latest");
    let body = parse(r#"{"input":"  string prompt  "}"#);
    assert_eq!(extract_smart_state(&body), "string prompt");
    let long = "x".repeat(3_000);
    assert_eq!(truncate_smart_state(&long).len(), SMART_MAX_STATE);
    let criteria = build_smart_criteria(&[" a ".to_string(), String::new(), "b".to_string()]);
    assert_eq!(criteria.to_json_string(), r#"{"a":null,"b":null}"#);
    let choice = parse_smart_answer(
        br#"{"answers":{"route":{"choice":"b","confidence":0.9,"probabilities":{"a":0.1,"b":0.9,"c":0.5}}}}"#,
    )
    .expect("choice");
    assert_eq!(
        order_by_smart_choice(
            &["a".to_string(), "b".to_string(), "c".to_string()],
            Some(&choice)
        ),
        ["b", "c", "a"]
    );
    // Outside choice: unchanged.
    let outside = SmartChoice {
        choice: "zzz".to_string(),
        confidence: None,
        probabilities: BTreeMap::new(),
    };
    assert_eq!(
        order_by_smart_choice(&["a".to_string(), "b".to_string()], Some(&outside)),
        ["a", "b"]
    );
    assert!(parse_smart_answer(br#"{"answers":{"route":{"choice":""}}}"#).is_none());
    assert!((smart_threshold("smart-switch-70", None) - 0.7).abs() < 1e-12);
    assert!((smart_threshold("smart-switch-90", None) - 0.9).abs() < 1e-12);
    assert!((smart_threshold("custom", Some(0.55)) - 0.55).abs() < 1e-12);
    assert!((smart_threshold("", None) - 0.8).abs() < 1e-12);
    assert!((smart_threshold("smart", Some(0.6)) - 0.6).abs() < 1e-12);
}

#[test]
fn sticky_ttl_prune_clear() {
    let models = vec!["a".to_string(), "b".to_string()];
    let mut sticky = SmartSticky::new();
    sticky.set("combo", "s1", "a", 0);
    assert_eq!(sticky.get("combo", "s1", &models, 1_000), "a");
    // Departed model invalidates.
    assert_eq!(sticky.get("combo", "s1", &["b".to_string()], 2_000), "");
    sticky.set("combo", "s1", "a", 0);
    assert_eq!(
        sticky.get("combo", "s1", &models, SMART_STICKY_TTL_MS + 1),
        ""
    );
    // Cap prune: expired first, then oldest quarter.
    let mut sticky = SmartSticky::new();
    for i in 0..SMART_MAX_STICKY {
        sticky.entries.insert(
            format!("c:s{i}"),
            ("a".to_string(), i64::try_from(i).unwrap_or(0)),
        );
    }
    sticky.set("c", "new", "a", 10_000);
    assert!(sticky.len() <= SMART_MAX_STICKY - SMART_MAX_STICKY / 4 + 1);
    assert_eq!(sticky.get("c", "new", &models, 10_001), "a");
    sticky.clear("c", "");
    assert!(sticky.is_empty());
}

#[test]
fn session_and_custom_prompt_and_triggers() {
    let headers = BTreeMap::from([
        ("x-session-id".to_string(), "  sess-1 ".to_string()),
        ("x-opencode-session".to_string(), "sess-2".to_string()),
    ]);
    assert_eq!(session_id(&headers, &parse("{}")), "sess-1");
    let body = parse(r#"{"metadata":{"session_id":"meta-1"}}"#);
    assert_eq!(session_id(&BTreeMap::new(), &body), "meta-1");
    let body = parse(r#"{"metadata":{"user_id":"claude:abc"}}"#);
    assert_eq!(session_id(&BTreeMap::new(), &body), "abc");

    let body = parse(
        r#"{"messages":[{"role":"system","content":"base"},{"role":"user","content":"hi"}]}"#,
    );
    let (next, did) = inject_prefix_system(&body, "custom", false);
    assert!(did);
    assert!(next.to_json_string().contains("custom\\n\\nbase"));
    let (_, did) = inject_prefix_system(&next, "custom", false);
    assert!(!did, "already present is a no-op");
    let body = parse(r#"{"system":"base","messages":[]}"#);
    let (next, did) = inject_prefix_system(&body, "custom", false);
    assert!(
        did && next
            .to_json_string()
            .contains("\"system\":\"custom\\n\\nbase\"")
    );
    let body = parse(r#"{"messages":[{"role":"user","content":"hi"}]}"#);
    let (next, did) = inject_prefix_system(&body, "custom", false);
    assert!(
        did && next
            .to_json_string()
            .contains(r#"{"role":"system","content":"custom"}"#)
    );

    assert_eq!(fallback_trigger_set(None), GLOBAL_TRIGGER_CODES.to_vec());
    assert_eq!(
        fallback_trigger_set(Some(&[])),
        GLOBAL_TRIGGER_CODES.to_vec()
    );
    assert_eq!(fallback_trigger_set(Some(&[400, 418, 400])), [400, 418]);
    assert!(trigger_advances(400, &[400]));
    assert!(!trigger_advances(429, &[400]), "narrowed set drops 429");
    assert!(trigger_advances(500, &[400]));
}
