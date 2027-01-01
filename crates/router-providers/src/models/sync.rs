//! Provider-direct model sync: each enabled provider's own
//! `/models` listing is the availability source (Jayden U2).
//! Synced lists replace the written static defaults; a free
//! lane lists FREE models only, filtered from the provider's
//! own listing metadata — never paid ids:
//!
//! - Zen (`opencode`): listing `cost.text` input/output price
//!   both zero, else (no price evidence) the `-free` id
//!   suffix. `big-pickle` carries zero prices in the listing.
//! - Kilo (`kilocode`): explicit `isFree`, else zero
//!   prompt+completion pricing, else the `:free` suffix;
//!   `kilo-auto/free` always. Operator-listed extra ids keep
//!   their recorded paid gating (explicit request only).
//! - Generic OpenAI-shaped listings (local/custom, when such
//!   a lane exists): `data[].id`; no free/paid metadata is
//!   invented for them.
//!
//! models.dev is never consulted here: it stays a
//! pricing/capabilities overlay in the server's catalog sync.
//! This module is pure (parse + state transitions); HTTP and
//! cache persistence live in the server.

use router_core::convert::saturating_int64;
use router_translator::value::{Value, js_number, js_opt_prop};

use crate::kilo::classify_catalog;
use crate::zen::catalog::{ModelDef, classify, zen_seed_models};
use crate::{KILO_BASE_URL, ZEN_LISTING_BASE_URL, endpoint};

/// Canonical lane ids that sync provider-direct.
pub const LANES: [&str; 2] = ["opencode", "kilocode"];

/// Model `source` spelling for a canonical lane.
#[must_use]
pub fn lane_source(lane: &str) -> Option<&'static str> {
    match lane {
        "opencode" => Some("zen"),
        "kilocode" => Some("kilo"),
        _ => None,
    }
}

/// The provider's own models endpoint, derived from the
/// registry `base_url` via [`endpoint`] — the one URL builder.
#[must_use]
pub fn models_url(lane: &str) -> Option<String> {
    match lane {
        "opencode" => Some(endpoint(ZEN_LISTING_BASE_URL, "models")),
        "kilocode" => Some(endpoint(KILO_BASE_URL, "models")),
        _ => None,
    }
}

/// Written static fallback for a lane, served only before the
/// first successful sync and labeled `static`. Free-only by
/// construction: the Zen seed list is the free lane's seeds;
/// Kilo has no written list (empty until first sync).
#[must_use]
pub fn static_fallback(lane: &str) -> Vec<ModelDef> {
    match lane {
        "opencode" => zen_seed_models(),
        _ => Vec::new(),
    }
}

/// Parse a Zen listing body provider-direct: free chat models
/// from listing metadata alone (no models.dev index merge;
/// caps come from listing fields, seed defaults for known
/// ids, generic defaults otherwise).
///
/// # Errors
/// Named failure: non-2xx status, malformed JSON, or no free
/// chat models in the listing.
pub fn parse_zen_listing(status: i64, body: &str) -> Result<Vec<ModelDef>, String> {
    if !(200..=299).contains(&status) {
        return Err(format!("zen models listing HTTP {status}"));
    }
    let listing =
        Value::parse(body).map_err(|_| "zen models listing malformed JSON".to_string())?;
    classify(&listing, &Value::Undefined)
        .ok_or_else(|| "zen models listing has no free chat models".to_string())
}

/// Parse a Kilo listing body provider-direct: free chat
/// models from listing metadata (`isFree` / zero pricing /
/// `:free`), plus operator extra ids with recorded gating.
///
/// # Errors
/// Named failure: non-2xx status, malformed JSON, or no free
/// chat models in the listing.
pub fn parse_kilo_listing(
    status: i64,
    body: &str,
    extra_ids: &[String],
) -> Result<Vec<ModelDef>, String> {
    if !(200..=299).contains(&status) {
        return Err(format!("kilo models listing HTTP {status}"));
    }
    if Value::parse(body).is_err() {
        return Err("kilo models listing malformed JSON".to_string());
    }
    classify_catalog(status, body, extra_ids)
        .ok_or_else(|| "kilo models listing has no free chat models".to_string())
}

/// Declared media kind of one generic listing entry
/// (M2/M3): an explicit `kind`/`type` of `image`,
/// `embedding` or `tts`, else image/audio in the output
/// modalities
/// (`modalities.output` / `OpenRouter`
/// `architecture.output_modalities`). Undeclared stays
/// empty — no metadata invented.
fn listing_kind(entry: &Value) -> String {
    for key in ["kind", "type"] {
        let declared = js_opt_prop(entry, key);
        if matches!(
            declared.text_or_empty(),
            "image" | "embedding" | "tts" | "stt"
        ) {
            return declared.text_or_empty().to_string();
        }
    }
    let outputs = [
        js_opt_prop(&js_opt_prop(entry, "modalities"), "output"),
        js_opt_prop(&js_opt_prop(entry, "architecture"), "output_modalities"),
    ];
    for output in &outputs {
        if let Value::Array(items) = output {
            if items
                .iter()
                .any(|item| item.text_or_empty().starts_with("image"))
            {
                return "image".to_string();
            }
            if items
                .iter()
                .any(|item| item.text_or_empty().starts_with("audio"))
            {
                return "tts".to_string();
            }
        }
    }
    String::new()
}

/// Free evidence in one generic listing entry: the `:free`
/// id suffix, an explicit `isFree`, or zero prompt+completion
/// pricing (`pricing` strings/numbers, or Zen-shaped
/// `cost.text` prices). No evidence = paid; metadata is
/// never invented beyond what the listing itself states.
#[must_use]
pub fn listing_is_free(entry: &Value, id: &str) -> bool {
    if id.ends_with(":free") {
        return true;
    }
    match js_opt_prop(entry, "isFree") {
        Value::Bool(true) => return true,
        Value::Bool(false) => return false,
        _ => {}
    }
    let zero = |value: &Value| match value {
        Value::Number(n) | Value::String(n) => {
            n.trim().parse::<f64>().is_ok_and(|parsed| parsed == 0.0)
        }
        _ => false,
    };
    let pricing = js_opt_prop(entry, "pricing");
    if zero(&js_opt_prop(&pricing, "prompt")) && zero(&js_opt_prop(&pricing, "completion")) {
        return true;
    }
    let text = js_opt_prop(&js_opt_prop(entry, "cost"), "text");
    zero(&js_opt_prop(&js_opt_prop(&text, "input"), "price"))
        && zero(&js_opt_prop(&js_opt_prop(&text, "output"), "price"))
}

