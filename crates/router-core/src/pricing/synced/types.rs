use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Map, Value, value::RawValue};

use super::super::{LongContextPricing, ModelPricing};
use super::keying::{catalog_base_id, catalog_provider_keys, model_candidates};

/// A JSON object as ordered borrowed raw slices: document
/// order preserved (first-seen dedupe, later-provider-wins
/// collisions), no DOM materialized for unread sections.
pub(super) struct RawObject<'a>(pub(super) Vec<(String, &'a RawValue)>);

impl<'a> RawObject<'a> {
    pub(super) fn get(&self, key: &str) -> Option<&'a RawValue> {
        // Last duplicate key wins, as a `Value` parse would.
        self.0
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, raw)| *raw)
    }
}

impl<'de> serde::Deserialize<'de> for RawObject<'de> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct RawObjectVisitor;
        impl<'de> serde::de::Visitor<'de> for RawObjectVisitor {
            type Value = RawObject<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A>(self, mut access: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut entries: Vec<(String, &RawValue)> =
                    Vec::with_capacity(access.size_hint().unwrap_or(0));
                let mut index: std::collections::HashMap<String, usize> =
                    std::collections::HashMap::new();
                while let Some((key, raw)) = access.next_entry::<String, &RawValue>()? {
                    // Duplicate key: last value wins at the
                    // first position, as a `Value` parse.
                    if let Some(&at) = index.get(&key) {
                        entries[at].1 = raw;
                    } else {
                        index.insert(key.clone(), entries.len());
                        entries.push((key, raw));
                    }
                }
                Ok(RawObject(entries))
            }
        }
        deserializer.deserialize_map(RawObjectVisitor)
    }
}

/// One synced long-context tier (Go
/// `SyncedLongContextPricing`): absent rates stay `None` so
/// an explicit zero survives the cache round-trip.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SyncedLongContext {
    pub threshold: i64,
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cached: Option<f64>,
    pub reasoning: Option<f64>,
    pub cache_creation: Option<f64>,
}

/// One synced price row (Go `SyncedModelPricing`), USD per
/// 1M tokens. Rows only enter the map with both `input` and
/// `output` present (explicit zero included).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SyncedPrice {
    pub input: Option<f64>,
    pub output: Option<f64>,
    pub cached: Option<f64>,
    pub reasoning: Option<f64>,
    pub cache_creation: Option<f64>,
    pub long_context: Option<SyncedLongContext>,
}

impl SyncedPrice {
    /// Go `syncedPricingToModel`: absent rates become zero
    /// (the cost formula's fallback signal); a tier needs a
    /// positive threshold and both rates to publish.
    #[must_use]
    pub fn to_model_pricing(&self) -> ModelPricing {
        let mut out = ModelPricing {
            input_per_1m: self.input.unwrap_or(0.0),
            output_per_1m: self.output.unwrap_or(0.0),
            cached_per_1m: self.cached.unwrap_or(0.0),
            reasoning_per_1m: self.reasoning.unwrap_or(0.0),
            cache_creation_per_1m: self.cache_creation.unwrap_or(0.0),
            long_context: None,
        };
        if let Some(tier) = self.long_context
            && tier.threshold > 0
            && let (Some(input), Some(output)) = (tier.input, tier.output)
        {
            out.long_context = Some(LongContextPricing {
                threshold: tier.threshold,
                input_per_1m: input,
                output_per_1m: output,
                cached_per_1m: tier.cached.unwrap_or(0.0),
                reasoning_per_1m: tier.reasoning.unwrap_or(0.0),
                cache_creation_per_1m: tier.cache_creation.unwrap_or(0.0),
            });
        }
        out
    }
}

/// Synced input modalities for one provider/model (Go
/// `SyncedModelModalities`): only ever turns a capability
/// on, never off (Go/JS overlay rule).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SyncedModalities(u8);

impl SyncedModalities {
    pub const VISION: Self = Self(1 << 0);
    pub const PDF: Self = Self(1 << 1);
    pub const AUDIO_INPUT: Self = Self(1 << 2);
    pub const VIDEO_INPUT: Self = Self(1 << 3);

    #[must_use]
    pub fn with(self, flag: Self, on: bool) -> Self {
        if on {
            Self(self.0 | flag.0)
        } else {
            Self(self.0 & !flag.0)
        }
    }

