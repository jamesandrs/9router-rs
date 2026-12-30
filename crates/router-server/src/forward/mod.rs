//! Chat completions handler and the forward driver.

pub(crate) mod attempt;
pub(crate) mod auth;
pub(crate) mod combo;
pub(crate) mod custom;
pub mod executor;
pub(crate) mod media;
pub(crate) mod media_multipart;
pub(crate) mod reply;
pub(crate) mod send;

use crate::{
    ActivityLeg, AppState, AuthLane, CallerHeaders, ForwardError, HookRun, HttpRequest,
    HttpResponse, Response, State, StatusCode, TtValue, UpstreamReply, Value, activity,
    authenticate, body_stream_flag, catalog_snapshot, dashboard, error_response, failover,
    forward_chat_inner, forward_error, governance, governance_error, governance_refusal,
    guardrail_block_error, guardrails, guardrails_apply_chat, guardrails_enabled_now,
    guardrails_outbound, guardrails_outbound_block_response, guardrails_outbound_stream,
    guardrails_stream_precommit_response, header, hook_forward_error_parts,
    hook_rejection_response, hook_run, hooks, is_event_stream, keys, now_ms, parse_request_body,
    pricing_seed, transform_chat_reply,
};

pub(crate) async fn chat_completions(
    req: HttpRequest,
    State(state): State,
    caller_headers: CallerHeaders,
    body: String,
) -> Response {
    let started = std::time::Instant::now();
    let identity = match authenticate(&state, &req, AuthLane::OpenAi, body_stream_flag(&body)) {
        Ok(identity) => identity,
        Err(refusal) => return *refusal,
    };
    let (body, inbound_guard) = match guardrails_apply_chat(&state, identity.as_ref(), body) {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    let Some(parsed) = parse_request_body(&body) else {
        return error_response(400, "", "invalid request body", 0);
    };
    match forward_chat(
        &state,
        &caller_headers,
        &parsed,
        "chat",
        started,
        identity.as_ref(),
        &inbound_guard,
    )
    .await
    {
        Ok(reply) => {
            // CPU-bound wire translation (responses decode, tool
            // filter) off the async workers.
            let request = parsed.clone();
            let (status, content_type, body) =
                tokio::task::spawn_blocking(move || transform_chat_reply(reply, &request))
                    .await
                    .unwrap_or_else(|_| {
                        (
                            502,
                            Some("application/json".to_string()),
                            br#"{"error":{"message":"translation failed","type":"api_error"}}"#
                                .to_vec(),
                        )
                    });
            reply_response(status, content_type.as_deref(), body)
        }
        Err(e) if e.governance.is_some() => {
            governance_refusal(AuthLane::OpenAi, e.governance.as_deref().unwrap())
        }
        Err(e) if e.hook.is_some() => hook_rejection_response(&e),
        Err(e) if e.guardrail_stream_precommit => guardrails_stream_precommit_response(),
        Err(e) if e.guardrail_blocked => guardrails_outbound_block_response(),
        Err(e) => error_response(e.status, &e.typ, &e.message, e.retry_after_ms),
    }
}

pub(crate) fn reply_response(status: u16, content_type: Option<&str>, body: Vec<u8>) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = HttpResponse::build(status);
    if let Some(content_type) = content_type
        && let Ok(value) = header::HeaderValue::from_str(content_type)
    {
        builder.insert_header((header::CONTENT_TYPE, value));
        if content_type.contains("text/event-stream") {
            // SSE must never sit in a proxy/browser buffer
            // (Snap stream audit: flush/keepalive headers).
            builder.insert_header((header::CACHE_CONTROL, "no-cache, no-transform"));
            builder.insert_header(("x-accel-buffering", "no"));
        }
    }
    builder.body(body)
}