/// Thinking/reasoning evidence in one generic listing
/// entry (Harry: `TokenHarbor` sync works, thinking not
/// detected — generic rows never set `reasoning`).
/// Explicit listing fields first, then conservative
/// id/name heuristics for known thinking families.
#[must_use]
pub fn listing_reasoning(entry: &Value, id: &str, name: &str) -> bool {
    let flag = |v: &Value| matches!(v, Value::Bool(true));
    for key in [
        "reasoning",
        "thinking",
        "supports_reasoning",
        "supportsReasoning",
        "supports_thinking",
        "supportsThinking",
        "thinkingEffortSupported",
    ] {
        if flag(&js_opt_prop(entry, key)) {
            return true;
        }
    }
    for parent in ["capabilities", "caps", "features"] {
        let caps = js_opt_prop(entry, parent);
        for key in ["reasoning", "thinking"] {
            if flag(&js_opt_prop(&caps, key)) {
                return true;
            }
        }
        if let Value::Array(items) = &caps
            && items.iter().any(|item| {
                matches!(
                    item.text_or_empty(),
                    "reasoning" | "thinking" | "reasoning_effort"
                )
            })
        {
            return true;
        }
    }
    // `reasoning: {supported_efforts: [...]}` object shape.
    let reasoning_node = js_opt_prop(entry, "reasoning");
    if matches!(reasoning_node, Value::Object(_))
        && (matches!(
            js_opt_prop(&reasoning_node, "supported_efforts"),
            Value::Array(_)
        ) || flag(&js_opt_prop(&reasoning_node, "supported")))
    {
        return true;
    }
    for key in ["supported_parameters", "supportedParameters"] {
        if let Value::Array(items) = js_opt_prop(entry, key)
            && items.iter().any(|item| {
                matches!(
                    item.text_or_empty(),
                    "reasoning" | "reasoning_effort" | "include_reasoning" | "thinking"
                )
            })
        {
            return true;
        }
    }
    let hay = format!("{} {}", id.to_ascii_lowercase(), name.to_ascii_lowercase());
    if hay.contains("thinking") || hay.contains("reasoning") || hay.contains("qwq") {
        return true;
    }
    let bare = id
        .rsplit('/')
        .next()
        .unwrap_or(id)
        .trim_end_matches(":free")
        .to_ascii_lowercase();
    [
        "o1",
        "o3",
        "o4",
        "deepseek-r",
        "gpt-5",
        "claude-opus-4",
        "claude-sonnet-4",
    ]
    .iter()
    .any(|prefix| bare.starts_with(prefix))
        || bare.contains("-r1")
        || (bare.contains("gemini")
            && (bare.contains("pro")
                || bare.starts_with("gemini-2.5")
                || bare.starts_with("gemini-3")))
        || bare.starts_with("gpt-oss")
        || bare.starts_with("glm-5")
        || bare.starts_with("qwen3")
        || bare.starts_with("qwen4")
        || bare.starts_with("kimi-k")
        || bare.starts_with("deepseek")
        || bare.starts_with("minimax-m2")
}

/// Vision evidence: explicit flags, else Gemini chat
/// families are multimodal (embedding/imagen/veo/tts/aqa
/// are not) — the OpenAI-compat listing carries no
/// modality fields (Harry: Gemini vision not detected).
fn listing_vision(entry: &Value, id: &str) -> bool {
    let bare = id.rsplit('/').next().unwrap_or(id).to_ascii_lowercase();
    ["vision", "supports_vision", "supportsVision"]
        .iter()
        .any(|key| matches!(js_opt_prop(entry, key), Value::Bool(true)))
        || (bare.starts_with("gemini-")
            && !bare.contains("embedding")
            && !bare.contains("imagen")
            && !bare.contains("veo")
            && !bare.contains("tts")
            && !bare.contains("aqa"))
        || bare.contains("vision")
        || bare.starts_with("llama-4-scout")
        || bare.starts_with("gemma-3")
        || bare.starts_with("gemma-4")
        || bare.starts_with("deepseek-v4.1-flash")
        || bare.starts_with("qwen3.5")
        || bare.starts_with("qwen4-35b")
        || bare.starts_with("qwen-sea-lion")
        || bare.starts_with("mistral-small-3.1")
        || matches!(bare.as_str(), "glm-5.4" | "glm-5.3-flash")
}

/// Per-model reasoning effort levels from listing shapes:
/// `reasoning.supported_efforts`, `supported_efforts`, or
/// `reasoning_efforts` string arrays. Empty = generic ladder.
/// Adaption's listing carries no effort field; its docs/plugin
/// declare exact levels for these ids, so recognition fills
/// them instead of inventing the generic ladder.
fn listing_efforts(entry: &Value, id: &str) -> Vec<String> {
    let reasoning_node = js_opt_prop(entry, "reasoning");
    for node in [
        js_opt_prop(&reasoning_node, "supported_efforts"),
        js_opt_prop(entry, "supported_efforts"),
        js_opt_prop(entry, "reasoning_efforts"),
        js_opt_prop(entry, "thinking_levels"),
        js_opt_prop(entry, "thinkingLevels"),
        js_opt_prop(entry, "efforts"),
        js_opt_prop(entry, "supported_reasoning_levels"),
    ] {
        if let Value::Array(items) = node {
            let efforts: Vec<String> = items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .filter(|effort| !effort.is_empty())
                .collect();
            if !efforts.is_empty() {
                return efforts;
            }
        }
    }
    let bare = id
        .rsplit('/')
        .next()
        .unwrap_or(id)
        .trim_end_matches(":free")
        .to_ascii_lowercase();
    let known: &[&str] = if bare.starts_with("deepseek-v4.1-flash") {
        &["low", "high", "max"]
    } else if bare.starts_with("qwen4-35b") {
        &["low", "high", "xhigh"]
    } else if bare == "glm-5.2" {
        &["high", "max"]
    } else if bare == "glm-5.3-flash" {
        &["low", "high", "max"]
    } else {
        &[]
    };
    known.iter().map(|level| (*level).to_string()).collect()
}

/// Tool-call support evidence: explicit flags, a
/// `capabilities` array naming tools, or
/// `supported_parameters` naming `tools`. `None` = unknown
/// (never invented; callers default).
fn listing_tools(entry: &Value) -> Option<bool> {
    for key in ["supports_tools", "supportsTools", "tool_calling", "tools"] {
        if let Some(value) = js_opt_prop(entry, key).as_bool() {
            return Some(value);
        }
    }
    for parent in ["capabilities", "caps", "features"] {
        let caps = js_opt_prop(entry, parent);
        if let Some(value) = js_opt_prop(&caps, "tools").as_bool() {
            return Some(value);
        }
        if let Value::Array(items) = &caps
            && items
                .iter()
                .any(|item| matches!(item.text_or_empty(), "tools" | "tool_calling"))
        {
            return Some(true);
        }
    }
    for key in ["supported_parameters", "supportedParameters"] {
        if let Value::Array(items) = js_opt_prop(entry, key)
            && items
                .iter()
                .any(|item| matches!(item.text_or_empty(), "tools" | "tool_choice"))
        {
            return Some(true);
        }
    }
    None
}

