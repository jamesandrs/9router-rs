mod finish;
mod push;
mod state;

use std::collections::HashMap;

use router_core::pricing::PricingSeed;

use crate::json::value::Value;
use crate::responses::{mem, now_base36, obj, str_val, truthy};
use crate::tools::caller::DeclaredTools;

use super::sse::sse_event_frame;
use super::text::{content_parts, extract_reasoning_text};
use super::usage::{choice_delta, first_choice, int_num, usage_int};

/// Buffered-sanitize bounds (Pax should-fix, DoS-shaped): tool
/// argument fragments are buffered whole until `finish`, so one
/// tool, all parallel tools, and the DSML buffer are each capped.
/// Overflow is a named terminal failure (error frame at `finish`),
/// never silent truncation of args a client would execute.
/// Buffered-sanitize bounds (Pax should-fix, DoS-shaped): tool
/// argument fragments are buffered whole until `finish`, so one
/// tool, all parallel tools, and the DSML buffer are each capped.
/// Overflow is a named terminal failure (error frame at `finish`),
/// never silent truncation of args a client would execute.
pub const MAX_TOOL_ARG_BYTES: usize = 1 << 20;
pub const MAX_TOTAL_ARG_BYTES: usize = 4 << 20;
pub const MAX_DSML_BUFFER_BYTES: usize = 1 << 20;

// ---------- Anthropic stream encoder ----------

struct AnthTool {
    dropped: bool,
    id: Value,
    /// Emitted (uncloaked) name: `proxy_` prefix and `_ide`
    /// suffix stripped, Go `UncloakToolName` with no tool map.
    name: String,
    /// Name as it arrived, for caller-tools bridge lookup.
    raw_name: String,
    has_translate: bool,
    /// Content-block index for a visible tool; -1 while dropped
    /// (bridged calls mint theirs at `finish`).
    block_index: i64,
}

/// Go `UncloakToolName(name, nil)` @ `82f140b`.
fn uncloak_tool_name(name: &str) -> &str {
    let name = name.strip_prefix("proxy_").unwrap_or(name);
    name.strip_suffix("_ide").unwrap_or(name)
}

/// Go `SanitizeClaudeToolID` @ `82f140b`: ids outside
/// `[a-zA-Z0-9_-]+` become `toolu_<sha256 hex prefix>`.
fn sanitize_claude_tool_id(id: &str) -> String {
    if id.is_empty()
        || id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return id.to_string();
    }
    format!(
        "toolu_{}",
        &router_core::sha256::hex_digest(id.as_bytes())[..24]
    )
}

/// Translates `OpenAI` chat stream chunks into Anthropic SSE events
/// (`message_start`, `content_block_*`, `message_delta`/`stop`).
///
/// Block lifecycle mirrors Go `TranslateOpenAIToClaudeStreamSession`
/// and `EnsureStreamClosed` @ `82f140b` (TR6): tool argument
/// fragments are buffered, never streamed; at `finish` each
/// visible tool emits one sanitized `input_json_delta` then its
/// `content_block_stop`, in first-seen order (Go iterates a map —
/// deterministic order is the recorded improvement). Text is
/// streamed until a DSML open marker, then buffered and flushed
/// cleaned at `finish`; a trailing split-tag probe is held back
/// and emitted as plain text if it never completes. Tool blocks
/// stay open across interleaved text/thinking blocks, which mint
/// fresh indices. Caller-tools bridging (Zen-scoped, no Go
/// counterpart) is preserved: dropped calls flush after the
/// visible tools, args sanitized under the bridged name.
pub struct AnthropicEncoder {
    model: String,
    /// Encoder state flags (Go encoder bools as bits);
    /// `SEEDED`: model seeded at construction (Go
    /// `SeedStreamState`) so a zero-choice sidecar still
    /// opens the message; unseeded sidecars are lost.
    flags: AnthropicFlags,
    tools: Option<DeclaredTools>,
    next_index: i64,
    thinking_index: i64,
    text_index: i64,
    dsml_buffer: String,
    tool_calls: HashMap<i64, AnthTool>,
    tool_order: Vec<i64>,
    /// Argument fragments per tool index, including fragments that
    /// arrive before the call registers (Go `ToolArgBuffers`).
    arg_buffers: HashMap<i64, String>,
    arg_bytes_total: usize,
    buffer_overflow: Option<&'static str>,
    input_tokens: i64,
    output_tokens: i64,
    cached_tokens: i64,
    cache_creation_tokens: i64,
    reasoning_tokens: i64,
    pricing_seed: PricingSeed,
    prompt_estimate: i64,
    stop_reason: String,
    raw_finish: String,
    final_stop: String,
}

/// Anthropic encoder state bits. `SAW_USAGE`: a usage
/// object arrived at least once (Go `state.Usage`).
/// `USAGE_FROZEN`: terminal usage frozen — Go emits the
/// terminal at the finish chunk when usage is known, else
/// at the trailing usage chunk; later usage never
/// re-opens it.
#[derive(Clone, Copy, Default)]
struct AnthropicFlags(u16);

impl AnthropicFlags {
    const SEEDED: Self = Self(1 << 0);
    const SAW_CHOICE: Self = Self(1 << 1);
    const STARTED: Self = Self(1 << 2);
    const FINISHED: Self = Self(1 << 3);
    const THINKING_STARTED: Self = Self(1 << 4);
    const TEXT_STARTED: Self = Self(1 << 5);
    const TEXT_CLOSED: Self = Self(1 << 6);
    const DSML_BUFFERED: Self = Self(1 << 7);
    const SAW_USAGE: Self = Self(1 << 8);
    const USAGE_FROZEN: Self = Self(1 << 9);
    const FINISH_SEEN: Self = Self(1 << 10);

    fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 != 0
    }

    fn set(&mut self, flag: Self, on: bool) {
        if on {
            self.0 |= flag.0;
        } else {
            self.0 &= !flag.0;
        }
    }
}

fn block_start_frame(index: i64, block: Value) -> String {
    sse_event_frame(
        "content_block_start",
        &obj(vec![
            mem("type", str_val("content_block_start")),
            mem("index", Value::from(index)),
            mem("content_block", block),
        ]),
    )
}

fn block_stop_frame(index: i64) -> String {
    sse_event_frame(
        "content_block_stop",
        &obj(vec![
            mem("type", str_val("content_block_stop")),
            mem("index", Value::from(index)),
        ]),
    )
}

fn delta_frame(index: i64, delta: Value) -> String {
    sse_event_frame(
        "content_block_delta",
        &obj(vec![
            mem("type", str_val("content_block_delta")),
            mem("index", Value::from(index)),
            mem("delta", delta),
        ]),
    )
}

fn tool_id_or(id: &Value, tool_index: i64) -> Value {
    if truthy(id) {
        id.clone()
    } else {
        str_val(&format!("toolu_{tool_index}_{}", now_base36()))
    }
}

// ---------- Responses stream encoder ----------
