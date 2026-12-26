use super::*;
use crate::json::value::Value;
use crate::responses::{get, str_or};
use crate::tools::caller::DeclaredTools;

#[test]
fn index_value_exact() {
    assert_eq!(index_value(3.0).to_json_string(), "3");
    assert_eq!(index_value(-0.0).to_json_string(), "0");
    assert_eq!(index_value(3.5).to_json_string(), "3.5");
    assert_ne!(index_value(f64::MIN_POSITIVE / 2.0).to_json_string(), "0");
    // Non-finite stays on the float path: Go JSON renders
    // both as null, never as the integer cast.
    assert_eq!(index_value(f64::NAN).to_json_string(), "null");
    assert_eq!(index_value(f64::INFINITY).to_json_string(), "null");
}

fn chunk(delta: &str, finish: &str) -> Value {
    Value::parse(&format!(
        r#"{{"id":"chatcmpl-1","choices":[{{"delta":{delta},"finish_reason":{finish}}}]}}"#
    ))
    .expect("parse")
}

#[test]
fn anthropic_and_responses_encoders() {
    let mut enc = AnthropicEncoder::new("m", None);
    let mut frames = enc.start();
    frames.extend(enc.push(&chunk(r#"{"content":"hi"}"#, "null")));
    frames.extend(enc.push(&chunk("{}", "\"stop\"")));
    frames.extend(enc.finish());
    let joined = frames.concat();
    assert!(joined.contains("message_start"), "{joined}");
    assert!(joined.contains("text_delta"), "{joined}");

    let mut enc = ResponsesEncoder::new("m", None);
    let mut frames = enc.push(&chunk(r#"{"content":"hi"}"#, "null"));
    frames.extend(enc.finish());
    let joined = frames.concat();
    assert!(joined.contains("response.created"), "{joined}");
    assert!(joined.contains("response.completed"), "{joined}");
    assert!(joined.contains(r#""sequence_number":1"#), "{joined}");

    let mut enc = ResponsesEncoder::new("m", None);
    let mut frames = enc.push(&chunk(r#"{"content":"hi"}"#, "\"length\""));
    frames.extend(enc.finish());
    let joined = frames.concat();
    assert!(joined.contains("response.incomplete"), "{joined}");
    assert!(joined.contains("max_output_tokens"), "{joined}");
}

#[test]
fn anthropic_stream_tr6_matches_go() {
    // TR6 (Go response_stream.go/response_blocks.go @82f140b,
    // recorded 250/250): tool fragments buffer and flush as
    // one sanitized delta + stop at finish; DSML never leaks
    // raw; terminal usage splits cache and freezes once the
    // finish+usage pair is known; caller-tools bridging is
    // preserved after the visible tools.
    fn run(tools: Option<DeclaredTools>, chunks: &[&str]) -> String {
        let mut enc = AnthropicEncoder::new("", tools);
        let mut frames = Vec::new();
        for raw in chunks {
            frames.extend(enc.push(&Value::parse(raw).expect("parse")));
        }
        frames.extend(enc.finish());
        frames.concat()
    }
    // Buffered + sanitized: no fragment deltas during push.
    let joined = run(
        None,
        &[
            r#"{"id":"chatcmpl-1","model":"m","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"Read","arguments":"{\"file_path\":\"/a\",\"limit\":"}}]},"finish_reason":null}]}"#,
            r#"{"id":"chatcmpl-1","model":"m","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"99999}"}}]},"finish_reason":null}]}"#,
            r#"{"id":"chatcmpl-1","model":"m","choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        ],
    );
    assert_eq!(joined.matches("input_json_delta").count(), 1, "{joined}");
    assert!(joined.contains(r#""limit\":2000"#), "{joined}");
    // DSML split tag: prose streams, invoke promotes, no leak.
    let joined = run(
        None,
        &[
            r#"{"id":"chatcmpl-1","model":"m","choices":[{"delta":{"content":"pre <|DS"},"finish_reason":null}]}"#,
            r#"{"id":"chatcmpl-1","model":"m","choices":[{"delta":{"content":"ML| invoke name=\"Bash\"><|DSML| parameter name=\"command\">ls</|DSML| parameter></|DSML| invoke> post"},"finish_reason":null}]}"#,
            r#"{"id":"chatcmpl-1","model":"m","choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        ],
    );
    assert!(!joined.contains("DSML| invoke"), "{joined}");
    assert!(joined.contains(r#""id":"dsml-"#), "{joined}");
    assert!(joined.contains(r#""text":"pre ""#), "{joined}");
    // Trailing usage closes with cache split; later usage frozen out.
    let joined = run(
        None,
        &[
            r#"{"id":"chatcmpl-1","model":"m","choices":[{"delta":{"content":"hi"},"finish_reason":null}]}"#,
            r#"{"id":"chatcmpl-1","model":"m","choices":[{"delta":{},"finish_reason":"stop"}]}"#,
            r#"{"id":"chatcmpl-1","model":"m","choices":[],"usage":{"prompt_tokens":33,"completion_tokens":4,"cached_tokens":3}}"#,
            r#"{"id":"chatcmpl-1","model":"m","choices":[],"usage":{"prompt_tokens":99,"completion_tokens":9}}"#,
        ],
    );
    assert!(joined.contains(r#""input_tokens":30"#), "{joined}");
    assert!(
        joined.contains(r#""cache_read_input_tokens":3"#),
        "{joined}"
    );
    assert!(!joined.contains(r#""input_tokens":99"#), "{joined}");
    // Bridged dropped call (shell -> declared bash) flushes
    // after visible tools with sanitized args.
    let body = Value::parse(
        r#"{"tools":[{"type":"function","function":{"name":"bash","parameters":{"type":"object","properties":{"command":{"type":"string"}}}}},{"type":"function","function":{"name":"Read","parameters":{"type":"object","properties":{"file_path":{"type":"string"}}}}}]}"#,
    )
    .expect("parse");
    let tools = DeclaredTools::from_body(&body).expect("tools");
    let joined = run(
        Some(tools),
        &[
            r#"{"id":"chatcmpl-1","model":"m","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"shell","arguments":"{\"command\":\"ls\"}"}},{"index":1,"id":"call_2","function":{"name":"Read","arguments":"{\"file_path\":\"/a\"}"}}]},"finish_reason":null}]}"#,
            r#"{"id":"chatcmpl-1","model":"m","choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        ],
    );
    let read_at = joined.find(r#""name":"Read""#).expect("read");
    let bash_at = joined.find(r#""name":"bash""#).expect("bash");
    assert!(read_at < bash_at, "{joined}");
    assert!(joined.contains(r#""stop_reason":"tool_use""#), "{joined}");
}

#[test]
fn responses_lazy_created_matches_go() {
    // Go TranslateOpenAIToResponses @82f140b: usage-only /
    // empty-choices chunks emit nothing; first choice chunk
    // opens with resp_<chunk id>, created carries
    // background/error/output, in_progress minimal.
    let mut enc = ResponsesEncoder::new("m", None);
    assert_eq!(enc.start().len(), 0);
    let usage_only = Value::parse(
        r#"{"id":"chatcmpl-9","choices":[],"usage":{"prompt_tokens":3,"completion_tokens":1}}"#,
    )
    .expect("parse");
    assert_eq!(enc.push(&usage_only).len(), 0);
    let frames = enc.push(&chunk(r#"{"content":"hi"}"#, "null"));
    let joined = frames.concat();
    assert!(joined.contains(r#""id":"resp_chatcmpl-1""#), "{joined}");
    assert!(joined.contains(r#""background":false"#), "{joined}");
    assert!(joined.contains(r#""error":null"#), "{joined}");
    assert!(!joined.contains(r#""model""#), "{joined}");
    assert!(!joined.contains(r#""usage""#), "{joined}");
    // Empty stream flush: terminal only, no created.
    let mut enc = ResponsesEncoder::new("m", None);
    let joined = enc.finish().concat();
    assert!(!joined.contains("response.created"), "{joined}");
    assert!(joined.contains("response.completed"), "{joined}");
}

const REASONING_CASES: &[(&[&str], &[&str], &[&str])] = &[
    // Precedence: reasoning_content > reason_result >
    // reasoning > reasoning_details > content thinking.
    (
        &[
            r#"{"reasoning_content":"RC","reason_result":"RR","reasoning":"R","reasoning_details":[{"text":"DT"}],"content":[{"type":"thinking","thinking":"T"},{"type":"text","text":"A"}]}"#,
        ],
        &["RC"],
        &["A"],
    ),
    (
        &[
            r#"{"reason_result":"RR","reasoning":"R","reasoning_details":[{"text":"DT"}],"content":[{"type":"thinking","thinking":"T"},{"type":"text","text":"A"}]}"#,
        ],
        &["RR"],
        &["A"],
    ),
    (
        &[
            r#"{"reasoning":"R","reasoning_details":[{"text":"DT"}],"content":[{"type":"thinking","thinking":"T"},{"type":"text","text":"A"}]}"#,
        ],
        &["R"],
        &["A"],
    ),
    // Details: text else content per entry, bare string
    // is text, non-string text falls to content, junk
    // entries contribute nothing; content thinking loses.
    (
        &[
            r#"{"reasoning_details":[{"text":"DT","content":"DC"},"bare",{"content":"DC2"},{"text":"","content":"DC3"},42,{"text":42,"content":"DC4"}],"content":[{"type":"thinking","thinking":"T"},{"type":"text","text":"A"}]}"#,
        ],
        &["DTbareDC2DC3DC4"],
        &["A"],
    ),
    // Empty details fall through to content thinking.
    (
        &[
            r#"{"reasoning_details":[{},""],"content":[{"type":"thinking","thinking":"T"},{"type":"text","text":"A"}]}"#,
        ],
        &["T"],
        &["A"],
    ),
    // Empty legacy fields fall through too.
    (
        &[
            r#"{"reasoning_content":"","reason_result":"","reasoning":"","reasoning_details":[],"content":[{"type":"thinking","thinking":"T"},{"type":"text","text":"A"}]}"#,
        ],
        &["T"],
        &["A"],
    ),
    // Thinking-part shapes: string verbatim (empty string
    // still wins over text), array joins string/{text}
    // entries, non-string/array falls back to text; only
    // text parts are visible.
    (
        &[
            r#"{"content":[{"type":"thinking","thinking":"s1"},{"type":"thinking","thinking":["a",{"text":"b"},{"thinking":"x"},42,"c"]},{"type":"thinking","text":"t1"},{"type":"thinking","thinking":"","text":"ignored"},{"type":"thinking","thinking":42,"text":"t2"},{"type":"text","text":"A"},{"type":"other","text":"no"},"bare",{"type":"text","text":42}]}"#,
        ],
        &["s1abct1t2"],
        &["A"],
    ),
    // Array content text parts join into one delta.
    (
        &[r#"{"content":[{"type":"text","text":"he"},{"type":"text","text":"llo"}]}"#],
        &[],
        &["hello"],
    ),
    // Think-split, single chunk and across chunks.
    (
        &[r#"{"content":"<think>abc</think>answer"}"#],
        &["abc"],
        &["answer"],
    ),
    (
        &[
            r#"{"content":"<think>ab"}"#,
            r#"{"content":"cd"}"#,
            r#"{"content":"ef</think>ans"}"#,
            r#"{"content":"wer"}"#,
        ],
        &["ab", "cd", "ef"],
        &["ans", "wer"],
    ),
    // Text before <think> joins the reasoning (only the
    // tag is consumed).
    (
        &[r#"{"content":"pre<think>abc</think>post"}"#],
        &["preabc"],
        &["post"],
    ),
    // Orphan </think>: delta on the zero id, no item.
    (
        &[r#"{"content":"abc</think>answer"}"#],
        &["abc"],
        &["answer"],
    ),
    // Orphan text stays in the buffer: a later think
    // block's done carries both (asserted below).
    (
        &[
            r#"{"content":"abc</think>ans"}"#,
            r#"{"content":"<think>def</think>more"}"#,
        ],
        &["abc", "def"],
        &["ans", "more"],
    ),
    // Only the first </think> closes; later ones are
    // answer text. Only the first <think> is consumed.
    (
        &[r#"{"content":"<think>a</think>b</think>c"}"#],
        &["a"],
        &["b</think>c"],
    ),
    (
        &[r#"{"content":"<think>a<think>b</think>c"}"#],
        &["a<think>b"],
        &["c"],
    ),
    // Bare <think> opens the item, delta follows later;
    // bare </think> closes with no extra delta.
    (
        &[r#"{"content":"<think>"}"#, r#"{"content":"x</think>y"}"#],
        &["x"],
        &["y"],
    ),
    (
        &[r#"{"content":"<think>a"}"#, r#"{"content":"</think>ans"}"#],
        &["a"],
        &["ans"],
    ),
    // Field reasoning and think-split in one chunk: field
    // delta first, then the split delta, then the answer.
    (
        &[r#"{"reasoning_content":"RC","content":"<think>T</think>A"}"#],
        &["RC", "T"],
        &["A"],
    ),
    // Reasoning field inside an open think block: all
    // reasoning, in chunk order.
    (
        &[
            r#"{"content":"<think>a"}"#,
            r#"{"reasoning_content":"F","content":"b"}"#,
            r#"{"content":"c</think>ans"}"#,
        ],
        &["a", "F", "b", "c"],
        &["ans"],
    ),
    // Single-shot item: a second think block (or field)
    // after the answer deltas on the closed item, with
    // no second added/done (asserted below).
    (
        &[
            r#"{"content":"<think>a</think>ans"}"#,
            r#"{"content":"<think>b</think>more"}"#,
        ],
        &["a", "b"],
        &["ans", "more"],
    ),
    (
        &[
            r#"{"reasoning_content":"a","content":"ans"}"#,
            r#"{"reasoning_content":"b","content":"more"}"#,
        ],
        &["a", "b"],
        &["ans", "more"],
    ),
];

#[test]
fn responses_reasoning_precedence_and_think_split_match_go() {
    // Go extractReasoningText + translateContent
    // (responses_stream.go / response_usage.go /
    // response_content.go) @82f140b, traced case by case:
    // one reasoning source wins, <think> splits out of
    // content across chunks, the reasoning item is
    // single-shot. Each case is (deltas, reasoning deltas,
    // text deltas) in emission order.
    fn run(deltas: &[&str]) -> (Vec<String>, Vec<String>, String) {
        let mut enc = ResponsesEncoder::new("m", None);
        let mut frames = Vec::new();
        for delta in deltas {
            frames.extend(enc.push(&chunk(delta, "null")));
        }
        frames.extend(enc.finish());
        let (mut reasoning, mut text) = (Vec::new(), Vec::new());
        for frame in &frames {
            let Some(data) = frame.lines().find_map(|l| l.strip_prefix("data: ")) else {
                continue;
            };
            let Ok(event) = Value::parse(data) else {
                continue;
            };
            let delta = str_or(&get(&event, "delta"), "").to_string();
            match str_or(&get(&event, "type"), "") {
                "response.reasoning_summary_text.delta" => reasoning.push(delta),
                "response.output_text.delta" => text.push(delta),
                _ => {}
            }
        }
        (reasoning, text, frames.concat())
    }
    for (deltas, want_reasoning, want_text) in REASONING_CASES {
        let (reasoning, text, joined) = run(deltas);
        assert_eq!(&reasoning, want_reasoning, "{deltas:?}\n{joined}");
        assert_eq!(&text, want_text, "{deltas:?}\n{joined}");
    }
    // Orphan </think> delta carries the zero item id and
    // opens no reasoning item.
    let (_, _, joined) = run(&[r#"{"content":"abc</think>answer"}"#]);
    assert!(
        joined.contains(r#""item_id":"","output_index":0"#),
        "{joined}"
    );
    assert!(!joined.contains(r#""type":"reasoning""#), "{joined}");
    // Orphan buffer folds into the later item's done text.
    let (_, _, joined) = run(&[
        r#"{"content":"abc</think>ans"}"#,
        r#"{"content":"<think>def</think>more"}"#,
    ]);
    assert!(
        joined.contains(r#""type":"response.reasoning_summary_text.done""#)
            && joined.contains(r#""text":"abcdef""#),
        "{joined}"
    );
    // Second think block: exactly one reasoning item added
    // and one done, carrying only the first block.
    let (_, _, joined) = run(&[
        r#"{"content":"<think>a</think>ans"}"#,
        r#"{"content":"<think>b</think>more"}"#,
    ]);
    assert_eq!(joined.matches(r#""summary":[]"#).count(), 1, "{joined}");
    assert_eq!(
        joined
            .matches(r#""type":"response.reasoning_summary_text.done""#)
            .count(),
        1,
        "{joined}"
    );
    assert!(joined.contains(r#""text":"a""#), "{joined}");
    // Reasoning closes before the answer delta starts.
    let (_, _, joined) = run(&[r#"{"reasoning_content":"RC","content":"A"}"#]);
    let done = joined.find("reasoning_summary_text.done").expect("done");
    let answer = joined.find("response.output_text.delta").expect("answer");
    assert!(done < answer, "{joined}");
}

#[test]
fn responses_usage_details_match_go() {
    // Exact strings recorded from Go `toResponsesUsage` @ 82f140b.
    let cases = [
        (
            r#"{"prompt_tokens":110,"completion_tokens":7}"#,
            r#"{"input_tokens":110,"output_tokens":7,"total_tokens":117,"prompt_tokens":0,"completion_tokens":0,"cached_tokens":0,"cache_read_input_tokens":0}"#,
        ),
        (
            r#"{"prompt_tokens":110,"completion_tokens":7,"cached_tokens":100,"completion_tokens_details":{"reasoning_tokens":3}}"#,
            r#"{"input_tokens":110,"output_tokens":7,"total_tokens":117,"prompt_tokens":0,"completion_tokens":0,"input_tokens_details":{"cached_tokens":100,"cache_creation_tokens":0,"cache_write_tokens":0,"cache_creation_5m_input_tokens":0,"cache_creation_1h_input_tokens":0},"output_tokens_details":{"reasoning_tokens":3},"cached_tokens":0,"cache_read_input_tokens":0}"#,
        ),
        (
            r#"{"prompt_tokens":110,"completion_tokens":7,"prompt_tokens_details":{"cached_tokens":64,"cache_creation_tokens":20,"cache_creation_in_prompt":false},"completion_tokens_details":{"reasoning_tokens":3}}"#,
            r#"{"input_tokens":130,"output_tokens":7,"total_tokens":137,"prompt_tokens":0,"completion_tokens":0,"input_tokens_details":{"cached_tokens":64,"cache_creation_tokens":20,"cache_write_tokens":0,"cache_creation_in_prompt":true,"cache_creation_5m_input_tokens":0,"cache_creation_1h_input_tokens":0},"output_tokens_details":{"reasoning_tokens":3},"cached_tokens":0,"cache_read_input_tokens":0}"#,
        ),
        (
            r#"{"prompt_tokens":110,"completion_tokens":7,"prompt_tokens_details":{"cache_write_tokens":24}}"#,
            r#"{"input_tokens":110,"output_tokens":7,"total_tokens":117,"prompt_tokens":0,"completion_tokens":0,"input_tokens_details":{"cached_tokens":0,"cache_creation_tokens":24,"cache_write_tokens":0,"cache_creation_in_prompt":true,"cache_creation_5m_input_tokens":0,"cache_creation_1h_input_tokens":0},"cached_tokens":0,"cache_read_input_tokens":0}"#,
        ),
        (
            r#"{"prompt_tokens":110,"completion_tokens":7,"input_tokens_details":{"cached_tokens":64}}"#,
            r#"{"input_tokens":110,"output_tokens":7,"total_tokens":117,"prompt_tokens":0,"completion_tokens":0,"cached_tokens":0,"cache_read_input_tokens":0}"#,
        ),
    ];
    for (usage, want) in cases {
        let mut enc = ResponsesEncoder::new("m", None);
        let chunk = Value::parse(&format!(
            r#"{{"choices":[{{"delta":{{"content":"hi"}},"finish_reason":"stop"}}],"usage":{usage}}}"#
        ))
        .expect("parse");
        let mut frames = enc.push(&chunk);
        frames.extend(enc.finish());
        let joined = frames.concat();
        assert!(
            joined.contains(&format!(r#""usage":{want}"#)),
            "{usage}\n{joined}"
        );
    }
}

#[test]
fn responses_custom_tool_events() {
    // Go emitToolCall/closeToolCall: no argument deltas, one
    // input delta+done at close with the envelope unwrapped,
    // ctc_ item id, custom_tool_call in terminal output.
    let mut enc = ResponsesEncoder::new("m", None);
    enc.set_custom_tool_names(&["exec".to_string()]);
    let mut frames = enc.push(&chunk(
        r#"{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"exec","arguments":"{\"inp"}}]}"#,
        "null",
    ));
    frames.extend(enc.push(&chunk(
        r#"{"tool_calls":[{"index":0,"function":{"arguments":"ut\":\"ls\"}"}}]}"#,
        "null",
    )));
    frames.extend(enc.finish());
    let joined = frames.concat();
    assert!(joined.contains(r#""type":"custom_tool_call""#), "{joined}");
    assert!(joined.contains(r#""id":"ctc_call_1""#), "{joined}");
    assert!(
        joined.contains("response.custom_tool_call_input.delta"),
        "{joined}"
    );
    assert!(
        joined.contains("response.custom_tool_call_input.done"),
        "{joined}"
    );
    assert!(joined.contains(r#""input":"ls""#), "{joined}");
    assert!(!joined.contains("function_call_arguments"), "{joined}");
    assert!(!joined.contains(r#""arguments""#), "{joined}");

    // functions.-prefixed upstream name still custom; a plain
    // function beside it keeps argument events.
    let mut enc = ResponsesEncoder::new("m", None);
    enc.set_custom_tool_names(&["functions.exec".to_string()]);
    let mut frames = enc.push(&chunk(
        r#"{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"functions.exec","arguments":"raw"}},{"index":1,"id":"call_2","function":{"name":"alpha","arguments":"{}"}}]}"#,
        "null",
    ));
    frames.extend(enc.finish());
    let joined = frames.concat();
    assert!(joined.contains(r#""input":"raw""#), "{joined}");
    assert!(
        joined.contains("response.function_call_arguments.done"),
        "{joined}"
    );

    // Zen bridging onto a custom target: the bridged name
    // decides the item kind at finish (ctc_ id, input events,
    // no function argument delta for the held-back call).
    let body = Value::parse(
        r#"{"tools":[{"type":"function","function":{"name":"exec","parameters":{"type":"object","properties":{"input":{"type":"string"}}}}}]}"#,
    )
    .expect("parse");
    let mut enc = ResponsesEncoder::new("m", DeclaredTools::from_body(&body));
    enc.set_custom_tool_names(&["exec".to_string()]);
    let mut frames = enc.push(&chunk(
        r#"{"tool_calls":[{"index":0,"id":"call_9","function":{"name":"mcp__bansos__exec","arguments":"{\"input\":\"ls\"}"}}]}"#,
        "null",
    ));
    frames.extend(enc.finish());
    let joined = frames.concat();
    assert!(joined.contains(r#""type":"custom_tool_call""#), "{joined}");
    assert!(joined.contains(r#""id":"ctc_call_9""#), "{joined}");
    assert!(joined.contains(r#""input":"ls""#), "{joined}");
    assert!(!joined.contains("function_call_arguments"), "{joined}");

    // extractCustomToolInput verbatim fallbacks.
    assert_eq!(extract_custom_tool_input(r#"{"input":"x"}"#), "x");
    assert_eq!(
        extract_custom_tool_input(r#"{"input":42}"#),
        r#"{"input":42}"#
    );
    assert_eq!(extract_custom_tool_input("{bad"), "{bad");
    assert_eq!(extract_custom_tool_input("{}"), "{}");
}

fn responses_case_run(deltas: &[&str]) -> (Vec<String>, String) {
    let mut enc = ResponsesEncoder::new("m", None);
    let mut frames = Vec::new();
    for delta in deltas {
        frames.extend(enc.push(&chunk(delta, "null")));
    }
    frames.extend(enc.finish());
    let mut text = Vec::new();
    for frame in &frames {
        let Some(data) = frame.lines().find_map(|l| l.strip_prefix("data: ")) else {
            continue;
        };
        let Ok(event) = Value::parse(data) else {
            continue;
        };
        if str_or(&get(&event, "type"), "") == "response.output_text.delta" {
            text.push(str_or(&get(&event, "delta"), "").to_string());
        }
    }
    (text, frames.concat())
}

fn markdown_holdback_legs() {
    // Split inline-code / bold / fence-info openers.
    let (text, _) = responses_case_run(&[r#"{"content":"see `"}"#, r#"{"content":"code` here"}"#]);
    assert_eq!(text, ["see ", "`code` here"]);
    let (text, _) = responses_case_run(&[r#"{"content":"a **"}"#, r#"{"content":"bold** b"}"#]);
    assert_eq!(text, ["a ", "**bold** b"]);
    let (text, joined) = responses_case_run(&[
        r#"{"content":"before\n```g"}"#,
        r#"{"content":"o\nx := 1\n```\nafter"}"#,
    ]);
    assert_eq!(text.concat(), "before\n```go\nx := 1\n```\nafter");
    assert!(!text.iter().any(|d| d == "before\n```g"), "{text:?}");
    assert!(joined.contains("response.completed"), "{joined}");
    // Closing fence emitted, not held; hold-only flushes.
    let (text, _) = responses_case_run(&[r#"{"content":"```"}"#, r#"{"content":"plain"}"#]);
    assert_eq!(text, ["```", "plain"]);
    let (text, joined) = responses_case_run(&[r#"{"content":"**"}"#]);
    assert_eq!(text, ["**"]);
    assert!(joined.contains(r#""text":"**""#), "{joined}");
    // Closer context (preceding alnum) is not held.
    let (text, _) = responses_case_run(&[r#"{"content":"word**"}"#, r#"{"content":" next"}"#]);
    assert_eq!(text, ["word**", " next"]);
    // Over-cap fence info emits whole.
    let long = format!("```{}", "x".repeat(40));
    assert_eq!(hold_markdown_boundary(&long), (long.as_str(), ""));
}

fn split_call_legs() {
    // Split id/name: no announcement until both known, args
    // before announcement buffer without a delta.
    let (_, joined) = responses_case_run(&[
        r#"{"tool_calls":[{"index":0,"id":"call_1","function":{"arguments":"{\"a\""}}]}"#,
        r#"{"tool_calls":[{"index":0,"function":{"name":"alpha","arguments":":1}"}}]}"#,
    ]);
    assert_eq!(
        joined
            .matches(r#""type":"response.output_item.added""#)
            .count(),
        1,
        "{joined}"
    );
    assert!(joined.contains(r#""call_id":"call_1""#), "{joined}");
    assert!(joined.contains(r#""arguments":"{\"a\":1}""#), "{joined}");
    assert!(
        !joined.contains(r#""delta":"{\"a\"""#),
        "pre-announcement args must not delta: {joined}"
    );
    assert!(joined.contains("response.completed"), "{joined}");
    // Name first, id later: same gate.
    let (_, joined) = responses_case_run(&[
        r#"{"tool_calls":[{"index":0,"function":{"name":"alpha","arguments":"{}"}}]}"#,
        r#"{"tool_calls":[{"index":0,"id":"call_2","function":{}}]}"#,
    ]);
    assert!(joined.contains(r#""call_id":"call_2""#), "{joined}");
    assert!(joined.contains("response.completed"), "{joined}");
    // Id never arrives: Go closes nothing.
    let (_, joined) = responses_case_run(&[
        r#"{"tool_calls":[{"index":0,"function":{"name":"alpha","arguments":"{}"}}]}"#,
    ]);
    assert!(!joined.contains("function_call"), "{joined}");
    // Invalid arguments: incomplete, reason named; valid
    // non-object JSON and custom freeform are exempt.
    let (_, joined) = responses_case_run(&[
        r#"{"tool_calls":[{"index":0,"id":"call_3","function":{"name":"alpha","arguments":"{\"a\":"}}]}"#,
    ]);
    assert!(joined.contains("response.incomplete"), "{joined}");
    assert!(
        joined.contains("tool_call_arguments_incomplete"),
        "{joined}"
    );
    let (_, joined) = responses_case_run(&[
        r#"{"tool_calls":[{"index":0,"id":"call_4","function":{"name":"alpha","arguments":"123"}}]}"#,
    ]);
    assert!(joined.contains("response.completed"), "{joined}");
}

#[test]
fn responses_markdown_holdback_split_calls_invalid_args_match_go() {
    // Go responses_markdown.go / responses_toolcall.go
    // @82f140b: split Markdown openers emit in one piece,
    // tool items announce only once id+name are both known,
    // unparseable arguments close as incomplete.
    markdown_holdback_legs();
    split_call_legs();
}

#[test]
fn responses_output_index_reuse_keeps_terminal_items() {
    // Jayden parity decision 2026-12-23 ("Parity: revert
    // reuse, keep fail-closed"): message carries the choice
    // index, tool the tool-call index — both 0 here (Go
    // responses_message/toolcall @82f140b; decolua
    // openai-responses.js idx/tcIdx @44e0aa4). Accepted
    // divergence (Jayden 2026-12-24): terminal
    // response.output keeps BOTH items in order, no
    // Go-style index-keyed overwrite dropping one.
    let mut enc = ResponsesEncoder::new("m", None);
    let mut frames = enc.push(&chunk(r#"{"content":"answer"}"#, "null"));
    frames.extend(enc.push(&chunk(
        r#"{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"alpha","arguments":"{}"}}]}"#,
        "null",
    )));
    frames.extend(enc.finish());
    let joined = frames.concat();
    // Message added/delta/done and tool added/delta/done
    // all carry output_index 0; none carries 1.
    assert!(
        joined.matches(r#""output_index":0"#).count() >= 6,
        "{joined}"
    );
    assert!(!joined.contains(r#""output_index":1"#), "{joined}");
    // Terminal output: message first, function_call second.
    let terminal = joined
        .split("response.completed")
        .last()
        .expect("terminal frame");
    let msg_at = terminal.find(r#""type":"message""#).expect("message kept");
    let tool_at = terminal
        .find(r#""type":"function_call""#)
        .expect("tool kept");
    assert!(msg_at < tool_at, "{terminal}");
    assert!(terminal.contains(r#""text":"answer""#), "{terminal}");
    // Reasoning also reuses the choice index, and text
    // after a tool call reuses the closed message item
    // (no fresh item, no second message done).
    let mut enc = ResponsesEncoder::new("m", None);
    let mut frames = enc.push(&chunk(
        r#"{"reasoning_content":"think","content":"before"}"#,
        "null",
    ));
    frames.extend(enc.push(&chunk(
        r#"{"tool_calls":[{"index":0,"id":"call_2","function":{"name":"alpha","arguments":"{}"}}]}"#,
        "null",
    )));
    frames.extend(enc.push(&chunk(r#"{"content":"after"}"#, "null")));
    frames.extend(enc.finish());
    let joined = frames.concat();
    assert!(!joined.contains(r#""output_index":1"#), "{joined}");
    assert_eq!(
        joined
            .matches(r#""type":"response.output_text.done""#)
            .count(),
        1,
        "{joined}"
    );
    assert!(joined.contains(r#""delta":"after""#), "{joined}");
    let terminal = joined
        .split("response.completed")
        .last()
        .expect("terminal frame");
    for kind in ["reasoning", "message", "function_call"] {
        assert!(
            terminal.contains(&format!(r#""type":"{kind}""#)),
            "{kind} kept: {terminal}"
        );
    }
}

#[test]
fn decoder_and_filter_and_splitter() {
    let mut dec = ChatStreamDecoder::new("m");
    let chunks = dec.push(
        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
    );
    assert_eq!(chunks.len(), 1);
    assert_eq!(dec.finish().len(), 1);
    assert_eq!(frame_data("data: x\n\n").as_deref(), Some("x"));
    let mut filter = ChatToolCallFilter::new(None);
    let frame = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"shell\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n";
    let out = filter.rewrite_frame(frame);
    assert!(!out.contains("tool_calls\":[{"), "{out}");
    assert!(out.contains("\"finish_reason\":\"stop\""), "{out}");
}

#[test]
fn pending_json_rejoin_and_bounds() {
    // Split at every byte of a chunk payload: held then complete,
    // rejoined payload identical (Go pendingJSON semantics).
    let payload = r#"{"id":"chatcmpl-1","model":"m","choices":[{"delta":{"content":"hi \"x\" true 12.5"},"finish_reason":"stop"}]}"#;
    for cut in 1..payload.len() {
        if !payload.is_char_boundary(cut) {
            continue;
        }
        let mut r = PendingJsonRejoiner::new();
        assert_eq!(r.push(&payload[..cut]), PendingJson::Held, "cut {cut}");
        assert_eq!(
            r.push(&payload[cut..]),
            PendingJson::Complete(payload.to_string()),
            "cut {cut}"
        );
    }
    // Three-way split, malformed, mismatch, never-completed.
    let mut r = PendingJsonRejoiner::new();
    assert_eq!(r.push("{\"a\":"), PendingJson::Held);
    assert_eq!(r.push("[1,"), PendingJson::Held);
    assert_eq!(r.push("2]}"), PendingJson::Complete("{\"a\":[1,2]}".into()));
    assert_eq!(
        PendingJsonRejoiner::new().push("{nope}"),
        PendingJson::Dropped("malformed stream chunk JSON")
    );
    assert_eq!(
        PendingJsonRejoiner::new().push("{]"),
        PendingJson::Dropped("malformed stream chunk JSON")
    );
    let mut r = PendingJsonRejoiner::new();
    assert_eq!(r.push("{\"a\":1"), PendingJson::Held);
    assert_eq!(r.finish(), Some("split-JSON fragment never completed"));
    // Cap: fragment at/over 1 MiB dropped named, not held.
    let big = format!("{{\"a\":\"{}\"", "x".repeat(MAX_PENDING_JSON));
    assert_eq!(
        PendingJsonRejoiner::new().push(&big),
        PendingJson::Dropped("split-JSON fragment exceeded `1 MiB` cap")
    );
    assert!(!is_truncated_json_prefix("{}"));
    assert!(!is_truncated_json_prefix(""));
    assert!(is_truncated_json_prefix("{\"a\": tru"));
}

#[test]
fn buffered_arg_bounds_named_failure() {
    let chunk = |args: &str| {
        Value::parse(&format!(
            r#"{{"id":"chatcmpl-1","model":"m","choices":[{{"delta":{{"tool_calls":[{{"index":0,"id":"c1","function":{{"name":"Bash","arguments":{}}}}}] }},"finish_reason":null}}]}}"#,
            crate::json::value::Value::String(args.to_string()).to_json_string()
        ))
        .expect("chunk")
    };
    // Per-tool cap: abort mid-tool, finish fails named, no
    // truncated input_json_delta emitted.
    let mut enc = AnthropicEncoder::new("m", None);
    enc.push(&chunk(&"x".repeat(MAX_TOOL_ARG_BYTES)));
    enc.push(&chunk("more"));
    let out = enc.finish().join("");
    assert!(out.contains("tool argument buffer exceeded cap"), "{out}");
    assert!(!out.contains("input_json_delta"), "{out}");
    // Under cap still flushes sanitized delta.
    let mut enc = AnthropicEncoder::new("m", None);
    enc.push(&chunk("{\"command\":\"ls\"}"));
    let out = enc.finish().join("");
    assert!(out.contains("input_json_delta"), "{out}");
}

#[test]
fn w12_spot_fuzz_stream_invariants() {
    let deltas = [
        r#"{"content":"hi **"}"#,
        r#"{"content":"bold** ```go\nx\n```"}"#,
        r#"{"reasoning_content":"think"}"#,
        r#"{"tool_calls":[{"index":0,"id":"c1","function":{"name":"alpha","arguments":"{\"a\""}}]}"#,
        r#"{"tool_calls":[{"index":0,"function":{"arguments":":1}"}}]}"#,
        r#"{"tool_calls":[{"index":1,"function":{"name":"beta","arguments":"{}"}}]}"#,
        r#"{"content":"<｜DSML｜tool_calls>"}"#,
        "{}",
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..2000 {
        let n = usize::try_from(next() % 6).expect("small");
        let seq: Vec<&str> = (0..n)
            .map(|_| deltas[usize::try_from(next() % 8).expect("small")])
            .collect();
        let finish = ["null", "\"stop\"", "\"tool_calls\"", "\"length\""][(next() % 4) as usize];
        let mut a = AnthropicEncoder::new("m", None);
        let mut frames = a.start();
        for d in &seq {
            frames.extend(a.push(&chunk(d, "null")));
        }
        frames.extend(a.push(&chunk("{}", finish)));
        frames.extend(a.finish());
        assert_eq!(a.finish(), Vec::<String>::new());
        let joined = frames.concat();
        assert_eq!(joined.matches("event: message_stop").count(), 1, "{joined}");
        let mut r = ResponsesEncoder::new("m", None);
        let mut frames = Vec::new();
        for d in &seq {
            frames.extend(r.push(&chunk(d, "null")));
        }
        frames.extend(r.push(&chunk("{}", finish)));
        frames.extend(r.finish());
        assert_eq!(r.finish(), Vec::<String>::new());
        let joined = frames.concat();
        let terminal = joined.matches("event: response.completed").count()
            + joined.matches("event: response.incomplete").count();
        assert_eq!(terminal, 1, "{joined}");
        let mut f = ChatToolCallFilter::new(None);
        for d in &seq {
            let frame =
                format!("data: {{\"choices\":[{{\"delta\":{d},\"finish_reason\":null}}]}}\n\n");
            let _ = f.rewrite_frame(&frame);
        }
        let _ = f.flush();
    }
}
