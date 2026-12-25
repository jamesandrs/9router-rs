//! Counts-only RTK savings stats (R6).
//!
//! Keys are original rtk-ai/rtk handler/filter names
//! (`git`, `cargo`, `make`, …), replacing the Go JSON
//! filter ids the legacy engine keyed by. Old activity
//! rows stay readable: the persisted shape is unchanged
//! (`rtkCategoryCounts` map of the same counters), only
//! the key vocabulary and estimator changed.
//!
//! Estimator unified on the one convention both engines
//! shared, original RTK's bytes/4: per counted leaf,
//! `saved = original_bytes/4 - compressed_bytes/4`
//! (floored per side), and the request total is the sum
//! of the per-leaf numbers. The legacy dual estimator
//! (whole-body len/4 total vs per-leaf ceil/4 breakdown,
//! which disagreed by design) is gone — totals before
//! and after R6 are not directly comparable, a stated
//! discontinuity (docs/rtk/README.md; a persisted marker
//! is R7). Counts only: no sample or content is ever
//! retained.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// One handler/filter's savings over the tool outputs of
/// a request. Persisted field names are the legacy
/// activity shape (`count`/`tokensSaved`/
/// `compressedOutputs`) so old rows decode unchanged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CategoryCount {
    pub count: i64,
    pub tokens_saved: i64,
    pub compressed_outputs: i64,
}

/// Per-handler/filter breakdown for one request, keyed
/// by original RTK handler/filter name.
pub type CategoryCounts = BTreeMap<String, CategoryCount>;

impl CategoryCount {
    pub(crate) fn add(&mut self, saved_tokens: i64) {
        self.count += 1;
        self.compressed_outputs += 1;
        self.tokens_saved += saved_tokens.max(0);
    }
}

/// Original RTK token estimator: bytes/4, floored.
#[must_use]
pub fn estimate_tokens(bytes: usize) -> i64 {
    i64::try_from(bytes / 4).unwrap_or(i64::MAX)
}

/// Saved tokens for one leaf under the unified
/// estimator; never negative (never-worse upstream of
/// this, redaction-lengthening excepted and clamped).
#[must_use]
pub fn saved_tokens(original_bytes: usize, compressed_bytes: usize) -> i64 {
    (estimate_tokens(original_bytes) - estimate_tokens(compressed_bytes)).max(0)
}
