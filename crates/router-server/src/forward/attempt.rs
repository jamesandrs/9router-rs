//! Per-attempt forward driver.

use super::stream::SendOutcome;
use crate::{
    ActivityLeg, AppState, AttemptOpts, BTreeMap, BTreeSet, CallerHeaders, ForwardError, HookRun,
    ModelDef, Mutex, RtkSavings, UpstreamReply, Value, clear_smart_pin, failover, fetch_catalog,
    forward_error, forward_error_for, fusion_driver, keys, now_ms, parse_combo_exec_cfg,
    raw_config_map, send_once, smart_order, stored_snapshot, tokensaver, upstream_error_parts,
};

/// Per-request forward context shared by the attempt,
/// fusion and smart drivers.
#[derive(Clone)]
pub(crate) struct ForwardCtx<'a> {
    pub(crate) state: &'a std::sync::Arc<AppState>,
    pub(crate) caller_headers: &'a CallerHeaders,
    pub(crate) catalog: &'a [ModelDef],
    pub(crate) hook_run: &'a HookRun,
    /// Global per-request warp reactive-hop budget (W3):
    /// shared by same-model retry, failover, fusion legs.
    /// Inactive under disable-fallback.
    pub(crate) warp_budget: crate::forward::send::WarpHopBudget,
    /// Global disable-fallback policy for this request:
    /// one model/account/host/endpoint, no rotation.
    pub(crate) disable_fallback: bool,
}

