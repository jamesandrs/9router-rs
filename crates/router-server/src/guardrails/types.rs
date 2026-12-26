//! Guardrails constants and shared scan types.
//! Split from `guardrails.rs` (slice C); moves only.

use serde::{Deserialize, Serialize};

/// Tenant every row is written under (Go
/// `DefaultGuardrailTenant`; multi-tenancy not ported).
pub const TENANT: &str = "default";
/// Audit page cap (Go `maxGuardrailLogLimit`).
pub const MAX_LOG_LIMIT: i64 = 500;
/// Stats window cap in days (Go `MaxGuardrailStatsDays`).
pub const MAX_STATS_DAYS: i64 = 90;
/// Inbound scan body cap (Go `maxScanBody`); larger bodies
/// forward unscanned. The HTTP layer caps bodies below this
/// today, so the guard is belt-and-braces.
pub const MAX_SCAN_BODY: usize = 8 << 20;
/// Audit retention (Rust-native follow-up): rows older than
/// this many days are pruned (aligned with the 90-day stats
/// window cap), and at most this many newest rows are kept.
/// Pruning is best-effort/fail-open on insert and serve-open.
pub const RETENTION_DAYS: i64 = 90;
pub const MAX_LOG_ROWS: i64 = 10_000;
/// Resolution honesty: inbound resolves global/apikey
/// (Go middleware target parity; provider unknown
/// pre-routing), outbound resolves global/provider/model/
/// apikey with the actual final provider (divergence:
/// Go's resolver supports provider but no production call
/// site populates it). Chain rows are dropped — stored
/// rows tolerated, never resolved. Streaming outbound
/// enforces on text/tool/thinking channels with a bounded
/// hold-back (see `stream_transform`).
pub const SCOPE_NOTE: &str = "inbound + outbound (stream + non-stream) enforce warn/mask/block incl. streaming text/tool/thinking; inbound resolves global + apikey (provider unknown pre-routing), outbound global + provider + model + apikey by actual final provider; chain policies are dropped (stored rows tolerated, never resolved); inbound-masked values restore on outbound echo under mask (request memory only)";

/// Top-level structural fields excluded from inbound
/// scanning/masking (divergence from Go): masking `model`
/// breaks routing and ids/`stream` are request structure,
/// not content. Top-level only — nested tool content,
/// including nested `model`/`id` values, still scans.
pub(super) const STRUCTURAL_TOP_LEVEL: &[&str] =
    &["model", "stream", "id", "previous_response_id", "user"];

/// Top-level structural fields excluded from outbound
/// scanning/masking (same divergence class as inbound):
/// response identity/shape fields across chat, Anthropic
/// and Responses wire shapes. Top-level only — nested
/// content/tool values, including nested `id`/`model`/
/// `type`/`status`, still scan. `finish_reason`/
/// `stop_reason` are covered (`stop_reason` top-level
/// Anthropic; chat `finish_reason` nests under choices and
/// scans, a fixed enum that cannot carry a match).
pub(super) const STRUCTURAL_OUTBOUND_TOP_LEVEL: &[&str] = &[
    "id",
    "object",
    "model",
    "status",
    "type",
    "role",
    "created",
    "created_at",
    "system_fingerprint",
    "service_tier",
    "stop_reason",
    "previous_response_id",
    "user",
    "stream",
];

/// Exact Go block envelope (middleware `WriteJSONError`
/// 400 shape), identical on every lane.
pub const BLOCK_BODY: &str = r#"{"error":{"message":"Request blocked by a configured guardrail policy.","type":"invalid_request_error","code":"bad_request"}}"#;

/// Exact Go outbound block envelope (`guardrailBlockedError`
/// 451 shape), identical on every lane.
pub const OUTBOUND_BLOCK_BODY: &str = r#"{"error":{"message":"Response blocked by a configured guardrail policy.","type":"guardrail_error","code":451}}"#;

/// Inbound verdict handed back to a lane: forward the
/// original body byte-identical, forward the masked body,
/// or refuse before parse/provider/activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Masked(String),
    Block,
}

pub(super) const REDACT_MASK: &str = "[REDACTED]";

/// G3 mask-allow restore set (Go `maskAllow`, #2189):
/// values the inbound tap masked for this request, kept
/// in request-scoped memory only — never logged,
/// persisted, or audited (Debug shows the count only).
/// The outbound tap permits echoes of exactly these
/// values under a mask policy; a block policy never
/// restores, and a value the provider produced on its
/// own is not in the set and masks as any other.
#[derive(Default, Clone, PartialEq, Eq)]
pub struct MaskAllow(std::collections::HashSet<String>);

impl MaskAllow {
    pub(super) fn insert(&mut self, value: String) {
        if !value.is_empty() {
            self.0.insert(value);
        }
    }

    #[must_use]
    pub fn contains(&self, value: &str) -> bool {
        self.0.contains(value)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl std::fmt::Debug for MaskAllow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MaskAllow({} values)", self.0.len())
    }
}

/// One detector match. `start`/`end` are byte offsets into
/// the scanned text (Go `Finding`); `redacted` never contains
/// the matched value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub detector: String,
    pub entity: String,
    pub start: usize,
    pub end: usize,
    pub severity: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub redacted: String,
}

/// Outcome of one scan. `action` is the effective action
/// (`allow` when nothing fired, else the configured
/// action); `configured_action` is what the policy asked
/// for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub action: String,
    pub configured_action: String,
    pub findings: Vec<Finding>,
}

impl Decision {
    pub(super) fn allow(configured: &str) -> Self {
        Self {
            action: "allow".to_string(),
            configured_action: configured.to_string(),
            findings: Vec::new(),
        }
    }
}

/// Effective action for a configured action on a resolved
/// policy: the configured action itself, empty reading as
/// Go's `log_only` default. Provider/model policies resolve
/// outbound only (provider view says `outbound:<action>`);
/// chain never resolves, so its view reports
/// `stored_not_resolved` (see `Policy::view`).
#[must_use]
pub fn effective_action(action: &str) -> &str {
    if action.is_empty() {
        "log_only"
    } else {
        action
    }
}

/// Operator custom pattern (Go `CustomPattern`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomPattern {
    pub name: String,
    pub regex: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub replacement: String,
}
