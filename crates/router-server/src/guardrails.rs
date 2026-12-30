//! Guardrails inbound-enforcement unit: inbound PII /
//! prompt-injection / secrets detectors with policy CRUD
//! and audit logs/stats.
//!
//! Ported from 9router-go `internal/guardrails`
//! (`types`/`detectors`/`engine`/`resolver`/`middleware`),
//! `internal/handlers/dashboard/guardrails.go` and
//! `internal/db/guardrails.go` @ `82f140b` under rust-anything
//! (projection recording; the bridge refuses the engine/store
//! exports — pointer/interface/`any` shapes). decolua/9router
//! @ `44e0aa4` has no guardrails counterpart, so Go governs.
//!
//! Outbound slice (Jayden + Pax criteria 2026-12-24):
//! non-streaming responses enforce the same one-action
//! policy — warn audit-only, mask `[REDACTED]`, block 451
//! Go envelope, non-retryable (no combo/fusion failover:
//! the scan runs once on the final reply, after every
//! attempt, so a block can never trigger another attempt).
//! Resolution outbound is global -> provider -> model ->
//! apikey (requested model identity plus the ACTUAL final
//! provider of the winning attempt — combo retry winner,
//! fusion judge/main reply — named as activity `upstream`
//! names it: `zen`/`kilo`/`local`/custom
//! source id; combo/fusion legs are not scanned
//! individually, the final client response is scanned
//! once). Provider resolution is a deliberate divergence
//! from Go, whose resolver supports the scope but no
//! production call site populates it (dead in Go); inbound
//! stays global + apikey because the provider is unknown
//! pre-routing and a combo spans providers. Chain is
//! dropped: Go's resolver chain excludes it entirely, so
//! new chain policies are refused (400) and stored chain
//! rows are tolerated (list/edit-in-place/delete) but
//! never resolved.
//! Streaming responses are scanned by the streaming slice
//! below (per-channel hold-back over the normalized
//! chat-shape SSE, text + tool-argument + thinking
//! channels; lanes render wire shape from it and append
//! their block terminal). The
//! final reply is normalized to chat shape before scanning
//! (forced-stream SSE folds first), masked in that shape,
//! then each lane renders its wire shape from the masked
//! body; unmutated replies forward byte-identical. Blocked
//! turns record an activity error row (`status_code` 451,
//! `finish_reason` `guardrail_blocked`) retaining provider
//! usage/cost — the provider did the work, the client just
//! never sees it. Plain-text (non-JSON) buffered bodies
//! scan as text (Go `ScanResponseBody` parity, stronger
//! than fail-open); oversize/store errors fail open
//! audited. Go recording executed 2026-12-24 with Go
//! 1.27.5 against the pin (see PORTING ledger).
//!
//! Streaming slice (Jayden accepted 2026-12-24, incl.
//! tool/thinking channels): outbound streaming enforces
//! per channel (text, tool-call arguments, thinking) with
//! a bounded 512-char hold-back under mask/block; warn/
//! `log_only` release immediately byte-identical with
//! deduped audit. The transform runs over the normalized
//! chat-shape SSE in `forward_chat` (upstream replies are
//! buffered whole in this router, so the wire commit point
//! is simulated by hold-back release: block before any
//! frame settles answers plain 502, block after a settled
//! prefix ends the lane stream with its terminal frame —
//! OpenAI-shape stop + `[DONE]`, Anthropic `message_stop`,
//! Responses `response.failed`/`guardrail_blocked`).
//! Resolution, default-off, fail-open and matched-text
//! rules match buffered outbound; activity records
//! `guardrail_blocked` retaining usage/cost.
//!
//! Inbound slice 1 (Jayden accepted 2026-12-24): a
//! configured `warn` (audit-only, Go parity), `mask`
//! (`[REDACTED]`, keep-label + custom replacement) or
//! `block` (400 `OpenAI` envelope, all lanes) action enforces
//! immediately once `guardrailsEnabled` is on — stored
//! warn/mask/block policies from the log-only era start
//! enforcing on upgrade when the switch is on (flagged in
//! `doctor` + CHANGELOG). Resolution stays global + apikey
//! (replace-not-merge); provider/model policies never
//! resolve inbound (provider unknown pre-routing). G3 mask-restore and G4 privacy placeholders
//! are ported (see PORTING ledger). `guardrailsEnabled`
//! is typed with default `false` (opt-in; Go defaults on —
//! divergence). Masking walks string values only (keys
//! unmasked) and skips top-level structural fields
//! (`model`/`stream`/`id`/`previous_response_id`/`user` —
//! divergence from Go, which masks `model` and breaks
//! routing); unmutated bodies forward byte-identical.
//! Matched text never enters logs: findings carry
//! detector/entity/span/severity and a redaction label
//! only. Every failure is fail-open (oversize / non-JSON /
//! store error forward unscanned, audited where possible
//! without matched text).

// Slice C: domain modules under `guardrails/` own the code;
// this file is wiring/re-exports only. Public paths
// (`guardrails::<name>`) are unchanged.
mod audit;
mod dashboard;
mod detectors;
mod engine;
mod inbound;
mod mask;
mod outbound;
mod policy;
mod privacy;
mod resolver;
mod schema;
mod secret_gate;
mod store;
mod stream;
mod stream_extract;
#[cfg(test)]
mod test_support;
#[cfg(test)]
mod tests_dashboard;
#[cfg(test)]
mod tests_engine;
#[cfg(test)]
mod tests_outbound;
#[cfg(test)]
mod tests_privacy;
#[cfg(test)]
mod tests_schema;
#[cfg(test)]
mod tests_stream;
mod types;

pub use audit::{audit_row, audit_row_dir, detector_names, highest_severity};
pub use dashboard::dashboard_op;
pub use engine::Engine;
pub use inbound::inbound_scan;
pub use outbound::{outbound_scan, outbound_scan_allow};
pub use policy::{
    LogRow, Policy, PolicyConfig, guardrails_enabled, injection_guard_enabled, parse_policy_config,
    valid_scope, validate_config,
};
pub use privacy::{
    InboundGuard, PRIVACY_UNAVAILABLE_BODY, PrivacyMasker, PrivacyStreamRestorer,
    privacy_masking_enabled,
};
pub use resolver::{ResolvedEngine, Target, resolve_engine};
pub use schema::{ResponseSchema, compile_response_schema};
pub use secret_gate::{has_secret_shape, mask_secret_text};
pub use store::{Store, doctor_line};
pub use stream::{
    CLAUDE_BLOCK_FRAME, LiveGuard, RESPONSES_BLOCK_FRAMES, STREAM_BLOCK_MESSAGE, STREAM_DONE_FRAME,
    STREAM_HOLDBACK_CHARS, STREAM_STOP_TERMINAL, live_guard, outbound_stream_scan,
    outbound_stream_scan_allow,
};
pub use stream_extract::StreamVerdict;
pub use types::{
    BLOCK_BODY, CustomPattern, Decision, Finding, MAX_LOG_LIMIT, MAX_LOG_ROWS, MAX_SCAN_BODY,
    MAX_STATS_DAYS, MaskAllow, OUTBOUND_BLOCK_BODY, RETENTION_DAYS, SCOPE_NOTE, TENANT, Verdict,
    effective_action,
};
