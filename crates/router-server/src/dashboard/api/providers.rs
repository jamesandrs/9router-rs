//! Provider catalog, providers/client and combos views.

use router_core::config_store::Combo;
use serde_json::{Map, Value, json};

use super::connections::{
    ConnectionInput, has_active_cooldown, sanitize_connection, synthetic_connections_state,
};
use super::prefix::RESERVED_PREFIXES;

/// Fetcher pair for the OpenCode free lane, derived from the
/// provider listing base — never redefined by hand.
pub const OPENCODE_FETCHER_URL: &str =
    concat!(router_providers::zen_listing_base_url!(), "/models");
/// Fetcher pair for the Kilo free lane, derived from the
/// provider registry base.
pub const KILO_FETCHER_URL: &str = concat!(router_providers::kilo_base_url!(), "/models");

// ---------- provider catalog ----------

fn opencode_catalog_entry() -> Value {
    // Registry entry verbatim, plus `modelPrefix` backfilled
    // from GetProviderAlias ("oc"), as GetCatalogByCategory
    // does for every entry. `authType` is empty in the
    // registry and omitempty drops it.
    json!({
        "id": "opencode",
        "name": "OpenCode Free",
        "alias": "oc",
        "modelPrefix": "oc",
        "category": "free",
        "color": "#E87040",
        "icon": "terminal",
        "priority": 40,
        "noAuth": true,
        "serviceKinds": ["llm", "systemone"],
        "modelsFetcher": { "url": OPENCODE_FETCHER_URL, "type": "opencode-free" },
    })
}

fn kilocode_catalog_entry() -> Value {
    // Registry entry adapted to this router's keyless lane:
    // category oauth -> free, noAuth added; the rest (alias,
    // color, icon, website, notice, fetcher) is the registry
    // row, with `modelPrefix` backfilled ("kc").
    json!({
        "id": "kilocode",
        "name": "Kilo Code",
        "alias": "kc",
        "modelPrefix": "kc",
        "category": "free",
        "color": "#FF6B35",
        "icon": "code",
        "noAuth": true,
        "serviceKinds": ["llm"],
        "website": "https://kilocode.ai",
        "notice": { "signupUrl": "https://kilocode.ai" },
        "modelsFetcher": { "url": KILO_FETCHER_URL, "type": "openrouter-free" },
    })
}

/// Kiro (O2): Auth (`OAuth`, non-apikey) category like
/// OmniRoute/original 9router — not Free, even though a
/// free tier exists (Harry recategorize). Default-off
/// behind the ToS-risk acknowledgement.
fn kiro_catalog_entry() -> Value {
    json!({
        "id": "kiro",
        "name": "Kiro AI",
        "alias": "kr",
        "modelPrefix": "kr",
        "category": "oauth",
        "color": "#FF6B35",
        "icon": "psychology_alt",
        "serviceKinds": ["llm"],
        "website": "https://kiro.dev",
        "authType": "oauth",
        "notice": {
            "signupUrl": "https://kiro.dev",
            "text": "RISK_NOTICE: Kiro is a proprietary AWS product.                      Routing it through a third-party proxy may violate                      Kiro/AWS terms and risk account action. Free tier:                      50 credits/month. Connect only if you accept the risk."
        },
    })
}

/// Antigravity (O3): Auth (`OAuth`) category, default-off
/// ToS-risk ack; operator-supplied `OAuth` client pair.
fn antigravity_catalog_entry() -> Value {
    json!({
        "id": "antigravity",
        "name": "Antigravity",
        "alias": "ag",
        "modelPrefix": "ag",
        "category": "oauth",
        "color": "#4285F4",
        "icon": "rocket_launch",
        "serviceKinds": ["llm"],
        "website": "https://antigravity.google",
        "authType": "oauth",
        "notice": {
            "signupUrl": "https://antigravity.google",
            "text": "RISK_NOTICE: Antigravity is a proprietary Google product. \
                     Routing it through a third-party proxy may violate \
                     Google terms and risk account action. Connect only \
                     if you accept the risk."
        },
    })
}

/// One built-in API-key provider catalog entry, from the
/// registry row. No `modelsFetcher`: both listings need
/// the connection key, so models arrive via the
/// connection-key sync, not the public suggested fetch.
fn builtin_catalog_entry(row: crate::providers::builtin::Builtin) -> Value {
    json!({
        "id": row.id,
        "name": row.name,
        "alias": row.id,
        "modelPrefix": row.id,
        "category": "apikey",
        "color": row.color,
        "icon": row.icon,
        "serviceKinds": ["llm"],
        "website": row.website,
        "notice": { "signupUrl": row.signup_url },
    })
}

