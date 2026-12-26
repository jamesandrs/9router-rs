use crate::json::value::Value;
use crate::responses::{
    as_str, base36_rand, get, is_arr, is_num, items, mem, obj, str_val, truthy,
};

use super::{
    CallFlags, RespStreamCall, ResponsesEncoder, ResponsesFlags, apply_usage, choice_delta,
    extract_reasoning_text, first_choice, int_num,
};

impl ResponsesEncoder {
    /// Translate one `chat.completion.chunk` into Responses SSE
    /// frames.
    #[allow(clippy::too_many_lines)] // one recorded stream pass
    pub fn push(&mut self, chunk: &Value) -> Vec<String> {
        if self.flags.contains(ResponsesFlags::FINISHED) {
            return Vec::new();
        }
        if truthy(&get(chunk, "usage")) {
            self.usage_source = get(chunk, "usage");
        }
        let mut saw_usage = self.flags.contains(ResponsesFlags::SAW_USAGE);
        apply_usage(
            chunk,
            &mut self.input_tokens,
            &mut self.output_tokens,
            &mut saw_usage,
        );
        self.flags.set(ResponsesFlags::SAW_USAGE, saw_usage);
        let Some(choice) = first_choice(chunk) else {
            return Vec::new();
        };
        if !self.flags.contains(ResponsesFlags::STARTED)
            && let Some(id) = as_str(&get(chunk, "id"))
            && !id.is_empty()
        {
            self.response_id = format!("resp_{id}");
        }
        if is_num(&get(&choice, "index")) {
            self.choice_index = int_num(&get(&choice, "index"));
        }
        let mut out = self.open();
        let delta = choice_delta(&choice);
        if let Some(s) = as_str(&get(&choice, "finish_reason"))
            && !s.is_empty()
        {
            self.raw_finish = s.to_string();
        }

        // Go TranslateOpenAIToResponses @82f140b: the winning
        // reasoning source first, then the content with any
        // inline <think> block split out as reasoning.
        let reasoning_text = extract_reasoning_text(&delta);
        if !reasoning_text.is_empty() {
            out.extend(self.start_reasoning());
            out.extend(self.emit_reasoning_delta(&reasoning_text));
        }
        out.extend(self.translate_content(&delta));

        let tcs = get(&delta, "tool_calls");
        if is_arr(&tcs) && !items(&tcs).is_empty() {
            // Go TranslateOpenAIToResponses: tool calls close the
            // answer first, even an id/name fragment chunk.
            out.extend(self.close_reasoning());
            out.extend(self.close_message());
            for tc in items(&tcs) {
                let index = if is_num(&get(&tc, "index")) {
                    int_num(&get(&tc, "index"))
                } else {
                    0
                };
                if let std::collections::hash_map::Entry::Vacant(slot) = self.calls.entry(index) {
                    slot.insert(RespStreamCall {
                        item_id: String::new(),
                        call_id: String::new(),
                        name: String::new(),
                        args: String::new(),
                        output_index: -1,
                        flags: CallFlags::default(),
                    });
                    self.call_order.push(index);
                }
                // Go emitToolCall: id and name buffer per index
                // (later non-empty fragments win until announced);
                // the item is announced only once both halves are
                // known, so a split custom call is never announced
                // as a plain function call.
                if let Some(name) = as_str(&get(&get(&tc, "function"), "name"))
                    && !name.is_empty()
                {
                    let name = name.to_string();
                    let dropped = self.tools.as_ref().is_some_and(|t| !t.has(&name));
                    let has_translate =
                        dropped && self.tools.as_ref().is_some_and(|t| t.has_bridge(&name));
                    if let Some(call) = self.calls.get_mut(&index)
                        && !call.flags.contains(CallFlags::ANNOUNCED)
                    {
                        call.name = name;
                        call.flags.set(CallFlags::DROPPED, dropped);
                        call.flags.set(CallFlags::HAS_TRANSLATE, has_translate);
                    }
                }
                if let Some(id) = as_str(&get(&tc, "id"))
                    && !id.is_empty()
                    && let Some(call) = self.calls.get_mut(&index)
                    && !call.flags.contains(CallFlags::ANNOUNCED)
                {
                    call.call_id = id.to_string();
                }
                let announce = self.calls.get(&index).is_some_and(|call| {
                    !call.flags.contains(CallFlags::ANNOUNCED)
                        && !call.flags.contains(CallFlags::DROPPED)
                        && !call.name.is_empty()
                        && !call.call_id.is_empty()
                });
                if announce {
                    let output_index = index;
                    let custom = self
                        .calls
                        .get(&index)
                        .is_some_and(|call| self.is_custom_tool(&call.name));
                    if let Some(call) = self.calls.get_mut(&index) {
                        call.output_index = output_index;
                        call.item_id = if custom {
                            format!("ctc_{}", call.call_id)
                        } else {
                            format!("fc_{}", base36_rand(10))
                        };
                        call.flags.set(CallFlags::ANNOUNCED, true);
                    }
                    if let Some(call) = self.calls.get(&index).cloned() {
                        let item = self.tool_item(&call, "in_progress", "");
                        out.push(self.frame(
                            "response.output_item.added",
                            &obj(vec![
                                mem("output_index", Value::from(call.output_index)),
                                mem("item", item),
                            ]),
                        ));
                    }
                }
                if let Some(arg_delta) = as_str(&get(&get(&tc, "function"), "arguments"))
                    && !arg_delta.is_empty()
                {
                    let arg_delta = arg_delta.to_string();
                    let mut frame = None;
                    // Go emitToolCall: fragments buffer from the
                    // first chunk, but argument deltas emit only
                    // after announcement (pre-announcement bytes
                    // ride the done item, never a delta); custom
                    // input emits once at close, after the
                    // {"input":...} wrapper can be unwrapped.
                    let custom = self
                        .calls
                        .get(&index)
                        .is_some_and(|call| self.is_custom_tool(&call.name));
                    let call_snapshot = if let Some(call) = self.calls.get_mut(&index) {
                        call.args.push_str(&arg_delta);
                        (call.flags.contains(CallFlags::ANNOUNCED) && !custom).then(|| call.clone())
                    } else {
                        None
                    };
                    if let Some(call) = call_snapshot {
                        frame = Some(self.frame(
                            "response.function_call_arguments.delta",
                            &obj(vec![
                                mem("item_id", str_val(&call.item_id)),
                                mem("output_index", Value::from(call.output_index)),
                                mem("delta", str_val(&arg_delta)),
                            ]),
                        ));
                    }
                    if let Some(frame) = frame {
                        out.push(frame);
                    }
                }
            }
        }
        out
    }
}
