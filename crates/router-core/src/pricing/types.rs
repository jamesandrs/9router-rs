use std::collections::BTreeMap;
use std::sync::Arc;

use super::synced::SyncedPricing;

/// Long-context tier: rates for a prompt longer than
/// `threshold` tokens. All rates are USD per 1M tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LongContextPricing {
    pub threshold: i64,
    pub input_per_1m: f64,
    pub output_per_1m: f64,
    pub cached_per_1m: f64,
    pub reasoning_per_1m: f64,
    pub cache_creation_per_1m: f64,
}

impl LongContextPricing {
    #[must_use]
    pub const fn new(
        threshold: i64,
        input_per_1m: f64,
        output_per_1m: f64,
        cached_per_1m: f64,
        reasoning_per_1m: f64,
        cache_creation_per_1m: f64,
    ) -> Self {
        Self {
            threshold,
            input_per_1m,
            output_per_1m,
            cached_per_1m,
            reasoning_per_1m,
            cache_creation_per_1m,
        }
    }
}

/// Per-million-token rates for one model, USD per 1M tokens.
/// A zero optional rate means "fall back" (cached and
/// cache-creation to input, reasoning to output), as in Go.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ModelPricing {
    pub input_per_1m: f64,
    pub output_per_1m: f64,
    pub cached_per_1m: f64,
    pub reasoning_per_1m: f64,
    pub cache_creation_per_1m: f64,
    pub long_context: Option<LongContextPricing>,
}

impl ModelPricing {
    #[must_use]
    pub const fn new(
        input_per_1m: f64,
        output_per_1m: f64,
        cached_per_1m: f64,
        reasoning_per_1m: f64,
        cache_creation_per_1m: f64,
    ) -> Self {
        Self {
            input_per_1m,
            output_per_1m,
            cached_per_1m,
            reasoning_per_1m,
            cache_creation_per_1m,
            long_context: None,
        }
    }

    #[must_use]
    pub const fn with_long_context(mut self, long_context: LongContextPricing) -> Self {
        self.long_context = Some(long_context);
        self
    }

    /// Every rate is zero (Go's `rates == (ModelPricing{})`
    /// overlay drop; a long-context tier alone is not a price
    /// the overlay can carry, and table rows never look like
    /// this).
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.input_per_1m == 0.0
            && self.output_per_1m == 0.0
            && self.cached_per_1m == 0.0
            && self.reasoning_per_1m == 0.0
            && self.cache_creation_per_1m == 0.0
            && self.long_context.is_none()
    }

    /// All rates finite and non-negative.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        [
            self.input_per_1m,
            self.output_per_1m,
            self.cached_per_1m,
            self.reasoning_per_1m,
            self.cache_creation_per_1m,
        ]
        .iter()
        .all(|rate| rate.is_finite() && *rate >= 0.0)
    }
}

/// Token counts the cost formula reads. `prompt_tokens` is
/// cache-inclusive: cached and cache-creation tokens are
/// subsets of it. `cache_creation_1h_tokens` is the 1-hour-TTL
/// share of `cache_creation_tokens`, never an addition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TokenCounts {
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub cached_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_creation_1h_tokens: i64,
    pub reasoning_tokens: i64,
}

/// The input/output split behind a total cost (the wire's
/// `cost_details` sides).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CostBreakdown {
    pub prompt_cost: f64,
    pub completion_cost: f64,
}

/// Operator price overlay (`userModelPricing` settings):
/// provider -> model -> rates. Keys are normalized on
/// construction (trimmed, lowercased, lane spellings
/// canonicalized); empty keys, all-zero rows, and rows with a
/// negative or non-finite rate are dropped.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UserPricing {
    rows: BTreeMap<String, BTreeMap<String, ModelPricing>>,
}

