//! Paid-model pricing: rate tables, resolution, user overlay,
//! cost calculation, and OpenRouter-shaped model pricing.
//!
//! Ported from 9router-go `internal/pricing` at pin `82f140b`
//! (`cost.go`, `user_pricing.go`, `format.go`, `tables.go`),
//! three-way checked against decolua/9router
//! `open-sse/providers/pricing.js` at pin `44e0aa4`.
//!
//! Deliberate divergences, recorded in `docs/PORTING.md`:
//!
//! - The models.dev synced-catalog layer (see
//!   `pricing::synced`) resolves after the free check, not
//!   before it as in Go: free wins over synced for
//!   `big-pickle`-class ids, JS-aligned for `cline-free/`
//!   (JS checks synced only when not free, cline-free only).
//!   Overlay and the provider table still beat synced, as in
//!   both. No rate is invented: a synced miss falls through
//!   to the static tables exactly as before.
//! - The user overlay is passed explicitly instead of Go's
//!   process-global map, and lane spellings (`zen`/`oc`,
//!   `kilo`/`kc`) canonicalize to `opencode`/`kilocode` so one
//!   operator row prices the wire stamp, activity, and models
//!   list alike (this router publishes bare ids, not Go's
//!   prefixed ones).
//! - Overlay rows with a negative or non-finite rate are dropped
//!   (Go accepts them); a price is not a credit.
//!
//! Go wins over JS where they differ: the 1-hour cache-write
//! term is `cache_creation_rate * 8 / 5` (JS prices it from an
//! explicit `cache_creation_1h` rate or `input * 2`), and the
//! long-context partial merge keeps a standard optional rate
//! only when it is positive (JS object spread would keep a
//! negative standard rate).

mod cost;
mod openrouter;
mod resolve;
mod synced;
mod tables;
mod types;

#[cfg(test)]
mod tests;

pub use cost::{calculate_cost_breakdown, estimate_cost_breakdown};
pub use openrouter::{OpenRouterPricing, build_openrouter_pricing, format_per_token_price};
pub use resolve::{get_pricing, is_free_model, table_counts};
pub use synced::{
    CatalogCache, SyncedLimits, SyncedLongContext, SyncedModalities, SyncedPrice, SyncedPricing,
    catalog_base_id, catalog_provider_keys, format_rfc3339_ms, parse_rfc3339_ms, resolve_alias,
};
pub use types::{
    CostBreakdown, LongContextPricing, ModelPricing, PricingSeed, TokenCounts, UserPricing,
    canonical_provider,
};