/// Resolve the model/combo and forward one chat-shaped body with
/// same-model retry (429/5xx, Retry-After/backoff within the
/// stored retry budget) and failover (combo order, else
/// closest-shape pick), per bansos `forward`. Decision cores are
/// recorded in `porting/README.md`.
/// One calculation: the ledger cost is the seed estimate over
/// the pricing token counts; free and unpriced turns record
/// zero, as does a non-finite total.
pub(crate) fn activity_cost(
    state: &AppState,
    reply: &UpstreamReply,
    usage: Option<dashboard::TokenUsage>,
) -> f64 {
    usage.map_or(0.0, |u| {
        pricing_seed(state, &reply.source, &reply.model_id)
            .estimate(router_core::pricing::TokenCounts {
                prompt_tokens: u.input,
                completion_tokens: u.output,
                cached_tokens: u.cached,
                cache_creation_tokens: u.cache_creation,
                cache_creation_1h_tokens: u.cache_creation_1h,
                reasoning_tokens: u.reasoning,
            })
            .map_or(
                0.0,
                |(_, total)| if total.is_finite() { total } else { 0.0 },
            )
    })
}

/// V2 context ceiling for one governed key: resolve the
/// catalog entry's window/output allowance and trim or
/// refuse. Ungoverned keys return `None` (original body
/// forwards byte-identical).
fn context_trim(
    state: &std::sync::Arc<AppState>,
    identity: Option<&keys::AuthIdentity>,
    requested: &str,
    parsed: &router_translator::value::Value,
) -> Result<Option<router_translator::value::Value>, Box<ForwardError>> {
    let Some(id) = identity.filter(|id| id.governance.context_limit > 0) else {
        return Ok(None);
    };
    let catalog = catalog_snapshot(state);
    let entry = failover::resolve_entry(&catalog, requested);
    let (model_window, model_max_output) =
        entry.map_or((0, 0), |m| (m.context_window, m.max_tokens));
    governance::context::apply_context_limit(
        parsed,
        id.governance.context_limit,
        model_window,
        model_max_output,
    )
    .map_err(|denial| governance_error(denial, requested))
}

/// Forward + activity recording: in-flight registration while
/// the attempt driver runs, then one completed/error event
/// (`recordCompletion`/`recordError` in the original).
pub(crate) async fn forward_chat(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    parsed: &router_translator::value::Value,
    kind: &str,
    started: std::time::Instant,
    identity: Option<&keys::AuthIdentity>,
    inbound_guard: &guardrails::InboundGuard,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let (api_key_id, api_key_name, api_key_display) = identity.map_or_else(
        || (String::new(), String::new(), String::new()),
        |identity| {
            (
                identity.id.clone(),
                identity.name.clone(),
                identity.display.clone(),
            )
        },
    );
    let requested = parsed
        .get("model")
        .and_then(|m| m.as_str())
        .unwrap_or("big-pickle")
        .to_string();
    let client = dashboard::detect_harness(
        caller_headers
            .get("x-9router-client")
            .and_then(|v| v.to_str().ok()),
        caller_headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok()),
    );
    // Governance gate pre-dial: denial = terminal lane
    // error, no flight/activity row, upstream never dialed.
    // The permit holds the concurrency slot for the whole
    // forward (streaming included; replies are buffered).
    // Order: allowlist -> session caps -> quota/budget
    // -> context -> TPM -> concurrency/RPM/RPH/RPD.
    let (session_settle, trimmed) = pre_gate(state, caller_headers, parsed, identity, &requested)?;
    let parsed = trimmed.as_ref().unwrap_or(parsed);
    let prompt_estimate = identity
        .filter(|id| id.governance.rate_limit_tpm > 0)
        .map_or(0, |_| governance::estimate_prompt_tokens(parsed));
    let concurrency_permit =
        governance::gate_rate_queued(&state.rate_limiter, identity, now_ms(), prompt_estimate)
            .await
            .map_err(|denial| governance_error(denial, &requested))?;
    let flight = state.activity.lock().map_or(0, |mut store| {
        store.start_request(activity::InFlight {
            id: 0,
            timestamp: now_ms(),
            client: client.clone(),
            model: requested.clone(),
            requested_model: requested.clone(),
            upstream: source_of(state, &requested),
        })
    });
    let hook_run = hook_run(state, identity);
    // G1 response-schema: compile the caller's
    // response_format.json_schema at ingress, where the
    // client's own body is in hand — later stages may
    // downgrade it for providers that cannot honor it,
    // and the answer is judged against what was asked
    // for. No schema / uncompilable = no check.
    let response_schema = parsed
        .get("response_format")
        .and_then(|format| serde_json::from_str::<Value>(&format.to_json_string()).ok())
        .and_then(|format| guardrails::compile_response_schema(&format));
    let (mut result, savings) =
        forward_chat_inner(state, caller_headers, parsed, identity, &hook_run).await;
    // Outbound guardrails: scan the final reply once, after
    // every combo/fusion attempt, so a block is
    // non-retryable by construction (no failover leg ever
    // sees refused content). The reply normalizes to chat
    // shape first (forced-stream SSE folds for non-stream
    // callers, responses wire decodes); masking rewrites
    // that shape and each lane renders its wire shape from
    // it. Unmutated replies keep their original bytes.
    // Streaming replies run the per-channel hold-back
    // transform over the normalized chat SSE (text +
    // tool-argument + thinking channels): mask rewrites
    // touched frames, block before any frame settles is a
    // plain 502, block after a settled prefix returns the
    // released prefix flagged for the lane block terminal.
    // A JSON reply to a stream request scans as buffered
    // outbound. Upstream error replies pass unscanned.
    let (mut guardrail_block, post_input) = apply_outbound_guardrails(
        state,
        identity,
        parsed,
        &requested,
        &OutboundStage {
            hook_run: &hook_run,
            schema: response_schema.as_ref(),
            mask_allow: &inbound_guard.mask_allow,
        },
        &mut result,
    );
    apply_post_hooks(
        state,
        &hook_run,
        &mut result,
        post_input,
        &mut guardrail_block,
    )
    .await;
    // G4 privacy restore: outside outbound guardrails +
    // post hooks (Go restore-writer parity), so restored
    // originals are never re-masked and hooks only ever
    // saw placeholders. Success replies only; error bodies
    // pass verbatim. Activity records no body either way.
    if let Some(masker) = &inbound_guard.privacy
        && !masker.is_empty()
        && let Ok(reply) = &mut result
        && (200..300).contains(&reply.status)
        && !reply.guardrail_stream_block
    {
        reply.body = masker.restore_body(&reply.body);
    }
    record_and_settle(
        session_settle.as_deref(),
        &ForwardRecord {
            state,
            kind,
            requested,
            client,
            api_key_id,
            api_key_name,
            api_key_display,
            flight,
            started,
            savings,
            guardrail_block,
            result: &result,
        },
        &concurrency_permit,
    );
    result
}