/// `GET /api/providers/catalog`: the two free lanes under one
/// Free Tier section (Go folds `free` into that label),
/// both in `noAuth`, the built-in API-key providers
/// (gemini, tokenharbor) under API Key, plus the kind
/// vocabulary, category order and reserved-prefix set
/// from the Go constants.
#[must_use]
pub fn catalog_view() -> Value {
    let providers = vec![opencode_catalog_entry(), kilocode_catalog_entry()];
    let auth = vec![kiro_catalog_entry(), antigravity_catalog_entry()];
    let apikey: Vec<Value> = crate::providers::builtin::BUILTINS
        .into_iter()
        .map(builtin_catalog_entry)
        .collect();
    json!({
        "sections": [{
            "key": "free",
            "label": "Free Tier Providers",
            "count": providers.len(),
            "providers": providers,
        }, {
            "key": "apikey",
            "label": "API Key Providers",
            "count": apikey.len(),
            "providers": apikey,
        }, {
            "key": "oauth",
            "label": "OAuth Providers",
            "count": auth.len(),
            "providers": auth,
        }],
        "noAuth": [opencode_catalog_entry(), kilocode_catalog_entry()],
        "kinds": {
            "llm": "LLM",
            "embedding": "Embedding",
            "image": "Text to Image",
            "imageToText": "Image to Text",
            "tts": "Text To Speech",
            "stt": "Speech To Text",
            "webSearch": "Web Search",
            "webFetch": "Web Fetch",
            "video": "Video",
            "music": "Music",
        },
        "categories": ["custom", "free", "freeTier", "apikey", "oauth", "webCookie"],
        "reservedPrefixes": RESERVED_PREFIXES,
    })
}

// ---------- providers/client ----------

/// `parsePositiveIntQuery`: a positive integer or the
/// fallback (Go `strconv.Atoi` after trimming).
#[must_use]
pub fn parse_positive_int_query(value: &str, fallback: i64) -> i64 {
    value
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .unwrap_or(fallback)
}

/// Usage-supported provider order (`sortProviderConnections`
/// groups by it; unlisted providers sort after, by name).
const USAGE_SUPPORTED_PROVIDERS: [&str; 43] = [
    "agy-acp",
    "antigravity",
    "autoclaw",
    "claude",
    "clinepass",
    "cloudflare-ai",
    "codebuddy-cn",
    "codebuddy-intl",
    "codex",
    "commandcode",
    "commandcode-go",
    "commandcode-goat",
    "deeprelay",
    "deepseek",
    "gemini-cli",
    "gemini-web",
    "github",
    "glm",
    "glm-cn",
    "grok-cli",
    "groq",
    "kimi",
    "kiro",
    "minimax",
    "minimax-cn",
    "minimax-code",
    "minimax-code-global",
    "ollama",
    "opendesign",
    "free-pi",
    "freebuff",
    "opencode-acp",
    "opencode-go",
    "opencode-zen",
    "qoder",
    "qoder-cn",
    "qoder-team",
    "synthetic",
    "trae",
    "vercel-ai-gateway",
    "xiaomi-mimo",
    "zed",
    "zcode",
];

/// Query for `GET /api/providers/client` (already
/// URL-decoded; empty means the Go defaults).
pub struct ClientQuery<'a> {
    pub provider: &'a str,
    pub account_status: &'a str,
    pub sort: &'a str,
    pub page: &'a str,
    pub page_size: &'a str,
}

/// `GET /api/providers/client` over the synthetic
/// connections. Adaptation: both keyless lanes count as
/// usage-eligible (Go's eligibility list has neither, but
/// they are the only connections this router has, and the
/// quota tab should show them). Filters, sort, pagination
/// clamp and totals otherwise port the Go handler.
#[must_use]
pub fn providers_client_view(
    zen_ids: &[String],
    kilo_ids: &[String],
    query: &ClientQuery<'_>,
    now_ms: i64,
) -> Value {
    providers_client_view_state(&Map::new(), zen_ids, kilo_ids, query, now_ms)
}

