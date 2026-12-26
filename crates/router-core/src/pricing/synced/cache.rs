use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Map, Value};

use super::time::{format_rfc3339_ms, parse_rfc3339_ms};
use super::types::{
    RawObject, SyncedLimits, SyncedLongContext, SyncedModalities, SyncedPrice, SyncedPricing,
    rate_of,
};

/// The on-disk cache (`<data_dir>/model-catalog.json`): the
/// synced snapshot plus the persisted `ETag` and last sync
/// error. Go shape `{syncedAt, models, providers, prices}`;
/// `etag` is the JS field, `lastError`/`malformed` are
/// extras foreign loaders ignore, as is `schemaVersion`
/// (see [`CatalogCache::needs_schema_resync`]). The
/// `models`/`providers`
/// sections parse typed into the snapshot; a section whose
/// shape cannot parse typed is still carried as raw JSON
/// and re-emitted verbatim, never clobbered with empty
/// maps. When the snapshot carries typed rows, the typed
/// Go shape is written (unknown foreign keys inside those
/// sections drop, as a Go load+rewrite drops them).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CatalogCache {
    pub synced: SyncedPricing,
    pub etag: Option<String>,
    /// Rust cache schema version (`schemaVersion` extra;
    /// absent in caches written before modalities/limits
    /// landed and in foreign Go/JS caches).
    pub schema_version: Option<u64>,
    pub last_error: String,
    /// Raw JSON of the cache's `models` section, preserved
    /// verbatim when no typed modality rows supersede it;
    /// `None` writes the empty object.
    pub models: Option<Arc<str>>,
    /// Raw JSON of the cache's `providers` section,
    /// preserved verbatim when no typed limit rows
    /// supersede it; `None` writes the empty object.
    pub providers: Option<Arc<str>>,
}

fn section_empty(raw: Option<&str>) -> bool {
    match raw {
        None => true,
        Some(text) => matches!(text.trim(), "" | "{}" | "null"),
    }
}

impl CatalogCache {
    /// Current Rust cache schema: 1 was the pricing-only
    /// cache (implicit, never written); 2 carries typed
    /// modalities/limits. Written on every successful sync
    /// so a healed cache is never re-detected, even if an
    /// upstream body ever carried pricing only.
    pub const CURRENT_SCHEMA_VERSION: u64 = 2;

    /// Pre-schema cache detection: price rows present but
    /// no modality or limit rows and no current schema
    /// stamp — the shape a pricing-only-era cache has.
    /// Such a cache must resync unconditionally: sending
    /// its persisted `ETag` would let a 304 keep
    /// modalities/limits empty forever (JS
    /// `syncModelCatalog` gates `if-none-match` on
    /// `fileVersion === CATALOG_VERSION` for exactly this;
    /// Go never restores the `ETag`, so it cannot hit it).
    /// A foreign cache whose sections are populated —
    /// typed, or raw-preserved in a shape this build does
    /// not parse typed — is current by content and does
    /// not trigger (healing must never clobber foreign
    /// sections); an
    /// empty/absent cache takes the normal first sync.
    #[must_use]
    pub fn needs_schema_resync(&self) -> bool {
        self.schema_version
            .is_none_or(|version| version < Self::CURRENT_SCHEMA_VERSION)
            && self.synced.rows() > 0
            && self.synced.modality_rows() == 0
            && self.synced.limit_rows() == 0
            && section_empty(self.models.as_deref())
            && section_empty(self.providers.as_deref())
    }

