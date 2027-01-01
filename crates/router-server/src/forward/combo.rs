//! Combo execution config, fusion and smart ordering.

use crate::forward::attempt::ForwardCtx;
use crate::{
    ActivityLeg, AppState, BTreeMap, BTreeSet, CallerHeaders, ForwardError, ModelDef,
    UpstreamReply, Value, ZEN_LISTING_BASE_URL, activity_cost, attempt_driver, endpoint, failover,
    forward_error, hook_forward_error, hooks, json, now_ms, send_once, to_header_map,
    usage_from_reply,
};

/// Per-combo execution config parsed from raw stored config:
/// strategy entry (`comboStrategies[name]`: judge/smart
/// fields) plus meta (`comboMeta[name]`: customPrompt /
/// fallbackStatusCodes, dashboard-writes unit).
#[derive(Default)]
pub(crate) struct ComboExecCfg {
    pub(crate) judge_model: String,
    pub(crate) smart_policy: String,
    pub(crate) session_sticky: Option<bool>,
    pub(crate) confidence_threshold: Option<f64>,
    pub(crate) router_model: String,
    pub(crate) custom_prompt: String,
    pub(crate) fallback_codes: Option<Vec<i64>>,
}

pub(crate) fn parse_combo_exec_cfg(
    raw: &serde_json::Map<String, Value>,
    combo_name: &str,
) -> ComboExecCfg {
    let entry = raw
        .get("comboStrategies")
        .and_then(Value::as_object)
        .and_then(|all| all.get(combo_name))
        .and_then(Value::as_object);
    let meta = raw
        .get("comboMeta")
        .and_then(Value::as_object)
        .and_then(|all| all.get(combo_name))
        .and_then(Value::as_object);
    let text = |obj: Option<&serde_json::Map<String, Value>>, key: &str| {
        obj.and_then(|o| o.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let fallback_codes = meta
        .and_then(|o| o.get("fallbackStatusCodes"))
        .and_then(Value::as_array)
        .map(|codes| codes.iter().filter_map(Value::as_i64).collect::<Vec<i64>>())
        .filter(|codes| !codes.is_empty());
    ComboExecCfg {
        judge_model: text(entry, "judgeModel"),
        smart_policy: text(entry, "smartPolicy").to_lowercase(),
        session_sticky: entry
            .and_then(|o| o.get("sessionSticky"))
            .and_then(Value::as_bool),
        confidence_threshold: entry
            .and_then(|o| o.get("confidenceThreshold"))
            .and_then(Value::as_f64),
        router_model: text(entry, "routerModel"),
        custom_prompt: text(meta, "customPrompt"),
        fallback_codes,
    }
}

/// Options threaded into the attempt driver by combo
/// execution (cheap wins + smart pin clearing).
#[derive(Default)]
pub(crate) struct AttemptOpts {
    /// Per-combo fallback trigger override (valid non-empty
    /// only; absent/invalid fails open to global semantics).
    pub(crate) trigger_override: Option<Vec<i64>>,
    /// Sticky strategy: attempt the sticky head before any
    /// capability/cooldown float (cheap win).
    pub(crate) sticky_precedence: bool,
    /// Smart pin `(combo, session, model_key)` cleared when
    /// that model fails transiently.
    pub(crate) smart_pin: Option<(String, String, String)>,
    /// Attempts may commit live after the first-frame
    /// peek (all lanes normalize to chat SSE in
    /// `send_once`). Fusion panel legs never set it;
    /// the final judge/single-answer leg does.
    pub(crate) live_stream: bool,
    /// Disable fallback: stored head model only, one
    /// account/connection/host/endpoint inside its lane,
    /// no Warp/Zen rotation; its error surfaces.
    pub(crate) disable_fallback: bool,
}

impl AttemptOpts {
    pub(crate) fn send_policy(&self) -> crate::forward::send::SendPolicy {
        crate::forward::send::SendPolicy::new(self.live_stream, self.disable_fallback)
    }
}

pub(crate) fn clear_smart_pin(state: &AppState, opts: &AttemptOpts, current: &ModelDef) {
    if let Some((combo, session, key)) = &opts.smart_pin
        && *key == failover::model_key(current)
        && let Ok(mut store) = state.smart_sticky.lock()
    {
        store.clear(combo, session);
    }
}

/// Bare disabled ids for a lane from raw `disabledModels`
/// buckets (every spelling contributes; lane prefixes
/// stripped), Go availability-filter shape.
pub(crate) fn disabled_bare_ids(
    raw: &serde_json::Map<String, Value>,
    spellings: &[&str],
) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(buckets) = raw.get("disabledModels").and_then(Value::as_object) else {
        return out;
    };
    for spelling in spellings {
        let Some(ids) = buckets.get(*spelling).and_then(Value::as_array) else {
            continue;
        };
        for id in ids.iter().filter_map(Value::as_str) {
            let mut bare = id.trim();
            for prefix in spellings {
                if let Some(rest) = bare.strip_prefix(&format!("{prefix}/")) {
                    bare = rest;
                    break;
                }
            }
            if !bare.is_empty() {
                out.insert(bare.to_string());
            }
        }
    }
    out
}

pub(crate) fn model_disabled(raw: &serde_json::Map<String, Value>, model: &ModelDef) -> bool {
    let spellings: &[&str] = match model.source.as_str() {
        "zen" => &["oc", "opencode", "zen"],
        "kilo" => &["kc", "kilocode", "kilo"],
        // Custom node (C2a): source is the prefix, id is
        // `{prefix}/{bare}`; the bucket keys by prefix.
        prefix => {
            let bare = model
                .id
                .strip_prefix(&format!("{prefix}/"))
                .unwrap_or(&model.id);
            let mut keys = vec![prefix];
            keys.extend(model.aliases.iter().filter_map(|a| a.split('/').next()));
            let disabled = disabled_bare_ids(raw, &keys);
            return disabled.contains(bare)
                || model.aliases.iter().any(|a| disabled.contains(a.as_str()));
        }
    };
    disabled_bare_ids(raw, spellings).contains(&model.id)
}

pub(crate) fn attach_legs(
    result: Result<UpstreamReply, Box<ForwardError>>,
    legs: Vec<ActivityLeg>,
) -> Result<UpstreamReply, Box<ForwardError>> {
    match result {
        Ok(mut reply) => {
            let mut extra = legs;
            extra.extend(reply.extra_activity);
            reply.extra_activity = extra;
            Ok(reply)
        }
        Err(mut error) => {
            let mut extra = legs;
            extra.extend(std::mem::take(&mut error.extra_activity).into_vec());
            error.extra_activity = extra.into_boxed_slice();
            Err(error)
        }
    }
}

/// Attach panel legs to a final-leg outcome (live
/// legs record at stream end with the judge row).
pub(crate) fn attach_legs_outcome(
    result: Result<crate::forward::stream::SendOutcome, Box<ForwardError>>,
    legs: Vec<ActivityLeg>,
) -> Result<crate::forward::stream::SendOutcome, Box<ForwardError>> {
    use crate::forward::stream::SendOutcome;
    match result {
        Ok(SendOutcome::Live(mut live)) => {
            let mut extra = legs;
            extra.extend(std::mem::take(&mut live.extra_activity));
            live.extra_activity = extra;
            Ok(SendOutcome::Live(live))
        }
        Ok(SendOutcome::Buffered(reply)) => {
            attach_legs(Ok(*reply), legs).map(|reply| SendOutcome::Buffered(Box::new(reply)))
        }
        Err(error) => {
            attach_legs(Err(error), legs).map(|reply| SendOutcome::Buffered(Box::new(reply)))
        }
    }
}

pub(crate) struct PanelLeg {
    pub(crate) index: usize,
    pub(crate) duration_ms: i64,
    pub(crate) outcome: Result<UpstreamReply, Box<ForwardError>>,
    pub(crate) text: String,
    pub(crate) ok: bool,
}

/// Fusion driver (Go `handleFusionChat`, cap 5 + judge per
/// Jayden): availability-filter, cap with named skip log,
/// parallel buffered panel legs under quorum/grace/hard
/// collector, anonymized judge prompt on the original body
/// (stream/tools restored), per-leg activity + judge row.
/// One fusion combo execution: combo + catalogs + config.
pub(crate) struct FusionJob<'a> {
    pub(crate) combo: &'a router_core::config_store::Combo,
    pub(crate) combos: &'a [router_core::config_store::Combo],
    pub(crate) cfg: &'a ComboExecCfg,
    pub(crate) raw: &'a serde_json::Map<String, Value>,
    pub(crate) requested: &'a str,
    pub(crate) live_stream: bool,
}

