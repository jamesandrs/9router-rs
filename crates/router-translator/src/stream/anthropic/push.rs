use crate::anthropic::map_stop;
use crate::json::value::Value;
use crate::responses::{
    as_str, get, is_arr, is_num, items, mem, now_base36, obj, str_or, str_val, truthy,
};

use super::{
    AnthTool, AnthropicEncoder, AnthropicFlags, MAX_DSML_BUFFER_BYTES, MAX_TOOL_ARG_BYTES,
    MAX_TOTAL_ARG_BYTES, block_start_frame, choice_delta, content_parts, delta_frame,
    extract_reasoning_text, first_choice, int_num, sanitize_claude_tool_id, uncloak_tool_name,
};

impl AnthropicEncoder {
    /// Translate one `chat.completion.chunk` into Anthropic SSE
    /// frames.
    pub fn push(&mut self, chunk: &Value) -> Vec<String> {
        if self.flags.contains(AnthropicFlags::FINISHED) {
            return Vec::new();
        }
        if !self.flags.contains(AnthropicFlags::STARTED)
            && !self.flags.contains(AnthropicFlags::SEEDED)
            && first_choice(chunk).is_none()
        {
            // Unseeded zero-choice sidecar: Go creates no state
            // and drops the chunk (usage included).
            return Vec::new();
        }
        if self.model.is_empty()
            && let Some(model) = as_str(&get(chunk, "model"))
            && !model.is_empty()
        {
            self.model = model.to_string();
        }
        let mut out = self.start_with_id(&get(chunk, "id"));
        self.capture_usage(chunk);
        if self.flags.contains(AnthropicFlags::FINISH_SEEN)
            && self.flags.contains(AnthropicFlags::SAW_USAGE)
        {
            self.flags.set(AnthropicFlags::USAGE_FROZEN, true);
        }
        let Some(choice) = first_choice(chunk) else {
            return out;
        };
        self.flags.set(AnthropicFlags::SAW_CHOICE, true);
        let delta = choice_delta(&choice);

        self.push_reasoning(&delta, &mut out);
        self.push_content(&delta, &mut out);
        self.push_tool_calls(&delta, &mut out);
        if let Some(finish) = as_str(&get(&choice, "finish_reason")) {
            self.flags.set(AnthropicFlags::FINISH_SEEN, true);
            self.raw_finish = finish.to_string();
            self.stop_reason = map_stop(finish).to_string();
        }
        if self.flags.contains(AnthropicFlags::FINISH_SEEN)
            && self.flags.contains(AnthropicFlags::SAW_USAGE)
        {
            self.flags.set(AnthropicFlags::USAGE_FROZEN, true);
        }
        out
    }

    fn push_reasoning(&mut self, delta: &Value, out: &mut Vec<String>) {
        let reasoning_text = extract_reasoning_text(delta);
        if !reasoning_text.is_empty() {
            self.stop_text(out);
            if !self.flags.contains(AnthropicFlags::THINKING_STARTED) {
                self.thinking_index = self.next_index;
                self.next_index += 1;
                self.flags.set(AnthropicFlags::THINKING_STARTED, true);
                out.push(block_start_frame(
                    self.thinking_index,
                    obj(vec![
                        mem("type", str_val("thinking")),
                        mem("thinking", str_val("")),
                    ]),
                ));
            }
            out.push(delta_frame(
                self.thinking_index,
                obj(vec![
                    mem("type", str_val("thinking_delta")),
                    mem("thinking", str_val(&reasoning_text)),
                ]),
            ));
        }
    }

