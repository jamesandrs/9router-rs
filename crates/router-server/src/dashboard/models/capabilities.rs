//! Capability/pricing aggregation + dashboard models list.

use router_core::config_store::Combo;
use router_core::pricing::{
    SyncedModalities, SyncedPricing, UserPricing, build_openrouter_pricing, canonical_provider,
};
use router_providers::zen_catalog::ModelDef;
use serde_json::{Map, Value, json};

use crate::failover::{find_combo, resolve_entry};

use super::config::{
    DEFAULT_CONTEXT_WINDOW, DEFAULT_MAX_OUTPUT, LANES, REASONING_LEVELS, custom_rows, raw_object,
};
use super::inventory::{Published, published};

fn model_vision(model: &ModelDef) -> bool {
    model.input.iter().any(|input| input == "image")
}

fn model_audio(model: &ModelDef) -> bool {
    model.input.iter().any(|input| input == "audio")
}

pub(super) fn thinking_levels(reasoning: bool) -> Vec<&'static str> {
    if reasoning {
        REASONING_LEVELS.to_vec()
    } else {
        Vec::new()
    }
}

/// Capability flags shared by the detail/caps shapes
/// (Go `Capabilities` flag set as bits).
#[derive(Clone, Copy, Default, Debug)]
pub(super) struct CapsFlags(u16);

impl CapsFlags {
    pub(super) const VISION: Self = Self(1 << 0);
    pub(super) const PDF: Self = Self(1 << 1);
    pub(super) const AUDIO_INPUT: Self = Self(1 << 2);
    pub(super) const VIDEO_INPUT: Self = Self(1 << 3);
    pub(super) const SEARCH: Self = Self(1 << 4);
    pub(super) const TOOLS: Self = Self(1 << 5);
    pub(super) const REASONING: Self = Self(1 << 6);
    pub(super) const FREE: Self = Self(1 << 7);
    pub(super) const EMBEDDING: Self = Self(1 << 8);
    pub(super) const IMAGE_OUTPUT: Self = Self(1 << 9);
    pub(super) const AUDIO_OUTPUT: Self = Self(1 << 10);

    pub(super) fn with(self, flag: Self, on: bool) -> Self {
        if on {
            Self(self.0 | flag.0)
        } else {
            Self(self.0 & !flag.0)
        }
    }

    pub(super) fn vision(self) -> bool {
        self.0 & Self::VISION.0 != 0
    }

    pub(super) fn pdf(self) -> bool {
        self.0 & Self::PDF.0 != 0
    }

    pub(super) fn audio_input(self) -> bool {
        self.0 & Self::AUDIO_INPUT.0 != 0
    }

    pub(super) fn video_input(self) -> bool {
        self.0 & Self::VIDEO_INPUT.0 != 0
    }

    pub(super) fn search(self) -> bool {
        self.0 & Self::SEARCH.0 != 0
    }

    pub(super) fn tools(self) -> bool {
        self.0 & Self::TOOLS.0 != 0
    }

    pub(super) fn reasoning(self) -> bool {
        self.0 & Self::REASONING.0 != 0
    }

    pub(super) fn embedding(self) -> bool {
        self.0 & Self::EMBEDDING.0 != 0
    }

    pub(super) fn image_output(self) -> bool {
        self.0 & Self::IMAGE_OUTPUT.0 != 0
    }

    pub(super) fn audio_output(self) -> bool {
        self.0 & Self::AUDIO_OUTPUT.0 != 0
    }

    pub(super) fn free(self) -> bool {
        self.0 & Self::FREE.0 != 0
    }
}

/// Go `CapabilitiesDetail` key set from a catalog row.
fn capabilities_value(flags: CapsFlags, context_window: i64, max_output: i64) -> Value {
    let mut caps = json!({
        "vision": flags.vision(),
        "pdf": flags.pdf(),
        "audioInput": flags.audio_input(),
        "videoInput": flags.video_input(),
        "imageOutput": flags.image_output(),
        "embedding": flags.embedding(),
        "audioOutput": flags.audio_output(),
        "search": flags.search(),
        "tools": flags.tools(),
        "reasoning": flags.reasoning(),
        "jailbreak": false,
        "thinkingFormat": null,
        "thinkingCanDisable": false,
        "thinkingRange": null,
        "thinkingEffortSupported": flags.reasoning(),
    });
    if context_window > 0 {
        caps["contextWindow"] = json!(context_window);
    }
    if max_output > 0 {
        caps["maxOutput"] = json!(max_output);
    }
    caps
}