struct FusionPanel {
    panel: Vec<ModelDef>,
    judge: Option<ModelDef>,
    opts: AttemptOpts,
}

/// Resolve an explicitly configured fusion judge.
/// Empty means panel[0] at dispatch. A `systemone`
/// decision model (jev) can never judge: it is not a
/// chat model, so naming one is a named 400 before any
/// panel quota burns (F2; panel members already exclude
/// the kind). Unresolved stays the existing 502.
pub(crate) fn resolve_judge(
    catalog: &[ModelDef],
    judge_model: &str,
) -> Result<Option<ModelDef>, Box<ForwardError>> {
    if judge_model.is_empty() {
        return Ok(None);
    }
    match failover::resolve_entry(catalog, judge_model) {
        Some(found) if found.kind == "systemone" => Err(forward_error(
            400,
            format!("judge model is a systemone decision model, not a chat model: {judge_model}"),
        )),
        Some(found) => Ok(Some(found.clone())),
        None => Err(forward_error(
            502,
            format!("unresolved judge model: {judge_model}"),
        )),
    }
}

fn resolve_fusion_panel(
    catalog: &[ModelDef],
    job: &FusionJob<'_>,
) -> Result<FusionPanel, Box<ForwardError>> {
    let FusionJob {
        combo,
        combos,
        cfg,
        raw,
        requested: _,
        live_stream: _,
    } = *job;
    if combo.models.iter().all(|m| m.trim().is_empty()) {
        return Err(forward_error(400, "fusion combo has no models".to_string()));
    }
    let queue = failover::combo_queue(combo, catalog, combos).unwrap_or_default();
    let available: Vec<ModelDef> = queue
        .into_iter()
        .filter(|model| {
            !matches!(model.kind.as_str(), "embedding" | "systemone") && !model_disabled(raw, model)
        })
        .collect();
    if available.is_empty() {
        return Err(forward_error(
            503,
            "all fusion combo models are currently disabled or unavailable".to_string(),
        ));
    }
    // Judge resolves even beyond the cap; unresolved is a
    // 502 before any panel quota burns (Go resolves after
    // the panel and clears an unavailable custom judge to
    // panel[0] — classified divergence, scope plan wins).
    let judge = resolve_judge(catalog, &cfg.judge_model)?;
    if let Some(j) = &judge
        && (model_disabled(raw, j) || matches!(j.kind.as_str(), "embedding" | "systemone"))
    {
        return Err(forward_error(
            503,
            format!("fusion judge disabled or unavailable: {}", j.id),
        ));
    }
    let (panel, skipped) =
        crate::forward::executor::select_panel(&available, crate::forward::executor::PANEL_CAP);
    if !skipped.is_empty() {
        tracing::warn!(
            combo = %combo.name,
            cap = crate::forward::executor::PANEL_CAP,
            skipped = %skipped
                .iter()
                .map(failover::model_key)
                .collect::<Vec<_>>()
                .join(", "),
            "fusion panel cap reached; beyond-cap members skipped"
        );
    }
    tracing::info!(
        combo = %combo.name,
        panel = panel.len(),
        judge = %judge.as_ref().map_or_else(|| panel[0].id.clone(), |j| j.id.clone()),
        "fusion panel fan-out (quota amplification: panel legs + judge)"
    );
    let opts = AttemptOpts {
        trigger_override: cfg.fallback_codes.clone(),
        ..AttemptOpts::default()
    };
    Ok(FusionPanel { panel, judge, opts })
}