pub(crate) fn disable_fallback(state: &AppState) -> bool {
    raw_config_map(&stored_snapshot(state))
        .get("disableFallback")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub(crate) async fn forward_chat_inner(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    parsed: &router_translator::value::Value,
    identity: Option<&keys::AuthIdentity>,
    hook_run: &HookRun,
    live_allowed: bool,
) -> (Result<SendOutcome, Box<ForwardError>>, RtkSavings) {
    let requested = parsed
        .get("model")
        .and_then(|m| m.as_str())
        .unwrap_or("big-pickle")
        .to_string();
    let catalog = fetch_catalog(state);
    let combos = stored_snapshot(state).combos;
    let combo = failover::find_combo(&combos, &requested, |id| {
        failover::resolve_entry(&catalog, id).is_some()
    })
    .cloned();
    let mut body = parsed.clone();
    let savings = apply_tokensavers(
        state,
        caller_headers,
        identity,
        &requested,
        &catalog,
        combo.as_ref(),
        &mut body,
    )
    .await;
    let disable_fallback = disable_fallback(state);
    let ctx = ForwardCtx {
        state,
        caller_headers,
        catalog: &catalog,
        hook_run,
        warp_budget: crate::forward::send::WarpHopBudget::for_request(state, disable_fallback),
        disable_fallback,
    };
    let Some(combo) = &combo else {
        // Single-model attempt may commit live.
        let opts = AttemptOpts {
            live_stream: live_allowed,
            disable_fallback,
            ..AttemptOpts::default()
        };
        let result = attempt_driver(ctx, &body, Vec::new(), &requested, &opts).await;
        return (result, savings);
    };
    let plan = combo_plan(state, combo, live_allowed, disable_fallback);
    if !plan.cfg.custom_prompt.is_empty() {
        let (next, _) =
            crate::forward::executor::inject_prefix_system(&body, &plan.cfg.custom_prompt, false);
        body = next;
    }
    let result = dispatch_combo(ctx, &body, combo, &combos, &catalog, &requested, &plan).await;
    (result, savings)
}

/// RTK leg of [`apply_tokensavers`]: R8 merged registry
/// (trusted project -> user -> builtin), stat-cached;
/// untrusted/changed custom sources silently skip.
/// In place: no history clone per request.
fn apply_rtk(
    state: &std::sync::Arc<AppState>,
    raw: &serde_json::Map<String, Value>,
    body: &mut router_translator::value::Value,
) -> RtkSavings {
    let disabled = tokensaver::rtk::config::disabled_from_raw(raw);
    let custom = tokensaver::rtk::custom::load_cached(&state.data_dir, raw);
    let rtk = tokensaver::rtk::compress_messages_registry_mut(body, &disabled, &custom.registry);
    RtkSavings {
        tokens_saved: rtk.tokens_saved,
        original_tokens: rtk.original_tokens,
        categories: rtk.categories,
    }
}

async fn apply_tokensavers(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    identity: Option<&keys::AuthIdentity>,
    requested: &str,
    catalog: &[ModelDef],
    combo: Option<&router_core::config_store::Combo>,
    body: &mut router_translator::value::Value,
) -> RtkSavings {
    let mut savings = RtkSavings::default();
    let bypass = caller_headers
        .get("x-9router-token-saver")
        .and_then(|v| v.to_str().ok())
        .is_some_and(tokensaver::token_saver_bypass_value);
    if !bypass {
        let stored = stored_snapshot(state);
        let raw = raw_config_map(&stored);
        // S4 REA-allow (Go order: before RTK), default
        // off. Guidance injection only; Go's safety-
        // paragraph stripping is not ported (see
        // tokensaver::rea).
        if raw
            .get("reaAllowEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            *body = tokensaver::apply_rea_allow(body).0;
        }
        // RTK (R6 original-RTK engine; order preserved:
        // RTK before the style savers, once per request,
        // fusion legs never re-run it). Default off
        // (plugin toggle, no intensity levels); when off
        // or nothing compresses the body is untouched.
        if stored.plugins.rtk.enabled {
            savings = apply_rtk(state, &raw, body);
        }
        // S1 dedup + S2 compact after RTK (Go order),
        // both default off; compact window from catalog
        // caps (combo: smallest positive member window;
        // unknown window no-ops stated).
        let flag = |key: &str| raw.get(key).and_then(Value::as_bool).unwrap_or(false);
        let window = match combo {
            Some(combo) => combo
                .models
                .iter()
                .filter_map(|id| failover::resolve_entry(catalog, id))
                .map(|m| m.context_window)
                .filter(|w| *w > 0)
                .min()
                .unwrap_or(0),
            None => failover::resolve_entry(catalog, requested).map_or(0, |m| m.context_window),
        };
        if let Some((next, categories, saved, original)) = tokensaver::dedup_and_compact(
            body,
            flag("toolDedupEnabled"),
            flag("compactEnabled"),
            window,
        ) {
            *body = next;
            savings.tokens_saved += saved;
            savings.original_tokens += original;
            for (name, count) in categories {
                let entry = savings.categories.entry(name).or_default();
                entry.count += count.count;
                entry.compressed_outputs += count.compressed_outputs;
                entry.tokens_saved += count.tokens_saved;
            }
        }
        let scopes = tokensaver::resolve_caveman_scopes(raw.get("cavemanScopes"));
        let (caveman_enabled, caveman_level) = tokensaver::caveman_scoped(
            &scopes,
            stored.plugins.caveman.enabled,
            &stored.plugins.caveman.level,
            identity.map_or("", |identity| identity.id.as_str()),
            requested,
        );
        let raw_str = |key: &str| {
            raw.get(key)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let cfg = tokensaver::StyleSavers {
            caveman: tokensaver::CavemanStyle {
                enabled: caveman_enabled,
                level: caveman_level,
                auto_clarity: raw
                    .get("cavemanAutoClarity")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                input_mode: raw
                    .get("cavemanInputMode")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                preserve_keywords: raw_str("cavemanPreserveKeywords").unwrap_or_default(),
            },
            ponytail: tokensaver::PersonaStyle {
                enabled: stored.plugins.ponytail.enabled,
                level: stored.plugins.ponytail.level.clone(),
            },
            adhd: tokensaver::PersonaStyle {
                enabled: stored.plugins.adhd.enabled,
                level: stored.plugins.adhd.level.clone(),
            },
            mr_clean: tokensaver::PersonaStyle {
                enabled: stored.plugins.mr_clean.enabled,
                level: stored.plugins.mr_clean.level.clone(),
            },
        };
        // This lane's bodies are chat-shaped by here (Anthropic
        // and Responses lowered upstream), so the chat injector
        // is the live one; the Claude-slot injector is recorded
        // for the native shape.
        *body = tokensaver::apply_style_savers(body, &cfg, false);
        // S5 headroom, last (Go order persona ->
        // headroom), default off; builtin compresses
        // in-process, external via proxy. Fail-open.
        apply_headroom(&raw, requested, body, &mut savings).await;
    }
    savings
}

/// S5 headroom external merge (see `apply_tokensavers`).
async fn apply_headroom(
    raw: &serde_json::Map<String, Value>,
    requested: &str,
    body: &mut router_translator::value::Value,
    savings: &mut RtkSavings,
) {
    let headroom = tokensaver::headroom::Config::from_raw(raw);
    let outcome = match tokensaver::headroom::compress_builtin(body, &headroom) {
        Some(outcome) => Some(outcome),
        None => tokensaver::headroom::compress_external(body, requested, &headroom).await,
    };
    if let Some(outcome) = outcome {
        *body = outcome.body;
        savings.tokens_saved += outcome.tokens_saved;
        savings.original_tokens += outcome.original_tokens;
        savings
            .categories
            .entry("headroom".to_string())
            .or_default()
            .add(outcome.tokens_saved);
    }
}

struct ComboPlan {
    strategy: String,
    rotation: usize,
    sticky_limit: u64,
    raw: serde_json::Map<String, Value>,
    cfg: crate::forward::combo::ComboExecCfg,
    live_allowed: bool,
}

fn combo_plan(
    state: &std::sync::Arc<AppState>,
    combo: &router_core::config_store::Combo,
    live_allowed: bool,
    disable_fallback: bool,
) -> ComboPlan {
    // Strategy honouring (F1): per-combo raw strategy over
    // global, round-robin rotates start member per request.
    let raw = raw_config_map(&stored_snapshot(state));
    let entry = raw
        .get("comboStrategies")
        .and_then(Value::as_object)
        .and_then(|all| all.get(&combo.name))
        .and_then(Value::as_object);
    let strategy = entry
        .and_then(|entry| {
            entry
                .get("strategy")
                .or_else(|| entry.get("fallbackStrategy"))
        })
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            raw.get("comboStrategy")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
        })
        .unwrap_or("fallback")
        .to_string();
    // Disable-fallback: stored head only — the rotation
    // counter must not advance for this request.
    let rotation = if disable_fallback {
        0
    } else {
        state.combo_rotation.lock().map_or(0, |mut counters| {
            let counter = counters.entry(combo.name.clone()).or_insert(0);
            let current = *counter;
            *counter = counter.wrapping_add(1);
            current
        })
    };
    let sticky_limit = entry
        .and_then(|entry| {
            entry
                .get("stickyLimit")
                .or_else(|| entry.get("stickyRoundRobinLimit"))
        })
        .and_then(Value::as_u64)
        .or_else(|| {
            raw.get("comboStickyRoundRobinLimit")
                .and_then(Value::as_u64)
        })
        .unwrap_or(1);
    if !disable_fallback && !failover::strategy_honoured(&strategy) {
        // Warn once per combo+strategy per process (Pax
        // critique): per-request warnings flood logs on
        // every chat. Count repeats; first warning names
        // strategy + fallback taken (stored order).
        static WARNED: Mutex<Option<BTreeMap<(String, String), u64>>> = Mutex::new(None);
        let (first, count) = WARNED.lock().map_or((true, 1), |mut guard| {
            let map = guard.get_or_insert_with(BTreeMap::new);
            let entry = map
                .entry((combo.name.clone(), strategy.clone()))
                .or_insert(0);
            *entry += 1;
            (*entry == 1, *entry)
        });
        if first || count % 100 == 0 {
            tracing::warn!(
                combo = %combo.name,
                strategy = %strategy,
                count,
                "combo strategy stored but not honoured yet; fallback: executing stored order (warned once per combo+strategy)"
            );
        }
    }
    let cfg = parse_combo_exec_cfg(&raw, &combo.name);
    ComboPlan {
        strategy,
        rotation,
        sticky_limit,
        raw,
        cfg,
        live_allowed,
    }
}

