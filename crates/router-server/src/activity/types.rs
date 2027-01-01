use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// `fn(&T) -> bool`); generic over the numeric field types.
/// `-0.0` equals the `f64` default and is skipped, `NaN` is not,
/// exactly as the former per-type comparisons behaved.
pub(super) fn is_zero<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// One completed request (`activity.Event`). Optional numeric
/// fields are `Option` so an explicit 0 (the server records
/// `cachedTokens: 0`) survives JSON encoding while an absent
/// field stays absent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Event {
    pub id: i64,
    pub timestamp: i64,
    /// `"chat"` | `"responses"` | `"anthropic"`.
    pub kind: String,
    pub model: String,
    pub requested_model: String,
    pub upstream: String,
    /// Serving connection/account id (`antigravity-<hash>`
    /// etc.) when the lane picked one; empty for keyless
    /// lanes / older rows. Detailed-log account surface:
    /// without it an AG 401 row cannot name the credential
    /// that was selected vs the one playground used.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub connection_id: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_creation_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_creation_1h_tokens: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<i64>,
    /// Priced cost in USD from the same calculation the wire
    /// stamp reads; zero for free/unpriced turns and for
    /// events recorded before pricing landed (serde default
    /// keeps old JSONL readable).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cost: f64,
    pub duration_ms: i64,
    /// `"ok"` | `"error"`.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_code: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub finish_reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub failover_from: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub client: String,
    /// RTK tokens saved on this request (whole-body len/4
    /// estimator, Go `applyTokenSavers`); 0/absent when RTK
    /// was off, bypassed, or compressed nothing. RTK only:
    /// caveman input compression is unmeasured in Go too.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tokens_saved: i64,
    /// Whole-body original-token estimate the savings were
    /// measured against (Go `OriginalInputTokens`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rtk_original_tokens: i64,
    /// Per-handler/filter RTK counts (`rtkCategoryCounts`;
    /// keys are original RTK names since R6, legacy
    /// Go filter ids in older rows);
    /// counts only, never sample/content.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rtk_category_counts: crate::tokensaver::rtk::CategoryCounts,
    /// Client API key id that authenticated the request
    /// (1a-ii); empty for local/no-key and pre-1a-ii events.
    /// Failed auth records no event at all, so this is never
    /// set from an unverified presentation.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api_key_id: String,
    /// Key name snapshot at serve time, so a deleted key's
    /// history bucket stays labeled.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api_key_name: String,
    /// Masked key display snapshot (`sk-a•••1234`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub api_key_display: String,
    /// Fusion panel leg row (judge/main row follows).
    /// Per-key quota/budget counting excludes legs — main
    /// row only, like RTK savings — so one client turn
    /// counts once. Historical leg rows predate the marker
    /// and read as main rows (stated).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub leg: bool,
    /// Model caps snapshot at serve time (Gemini/Kiro etc.):
    /// context window / max output tokens when the forward
    /// path knew them; absent on older rows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<i64>,
    /// Requested reasoning effort (`low`..`max`) / thinking
    /// mode label, empty when not requested/known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thinking: String,
    /// Upstream error text (bounded, secret-masked), empty on
    /// success. `finish_reason` stays the short reason code.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub upstream_error: String,
    /// Redacted, bounded request/response headers (sensitive
    /// values replaced, never stored verbatim). Empty when the
    /// forward path did not supply them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub request_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub response_headers: BTreeMap<String, String>,
    /// Caller `x-request-id`/`x-correlation-id`, else a
    /// generated short id; combo/fusion legs of one turn
    /// share it. Empty on rows recorded before it landed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub correlation_id: String,
    /// Time to first token/frame in ms when the lane
    /// measured it (live stream commit); `None` buffered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttft_ms: Option<i64>,
    /// Live-stream chunks delivered to the client;
    /// `None` on buffered lanes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_chunks: Option<i64>,
    /// Redacted, bounded (1 Mi chars) client request /
    /// buffered response payload text for the detailed
    /// log. Diagnostic only: stored on the retention-
    /// pruned detail row, empty when not captured or
    /// after detail pruning. Never a credential: secret
    /// fields and inline image data are masked on record.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub request_payload: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub response_payload: String,
    /// Exact caller JSON before guardrail/translation/trim
    /// (`clientRawRequest`) and exact final body sent to
    /// the caller (`clientResponse`); empty on older rows
    /// and lanes that never rendered a client body.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_raw_request_payload: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_response_payload: String,
    /// 1-based provider-attempt index within the turn
    /// (failed legs first, final attempt last); 0/absent
    /// when the lane did not number it (older rows, media).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub attempt_index: i64,
    /// Provider attempt start (epoch ms); 0 = unknown
    /// (main rows derive startedAt from duration).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub started_at_ms: i64,
    /// Redacted bounded 9router->provider request payload /
    /// headers and provider response payload, only where
    /// the lane captured them; empty = not captured, never
    /// the client payload relabelled.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider_request_payload: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider_response_payload: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_request_headers: BTreeMap<String, String>,
    /// The provider dial for this attempt went through
    /// the Warp egress (lane enabled in `warp.lanes` and
    /// the lane actually dials via the Warp SOCKS port;
    /// fail-closed, never a silent direct fallback).
    /// False/absent = direct egress or a row recorded
    /// before the marker landed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub warp_routed: bool,
    /// Masked dispatch egress attribution (pi-bansos
    /// dispatch IP, hashed): `egress#…` never raw IP,
    /// epoch at dispatch, burnt reset unix if known.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub egress_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_epoch: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<i64>,
}

