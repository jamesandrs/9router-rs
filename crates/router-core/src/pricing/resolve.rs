use super::synced::SyncedPricing;
use super::tables::{MODEL_PRICING, PATTERN_PRICING, PROVIDER_PRICING};
use super::types::{ModelPricing, UserPricing};

/// Go `IsFreeModel`: the `cline-free/` namespace and the known
/// free id `big-pickle`, case-insensitive. A `-free`/`:free`
/// suffix alone is not free here (the models-list format
/// checks that separately, as Go does).
#[must_use]
pub fn is_free_model(model: &str) -> bool {
    let lower = model.to_lowercase();
    lower.starts_with("cline-free/")
        || lower == "big-pickle"
        || lower.ends_with("-free")
        || lower.ends_with(":free")
}

/// Go `GetPricingForModel` with the free check moved ahead
/// of the synced layer (see the module divergences): user
/// overlay, provider table, free namespace, synced catalog,
/// canonical table (tail, then full id), ordered patterns;
/// on a miss, one retry with the pricing suffix stripped
/// (`[1m]`, codex `-review`), rerunning the whole chain.
#[must_use]
pub fn get_pricing(
    provider: &str,
    model: &str,
    user: &UserPricing,
    synced: &SyncedPricing,
) -> Option<ModelPricing> {
    if model.is_empty() {
        return None;
    }
    if let Some(pricing) = resolve_exact(provider, model, user, synced) {
        return Some(pricing);
    }
    let stripped = strip_pricing_suffix(provider, model);
    if stripped != model && !stripped.is_empty() {
        return resolve_exact(provider, &stripped, user, synced);
    }
    None
}

fn resolve_exact(
    provider: &str,
    model: &str,
    user: &UserPricing,
    synced: &SyncedPricing,
) -> Option<ModelPricing> {
    if let Some(pricing) = user.lookup(provider, model) {
        return Some(pricing);
    }
    let provider_lower = provider.to_lowercase();
    if let Ok(index) = PROVIDER_PRICING
        .binary_search_by(|(p, m, _)| (*p, *m).cmp(&(provider_lower.as_str(), model)))
    {
        return Some(PROVIDER_PRICING[index].2);
    }
    if is_free_model(model) {
        return Some(ModelPricing::default());
    }
    if let Some(pricing) = synced.lookup(provider, model) {
        return Some(pricing);
    }
    let base = model.rsplit('/').next().unwrap_or(model);
    for key in [base, model] {
        if let Ok(index) = MODEL_PRICING.binary_search_by(|(id, _)| (*id).cmp(key)) {
            return Some(MODEL_PRICING[index].1);
        }
    }
    for (pattern, pricing) in PATTERN_PRICING {
        if match_pattern(pattern, base) || match_pattern(pattern, model) {
            return Some(*pricing);
        }
    }
    None
}

/// Go `stripPricingSuffix`: trailing `[1m]` always (trimmed,
/// case-insensitive); on codex/cx a trailing `-review` too,
/// except ids containing `/` or exactly `codex-auto-review`.
/// `-free`/`:free`/`cline-free/` are never stripped.
fn strip_pricing_suffix(provider: &str, model: &str) -> String {
    fn strip_ext(id: &str) -> &str {
        let bytes = id.as_bytes();
        if bytes.len() >= 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b"[1m]") {
            id[..id.len() - 4].trim()
        } else {
            id
        }
    }
    let base = strip_ext(model.trim());
    if !provider.eq_ignore_ascii_case("codex") && !provider.eq_ignore_ascii_case("cx") {
        return base.to_string();
    }
    if base.contains('/') || base == "codex-auto-review" {
        return base.to_string();
    }
    let base = base.strip_suffix("-review").unwrap_or(base);
    strip_ext(base).to_string()
}

/// Go `matchPricingPattern`: `*` matches any run including
/// `/`, the whole string must match, case-insensitive.
fn match_pattern(pattern: &str, model: &str) -> bool {
    if !pattern.is_ascii() || !model.is_ascii() {
        // Table patterns are ASCII; a non-ASCII model id can
        // still match a `*` run. Lowercase both and retry on
        // bytes (the folded forms are what Go's EqualFold
        // compares for the scripts model ids use).
        return match_pattern_ascii(
            &pattern.to_lowercase().into_bytes(),
            &model.to_lowercase().into_bytes(),
        );
    }
    match_pattern_ascii(pattern.as_bytes(), model.as_bytes())
}

fn match_pattern_ascii(pattern: &[u8], model: &[u8]) -> bool {
    let Some(star) = pattern.iter().position(|byte| *byte == b'*') else {
        return pattern.eq_ignore_ascii_case(model);
    };
    let mut model = model;
    if star > 0 {
        if model.len() < star || !model[..star].eq_ignore_ascii_case(&pattern[..star]) {
            return false;
        }
        model = &model[star..];
    }
    let mut seg = &pattern[star..];
    while let Some(next) = seg[1..].iter().position(|byte| *byte == b'*') {
        let frag = &seg[1..=next];
        if !frag.is_empty() {
            let Some(idx) = index_fold(model, frag) else {
                return false;
            };
            model = &model[idx + frag.len()..];
        }
        seg = &seg[next + 1..];
    }
    let last = &seg[1..];
    model.len() >= last.len() && model[model.len() - last.len()..].eq_ignore_ascii_case(last)
}

fn index_fold(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if haystack.len() < needle.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .find(|start| haystack[*start..*start + needle.len()].eq_ignore_ascii_case(needle))
}

/// Table sizes, for the ledger/report and generator checks:
/// (canonical, provider, pattern) row counts.
#[must_use]
pub fn table_counts() -> (usize, usize, usize) {
    (
        MODEL_PRICING.len(),
        PROVIDER_PRICING.len(),
        PATTERN_PRICING.len(),
    )
}
