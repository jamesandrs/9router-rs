//! Anthropic request/response translation: translator sub-unit B
//! (with [`crate::stream`]).
//!
//! Originally ported from bansos-router-go `internal/protocols`;
//! TR4/TR5 re-source behavior from
//! [9router-go](https://github.com/luqman-v1/9router-go)
//! `internal/translator` @ `82f140b` (`TranslateClaudeToOpenAI`,
//! `TranslateOpenAIToClaude`): thinking -> `reasoning_effort`,
//! billing-header strip, validation shapes, usage cache split.
//! The `{ok, value|error}` envelope shape is ours.

mod content;
mod messages;
mod request;
mod response;
mod tools;
mod upstream;
mod usage;

#[cfg(test)]
mod tests;

pub use content::image_to_open_ai;
pub use request::parse_anthropic_request;
pub use response::{
    map_stop, openai_completion_to_anthropic_message, openai_completion_to_anthropic_message_priced,
};
pub use upstream::{
    AnthropicSseDecoder, DEFAULT_MAX_TOKENS, anthropic_response_to_chat, anthropic_sse_to_chat_sse,
    chat_request_to_anthropic,
};
pub(crate) use usage::cost_members;