/// Allowlist -> session caps -> quota/budget ->
/// context trim, in gate order.
fn pre_gate(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    parsed: &router_translator::value::Value,
    identity: Option<&keys::AuthIdentity>,
    requested: &str,
) -> Result<(Option<String>, Option<router_translator::value::Value>), Box<ForwardError>> {
    governance::gate_allowlist(identity, requested)
        .map_err(|denial| governance_error(denial, requested))?;
    let session_settle = session_gate(state, caller_headers, parsed, identity, requested)?;
    governance::gate_spend(&state.activity, identity, now_ms())
        .map_err(|denial| governance_error(denial, requested))?;
    let trimmed = context_trim(state, identity, requested, parsed)?;
    Ok((session_settle, trimmed))
}

/// V5 session-cap gate: resolve the client-declared
/// session id (Go header priority, then
/// `metadata.session_id` / Claude `metadata.user_id`,
/// via the executor extractor) only when the key arms
/// a session cap; ungoverned keys pay nothing and the
/// body/headers are never inspected for them.
fn session_gate(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    parsed: &router_translator::value::Value,
    identity: Option<&keys::AuthIdentity>,
    requested: &str,
) -> Result<Option<String>, Box<ForwardError>> {
    let Some(id) = identity.filter(|id| id.governance.session_caps_armed()) else {
        return Ok(None);
    };
    let headers: std::collections::BTreeMap<String, String> = caller_headers
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.as_str().to_ascii_lowercase(), value.to_string()))
        })
        .collect();
    let session_id = crate::forward::executor::session_id(&headers, parsed);
    governance::session::gate_caps(&state.rate_limiter, Some(id), &session_id, now_ms())
        .map_err(|denial| governance_error(denial, requested))
}

