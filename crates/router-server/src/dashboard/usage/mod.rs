//! Dashboard usage `/api` read views: pure `serde_json::Value`
//! builders over the [`crate::activity`] event store, porting
//! 9router-go's usage handlers (`usage_stats.go`, `usage_chart.go`,
//! `usage_dashboard.go`, `usage_stats_details.go`,
//! `usage_stream.go`, dashboard `usage.go` /
//! `usage_by_api_key.go` / `cache.go` /
//! `compression_analytics.go`, `internal/analyticsrange`).
//! Recorded/diffed/gated in
//! `docs/PORTING.md`.
//!
//! Mapping (this router has no `usageHistory` / `usageDaily` /
//! `requestDetails` tables; activity events are the ledger). The
//! views emulate the Go writers, then the Go readers:
//!
//! | activity event | Go equivalent |
//! | --- | --- |
//! | `status: "ok"` | one `usageHistory` row (`success`), one daily success increment, one `requestDetails` success row |
//! | `status: "error"` | one daily error increment (`byProvider`/`byModel` requests+errors), one `requestDetails` error row; no history row, no tokens |
//! | `upstream: "zen"` / `"kilo"` | provider + connection `opencode` / `kilocode` (the synthetic keyless-lane connections); other upstreams pass through with no connection |
//! | `kind: "chat"` / `"responses"` / `"anthropic"` | endpoint `/v1/chat/completions` / `/v1/responses` / `/v1/messages`, protocol `OpenAI-Chat` / `OpenAI-Chat` / `Claude-Messages` |
//! | client key attribution (1a-ii) | events carry `apiKeyId` + name/display snapshots; `byApiKey` buckets per key id (deleted keys keep their snapshot label), no-key events stay the `local-no-key` bucket; detail `request.messages` is `[]`, `response.content` is `""`; `cost` is the priced activity cost (0 for free/unpriced) |
//!
//! Consequences inherited from the originals, kept deliberately:
//! a daily stats window (`<n>d`, `all`) reads the most recent
//! `n` UTC day-rows that have data (not `n` calendar days) and
//! double-counts errors in `totalRequests` (the daily error
//! writer increments both `requests` and `errors`, and the
//! handler adds them); a raw window (`today`, `24h`, `month`,
//! `<n>h`) counts errors once, from the detail rows. Daily
//! buckets carry no `lastUsed`; raw buckets do. Cache analytics
//! has no store here and serves the recorded empty shape;
//! compression analytics aggregates RTK `tokensSaved` +
//! per-filter counts from activity events (empty shape when
//! nothing saved). The per-client-key usage
//! view groups the same events by `apiKeyId` (1a-ii).

mod analytics;
mod chart;
mod details;
mod keys;
mod mapping;
mod observability;
mod overview;
mod period;
mod stats;
mod stream;

#[cfg(test)]
mod tests;

pub use analytics::period_resolution;
pub use analytics::{cache_entries_view, cache_stats_view, compression_analytics_view};
pub use chart::view as chart_view;
pub use details::{
    DetailsQuery, pending_detail_view, request_detail_view, request_details_filtered,
    request_details_view, request_details_with_pending,
};
pub use keys::{
    connection_usage_error_view, connection_usage_view, connection_usage_view_with_window,
    usage_api_keys_view,
};
pub use mapping::error_view;
pub use observability::observability_status_view;
pub use overview::dashboard_view;
pub use stats::view as stats_view;
pub use stream::payload as stream_payload;