    /// Parse a cache file. `syncedAt` accepts an ISO string
    /// (Go writer) or epoch milliseconds (JS writer) or
    /// absence. Bad rows drop and count; a non-object top
    /// level or non-object `prices` is a whole-file error
    /// (the caller falls back to static tables, named).
    /// Borrowed raw slices throughout, so a large foreign
    /// `models`/`providers` section costs its own bytes,
    /// not a DOM expansion.
    ///
    /// # Errors
    /// Only whole-file shape failures: `body` is not valid JSON or its top
    /// level is not an object, `syncedAt` is neither string, number, nor
    /// null, or `prices` is present, non-null, and not an object. Malformed
    /// individual rows never error; they drop and increment the count.
    pub fn parse_cache(body: &[u8]) -> Result<Self, String> {
        let object: RawObject = serde_json::from_slice(body)
            .map_err(|error| format!("decode catalog cache: {error}"))?;
        let field = |key: &str| -> Option<Value> {
            object
                .get(key)
                .and_then(|raw| serde_json::from_str(raw.get()).ok())
        };
        let mut malformed = field("malformed")
            .as_ref()
            .and_then(Value::as_u64)
            .and_then(|count| usize::try_from(count).ok())
            .unwrap_or(0);
        let synced_at_ms = match field("syncedAt") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => {
                if let Some(ms) = parse_rfc3339_ms(&text) {
                    Some(ms)
                } else {
                    malformed += 1;
                    None
                }
            }
            Some(Value::Number(number)) => match number.as_f64() {
                Some(ms) if ms.is_finite() => {
                    #[allow(clippy::cast_possible_truncation)] // Go int64(v)
                    Some(ms as i64)
                }
                _ => {
                    malformed += 1;
                    None
                }
            },
            Some(_) => {
                return Err("decode catalog cache: syncedAt has an unexpected type".to_string());
            }
        };
        let etag = match field("etag") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) if !text.is_empty() => Some(text),
            Some(_) => {
                malformed += 1;
                None
            }
        };
        let schema_version = match field("schemaVersion") {
            None | Some(Value::Null) => None,
            Some(value) => {
                if let Some(version) = value.as_u64() {
                    Some(version)
                } else {
                    malformed += 1;
                    None
                }
            }
        };
        let last_error = field("lastError")
            .as_ref()
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut prices = BTreeMap::new();
        match object.get("prices") {
            None => {}
            Some(raw) if raw.get().trim() == "null" => {}
            Some(raw) => {
                let Ok(rows) = serde_json::from_str::<RawObject>(raw.get()) else {
                    return Err("decode catalog cache: prices is not an object".to_string());
                };
                for (key, row_raw) in &rows.0 {
                    let parsed = serde_json::from_str::<Value>(row_raw.get())
                        .ok()
                        .and_then(|row| parse_cache_row(&row));
                    match parsed {
                        Some(parsed) => {
                            prices.insert(key.clone(), parsed);
                        }
                        None => malformed += 1,
                    }
                }
            }
        }
        let modalities = parse_cache_models(&object, &mut malformed);
        let limits = parse_cache_providers(&object, &mut malformed);
        // Preserved verbatim, whatever shape a foreign
        // writer left; typed rows supersede on write.
        let preserved = |key: &str| -> Option<Arc<str>> {
            object.get(key).map(|raw| Arc::from(raw.get().trim()))
        };
        Ok(Self {
            synced: SyncedPricing {
                prices,
                modalities,
                limits,
                synced_at_ms,
                malformed,
            },
            etag,
            schema_version,
            last_error,
            models: preserved("models"),
            providers: preserved("providers"),
        })
    }

    /// Serialize in the Go cache shape (2-space indent, as
    /// Go's writer). Typed modality/limit rows write the Go
    /// section shape; with no typed rows, preserved raw
    /// JSON is re-emitted verbatim, and only a cache that
    /// never had the sections writes empty objects. Absent
    /// rates are omitted; an explicit zero rate or limit
    /// side is emitted, as recorded Go output does.
    #[must_use]
    pub fn to_cache_json(&self) -> String {
        fn indent(pretty: &str) -> String {
            pretty.replace('\n', "\n  ")
        }
        let mut parts: Vec<String> = Vec::new();
        if let Some(etag) = &self.etag {
            parts.push(format!(
                "  \"etag\": {}",
                serde_json::to_string(etag).unwrap_or_else(|_| "\"\"".into())
            ));
        }
        if let Some(version) = self.schema_version {
            parts.push(format!("  \"schemaVersion\": {version}"));
        }
        if let Some(ms) = self.synced.synced_at_ms {
            parts.push(format!("  \"syncedAt\": \"{}\"", format_rfc3339_ms(ms)));
        }
        let models_section = if self.synced.modalities.is_empty() {
            self.models.as_deref().unwrap_or("{}").to_string()
        } else {
            let mut models = Map::new();
            for (key, declared) in &self.synced.modalities {
                models.insert(key.clone(), cache_modalities_json(*declared));
            }
            indent(
                &serde_json::to_string_pretty(&Value::Object(models))
                    .unwrap_or_else(|_| "{}".into()),
            )
        };
        parts.push(format!("  \"models\": {models_section}"));
        let providers_section = if self.synced.limits.is_empty() {
            self.providers.as_deref().unwrap_or("{}").to_string()
        } else {
            let mut providers = Map::new();
            for (prov_id, by_model) in &self.synced.limits {
                let mut rows = Map::new();
                for (base, limits) in by_model {
                    rows.insert(base.clone(), cache_limits_json(limits));
                }
                providers.insert(prov_id.clone(), Value::Object(rows));
            }
            indent(
                &serde_json::to_string_pretty(&Value::Object(providers))
                    .unwrap_or_else(|_| "{}".into()),
            )
        };
        parts.push(format!("  \"providers\": {providers_section}"));
        let mut prices = Map::new();
        for (key, row) in &self.synced.prices {
            prices.insert(key.clone(), cache_row_json(row));
        }
        let prices_pretty =
            serde_json::to_string_pretty(&Value::Object(prices)).unwrap_or_else(|_| "{}".into());
        parts.push(format!("  \"prices\": {}", indent(&prices_pretty)));
        if !self.last_error.is_empty() {
            parts.push(format!(
                "  \"lastError\": {}",
                serde_json::to_string(&self.last_error).unwrap_or_else(|_| "\"\"".into())
            ));
        }
        if self.synced.malformed > 0 {
            parts.push(format!("  \"malformed\": {}", self.synced.malformed));
        }
        format!("{{\n{}\n}}\n", parts.join(",\n"))
    }
}