/// Activity record + TPM settle: reconcile the estimate
/// against metered usage (under-estimate only, Go
/// `SettleTokenUsage`). V5: the served turn's settled
/// cost also charges the session counter (Go
/// `ChargeSession` from `logUsage`; guardrail-blocked
/// turns keep their priced cost, as activity does).
fn record_and_settle(
    session_settle: Option<&str>,
    rec: &ForwardRecord<'_>,
    permit: &governance::ConcurrencyPermit,
) {
    record_forward(rec);
    if let Ok(reply) = rec.result
        && let Some(usage) = usage_from_reply(reply)
    {
        permit.settle_tpm(&rec.state.rate_limiter, usage.input + usage.output);
    }
    if let Some(session_id) = session_settle {
        let cost = match rec.result {
            Ok(reply) => activity_cost(rec.state, reply, usage_from_reply(reply)),
            Err(_) => rec.guardrail_block.map_or(0.0, |(_, cost)| cost),
        };
        governance::session::settle_cost(
            &rec.state.rate_limiter,
            &rec.api_key_id,
            session_id,
            cost,
            now_ms(),
        );
    }
}

pub(crate) type GuardrailBlock = Option<(Option<dashboard::TokenUsage>, f64)>;

/// Outbound stage inputs (hooks + G1 schema + G3 set).
struct OutboundStage<'a> {
    hook_run: &'a HookRun,
    schema: Option<&'a guardrails::ResponseSchema>,
    mask_allow: &'a guardrails::MaskAllow,
}

fn apply_outbound_guardrails(
    state: &std::sync::Arc<AppState>,
    identity: Option<&keys::AuthIdentity>,
    parsed: &router_translator::value::Value,
    requested: &str,
    inputs: &OutboundStage<'_>,
    result: &mut Result<UpstreamReply, Box<ForwardError>>,
) -> (GuardrailBlock, Option<Vec<u8>>) {
    let (hook_run, schema, mask_allow) = (inputs.hook_run, inputs.schema, inputs.mask_allow);
    let stream_requested = parsed
        .get("stream")
        .and_then(TtValue::as_bool)
        .unwrap_or(false);
    let mut guardrail_block: GuardrailBlock = None;
    // Post-call hooks run after outbound guardrails on the
    // buffered normalized reply; normalization is needed
    // when either stage is live.
    let mut post_input: Option<Vec<u8>> = None;
    if (guardrails_enabled_now(state) || !hook_run.lists.post.is_empty())
        && let Ok(reply) = &mut *result
        && (200..300).contains(&reply.status)
    {
        let (norm_status, norm_ct, norm_body) = transform_chat_reply(reply.clone(), parsed);
        if (200..300).contains(&norm_status) && !guardrails_enabled_now(state) {
            // Guardrails off: post hooks still see the
            // normalized buffered reply (JSON only; SSE
            // bodies are not JSON and the stage skips,
            // Go envelope parity).
            if !stream_requested || !is_event_stream(norm_ct.as_deref()) {
                post_input = Some(norm_body);
            }
        } else if (200..300).contains(&norm_status) {
            if !stream_requested || !is_event_stream(norm_ct.as_deref()) {
                post_input = Some(norm_body.clone());
            }
            let norm_text = String::from_utf8_lossy(&norm_body);
            if stream_requested && is_event_stream(norm_ct.as_deref()) {
                match guardrails_outbound_stream(
                    state,
                    identity,
                    &reply.source,
                    requested,
                    &norm_text,
                    schema,
                    mask_allow,
                ) {
                    guardrails::StreamVerdict::Pass => {}
                    guardrails::StreamVerdict::Masked(masked) => {
                        reply.body = masked.into_bytes();
                        reply.content_type = Some("text/event-stream".to_string());
                        reply.responses_wire = false;
                    }
                    guardrails::StreamVerdict::Block {
                        released,
                        committed,
                    } => {
                        let usage = usage_from_reply(reply);
                        let cost = activity_cost(state, reply, usage);
                        guardrail_block = Some((usage, cost));
                        if committed {
                            reply.body = released.into_bytes();
                            reply.content_type = Some("text/event-stream".to_string());
                            reply.responses_wire = false;
                            reply.guardrail_stream_block = true;
                        } else {
                            let mut error = forward_error(
                                502,
                                "Response blocked by a configured guardrail policy.".to_string(),
                            );
                            error.typ = "guardrail_error".to_string();
                            error.model.clone_from(&reply.model_id);
                            error.source.clone_from(&reply.source);
                            error.extra_activity =
                                std::mem::take(&mut reply.extra_activity).into_boxed_slice();
                            error.guardrail_blocked = true;
                            error.guardrail_stream_precommit = true;
                            *result = Err(error);
                        }
                    }
                }
            } else {
                match guardrails_outbound(
                    state,
                    identity,
                    &reply.source,
                    requested,
                    &norm_text,
                    schema,
                    mask_allow,
                ) {
                    guardrails::Verdict::Pass => {}
                    guardrails::Verdict::Masked(masked) => {
                        post_input = Some(masked.clone().into_bytes());
                        reply.body = masked.into_bytes();
                        reply.content_type = Some("application/json".to_string());
                        reply.responses_wire = false;
                    }
                    guardrails::Verdict::Block => {
                        let usage = usage_from_reply(reply);
                        guardrail_block = Some((usage, activity_cost(state, reply, usage)));
                        *result = Err(guardrail_block_error(reply, 451, false));
                    }
                }
            }
        }
    }
    (guardrail_block, post_input)
}