/// Canonical provider spelling for overlay keys and pricing
/// seeds: this router's two lanes answer to several names
/// (`zen`/`oc`/`opencode`, `kilo`/`kc`/`kilocode`) and one
/// operator row must price every surface. Other providers pass
/// through trimmed and lowercased.
#[must_use]
pub fn canonical_provider(provider: &str) -> String {
    match provider.trim().to_ascii_lowercase().as_str() {
        "zen" | "oc" | "opencode" => "opencode".to_string(),
        "kilo" | "kc" | "kilocode" => "kilocode".to_string(),
        "antigravity" | "ag" | "agy" => "antigravity-cli".to_string(),
        other => other.to_string(),
    }
}

impl UserPricing {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Build from raw provider/model rows, normalizing keys
    /// and dropping unusable rows. Later rows win a normalized
    /// key collision, deterministically.
    #[must_use]
    pub fn from_rows(
        rows: impl IntoIterator<Item = (String, Vec<(String, ModelPricing)>)>,
    ) -> Self {
        let mut normalized: BTreeMap<String, BTreeMap<String, ModelPricing>> = BTreeMap::new();
        for (provider, models) in rows {
            let provider = canonical_provider(&provider);
            if provider.is_empty() {
                continue;
            }
            for (model, rates) in models {
                let model = model.trim().to_lowercase();
                if model.is_empty() || rates.is_zero() || !rates.is_valid() {
                    continue;
                }
                normalized
                    .entry(provider.clone())
                    .or_default()
                    .insert(model, rates);
            }
        }
        normalized.retain(|_, models| !models.is_empty());
        Self { rows: normalized }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Go `LookupUserPricing`: provider (canonicalized here,
    /// lowercased in Go) with a `-cn` suffix fallback, then
    /// model candidates full / dots-to-hyphens / path tail.
    #[must_use]
    pub fn lookup(&self, provider: &str, model: &str) -> Option<ModelPricing> {
        if self.rows.is_empty() || provider.is_empty() || model.is_empty() {
            return None;
        }
        let provider = canonical_provider(provider);
        let row = self.rows.get(&provider).or_else(|| {
            provider
                .strip_suffix("-cn")
                .and_then(|base| self.rows.get(base))
        })?;
        let lower = model.to_lowercase();
        let dotted = lower.replace('.', "-");
        let tail = lower.rsplit('/').next().unwrap_or(&lower);
        for key in [lower.as_str(), dotted.as_str(), tail] {
            if key.is_empty() {
                continue;
            }
            if let Some(rates) = row.get(key) {
                return Some(*rates);
            }
        }
        None
    }
}

/// The pair a turn is priced with: serving provider, wire
/// model, and the overlay snapshot taken when the turn was
/// forwarded. One calculation feeds the Anthropic wire stamp
/// and the activity ledger.
#[derive(Debug, Clone, PartialEq)]
pub struct PricingSeed {
    pub provider: String,
    pub model: String,
    pub user: UserPricing,
    /// Synced-catalog snapshot taken with the overlay; shared
    /// (`Arc`) so seeding a turn never clones the price map.
    pub synced: Arc<SyncedPricing>,
}

impl Default for PricingSeed {
    fn default() -> Self {
        Self {
            provider: String::new(),
            model: String::new(),
            user: UserPricing::empty(),
            synced: SyncedPricing::empty_arc(),
        }
    }
}

impl PricingSeed {
    #[must_use]
    pub fn new(provider: &str, model: &str, user: UserPricing, synced: Arc<SyncedPricing>) -> Self {
        Self {
            provider: canonical_provider(provider),
            model: model.to_string(),
            user,
            synced,
        }
    }

    /// Price one turn: `None` when nothing prices the model
    /// (the caller omits cost fields rather than inventing a
    /// rate). A priced zero total still returns `Some`; the
    /// stamp layer decides omission, as Go's `StampCost` does.
    #[must_use]
    pub fn estimate(&self, tokens: TokenCounts) -> Option<(CostBreakdown, f64)> {
        if self.provider.is_empty() || self.model.is_empty() {
            return None;
        }
        super::cost::estimate_cost_breakdown(
            &self.provider,
            &self.model,
            tokens,
            &self.user,
            &self.synced,
        )
    }
}