/// One catalog row's effective caps/limits with the synced
/// catalog overlaid (Go `GetCapabilitiesForModel` step 5 +
/// `GetCapabilitiesDetailForModel` catalog-limits fill):
/// synced modalities only turn vision/pdf/audio/video on,
/// synced limits fill only a side the catalog row leaves
/// unset, then the 128k/4k defaults. Provider keying is
/// the canonical lane provider, so the Zen lane reads
/// models.dev `opencode` rows and the Kilo lane keeps
/// Go's keying gap (kc/kilocode never reach `kilo` rows).
pub(super) fn synced_overlay(model: &ModelDef, synced: &SyncedPricing) -> (CapsFlags, i64, i64) {
    let provider = canonical_provider(&model.source);
    let declared = synced.lookup_modalities(&provider, &model.id);
    let limits = synced.lookup_limits(&provider, &model.id);
    let fill = |own: i64, synced_side: Option<i64>, default: i64| {
        if own > 0 {
            own
        } else if let Some(side) = synced_side.filter(|side| *side > 0) {
            side
        } else {
            default
        }
    };
    let known_context = model
        .context_window
        .max(limits.map_or(0, |l| l.context_window));
    // Known output + unknown context stays unknown (0):
    // the 128k default beside a 262k output read ctx<out
    // and downstream clamps manufactured ctx=out.
    let context = if known_context == 0
        && (model.max_tokens > 0 || limits.is_some_and(|l| l.max_output > 0))
    {
        0
    } else {
        fill(
            model.context_window,
            limits.map(|l| l.context_window),
            DEFAULT_CONTEXT_WINDOW,
        )
    };
    // Known context + unknown output stays unknown (0,
    // ctx-only display): the 4k floor invented an output
    // cap beside a listing that publishes context only
    // (Adaption docs). A synced whole-window output is
    // likewise the context restated, not a cap. Floor
    // only when nothing is known at all.
    // Whole-window guard on the catalog row itself: a baked
    // ctx=out row (cache/manual snapshot) is context
    // restated, not a cap — every surface through this
    // overlay (detected/model/combo/caps) reads ctx-only.
    // A distinct synced output below the window still fills.
    let output =
        if model.max_tokens > 0 && !(known_context > 0 && model.max_tokens >= known_context) {
            model.max_tokens
        } else if let Some(side) = limits.map(|l| l.max_output).filter(|side| {
            // Whole-window only against a KNOWN context
            // (listing or synced), never the 128k default:
            // a distinct synced output stands.
            let known = model
                .context_window
                .max(limits.map_or(0, |l| l.context_window));
            *side > 0 && (known == 0 || *side < known)
        }) {
            side
        } else if model.context_window > 0 || limits.is_some_and(|l| l.context_window > 0) {
            0
        } else {
            DEFAULT_MAX_OUTPUT
        };
    (
        CapsFlags::default()
            .with(
                CapsFlags::VISION,
                model_vision(model) || declared.is_some_and(SyncedModalities::vision),
            )
            .with(CapsFlags::PDF, declared.is_some_and(SyncedModalities::pdf))
            .with(
                CapsFlags::AUDIO_INPUT,
                model_audio(model)
                    || model.kind == "stt"
                    || declared.is_some_and(SyncedModalities::audio_input),
            )
            .with(
                CapsFlags::VIDEO_INPUT,
                declared.is_some_and(SyncedModalities::video_input),
            )
            .with(CapsFlags::TOOLS, model.supports_tools.unwrap_or(true))
            .with(CapsFlags::REASONING, model.reasoning)
            .with(CapsFlags::EMBEDDING, model.kind == "embedding")
            .with(CapsFlags::IMAGE_OUTPUT, model.kind == "image")
            .with(CapsFlags::AUDIO_OUTPUT, model.kind == "tts"),
        context,
        output,
    )
}

