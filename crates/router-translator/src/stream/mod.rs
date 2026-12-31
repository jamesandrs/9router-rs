//! Stream translation: chat chunks <-> Anthropic/Responses SSE,
//! Responses SSE -> chat chunks, the injected-tool-call chat filter,
//! and SSE framing helpers. Translator sub-unit B (with
//! [`crate::anthropic`]).
//!
//! Ported from [bansos-router-go](https://github.com/jamesandrs/bansos-router-go)
//! `internal/protocols` (`AnthropicEncoder`, `ResponsesEncoder`,
//! `ChatStreamDecoder`, `ChatToolCallFilter`, `SseData`/`SseEvent`/
//! `SseDone`, `RenderResponsesEvent`, `FrameData`, and the
//! `ReadSSE` frame splitter) under rust-anything
//! (`docs/PORTING.md`). Contract adaptations match
//! the Go original: the model is fixed at construction, `start`
//! emits the opening frames explicitly (`push`/`finish` auto-start),
//! and `finish` is idempotent and terminal. Tool calls to tools the
//! caller never declared are held back and bridged at `finish`.
//! Minted ids and `created`/`created_at` stamps are nondeterministic
//! in the original; recording normalized them to placeholders
//! preserving distinctness.

mod anthropic;
mod chat;
mod filter;
mod gojson;
mod responses;
mod sse;
mod text;
mod usage;

#[cfg(test)]
mod tests;

pub use anthropic::{
    AnthropicEncoder, MAX_DSML_BUFFER_BYTES, MAX_TOOL_ARG_BYTES, MAX_TOTAL_ARG_BYTES,
};
pub use chat::ChatStreamDecoder;
pub use filter::ChatToolCallFilter;
pub use responses::ResponsesEncoder;
pub use sse::{
    MAX_PENDING_JSON, MAX_SSE_FRAME_BYTES, PendingJson, PendingJsonRejoiner, SseFrameSplitter,
    frame_data, is_truncated_json_prefix, render_responses_event, sse_event,
};
pub(crate) use usage::responses_usage;

#[cfg(test)]
use filter::index_value;
#[cfg(test)]
use text::{extract_custom_tool_input, hold_markdown_boundary};
