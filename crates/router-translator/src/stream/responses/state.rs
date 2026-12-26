use std::collections::{HashMap, HashSet};

use crate::json::value::Value;
use crate::responses::{base36_of, mem, next_resp_seq, now_base36, now_milli, obj, str_val};
use crate::tools::caller::DeclaredTools;

use super::{RespStreamCall, ResponsesEncoder, ResponsesFlags, responses_event_frame};

impl ResponsesEncoder {
    #[must_use]
    pub fn new(model: &str, tools: Option<DeclaredTools>) -> Self {
        let seq = next_resp_seq();
        Self {
            model: model.to_string(),
            tools,
            custom_tool_names: HashSet::new(),
            flags: ResponsesFlags::default(),
            response_id: format!("resp_{}{}", now_base36(), base36_of(seq)),
            created_at: now_milli() / 1000,
            choice_index: 0,
            message: None,
            reasoning: None,
            reasoning_buf: String::new(),
            msg_hold: String::new(),
            calls: HashMap::new(),
            call_order: Vec::new(),
            items: Vec::new(),
            input_tokens: 0,
            output_tokens: 0,
            usage_source: obj(Vec::new()),
            raw_finish: String::new(),
            seq: 0,
        }
    }

    /// Go `ResponsesState.SetCustomToolNames` @`82f140b`: mark
    /// which function names are freeform custom tools, so their
    /// calls replay as `custom_tool_call` items with
    /// `custom_tool_call_input` events instead of JSON arguments.
    /// Replaces any previous set; each name is stored bare and
    /// `functions.`-stripped.
    pub fn set_custom_tool_names(&mut self, names: &[String]) {
        self.custom_tool_names = names
            .iter()
            .flat_map(|name| {
                [
                    name.clone(),
                    name.strip_prefix("functions.").unwrap_or(name).to_string(),
                ]
            })
            .collect();
    }

    /// Go `isCustomTool`: bare or `functions.`-prefixed spelling.
    pub(super) fn is_custom_tool(&self, name: &str) -> bool {
        !name.is_empty()
            && (self.custom_tool_names.contains(name)
                || self
                    .custom_tool_names
                    .contains(name.strip_prefix("functions.").unwrap_or(name)))
    }

    /// One tool-call output item: `custom_tool_call` carrying
    /// freeform `input`, or `function_call` carrying JSON
    /// `arguments` (Go `emitToolCall`/`closeToolCall` item shape;
    /// `status` is this encoder's existing lifecycle field).
    pub(super) fn tool_item(&self, call: &RespStreamCall, status: &str, payload: &str) -> Value {
        let custom = self.is_custom_tool(&call.name);
        obj(vec![
            mem("id", str_val(&call.item_id)),
            mem(
                "type",
                str_val(if custom {
                    "custom_tool_call"
                } else {
                    "function_call"
                }),
            ),
            mem("status", str_val(status)),
            mem("call_id", str_val(&call.call_id)),
            mem("name", str_val(&call.name)),
            mem(if custom { "input" } else { "arguments" }, str_val(payload)),
        ])
    }

    /// Go stamps every event with `sequence_number` from 1.
    pub(super) fn frame(&mut self, type_: &str, data: &Value) -> String {
        self.seq += 1;
        let data = data.with("sequence_number", Value::from(self.seq));
        responses_event_frame(type_, &data)
    }

    /// Go lazy start: `response.created`/`in_progress` wait for
    /// the first chunk carrying a choice; usage-only and empty
    /// chunks emit nothing. Explicit start is therefore a no-op.
    pub fn start(&mut self) -> Vec<String> {
        Vec::new()
    }

    pub(super) fn open(&mut self) -> Vec<String> {
        if self.flags.contains(ResponsesFlags::STARTED) {
            return Vec::new();
        }
        self.flags.set(ResponsesFlags::STARTED, true);
        // Go responses_stream.go @82f140b exact shapes: created
        // carries background/error/output, in_progress is minimal,
        // neither carries model/usage.
        let created = obj(vec![mem(
            "response",
            obj(vec![
                mem("id", str_val(&self.response_id)),
                mem("object", str_val("response")),
                mem("created_at", Value::from(self.created_at)),
                mem("status", str_val("in_progress")),
                mem("background", Value::Bool(false)),
                mem("error", Value::Null),
                mem("output", Value::Array(Vec::new())),
            ]),
        )]);
        let in_progress = obj(vec![mem(
            "response",
            obj(vec![
                mem("id", str_val(&self.response_id)),
                mem("object", str_val("response")),
                mem("created_at", Value::from(self.created_at)),
                mem("status", str_val("in_progress")),
            ]),
        )]);
        vec![
            self.frame("response.created", &created),
            self.frame("response.in_progress", &in_progress),
        ]
    }
}