/// One resolved caps view: listing -> models.dev overlay
/// -> manual custom row -> per-model override. A valid
/// manual declaration wins over listing/synced; a
/// contradictory imported snapshot (max output above its
/// context window — the edit modal refuses to save that)
/// does not, so the synced listing heals it. Override
/// wins over all.
/// Every surface (caps, /v1/models, inventory, meta)
/// resolves through here so they cannot disagree.
#[derive(Clone, Debug)]
pub struct ResolvedCaps {
    flags: CapsFlags,
    pub context: i64,
    pub output: i64,
    pub efforts: Vec<String>,
}

impl ResolvedCaps {
    #[must_use]
    pub fn vision(&self) -> bool {
        self.flags.vision()
    }
    #[must_use]
    pub fn search(&self) -> bool {
        self.flags.search()
    }
    #[must_use]
    pub fn reasoning(&self) -> bool {
        self.flags.reasoning()
    }
    #[must_use]
    pub fn tools(&self) -> bool {
        self.flags.tools()
    }
    #[must_use]
    pub fn free(&self) -> bool {
        self.flags.free()
    }
    fn set(&mut self, field: &str, value: bool) {
        let flag = match field {
            "vision" => CapsFlags::VISION,
            "search" => CapsFlags::SEARCH,
            "reasoning" => CapsFlags::REASONING,
            "tools" => CapsFlags::TOOLS,
            "free" => CapsFlags::FREE,
            _ => return,
        };
        self.flags = self.flags.with(flag, value);
    }
    fn apply_object(
        &mut self,
        caps: &Map<String, Value>,
        limits: Option<&Map<String, Value>>,
        manual: bool,
    ) {
        for field in ["vision", "search", "reasoning", "tools", "free"] {
            if let Some(value) = caps.get(field).and_then(Value::as_bool) {
                // A manual row's imported caps snapshot only
                // turns flags on (Go mergeDeclaredCaps is
                // additive): a stale `vision: false` baked at
                // import must not erase listing recognition.
                // Tools stays explicit — declaring no tools
                // for an endpoint is a real operator pin.
                if manual && field != "tools" && !value {
                    continue;
                }
                self.set(field, value);
            }
        }
        if let Some(levels) = caps.get("thinkingLevels").and_then(Value::as_array) {
            let levels: Vec<String> = levels
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            // A baked generic ladder is not a declaration:
            // exact listing efforts outrank it.
            let generic =
                levels.iter().map(String::as_str).collect::<Vec<_>>() == REASONING_LEVELS.to_vec();
            if !(levels.is_empty() || (manual && generic && !self.efforts.is_empty())) {
                self.efforts = levels;
            }
        }
        let limits = limits.unwrap_or(caps);
        for (key, slot) in [
            ("contextWindow", &mut self.context),
            ("maxOutput", &mut self.output),
        ] {
            if let Some(value) = limits.get(key).and_then(Value::as_i64).filter(|v| *v > 0) {
                *slot = value;
            }
        }
    }
}

