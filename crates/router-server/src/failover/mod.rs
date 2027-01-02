//! Combo failover + same-model retry decision cores. Combo
//! semantics are 9router-go (F1: lane-prefixed member resolution,
//! strategy honouring); provider-lane retry/rotation/cooldown
//! semantics are bansos Zen/Kilo logic. Originally ported from
//! bansos-router-go `internal/server/chat.go` (findCombo,
//! pickFailover, selectFailover, capability sniffing, the inline
//! same-model retry decision, transient classification, 200-error
//! envelope + stream-error peek) and `internal/catalog` cooldowns.
//! Recorded/diffed/gated in `docs/PORTING.md`; the
//! async attempt driver lives in the server forward path.

mod classify;
mod cooldown;
mod queue;

#[cfg(test)]
mod tests;

pub use classify::{
    MarkAction, Transient, banned_signal, capability, connection_retryable, declared_tool_names,
    has_image, has_image_input, tools_unsupported, transient_classify, vision_unsupported,
};
pub use cooldown::{
    ConnectionParks, Cooldowns, clear_connection_cooling, connection_cooling, connection_park_ms,
    envelope_error, mark_connection_cooling, peek_stream_error, ready_first,
};
pub use queue::{
    MAX_FAILOVER_RETRIES, RetryInput, combo_head, combo_queue, cross_provider_failover_allowed,
    failover_allowed, find_combo, max_attempts, model_key, order_queue, pick_failover,
    resolve_entry, resolve_model, retry_decision, select_failover, strategy_honoured,
    upstream_allowed,
};
