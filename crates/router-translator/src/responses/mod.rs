//! Responses encode/decode (non-stream) plus the chat/responses turn
//! parsers: translator sub-unit A.
//!
//! Ported from [bansos-router-go](https://github.com/jamesandrs/bansos-router-go)
//! `internal/protocols` (`ChatToResponsesBody`, `ResponsesToChatJson`,
//! `RenderResponse`, `ExtractReasoningText`, `SanitizeChatBody`,
//! `ParseChatTurn`, `ParseResponsesTurn`, `ToChatResponse`) under
//! rust-anything (`porting/README.md`). Stream
//! encoders/decoders and the Anthropic translators are sub-unit B
//! ([`crate::stream`], [`crate::anthropic`]).
//!
//! The helpers mirror the Go original's `jsonv` semantics exactly,
//! including its quirks: `undefined` is an object
//! (`{"$undefined":true}`) for kind checks, property access is
//! object-only (arrays expose nothing), and `With` on a non-object
//! drops everything but the new member. Minted ids (`call_…`,
//! `msg_…`, `resp_…`) and `created`/`created_at` fallbacks are
//! nondeterministic in the original; recording normalized them to
//! placeholders preserving distinctness.

pub mod endpoint;
mod input;
mod render;
mod request;
mod response;
mod turn;
mod usage;
mod value;

pub(crate) use render::next_resp_seq;
pub use render::render_response;
pub use request::{chat_to_responses_body, sanitize_chat_body};
pub use response::{extract_reasoning_text, to_chat_json, to_chat_response};
pub use turn::parse_responses_turn;
pub(crate) use usage::integral_exact;
pub(crate) use value::*;

#[cfg(test)]
mod tests;