/// Manual-row limits with baked-snapshot healing:
/// contradictory (output above context) pairs skip both
/// sides (listing stands); equal ctx=out and static
/// 32,768-beside-listing-context pairs keep the context
/// and drop only the invented output, so manual-only
/// rows heal ctx-only too. A real pin goes through
/// modelCapsOverrides, which wins over all. Returns
/// (limits, context declared, output declared).
fn manual_limits(row: &Map<String, Value>, model: &ModelDef) -> (Map<String, Value>, bool, bool) {
    let row_context = row
        .get("contextWindow")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    let row_output = row
        .get("maxOutput")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    let contradictory = row_context > 0 && row_output > row_context;
    let baked_equal = row_context > 0 && row_context == row_output;
    // Single-sided maxOutput restating the listing
    // context is the same baked snapshot.
    let baked_single = row_context == 0
        && row_output > 0
        && model.context_window > 0
        && row_output >= model.context_window;
    let baked_static = row_context > 0
        && row_context == model.context_window
        && row_output == 32_768
        && (model.max_tokens == 0
            || (model.context_window > 0 && model.max_tokens >= model.context_window));
    // Baked equal beside a different listing context is a
    // stale snapshot whole: listing context stands. Keep
    // the row context only manual-only / matching listing.
    let stale_equal =
        baked_equal && model.context_window > 0 && row_context != model.context_window;
    let limits = if contradictory || stale_equal || baked_single {
        Map::new()
    } else if baked_equal || baked_static {
        [("contextWindow".to_string(), json!(row_context))]
            .into_iter()
            .collect()
    } else {
        row.clone()
    };
    (
        limits,
        row_context > 0 && !contradictory && !stale_equal,
        row_output > 0 && !contradictory && !baked_equal && !baked_static && !baked_single,
    )
}

/// Per-model override wins over everything.
fn apply_caps_override(
    resolved: &mut ResolvedCaps,
    model: &ModelDef,
    raw: &Map<String, Value>,
    bare: &str,
) {
    // Per-model override wins over everything.
    if let Some(all) = raw_object(raw, "modelCapsOverrides") {
        let canonical = canonical_provider(&model.source);
        let mut spellings = vec![model.source.clone(), canonical];
        spellings.extend(
            model
                .aliases
                .iter()
                .filter_map(|a| a.split('/').next().map(str::to_string)),
        );
        if let Some(nodes) = raw.get("providerNodes").and_then(Value::as_array) {
            spellings.extend(nodes.iter().filter_map(|n| {
                (n.get("prefix").and_then(Value::as_str) == Some(model.source.as_str()))
                    .then(|| n.get("id").and_then(Value::as_str).map(str::to_string))
                    .flatten()
            }));
        }
        for spelling in &spellings {
            let Some(models) = all.get(spelling.as_str()).and_then(Value::as_object) else {
                continue;
            };
            for key in [model.id.as_str(), bare] {
                if let Some(over) = models.get(key).and_then(Value::as_object) {
                    resolved.apply_object(over, None, false);
                }
            }
        }
    }
}