async fn run_panel_legs(
    ctx: ForwardCtx<'_>,
    body: &router_translator::value::Value,
    panel: &[ModelDef],
) -> (BTreeMap<usize, PanelLeg>, i64) {
    let ForwardCtx {
        state,
        caller_headers,
        catalog: _,
        hook_run,
        warp_budget,
        disable_fallback,
    } = ctx;
    let panel_body = crate::forward::executor::panel_body(body);
    let mut joinset = tokio::task::JoinSet::new();
    for (index, model) in panel.iter().enumerate() {
        let state = state.clone();
        let headers = caller_headers.clone();
        let model = model.clone();
        let leg_body = panel_body.clone();
        let leg_hooks = hook_run.clone();
        let leg_budget = warp_budget.clone();
        joinset.spawn(async move {
            let started = std::time::Instant::now();
            // Panel legs never commit live (answers
            // must complete before judging); the final
            // leg streams.
            let outcome = match send_once(
                &state,
                &headers,
                &model,
                leg_body,
                &leg_hooks,
                &leg_budget,
                crate::forward::send::SendPolicy::new(false, disable_fallback),
            )
            .await
            {
                Ok(outcome) => outcome.drain_buffered().await,
                Err(error) => Err(error),
            };
            let duration_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
            let (text, ok) = match &outcome {
                Ok(reply) if reply.status < 400 => {
                    let text = crate::forward::executor::extract_panel_text(&reply.body);
                    let ok = !text.trim().is_empty()
                        && failover::envelope_error(&reply.body, reply.content_type.as_deref())
                            .is_none()
                        && failover::peek_stream_error(&reply.body, reply.content_type.as_deref())
                            .is_empty();
                    (text, ok)
                }
                _ => (String::new(), false),
            };
            PanelLeg {
                index,
                duration_ms,
                outcome,
                text,
                ok,
            }
        });
    }
    let start_ms = now_ms();
    let mut collector = crate::forward::executor::PanelCollector::new(
        panel.len(),
        crate::forward::executor::FUSION_MIN_PANEL,
        crate::forward::executor::FUSION_GRACE_MS,
        crate::forward::executor::FUSION_HARD_MS,
        start_ms,
    );
    let mut settled: BTreeMap<usize, PanelLeg> = BTreeMap::new();
    while !joinset.is_empty() && !collector.expired(now_ms()) {
        let wait = (collector.next_deadline() - now_ms()).max(0);
        match tokio::time::timeout(
            std::time::Duration::from_millis(u64::try_from(wait).unwrap_or(0)),
            joinset.join_next(),
        )
        .await
        {
            Ok(Some(Ok(leg))) => {
                let done = collector.on_settled(leg.ok, now_ms());
                settled.insert(leg.index, leg);
                if done {
                    break;
                }
            }
            Ok(Some(Err(_))) => {
                if collector.on_settled(false, now_ms()) {
                    break;
                }
            }
            Ok(None) | Err(_) => break,
        }
    }
    joinset.abort_all();
    (settled, now_ms() - start_ms)
}