/// Input modalities from listing shapes: top-level /
/// nested `input_modalities`, `architecture.modality`
/// (`text+image->text`), vision heuristics.
fn listing_input(entry: &Value, id: &str) -> Vec<String> {
    let mut input = vec!["text".to_string()];
    if let Value::Array(items) = js_opt_prop(entry, "input_modalities")
        && items
            .iter()
            .any(|item| item.text_or_empty().starts_with("image"))
    {
        input.push("image".to_string());
    }
    // `architecture.modality: "text+image->text"`.
    let modality = js_opt_prop(&js_opt_prop(entry, "architecture"), "modality")
        .text_or_empty()
        .to_string();
    if modality
        .split("->")
        .next()
        .is_some_and(|inputs| inputs.split('+').any(|part| part.trim() == "image"))
        && !input.iter().any(|i| i == "image")
    {
        input.push("image".to_string());
    }
    for parent in ["architecture", "modalities"] {
        let node = js_opt_prop(entry, parent);
        for key in ["input_modalities", "input"] {
            if let Value::Array(items) = js_opt_prop(&node, key)
                && items
                    .iter()
                    .any(|item| item.text_or_empty().starts_with("image"))
                && !input.iter().any(|i| i == "image")
            {
                input.push("image".to_string());
            }
        }
    }
    if listing_vision(entry, id) && !input.iter().any(|i| i == "image") {
        input.push("image".to_string());
    }
    input
}

/// Parse a generic OpenAI-shaped listing (`data[].id`, with
/// `name` / `context_length` when present) for a local or
/// custom lane. No free/paid filtering here (the sync mode
/// decides), but each row's `paid` flag records the
/// listing's own free evidence ([`listing_is_free`]).
///
/// # Errors
/// Named failure: non-2xx status, malformed JSON, or an
/// empty `data` list.
pub fn parse_generic_listing(
    status: i64,
    body: &str,
    source: &str,
) -> Result<Vec<ModelDef>, String> {
    if !(200..=299).contains(&status) {
        return Err(format!("{source} models listing HTTP {status}"));
    }
    let listing =
        Value::parse(body).map_err(|_| format!("{source} models listing malformed JSON"))?;
    let entries = match js_opt_prop(&listing, "data") {
        Value::Array(items) => items,
        _ => Vec::new(),
    };
    let mut models = Vec::new();
    for entry in &entries {
        let id = js_opt_prop(entry, "id").text_or_empty().to_string();
        if id.is_empty() {
            continue;
        }
        // OpenAI listings carry `name`; Anthropic listings
        // carry `display_name` instead.
        let mut name = js_opt_prop(entry, "name").text_or_empty().to_string();
        if name.is_empty() {
            name = js_opt_prop(entry, "display_name")
                .text_or_empty()
                .to_string();
        }
        // Caps from listing fields (Harry: context + max
        // output like bansos, all providers): several
        // spellings across OpenAI/OpenRouter/Anthropic
        // listings; synced overlay fills gaps later.
        let limit = |keys: &[&str]| -> i64 {
            for key in keys {
                let value = saturating_int64(js_number(&js_opt_prop(entry, key)));
                if value > 0 {
                    return value;
                }
            }
            // Nested shapes: `limits{}`, OpenRouter
            // `top_provider{}`, and `limit{context,output}`.
            for parent in ["limits", "top_provider", "limit"] {
                let node = js_opt_prop(entry, parent);
                for key in keys {
                    let value = saturating_int64(js_number(&js_opt_prop(&node, key)));
                    if value > 0 {
                        return value;
                    }
                }
            }
            0
        };
        let declared_context = limit(&[
            "context_length",
            "contextLength",
            "maxContextLength",
            "contextWindow",
            "context_window",
            "max_context_tokens",
            "max_context_length",
            "maxInputTokens",
            "max_input_tokens",
            "inputTokenLimit",
            "context",
            "max_model_len",
        ]);
        // Output cap is listing truth only: a listing that
        // omits it leaves the cap unknown (0) for the synced
        // overlay / manual declaration to fill. Never invent
        // a static per-id cap — Adaption's docs publish
        // context lengths only, and stamping 32,768 on every
        // hosted id made all custom models read "33k out"
        // and clamped declared budgets to a client default
        // the provider never declared (device 2027-01-01).
        let declared_output = limit(&[
            "max_output_tokens",
            "maxOutputTokens",
            "max_completion_tokens",
            "max_tokens",
            "maxOutput",
            "max_output",
            "outputTokenLimit",
            "output",
        ]);
        // A whole-window output (output >= declared context)
        // is the context restated, not an output cap:
        // Adaption docs publish context only, yet listings
        // echo it as max_output/max_tokens and every row read
        // ctx=out (1M/1M, 256k/256k). Unknown (0), ctx-only.
        let max_tokens = if declared_context > 0 && declared_output >= declared_context {
            0
        } else {
            declared_output
        };
        // Context is listing truth only: an output-only
        // listing leaves context unknown (0). Inventing
        // context = output baked ctx=out into synced rows.
        let context = declared_context;
        let input = listing_input(entry, &id);
        let paid = !listing_is_free(entry, &id);
        let efforts = listing_efforts(entry, &id);
        let reasoning = listing_reasoning(entry, &id, &name) || !efforts.is_empty();
        models.push(ModelDef {
            paid,
            reasoning,
            supports_tools: listing_tools(entry),
            efforts: efforts.clone(),
            compat: crate::zen::catalog::Compatibility {
                supports_reasoning_effort: reasoning,
                ..crate::zen::catalog::Compatibility::default()
            },
            name: if name.is_empty() { id.clone() } else { name },
            kind: listing_kind(entry),
            id,
            source: source.to_string(),
            context_window: context.max(0),
            max_tokens: max_tokens.max(0),
            input,
            ..ModelDef::default()
        });
    }
    if models.is_empty() {
        return Err(format!("{source} models listing is empty"));
    }
    Ok(models)
}