async fn dispatch_combo(
    ctx: ForwardCtx<'_>,
    body: &router_translator::value::Value,
    combo: &router_core::config_store::Combo,
    combos: &[router_core::config_store::Combo],
    catalog: &[ModelDef],
    requested: &str,
    plan: &ComboPlan,
) -> Result<SendOutcome, Box<ForwardError>> {
    let ComboPlan {
        strategy,
        rotation,
        sticky_limit,
        raw,
        cfg,
        live_allowed,
    } = plan;
    let live_allowed = *live_allowed;
    let disable_fallback = ctx.disable_fallback;
    if strategy == "fusion" && !disable_fallback {
        let result = fusion_driver(
            ctx,
            body,
            &crate::forward::combo::FusionJob {
                combo,
                combos,
                cfg,
                raw,
                requested,
                live_stream: live_allowed,
            },
        )
        .await;
        return result;
    }
    // Disable-fallback: stored head only, and a dead
    // head surfaces its error — combo_queue would skip
    // it and dial the second member.
    let queue = if disable_fallback {
        match failover::combo_head(combo, catalog, combos) {
            Ok(head) => vec![head],
            Err(message) => return Err(forward_error(400, message)),
        }
    } else {
        match failover::combo_queue(combo, catalog, combos) {
            Ok(queue) => queue,
            Err(message) => return Err(forward_error(400, message)),
        }
    };
    let mut opts = AttemptOpts {
        trigger_override: if disable_fallback {
            None
        } else {
            cfg.fallback_codes.clone()
        },
        sticky_precedence: !disable_fallback && strategy == "sticky",
        smart_pin: None,
        live_stream: live_allowed,
        disable_fallback,
    };
    // Disable-fallback: stored combo head only — no
    // smart evaluation, strategy ordering, or rotation
    // before truncation (ordering first let round-robin/
    // smart pick a different "first" model).
    let queue = if disable_fallback {
        queue.into_iter().take(1).collect()
    } else if strategy == "smart" {
        let (ordered, pin) = smart_order(ctx.clone(), body, combo, queue, cfg).await;
        opts.smart_pin = pin;
        ordered
    } else {
        failover::order_queue(
            queue,
            strategy,
            *rotation,
            usize::try_from(*sticky_limit).unwrap_or(1),
        )
    };
    attempt_driver(ctx, body, queue, requested, &opts).await
}

enum Flow {
    Ok,
    Advance,
    Break,
    Return(Box<ForwardError>),
}

