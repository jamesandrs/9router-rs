use crate::json::value::Value;
use crate::responses::{base36_rand, mem, obj, parse_json, str_val};
use crate::tools::caller::{DeclaredTools, TranslatedCall};

use super::super::usage::responses_usage;
use super::{
    CallFlags, RespStreamItem, ResponsesEncoder, ResponsesFlags, extract_custom_tool_input,
};

impl ResponsesEncoder {
    /// Bridge held-back calls, close open items and emit
    /// `response.completed`. Idempotent.
    pub fn finish(&mut self) -> Vec<String> {
        if self.flags.contains(ResponsesFlags::FINISHED) {
            return Vec::new();
        }
        self.flags.set(ResponsesFlags::FINISHED, true);
        let mut out = Vec::new();
        self.bridge_dropped_calls();
        // Go closeToolCall: a call whose id never arrived closes
        // nothing; a nameless call is dropped here instead of
        // Go's done-without-added `name:""` item (documented
        // divergence — a Responses item requires a name).
        let visible: Vec<i64> = self
            .call_order
            .iter()
            .copied()
            .filter(|i| {
                self.calls.get(i).is_some_and(|c| {
                    !c.flags.contains(CallFlags::DROPPED)
                        && (c.flags.contains(CallFlags::ANNOUNCED)
                            || c.flags.contains(CallFlags::BRIDGED))
                })
            })
            .collect();
        if self.message.is_none() && visible.is_empty() && self.msg_hold.is_empty() {
            // Reasoning-only reply folds into a message. With
            // neither reasoning nor a visible call (empty stream,
            // dropped/unannounced calls) Go emits no message
            // item at all.
            let fold = if self.calls.is_empty() {
                self.reasoning
                    .as_ref()
                    .map_or_else(String::new, |r| r.text.clone())
            } else {
                String::new()
            };
            out.extend(self.close_reasoning());
            if !fold.is_empty() {
                out.extend(self.append_text(&fold));
            }
        }
        out.extend(self.close_reasoning());
        out.extend(self.close_message());
        self.announce_bridged(&visible, &mut out);
        self.close_visible(&visible, &mut out);
        out.push(self.completed_frame(&visible));
        out
    }

    fn bridge_dropped_calls(&mut self) {
        for index in self.call_order.clone() {
            let Some(call) = self.calls.get(&index) else {
                continue;
            };
            if !call.flags.contains(CallFlags::DROPPED) {
                continue;
            }
            let mut translated: Option<TranslatedCall> = None;
            if call.flags.contains(CallFlags::HAS_TRANSLATE)
                && let Some(tools) = &self.tools
            {
                translated = tools.bridge(&call.name, &call.args, &call.call_id);
            }
            if translated.is_none() && self.tools.as_ref().is_some_and(DeclaredTools::any) {
                let args = if call.args.is_empty() {
                    "{}".to_string()
                } else {
                    call.args.clone()
                };
                translated = Some(TranslatedCall {
                    name: call.name.clone(),
                    arguments: args,
                });
            }
            let Some(translated) = translated else {
                continue;
            };
            if let Some(call) = self.calls.get_mut(&index) {
                call.name = translated.name;
                call.args = translated.arguments;
                call.flags.set(CallFlags::DROPPED, false);
                call.flags.set(CallFlags::BRIDGED, true);
                // Bridged caller-tools calls are this encoder's
                // own surface: mint the id the provider never
                // sent so the bridged item is still well-formed.
                if call.call_id.is_empty() {
                    call.call_id = format!("call_{}", base36_rand(10));
                }
                if call.item_id.is_empty() {
                    call.item_id = format!("fc_{}", base36_rand(10));
                }
            }
        }
    }

    fn announce_bridged(&mut self, visible: &[i64], out: &mut Vec<String>) {
        for index in visible {
            let Some(call) = self.calls.get(index) else {
                continue;
            };
            if !call.flags.contains(CallFlags::BRIDGED) {
                continue;
            }
            let output_index = *index;
            let custom = self
                .calls
                .get(index)
                .is_some_and(|call| self.is_custom_tool(&call.name));
            if let Some(call) = self.calls.get_mut(index) {
                call.output_index = output_index;
                // The bridged name decides the item kind, so the
                // id prefix follows it (ctc_ for a custom target).
                if custom {
                    call.item_id = format!("ctc_{}", call.call_id);
                } else if call.item_id.starts_with("ctc_") {
                    call.item_id = format!("fc_{}", base36_rand(10));
                }
            }
            let Some(call) = self.calls.get(index).cloned() else {
                continue;
            };
            let item = self.tool_item(&call, "in_progress", "");
            out.push(self.frame(
                "response.output_item.added",
                &obj(vec![
                    mem("output_index", Value::from(call.output_index)),
                    mem("item", item),
                ]),
            ));
            if !self.is_custom_tool(&call.name) {
                out.push(self.frame(
                    "response.function_call_arguments.delta",
                    &obj(vec![
                        mem("item_id", str_val(&call.item_id)),
                        mem("output_index", Value::from(call.output_index)),
                        mem("delta", str_val(&call.args)),
                    ]),
                ));
            }
        }
    }