/// Curated Cloudflare Workers AI text models the
/// free daily Neuron allocation is spent on: sync
/// intersects the live `models/search` listing with
/// this allowlist, so platform-catalogue rows that
/// are deprecated, licence-gated, non-chat or simply
/// not curated never publish. A name Cloudflare
/// retires drops out at the next sync (intersection,
/// not a static list served blind).
pub const CLOUDFLARE_FREE_ALLOWLIST: [&str; 12] = [
    "@cf/meta/llama-3.3-70b-instruct-fp8-fast",
    "@cf/meta/llama-3.1-8b-instruct-fast",
    "@cf/meta/llama-3.1-8b-instruct-fp8",
    "@cf/meta/llama-4-scout-17b-16e-instruct",
    "@cf/meta/llama-3.2-3b-instruct",
    "@cf/meta/llama-3.2-1b-instruct",
    "@cf/openai/gpt-oss-120b",
    "@cf/openai/gpt-oss-20b",
    "@cf/qwen/qwen2.5-coder-32b-instruct",
    "@cf/deepseek-ai/deepseek-r1-distill-qwen-32b",
    "@cf/mistralai/mistral-small-3.1-24b-instruct",
    "@cf/google/gemma-3-12b-it",
];

/// Parse one page of Cloudflare's official
/// `GET …/ai/models/search` listing
/// (`{result: [{name, task: {name}, properties:
/// [{property_id, value}]}], result_info:
/// {total_pages}}`): Text Generation rows only.
/// Rows in [`CLOUDFLARE_FREE_ALLOWLIST`] are
/// `paid = false` (curated free allocation); every
/// other Text Generation row publishes `paid = true`
/// so the sync free/all toggle decides, not the parser,
/// context from the `context_window` property when
/// the listing carries it. Returns the page's models
/// plus the listing's total page count for the
/// caller's bounded pagination.
///
/// # Errors
/// Named failure: non-2xx status or malformed JSON.
/// An empty intersection is not an error here (a
/// later page may carry the curated rows); the
/// caller judges the aggregated list.
pub fn parse_cloudflare_search(
    status: i64,
    body: &str,
) -> Result<(Vec<ModelDef>, Option<i64>), String> {
    if !(200..=299).contains(&status) {
        return Err(format!("cf models listing HTTP {status}"));
    }
    let listing = Value::parse(body).map_err(|_| "cf models listing malformed JSON".to_string())?;
    let total_pages = {
        let pages = saturating_int64(js_number(&js_opt_prop(
            &js_opt_prop(&listing, "result_info"),
            "total_pages",
        )));
        (pages > 0).then_some(pages)
    };
    let entries = match js_opt_prop(&listing, "result") {
        Value::Array(items) => items,
        _ => Vec::new(),
    };
    let mut models = Vec::new();
    for entry in &entries {
        let name = js_opt_prop(entry, "name").text_or_empty().to_string();
        if name.is_empty() {
            continue;
        }
        let paid = !CLOUDFLARE_FREE_ALLOWLIST.contains(&name.as_str());
        let task = js_opt_prop(&js_opt_prop(entry, "task"), "name")
            .text_or_empty()
            .to_string();
        if !task.is_empty() && task != "Text Generation" {
            continue;
        }
        let mut context = 0i64;
        if let Value::Array(properties) = js_opt_prop(entry, "properties") {
            for property in &properties {
                if js_opt_prop(property, "property_id").text_or_empty() == "context_window" {
                    let raw = js_opt_prop(property, "value");
                    context = saturating_int64(js_number(&raw));
                    if context <= 0 {
                        context = raw
                            .text_or_empty()
                            .trim()
                            .parse::<i64>()
                            .unwrap_or_default()
                            .max(0);
                    }
                }
            }
        }
        let mut input = vec!["text".to_string()];
        if listing_vision(entry, &name) {
            input.push("image".to_string());
        }
        models.push(ModelDef {
            paid,
            reasoning: listing_reasoning(entry, &name, &name),
            name: name.clone(),
            id: name,
            source: "cf".to_string(),
            context_window: context.max(0),
            input,
            ..ModelDef::default()
        });
    }
    Ok((models, total_pages))
}

/// Merge Google native `GET /v1beta/models` details
/// (`inputTokenLimit`/`outputTokenLimit`/`displayName`)
/// into OpenAI-compat rows, which carry ids only. Native
/// rows absent from the compat list are ignored; compat
/// rows without a native twin keep listing caps.
pub fn merge_gemini_native_details(models: &mut [ModelDef], native_body: &str) {
    let Ok(listing) = Value::parse(native_body) else {
        return;
    };
    let Value::Array(entries) = js_opt_prop(&listing, "models") else {
        return;
    };
    for entry in &entries {
        let name = js_opt_prop(entry, "name").text_or_empty().to_string();
        let bare = name.rsplit('/').next().unwrap_or(&name);
        if bare.is_empty() {
            continue;
        }
        let Some(model) = models
            .iter_mut()
            .find(|m| m.id == bare || m.id.rsplit('/').next() == Some(bare))
        else {
            continue;
        };
        let context = saturating_int64(js_number(&js_opt_prop(entry, "inputTokenLimit")));
        if context > 0 {
            model.context_window = context;
        }
        let output = saturating_int64(js_number(&js_opt_prop(entry, "outputTokenLimit")));
        if output > 0 {
            model.max_tokens = output;
        }
        let display = js_opt_prop(entry, "displayName")
            .text_or_empty()
            .to_string();
        if !display.is_empty() && (model.name.is_empty() || model.name == model.id) {
            model.name = display;
        }
        if listing_reasoning(entry, bare, &model.name) {
            model.reasoning = true;
        }
        if bare.starts_with("gemini-")
            && !bare.contains("embedding")
            && !model.input.iter().any(|i| i == "image")
        {
            model.input.push("image".to_string());
        }
    }
}

/// Where a lane's currently served list came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvailabilitySource {
    /// Last sync succeeded within the interval.
    Synced,
    /// Last good sync is older than the interval, or the
    /// latest attempt failed; last good list still served.
    Stale,
    /// No successful sync yet: written free-only fallback.
    Static,
    /// Provider switched off: nothing served, never synced.
    Disabled,
}

impl AvailabilitySource {
    /// Stable label for API/doctor/UI.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Synced => "synced",
            Self::Stale => "stale",
            Self::Static => "static",
            Self::Disabled => "disabled",
        }
    }
}

/// One lane's sync state: last good list plus attempt
/// bookkeeping. Persisted by the server as
/// `<data_dir>/provider-models.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncedProvider {
    /// Last successful sync (ms epoch); `None` = never.
    pub synced_at_ms: Option<i64>,
    /// Last good model list (empty until first success).
    pub models: Vec<ModelDef>,
    /// Last failure, named; empty after a success. Never
    /// carries secret material (status/shape only).
    pub error: String,
    /// Last attempt (ms epoch), success or failure.
    pub last_attempt_ms: Option<i64>,
    /// Consecutive failures since the last success; drives
    /// retry backoff.
    pub consecutive_failures: u32,
    /// Last successful sync mode: free-only list (operator
    /// chose "Sync free models only"). Persisted so auto-sync
    /// and on-create sync keep the mode instead of
    /// resurrecting paid ids; an all-models sync clears it.
    pub free_only: bool,
}

