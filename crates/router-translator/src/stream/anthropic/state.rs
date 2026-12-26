use std::collections::HashMap;

use router_core::pricing::PricingSeed;

use crate::json::value::Value;
use crate::responses::{as_str, get, mem, now_base36, obj, str_val};
use crate::tools::caller::DeclaredTools;

use super::{
    AnthropicEncoder, AnthropicFlags, block_start_frame, block_stop_frame, delta_frame,
    sse_event_frame, usage_int,
};

impl AnthropicEncoder {
    #[must_use]
    pub fn new(model: &str, tools: Option<DeclaredTools>) -> Self {
        Self {
            model: model.to_string(),
            flags: if model.is_empty() {
                AnthropicFlags::default()
            } else {
                AnthropicFlags::SEEDED
            },
            tools,
            next_index: 0,
            thinking_index: 0,
            text_index: 0,
            dsml_buffer: String::new(),
            tool_calls: HashMap::new(),
            tool_order: Vec::new(),
            arg_buffers: HashMap::new(),
            arg_bytes_total: 0,
            buffer_overflow: None,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            cache_creation_tokens: 0,
            reasoning_tokens: 0,
            pricing_seed: PricingSeed::default(),
            prompt_estimate: 0,
            stop_reason: String::new(),
            raw_finish: String::new(),
            final_stop: String::new(),
        }
    }

    /// Seed the body-size prompt estimate (Go
    /// `SeedStreamPromptEstimate`): stands in for terminal
    /// `input_tokens` when the upstream reports no prompt count.
    /// Non-positive is unknown and ignored.
    pub fn set_prompt_estimate(&mut self, tokens: i64) {
        if tokens > 0 {
            self.prompt_estimate = tokens;
        }
    }

    /// Seed the serving provider/model pricing pair (Go
    /// `SeedStreamPricing`): the terminal usage block stamps
    /// the same cost the activity ledger records.
    pub fn set_pricing_seed(&mut self, seed: PricingSeed) {
        self.pricing_seed = seed;
    }

    /// Emit `message_start`. `push` and `finish` call it implicitly
    /// (using the first chunk's id/model) when it was not called
    /// explicitly. With no construction model it defers to the
    /// first chunk so the chunk's model can echo (Go state created
    /// from the chunk; a seeded model wins, as Go's handler seed).
    pub fn start(&mut self) -> Vec<String> {
        if self.model.is_empty() {
            return Vec::new();
        }
        self.start_with_id(&Value::Undefined)
    }

    pub(super) fn start_with_id(&mut self, id: &Value) -> Vec<String> {
        if self.flags.contains(AnthropicFlags::STARTED) {
            return Vec::new();
        }
        self.flags.set(AnthropicFlags::STARTED, true);
        // Go: cleanID strips the first `chatcmpl-`; empty or bare
        // `chat` mints `msg_<nanos>`.
        let raw = as_str(id).unwrap_or("");
        let clean = raw.replacen("chatcmpl-", "", 1);
        let id_str = if clean.is_empty() || clean == "chat" {
            format!("msg_{}", now_base36())
        } else {
            clean
        };
        let model = if self.model.is_empty() {
            "claude-3-5-sonnet"
        } else {
            &self.model
        };
        vec![sse_event_frame(
            "message_start",
            &obj(vec![
                mem("type", str_val("message_start")),
                mem(
                    "message",
                    obj(vec![
                        mem("id", str_val(&id_str)),
                        mem("type", str_val("message")),
                        mem("role", str_val("assistant")),
                        mem("model", str_val(model)),
                        mem("content", Value::Array(Vec::new())),
                        mem("stop_reason", Value::Null),
                        mem("stop_sequence", Value::Null),
                        mem(
                            "usage",
                            obj(vec![
                                mem("input_tokens", Value::from(0_i64)),
                                mem("output_tokens", Value::from(0_i64)),
                            ]),
                        ),
                    ]),
                ),
            ]),
        )]
    }

    /// Go usage capture: positive fields overwrite, zeros are
    /// "not reported". Cached is flat `cached_tokens`, else
    /// `prompt_tokens_details.cached_tokens` (`GetCachedTokens`).
    pub(super) fn capture_usage(&mut self, chunk: &Value) {
        if self.flags.contains(AnthropicFlags::USAGE_FROZEN) {
            return;
        }
        let usage = get(chunk, "usage");
        // Not `is_obj`: that counts Undefined as an object.
        if !matches!(usage, Value::Object(_)) {
            return;
        }
        self.flags.set(AnthropicFlags::SAW_USAGE, true);
        if usage_int(&usage, "prompt_tokens") > 0 {
            self.input_tokens = usage_int(&usage, "prompt_tokens");
        }
        if usage_int(&usage, "completion_tokens") > 0 {
            self.output_tokens = usage_int(&usage, "completion_tokens");
        }
        let flat = usage_int(&usage, "cached_tokens");
        let nested = usage_int(&get(&usage, "prompt_tokens_details"), "cached_tokens");
        if flat > 0 {
            self.cached_tokens = flat;
        } else if nested > 0 {
            self.cached_tokens = nested;
        }
        if usage_int(&usage, "cache_creation_input_tokens") > 0 {
            self.cache_creation_tokens = usage_int(&usage, "cache_creation_input_tokens");
        }
        // Go replaces completion-token details when present, so
        // reasoning is captured; the flat 1-hour cache-creation
        // field is not captured in Go stream state, so stream
        // pricing misses the 1-hour split (parity, ledgered).
        let details = get(&usage, "completion_tokens_details");
        if matches!(details, Value::Object(_)) {
            self.reasoning_tokens = usage_int(&details, "reasoning_tokens");
        }
    }