#[must_use]
pub fn resolve_caps(
    model: &ModelDef,
    raw: &Map<String, Value>,
    synced: &SyncedPricing,
) -> ResolvedCaps {
    let (flags, context, output) = synced_overlay(model, synced);
    let mut resolved = ResolvedCaps {
        flags: flags
            .with(CapsFlags::REASONING, model.reasoning)
            .with(CapsFlags::FREE, !model.paid),
        context,
        output,
        efforts: model.efforts.clone(),
    };
    let bare = model
        .id
        .strip_prefix(&format!("{}/", model.source))
        .unwrap_or(&model.id);
    // Custom-node whole-window listing/cache (ctx=out):
    // output is the context restated, not a cap — unknown
    // until a manual declaration below the window or an
    // override pin says otherwise. Builtin seeds keep
    // their declared pair (no providerNode matches).
    let is_custom_node = raw
        .get("providerNodes")
        .and_then(Value::as_array)
        .is_some_and(|nodes| {
            nodes
                .iter()
                .any(|n| n.get("prefix").and_then(Value::as_str) == Some(model.source.as_str()))
        });
    if is_custom_node && model.context_window > 0 && model.max_tokens >= model.context_window {
        resolved.output = 0;
    }
    let mut manual_context_declared = false;
    let mut manual_output_declared = false;
    // Manual custom row: declared caps/limits win.
    for row in custom_rows(raw) {
        let Some(row) = row.as_object() else { continue };
        let alias = row
            .get("providerAlias")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let id = row.get("id").and_then(Value::as_str).unwrap_or_default();
        // Custom row alias is node id, catalog source is
        // node prefix: resolve through providerNodes.
        let alias_source = raw
            .get("providerNodes")
            .and_then(Value::as_array)
            .and_then(|nodes| {
                nodes.iter().find_map(|node| {
                    (node.get("id").and_then(Value::as_str) == Some(alias))
                        .then(|| node.get("prefix").and_then(Value::as_str))
                        .flatten()
                })
            })
            .unwrap_or(alias);
        if alias_source != model.source || (id != bare && id != model.id) {
            continue;
        }
        let (limits, ctx_declared, out_declared) = manual_limits(row, model);
        manual_context_declared |= ctx_declared;
        manual_output_declared |= out_declared;
        if let Some(caps) = row.get("caps").and_then(Value::as_object) {
            resolved.apply_object(caps, Some(&limits), true);
        } else {
            resolved.apply_object(row, Some(&limits), true);
        }
    }
    // Floor output with no listing/synced/manual output
    // declaration beside a declared context is unknown,
    // not a cap ("262k ctx · 4k out" resurrection). Both
    // unknown keeps the Go 128k/4k floor. Override below
    // still wins.
    let synced_limits = synced.lookup_limits(&canonical_provider(&model.source), &model.id);
    if resolved.output == DEFAULT_MAX_OUTPUT
        && !manual_output_declared
        && model.max_tokens == 0
        && synced_limits.is_none_or(|l| l.max_output <= 0 || l.max_output >= resolved.context)
        && (model.context_window > 0
            || synced_limits.is_some_and(|l| l.context_window > 0)
            || manual_context_declared)
    {
        resolved.output = 0;
    }
    let floor_undeclared = resolved.output == DEFAULT_MAX_OUTPUT
        && !manual_output_declared
        && model.max_tokens == 0
        && synced_limits.is_none_or(|l| l.max_output <= 0);
    let context_before_override = resolved.context;
    apply_caps_override(&mut resolved, model, raw, bare);
    // Context-only override pin must not resurrect floor.
    if floor_undeclared
        && resolved.output == DEFAULT_MAX_OUTPUT
        && resolved.context != context_before_override
    {
        resolved.output = 0;
    }
    // Final whole-window guard (custom nodes): a baked
    // ctx=out override/manual pair is context restated,
    // not a cap — output unknown. A real pin is out<ctx.
    // Never clamp context up to output: that manufactured
    // ctx=out from output-only declarations.
    if is_custom_node && resolved.context > 0 && resolved.output >= resolved.context {
        resolved.output = 0;
    } else if !is_custom_node {
        // Output is drawn from the same window; never
        // publish context below max output (builtin lanes).
        resolved.context = resolved.context.max(resolved.output);
    }
    if resolved.efforts.is_empty() && resolved.reasoning() {
        resolved.efforts = REASONING_LEVELS.iter().map(|l| (*l).to_string()).collect();
    }
    if !resolved.reasoning() {
        resolved.efforts.clear();
    }
    resolved
}

/// Resolved caps as the /v1/models capabilities block.
#[must_use]
pub fn resolved_capabilities_value(resolved: &ResolvedCaps) -> Value {
    let mut caps = capabilities_value(resolved.flags, resolved.context, resolved.output);
    caps["thinkingLevels"] = json!(resolved.efforts);
    caps["efforts"] = json!(resolved.efforts);
    caps
}

/// Detected caps for the per-model settings editor: the
/// SAME synced overlay as caps/list/`/v1/models`, so the
/// editor can never show 128k/4k/no-thinking while the
/// provider page shows the synced truth (Harry device
/// 2026-12-30, `TokenHarbor`). `None` = floor values.
#[must_use]
pub fn detected_caps_value(model: Option<&ModelDef>, synced: &SyncedPricing) -> Value {
    match model {
        Some(model) => {
            let (flags, context, output) = synced_overlay(model, synced);
            capabilities_value(flags, context, output)
        }
        None => capabilities_value(
            CapsFlags::default().with(CapsFlags::TOOLS, true),
            DEFAULT_CONTEXT_WINDOW,
            DEFAULT_MAX_OUTPUT,
        ),
    }
}