impl SyncedProvider {
    /// Record a successful sync: the provider's current list
    /// replaces the previous one wholesale (new ids appear,
    /// removed ids disappear).
    pub fn apply_success(&mut self, models: Vec<ModelDef>, now_ms: i64) {
        self.apply_success_mode(models, now_ms, self.free_only);
    }

    /// Record a successful sync in an explicit mode: the list
    /// replaces wholesale and the mode sticks for later
    /// automatic syncs until the operator syncs the other way.
    pub fn apply_success_mode(&mut self, models: Vec<ModelDef>, now_ms: i64, free_only: bool) {
        self.free_only = free_only;
        self.models = models;
        self.synced_at_ms = Some(now_ms);
        self.last_attempt_ms = Some(now_ms);
        self.error.clear();
        self.consecutive_failures = 0;
    }

    /// Record a failed sync: the last good list keeps serving
    /// (labeled stale), the error is named, backoff grows.
    pub fn apply_failure(&mut self, error: String, now_ms: i64) {
        self.error = error;
        self.last_attempt_ms = Some(now_ms);
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
    }

    /// Whether the served list is stale at `now_ms`: never
    /// synced is `static`, not stale; a failed latest attempt
    /// or an age past the interval is stale.
    #[must_use]
    pub fn is_stale(&self, now_ms: i64, interval_ms: i64) -> bool {
        match self.synced_at_ms {
            None => false,
            Some(at) => !self.error.is_empty() || now_ms.saturating_sub(at) >= interval_ms,
        }
    }

    /// Retry delay after failures: 15m doubling, capped at
    /// the sync interval (and at least the interval when the
    /// interval itself is shorter).
    #[must_use]
    pub fn backoff_ms(&self, interval_ms: i64) -> i64 {
        if self.consecutive_failures == 0 {
            return interval_ms;
        }
        let shift = (self.consecutive_failures - 1).min(6);
        let delay = (15 * 60_000i64) << shift;
        delay.min(interval_ms.max(15 * 60_000))
    }

    /// Whether an automatic sync is due: auto-sync on,
    /// provider enabled, and either never attempted, the
    /// last success aged past the interval, or the failure
    /// backoff elapsed.
    #[must_use]
    pub fn due(&self, now_ms: i64, interval_ms: i64, auto: bool, enabled: bool) -> bool {
        if !auto || !enabled {
            return false;
        }
        match self.last_attempt_ms {
            None => true,
            Some(at) => {
                let wait = if self.consecutive_failures > 0 {
                    self.backoff_ms(interval_ms)
                } else {
                    interval_ms
                };
                now_ms.saturating_sub(at) >= wait
            }
        }
    }