struct AttemptRun<'a> {
    state: &'a std::sync::Arc<AppState>,
    caller_headers: &'a CallerHeaders,
    catalog: &'a [ModelDef],
    hook_run: &'a HookRun,
    parsed: &'a router_translator::value::Value,
    queue: Vec<ModelDef>,
    opts: &'a AttemptOpts,
    model: ModelDef,
    security_owned: router_core::config_store::SecurityConfig,
    allowed: bool,
    tried: BTreeSet<String>,
    current: ModelDef,
    transient: Option<Box<ForwardError>>,
    needs_tools: bool,
    needs_vision: bool,
    warp_budget: crate::forward::send::WarpHopBudget,
    /// Failed attempts that fell over to a fallback, in
    /// attempt order. Recorded as detailed-log legs
    /// (`extra_activity`) on the final reply/error:
    /// previously only the winning/final attempt reached
    /// activity, so a 401 head + fallback success left no
    /// trace of the failed request in request logs. The
    /// final attempt itself is the main row, never a leg.
    legs: Vec<ActivityLeg>,
    attempt_started: std::time::Instant,
}

impl<'a> AttemptRun<'a> {
    fn new(
        ctx: ForwardCtx<'a>,
        parsed: &'a router_translator::value::Value,
        queue: Vec<ModelDef>,
        requested: &str,
        opts: &'a AttemptOpts,
    ) -> Result<Self, Box<ForwardError>> {
        let ForwardCtx {
            state,
            caller_headers,
            catalog,
            hook_run,
            warp_budget,
            disable_fallback: _,
        } = ctx;
        // Embedding/tts-kind models are media-lane only
        // (M1/M3): never chat attempts, never failover
        // targets. A direct request is a named terminal
        // refusal; combo members of that kind are skipped
        // like dead rows.
        let mut queue = queue;
        let had_queue = !queue.is_empty();
        queue.retain(|model| {
            !matches!(
                model.kind.as_str(),
                "embedding" | "tts" | "stt" | "systemone"
            )
        });
        if had_queue && queue.is_empty() {
            return Err(forward_error(
                400,
                format!(
                    "combo {requested} has only media models; use POST /v1/embeddings or /v1/audio/speech"
                ),
            ));
        }
        let model = if let Some(first) = queue.first() {
            first.clone()
        } else if let Some(found) = failover::resolve_entry(catalog, requested) {
            if matches!(
                found.kind.as_str(),
                "embedding" | "tts" | "stt" | "systemone"
            ) {
                let lane = match found.kind.as_str() {
                    "tts" => "/v1/audio/speech",
                    "stt" => "/v1/audio/transcriptions",
                    "systemone" => "smart-router evaluation",
                    _ => "/v1/embeddings",
                };
                return Err(forward_error_for(
                    found,
                    400,
                    format!("{} is a {} model; use POST {lane}", found.id, found.kind),
                ));
            }
            found.clone()
        } else {
            return Err(forward_error(400, format!("unknown model: {requested}")));
        };

        let security_owned = stored_snapshot(state).security;
        // Disable-fallback also bars catalog failover
        // beyond the queue (single-model requests have no
        // queue to truncate — the head error must surface,
        // never a silent particle-style fallback).
        let allowed = !opts.disable_fallback
            && failover::failover_allowed(
                caller_headers
                    .get("x-9router-no-failover")
                    .and_then(|v| v.to_str().ok()),
                &security_owned,
            );
        let mut tried: BTreeSet<String> = BTreeSet::from([failover::model_key(&model)]);
        let (needs_tools, needs_vision, _, _) = failover::capability(parsed, &model);
        for candidate in catalog {
            if failover::capability(parsed, candidate).2 {
                tried.insert(failover::model_key(candidate));
            }
        }
        let current = model.clone();
        let transient: Option<Box<ForwardError>> = None;
        let run = Self {
            state,
            caller_headers,
            catalog,
            hook_run,
            parsed,
            queue,
            opts,
            model,
            security_owned,
            allowed,
            tried,
            current,
            transient,
            needs_tools,
            needs_vision,
            warp_budget,
            legs: Vec::new(),
            attempt_started: std::time::Instant::now(),
        };
        Ok(run)
    }

    fn cooling(&self) -> BTreeSet<String> {
        self.state
            .cooldowns
            .lock()
            .map_or_else(|_| BTreeSet::new(), |mut c| c.cooling_ids(now_ms()))
    }

    fn advance(&mut self, next: ModelDef) {
        self.tried.insert(failover::model_key(&next));
        self.current = next;
    }

