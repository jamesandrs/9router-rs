//! Protocol translation: `OpenAI` chat / Responses / Anthropic formats and
//! the ordered-JSON shaping the Zen gate fingerprints.
//!
//! Behavior is ported unit by unit under rust-anything (see
//! `docs/PORTING.md`). Zen/Kilo lane behavior comes from
//! [bansos-router-go](https://github.com/jamesandrs/bansos-router-go),
//! the device-verified implementation; the original
//! [9router-go](https://github.com/luqman-v1/9router-go) Zen free lane
//! does not work against the gate.

pub mod anthropic;
pub mod json;
pub mod responses;
pub mod stream;
pub mod tools;

/// Historical public paths, preserved by re-export.
pub use json::ordered;
pub use json::string as json_string;
pub use json::value;
pub use responses::endpoint as responses_endpoint;
pub use tools::caller as caller_tools;
pub use tools::dsml;
pub use tools::sanitize;