    fn push_content(&mut self, delta: &Value, out: &mut Vec<String>) {
        // Content: stream prose, buffer from the first DSML open
        // marker, hold back a trailing split-tag probe (Go §3).
        let content_text = content_parts(&get(delta, "content")).0;
        if !content_text.is_empty() {
            if self.flags.contains(AnthropicFlags::DSML_BUFFERED) {
                if self.dsml_buffer.len() + content_text.len() > MAX_DSML_BUFFER_BYTES {
                    self.buffer_overflow
                        .get_or_insert("DSML buffer exceeded `1 MiB` cap");
                } else {
                    self.dsml_buffer.push_str(&content_text);
                }
            } else {
                let combined = format!("{}{content_text}", self.dsml_buffer);
                if let Some(at) = crate::tools::dsml::any_open_index(&combined) {
                    if at > 0 {
                        self.stream_text(out, &combined[..at]);
                    }
                    self.dsml_buffer = combined[at..].to_string();
                    self.flags.set(AnthropicFlags::DSML_BUFFERED, true);
                } else {
                    let (stream, hold) = crate::tools::dsml::stream_split(&combined);
                    let (stream, hold) = (stream.to_string(), hold.to_string());
                    if !stream.is_empty() {
                        self.stream_text(out, &stream);
                    }
                    self.dsml_buffer = hold;
                }
            }
        }
    }

    fn push_tool_calls(&mut self, delta: &Value, out: &mut Vec<String>) {
        let tcs = get(delta, "tool_calls");
        if is_arr(&tcs) {
            for tc in items(&tcs) {
                let ti = if is_num(&get(&tc, "index")) {
                    int_num(&get(&tc, "index"))
                } else {
                    0
                };
                let raw_name = as_str(&get(&get(&tc, "function"), "name"))
                    .unwrap_or("")
                    .to_string();
                let mut id = get(&tc, "id");
                if !truthy(&id)
                    && !self.tool_calls.contains_key(&ti)
                    && !uncloak_tool_name(&raw_name).is_empty()
                {
                    // Id-less upstreams: mint on the first named
                    // delta or the buffered args drop at finish.
                    id = str_val(&format!(
                        "call_{}_{}_{ti}",
                        uncloak_tool_name(&raw_name),
                        now_base36()
                    ));
                }
                if truthy(&id) && !self.tool_calls.contains_key(&ti) {
                    // New tool: a nameless (or cloak-only) first
                    // delta registers nothing and buffers nothing.
                    let name = uncloak_tool_name(&raw_name);
                    if name.is_empty() {
                        continue;
                    }
                    let dropped = self
                        .tools
                        .as_ref()
                        .is_some_and(|t| !t.has(&raw_name) && !t.has(name));
                    let has_translate =
                        dropped && self.tools.as_ref().is_some_and(|t| t.has_bridge(&raw_name));
                    let block_index = if dropped {
                        -1
                    } else {
                        self.stop_thinking(out);
                        self.stop_text(out);
                        let index = self.next_index;
                        self.next_index += 1;
                        out.push(block_start_frame(
                            index,
                            obj(vec![
                                mem("type", str_val("tool_use")),
                                mem("id", str_val(&sanitize_claude_tool_id(str_or(&id, "")))),
                                mem("name", str_val(name)),
                                mem("input", obj(Vec::new())),
                            ]),
                        ));
                        index
                    };
                    self.tool_calls.insert(
                        ti,
                        AnthTool {
                            dropped,
                            id,
                            name: name.to_string(),
                            raw_name,
                            has_translate,
                            block_index,
                        },
                    );
                    self.tool_order.push(ti);
                }
                if let Some(args) = as_str(&get(&get(&tc, "function"), "arguments"))
                    && !args.is_empty()
                {
                    let buf = self.arg_buffers.entry(ti).or_default();
                    if buf.len() + args.len() > MAX_TOOL_ARG_BYTES
                        || self.arg_bytes_total + args.len() > MAX_TOTAL_ARG_BYTES
                    {
                        // Abort mid-tool: drop further fragments,
                        // finish() fails named instead of emitting
                        // truncated args.
                        self.buffer_overflow.get_or_insert(
                            "tool argument buffer exceeded cap (1 MiB/tool, 4 MiB total)",
                        );
                    } else {
                        buf.push_str(args);
                        self.arg_bytes_total += args.len();
                    }
                }
            }
        }
    }
}
