//! Fusion/smart combo execution cores: pure decision and
//! body-shaping functions ported from 9router-go
//! `combo_fusion*.go` / `smart_router*.go` @`82f140b`, with
//! decolua JS `open-sse/services/combo.js` +
//! `systemoneRouter.js` @`44e0aa4` three-way checked.
//! Recorded/diffed/gated with rust-anything (see
//! `docs/PORTING.md` fusion/smart row); async drivers live
//! in the server forward path.
//!
//! Divergences classified here:
//! - Panel cap 5 + judge is Jayden's decision (2026-12-23);
//!   Go/JS fan out to every member. Beyond-cap members are
//!   skipped with a named log in the driver.
//! - JS `stream_options` strip and `input[]` flatten adopted
//!   over Go (Go panel body keeps both).
//! - Go `flattenToolHistory` shape wins over JS (tool result
//!   becomes a user turn `[Tool result]\n…`, assistant calls
//!   inline `[Call tool name(args)]`).
//! - Quorum `minPanel` clamped to panel size (JS); Go would
//!   wait for a quorum a 1-answer panel can never reach
//!   (grace never starts, hard timeout still bounds).

mod body;
mod fusion;
mod prefix;
mod smart;
#[cfg(test)]
mod tests;
mod trigger;

pub use fusion::{
    FUSION_GRACE_MS, FUSION_HARD_MS, FUSION_MIN_PANEL, PANEL_CAP, PanelCollector, append_user_turn,
    build_judge_prompt, extract_panel_text, flatten_tool_history, panel_body, select_panel,
};
pub use prefix::inject_prefix_system;
pub use smart::{
    SMART_DEFAULT_ROUTER, SMART_DEFAULT_THRESHOLD, SMART_MAX_STATE, SMART_MAX_STICKY,
    SMART_STICKY_TTL_MS, SMART_TIMEOUT_MS, SmartChoice, SmartSticky, build_smart_criteria,
    extract_smart_state, order_by_smart_choice, parse_smart_answer, session_id, smart_threshold,
    truncate_smart_state,
};
pub use trigger::{GLOBAL_TRIGGER_CODES, fallback_trigger_set, trigger_advances};