/// Typed `models` cache section (Go shape). A section
/// that is not an object counts once and stays
/// raw-preserved by the caller; bad entries drop and
/// count per entry; any foreign-shaped entry discards
/// the typed section (no-clobber).
fn parse_cache_models(
    object: &RawObject,
    malformed: &mut usize,
) -> BTreeMap<String, SyncedModalities> {
    let mut modalities = BTreeMap::new();
    match object.get("models") {
        None => {}
        Some(raw) if raw.get().trim() == "null" => {}
        Some(raw) => match serde_json::from_str::<RawObject>(raw.get()) {
            Ok(rows) => {
                let mut foreign = false;
                for (key, row_raw) in &rows.0 {
                    let parsed = serde_json::from_str::<Value>(row_raw.get())
                        .map_or(CacheRow::Malformed, |row| parse_cache_modalities(&row));
                    match parsed {
                        CacheRow::Typed(parsed) => {
                            modalities.insert(key.clone(), parsed);
                        }
                        // Foreign shape: the whole section
                        CacheRow::Foreign => foreign = true,
                        CacheRow::Malformed => *malformed += 1,
                    }
                }
                if foreign {
                    modalities.clear();
                }
            }
            Err(_) => *malformed += 1,
        },
    }
    modalities
}

/// Typed `providers` cache section; same rules as
/// [`parse_cache_models`].
fn parse_cache_providers(
    object: &RawObject,
    malformed: &mut usize,
) -> BTreeMap<String, BTreeMap<String, SyncedLimits>> {
    let mut limits: BTreeMap<String, BTreeMap<String, SyncedLimits>> = BTreeMap::new();
    match object.get("providers") {
        None => {}
        Some(raw) if raw.get().trim() == "null" => {}
        Some(raw) => match serde_json::from_str::<RawObject>(raw.get()) {
            Ok(providers) => {
                let mut foreign = false;
                for (prov_id, by_model_raw) in &providers.0 {
                    if by_model_raw.get().trim() == "null" {
                        continue;
                    }
                    let Ok(by_model) = serde_json::from_str::<RawObject>(by_model_raw.get()) else {
                        *malformed += 1;
                        continue;
                    };
                    for (base, row_raw) in &by_model.0 {
                        let parsed = serde_json::from_str::<Value>(row_raw.get())
                            .map_or(CacheRow::Malformed, |row| parse_cache_limits(&row));
                        match parsed {
                            CacheRow::Typed(parsed) => {
                                limits
                                    .entry(prov_id.clone())
                                    .or_default()
                                    .insert(base.clone(), parsed);
                            }
                            CacheRow::Foreign => foreign = true,
                            CacheRow::Malformed => *malformed += 1,
                        }
                    }
                }
                if foreign {
                    limits.clear();
                }
            }
            Err(_) => *malformed += 1,
        },
    }
    limits
}

fn cache_modalities_json(declared: SyncedModalities) -> Value {
    let mut object = Map::new();
    object.insert("vision".to_string(), Value::from(declared.vision()));
    object.insert("pdf".to_string(), Value::from(declared.pdf()));
    object.insert(
        "audioInput".to_string(),
        Value::from(declared.audio_input()),
    );
    object.insert(
        "videoInput".to_string(),
        Value::from(declared.video_input()),
    );
    Value::Object(object)
}

fn cache_limits_json(limits: &SyncedLimits) -> Value {
    // Both sides always emitted: recorded Go cache output
    // carries an explicit zero side despite the struct's
    // `omitempty` tags (jsontext marshal path).
    let mut object = Map::new();
    object.insert(
        "contextWindow".to_string(),
        Value::from(limits.context_window),
    );
    object.insert("maxOutput".to_string(), Value::from(limits.max_output));
    Value::Object(object)
}

/// One cache-section row: typed Go shape, a foreign shape
/// (the whole section stays raw-preserved, never
/// clobbered), or malformed to drop+count.
enum CacheRow<T> {
    Typed(T),
    Foreign,
    Malformed,
}