async fn apply_post_hooks(
    state: &std::sync::Arc<AppState>,
    hook_run: &HookRun,
    result: &mut Result<UpstreamReply, Box<ForwardError>>,
    mut post_input: Option<Vec<u8>>,
    guardrail_block: &mut GuardrailBlock,
) {
    // Post-call operator hooks: after outbound guardrails
    // (masked body is the input when masking rewrote it),
    // before dialect render in the lanes. A blocking
    // failure withholds the answer (503 hook_error);
    // usage/cost stay on the error activity row.
    if !hook_run.lists.post.is_empty()
        && let Ok(reply) = &mut *result
        && (200..300).contains(&reply.status)
        && !reply.guardrail_stream_block
    {
        let input = post_input.take().unwrap_or_else(|| reply.body.clone());
        if serde_json::from_slice::<Value>(&input).is_ok() {
            let mut ctx = hook_run.ctx.clone();
            ctx.model.clone_from(&reply.model_id);
            match hooks::run_stage(hooks::STAGE_POST, &hook_run.lists.post, &ctx, input).await {
                Ok(mutated) => {
                    if mutated != reply.body {
                        reply.body = mutated;
                        reply.content_type = Some("application/json".to_string());
                        reply.responses_wire = false;
                    }
                }
                Err(rejection) => {
                    let usage = usage_from_reply(reply);
                    let cost = activity_cost(state, reply, usage);
                    *guardrail_block = Some((usage, cost));
                    let mut error = hook_forward_error_parts(
                        rejection,
                        &reply.model_id.clone(),
                        &reply.source.clone(),
                    );
                    error.extra_activity =
                        std::mem::take(&mut reply.extra_activity).into_boxed_slice();
                    *result = Err(error);
                }
            }
        }
    }
}

pub(crate) struct ForwardRecord<'a> {
    pub(crate) state: &'a std::sync::Arc<AppState>,
    pub(crate) kind: &'a str,
    pub(crate) requested: String,
    pub(crate) client: String,
    pub(crate) api_key_id: String,
    pub(crate) api_key_name: String,
    pub(crate) api_key_display: String,
    pub(crate) flight: i64,
    pub(crate) started: std::time::Instant,
    pub(crate) savings: crate::RtkSavings,
    pub(crate) guardrail_block: GuardrailBlock,
    pub(crate) result: &'a Result<UpstreamReply, Box<ForwardError>>,
}