    pub(super) fn stop_thinking(&mut self, out: &mut Vec<String>) {
        if !self.flags.contains(AnthropicFlags::THINKING_STARTED) {
            return;
        }
        self.flags.set(AnthropicFlags::THINKING_STARTED, false);
        out.push(block_stop_frame(self.thinking_index));
    }

    pub(super) fn stop_text(&mut self, out: &mut Vec<String>) {
        if !self.flags.contains(AnthropicFlags::TEXT_STARTED)
            || self.flags.contains(AnthropicFlags::TEXT_CLOSED)
        {
            return;
        }
        self.flags.set(AnthropicFlags::TEXT_CLOSED, true);
        self.flags.set(AnthropicFlags::TEXT_STARTED, false);
        out.push(block_stop_frame(self.text_index));
    }

    /// Go `streamText`: stop thinking, open a text block if none
    /// is open (a stopped block mints a fresh index), delta.
    pub(super) fn stream_text(&mut self, out: &mut Vec<String>, text: &str) {
        if text.is_empty() {
            return;
        }
        self.stop_thinking(out);
        if !self.flags.contains(AnthropicFlags::TEXT_STARTED) {
            self.text_index = self.next_index;
            self.next_index += 1;
            self.flags.set(AnthropicFlags::TEXT_STARTED, true);
            self.flags.set(AnthropicFlags::TEXT_CLOSED, false);
            out.push(block_start_frame(
                self.text_index,
                obj(vec![mem("type", str_val("text")), mem("text", str_val(""))]),
            ));
        }
        out.push(delta_frame(
            self.text_index,
            obj(vec![
                mem("type", str_val("text_delta")),
                mem("text", str_val(text)),
            ]),
        ));
    }

    /// Go `flushDSML`: held split-tag probe goes out as plain
    /// text; buffered DSML flushes cleaned prose (into the open
    /// text block, or a fresh one when finish already stopped it)
    /// plus `tool_use` blocks with `dsml-<index>` ids. DSML args
    /// are emitted as extracted, unsanitized, delta only when
    /// non-empty — exactly Go.
    pub(super) fn flush_dsml(&mut self, out: &mut Vec<String>) {
        if !self.flags.contains(AnthropicFlags::DSML_BUFFERED) {
            if !self.dsml_buffer.is_empty() {
                let held = std::mem::take(&mut self.dsml_buffer);
                self.stream_text(out, &held);
            }
            return;
        }
        self.flags.set(AnthropicFlags::DSML_BUFFERED, false);
        let buffered = std::mem::take(&mut self.dsml_buffer);
        let (cleaned, calls) = crate::tools::dsml::extract_dsml_tool_calls(&buffered);
        if !cleaned.is_empty() {
            if !self.flags.contains(AnthropicFlags::TEXT_STARTED) {
                self.text_index = self.next_index;
                self.next_index += 1;
                self.flags.set(AnthropicFlags::TEXT_STARTED, true);
                self.flags.set(AnthropicFlags::TEXT_CLOSED, false);
                out.push(block_start_frame(
                    self.text_index,
                    obj(vec![mem("type", str_val("text")), mem("text", str_val(""))]),
                ));
            }
            out.push(delta_frame(
                self.text_index,
                obj(vec![
                    mem("type", str_val("text_delta")),
                    mem("text", str_val(&cleaned)),
                ]),
            ));
            self.flags.set(AnthropicFlags::TEXT_CLOSED, true);
            self.flags.set(AnthropicFlags::TEXT_STARTED, false);
            out.push(block_stop_frame(self.text_index));
        }
        for call in calls {
            let index = self.next_index;
            self.next_index += 1;
            self.stop_thinking(out);
            self.stop_text(out);
            out.push(block_start_frame(
                index,
                obj(vec![
                    mem("type", str_val("tool_use")),
                    mem("id", str_val(&format!("dsml-{index}"))),
                    mem("name", str_val(&call.name)),
                    mem("input", obj(Vec::new())),
                ]),
            ));
            if !call.arguments.is_empty() {
                out.push(delta_frame(
                    index,
                    obj(vec![
                        mem("type", str_val("input_json_delta")),
                        mem("partial_json", str_val(&call.arguments)),
                    ]),
                ));
            }
            out.push(block_stop_frame(index));
        }
    }
}