type LegSummary = (
    Vec<ActivityLeg>,
    Vec<(String, String)>,
    Vec<ModelDef>,
    Option<(hooks::HookRejection, ModelDef)>,
    Option<(usize, UpstreamReply)>,
);

/// Detailed-log leg for a panel member that never settled.
fn unsettled_leg(model: &ModelDef, index: usize, elapsed_ms: i64) -> ActivityLeg {
    ActivityLeg {
        model: super::auth::published_model_id(model),
        upstream: model.source.clone(),
        duration_ms: elapsed_ms,
        status: "error".to_string(),
        context_window: (model.context_window > 0).then_some(model.context_window),
        max_output_tokens: (model.max_tokens > 0).then_some(model.max_tokens),
        upstream_error: "panel leg did not settle".to_string(),
        attempt_index: i64::try_from(index + 1).unwrap_or(0),
        ..Default::default()
    }
}

fn summarize_legs(
    state: &std::sync::Arc<AppState>,
    panel: &[ModelDef],
    settled: &mut BTreeMap<usize, PanelLeg>,
    elapsed_ms: i64,
) -> LegSummary {
    let mut legs: Vec<ActivityLeg> = Vec::new();
    let mut answers: Vec<(String, String)> = Vec::new();
    let mut answer_models: Vec<ModelDef> = Vec::new();
    let mut hook_refusal: Option<(hooks::HookRejection, ModelDef)> = None;
    let mut single_reply: Option<(usize, UpstreamReply)> = None;
    for (index, model) in panel.iter().enumerate() {
        match settled.remove(&index) {
            Some(leg) => {
                let (usage, status_code) = match &leg.outcome {
                    Ok(reply) => (
                        usage_from_reply(reply),
                        (reply.status >= 400).then_some(i64::from(reply.status)),
                    ),
                    Err(error) => (None, Some(error.status)),
                };
                let cost = leg
                    .outcome
                    .as_ref()
                    .map_or(0.0, |reply| activity_cost(state, reply, usage));
                legs.push(ActivityLeg {
                    model: super::auth::published_model_id(model),
                    upstream: model.source.clone(),
                    connection_id: match &leg.outcome {
                        Ok(reply) => reply.connection_id.clone(),
                        Err(error) => error.connection_id.clone(),
                    },
                    input_tokens: usage.map_or(0, |u| u.input),
                    output_tokens: usage.map_or(0, |u| u.output),
                    cached_tokens: usage.map_or(0, |u| u.cached),
                    cost,
                    duration_ms: leg.duration_ms,
                    status: if leg.ok { "ok" } else { "error" }.to_string(),
                    status_code,
                    context_window: (model.context_window > 0).then_some(model.context_window),
                    max_output_tokens: (model.max_tokens > 0).then_some(model.max_tokens),
                    upstream_error: match &leg.outcome {
                        Ok(reply) if reply.status >= 400 => {
                            crate::upstream_error_parts(&reply.body, false).0
                        }
                        Ok(_) => String::new(),
                        Err(error) => error.message.clone(),
                    },
                    response_headers: match &leg.outcome {
                        Ok(reply) => reply.headers.clone(),
                        Err(_) => BTreeMap::new(),
                    },
                    attempt_index: i64::try_from(index + 1).unwrap_or(0),
                    warp_routed: match &leg.outcome {
                        Ok(reply) => reply.warp_routed(),
                        Err(error) => error.warp_routed,
                    },
                    egress: match &leg.outcome {
                        Ok(reply) => reply.egress.clone(),
                        Err(error) => error.egress.clone(),
                    },
                    provider_request_payload: match &leg.outcome {
                        Ok(reply) => reply.provider_request_payload.clone(),
                        Err(error) => error.provider_request_payload.clone(),
                    },
                    provider_response_payload: match &leg.outcome {
                        Ok(reply) => {
                            String::from_utf8_lossy(&reply.body[..reply.body.len().min(1_100_000)])
                                .into_owned()
                        }
                        Err(_) => String::new(),
                    },
                    provider_request_headers: match &leg.outcome {
                        Ok(reply) => reply.provider_request_headers.clone(),
                        Err(error) => error.provider_request_headers.clone(),
                    },
                    ..Default::default()
                });
                if hook_refusal.is_none()
                    && let Err(error) = &leg.outcome
                    && let Some(rejection) = &error.hook
                {
                    hook_refusal = Some(((**rejection).clone(), model.clone()));
                }
                if leg.ok {
                    answers.push((failover::model_key(model), leg.text));
                    answer_models.push(model.clone());
                    if let Ok(reply) = &leg.outcome {
                        single_reply = Some((index, reply.clone()));
                    }
                }
            }
            None => legs.push(unsettled_leg(model, index, elapsed_ms)),
        }
    }
    (legs, answers, answer_models, hook_refusal, single_reply)
}

