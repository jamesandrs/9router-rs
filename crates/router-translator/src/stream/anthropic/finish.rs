use router_core::pricing::TokenCounts;

use crate::anthropic::cost_members;
use crate::json::value::Value;
use crate::responses::{mem, obj, str_or, str_val};
use crate::tools::caller::{DeclaredTools, TranslatedCall};

use super::{
    AnthropicEncoder, AnthropicFlags, block_start_frame, block_stop_frame, delta_frame,
    sse_event_frame, tool_id_or,
};

impl AnthropicEncoder {
    /// Flush buffered tool calls (one sanitized delta + stop
    /// each), DSML, bridged caller-tools calls, then emit
    /// `message_delta` + `message_stop`. Idempotent; later calls
    /// return nothing. Ordering mirrors Go: a seen `finish_reason`
    /// closes thinking, then text, then flushes DSML; without one
    /// (`EnsureStreamClosed`) DSML flushes before the text stop.
    pub fn finish(&mut self) -> Vec<String> {
        if self.flags.contains(AnthropicFlags::FINISHED) {
            return Vec::new();
        }
        if let Some(reason) = self.buffer_overflow {
            return self.fail(reason);
        }
        self.flags.set(AnthropicFlags::FINISHED, true);
        if !self.flags.contains(AnthropicFlags::STARTED)
            && !self.flags.contains(AnthropicFlags::SEEDED)
            && !self.flags.contains(AnthropicFlags::SAW_CHOICE)
        {
            // No state was ever created: Go `EnsureStreamClosed`
            // emits nothing for an unknown session.
            return Vec::new();
        }
        let mut out = self.start_with_id(&Value::Undefined);
        if self.flags.contains(AnthropicFlags::FINISH_SEEN) {
            self.stop_thinking(&mut out);
            self.stop_text(&mut out);
            self.flush_dsml(&mut out);
        } else {
            self.stop_thinking(&mut out);
            self.flush_dsml(&mut out);
            self.stop_text(&mut out);
        }
        self.flush_visible_tools(&mut out);
        let bridged = self.flush_bridged_tools(&mut out);
        if bridged {
            self.stop_reason = "tool_use".to_string();
        }
        let (stop_reason, usage) = self.final_stop_and_usage();
        out.push(sse_event_frame(
            "message_delta",
            &obj(vec![
                mem("type", str_val("message_delta")),
                mem(
                    "delta",
                    obj(vec![
                        mem("stop_reason", str_val(&stop_reason)),
                        mem("stop_sequence", Value::Null),
                    ]),
                ),
                mem("usage", obj(usage)),
            ]),
        ));
        out.push(sse_event_frame(
            "message_stop",
            &obj(vec![mem("type", str_val("message_stop"))]),
        ));
        out
    }

    fn flush_visible_tools(&mut self, out: &mut Vec<String>) {
        // Visible tools: one sanitized delta + stop each, in
        // first-seen order (Go map order is nondeterministic).
        for ti in self.tool_order.clone() {
            let Some(tool) = self.tool_calls.get(&ti) else {
                continue;
            };
            if tool.dropped {
                continue;
            }
            let buffered = self.arg_buffers.get(&ti).cloned().unwrap_or_default();
            let sanitized = crate::tools::sanitize::clean_tool_args(&tool.name, &buffered);
            out.push(delta_frame(
                tool.block_index,
                obj(vec![
                    mem("type", str_val("input_json_delta")),
                    mem("partial_json", str_val(&sanitized)),
                ]),
            ));
            out.push(block_stop_frame(tool.block_index));
        }
    }