/// `/v1/models` capability block for one catalog row:
/// same synced overlay as the dashboard list, so the two
/// surfaces can never disagree.
#[must_use]
pub fn model_capabilities_value(model: &ModelDef, synced: &SyncedPricing) -> (Value, i64, i64) {
    let (flags, context, output) = synced_overlay(model, synced);
    (capabilities_value(flags, context, output), context, output)
}

/// `/v1/models` combo capability block (narrowest leaf).
#[must_use]
pub fn combo_capabilities_value(
    catalog: &[ModelDef],
    combos: &[Combo],
    combo: &Combo,
    synced: &SyncedPricing,
) -> Option<(Value, i64, i64)> {
    combo_aggregate(catalog, combos, combo, synced)
        .map(|(context, output, caps)| (caps, context, output))
}

/// Leaf models of a combo (nested combos recurse, unknown
/// members contribute `None`); depth-capped like Go.
fn combo_leaves<'a>(
    catalog: &'a [ModelDef],
    combos: &'a [Combo],
    combo: &'a Combo,
    depth: usize,
    out: &mut Vec<Option<&'a ModelDef>>,
) {
    if depth > 8 {
        return;
    }
    for member in &combo.models {
        let member = member.trim();
        if member.is_empty() {
            continue;
        }
        if let Some(nested) = find_combo(combos, member, |id| resolve_entry(catalog, id).is_some())
        {
            combo_leaves(catalog, combos, nested, depth + 1, out);
            continue;
        }
        out.push(resolve_entry(catalog, member));
    }
}

/// Combo entry limits/capabilities: narrowest leaf window
/// and output (unknown leaf = the 128k/4k floor), vision /
/// reasoning fold with `some`, tools requires every leaf.
/// `None` for an empty combo (Go omits the keys entirely).
fn combo_aggregate(
    catalog: &[ModelDef],
    combos: &[Combo],
    combo: &Combo,
    synced: &SyncedPricing,
) -> Option<(i64, i64, Value)> {
    let mut leaves = Vec::new();
    combo_leaves(catalog, combos, combo, 0, &mut leaves);
    if leaves.is_empty() {
        return None;
    }
    let mut context = i64::MAX;
    let mut output = i64::MAX;
    let mut vision = false;
    let mut pdf = false;
    let mut audio = false;
    let mut video = false;
    let mut reasoning = false;
    let mut embedding = true;
    let mut image_output = true;
    let mut audio_output = true;
    let mut tools = true;
    for leaf in leaves {
        let (leaf_context, leaf_output) = if let Some(model) = leaf {
            let (flags, context, output) = synced_overlay(model, synced);
            vision |= flags.vision();
            pdf |= flags.pdf();
            audio |= flags.audio_input();
            video |= flags.video_input();
            reasoning |= model.reasoning;
            embedding &= model.kind == "embedding";
            image_output &= model.kind == "image";
            audio_output &= model.kind == "tts";
            tools &= model.supports_tools.unwrap_or(true);
            (context, output)
        } else {
            embedding = false;
            image_output = false;
            audio_output = false;
            (DEFAULT_CONTEXT_WINDOW, DEFAULT_MAX_OUTPUT)
        };
        context = context.min(leaf_context);
        // Unknown leaf output (0) does not cap the combo;
        // all-unknown publishes 0 (ctx-only), never floor.
        if leaf_output > 0 {
            output = output.min(leaf_output);
        }
    }
    let output = if output == i64::MAX { 0 } else { output };
    Some((
        context,
        output,
        capabilities_value(
            CapsFlags::default()
                .with(CapsFlags::VISION, vision)
                .with(CapsFlags::PDF, pdf)
                .with(CapsFlags::AUDIO_INPUT, audio)
                .with(CapsFlags::VIDEO_INPUT, video)
                .with(CapsFlags::TOOLS, tools)
                .with(CapsFlags::REASONING, reasoning)
                .with(CapsFlags::EMBEDDING, embedding)
                .with(CapsFlags::IMAGE_OUTPUT, image_output)
                .with(CapsFlags::AUDIO_OUTPUT, audio_output),
            context,
            output,
        ),
    ))
}

