//! Operator HTTP hooks (Go `internal/guardrails/hooks.go`,
//! issue #2715): settings `preCallHooks` / `postCallHooks`
//! name operator URLs; the gateway POSTs
//! `{stage, request_id, api_key_id, model, body}` around
//! every dispatch. Pre-call may reject (its 4xx status and
//! body relay verbatim, upstream never dialed, terminal —
//! no failover) or rewrite the request body (2xx JSON
//! object, chained in settings order); post-call may
//! observe or rewrite the buffered response. Fail-open by
//! default; `blocking: true` turns an infrastructure
//! failure into a 503 `hook_error` naming the hook index,
//! never the URL (URLs routinely carry tokens).
//!
//! Order (documented trust decision, Go parity): pre hooks
//! run per attempt after tokensavers and inbound
//! guardrails, last before dial; a pre mutation is NOT
//! re-scanned by guardrails. Post hooks run after outbound
//! guardrails (incl. the streaming transform) on the
//! buffered normalized chat-shape reply, before dialect
//! render, so a post rewrite can reintroduce content
//! guardrails masked. The hook endpoint is the operator's
//! own service, trusted like the config file.
//!
//! SSRF / DNS rebinding: every hop (initial + each manual
//! redirect, max 5) resolves the hostname, validates
//! EVERY resolved address, and pins the dial to a
//! validated address via the client's resolve override,
//! so the address checked is the address dialed. Loopback
//! is allowed (the Termux operator hook is a local
//! service; documented divergence from Go's safe
//! transport). Metadata / link-local addresses and
//! metadata hostnames are always blocked. Private
//! non-loopback addresses are blocked unless
//! `ALLOW_PRIVATE_NETWORKING=1` (Go env parity). The hook
//! client is plain: no Bun/Zen fingerprint emulation, no
//! system proxy, TLS verification on, only
//! `content-type: application/json` is sent. Audit lines
//! carry stage/index/outcome/status/latency only — never
//! the URL, headers, or body.

mod call;
mod config;
mod url;

#[cfg(test)]
mod tests;

pub use call::{HookContext, run_stage};
pub use config::{
    HookConfig, HookLists, HookRejection, STAGE_POST, STAGE_PRE, doctor_line,
    doctor_line_from_content, from_raw,
};
pub use url::classify_ip;
pub(crate) use url::{allow_private_from_env, embedded_ipv4, parse_hook_url, resolve_pinned};