    fn flush_bridged_tools(&mut self, out: &mut Vec<String>) -> bool {
        let mut bridged = false;
        // Bridged dropped calls (caller-tools, Zen-scoped): start
        // + sanitized delta + stop, after the visible tools.
        for ti in self.tool_order.clone() {
            let Some(tool) = self.tool_calls.get(&ti) else {
                continue;
            };
            if !tool.dropped {
                continue;
            }
            let id = tool_id_or(&tool.id, ti);
            let buffered = self.arg_buffers.get(&ti).cloned().unwrap_or_default();
            let mut call: Option<TranslatedCall> = None;
            if tool.has_translate
                && let Some(tools) = &self.tools
            {
                call = tools.bridge(&tool.raw_name, &buffered, str_or(&id, ""));
            }
            if call.is_none() && self.tools.as_ref().is_some_and(DeclaredTools::any) {
                // Untranslatable dropped call falls back to `{}`.
                call = Some(TranslatedCall {
                    name: tool.name.clone(),
                    arguments: "{}".to_string(),
                });
            }
            let Some(call) = call else { continue };
            if let Some(tool) = self.tool_calls.get_mut(&ti) {
                tool.dropped = false;
            }
            bridged = true;
            let index = self.next_index;
            self.next_index += 1;
            out.push(block_start_frame(
                index,
                obj(vec![
                    mem("type", str_val("tool_use")),
                    mem("id", id),
                    mem("name", str_val(&call.name)),
                    mem("input", obj(Vec::new())),
                ]),
            ));
            out.push(delta_frame(
                index,
                obj(vec![
                    mem("type", str_val("input_json_delta")),
                    mem(
                        "partial_json",
                        str_val(&crate::tools::sanitize::clean_tool_args(
                            &call.name,
                            &call.arguments,
                        )),
                    ),
                ]),
            ));
            out.push(block_stop_frame(index));
        }
        bridged
    }

    fn final_stop_and_usage(&mut self) -> (String, Vec<(String, Value)>) {
        let visible_tools = self.tool_calls.values().any(|t| !t.dropped);
        let mut stop_reason = if self.stop_reason.is_empty() {
            "end_turn".to_string()
        } else {
            self.stop_reason.clone()
        };
        // Dropped-only tools never reached the client: not a
        // tool_use turn. A bare finish_reason=tool_calls with no
        // calls at all keeps Go's tool_use.
        if stop_reason == "tool_use" && !visible_tools && !self.tool_calls.is_empty() {
            stop_reason = "end_turn".to_string();
        }
        self.final_stop.clone_from(&stop_reason);
        // Go `claudeFinalUsage`: input is prompt minus cached
        // (clamped), cache split members only when positive, the
        // seeded estimate stands in for a zero input. The cost
        // stamp prices the reported usage before the estimate
        // fallback; no usage object, no stamp.
        let mut input = (self.input_tokens - self.cached_tokens).max(0);
        if input == 0 && self.prompt_estimate > 0 {
            input = self.prompt_estimate;
        }
        let mut usage = vec![
            mem("input_tokens", Value::from(input)),
            mem("output_tokens", Value::from(self.output_tokens)),
        ];
        if self.cached_tokens > 0 {
            usage.push(mem(
                "cache_read_input_tokens",
                Value::from(self.cached_tokens),
            ));
        }
        if self.cache_creation_tokens > 0 {
            usage.push(mem(
                "cache_creation_input_tokens",
                Value::from(self.cache_creation_tokens),
            ));
        }
        if self.flags.contains(AnthropicFlags::SAW_USAGE) {
            usage.extend(cost_members(
                &self.pricing_seed,
                TokenCounts {
                    prompt_tokens: self.input_tokens,
                    completion_tokens: self.output_tokens,
                    cached_tokens: self.cached_tokens,
                    cache_creation_tokens: self.cache_creation_tokens,
                    cache_creation_1h_tokens: 0,
                    reasoning_tokens: self.reasoning_tokens,
                },
            ));
        }
        (stop_reason, usage)
    }

    /// Emit an Anthropic error event.
    pub fn fail(&mut self, message: &str) -> Vec<String> {
        if self.flags.contains(AnthropicFlags::FINISHED) {
            return Vec::new();
        }
        self.flags.set(AnthropicFlags::FINISHED, true);
        let lower = message.to_lowercase().replace('\u{17f}', "s");
        let err_type =
            if lower.contains("overload") || lower.contains("busy") || lower.contains("capacity") {
                "overloaded_error"
            } else {
                "api_error"
            };
        let mut out = self.start_with_id(&Value::Undefined);
        out.push(sse_event_frame(
            "error",
            &obj(vec![
                mem("type", str_val("error")),
                mem(
                    "error",
                    obj(vec![
                        mem("type", str_val(err_type)),
                        mem("message", str_val(message)),
                    ]),
                ),
            ]),
        ));
        out
    }
}