/// OpenRouter-shaped pricing JSON for one provider/model
/// (Go `BuildOpenRouterPricing`): zero object for free ids,
/// `None` (key omitted) when nothing prices the model.
pub(crate) fn model_pricing_value(
    provider: &str,
    model: &str,
    user: &UserPricing,
    synced: &SyncedPricing,
) -> Option<Value> {
    build_openrouter_pricing(provider, model, user, synced)
        .and_then(|pricing| serde_json::to_value(pricing).ok())
}

/// First flattened combo leaf's (provider, model) pricing
/// seed, Go combo pricing: inherit from the first leaf even
/// when it does not resolve (then split its `provider/model`
/// spelling), never from a later leaf.
fn first_leaf_seed<'a>(
    catalog: &'a [ModelDef],
    combos: &'a [Combo],
    combo: &'a Combo,
    depth: usize,
) -> Option<(String, String)> {
    if depth > 8 {
        return None;
    }
    for member in &combo.models {
        let member = member.trim();
        if member.is_empty() {
            continue;
        }
        if let Some(nested) = find_combo(combos, member, |id| resolve_entry(catalog, id).is_some())
        {
            if let Some(seed) = first_leaf_seed(catalog, combos, nested, depth + 1) {
                return Some(seed);
            }
            continue;
        }
        if let Some(model) = resolve_entry(catalog, member) {
            return Some((canonical_provider(&model.source), model.id.clone()));
        }
        if let Some((provider, model)) = member.split_once('/')
            && !provider.is_empty()
            && !model.is_empty()
        {
            return Some((provider.to_string(), model.to_string()));
        }
        return None;
    }
    None
}

/// Combo pricing from its first leaf (shared by `/api/models`
/// and `/v1/models`).
pub(crate) fn combo_pricing_value(
    catalog: &[ModelDef],
    combos: &[Combo],
    combo: &Combo,
    user: &UserPricing,
    synced: &SyncedPricing,
) -> Option<Value> {
    let (provider, model) = first_leaf_seed(catalog, combos, combo, 0)?;
    model_pricing_value(&provider, &model, user, synced)
}

/// `GET /api/models`: Go's all-mode list envelope
/// (`object`/`mode`/`connections`, entries duplicated
/// under `data` and `models` for the Pi editor) over the
/// published listing. `connections` is the two synthetic
/// lanes. Pricing is the `OpenRouter` shape from the pricing
/// tables/user overlay, omitted when unpriced.
#[must_use]
pub fn models_list_view(
    catalog: &[ModelDef],
    combos: &[Combo],
    raw: &Map<String, Value>,
    user: &UserPricing,
    synced: &SyncedPricing,
) -> Value {
    let mut data = Vec::new();
    for (id, entry) in published(catalog, combos, raw) {
        let value = match entry {
            Published::Combo(combo) => {
                let mut object = json!({
                    "id": id,
                    "object": "model",
                    "owned_by": "combo",
                });
                if let Some((context, output, caps)) =
                    combo_aggregate(catalog, combos, combo, synced)
                {
                    object["capabilities"] = caps;
                    object["context_length"] = json!(context);
                    object["max_completion_tokens"] = json!(output);
                }
                if let Some(pricing) = combo_pricing_value(catalog, combos, combo, user, synced) {
                    object["pricing"] = pricing;
                }
                object
            }
            Published::Model(model) => {
                let resolved = resolve_caps(model, raw, synced);
                let mut object = json!({
                    "id": id,
                    "object": "model",
                    "owned_by": model.source,
                    "capabilities": resolved_capabilities_value(&resolved),
                    "context_length": resolved.context,
                    "max_completion_tokens": resolved.output,
                });
                if !resolved.efforts.is_empty() {
                    object["thinking_levels"] = json!(resolved.efforts);
                }
                if let Some(pricing) =
                    model_pricing_value(&canonical_provider(&model.source), &model.id, user, synced)
                {
                    object["pricing"] = pricing;
                }
                object
            }
        };
        data.push(value);
    }
    json!({
        "object": "list",
        "mode": "all",
        "connections": LANES.len(),
        "data": data.clone(),
        "models": data,
    })
}