fn record_legs(store: &mut activity::Store, rec: &ForwardRecord<'_>) {
    let legs: &[ActivityLeg] = match &rec.result {
        Ok(reply) => &reply.extra_activity,
        Err(error) => &error.extra_activity,
    };
    for leg in legs {
        store.record(
            activity::Input {
                kind: rec.kind.to_string(),
                model: leg.model.clone(),
                requested_model: rec.requested.clone(),
                upstream: leg.upstream.clone(),
                input_tokens: leg.input_tokens,
                output_tokens: leg.output_tokens,
                cached_tokens: Some(leg.cached_tokens),
                cost: leg.cost,
                duration_ms: leg.duration_ms,
                status: leg.status.clone(),
                status_code: leg.status_code,
                client: rec.client.clone(),
                api_key_id: rec.api_key_id.clone(),
                api_key_name: rec.api_key_name.clone(),
                api_key_display: rec.api_key_display.clone(),
                leg: true,
                ..activity::Input::default()
            },
            now_ms(),
        );
    }
}

fn record_main(store: &mut activity::Store, rec: &ForwardRecord<'_>, duration_ms: i64) {
    match &rec.result {
        Ok(reply) if reply.guardrail_stream_block => {
            // Post-commit streaming block: rec.client got the
            // settled prefix + lane terminal, but the turn
            // is a guardrail refusal — error row, verdict
            // status 451, provider usage/cost retained.
            let (usage, cost) = rec.guardrail_block.unwrap_or((None, 0.0));
            store.record(
                activity::Input {
                    kind: rec.kind.to_string(),
                    model: reply.model_id.clone(),
                    requested_model: rec.requested.clone(),
                    upstream: reply.source.clone(),
                    input_tokens: usage.map_or(0, |u| u.input),
                    output_tokens: usage.map_or(0, |u| u.output),
                    cached_tokens: usage.map(|u| u.cached),
                    cache_creation_tokens: usage.map(|u| u.cache_creation),
                    cache_creation_1h_tokens: usage.map(|u| u.cache_creation_1h),
                    reasoning_tokens: usage.map(|u| u.reasoning),
                    cost,
                    duration_ms,
                    status: "error".to_string(),
                    status_code: Some(451),
                    finish_reason: "guardrail_blocked".to_string(),
                    client: rec.client.clone(),
                    tokens_saved: rec.savings.tokens_saved,
                    rtk_original_tokens: rec.savings.original_tokens,
                    rtk_category_counts: rec.savings.categories.clone(),
                    api_key_id: rec.api_key_id.clone(),
                    api_key_name: rec.api_key_name.clone(),
                    api_key_display: rec.api_key_display.clone(),
                    ..activity::Input::default()
                },
                now_ms(),
            );
        }
        Ok(reply) if reply.warp_429_terminal => {
            // Verbatim terminal 429: error row, not success.
            let mut error = forward_error(i64::from(reply.status), String::new());
            error.model.clone_from(&reply.model_id);
            error.source.clone_from(&reply.source);
            record_error(store, rec, &error, duration_ms);
        }
        Ok(reply) => {
            let usage = usage_from_reply(reply);
            let cost = activity_cost(rec.state, reply, usage);
            store.record(
                activity::Input {
                    kind: rec.kind.to_string(),
                    model: reply.model_id.clone(),
                    requested_model: rec.requested.clone(),
                    upstream: reply.source.clone(),
                    input_tokens: usage.map_or(0, |u| u.input),
                    output_tokens: usage.map_or(0, |u| u.output),
                    // recordCompletion always sets cachedTokens
                    // (0 when the upstream reported none).
                    cached_tokens: Some(usage.map_or(0, |u| u.cached)),
                    cache_creation_tokens: usage.map(|u| u.cache_creation),
                    cache_creation_1h_tokens: usage.map(|u| u.cache_creation_1h),
                    reasoning_tokens: usage.map(|u| u.reasoning),
                    cost,
                    duration_ms,
                    status: "ok".to_string(),
                    status_code: None,
                    finish_reason: finish_reason_from_reply(reply),
                    tool_calls: None,
                    failover_from: if reply.model_id == rec.requested {
                        String::new()
                    } else {
                        rec.requested.clone()
                    },
                    client: rec.client.clone(),
                    tokens_saved: rec.savings.tokens_saved,
                    rtk_original_tokens: rec.savings.original_tokens,
                    rtk_category_counts: rec.savings.categories.clone(),
                    api_key_id: rec.api_key_id.clone(),
                    api_key_name: rec.api_key_name.clone(),
                    api_key_display: rec.api_key_display.clone(),
                    ..activity::Input::default()
                },
                now_ms(),
            );
        }
        Err(error) => record_error(store, rec, error, duration_ms),
    }
}