    fn close_visible(&mut self, visible: &[i64], out: &mut Vec<String>) {
        for index in visible {
            let Some(call) = self.calls.get(index).cloned() else {
                continue;
            };
            let args = if call.args.is_empty() {
                "{}".to_string()
            } else {
                call.args.clone()
            };
            // Go closeToolCall: a custom call closes with one
            // input delta + done carrying the unwrapped freeform
            // input, never function_call_arguments events.
            let (payload, close_frames) = if self.is_custom_tool(&call.name) {
                let input = extract_custom_tool_input(&args);
                let frames = vec![
                    self.frame(
                        "response.custom_tool_call_input.delta",
                        &obj(vec![
                            mem("item_id", str_val(&call.item_id)),
                            mem("output_index", Value::from(call.output_index)),
                            mem("delta", str_val(&input)),
                        ]),
                    ),
                    self.frame(
                        "response.custom_tool_call_input.done",
                        &obj(vec![
                            mem("item_id", str_val(&call.item_id)),
                            mem("output_index", Value::from(call.output_index)),
                            mem("input", str_val(&input)),
                        ]),
                    ),
                ];
                (input, frames)
            } else {
                let frames = vec![self.frame(
                    "response.function_call_arguments.done",
                    &obj(vec![
                        mem("item_id", str_val(&call.item_id)),
                        mem("output_index", Value::from(call.output_index)),
                        mem("arguments", str_val(&args)),
                    ]),
                )];
                (args, frames)
            };
            out.extend(close_frames);
            let item = self.tool_item(&call, "completed", &payload);
            let output_index = call.output_index;
            self.items.push(RespStreamItem {
                output_index,
                item: item.clone(),
            });
            out.push(self.frame(
                "response.output_item.done",
                &obj(vec![
                    mem("output_index", Value::from(output_index)),
                    mem("item", item),
                ]),
            ));
        }
    }

    fn completed_frame(&mut self, visible: &[i64]) -> String {
        let mut sorted: Vec<&RespStreamItem> = self.items.iter().collect();
        sorted.sort_by_key(|item| item.output_index);
        let output: Vec<Value> = sorted.iter().map(|item| item.item.clone()).collect();
        // Go: length/content_filter -> response.incomplete, and
        // a non-custom call closing with arguments that do not
        // parse is tool_call_arguments_incomplete (finish-reason
        // incomplete is applied first and never overwritten;
        // custom freeform input is exempt, empty args are "{}").
        let invalid_args = visible.iter().any(|index| {
            self.calls.get(index).is_some_and(|call| {
                !self.is_custom_tool(&call.name)
                    && !call.args.is_empty()
                    && parse_json(&call.args).is_none()
            })
        });
        let incomplete_reason = match self.raw_finish.as_str() {
            "length" => Some("max_output_tokens"),
            "content_filter" => Some("content_filter"),
            _ if invalid_args => Some("tool_call_arguments_incomplete"),
            _ => None,
        };
        let mut response = obj(vec![
            mem("id", str_val(&self.response_id)),
            mem("object", str_val("response")),
            mem("created_at", Value::from(self.created_at)),
            mem(
                "status",
                str_val(if incomplete_reason.is_some() {
                    "incomplete"
                } else {
                    "completed"
                }),
            ),
            mem("model", str_val(&self.model)),
            mem("output", Value::Array(output)),
            mem("parallel_tool_calls", Value::Bool(true)),
            mem(
                "usage",
                responses_usage(self.input_tokens, self.output_tokens, &self.usage_source),
            ),
        ]);
        if let Some(reason) = incomplete_reason {
            response = response.with(
                "incomplete_details",
                obj(vec![mem("reason", str_val(reason))]),
            );
        }
        self.frame(
            if incomplete_reason.is_some() {
                "response.incomplete"
            } else {
                "response.completed"
            },
            &obj(vec![mem("response", response)]),
        )
    }

    /// Emit `response.failed`.
    pub fn fail(&mut self, message: &str) -> Vec<String> {
        if self.flags.contains(ResponsesFlags::FINISHED) {
            return Vec::new();
        }
        self.flags.set(ResponsesFlags::FINISHED, true);
        let mut out = self.open();
        out.push(self.frame(
            "response.failed",
            &obj(vec![mem(
                "response",
                obj(vec![
                    mem("id", str_val(&self.response_id)),
                    mem("object", str_val("response")),
                    mem("created_at", Value::from(self.created_at)),
                    mem("status", str_val("failed")),
                    mem("model", str_val(&self.model)),
                    mem("output", Value::Array(Vec::new())),
                    mem(
                        "error",
                        obj(vec![
                            mem("code", str_val("server_error")),
                            mem("message", str_val(message)),
                        ]),
                    ),
                    mem("usage", Value::Null),
                ]),
            )]),
        ));
        out
    }
}
