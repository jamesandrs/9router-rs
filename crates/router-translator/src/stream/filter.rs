use std::collections::HashMap;

use router_core::convert::float64_from_i64;

use crate::json::ordered::format_go_float;
use crate::json::value::Value;
use crate::responses::{
    as_str, get, go_int64, is_arr, is_num, is_obj, is_undef, items, mem, now_base36, now_milli,
    num_val, obj, parse_json, str_val, with,
};
use crate::tools::caller::DeclaredTools;

use super::gojson::{go_any, go_json_marshal};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ChatCallIndex {
    bits: u64,
    present: bool,
}

impl ChatCallIndex {
    fn absent() -> Self {
        Self {
            bits: 0,
            present: false,
        }
    }
    fn of(value: f64) -> Self {
        // Go float map keys: +0 and -0 are the same key.
        let value = if value == 0.0 { 0.0 } else { value };
        Self {
            bits: value.to_bits(),
            present: true,
        }
    }
    fn value(self) -> f64 {
        f64::from_bits(self.bits)
    }
}

struct BridgedChatCall {
    id: Option<String>,
    name: String,
    args: String,
    rename: bool,
}

/// Filters a raw chat SSE stream: tool calls the caller never
/// declared are buffered and bridged onto the caller's own tools
/// when possible, dropped when the caller declared no tools, and
/// forwarded as-is otherwise. A `finish_reason` of `"tool_calls"`
/// with nothing forwarded becomes `"stop"`.
pub struct ChatToolCallFilter {
    tools: Option<DeclaredTools>,
    verdict: HashMap<ChatCallIndex, bool>,
    bridged: HashMap<ChatCallIndex, BridgedChatCall>,
    order: Vec<ChatCallIndex>,
    forwarded: bool,
    envelope: Vec<(String, Value)>,
}

impl ChatToolCallFilter {
    #[must_use]
    pub fn new(tools: Option<DeclaredTools>) -> Self {
        Self {
            tools,
            verdict: HashMap::new(),
            bridged: HashMap::new(),
            order: Vec::new(),
            forwarded: false,
            envelope: Vec::new(),
        }
    }

    fn envelope_field(&self, key: &str, fallback: Value) -> Value {
        match self.envelope.iter().find(|(k, _)| k == key) {
            Some((_, v)) if *v != Value::Null => v.clone(),
            _ => fallback,
        }
    }

    fn flush_bridged(&mut self) -> String {
        if self.order.is_empty() {
            return String::new();
        }
        let mut tool_calls: Vec<Value> = Vec::new();
        for index in self.order.clone() {
            let Some(b) = self.bridged.get(&index) else {
                continue;
            };
            let id = if let Some(id) = &b.id {
                id.clone()
            } else {
                let label = if index.present {
                    go_int64(index.value()).to_string()
                } else {
                    "undefined".to_string()
                };
                format!("call_{label}_{}", now_base36())
            };
            let args = b.args.clone();
            let call = self.tools.as_ref().and_then(|tools| {
                if b.rename {
                    tools.own_args(&b.name, &args)
                } else {
                    tools.bridge(&b.name, &args, &id)
                }
            });
            let (name, arguments) = match call {
                Some(call) => (call.name, call.arguments),
                None => (
                    b.name.clone(),
                    if args.is_empty() {
                        "{}".to_string()
                    } else {
                        args
                    },
                ),
            };
            let mut entry = vec![
                mem("id", str_val(&id)),
                mem("type", str_val("function")),
                mem(
                    "function",
                    obj(vec![
                        mem("name", str_val(&name)),
                        mem("arguments", str_val(&arguments)),
                    ]),
                ),
            ];
            if index.present {
                entry.push(mem("index", index_value(index.value())));
            }
            tool_calls.push(obj(entry));
        }
        self.bridged.clear();
        self.order.clear();
        self.forwarded = true;
        let payload = obj(vec![
            mem("id", self.envelope_field("id", str_val("chatcmpl-bridge"))),
            mem("object", str_val("chat.completion.chunk")),
            mem(
                "created",
                self.envelope_field("created", Value::from(now_milli() / 1000)),
            ),
            mem("model", self.envelope_field("model", str_val(""))),
            mem(
                "choices",
                Value::Array(vec![obj(vec![
                    mem("index", Value::from(0_i64)),
                    mem(
                        "delta",
                        obj(vec![mem("tool_calls", Value::Array(tool_calls))]),
                    ),
                    mem("finish_reason", Value::Null),
                ])]),
            ),
        ]);
        format!("data: {}\n\n", go_json_marshal(&payload))
    }

