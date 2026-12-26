mod finish;
mod push;
mod state;
mod text;

use std::collections::{HashMap, HashSet};

use crate::json::value::Value;
use crate::tools::caller::DeclaredTools;

use super::sse::responses_event_frame;
use super::text::{
    content_parts, extract_custom_tool_input, extract_reasoning_text, hold_markdown_boundary,
};
use super::usage::{apply_usage, choice_delta, first_choice, int_num};

/// Per-call state bits. `ANNOUNCED` is Go `FuncItemAdded`:
/// the output item is announced only once both the call id
/// and the function name are known (providers split them
/// across chunks).
#[derive(Clone, Copy, Default)]
struct CallFlags(u8);

impl CallFlags {
    const DROPPED: Self = Self(1 << 0);
    const HAS_TRANSLATE: Self = Self(1 << 1);
    const BRIDGED: Self = Self(1 << 2);
    const ANNOUNCED: Self = Self(1 << 3);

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

#[derive(Clone)]
struct RespStreamCall {
    item_id: String,
    call_id: String,
    name: String,
    args: String,
    output_index: i64,
    flags: CallFlags,
}

/// Go `holdMarkdownBoundary` (`responses_markdown.go`) @`82f140b`:
/// split text into an immediately-emittable prefix and a held
/// trailing incomplete Markdown opener (fence info run capped at
/// 32 bytes, 1–2 trailing backticks, 1–3 trailing asterisks, each
/// in opener context — a preceding `[A-Za-z0-9_]` means closer).
/// A plain closing fence is emitted, never held.
struct RespStreamItem {
    output_index: i64,
    item: Value,
}

struct RespTextItem {
    id: String,
    output_index: i64,
    text: String,
    closed: bool,
}

/// Go `extractThinkingText` (`response_content.go`) @`82f140b`: a
/// string `thinking` wins verbatim (even empty), an array joins its
/// string / `{text}` entries, anything else falls back to `text`.
/// Translates `OpenAI` chat stream chunks into Responses SSE events
/// (`response.created`/`in_progress`, output-item/content-part
/// lifecycle, reasoning summary, function-call arguments,
/// `response.completed`).
pub struct ResponsesEncoder {
    model: String,
    tools: Option<DeclaredTools>,
    custom_tool_names: HashSet<String>,
    flags: ResponsesFlags,
    response_id: String,
    created_at: i64,
    /// Go/JS index reuse: message and reasoning items carry
    /// the choice index, tool items the tool-call index —
    /// both are commonly 0 (Jayden parity decision
    /// 2026-12-23, decolua openai-responses.js idx/tcIdx).
    /// Terminal `response.output` still keeps every item in
    /// emission order — accepted divergence (Jayden
    /// 2026-12-24, small-decisions bundle): Go's index-keyed
    /// terminal map collides message/tool at index 0 and
    /// drops one; decolua JS keeps both, and so do we.
    choice_index: i64,
    message: Option<RespTextItem>,
    reasoning: Option<RespTextItem>,
    /// Go `ReasoningBuf`: every reasoning delta ever emitted,
    /// including orphan `</think>` text before the item opens and
    /// deltas after it closes; the done frames carry the buffer
    /// as of close.
    reasoning_buf: String,
    /// Go `MsgHoldBuf`: trailing incomplete Markdown opener
    /// deferred to the next text chunk (flushed on close).
    msg_hold: String,
    calls: HashMap<i64, RespStreamCall>,
    call_order: Vec<i64>,
    items: Vec<RespStreamItem>,
    input_tokens: i64,
    output_tokens: i64,
    usage_source: Value,
    raw_finish: String,
    seq: i64,
}

/// Responses encoder state bits. `IN_THINKING` is Go
/// `InThinking`: inside an inline `<think>` block split
/// out of delta content, across chunk boundaries.
#[derive(Clone, Copy, Default)]
struct ResponsesFlags(u8);

impl ResponsesFlags {
    const STARTED: Self = Self(1 << 0);
    const FINISHED: Self = Self(1 << 1);
    const IN_THINKING: Self = Self(1 << 2);
    const SAW_USAGE: Self = Self(1 << 3);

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