    pub fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }

    #[must_use]
    pub fn vision(self) -> bool {
        self.0 & Self::VISION.0 != 0
    }

    #[must_use]
    pub fn pdf(self) -> bool {
        self.0 & Self::PDF.0 != 0
    }

    #[must_use]
    pub fn audio_input(self) -> bool {
        self.0 & Self::AUDIO_INPUT.0 != 0
    }

    #[must_use]
    pub fn video_input(self) -> bool {
        self.0 & Self::VIDEO_INPUT.0 != 0
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }
}

/// Synced token limits for one provider/model (Go
/// `SyncedModelLimits`); zero means undeclared for that
/// side and never fills a gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SyncedLimits {
    pub context_window: i64,
    pub max_output: i64,
}

/// The synced catalog snapshot: prices and modalities keyed
/// `"<provider>:<base>"` (plus bare-model fallback keys a
/// foreign writer may have left), limits keyed by raw
/// provider id -> base id, when it synced, and how many
/// rows/aspects the parse dropped as malformed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SyncedPricing {
    pub prices: BTreeMap<String, SyncedPrice>,
    pub modalities: BTreeMap<String, SyncedModalities>,
    pub limits: BTreeMap<String, BTreeMap<String, SyncedLimits>>,
    pub synced_at_ms: Option<i64>,
    pub malformed: usize,
}

impl SyncedPricing {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Shared empty snapshot (translator seeds, fallbacks).
    #[must_use]
    pub fn empty_arc() -> Arc<Self> {
        Arc::new(Self::empty())
    }

    #[must_use]
    pub fn rows(&self) -> usize {
        self.prices.len()
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.prices.is_empty() && self.modalities.is_empty() && self.limits.is_empty()
    }

    #[must_use]
    pub fn modality_rows(&self) -> usize {
        self.modalities.len()
    }

    #[must_use]
    pub fn limit_rows(&self) -> usize {
        self.limits.values().map(BTreeMap::len).sum()
    }

    /// Parse a models.dev `api.json` body (Go
    /// `SyncModelCatalog`'s decode + extraction): provider
    /// -> models -> modalities/limit/cost, each aspect
    /// independent (a model with no price still contributes
    /// modalities/limits, as in Go). Prices and modalities
    /// key under every [`catalog_provider_keys`] spelling
    /// (prices also the raw provider id); limits key by the
    /// raw provider id. Whole-body bad JSON (or a non-object
    /// top level) is an error; bad rows/aspects drop and
    /// count.
    ///
    /// # Errors
    /// Only when `body` is not valid JSON or its top level is not an object.
    /// Malformed provider/model rows and aspects never error; they drop and
    /// increment `malformed`.
    pub fn parse_models_dev(body: &[u8], synced_at_ms: i64) -> Result<Self, String> {
        // Borrowed raw slices, no whole-body DOM: peak stays
        // near body + catalog maps instead of ~13x body (see
        // module docs). Only each small aspect object is
        // materialized as a `Value`.
        let providers: RawObject = serde_json::from_slice(body)
            .map_err(|error| format!("decode catalog json: {error}"))?;
        let mut out = Self {
            synced_at_ms: Some(synced_at_ms),
            ..Self::default()
        };
        for (prov_id, prov_data) in &providers.0 {
            if prov_data.get().trim() == "null" {
                continue;
            }
            let Ok(provider) = serde_json::from_str::<RawObject>(prov_data.get()) else {
                out.malformed += 1;
                continue;
            };
            let Some(models_raw) = provider.get("models") else {
                continue;
            };
            if models_raw.get().trim() == "null" {
                continue;
            }
            let Ok(models) = serde_json::from_str::<RawObject>(models_raw.get()) else {
                out.malformed += 1;
                continue;
            };
            // Several upstream ids normalize to the same base
            // and must not stack (Go `seen`): first-seen wins,
            // even when the first carries no price. Document
            // order here; Go map order is nondeterministic.
            let mut seen: BTreeSet<String> = BTreeSet::new();
            for (model_id, model_data) in &models.0 {
                let base = catalog_base_id(model_id);
                if !seen.insert(base.clone()) {
                    continue;
                }
                if model_data.get().trim() == "null" {
                    continue;
                }
                let Ok(model) = serde_json::from_str::<RawObject>(model_data.get()) else {
                    out.malformed += 1;
                    continue;
                };
                // Modalities: declared input flags only, and
                // only a non-empty declaration is stored (Go).
                if let Some(raw) = model.get("modalities")
                    && raw.get().trim() != "null"
                {
                    match serde_json::from_str::<Value>(raw.get())
                        .ok()
                        .and_then(|value| parse_modalities(&value))
                    {
                        Some(declared) if !declared.is_empty() => {
                            for key in catalog_provider_keys(prov_id) {
                                out.modalities.insert(format!("{key}:{base}"), declared);
                            }
                        }
                        Some(_) => {}
                        None => out.malformed += 1,
                    }
                }
                // Limits belong to the gateway: raw provider
                // id -> base, stored when either side is
                // positive (the other side verbatim, Go).
                if let Some(raw) = model.get("limit")
                    && raw.get().trim() != "null"
                {
                    match serde_json::from_str::<Value>(raw.get())
                        .ok()
                        .and_then(|value| parse_limit(&value))
                    {
                        Some(limits) if limits.context_window > 0 || limits.max_output > 0 => {
                            out.limits
                                .entry(prov_id.clone())
                                .or_default()
                                .insert(base.clone(), limits);
                        }
                        Some(_) => {}
                        None => out.malformed += 1,
                    }
                }
                let Some(cost_raw) = model.get("cost") else {
                    continue;
                };
                if cost_raw.get().trim() == "null" {
                    continue;
                }
                let Ok(cost) = serde_json::from_str::<Value>(cost_raw.get()) else {
                    out.malformed += 1;
                    continue;
                };
                let Some(row) = parse_cost_row(&cost) else {
                    out.malformed += 1;
                    continue;
                };
                let mut keys = catalog_provider_keys(prov_id);
                if !keys.iter().any(|key| key == prov_id) {
                    keys.push(prov_id.clone());
                }
                for key in keys {
                    out.prices.insert(format!("{key}:{base}"), row);
                }
            }
        }
        Ok(out)
    }