    /// The list to serve for this lane right now, with its
    /// source label. Disabled serves nothing; never-synced
    /// serves the written free-only fallback (`static`);
    /// otherwise the last good synced list (`synced`/`stale`).
    #[must_use]
    pub fn availability(
        &self,
        lane: &str,
        enabled: bool,
        now_ms: i64,
        interval_ms: i64,
    ) -> (Vec<ModelDef>, AvailabilitySource) {
        if !enabled {
            return (Vec::new(), AvailabilitySource::Disabled);
        }
        if self.synced_at_ms.is_none() {
            return (static_fallback(lane), AvailabilitySource::Static);
        }
        let source = if self.is_stale(now_ms, interval_ms) {
            AvailabilitySource::Stale
        } else {
            AvailabilitySource::Synced
        };
        (self.models.clone(), source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;

    fn model(id: &str, source: &str) -> ModelDef {
        ModelDef {
            id: id.to_string(),
            name: id.to_string(),
            source: source.to_string(),
            ..ModelDef::default()
        }
    }

    #[test]
    fn zen_listing_free_only_from_provider_metadata() {
        // Live shape (2026-12-24): zero cost.text prices mark
        // free incl. big-pickle; paid ids carry prices and are
        // excluded; no price evidence falls back to -free.
        let body = r#"{"data":[
            {"id":"big-pickle","type":"chat","name":"Big Pickle",
             "cost":{"text":{"input":{"price":0},"output":{"price":0}}},
             "limit":{"context":200000,"output":32000},
             "modalities":{"input":["text"]}},
            {"id":"claude-fable-5","type":"chat",
             "cost":{"text":{"input":{"price":10},"output":{"price":50}}}},
            {"id":"new-free","type":"chat"},
            {"id":"paid-no-evidence","type":"chat"},
            {"id":"embed-free","type":"embedding",
             "cost":{"text":{"input":{"price":0},"output":{"price":0}}}}
        ]}"#;
        let models = parse_zen_listing(200, body).expect("zen parse");
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["big-pickle", "new-free"]);
        assert!(models.iter().all(|m| !m.paid && m.source == "zen"));
        assert_eq!(models[0].context_window, 200_000);
        assert!(parse_zen_listing(503, body).unwrap_err().contains("503"));
        assert!(parse_zen_listing(200, "nope").is_err());
        assert!(parse_zen_listing(200, r#"{"data":[]}"#).is_err());
    }

    #[test]
    fn kilo_listing_free_only_from_provider_metadata() {
        let body = r#"{"data":[
            {"id":"kilo-auto/free","isFree":true,
             "architecture":{"input_modalities":["text"],
             "output_modalities":["text"]},"context_length":256000},
            {"id":"vendor/model:free",
             "pricing":{"prompt":"0","completion":"0"},
             "architecture":{"output_modalities":["text"]}},
            {"id":"vendor/model",
             "pricing":{"prompt":"0.001","completion":"0.002"},
             "architecture":{"output_modalities":["text"]}},
            {"id":"vendor/paid","isFree":false,
             "pricing":{"prompt":"0","completion":"0"},
             "architecture":{"output_modalities":["text"]}}
        ]}"#;
        let models = parse_kilo_listing(200, body, &[]).expect("kilo parse");
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["kilo-auto/free", "vendor/model:free"]);
        assert!(models.iter().all(|m| !m.paid && m.source == "kilo"));
        assert!(parse_kilo_listing(500, body, &[]).is_err());
        assert!(parse_kilo_listing(200, "nope", &[]).is_err());
    }

    #[test]
    fn generic_listing_shape() {
        let body = r#"{"data":[{"id":"local-a","name":"Local A",
            "context_length":8192},{"id":"claude-x","display_name":"Claude X"},
            {"id":""},{"name":"no id"}]}"#;
        let models = parse_generic_listing(200, body, "local").expect("generic");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].name, "Local A");
        assert_eq!(models[0].context_window, 8192);
        let body = r#"{"data":[{"id":"caps-x","context_length":262144,
            "max_completion_tokens":65536,
            "architecture":{"input_modalities":["text","image"]}}]}"#;
        let caps = parse_generic_listing(200, body, "tokenharbor").expect("caps");
        assert_eq!(caps[0].context_window, 262_144);
        assert_eq!(caps[0].max_tokens, 65_536);
        assert!(caps[0].input.iter().any(|i| i == "image"));
        assert_eq!(models[1].name, "Claude X", "anthropic display_name");
        assert!(parse_generic_listing(200, r#"{"data":[]}"#, "local").is_err());
        let body = r#"{"data":[{"id":"img-1","kind":"image"},
            {"id":"img-2","architecture":{"output_modalities":["image","text"]}},
            {"id":"tts-1","kind":"tts"},
            {"id":"tts-2","modalities":{"output":["audio"]}},
            {"id":"stt-1","kind":"stt"},
            {"id":"chat-1","modalities":{"output":["text"]}}]}"#;
        let models = parse_generic_listing(200, body, "local").expect("kinds");
        let kinds: Vec<&str> = models.iter().map(|m| m.kind.as_str()).collect();
        assert_eq!(kinds, ["image", "image", "tts", "tts", "stt", ""]);
    }

    #[test]
    fn adaption_listing_exact_caps_recognition() {
        // Adaption hosted listing shape (plugin source):
        // max_input_tokens is the context window,
        // max_output_tokens the output cap when present;
        // no modality or effort fields. Recognition fills
        // vision, reasoning, effort levels per model; the
        // output cap is never invented.
        let body = r#"{"data":[
            {"id":"glm-5.2","display_name":"GLM 5.2",
             "max_input_tokens":786432,"max_output_tokens":32768},
            {"id":"deepseek-v4.1-flash-1017",
             "max_input_tokens":1048576,"max_output_tokens":32768},
            {"id":"gemma-4-31b-it",
             "max_input_tokens":256000,"max_output_tokens":32768},
            {"id":"glm-5.3-flash",
             "max_input_tokens":1048576,"max_output_tokens":32768},
            {"id":"qwen4-35b-a3b",
             "max_input_tokens":1048576,"max_output_tokens":32768},
            {"id":"output-only","max_output_tokens":786432},
            {"id":"qwen3.5-397b","max_input_tokens":131072},
            {"id":"nemotron-SEA-LION-v4.8-120b-a12b",
             "max_input_tokens":262144}
        ]}"#;
        let models = parse_generic_listing(200, body, "adaptionlabs-ai").expect("adaption");
        let by_id = |id: &str| models.iter().find(|m| m.id == id).expect(id);
        let glm = by_id("glm-5.2");
        assert_eq!((glm.context_window, glm.max_tokens), (786_432, 32_768));
        assert!(glm.reasoning && !glm.input.iter().any(|i| i == "image"));
        assert_eq!(glm.efforts, ["high", "max"]);
        let deepseek = by_id("deepseek-v4.1-flash-1017");
        assert_eq!(
            (deepseek.context_window, deepseek.max_tokens),
            (1_048_576, 32_768)
        );
        assert!(deepseek.reasoning && deepseek.input.iter().any(|i| i == "image"));
        assert_eq!(deepseek.efforts, ["low", "high", "max"]);
        let gemma = by_id("gemma-4-31b-it");
        assert_eq!((gemma.context_window, gemma.max_tokens), (256_000, 32_768));
        assert!(!gemma.reasoning && gemma.input.iter().any(|i| i == "image"));
        let flash = by_id("glm-5.3-flash");
        assert!(flash.reasoning && flash.input.iter().any(|i| i == "image"));
        assert_eq!(flash.efforts, ["low", "high", "max"]);
        let qwen = by_id("qwen4-35b-a3b");
        assert!(qwen.reasoning && qwen.input.iter().any(|i| i == "image"));
        assert_eq!(qwen.efforts, ["low", "high", "xhigh"]);
        // Output without context: context stays unknown (0),
        // never invented as ctx=out (device bug).
        let output_only = by_id("output-only");
        assert_eq!(
            (output_only.context_window, output_only.max_tokens),
            (0, 786_432)
        );
        // Listing omitting output (Adaption docs publish
        // context only) leaves the cap unknown — no static
        // 32,768 stamp (device: all custom models "33k out").
        let qwen35 = by_id("qwen3.5-397b");
        assert_eq!((qwen35.context_window, qwen35.max_tokens), (131_072, 0));
        let nemotron = by_id("nemotron-SEA-LION-v4.8-120b-a12b");
        assert_eq!((nemotron.context_window, nemotron.max_tokens), (262_144, 0));
        // Same bare id on another custom provider: its own
        // listing output stands, omitted stays unknown.
        let other = parse_generic_listing(
            200,
            r#"{"data":[
                {"id":"glm-5.2","max_input_tokens":786432,
                 "max_output_tokens":65536},
                {"id":"deepseek-v4.1-flash-1017",
                 "max_input_tokens":1048576}
            ]}"#,
            "some-custom",
        )
        .expect("other custom");
        assert_eq!(other[0].max_tokens, 65_536);
        assert_eq!(other[1].max_tokens, 0);
        // Whole-window output declaration (device screenshot
        // 2027-01-01: 1M ctx · 1M out, 256k · 256k): a
        // listing restating its context as max output /
        // max_tokens declares no output cap — Adaption docs
        // publish context only. Unknown, never ctx=out.
        let whole = parse_generic_listing(
            200,
            r#"{"data":[
                {"id":"glm-5.2","max_input_tokens":786432,
                 "max_output_tokens":786432},
                {"id":"gemma-4-31b-it","context_length":256000,
                 "max_tokens":256000},
                {"id":"deepseek-v4.1-flash-1017",
                 "max_input_tokens":1048576,
                 "limit":{"context":1048576,"output":1048576}}
            ]}"#,
            "adaptionlabs-ai",
        )
        .expect("whole window");
        for model in &whole {
            assert!(model.context_window > 0, "{}", model.id);
            assert_eq!(model.max_tokens, 0, "{}", model.id);
        }
    }

    #[test]
    fn gemini_compat_plus_native_details_caps() {
        // Compat listing: ids only. Native merge supplies
        // limits; heuristics supply thinking/vision.
        let body = r#"{"data":[{"id":"models/gemini-2.5-flash"},
            {"id":"models/text-embedding-004"}]}"#;
        let mut models = parse_generic_listing(200, body, "gemini").expect("gemini");
        assert!(models[0].reasoning);
        assert!(models[0].input.iter().any(|i| i == "image"));
        merge_gemini_native_details(
            &mut models,
            r#"{"models":[{"name":"models/gemini-2.5-flash",
                "displayName":"Gemini 2.5 Flash",
                "inputTokenLimit":1048576,"outputTokenLimit":65536}]}"#,
        );
        assert_eq!(models[0].context_window, 1_048_576);
        assert_eq!(models[0].max_tokens, 65_536);
        assert_eq!(models[0].name, "Gemini 2.5 Flash");
    }

    #[test]
    fn generic_listing_paid_flag_from_free_evidence() {
        // TokenHarbor shape: `:free` ids are free, plain ids
        // paid; zero pricing / isFree also count, paid pricing
        // and isFree:false do not.
        let body = r#"{"data":[
            {"id":"deepseek-v4.1-flash:free"},
            {"id":"mimo-v2.6-flash:free"},
            {"id":"claude-opus-5.5"},
            {"id":"zero-priced","pricing":{"prompt":"0","completion":"0"}},
            {"id":"flagged","isFree":true},
            {"id":"priced","pricing":{"prompt":"0.001","completion":"0"}},
            {"id":"not-free","isFree":false,
             "pricing":{"prompt":"0","completion":"0"}}
        ]}"#;
        let models = parse_generic_listing(200, body, "tokenharbor").expect("generic");
        let free: Vec<&str> = models
            .iter()
            .filter(|m| !m.paid)
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(
            free,
            [
                "deepseek-v4.1-flash:free",
                "mimo-v2.6-flash:free",
                "zero-priced",
                "flagged"
            ]
        );
        assert_eq!(models.iter().filter(|m| m.paid).count(), 3);
    }

    #[test]
    fn generic_listing_reasoning_detection() {
        // Harry: TokenHarbor thinking not detected.
        let body = r#"{"data":[
            {"id":"plain-chat"},
            {"id":"flagged","reasoning":true},
            {"id":"params","supported_parameters":["reasoning_effort"]},
            {"id":"caps-x","capabilities":{"thinking":true}},
            {"id":"vendor/claude-sonnet-4-6"},
            {"id":"deepseek-r2:free"},
            {"id":"gemini-3-pro"},
            {"id":"named","name":"Acme Thinking Max"}
        ]}"#;
        let models = parse_generic_listing(200, body, "tokenharbor").expect("generic");
        let thinking: Vec<&str> = models
            .iter()
            .filter(|m| m.reasoning)
            .map(|m| m.id.as_str())
            .collect();
        assert_eq!(
            thinking,
            [
                "flagged",
                "params",
                "caps-x",
                "vendor/claude-sonnet-4-6",
                "deepseek-r2:free",
                "gemini-3-pro",
                "named"
            ]
        );
    }

    #[test]
    fn cloudflare_search_flags_curated_allowlist_free() {
        // Official models/search shape: result rows +
        // result_info pagination. Curated rows publish
        // free, other Text Generation rows paid (free/all
        // toggle decides), non-text rows never publish.
        let body = r#"{"success":true,"result":[
            {"name":"@cf/meta/llama-3.3-70b-instruct-fp8-fast",
             "task":{"name":"Text Generation"},
             "properties":[{"property_id":"context_window","value":"24000"}]},
            {"name":"@cf/openai/gpt-oss-120b","task":{"name":"Text Generation"},
             "properties":[{"property_id":"context_window","value":128000}]},
            {"name":"@cf/meta/llama-3.2-11b-vision-instruct",
             "task":{"name":"Text Generation"}},
            {"name":"@cf/baai/bge-m3","task":{"name":"Text Embeddings"}},
            {"name":"@cf/google/gemma-3-12b-it","task":{"name":"Image Classification"}}
        ],"result_info":{"page":1,"per_page":100,"total_count":250,"total_pages":3}}"#;
        let (models, total_pages) = parse_cloudflare_search(200, body).expect("cf parse");
        assert_eq!(total_pages, Some(3));
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "@cf/meta/llama-3.3-70b-instruct-fp8-fast",
                "@cf/openai/gpt-oss-120b",
                "@cf/meta/llama-3.2-11b-vision-instruct"
            ]
        );
        assert!(!models[0].paid && !models[1].paid && models[2].paid);
        assert!(models.iter().all(|m| m.source == "cf"));
        assert_eq!(models[0].context_window, 24_000);
        assert_eq!(models[1].context_window, 128_000);
        assert!(models[1].reasoning, "gpt-oss reasoning");
        assert!(
            parse_cloudflare_search(401, body)
                .unwrap_err()
                .contains("401")
        );
        assert!(parse_cloudflare_search(200, "nope").is_err());
        let (empty, _) = parse_cloudflare_search(200, r#"{"result":[]}"#).expect("empty page ok");
        assert_eq!(empty.len(), 0);
    }

    #[test]
    fn ollama_colon_ids_and_caps_survive_generic_listing() {
        let body = r#"{"data":[
            {"id":"qwen3:32b","context_length":262144},
            {"id":"glm-5.3-flash"},
            {"id":"llama3.2-vision:11b"}
        ]}"#;
        let models = parse_generic_listing(200, body, "ollama").expect("ollama");
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["qwen3:32b", "glm-5.3-flash", "llama3.2-vision:11b"]);
        assert!(models[0].reasoning && models[0].context_window == 262_144);
        assert!(models[1].reasoning);
        assert!(
            models[1].input.iter().any(|i| i == "image"),
            "glm flash vision"
        );
        assert!(models[2].input.iter().any(|i| i == "image"));
    }

    #[test]
    fn sync_mode_replaces_and_sticks() {
        let mut state = SyncedProvider::default();
        let all = vec![
            model("a:free", "tokenharbor"),
            model("b", "tokenharbor"),
            model("c:free", "tokenharbor"),
        ];
        state.apply_success_mode(all.clone(), 1_000, false);
        assert_eq!(state.models.len(), 3);
        assert!(!state.free_only);
        // Free-only sync replaces wholesale: paid id gone.
        let free: Vec<ModelDef> = all
            .into_iter()
            .filter(|m| m.id.ends_with(":free"))
            .collect();
        state.apply_success_mode(free, 2_000, true);
        assert_eq!(state.models.len(), 2);
        assert!(state.free_only);
        // A later modeless success keeps the mode; all-sync clears it.
        state.apply_success(state.models.clone(), 3_000);
        assert!(state.free_only);
        state.apply_success_mode(vec![model("b", "tokenharbor")], 4_000, false);
        assert!(!state.free_only);
        assert_eq!(state.models.len(), 1);
    }

    #[test]
    fn static_fallback_is_free_only_and_pre_sync() {
        let zen = static_fallback("opencode");
        assert_ne!(zen.len(), 0);
        assert!(
            zen.iter()
                .all(|m| !m.paid && (m.id.ends_with("-free") || m.id == "big-pickle"))
        );
        assert_eq!(static_fallback("kilocode").len(), 0);
        let fresh = SyncedProvider::default();
        let (models, source) = fresh.availability("opencode", true, 0, 6 * HOUR);
        assert_eq!(source, AvailabilitySource::Static);
        assert_eq!(models.len(), zen.len());
        let (models, source) = fresh.availability("opencode", false, 0, 6 * HOUR);
        assert_eq!(source, AvailabilitySource::Disabled);
        assert_eq!(models.len(), 0);
    }

    #[test]
    fn success_replaces_list_failure_keeps_last_good_stale() {
        let mut state = SyncedProvider::default();
        state.apply_success(vec![model("a-free", "zen"), model("b-free", "zen")], 1_000);
        let (models, source) = state.availability("opencode", true, 2_000, 6 * HOUR);
        assert_eq!(source, AvailabilitySource::Synced);
        assert_eq!(models.len(), 2);
        // Provider drops b-free, adds c-free: wholesale replace.
        state.apply_success(vec![model("a-free", "zen"), model("c-free", "zen")], 3_000);
        let (models, _) = state.availability("opencode", true, 4_000, 6 * HOUR);
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["a-free", "c-free"]);
        // Failure keeps last good, labeled stale with the error.
        state.apply_failure("zen models listing HTTP 503".to_string(), 5_000);
        let (models, source) = state.availability("opencode", true, 6_000, 6 * HOUR);
        assert_eq!(source, AvailabilitySource::Stale);
        assert_eq!(models.len(), 2);
        assert!(state.error.contains("503"));
        // Age past the interval is stale even without an error.
        state.apply_success(models, 10_000);
        assert!(!state.is_stale(10_000 + 6 * HOUR - 1, 6 * HOUR));
        assert!(state.is_stale(10_000 + 6 * HOUR, 6 * HOUR));
    }

    #[test]
    fn due_respects_toggle_enabled_interval_and_backoff() {
        let mut state = SyncedProvider::default();
        assert!(state.due(0, 6 * HOUR, true, true));
        assert!(!state.due(0, 6 * HOUR, false, true), "toggle off: no fetch");
        assert!(!state.due(0, 6 * HOUR, true, false), "disabled: no fetch");
        state.apply_success(vec![model("a-free", "zen")], 1_000);
        assert!(!state.due(1_000 + 6 * HOUR - 1, 6 * HOUR, true, true));
        assert!(state.due(1_000 + 6 * HOUR, 6 * HOUR, true, true));
        state.apply_failure("boom".to_string(), 2_000);
        assert!(!state.due(2_000 + 14 * 60_000, 6 * HOUR, true, true));
        assert!(state.due(2_000 + 15 * 60_000, 6 * HOUR, true, true));
        state.apply_failure("boom".to_string(), 3_000);
        assert_eq!(state.backoff_ms(6 * HOUR), 30 * 60_000);
        for _ in 0..10 {
            state.apply_failure("boom".to_string(), 4_000);
        }
        assert_eq!(state.backoff_ms(6 * HOUR), 6 * HOUR, "backoff capped");
    }

    #[test]
    fn models_url_derives_from_base_url() {
        assert_eq!(
            models_url("opencode").as_deref(),
            Some("https://opencode.ai/zen/v1/models")
        );
        assert_eq!(
            models_url("kilocode").as_deref(),
            Some("https://ai-gateway.kilo.ai/api/v1/models")
        );
        assert_eq!(models_url("unknown-lane"), None);
    }
    #[test]
    fn generic_listing_nested_caps_shapes() {
        let body = r#"{"data":[
          {"id":"a","top_provider":{"context_length":200000,"max_completion_tokens":32000},
           "architecture":{"modality":"text+image->text"},
           "reasoning":{"supported_efforts":["low","high"]},"supports_tools":true},
          {"id":"b","limit":{"context":64000,"output":8000},"input_modalities":["text","image"],
           "capabilities":["tools","reasoning"]},
          {"id":"c","max_model_len":131072}
        ]}"#;
        let models = parse_generic_listing(200, body, "mine").expect("parse");
        assert_eq!(models[0].context_window, 200_000);
        assert_eq!(models[0].max_tokens, 32_000);
        assert!(models[0].input.iter().any(|i| i == "image"));
        assert_eq!(models[0].efforts, ["low", "high"]);
        assert_eq!(models[0].supports_tools, Some(true));
        assert!(models[0].compat.supports_reasoning_effort);
        assert_eq!(models[1].context_window, 64_000);
        assert_eq!(models[1].max_tokens, 8000);
        assert!(models[1].reasoning);
        assert_eq!(models[1].supports_tools, Some(true));
        assert_eq!(models[2].context_window, 131_072);
    }

    #[test]
    fn cloudflare_paid_flag_free_allowlist_only() {
        let body = r#"{"result":[
          {"name":"@cf/meta/llama-3.1-8b-instruct-fast","task":{"name":"Text Generation"}},
          {"name":"@cf/paid/big","task":{"name":"Text Generation"}},
          {"name":"@cf/embed","task":{"name":"Text Embeddings"}}
        ],"result_info":{"total_pages":1}}"#;
        let (models, _) = parse_cloudflare_search(200, body).expect("parse");
        assert_eq!(models.len(), 2);
        assert!(!models[0].paid);
        assert!(models[1].paid);
    }

    #[test]
    fn generic_listing_output_only_never_invents_context() {
        // Output-only listing: context unknown (0), never
        // ctx=out baked into the synced row.
        let body = r#"{"data":[
          {"id":"out-only","max_tokens":262144},
          {"id":"camel-ctx","contextLength":786432,"maxOutputTokens":32768},
          {"id":"max-ctx","maxContextLength":524288,"max_tokens":524288}
        ]}"#;
        let models = parse_generic_listing(200, body, "mine").expect("parse");
        assert_eq!(
            (models[0].context_window, models[0].max_tokens),
            (0, 262_144)
        );
        assert_eq!(
            (models[1].context_window, models[1].max_tokens),
            (786_432, 32_768)
        );
        // Whole-window output beside camelCase context heals.
        assert_eq!(
            (models[2].context_window, models[2].max_tokens),
            (524_288, 0)
        );
    }
}
