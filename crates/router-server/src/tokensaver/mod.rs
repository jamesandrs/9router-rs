//! T1a tokensaver: Caveman/Ponytail/ADHD/Mr.Clean style-saver system
//! prompt injection + `POST /api/tokensaver/caveman/test`.
//!
//! Ported from 9router-go @ `82f140b`
//! (`internal/tokensaver/{prompts,caveman}.go`,
//! `internal/handlers/dashboard/tokensaver.go`
//! `HandleTestCaveman`, `internal/handlers/shared/tokensaver.go`
//! caveman scopes, `internal/handlers/chat/fallback_tokensaver.go`
//! persona order), three-way checked against decolua/9router @
//! `44e0aa4` (`open-sse/rtk/{caveman,ponytail,systemInject}.js`;
//! ADHD is Go-only, no JS counterpart). RTK compression is
//! the original-RTK engine in `rtk` (R6 replaced the
//! Go/JS JSON engine). Antislop stays config-only legacy.
//! REA-allow ships the guidance half only (`rea`, S4).
//! Headroom (`headroom`, S5) ships both engines: the
//! built-in in-process compressor (large tool results
//! only) and the external proxy client; proxy process
//! management (start/stop/restart/extras) is the named
//! 501 gap. Persona is out. Mr.Clean
//! (rawwff/mr-clean, MIT) is a builtin coding-only
//! plugin: core skill injected only on coding-shaped
//! requests, GoF/review references only on explicit
//! design-pattern/code-review requests.
//!
//! Recorded with rust-anything's bridge first: it scaffolded
//! every exported tokensaver function (RTK included, out of
//! this unit's scope) and refused `ShouldBypassCaveman`
//! (`any` argument), so the unit recording runs the real Go
//! files verbatim in a throwaway copy (see `docs/PORTING.md`).

mod compact;
mod dedup;
pub mod headroom;
mod inject;
mod input;
mod prompts;
mod rea;
pub mod rtk;
mod scopes;

pub use compact::{CompactOutcome, compact_context, dedup_and_compact};
pub use dedup::{DedupOutcome, dedup_tool_outputs};
pub use inject::{inject_system_prompt, inject_system_prompt_claude};
pub use input::{compress_input_messages, compress_input_prompt, should_bypass_caveman};
pub use prompts::{
    ADHD_FULL, ADHD_LITE, CAVEMAN, MEGACAVE, MR_CLEAN, MR_CLEAN_GOF, MR_CLEAN_REVIEW,
    PONYTAIL_FULL, PONYTAIL_LITE, PONYTAIL_ULTRA, ULTRACAVE, adhd_prompt, caveman_level,
    caveman_prompt, ponytail_prompt,
};
pub use rea::{REA_ALLOW_TEXT, apply_rea_allow};
pub use scopes::{
    CavemanScope, CavemanStyle, PersonaStyle, StyleSavers, apply_style_savers, caveman_scoped,
    caveman_test, mr_clean_prompt, resolve_caveman_scopes, token_saver_bypass_value,
};

#[cfg(test)]
mod tests;