pub(crate) async fn fusion_driver(
    ctx: ForwardCtx<'_>,
    body: &router_translator::value::Value,
    job: &FusionJob<'_>,
) -> Result<crate::forward::stream::SendOutcome, Box<ForwardError>> {
    let FusionPanel {
        panel,
        judge,
        mut opts,
    } = resolve_fusion_panel(ctx.catalog, job)?;
    opts.live_stream = job.live_stream;
    if panel.len() == 1 {
        return attempt_driver(ctx, body, panel, job.requested, &opts).await;
    }
    let (mut settled, elapsed_ms) = run_panel_legs(ctx.clone(), body, &panel).await;
    let (mut legs, answers, answer_models, hook_refusal, single_reply) =
        summarize_legs(ctx.state, &panel, &mut settled, elapsed_ms);
    // A pre-hook verdict on any panel leg is terminal for
    // the turn (legs already dialed in parallel record as
    // activity; no judge dispatch follows a refusal).
    if let Some((rejection, model)) = hook_refusal {
        let mut error = hook_forward_error(rejection, &model);
        error.extra_activity = legs.into_boxed_slice();
        return Err(error);
    }
    if answers.is_empty() {
        let mut error = forward_error(503, "all fusion panel models failed".to_string());
        error.extra_activity = legs.into_boxed_slice();
        return Err(error);
    }
    if answers.len() == 1 {
        // One answer: serve panel reply directly, no second
        // dispatch / double quota. Its leg is the main row.
        if let Some((index, reply)) = single_reply {
            legs.remove(index);
            return attach_legs_outcome(
                Ok(crate::forward::stream::SendOutcome::Buffered(Box::new(
                    reply,
                ))),
                legs,
            );
        }
        let result = attempt_driver(ctx, body, answer_models, job.requested, &opts).await;
        return attach_legs_outcome(result, legs);
    }
    let judge_model = judge.unwrap_or_else(|| answer_models[0].clone());
    let judge_body = crate::forward::executor::append_user_turn(
        body,
        &crate::forward::executor::build_judge_prompt(&answers),
    );
    let result = attempt_driver(ctx, &judge_body, vec![judge_model], job.requested, &opts).await;
    attach_legs_outcome(result, legs)
}