fn record_error(
    store: &mut activity::Store,
    rec: &ForwardRecord<'_>,
    error: &ForwardError,
    duration_ms: i64,
) {
    let model = if error.model.is_empty() {
        rec.requested.clone()
    } else {
        error.model.clone()
    };
    let upstream = if error.source.is_empty() {
        source_of(rec.state, &rec.requested)
    } else {
        error.source.clone()
    };
    // Guardrail-blocked turn: the provider did the
    // work, so usage/cost stay on the error row
    // (truthful billing, no fabricated success);
    // finish_reason names the refusal.
    let (usage, cost) = rec.guardrail_block.unwrap_or((None, 0.0));
    store.record(
        activity::Input {
            kind: rec.kind.to_string(),
            model,
            requested_model: rec.requested.clone(),
            upstream,
            input_tokens: usage.map_or(0, |u| u.input),
            output_tokens: usage.map_or(0, |u| u.output),
            cached_tokens: usage.map(|u| u.cached),
            cache_creation_tokens: usage.map(|u| u.cache_creation),
            cache_creation_1h_tokens: usage.map(|u| u.cache_creation_1h),
            reasoning_tokens: usage.map(|u| u.reasoning),
            cost,
            duration_ms,
            status: "error".to_string(),
            status_code: Some(error.status),
            finish_reason: if let Some(rejection) = &error.hook {
                rejection.kind.to_string()
            } else if error.guardrail_blocked {
                "guardrail_blocked".to_string()
            } else {
                String::new()
            },
            client: rec.client.clone(),
            tokens_saved: rec.savings.tokens_saved,
            rtk_original_tokens: rec.savings.original_tokens,
            rtk_category_counts: rec.savings.categories.clone(),
            api_key_id: rec.api_key_id.clone(),
            api_key_name: rec.api_key_name.clone(),
            api_key_display: rec.api_key_display.clone(),
            ..activity::Input::default()
        },
        now_ms(),
    );
}

pub(crate) fn record_forward(rec: &ForwardRecord<'_>) {
    let duration_ms = i64::try_from(rec.started.elapsed().as_millis()).unwrap_or(i64::MAX);
    if let Ok(mut store) = rec.state.activity.lock() {
        store.end_request(rec.flight);
        record_legs(&mut store, rec);
        record_main(&mut store, rec, duration_ms);
    }
}

fn source_of(state: &AppState, model: &str) -> String {
    failover::resolve_entry(&catalog_snapshot(state), model)
        .map_or_else(|| "unknown".to_string(), |found| found.source.clone())
}

/// Usage from a buffered reply: JSON body directly, SSE by
/// scanning frames for the last usage-bearing chunk.
pub(crate) fn usage_from_reply(reply: &UpstreamReply) -> Option<dashboard::TokenUsage> {
    if let Ok(value) = serde_json::from_slice::<Value>(&reply.body)
        && let Some(usage) = dashboard::extract_usage(&value)
    {
        return Some(usage);
    }
    let text = String::from_utf8_lossy(&reply.body);
    let mut found = None;
    for line in text.lines() {
        if let Some(data) = line.strip_prefix("data:")
            && let Ok(value) = serde_json::from_str::<Value>(data.trim())
            && let Some(usage) = dashboard::extract_usage(&value)
        {
            found = Some(usage);
        }
    }
    found
}

pub(crate) fn finish_reason_from_reply(reply: &UpstreamReply) -> String {
    let from_value = |value: &Value| {
        value
            .get("choices")
            .and_then(|choices| choices.get(0))
            .and_then(|choice| choice.get("finish_reason"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    if let Ok(value) = serde_json::from_slice::<Value>(&reply.body)
        && let Some(reason) = from_value(&value)
    {
        return reason;
    }
    let text = String::from_utf8_lossy(&reply.body);
    let mut found = String::new();
    for line in text.lines() {
        if let Some(data) = line.strip_prefix("data:")
            && let Ok(value) = serde_json::from_str::<Value>(data.trim())
            && let Some(reason) = from_value(&value)
        {
            found = reason;
        }
    }
    found
}