impl Event {
    /// Drop the six captured payload stages, keeping every
    /// counter/label. Bulk reads (stats, log list, rollups,
    /// recent ring) must never carry payloads: at the
    /// 1 Mi-char stage cap a full 1000-row detail store is
    /// gigabytes, and loading it per poll starved recording
    /// behind the store mutex and OOM-killed the daemon on
    /// device. Payloads live only on the detail row and are
    /// fetched for the one row a detail view opens.
    pub fn strip_payloads(&mut self) {
        self.request_payload.clear();
        self.response_payload.clear();
        self.client_raw_request_payload.clear();
        self.client_response_payload.clear();
        self.provider_request_payload.clear();
        self.provider_response_payload.clear();
    }
}

/// A completed request to record; the store owns id and timestamp
/// (`activity.Input`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Input {
    pub kind: String,
    pub model: String,
    pub requested_model: String,
    pub upstream: String,
    pub connection_id: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: Option<i64>,
    pub cache_creation_tokens: Option<i64>,
    pub cache_creation_1h_tokens: Option<i64>,
    pub reasoning_tokens: Option<i64>,
    pub cost: f64,
    pub duration_ms: i64,
    pub status: String,
    pub status_code: Option<i64>,
    pub finish_reason: String,
    pub tool_calls: Option<i64>,
    pub failover_from: String,
    pub client: String,
    pub tokens_saved: i64,
    pub rtk_original_tokens: i64,
    pub rtk_category_counts: crate::tokensaver::rtk::CategoryCounts,
    pub api_key_id: String,
    pub api_key_name: String,
    pub api_key_display: String,
    pub leg: bool,
    pub context_window: Option<i64>,
    pub max_output_tokens: Option<i64>,
    pub effort: String,
    pub thinking: String,
    pub upstream_error: String,
    pub request_headers: BTreeMap<String, String>,
    pub response_headers: BTreeMap<String, String>,
    pub correlation_id: String,
    pub ttft_ms: Option<i64>,
    pub stream_chunks: Option<i64>,
    pub request_payload: String,
    pub response_payload: String,
    pub client_raw_request_payload: String,
    pub client_response_payload: String,
    pub attempt_index: i64,
    pub started_at_ms: i64,
    pub provider_request_payload: String,
    pub provider_response_payload: String,
    pub provider_request_headers: BTreeMap<String, String>,
    pub warp_routed: bool,
    pub egress_key: String,
    pub egress_epoch: Option<i64>,
    pub reset_at: Option<i64>,
}

/// A live in-flight request (`activity.InFlight`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InFlight {
    pub id: i64,
    pub timestamp: i64,
    pub client: String,
    pub model: String,
    pub requested_model: String,
    pub upstream: String,
    /// Lane kind (`chat`/`responses`/`anthropic`/media kind).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_key_name: String,
    /// Model caps snapshot at ingress (same values the
    /// completed row records), so a pending Request Logs
    /// row shows ctx/max-output/effort/thinking live
    /// instead of "caps not recorded".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub thinking: String,
    /// Correlation id the completed row will carry, so
    /// the UI can follow pending -> completed/failed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub correlation_id: String,
    /// Caller headers + JSON in, captured at ingress so
    /// a pending detail shows them live. Redacted at
    /// exposure, same as completed rows; never in the
    /// list row.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub request_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_raw_request_payload: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub request_payload: String,
}

/// Per-model rollup in [`UsageStats`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelRollup {
    pub requests: i64,
    pub ok: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub cost: f64,
}

/// Per-upstream rollup in [`UsageStats`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UpstreamRollup {
    pub requests: i64,
    pub ok: i64,
    pub cost: f64,
}

/// The `getUsage()` result served by the usage reads.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageStats {
    pub total_requests: i64,
    pub ok_requests: i64,
    pub error_requests: i64,
    pub total_input_tokens: i64,
    pub total_output_tokens: i64,
    pub total_cached_tokens: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub total_tokens_saved: i64,
    pub total_cost: f64,
    pub failover_count: i64,
    pub avg_duration_ms: i64,
    pub per_model: BTreeMap<String, ModelRollup>,
    pub per_upstream: BTreeMap<String, UpstreamRollup>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct DayBucket {
    pub(super) requests: i64,
    pub(super) ok: i64,
    pub(super) error: i64,
    pub(super) failover: i64,
    pub(super) input_tokens: i64,
    pub(super) output_tokens: i64,
    pub(super) cached_tokens: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(super) tokens_saved: i64,
    pub(super) cost: f64,
    pub(super) duration_ms: i64,
    pub(super) per_model: BTreeMap<String, ModelRollup>,
    pub(super) per_upstream: BTreeMap<String, UpstreamRollup>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct MonthRollup {
    pub(super) version: i64,
    pub(super) days: BTreeMap<String, Option<DayBucket>>,
}