/// System One evaluation target. Production is the Zen
/// listing `systemone` endpoint at the recorded 8s bound;
/// tests point it at a loopback stub upstream (F2 eval
/// proof) with a short timeout for the fail-open leg.
/// No config/env surface: the override is internal only.
pub(crate) struct SmartEvaluator {
    pub(crate) endpoint: Option<String>,
    pub(crate) timeout_ms: u64,
}

impl Default for SmartEvaluator {
    fn default() -> Self {
        Self {
            endpoint: None,
            timeout_ms: crate::forward::executor::SMART_TIMEOUT_MS,
        }
    }
}

/// System One evaluation via the Zen fingerprint client +
/// identity snapshot. Only the latest user turn (capped)
/// leaves the router; latency/decision logged, never the
/// state text. Every failure is `None` (fail open).
pub(crate) async fn systemone_eval(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    router: &ModelDef,
    state_text: &str,
    criteria: &router_translator::value::Value,
    evaluator: &SmartEvaluator,
) -> Option<crate::forward::executor::SmartChoice> {
    let started = std::time::Instant::now();
    let caller: BTreeMap<String, Vec<String>> = caller_headers
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|v| (k.as_str().to_string(), vec![v.to_string()]))
        })
        .collect();
    let headers = {
        let mut store = state.store.lock().await;
        store.opencode_headers(Some(&caller), false, now_ms())
    };
    let mut headers: BTreeMap<String, String> = headers
        .into_iter()
        .map(|(k, v)| (k.to_lowercase(), v))
        .collect();
    headers.insert("content-type".to_string(), "application/json".to_string());
    let criteria: Value = serde_json::from_str(&criteria.to_json_string()).ok()?;
    let payload = json!({
        "model": router.id,
        "state": state_text,
        "questions": {
            "route": {
                "type": "choice",
                "instructions": "Which of these configured models is the most appropriate for this request?",
                "criteria": criteria,
            }
        }
    });
    let client = router_providers::fingerprint::bun_client().ok()?;
    let url = evaluator
        .endpoint
        .clone()
        .unwrap_or_else(|| endpoint(ZEN_LISTING_BASE_URL, "systemone"));
    let response = client
        .post(url)
        .timeout(std::time::Duration::from_millis(evaluator.timeout_ms))
        .headers(to_header_map(&headers))
        .body(payload.to_string())
        .send()
        .await
        .ok()?;
    let status = response.status().as_u16();
    let body = response.bytes().await.ok()?;
    let choice = if status == 200 {
        crate::forward::executor::parse_smart_answer(&body)
    } else {
        None
    };
    tracing::info!(
        router = %router.id,
        status,
        latency_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
        decision = choice.as_ref().map_or("none", |c| c.choice.as_str()),
        "smart-router systemone evaluation"
    );
    choice
}

