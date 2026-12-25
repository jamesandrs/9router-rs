use super::aliases::{PROVIDER_ALIAS_MAP, PROVIDER_ALIASES};

/// Go `catalogBaseID`: lowercase, strip everything through
/// the FIRST `/`, then cut at the first `:`. (The Go comment
/// says last `/`; the code strips the first segment, and
/// the code is what was recorded. JS strips the last
/// segment — a stated divergence.)
#[must_use]
pub fn catalog_base_id(model_id: &str) -> String {
    let lower = model_id.to_lowercase();
    let after_slash = match lower.find('/') {
        Some(idx) => &lower[idx + 1..],
        None => &lower,
    };
    match after_slash.find(':') {
        Some(idx) => after_slash[..idx].to_string(),
        None => after_slash.to_string(),
    }
}

/// Go `GetCatalogPricing` candidate spellings, in order.
pub(super) fn model_candidates(model: &str) -> Vec<String> {
    let base = catalog_base_id(model);
    let lower = model.to_lowercase();
    let full = match lower.find(':') {
        Some(idx) => &lower[..idx],
        None => &lower,
    };
    let mut candidates = vec![base.clone()];
    if full != base {
        candidates.push(full.to_string());
    }
    if let Some(idx) = full.find('/')
        && full[idx + 1..] != base
    {
        candidates.push(full[idx + 1..].to_string());
    }
    candidates
}

fn alias_lookup(table: &'static [(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table
        .binary_search_by(|(alias, _)| (*alias).cmp(key))
        .ok()
        .map(|index| table[index].1)
}

/// Go `ResolveAlias`: canonical id for a short alias, else
/// the input unchanged.
#[must_use]
pub fn resolve_alias(alias: &str) -> &str {
    alias_lookup(PROVIDER_ALIAS_MAP, alias).unwrap_or(alias)
}

/// Go `catalogProviderKeys`: the id, its canonical id, the
/// models.dev id either maps to, and every local spelling
/// that maps back to either. Reverse expansion follows the
/// sorted tables (Go map order is nondeterministic).
#[must_use]
pub fn catalog_provider_keys(provider_id: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::with_capacity(4);
    let mut add = |id: &str| {
        if !id.is_empty() && !keys.iter().any(|key| key == id) {
            keys.push(id.to_string());
        }
    };
    let id = provider_id.to_lowercase();
    add(&id);
    let canonical = resolve_alias(&id).to_string();
    add(&canonical);
    if let Some(mapped) = alias_lookup(PROVIDER_ALIASES, &id) {
        add(mapped);
    }
    if let Some(mapped) = alias_lookup(PROVIDER_ALIASES, &canonical) {
        add(mapped);
    }
    for (local, upstream) in PROVIDER_ALIASES {
        if *upstream == id || *upstream == canonical {
            add(local);
        }
    }
    for (alias, target) in PROVIDER_ALIAS_MAP {
        if *target == id || *target == canonical {
            add(alias);
        }
    }
    keys
}