    /// Go `GetCatalogModalities`: provider-alias keys x the
    /// base id only (no candidate spellings), then the bare
    /// base key a foreign/older writer may have left.
    #[must_use]
    pub fn lookup_modalities(&self, provider: &str, model: &str) -> Option<SyncedModalities> {
        if model.is_empty() || self.modalities.is_empty() {
            return None;
        }
        let base = catalog_base_id(model);
        for key in catalog_provider_keys(&provider.to_lowercase()) {
            if let Some(declared) = self.modalities.get(&format!("{key}:{base}")) {
                return Some(*declared);
            }
        }
        self.modalities.get(&base).copied()
    }

    /// Go `GetCatalogLimits`: provider-alias keys x model
    /// candidates, limits filed under the raw provider id.
    /// `MiniMax` is never lent another gateway's numbers: Go
    /// scopes unregistered `MiniMax` ids to its own map, and
    /// this router has no `MiniMax` registry to prove
    /// registration, so `MiniMax` always reads only its own
    /// map (strongest/no-lending; classified divergence).
    #[must_use]
    pub fn lookup_limits(&self, provider: &str, model: &str) -> Option<SyncedLimits> {
        if model.is_empty() || self.limits.is_empty() {
            return None;
        }
        let candidates = model_candidates(model);
        if provider.eq_ignore_ascii_case("minimax") {
            let by_model = self.limits.get("minimax")?;
            return candidates
                .iter()
                .find_map(|candidate| by_model.get(candidate).copied());
        }
        for key in catalog_provider_keys(provider) {
            if let Some(by_model) = self.limits.get(&key)
                && let Some(limits) = candidates
                    .iter()
                    .find_map(|candidate| by_model.get(candidate).copied())
            {
                return Some(limits);
            }
        }
        None
    }

    /// Go `GetCatalogPricing`: provider-alias keys x model
    /// candidates `[base, full-lower-no-:suffix,
    /// minus-first-segment]`, then the bare candidate keys.
    /// An explicit zero row still prices.
    #[must_use]
    pub fn lookup(&self, provider: &str, model: &str) -> Option<ModelPricing> {
        if model.is_empty() || self.prices.is_empty() {
            return None;
        }
        let candidates = model_candidates(model);
        for key in catalog_provider_keys(provider) {
            for candidate in &candidates {
                if let Some(row) = self.prices.get(&format!("{key}:{candidate}")) {
                    return Some(row.to_model_pricing());
                }
            }
        }
        for candidate in &candidates {
            if let Some(row) = self.prices.get(candidate) {
                return Some(row.to_model_pricing());
            }
        }
        None
    }
}

