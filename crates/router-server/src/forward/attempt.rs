//! Per-attempt forward driver.

use crate::{
    AppState, AttemptOpts, BTreeMap, BTreeSet, CallerHeaders, ForwardError, HookRun, ModelDef,
    Mutex, RtkSavings, UpstreamReply, Value, clear_smart_pin, failover, fetch_catalog,
    forward_error, forward_error_for, fusion_driver, keys, now_ms, parse_combo_exec_cfg,
    raw_config_map, send_once, smart_order, stored_snapshot, tokensaver, upstream_error_parts,
};

/// Per-request forward context shared by the attempt,
/// fusion and smart drivers.
#[derive(Clone, Copy)]
pub(crate) struct ForwardCtx<'a> {
    pub(crate) state: &'a std::sync::Arc<AppState>,
    pub(crate) caller_headers: &'a CallerHeaders,
    pub(crate) catalog: &'a [ModelDef],
    pub(crate) hook_run: &'a HookRun,
}

#[allow(clippy::too_many_lines)] // combo execution driver
pub(crate) async fn forward_chat_inner(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    parsed: &router_translator::value::Value,
    identity: Option<&keys::AuthIdentity>,
    hook_run: &HookRun,
) -> (Result<UpstreamReply, Box<ForwardError>>, RtkSavings) {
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
    let mut savings = RtkSavings::default();
    // T1a style savers (Go applyTokenSavers persona order),
    // once per request before combo custom-prompt prefixing;
    // the X-9Router-Token-Saver opt-out header skips them.
    let bypass = caller_headers
        .get("x-9router-token-saver")
        .and_then(|v| v.to_str().ok())
        .is_some_and(tokensaver::token_saver_bypass_value);
    if !bypass {
        let stored = stored_snapshot(state);
        let raw = raw_config_map(&stored);
        // RTK (R6 original-RTK engine; order preserved:
        // RTK before the style savers, once per request,
        // fusion legs never re-run it). Default off
        // (plugin toggle, no intensity levels); when off
        // or nothing compresses the body is untouched.
        if stored.plugins.rtk.enabled {
            let disabled = tokensaver::rtk::config::disabled_from_raw(&raw);
            // R8 merged registry (trusted project -> user
            // -> builtin), stat-cached; untrusted/changed
            // custom sources silently skip.
            let custom = tokensaver::rtk::custom::load_cached(&state.data_dir, &raw);
            let outcome =
                tokensaver::rtk::compress_messages_registry(&body, &disabled, &custom.registry);
            body = outcome.body;
            savings = RtkSavings {
                tokens_saved: outcome.tokens_saved,
                original_tokens: outcome.original_tokens,
                categories: outcome.categories,
            };
        }
        let scopes = tokensaver::resolve_caveman_scopes(raw.get("cavemanScopes"));
        let (caveman_enabled, caveman_level) = tokensaver::caveman_scoped(
            &scopes,
            stored.plugins.caveman.enabled,
            &stored.plugins.caveman.level,
            identity.map_or("", |identity| identity.id.as_str()),
            &requested,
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
        };
        // This lane's bodies are chat-shaped by here (Anthropic
        // and Responses lowered upstream), so the chat injector
        // is the live one; the Claude-slot injector is recorded
        // for the native shape.
        body = tokensaver::apply_style_savers(&body, &cfg, false);
    }
    let Some(combo) = &combo else {
        let ctx = ForwardCtx {
            state,
            caller_headers,
            catalog: &catalog,
            hook_run,
        };
        let result =
            attempt_driver(ctx, &body, Vec::new(), &requested, &AttemptOpts::default()).await;
        return (result, savings);
    };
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
    let rotation = state.combo_rotation.lock().map_or(0, |mut counters| {
        let counter = counters.entry(combo.name.clone()).or_insert(0);
        let current = *counter;
        *counter = counter.wrapping_add(1);
        current
    });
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
    if !failover::strategy_honoured(&strategy) {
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
        if first {
            tracing::warn!(
                combo = %combo.name,
                strategy = %strategy,
                count,
                "combo strategy stored but not honoured yet; fallback: executing stored order (warned once per combo+strategy)"
            );
        }
    }
    let cfg = parse_combo_exec_cfg(&raw, &combo.name);
    if !cfg.custom_prompt.is_empty() {
        // Cheap win: combo customPrompt prefix-injects into
        // the system slot (chat/messages shapes; Anthropic
        // and Responses bodies arrive lowered to chat here).
        let (next, _) =
            crate::forward::executor::inject_prefix_system(&body, &cfg.custom_prompt, false);
        body = next;
    }
    let ctx = ForwardCtx {
        state,
        caller_headers,
        catalog: &catalog,
        hook_run,
    };
    if strategy == "fusion" {
        let result = fusion_driver(
            ctx,
            &body,
            &crate::forward::combo::FusionJob {
                combo,
                combos: &combos,
                cfg: &cfg,
                raw: &raw,
                requested: &requested,
            },
        )
        .await;
        return (result, savings);
    }
    let queue = match failover::combo_queue(combo, &catalog, &combos) {
        Ok(queue) => queue,
        Err(message) => return (Err(forward_error(400, message)), savings),
    };
    let mut opts = AttemptOpts {
        trigger_override: cfg.fallback_codes.clone(),
        sticky_precedence: strategy == "sticky",
        smart_pin: None,
    };
    let queue = if strategy == "smart" {
        let (ordered, pin) = smart_order(ctx, &body, combo, queue, &cfg).await;
        opts.smart_pin = pin;
        ordered
    } else {
        failover::order_queue(
            queue,
            &strategy,
            rotation,
            usize::try_from(sticky_limit).unwrap_or(1),
        )
    };
    let result = attempt_driver(ctx, &body, queue, &requested, &opts).await;
    (result, savings)
}

