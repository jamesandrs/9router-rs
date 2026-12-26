use std::collections::HashMap;

use crate::json::value::Value;
use crate::responses::{
    as_str, base36_rand, coalesce, get, go_int64, is_num, is_undef, js_stringify, mem, members,
    now_milli, num_val, obj, parse_json, str_or, str_val, truthy, with,
};

use super::sse::frame_payloads;

// ---------- Responses -> chat stream decoder ----------

/// Translates upstream Responses SSE frames into `OpenAI`
/// `chat.completion.chunk` values. The terminal `[DONE]` marker has
/// no value representation and is not returned; `finish` emits the
/// closing chunk if the upstream hung up before
/// `response.completed`/`incomplete`.
pub struct ChatStreamDecoder {
    model: String,
    id: String,
    created: i64,
    role_sent: bool,
    saw_tool: bool,
    closed: bool,
    tool_index: HashMap<String, i64>,
    args_sent: HashMap<String, bool>,
}

impl ChatStreamDecoder {
    #[must_use]
    pub fn new(model: &str) -> Self {
        Self {
            model: model.to_string(),
            id: format!("chatcmpl_{}", base36_rand(10)),
            created: now_milli() / 1000,
            role_sent: false,
            saw_tool: false,
            closed: false,
            tool_index: HashMap::new(),
            args_sent: HashMap::new(),
        }
    }

    /// Decode one SSE frame (a bare data payload or several frames
    /// at once also work) into zero or more chat chunks.
    pub fn push(&mut self, frame: &str) -> Vec<Value> {
        let mut out = Vec::new();
        for payload in frame_payloads(frame) {
            if payload.is_empty() || payload == "[DONE]" {
                continue;
            }
            let Some(event) = parse_json(&payload) else {
                continue; // a malformed frame is not worth killing the stream
            };
            out.extend(self.handle(&event));
        }
        out
    }

    /// Close the chat stream if no terminal event arrived.
    pub fn finish(&mut self) -> Vec<Value> {
        if self.closed {
            return Vec::new();
        }
        self.closed = true;
        let finish = if self.saw_tool { "tool_calls" } else { "stop" };
        vec![self.chunk(obj(Vec::new()), str_val(finish))]
    }

    fn chunk(&self, delta: Value, finish: Value) -> Value {
        obj(vec![
            mem("id", str_val(&self.id)),
            mem("object", str_val("chat.completion.chunk")),
            mem("created", Value::from(self.created)),
            mem("model", str_val(&self.model)),
            mem(
                "choices",
                Value::Array(vec![obj(vec![
                    mem("index", Value::from(0_i64)),
                    mem("delta", delta),
                    mem("finish_reason", finish),
                ])]),
            ),
        ])
    }

    fn with_role(&mut self, delta: Value) -> Value {
        if self.role_sent {
            return delta;
        }
        self.role_sent = true;
        let mut out = vec![mem("role", str_val("assistant"))];
        for (k, v) in members(&delta) {
            if k != "role" {
                out.push((k, v));
            }
        }
        obj(out)
    }