    /// Emit any buffered bridged calls at end of stream.
    /// `rewrite_frame` already flushes on `[DONE]` and on a
    /// finish-reason frame, so this is usually empty.
    pub fn flush(&mut self) -> String {
        self.flush_bridged()
    }

    /// Filter one SSE frame (with or without its trailing blank
    /// line). Unchanged frames come back byte-identical; a flushed
    /// bridged call may prefix the returned frame.
    pub fn rewrite_frame(&mut self, frame: &str) -> String {
        let line = frame.trim_start_matches([' ', '\t', '\r', '\n']);
        let Some(rest) = line.strip_prefix("data:") else {
            return frame.to_string();
        };
        let payload = rest.trim_matches(|c: char| c.is_whitespace());
        if payload == "[DONE]" {
            return format!("{}{frame}", self.flush_bridged());
        }
        if payload.is_empty() {
            return frame.to_string();
        }
        // Fast path: a plain content/reasoning delta needs no
        // filtering; only tool_calls and finish frames can change.
        if !payload.contains("\"tool_calls\"")
            && !payload.contains("\"finish_reason\":\"")
            && !payload.contains("\"finish_reason\": \"")
        {
            return frame.to_string();
        }
        let Some(parsed) = parse_json(payload) else {
            return frame.to_string();
        };
        let Some(mut root) = go_any(&parsed) else {
            return frame.to_string();
        };
        if !is_obj(&root) || is_undef(&root) {
            return frame.to_string();
        }
        self.capture_envelope(&root);
        let choices = get(&root, "choices");
        if !is_arr(&choices) || items(&choices).is_empty() {
            return frame.to_string();
        }
        let choice = items(&choices)[0].clone();
        if !is_obj(&choice) || is_undef(&choice) {
            return frame.to_string();
        }
        let changed = false;
        let new_choice = choice.clone();

        let (mut new_choice, mut changed) = self.filter_delta(&choice, new_choice, changed);
        let mut prefix = String::new();
        let finish_reason = get(&choice, "finish_reason");
        if js_truthy_any(&finish_reason) {
            prefix = self.flush_bridged();
            if !prefix.is_empty() && finish_reason != str_val("tool_calls") {
                new_choice = with(&new_choice, "finish_reason", str_val("tool_calls"));
                changed = true;
            }
        }
        if get(&new_choice, "finish_reason") == str_val("tool_calls") && !self.forwarded {
            new_choice = with(&new_choice, "finish_reason", str_val("stop"));
            changed = true;
        }
        if !changed {
            return format!("{prefix}{frame}");
        }
        let mut new_choices = items(&choices);
        new_choices[0] = new_choice;
        root = with(&root, "choices", Value::Array(new_choices));
        format!("{prefix}data: {}\n\n", go_json_marshal(&root))
    }
    fn capture_envelope(&mut self, root: &Value) {
        if js_truthy_any(&get(root, "id")) || js_truthy_any(&get(root, "model")) {
            self.envelope = vec![
                mem("id", get(root, "id")),
                mem("model", get(root, "model")),
                mem("created", get(root, "created")),
            ];
            // Missing members are nil in the Go map; get() yields
            // undefined, which envelope_field must treat as absent.
            for (_, v) in &mut self.envelope {
                if is_undef(v) {
                    *v = Value::Null;
                }
            }
        }
    }