/// Attempt driver: same-model retry + failover over an
/// ordered queue (empty queue resolves `requested` itself).
#[allow(clippy::too_many_lines)] // attempt driver mirrors bansos forward
pub(crate) async fn attempt_driver(
    ctx: ForwardCtx<'_>,
    parsed: &router_translator::value::Value,
    queue: Vec<ModelDef>,
    requested: &str,
    opts: &AttemptOpts,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let ForwardCtx {
        state,
        caller_headers,
        catalog,
        hook_run,
    } = ctx;
    let model = if let Some(first) = queue.first() {
        first.clone()
    } else if let Some(found) = failover::resolve_entry(catalog, requested) {
        found.clone()
    } else {
        return Err(forward_error(400, format!("unknown model: {requested}")));
    };

    let security_owned = stored_snapshot(state).security;
    let security = &security_owned;
    let allowed = failover::failover_allowed(
        caller_headers
            .get("x-9router-no-failover")
            .and_then(|v| v.to_str().ok()),
        security,
    );
    let mut tried: BTreeSet<String> = BTreeSet::from([failover::model_key(&model)]);
    let (needs_tools, needs_vision, _, _) = failover::capability(parsed, &model);
    for candidate in catalog {
        if failover::capability(parsed, candidate).2 {
            tried.insert(failover::model_key(candidate));
        }
    }
    let mut current = model.clone();
    let mut transient: Option<Box<ForwardError>> = None;
    let cooling = |state: &AppState| {
        state
            .cooldowns
            .lock()
            .map_or_else(|_| BTreeSet::new(), |mut c| c.cooling_ids(now_ms()))
    };
    let advance = |next: ModelDef, current: &mut ModelDef, tried: &mut BTreeSet<String>| {
        tried.insert(failover::model_key(&next));
        *current = next;
    };
    if allowed && !opts.sticky_precedence && failover::capability(parsed, &current).2 {
        let what = failover::capability(parsed, &current).3;
        transient = Some(forward_error_for(
            &current,
            400,
            format!("model {} does not support {what}", current.id),
        ));
        if let Some(next) = failover::select_failover(
            &current,
            catalog,
            &tried,
            security,
            true,
            &queue,
            &cooling(state),
        ) {
            advance(next, &mut current, &mut tried);
        }
    }
    if allowed && !opts.sticky_precedence && current.id == model.id {
        let remaining = state.cooldowns.lock().map_or(0, |mut c| {
            if c.is_cooling_down(&failover::model_key(&current), now_ms()) {
                c.remaining_ms(&failover::model_key(&current), now_ms())
            } else {
                0
            }
        });
        if remaining > 0 {
            let mut error = forward_error_for(
                &current,
                429,
                "model is cooling down after a recent rate limit; retry shortly or pick another model"
                    .to_string(),
            );
            error.retry_after_ms = remaining;
            transient = Some(error);
            if let Some(next) = failover::select_failover(
                &current,
                catalog,
                &tried,
                security,
                true,
                &queue,
                &cooling(state),
            ) {
                advance(next, &mut current, &mut tried);
            }
        }
    }

    let attempts = failover::max_attempts(queue.len());
    for attempt in 0..=attempts {
        if current.id != model.id || attempt > 0 {
            tracing::warn!(
                from = %model.id,
                to = %current.id,
                attempt,
                status = transient.as_ref().map_or(0, |e| e.status),
                "upstream rejected - fallback used"
            );
        }
        if !failover::upstream_allowed(security, &current.source) {
            let message = if security.allowed_upstreams.is_empty() {
                "strict security mode blocks external LLM requests until security.allowedUpstreams explicitly permits a provider"
                    .to_string()
            } else {
                format!(
                    "upstream {:?} is not allowed by strict security policy",
                    current.source
                )
            };
            let mut error = forward_error_for(&current, 403, message);
            error.typ = "security_policy_error".to_string();
            return Err(error);
        }

        let mut reply =
            match send_once(state, caller_headers, &current, parsed.clone(), hook_run).await {
                Ok(reply) => reply,
                // Hook verdict/blocking failure is terminal:
                // no failover, no account park (Go
                // IsHookRejection).
                Err(error) if error.hook.is_some() => return Err(error),
                Err(error) => {
                    transient = Some(forward_error_for(&current, 502, error.message));
                    clear_smart_pin(state, opts, &current);
                    match failover::select_failover(
                        &current,
                        catalog,
                        &tried,
                        security,
                        allowed,
                        &queue,
                        &cooling(state),
                    ) {
                        Some(next) => {
                            advance(next, &mut current, &mut tried);
                            continue;
                        }
                        None => break,
                    }
                }
            };

        // Same-model retry on 429/5xx within the total wait budget.
        let mut waited_ms: i64 = 0;
        for retry in 0..stored_snapshot(state).retry.max_retries {
            let decision = failover::retry_decision(failover::RetryInput {
                allowed,
                status: i64::from(reply.status),
                x_should_retry: reply.headers.get("x-should-retry").map(String::as_str),
                retry_after: reply.headers.get("retry-after").map_or("", String::as_str),
                retry_after_ms_header: reply
                    .headers
                    .get("retry-after-ms")
                    .map_or("", String::as_str),
                retry_index: retry,
                waited_ms,
                max_timeout_seconds: stored_snapshot(state).retry.max_timeout_seconds,
            });
            let Some((retry_ms, wait_ms)) = decision else {
                break;
            };
            tracing::warn!(
                model = %current.id,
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
            match send_once(state, caller_headers, &current, parsed.clone(), hook_run).await {
                Ok(next_reply) => {
                    reply = next_reply;
                }
                Err(error) if error.hook.is_some() => return Err(error),
                Err(_) => {
                    reply = UpstreamReply {
                        status: 502,
                        content_type: None,
                        headers: BTreeMap::new(),
                        body: Vec::new(),
                        model_id: current.id.clone(),
                        source: current.source.clone(),
                        responses_wire: false,
                        extra_activity: Vec::new(),
                        guardrail_stream_block: false,
                    };
                    break;
                }
            }
        }

        if reply.status >= 400 {
            let (mut err_msg, err_code) = upstream_error_parts(&reply.body, security.strict());
            if err_msg.is_empty() {
                err_msg = format!("upstream returned HTTP {}", reply.status);
            }
            if err_code == "PAID_MODEL_AUTH_REQUIRED" {
                let mut error = forward_error_for(
                    &current,
                    401,
                    format!(
                        "{} is a paid {} model and needs a signed-in account with credits or a BYOK route (set KILO_API_KEY, or kiloApiKey + kiloModels in ~/.9router-rs/config.json, then restart). Anonymous access only covers free models, rate-limited per IP.",
                        current.id, current.source
                    ),
                );
                error.typ = "authentication_error".to_string();
                return Err(error);
            }
            if let Some(triggers) = &opts.trigger_override
                && !crate::forward::executor::trigger_advances(i64::from(reply.status), triggers)
            {
                return Err(forward_error_for(
                    &current,
                    i64::from(reply.status),
                    err_msg,
                ));
            }
            let classified = failover::transient_classify(
                i64::from(reply.status),
                &err_code,
                &err_msg,
                needs_tools,
                needs_vision,
                reply.headers.get("retry-after").map_or("", String::as_str),
                reply
                    .headers
                    .get("retry-after-ms")
                    .map_or("", String::as_str),
            )
            .or_else(|| {
                opts.trigger_override.as_ref().map(|_| failover::Transient {
                    wait_ms: 0,
                    mark: failover::MarkAction::None,
                })
            });
            let Some(classified) = classified else {
                return Err(forward_error_for(
                    &current,
                    i64::from(reply.status),
                    err_msg,
                ));
            };
            clear_smart_pin(state, opts, &current);
            let wait_ms = state
                .cooldowns
                .lock()
                .map_or(classified.wait_ms.max(0), |mut c| {
                    c.apply_mark(&failover::model_key(&current), classified, now_ms())
                });
            let mut error = forward_error_for(&current, i64::from(reply.status), err_msg);
            error.retry_after_ms = wait_ms;
            transient = Some(error);
            match failover::select_failover(
                &current,
                catalog,
                &tried,
                security,
                allowed,
                &queue,
                &cooling(state),
            ) {
                Some(next) => {
                    advance(next, &mut current, &mut tried);
                    continue;
                }
                None => break,
            }
        }

        if let Some(message) = failover::envelope_error(&reply.body, reply.content_type.as_deref())
        {
            transient = Some(forward_error_for(&current, 502, message));
            clear_smart_pin(state, opts, &current);
            match failover::select_failover(
                &current,
                catalog,
                &tried,
                security,
                allowed,
                &queue,
                &cooling(state),
            ) {
                Some(next) => {
                    advance(next, &mut current, &mut tried);
                    continue;
                }
                None => break,
            }
        }
        let peeked = failover::peek_stream_error(&reply.body, reply.content_type.as_deref());
        if !peeked.is_empty() {
            transient = Some(forward_error_for(&current, 502, peeked));
            clear_smart_pin(state, opts, &current);
            match failover::select_failover(
                &current,
                catalog,
                &tried,
                security,
                allowed,
                &queue,
                &cooling(state),
            ) {
                Some(next) => {
                    advance(next, &mut current, &mut tried);
                    continue;
                }
                None => break,
            }
        }
        return Ok(reply);
    }
    match transient {
        Some(error) => Err(error),
        None => Err(forward_error(
            502,
            "no upstream candidates left".to_string(),
        )),
    }
}