struct SmartRun<'a> {
    queue: Vec<ModelDef>,
    keys: Vec<String>,
    combo_name: &'a str,
    session: String,
    per_turn: bool,
    threshold: f64,
    evaluator: &'a SmartEvaluator,
}

impl SmartRun<'_> {
    fn by_keys(&self, ordered: &[String]) -> Vec<ModelDef> {
        ordered
            .iter()
            .filter_map(|key| {
                self.queue
                    .iter()
                    .find(|model| failover::model_key(model) == *key)
                    .cloned()
            })
            .collect()
    }

    fn pin_first(&self, model: &str) -> Vec<ModelDef> {
        let mut ordered = vec![model.to_string()];
        ordered.extend(self.keys.iter().filter(|k| *k != model).cloned());
        self.by_keys(&ordered)
    }

    fn pin_of(&self, model: &str) -> Option<(String, String, String)> {
        (!self.per_turn && !self.session.is_empty() && !model.is_empty()).then(|| {
            (
                self.combo_name.to_string(),
                self.session.clone(),
                model.to_string(),
            )
        })
    }
}

async fn evaluate_smart(
    ctx: ForwardCtx<'_>,
    body: &router_translator::value::Value,
    combo: &router_core::config_store::Combo,
    cfg: &ComboExecCfg,
    keys: &[String],
    evaluator: &SmartEvaluator,
) -> Option<crate::forward::executor::SmartChoice> {
    let ForwardCtx {
        state,
        caller_headers,
        catalog,
        hook_run: _,
        warp_budget: _,
        disable_fallback: _,
    } = ctx;
    let router_id = if cfg.router_model.is_empty() {
        crate::forward::executor::SMART_DEFAULT_ROUTER
    } else {
        cfg.router_model.as_str()
    };
    let Some(router) = failover::resolve_entry(catalog, router_id) else {
        tracing::warn!(
            combo = %combo.name,
            router = %router_id,
            "smart-router router model unresolved in catalog; fail open to stored order"
        );
        return None;
    };
    let state_text = crate::forward::executor::truncate_smart_state(
        &crate::forward::executor::extract_smart_state(body),
    );
    if state_text.is_empty() {
        return None;
    }
    let criteria = crate::forward::executor::build_smart_criteria(keys);
    systemone_eval(
        state,
        caller_headers,
        router,
        &state_text,
        &criteria,
        evaluator,
    )
    .await
}

async fn smart_pinned(
    ctx: ForwardCtx<'_>,
    body: &router_translator::value::Value,
    combo: &router_core::config_store::Combo,
    cfg: &ComboExecCfg,
    run: &SmartRun<'_>,
    pinned: &str,
) -> (Vec<ModelDef>, Option<(String, String, String)>) {
    let state = ctx.state;
    let threshold = run.threshold;
    {
        if let Some(choice) = evaluate_smart(ctx, body, combo, cfg, &run.keys, run.evaluator).await
        {
            let conf = choice.confidence.unwrap_or(-1.0);
            if choice.choice != pinned && run.keys.contains(&choice.choice) && conf >= threshold {
                if let Ok(mut store) = state.smart_sticky.lock() {
                    store.set(&combo.name, &run.session, &choice.choice, now_ms());
                }
                tracing::info!(
                    combo = %combo.name,
                    from = %pinned,
                    to = %choice.choice,
                    confidence = conf,
                    threshold,
                    "smart-router switch"
                );
                let ordered =
                    crate::forward::executor::order_by_smart_choice(&run.keys, Some(&choice));
                return (run.by_keys(&ordered), run.pin_of(&choice.choice));
            }
        }
        tracing::info!(combo = %combo.name, model = %pinned, "smart-router retained pin");
        (run.pin_first(pinned), run.pin_of(pinned))
    }
}