    fn handle(&mut self, event: &Value) -> Vec<Value> {
        match str_or(&get(event, "type"), "") {
            "response.output_text.delta" => {
                if let Some(s) = as_str(&get(event, "delta"))
                    && !s.is_empty()
                {
                    let delta = self.with_role(obj(vec![mem("content", str_val(s))]));
                    return vec![self.chunk(delta, Value::Null)];
                }
                Vec::new()
            }
            "response.output_item.added" => {
                let item = get(event, "item");
                if str_or(&get(&item, "type"), "") != "function_call" {
                    return Vec::new();
                }
                let index = i64::try_from(self.tool_index.len()).unwrap_or(i64::MAX);
                let key = output_index_key(event);
                self.tool_index.insert(key.clone(), index);
                self.saw_tool = true;
                let upfront = str_or(&get(&item, "arguments"), "").to_string();
                if !upfront.is_empty() {
                    self.args_sent.insert(key, true);
                }
                let id = coalesce(
                    coalesce(get(&item, "call_id"), get(&item, "id")),
                    str_val(&format!("call_{}", base36_rand(10))),
                );
                let delta = obj(vec![mem(
                    "tool_calls",
                    Value::Array(vec![obj(vec![
                        mem("index", Value::from(index)),
                        mem("id", id),
                        mem("type", str_val("function")),
                        mem(
                            "function",
                            obj(vec![
                                mem("name", coalesce(get(&item, "name"), str_val("tool"))),
                                mem("arguments", str_val(&upfront)),
                            ]),
                        ),
                    ])]),
                )]);
                let delta = self.with_role(delta);
                vec![self.chunk(delta, Value::Null)]
            }
            "response.function_call_arguments.delta" => {
                let key = output_index_key(event);
                let Some(&index) = self.tool_index.get(&key) else {
                    return Vec::new();
                };
                let Some(delta) = as_str(&get(event, "delta")).map(str::to_string) else {
                    return Vec::new();
                };
                self.args_sent.insert(key, true);
                vec![self.tool_args_chunk(index, &delta)]
            }
            "response.function_call_arguments.done" | "response.output_item.done" => {
                let key = output_index_key(event);
                let Some(&index) = self.tool_index.get(&key) else {
                    return Vec::new();
                };
                if self.args_sent.get(&key).copied().unwrap_or(false) {
                    return Vec::new();
                }
                let mut whole = str_or(&get(event, "arguments"), "").to_string();
                if whole.is_empty() && as_str(&get(event, "arguments")).is_none() {
                    whole = str_or(&get(&get(event, "item"), "arguments"), "").to_string();
                }
                if whole.is_empty() {
                    return Vec::new();
                }
                self.args_sent.insert(key, true);
                vec![self.tool_args_chunk(index, &whole)]
            }
            "response.completed" | "response.incomplete" => {
                if self.closed {
                    return Vec::new();
                }
                self.closed = true;
                let finish = if self.saw_tool {
                    "tool_calls"
                } else if str_or(&get(event, "type"), "") == "response.incomplete" {
                    "length"
                } else {
                    "stop"
                };
                let mut final_chunk = self.chunk(obj(Vec::new()), str_val(finish));
                let usage = get(&get(event, "response"), "usage");
                if truthy(&usage) {
                    final_chunk = with(&final_chunk, "usage", chat_usage(&usage));
                }
                vec![final_chunk]
            }
            // response.created / in_progress / content_part.* /
            // reasoning / ping carry nothing chat expresses.
            _ => Vec::new(),
        }
    }

    fn tool_args_chunk(&self, index: i64, args: &str) -> Value {
        self.chunk(
            obj(vec![mem(
                "tool_calls",
                Value::Array(vec![obj(vec![
                    mem("index", Value::from(index)),
                    mem("function", obj(vec![mem("arguments", str_val(args))])),
                ])]),
            )]),
            Value::Null,
        )
    }
}

fn output_index_key(event: &Value) -> String {
    let oi = get(event, "output_index");
    if is_undef(&oi) {
        "undefined".to_string()
    } else {
        js_stringify(&oi)
    }
}

/// Responses usage `{input_tokens, output_tokens, ...}` -> chat
/// usage `{prompt_tokens, completion_tokens, ...}`.
fn chat_usage(usage: &Value) -> Value {
    let in_tok = coalesce(get(usage, "input_tokens"), Value::from(0_i64));
    let out_tok = coalesce(get(usage, "output_tokens"), Value::from(0_i64));
    let mut total = get(usage, "total_tokens");
    if crate::responses::nullish(&total) {
        let sum = num_val(&in_tok) + num_val(&out_tok);
        let integral = crate::responses::integral_exact(sum);
        total = if integral {
            Value::from(go_int64(sum))
        } else {
            Value::float_js(sum)
        };
    }
    let mut out = obj(vec![
        mem("prompt_tokens", in_tok),
        mem("completion_tokens", out_tok),
        mem("total_tokens", total),
    ]);
    let cached = coalesce(
        get(&get(usage, "input_tokens_details"), "cached_tokens"),
        get(&get(usage, "prompt_tokens_details"), "cached_tokens"),
    );
    if is_num(&cached) {
        out = with(
            &out,
            "prompt_tokens_details",
            obj(vec![mem("cached_tokens", cached)]),
        );
    }
    out
}

// ---------- chat tool-call filter ----------