/// A present rate: `Ok(Some)` usable, `Ok(None)` absent or
/// null (Go `*float64` nil), `Err` malformed/negative/
/// non-finite (the row drops; Go passes negatives through).
pub(super) fn rate_of(object: &Map<String, Value>, key: &str) -> Result<Option<f64>, ()> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_f64() {
            Some(rate) if rate.is_finite() && rate >= 0.0 => Ok(Some(rate)),
            _ => Err(()),
        },
    }
}

/// models.dev `modalities` object -> declared flags, or
/// `None` to drop+count that aspect: non-object, `input`
/// present but not an array, or a non-string entry (Go
/// fails the whole sync on the type error). Unknown input
/// names are ignored exactly as Go/JS ignore them; output
/// modalities are not read (Go/JS sync reads input only).
pub(super) fn parse_modalities(value: &Value) -> Option<SyncedModalities> {
    let object = value.as_object()?;
    let mut declared = SyncedModalities::default();
    match object.get("input") {
        None | Some(Value::Null) => {}
        Some(Value::Array(inputs)) => {
            for input in inputs {
                match input.as_str()? {
                    "image" => declared.insert(SyncedModalities::VISION),
                    "pdf" => declared.insert(SyncedModalities::PDF),
                    "audio" => declared.insert(SyncedModalities::AUDIO_INPUT),
                    "video" => declared.insert(SyncedModalities::VIDEO_INPUT),
                    _ => {}
                }
            }
        }
        Some(_) => return None,
    }
    Some(declared)
}

/// models.dev `limit` object -> limits, or `None` to
/// drop+count that aspect: non-object, or a present
/// context/output that is not an integer (Go `int` decode
/// fails the whole sync). Absent/null sides are zero.
pub(super) fn parse_limit(value: &Value) -> Option<SyncedLimits> {
    let object = value.as_object()?;
    let side = |key: &str| -> Option<i64> {
        match object.get(key) {
            None | Some(Value::Null) => Some(0),
            Some(value) => value.as_i64(),
        }
    };
    Some(SyncedLimits {
        context_window: side("context")?,
        max_output: side("output")?,
    })
}

/// models.dev cost object -> row, or `None` to drop+count:
/// non-object cost, missing/invalid input or output, any
/// invalid present rate, or a malformed `tiers` shape. The
/// tier is Go's first `type=context`, size>0, both-rates
/// entry; other tiers are ignored exactly as Go ignores
/// them.
pub(super) fn parse_cost_row(cost: &Value) -> Option<SyncedPrice> {
    let cost = cost.as_object()?;
    let input = rate_of(cost, "input").ok()?;
    let output = rate_of(cost, "output").ok()?;
    if input.is_none() || output.is_none() {
        return None;
    }
    let cached = rate_of(cost, "cache_read").ok()?;
    let reasoning = rate_of(cost, "reasoning").ok()?;
    let cache_creation = rate_of(cost, "cache_write").ok()?;
    let mut long_context = None;
    match cost.get("tiers") {
        None | Some(Value::Null) => {}
        Some(Value::Array(tiers)) => {
            for tier in tiers {
                let Some(tier) = tier.as_object() else {
                    continue;
                };
                let Some(meta) = tier.get("tier").and_then(Value::as_object) else {
                    continue;
                };
                if meta.get("type").and_then(Value::as_str) != Some("context") {
                    continue;
                }
                let Some(size) = meta.get("size").and_then(Value::as_i64) else {
                    continue;
                };
                if size <= 0 {
                    continue;
                }
                let tier_input = rate_of(tier, "input").ok()?;
                let tier_output = rate_of(tier, "output").ok()?;
                if tier_input.is_none() || tier_output.is_none() {
                    continue;
                }
                long_context = Some(SyncedLongContext {
                    threshold: size,
                    input: tier_input,
                    output: tier_output,
                    cached: rate_of(tier, "cache_read").ok()?,
                    reasoning: rate_of(tier, "reasoning").ok()?,
                    cache_creation: rate_of(tier, "cache_write").ok()?,
                });
                break;
            }
        }
        Some(_) => return None,
    }
    Some(SyncedPrice {
        input,
        output,
        cached,
        reasoning,
        cache_creation,
        long_context,
    })
}