    fn attempt_ms(&self) -> i64 {
        i64::try_from(self.attempt_started.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    /// Detailed-log leg for one failed buffered attempt
    /// (identity from the reply, caps from the catalog row).
    fn leg_reply(&self, reply: &UpstreamReply, message: &str) -> ActivityLeg {
        ActivityLeg {
            model: if reply.model_id.is_empty() {
                super::auth::published_model_id(&self.current)
            } else {
                super::auth::published_id(
                    if reply.source.is_empty() {
                        &self.current.source
                    } else {
                        &reply.source
                    },
                    &reply.model_id,
                )
            },
            upstream: if reply.source.is_empty() {
                self.current.source.clone()
            } else {
                reply.source.clone()
            },
            connection_id: reply.connection_id.clone(),
            warp_routed: reply.warp_routed(),
            egress: reply.egress.clone(),
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            cost: 0.0,
            duration_ms: self.attempt_ms(),
            status: "error".to_string(),
            status_code: Some(i64::from(reply.status)),
            context_window: (self.current.context_window > 0)
                .then_some(self.current.context_window),
            max_output_tokens: (self.current.max_tokens > 0).then_some(self.current.max_tokens),
            upstream_error: message.chars().take(512).collect(),
            response_headers: reply.headers.clone(),
            attempt_index: i64::try_from(self.legs.len() + 1).unwrap_or(0),
            started_at_ms: now_ms() - self.attempt_ms(),
            provider_request_payload: reply.provider_request_payload.clone(),
            provider_response_payload: String::from_utf8_lossy(
                &reply.body[..reply.body.len().min(1_100_000)],
            )
            .into_owned(),
            provider_request_headers: reply.provider_request_headers.clone(),
        }
    }

    /// Detailed-log leg for one failed lane attempt
    /// (`Err` shape: Antigravity/Kiro/custom dials).
    fn leg_error(&self, error: &ForwardError) -> ActivityLeg {
        ActivityLeg {
            model: if error.model.is_empty() {
                super::auth::published_model_id(&self.current)
            } else {
                super::auth::published_id(
                    if error.source.is_empty() {
                        &self.current.source
                    } else {
                        &error.source
                    },
                    &error.model,
                )
            },
            upstream: if error.source.is_empty() {
                self.current.source.clone()
            } else {
                error.source.clone()
            },
            connection_id: error.connection_id.clone(),
            warp_routed: error.warp_routed,
            egress: error.egress.clone(),
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            cost: 0.0,
            duration_ms: self.attempt_ms(),
            status: "error".to_string(),
            status_code: Some(error.status),
            context_window: (self.current.context_window > 0)
                .then_some(self.current.context_window),
            max_output_tokens: (self.current.max_tokens > 0).then_some(self.current.max_tokens),
            upstream_error: error.message.chars().take(512).collect(),
            response_headers: BTreeMap::new(),
            attempt_index: i64::try_from(self.legs.len() + 1).unwrap_or(0),
            started_at_ms: now_ms() - self.attempt_ms(),
            provider_request_payload: error.provider_request_payload.clone(),
            // Lane errors carry no provider body.
            provider_response_payload: String::new(),
            provider_request_headers: error.provider_request_headers.clone(),
        }
    }

    /// Prepend recorded failed-attempt legs to a final
    /// buffered reply (its own legs, e.g. fusion, follow).
    /// Record a failed attempt: the lane's own inner legs
    /// (Antigravity account/host dials, custom/Zen/Kilo/
    /// Warp/media/smart sub-attempts) when it recorded
    /// any, else the summary leg — never both (the summary
    /// duplicates the last inner leg), never neither.
    fn push_failed_reply(&mut self, reply: &UpstreamReply, leg: ActivityLeg) {
        if reply.extra_activity.is_empty() {
            self.legs.push(leg);
        } else {
            self.legs.extend(reply.extra_activity.iter().cloned());
        }
    }

    fn attach_legs_reply(&mut self, reply: &mut UpstreamReply) {
        if self.legs.is_empty() {
            return;
        }
        let mut legs = std::mem::take(&mut self.legs);
        legs.extend(std::mem::take(&mut reply.extra_activity));
        reply.extra_activity = legs;
    }

    fn attach_legs_error(&mut self, error: &mut ForwardError) {
        if self.legs.is_empty() {
            return;
        }
        let mut legs = std::mem::take(&mut self.legs);
        legs.extend(std::mem::take(&mut error.extra_activity).into_vec());
        error.extra_activity = legs.into_boxed_slice();
    }

    fn security(&self) -> &router_core::config_store::SecurityConfig {
        &self.security_owned
    }

    fn preflight(&mut self) {
        if self.allowed
            && !self.opts.sticky_precedence
            && failover::capability(self.parsed, &self.current).2
        {
            let what = failover::capability(self.parsed, &self.current).3;
            self.transient = Some(forward_error_for(
                &self.current,
                400,
                format!("model {} does not support {what}", self.current.id),
            ));
            if let Some(next) = failover::select_failover(
                &self.current,
                self.catalog,
                &self.tried,
                self.security(),
                true,
                &self.queue,
                &self.cooling(),
            ) {
                self.advance(next);
            }
        }
        if self.allowed && !self.opts.sticky_precedence && self.current.id == self.model.id {
            let remaining = self.state.cooldowns.lock().map_or(0, |mut c| {
                if c.is_cooling_down(&failover::model_key(&self.current), now_ms()) {
                    c.remaining_ms(&failover::model_key(&self.current), now_ms())
                } else {
                    0
                }
            });
            if remaining > 0 {
                let mut error = forward_error_for(
                &self.current,
                429,
                "model is cooling down after a recent rate limit; retry shortly or pick another model"
                    .to_string(),
            );
                error.retry_after_ms = remaining;
                self.transient = Some(error);
                if let Some(next) = failover::select_failover(
                    &self.current,
                    self.catalog,
                    &self.tried,
                    self.security(),
                    true,
                    &self.queue,
                    &self.cooling(),
                ) {
                    self.advance(next);
                }
            }
        }
    }

    async fn retry_same_model(
        &mut self,
        outcome: SendOutcome,
    ) -> Result<SendOutcome, Box<ForwardError>> {
        // A committed live reply already passed the
        // first-frame peek; same-model retry judges only
        // buffered 429/5xx replies.
        let mut reply = match outcome {
            SendOutcome::Live(_) => return Ok(outcome),
            SendOutcome::Buffered(reply) => reply,
        };
        if reply.warp_429_terminal() {
            return Ok(SendOutcome::Buffered(reply));
        }
        // Same-model retry on 429/5xx within the total wait budget.
        let mut waited_ms: i64 = 0;
        for retry in 0..stored_snapshot(self.state).retry.max_retries {
            let (body_message, _) = upstream_error_parts(&reply.body, self.security().strict());
            let decision = failover::retry_decision(failover::RetryInput {
                allowed: self.allowed,
                status: i64::from(reply.status),
                x_should_retry: reply.headers.get("x-should-retry").map(String::as_str),
                retry_after: reply.headers.get("retry-after").map_or("", String::as_str),
                retry_after_ms_header: reply
                    .headers
                    .get("retry-after-ms")
                    .map_or("", String::as_str),
                retry_after_body: &body_message,
                retry_index: retry,
                waited_ms,
                max_timeout_seconds: stored_snapshot(self.state).retry.max_timeout_seconds,
            });
            let Some((retry_ms, wait_ms)) = decision else {
                break;
            };
            // The reply being retried is a failed attempt:
            // log it as a leg instead of discarding it.
            let (message, _) = upstream_error_parts(&reply.body, self.security().strict());
            let message = if message.is_empty() {
                format!("upstream returned HTTP {}", reply.status)
            } else {
                message
            };
            let leg = self.leg_reply(&reply, &message);
            self.push_failed_reply(&reply, leg);
            self.attempt_started = std::time::Instant::now();
            tracing::warn!(
                model = %self.current.id,
                status = reply.status,
                retry = retry + 1,
                retry_ms,
                "upstream transient failure, retrying same model after backoff"
            );
            tokio::time::sleep(std::time::Duration::from_millis(
                u64::try_from(wait_ms).unwrap_or(0),
            ))
            .await;
            waited_ms += retry_ms;
            match send_once(
                self.state,
                self.caller_headers,
                &self.current,
                self.parsed.clone(),
                self.hook_run,
                &self.warp_budget,
                self.opts.send_policy(),
            )
            .await
            {
                Ok(SendOutcome::Live(live)) => return Ok(SendOutcome::Live(live)),
                Ok(SendOutcome::Buffered(next_reply)) => {
                    reply = next_reply;
                }
                Err(error) if error.hook.is_some() => return Err(error),
                Err(error) => {
                    reply = Box::new(UpstreamReply {
                        status: 502,
                        content_type: None,
                        headers: BTreeMap::new(),
                        body: error.message.clone().into_bytes(),
                        model_id: self.current.id.clone(),
                        source: self.current.source.clone(),
                        connection_id: error.connection_id.clone(),
                        responses_wire: false,
                        warp: crate::WarpMark::new(false, error.warp_routed),
                        egress: crate::EgressAttribution::default(),
                        provider_request_payload: error.provider_request_payload.clone(),
                        provider_request_headers: error.provider_request_headers.clone(),
                        provider_response_payload: error.provider_response_payload.clone(),
                        extra_activity: Vec::new(),
                        guardrail_stream_block: false,
                    });
                    break;
                }
            }
        }

        Ok(SendOutcome::Buffered(reply))
    }

    fn classify_error(&mut self, reply: &UpstreamReply) -> Flow {
        let (mut err_msg, err_code) = upstream_error_parts(&reply.body, self.security().strict());
        if err_msg.is_empty() {
            err_msg = format!("upstream returned HTTP {}", reply.status);
        }
        if err_code == "PAID_MODEL_AUTH_REQUIRED" {
            let mut error = forward_error_for(
                &self.current,
                401,
                format!(
                    "{} is a paid {} model and needs a signed-in account with credits or a BYOK route (set KILO_API_KEY, or kiloApiKey + kiloModels in ~/.9router-rs/config.json, then restart). Anonymous access only covers free models, rate-limited per IP.",
                    self.current.id, self.current.source
                ),
            );
            error.typ = "authentication_error".to_string();
            error.connection_id.clone_from(&reply.connection_id);
            error.warp_routed = reply.warp_routed();
            error
                .provider_request_payload
                .clone_from(&reply.provider_request_payload);
            error
                .provider_request_headers
                .clone_from(&reply.provider_request_headers);
            return Flow::Return(error);
        }
        if let Some(triggers) = &self.opts.trigger_override
            && !crate::forward::executor::trigger_advances(i64::from(reply.status), triggers)
        {
            let mut error = forward_error_for(&self.current, i64::from(reply.status), err_msg);
            error.connection_id.clone_from(&reply.connection_id);
            error.warp_routed = reply.warp_routed();
            return Flow::Return(error);
        }
        let classified = failover::transient_classify(
            i64::from(reply.status),
            &err_code,
            &err_msg,
            self.needs_tools,
            self.needs_vision,
            reply.headers.get("retry-after").map_or("", String::as_str),
            reply
                .headers
                .get("retry-after-ms")
                .map_or("", String::as_str),
        )
        .or_else(|| {
            self.opts
                .trigger_override
                .as_ref()
                .map(|_| failover::Transient {
                    wait_ms: 0,
                    mark: failover::MarkAction::None,
                })
        });
        let Some(classified) = classified else {
            let mut error = forward_error_for(&self.current, i64::from(reply.status), err_msg);
            error.connection_id.clone_from(&reply.connection_id);
            error.warp_routed = reply.warp_routed();
            return Flow::Return(error);
        };
        clear_smart_pin(self.state, self.opts, &self.current);
        let wait_ms = self
            .state
            .cooldowns
            .lock()
            .map_or(classified.wait_ms.max(0), |mut c| {
                c.apply_mark(&failover::model_key(&self.current), classified, now_ms())
            });
        let mut error = forward_error_for(&self.current, i64::from(reply.status), err_msg.clone());
        error.retry_after_ms = wait_ms;
        error.connection_id.clone_from(&reply.connection_id);
        error.warp_routed = reply.warp_routed();
        self.transient = Some(error);
        let leg = self.leg_reply(reply, &err_msg);
        let inner = reply.extra_activity.clone();
        match failover::select_failover(
            &self.current,
            self.catalog,
            &self.tried,
            self.security(),
            self.allowed,
            &self.queue,
            &self.cooling(),
        ) {
            Some(next) => {
                if inner.is_empty() {
                    self.legs.push(leg);
                } else {
                    self.legs.extend(inner);
                }
                self.advance(next);
                Flow::Advance
            }
            None => Flow::Break,
        }
    }

    /// Lane `Err` flow: Antigravity/Kiro/custom dial
    /// failures arrive as `Err`, not as a >=400 reply,
    /// so they never reached `classify_error` and never
    /// parked — a dead combo head was retried in full
    /// on every request (Harry 2026-12-30, ag 502 ->
    /// particle fallback repeated for 15+ minutes).
    /// Classify + park exactly like a transient reply,
    /// and keep the lane's real status instead of
    /// masking everything as 502.
    fn lane_error_flow(&mut self, error: &ForwardError) -> Flow {
        let mut transient = forward_error_for(&self.current, error.status, error.message.clone());
        // Serving account identity: without it the main
        // log row for a terminal lane 401 was anonymous.
        transient.connection_id.clone_from(&error.connection_id);
        if !error.source.is_empty() {
            transient.source.clone_from(&error.source);
        }
        if let Some(classified) = failover::transient_classify(
            error.status,
            "",
            &error.message,
            self.needs_tools,
            self.needs_vision,
            "",
            "",
        ) {
            transient.retry_after_ms = self.state.cooldowns.lock().map_or(0, |mut c| {
                c.apply_mark(&failover::model_key(&self.current), classified, now_ms())
            });
        }
        self.transient = Some(transient);
        clear_smart_pin(self.state, self.opts, &self.current);
        let leg = self.leg_error(error);
        let inner: Vec<ActivityLeg> = error.extra_activity.to_vec();
        match failover::select_failover(
            &self.current,
            self.catalog,
            &self.tried,
            self.security(),
            self.allowed,
            &self.queue,
            &self.cooling(),
        ) {
            Some(next) => {
                if inner.is_empty() {
                    self.legs.push(leg);
                } else {
                    self.legs.extend(inner);
                }
                self.advance(next);
                Flow::Advance
            }
            None => Flow::Break,
        }
    }

    fn stream_error_flow(&mut self, reply: &UpstreamReply) -> Flow {
        let message =
            failover::envelope_error(&reply.body, reply.content_type.as_deref()).or_else(|| {
                let peeked =
                    failover::peek_stream_error(&reply.body, reply.content_type.as_deref());
                (!peeked.is_empty()).then_some(peeked)
            });
        let Some(message) = message else {
            return Flow::Ok;
        };
        let mut transient = forward_error_for(&self.current, 502, message.clone());
        transient.connection_id.clone_from(&reply.connection_id);
        self.transient = Some(transient);
        clear_smart_pin(self.state, self.opts, &self.current);
        let mut leg = self.leg_reply(reply, &message);
        leg.status_code = Some(502);
        let inner = reply.extra_activity.clone();
        match failover::select_failover(
            &self.current,
            self.catalog,
            &self.tried,
            self.security(),
            self.allowed,
            &self.queue,
            &self.cooling(),
        ) {
            Some(next) => {
                if inner.is_empty() {
                    self.legs.push(leg);
                } else {
                    self.legs.extend(inner);
                }
                self.advance(next);
                Flow::Advance
            }
            None => Flow::Break,
        }
    }
}

/// Fallback log: attempt 0 with a different current is a
/// preflight skip (cooling/capability), not an upstream
/// rejection in this request — Harry's Gemini log showed
/// it as a repeated WARN on every request while the
/// model cooled. Debug for preflight, warn only for a
/// real rejection.
fn log_fallback(run: &AttemptRun<'_>, attempt: i64) {
    if run.current.id == run.model.id && attempt == 0 {
        return;
    }
    let status = run.transient.as_ref().map_or(0, |e| e.status);
    if attempt == 0 {
        tracing::debug!(from = %run.model.id, to = %run.current.id, attempt, status,
            "preflight skip - fallback used");
    } else {
        // Name the reason (bounded): status alone hid why
        // `ag/gemini-helium-high` kept 502ing on device —
        // the upstream message (`antigravity failed
        // (5xx): ...` / empty response / transport) is
        // what distinguishes quota, model, and network.
        let error: String = run
            .transient
            .as_ref()
            .map_or("", |e| e.message.as_str())
            .chars()
            .take(256)
            .collect();
        // Canonical agy/ in logs; stored combo leaves may
        // still spell legacy ag/.
        let from = run
            .model
            .id
            .strip_prefix("ag/")
            .map_or_else(|| run.model.id.clone(), |bare| format!("agy/{bare}"));
        tracing::warn!(from = %from, to = %run.current.id, attempt, status, error = %error,
            "upstream rejected - fallback used");
    }
}

/// Attempt driver: same-model retry + failover over an
/// ordered queue (empty queue resolves `requested` itself).
pub(crate) async fn attempt_driver(
    ctx: ForwardCtx<'_>,
    parsed: &router_translator::value::Value,
    queue: Vec<ModelDef>,
    requested: &str,
    opts: &AttemptOpts,
) -> Result<SendOutcome, Box<ForwardError>> {
    let ForwardCtx {
        state,
        caller_headers,
        catalog: _,
        hook_run,
        warp_budget: _,
        disable_fallback: _,
    } = ctx;
    let mut run = AttemptRun::new(ctx, parsed, queue, requested, opts)?;
    run.preflight();
    let attempts = failover::max_attempts(run.queue.len());
    for attempt in 0..=attempts {
        log_fallback(&run, attempt);
        if !failover::upstream_allowed(run.security(), &run.current.source) {
            let message = if run.security().allowed_upstreams.is_empty() {
                "strict security mode blocks external LLM requests until security.allowedUpstreams explicitly permits a provider"
                    .to_string()
            } else {
                format!(
                    "upstream {:?} is not allowed by strict security policy",
                    run.current.source
                )
            };
            let mut error = forward_error_for(&run.current, 403, message);
            error.typ = "security_policy_error".to_string();
            run.attach_legs_error(&mut error);
            return Err(error);
        }
        run.attempt_started = std::time::Instant::now();
        let outcome = match send_once(
            state,
            caller_headers,
            &run.current,
            parsed.clone(),
            hook_run,
            &run.warp_budget,
            opts.send_policy(),
        )
        .await
        {
            Ok(outcome) => outcome,
            Err(mut error) if error.hook.is_some() => {
                run.attach_legs_error(&mut error);
                return Err(error);
            }
            Err(error) => match run.lane_error_flow(&error) {
                Flow::Advance => continue,
                _ => break,
            },
        };
        let mut reply = match run.retry_same_model(outcome).await {
            Ok(SendOutcome::Live(mut live)) => {
                // Committed live: first frame already judged
                // usable pre-commit, no further failover.
                // Earlier failed attempts ride as legs.
                if !run.legs.is_empty() {
                    let mut legs = std::mem::take(&mut run.legs);
                    legs.extend(std::mem::take(&mut live.extra_activity));
                    live.extra_activity = legs;
                }
                return Ok(SendOutcome::Live(live));
            }
            Ok(SendOutcome::Buffered(reply)) => reply,
            Err(mut error) => {
                run.attach_legs_error(&mut error);
                return Err(error);
            }
        };
        if reply.warp_429_terminal() {
            // Global warp budget exhausted: verbatim 429,
            // no failover to another model/lane.
            run.attach_legs_reply(&mut reply);
            return Ok(SendOutcome::Buffered(reply));
        }
        if reply.status >= 400 {
            match run.classify_error(&reply) {
                Flow::Ok => {}
                Flow::Advance => continue,
                Flow::Break => break,
                Flow::Return(mut error) => {
                    run.attach_legs_error(&mut error);
                    return Err(error);
                }
            }
        }
        match run.stream_error_flow(&reply) {
            Flow::Ok => {}
            Flow::Advance => continue,
            Flow::Break => break,
            Flow::Return(mut error) => {
                run.attach_legs_error(&mut error);
                return Err(error);
            }
        }
        run.attach_legs_reply(&mut reply);
        return Ok(SendOutcome::Buffered(reply));
    }
    // Final failure is the main log row; earlier failed
    // attempts ride as legs on it.
    let mut error = match run.transient.take() {
        Some(error) => error,
        None => forward_error(502, "no upstream candidates left".to_string()),
    };
    run.attach_legs_error(&mut error);
    Err(error)
}