/// Smart ordering (Go `applySmartRouting`): strict pin
/// without evaluation, smart-switch re-evaluation above the
/// confidence floor, fresh/per-turn evaluation, every
/// failure fails open to stored order (or the retained pin).
/// Member ids are canonical model keys (Go orders stored
/// strings; classified divergence).
pub(crate) async fn smart_order(
    ctx: ForwardCtx<'_>,
    body: &router_translator::value::Value,
    combo: &router_core::config_store::Combo,
    queue: Vec<ModelDef>,
    cfg: &ComboExecCfg,
) -> (Vec<ModelDef>, Option<(String, String, String)>) {
    smart_order_with(ctx, body, combo, queue, cfg, &SmartEvaluator::default()).await
}

/// [`smart_order`] against an explicit evaluator target
/// (stub upstream in tests; production via `smart_order`).
pub(crate) async fn smart_order_with(
    ctx: ForwardCtx<'_>,
    body: &router_translator::value::Value,
    combo: &router_core::config_store::Combo,
    queue: Vec<ModelDef>,
    cfg: &ComboExecCfg,
    evaluator: &SmartEvaluator,
) -> (Vec<ModelDef>, Option<(String, String, String)>) {
    let ForwardCtx {
        state,
        caller_headers,
        catalog: _,
        hook_run: _,
        warp_budget: _,
        disable_fallback: _,
    } = ctx;
    if queue.len() <= 1 {
        return (queue, None);
    }
    let keys: Vec<String> = queue.iter().map(failover::model_key).collect();
    let policy = if cfg.smart_policy.is_empty() {
        "smart"
    } else {
        cfg.smart_policy.as_str()
    };
    let session_sticky = cfg.session_sticky.unwrap_or(true);
    let per_turn = policy == "per-turn" || !session_sticky;
    let header_map: BTreeMap<String, String> = caller_headers
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|v| (k.as_str().to_lowercase(), v.to_string()))
        })
        .collect();
    let session = crate::forward::executor::session_id(&header_map, body);
    let threshold = crate::forward::executor::smart_threshold(policy, cfg.confidence_threshold);
    let pinned = if !per_turn && !session.is_empty() {
        state
            .smart_sticky
            .lock()
            .map_or(String::new(), |mut store| {
                store.get(&combo.name, &session, &keys, now_ms())
            })
    } else {
        String::new()
    };
    let run = SmartRun {
        queue,
        keys,
        combo_name: &combo.name,
        session,
        per_turn,
        threshold,
        evaluator,
    };
    if !pinned.is_empty() && policy == "strict" {
        tracing::info!(combo = %combo.name, model = %pinned, "smart-router strict lock");
        return (run.pin_first(&pinned), run.pin_of(&pinned));
    }
    if !pinned.is_empty() {
        return smart_pinned(ctx, body, combo, cfg, &run, &pinned).await;
    }
    let Some(choice) = evaluate_smart(ctx, body, combo, cfg, &run.keys, evaluator).await else {
        return (run.queue, None);
    };
    if !run.keys.contains(&choice.choice) {
        return (run.queue, None);
    }
    let conf = choice.confidence.unwrap_or(-1.0);
    if threshold > 0.0 && conf < threshold {
        tracing::info!(
            combo = %combo.name,
            confidence = conf,
            threshold,
            "smart-router below threshold; stored order"
        );
        return (run.queue, None);
    }
    if !per_turn
        && !run.session.is_empty()
        && let Ok(mut store) = state.smart_sticky.lock()
    {
        store.set(&combo.name, &run.session, &choice.choice, now_ms());
    }
    tracing::info!(
        combo = %combo.name,
        model = %choice.choice,
        confidence = conf,
        "smart-router selected"
    );
    let ordered = crate::forward::executor::order_by_smart_choice(&run.keys, Some(&choice));
    (run.by_keys(&ordered), run.pin_of(&choice.choice))
}