/// Cache modality row -> flags. A row with no known flag
/// key is foreign; a present flag that is not a boolean
/// is malformed (Go decode fails the whole load). Missing
/// flags are false; an all-false row is kept, as Go keeps
/// it.
fn parse_cache_modalities(row: &Value) -> CacheRow<SyncedModalities> {
    let Some(row) = row.as_object() else {
        return CacheRow::Foreign;
    };
    if !["vision", "pdf", "audioInput", "videoInput"]
        .iter()
        .any(|key| row.contains_key(*key))
    {
        return CacheRow::Foreign;
    }
    let flag = |key: &str| -> Option<bool> {
        match row.get(key) {
            None | Some(Value::Null) => Some(false),
            Some(value) => value.as_bool(),
        }
    };
    match (|| {
        Some(
            SyncedModalities::default()
                .with(SyncedModalities::VISION, flag("vision")?)
                .with(SyncedModalities::PDF, flag("pdf")?)
                .with(SyncedModalities::AUDIO_INPUT, flag("audioInput")?)
                .with(SyncedModalities::VIDEO_INPUT, flag("videoInput")?),
        )
    })() {
        Some(typed) => CacheRow::Typed(typed),
        None => CacheRow::Malformed,
    }
}

/// Cache limit row -> limits: neither known side key is
/// foreign; a present side that is not an integer is
/// malformed. Values are kept verbatim (Go load keeps
/// zero/negative; only positive sides fill a gap).
fn parse_cache_limits(row: &Value) -> CacheRow<SyncedLimits> {
    let Some(row) = row.as_object() else {
        return CacheRow::Foreign;
    };
    if !row.contains_key("contextWindow") && !row.contains_key("maxOutput") {
        return CacheRow::Foreign;
    }
    let side = |key: &str| -> Option<i64> {
        match row.get(key) {
            None | Some(Value::Null) => Some(0),
            Some(value) => value.as_i64(),
        }
    };
    match (|| {
        Some(SyncedLimits {
            context_window: side("contextWindow")?,
            max_output: side("maxOutput")?,
        })
    })() {
        Some(typed) => CacheRow::Typed(typed),
        None => CacheRow::Malformed,
    }
}

fn cache_row_json(row: &SyncedPrice) -> Value {
    let mut object = Map::new();
    for (key, rate) in [
        ("input", row.input),
        ("output", row.output),
        ("cached", row.cached),
        ("reasoning", row.reasoning),
        ("cache_creation", row.cache_creation),
    ] {
        if let Some(rate) = rate {
            object.insert(key.to_string(), json_number(rate));
        }
    }
    if let Some(tier) = row.long_context {
        let mut tier_object = Map::new();
        tier_object.insert("threshold".to_string(), Value::from(tier.threshold));
        for (key, rate) in [
            ("input", tier.input),
            ("output", tier.output),
            ("cached", tier.cached),
            ("reasoning", tier.reasoning),
            ("cache_creation", tier.cache_creation),
        ] {
            if let Some(rate) = rate {
                tier_object.insert(key.to_string(), json_number(rate));
            }
        }
        object.insert("long_context".to_string(), Value::Object(tier_object));
    }
    Value::Object(object)
}

fn json_number(rate: f64) -> Value {
    serde_json::Number::from_f64(rate).map_or(Value::Null, Value::Number)
}

/// Cache price row -> row, or `None` to drop+count. A tier
/// without threshold/input/output is dropped alone (Go's
/// lookup ignores it); negative rates drop the row.
fn parse_cache_row(row: &Value) -> Option<SyncedPrice> {
    let row = row.as_object()?;
    let input = rate_of(row, "input").ok()?;
    let output = rate_of(row, "output").ok()?;
    if input.is_none() || output.is_none() {
        return None;
    }
    let mut long_context = None;
    if let Some(tier) = row.get("long_context")
        && !tier.is_null()
    {
        let tier = tier.as_object()?;
        let threshold = tier.get("threshold").and_then(Value::as_i64).unwrap_or(0);
        let tier_input = rate_of(tier, "input").ok()?;
        let tier_output = rate_of(tier, "output").ok()?;
        if threshold > 0 && tier_input.is_some() && tier_output.is_some() {
            long_context = Some(SyncedLongContext {
                threshold,
                input: tier_input,
                output: tier_output,
                cached: rate_of(tier, "cached").ok()?,
                reasoning: rate_of(tier, "reasoning").ok()?,
                cache_creation: rate_of(tier, "cache_creation").ok()?,
            });
        } else {
            // Still validate present optional rates so a
            // negative tier rate drops the row, not just the
            // tier.
            rate_of(tier, "cached").ok()?;
            rate_of(tier, "reasoning").ok()?;
            rate_of(tier, "cache_creation").ok()?;
        }
    }
    Some(SyncedPrice {
        input,
        output,
        cached: rate_of(row, "cached").ok()?,
        reasoning: rate_of(row, "reasoning").ok()?,
        cache_creation: rate_of(row, "cache_creation").ok()?,
        long_context,
    })
}