    fn filter_delta(
        &mut self,
        choice: &Value,
        mut new_choice: Value,
        mut changed: bool,
    ) -> (Value, bool) {
        let delta = get(choice, "delta");
        if is_obj(&delta) && !is_undef(&delta) {
            let calls = get(&delta, "tool_calls");
            if is_arr(&calls) {
                let calls = items(&calls);
                let mut kept: Vec<Value> = Vec::new();
                for raw in &calls {
                    let tc = if is_obj(raw) && !is_undef(raw) {
                        Some(raw.clone())
                    } else {
                        None
                    };
                    let mut index = ChatCallIndex::absent();
                    let mut function: Option<Value> = None;
                    if let Some(tc) = &tc {
                        if let Some(n) = get(tc, "index").as_f64()
                            && is_num(&get(tc, "index"))
                        {
                            index = ChatCallIndex::of(n);
                        }
                        let f = get(tc, "function");
                        if is_obj(&f) && !is_undef(&f) {
                            function = Some(f);
                        }
                    }
                    if let Some(function) = &function
                        && let Some(name) = as_str(&get(function, "name"))
                    {
                        let name = name.to_string();
                        if !self.verdict.contains_key(&index) {
                            let own = self.tools.as_ref().is_some_and(|t| t.has(&name));
                            let rename = own
                                && self
                                    .tools
                                    .as_ref()
                                    .is_some_and(|t| t.rename_own_args(&name));
                            self.verdict.insert(index, own && !rename);
                            let has_translate = if rename {
                                true
                            } else if own {
                                false
                            } else {
                                self.tools.as_ref().is_some_and(|t| t.has_bridge(&name))
                            };
                            if has_translate {
                                let id = tc
                                    .as_ref()
                                    .and_then(|tc| as_str(&get(tc, "id")).map(str::to_string));
                                self.bridged.insert(
                                    index,
                                    BridgedChatCall {
                                        id,
                                        name,
                                        args: String::new(),
                                        rename,
                                    },
                                );
                                self.order.push(index);
                            } else if !own && self.tools.as_ref().is_some_and(DeclaredTools::any) {
                                self.verdict.insert(index, true);
                            }
                        }
                    }
                    if let Some(b) = self.bridged.get_mut(&index)
                        && let Some(function) = &function
                        && let Some(args) = as_str(&get(function, "arguments"))
                    {
                        b.args.push_str(args);
                    }
                    match self.verdict.get(&index) {
                        None | Some(true) => kept.push(raw.clone()),
                        Some(false) => {}
                    }
                }
                if !kept.is_empty() {
                    self.forwarded = true;
                }
                if kept.len() != calls.len() {
                    changed = true;
                    let mut new_delta = delta.clone();
                    if kept.is_empty() {
                        if let Value::Object(members) = &mut new_delta {
                            members.retain(|(k, _)| k != "tool_calls");
                        }
                    } else {
                        new_delta = with(&new_delta, "tool_calls", Value::Array(kept));
                    }
                    new_choice = with(&new_choice, "delta", new_delta);
                }
            }
        }

        (new_choice, changed)
    }
}

pub(super) fn index_value(v: f64) -> Value {
    let i = go_int64(v);
    // Go exact index check, bit-exact: nonzero equal floats share
    // bits; `+-0` is the one `==`-equal pair with differing bits
    // (go_int64(+-0) == 0); `NaN`/inf bits never match the finite
    // integer cast, so both stay float, as with `==`.
    if v.to_bits() == float64_from_i64(i).to_bits() || v.abs().to_bits() == 0 {
        Value::from(i)
    } else {
        Value::Number(format_go_float(v))
    }
}

/// `jsTruthy` over a Go `any` value: arrays/objects are truthy,
/// numbers are truthy when non-zero (an overflowing literal never
/// reaches here — unmarshal rejects it).
fn js_truthy_any(value: &Value) -> bool {
    match value {
        Value::Null | Value::Undefined => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(_) => num_val(value) != 0.0,
        Value::Array(_) | Value::Object(_) => true,
    }
}