/// [`providers_client_view`] with operator state applied.
#[must_use]
pub fn providers_client_view_state(
    raw: &Map<String, Value>,
    zen_ids: &[String],
    kilo_ids: &[String],
    query: &ClientQuery<'_>,
    now_ms: i64,
) -> Value {
    let provider_filter = if query.provider.is_empty() {
        "all"
    } else {
        query.provider
    };
    let account_status = if query.account_status.is_empty() {
        "all"
    } else {
        query.account_status
    };
    let page = parse_positive_int_query(query.page, 1);
    let page_size = parse_positive_int_query(query.page_size, 20).min(500);

    let eligible = synthetic_connections_state(raw, zen_ids, kilo_ids);
    let mut provider_options: Vec<String> = eligible.iter().map(|c| c.provider.clone()).collect();
    provider_options.sort();
    provider_options.dedup();
    let provider_filtered: Vec<&ConnectionInput> = eligible
        .iter()
        .filter(|c| provider_filter == "all" || c.provider == provider_filter)
        .collect();
    let mut account_filtered: Vec<&ConnectionInput> = provider_filtered
        .iter()
        .copied()
        .filter(|conn| {
            let sanitized = sanitize_connection(conn, now_ms);
            match account_status {
                "active" => sanitized["isEffectivelyActive"] == json!(true),
                "inactive" => sanitized["isEffectivelyActive"] != json!(true),
                "error" => sanitized["statusVariant"] == json!("error"),
                "cooldown" => conn
                    .data
                    .as_object()
                    .is_some_and(|data| has_active_cooldown(data, now_ms)),
                _ => true,
            }
        })
        .collect();
    // Go ignores sortMode beyond accepting it: grouping is
    // always usage-order, then priority, then name.
    let _ = query.sort;
    account_filtered.sort_by(|a, b| {
        let order = |provider: &str| {
            USAGE_SUPPORTED_PROVIDERS
                .iter()
                .position(|p| *p == provider)
                .unwrap_or(USAGE_SUPPORTED_PROVIDERS.len())
        };
        order(&a.provider)
            .cmp(&order(&b.provider))
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.priority.unwrap_or(0).cmp(&b.priority.unwrap_or(0)))
            .then_with(|| a.name.cmp(&b.name))
    });

    let total = i64::try_from(account_filtered.len()).unwrap_or(i64::MAX);
    let total_pages = if total > 0 {
        (total + page_size - 1) / page_size
    } else {
        1
    };
    let current_page = page.min(total_pages);
    let start = usize::try_from((current_page - 1) * page_size).unwrap_or(usize::MAX);
    let end = usize::try_from(current_page * page_size).unwrap_or(usize::MAX);
    let connections: Vec<Value> = account_filtered
        .iter()
        .skip(start.min(account_filtered.len()))
        .take(end.saturating_sub(start))
        .map(|conn| sanitize_connection(conn, now_ms))
        .collect();
    json!({
        "connections": connections,
        "providerOptions": provider_options,
        "pagination": {
            "page": current_page,
            "pageSize": page_size,
            "total": total,
            "totalPages": total_pages,
        },
        "totals": {
            "eligibleConnections": eligible.len(),
            "providerFilteredConnections": provider_filtered.len(),
        },
    })
}

// ---------- combos ----------

/// `GET /api/combos`: bare array; `models` is a JSON string
/// (the Go row shape), strategy resolves raw
/// `comboStrategies[name].strategy` over raw `comboStrategy`
/// over `"fallback"`. kind/customPrompt/matchRules come
/// from raw `comboMeta` (writes unit). Timestamps empty — the
/// config file records none.
pub fn combos_view(combos: &[Combo], raw: &Map<String, Value>) -> Value {
    let global_strategy = raw
        .get("comboStrategy")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    Value::Array(
        combos
            .iter()
            .map(|combo| {
                let strategy = raw
                    .get("comboStrategies")
                    .and_then(Value::as_object)
                    .and_then(|strategies| strategies.get(&combo.name))
                    .and_then(Value::as_object)
                    .and_then(|entry| entry.get("strategy"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or(global_strategy)
                    .unwrap_or("fallback");
                let meta = raw
                    .get("comboMeta")
                    .and_then(Value::as_object)
                    .and_then(|all| all.get(&combo.name))
                    .and_then(Value::as_object);
                let mut row = json!({
                    "id": combo.name,
                    "name": combo.name,
                    "models": Value::Array(
                        combo.models.iter().map(|m| json!(m)).collect::<Vec<_>>(),
                    )
                    .to_string(),
                    "strategy": strategy,
                    "createdAt": "",
                    "updatedAt": "",
                });
                if let Some(meta) = meta {
                    for key in ["kind", "customPrompt", "matchRules", "fallbackStatusCodes"] {
                        if let Some(value) = meta.get(key) {
                            row[key] = value.clone();
                        }
                    }
                }
                row
            })
            .collect(),
    )
}
