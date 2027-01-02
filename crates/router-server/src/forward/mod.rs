//! Chat completions handler and the forward driver.

pub(crate) mod attempt;
pub(crate) mod auth;
pub(crate) mod combo;
pub(crate) mod custom;
pub mod executor;
pub(crate) mod log_detail;
pub(crate) mod media;
pub(crate) mod media_multipart;
pub(crate) mod pipeline;
pub(crate) mod reply;
pub(crate) mod send;
pub(crate) mod stream;

use log_detail::LogDetail;
use pipeline::{ForwardPipeline, LiveLane};
use stream::{
    LiveEligibility, LiveOutcome, LivePipeline as _, LiveReply, LiveResponse, SendOutcome,
    live_eligible, spawn_live,
};

use crate::{
    ActivityLeg, AppState, AuthLane, CallerHeaders, ForwardError, HookRun, HttpRequest,
    HttpResponse, Response, State, StatusCode, TtValue, UpstreamReply, Value, activity,
    authenticate, body_stream_flag, catalog_snapshot, dashboard, error_response, failover,
    forward_chat_inner, forward_error, governance, governance_error, governance_refusal,
    guardrail_block_error, guardrails, guardrails_apply_chat, guardrails_enabled_now,
    guardrails_outbound, guardrails_outbound_block_response, guardrails_outbound_stream,
    guardrails_stream_precommit_response, header, hook_forward_error_parts,
    hook_rejection_response, hook_run, hooks, is_event_stream, keys, now_ms, parse_request_body,
    pricing_seed, transform_chat_reply, upstream_error_parts,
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
    let raw_capture = log_detail::bounded_raw_capture(&body);
    let (body, inbound_guard) = match guardrails_apply_chat(&state, identity.as_ref(), body) {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    let Some(parsed) = parse_request_body(&body) else {
        return error_response(400, "", "invalid request body", 0);
    };
    match forward_chat_live(
        &state,
        &caller_headers,
        &parsed,
        started,
        identity.as_ref(),
        &inbound_guard,
        LiveForward {
            lane: LiveLane::Chat,
            raw_client_request: &raw_capture,
        },
    )
    .await
    {
        // Committed live stream: frames flow
        // through the bounded mpsc as the upstream
        // produces them; activity/settlement run in the
        // producer at stream end.
        Ok(ChatOutcome::Live(live)) => {
            let mut builder = response_builder(live.status, Some("text/event-stream"));
            builder.streaming(live.body)
        }
        Ok(ChatOutcome::Buffered(reply, activity_id)) => {
            // CPU-bound wire translation (responses decode, tool
            // filter) off the async workers.
            let request = parsed.clone();
            let (status, content_type, body) =
                tokio::task::spawn_blocking(move || transform_chat_reply(*reply, &request))
                    .await
                    .unwrap_or_else(|_| {
                        (
                            502,
                            Some("application/json".to_string()),
                            br#"{"error":{"message":"translation failed","type":"api_error"}}"#
                                .to_vec(),
                        )
                    });
            stamp_client_outcome(&state, activity_id, status, &body);
            reply_response(status, content_type.as_deref(), body)
        }
        Err(e) if e.governance.is_some() => {
            governance_refusal(AuthLane::OpenAi, e.governance.as_deref().unwrap())
        }
        Err(e) if e.hook.is_some() => hook_rejection_response(&e),
        Err(e) if e.guardrail_stream_precommit => guardrails_stream_precommit_response(),
        Err(e) if e.guardrail_blocked => guardrails_outbound_block_response(),
        Err(e) => {
            let response = error_response(e.status, &e.typ, &e.message, e.retry_after_ms);
            stamp_client_error(&state, &e, &response);
            response
        }
    }
}

fn response_builder(status: u16, content_type: Option<&str>) -> actix_web::HttpResponseBuilder {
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
    builder
}

pub(crate) fn reply_response(status: u16, content_type: Option<&str>, body: Vec<u8>) -> Response {
    response_builder(status, content_type).body(body)
}

/// Committed live stream response (SSE headers).
pub(crate) fn live_reply_response(live: LiveResponse) -> Response {
    response_builder(live.status, Some("text/event-stream")).streaming(live.body)
}

/// Chat-lane forward outcome: buffered reply (wire
/// translation still to run) or a committed live
/// stream (producer already spawned, completion
/// recording owned by it).
pub(crate) enum ChatOutcome {
    /// Buffered reply plus its retained activity row id
    /// (0 unrecorded) for final client-body stamping.
    Buffered(Box<UpstreamReply>, i64),
    Live(LiveResponse),
}

/// Stamp the exact final body a lane is about to send
/// onto the retained Request Logs row (`clientResponse`).
pub(crate) fn stamp_client_response(state: &AppState, activity_id: i64, body: &[u8]) {
    if activity_id <= 0 {
        return;
    }
    if let Ok(mut store) = state.activity.lock() {
        store.update_client_response(activity_id, &payload_text(body));
    }
}

/// Stamp final body + amend the row to the final client
/// status: a post-record translation/fold 502 must not
/// stay logged 200/ok (log truth = client outcome).
pub(crate) fn stamp_client_outcome(state: &AppState, activity_id: i64, status: u16, body: &[u8]) {
    if activity_id <= 0 {
        return;
    }
    if let Ok(mut store) = state.activity.lock() {
        store.update_client_response(activity_id, &payload_text(body));
        if status >= 400 {
            let (message, _) = upstream_error_parts(body, false);
            store.update_client_outcome(activity_id, i64::from(status), &message);
        }
    }
}

/// Provider error inside a 2xx buffered body: SSE error
/// frame before any valid finish, or a JSON error
/// envelope. Error after a valid finish is a completed
/// stream (`DeepSeek` shape) — not an error outcome.
fn body_error_message(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let mut finished = false;
    for line in text.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data == "[DONE]" {
            finished = true;
            continue;
        }
        let Ok(chunk) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        if chunk
            .pointer("/choices/0/finish_reason")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|reason| !reason.is_empty())
        {
            finished = true;
        }
        if !finished
            && let Some(message) = chunk
                .pointer("/error/message")
                .and_then(serde_json::Value::as_str)
                .filter(|message| !message.is_empty())
        {
            return message.to_string();
        }
    }
    if text.trim_start().starts_with('{')
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(text.trim())
        && value.get("choices").is_none()
        && let Some(message) = value
            .pointer("/error/message")
            .and_then(serde_json::Value::as_str)
    {
        return message.to_string();
    }
    String::new()
}

fn stamp_client_error(state: &AppState, error: &ForwardError, _response: &Response) {
    // Generic lane error envelope is deterministic from
    // the error fields; render the same JSON the lane
    // sends (special guardrail/hook/governance envelopes
    // keep their named gap: no clientResponse stamp).
    let rendered = crate::client_error(
        error.status,
        &error.typ,
        &error.message,
        error.retry_after_ms,
    );
    let body = serde_json::json!({
        "error": {
            "message": error.message,
            "type": rendered.typ,
            "code": rendered.code,
        }
    })
    .to_string();
    stamp_client_response(state, error.activity_id, body.as_bytes());
}

/// Resolve the model/combo and forward one chat-shaped body with
/// same-model retry (429/5xx, Retry-After/backoff within the
/// stored retry budget) and failover (combo order, else
/// closest-shape pick), per bansos `forward`. Decision cores are
/// recorded in `docs/PORTING.md`.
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
    // Buffered lanes (playground/evals/media): never
    // commit live, whole-body judging.
    match forward_chat_core(ChatCoreArgs {
        state,
        caller_headers,
        parsed,
        kind,
        started,
        identity,
        inbound_guard,
        live_lane: None,
        raw_client_request: "",
    })
    .await?
    {
        ChatOutcome::Buffered(reply, _) => Ok(*reply),
        ChatOutcome::Live(_) => Err(forward_error(
            502,
            "live stream committed on a buffered lane".to_string(),
        )),
    }
}

/// Live lane plus the exact caller body captured for
/// Request Logs (`clientRawRequest`).
pub(crate) struct LiveForward<'a> {
    pub(crate) lane: LiveLane,
    pub(crate) raw_client_request: &'a str,
}

/// Live-capable lane (chat/messages/responses): may
/// commit a live stream when `stream:true`.
pub(crate) async fn forward_chat_live(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    parsed: &router_translator::value::Value,
    started: std::time::Instant,
    identity: Option<&keys::AuthIdentity>,
    inbound_guard: &guardrails::InboundGuard,
    live: LiveForward<'_>,
) -> Result<ChatOutcome, Box<ForwardError>> {
    let LiveForward {
        lane,
        raw_client_request,
    } = live;
    let kind = match &lane {
        LiveLane::Chat => "chat",
        LiveLane::Anthropic { .. } => "anthropic",
        LiveLane::Responses { .. } => "responses",
    };
    forward_chat_core(ChatCoreArgs {
        state,
        caller_headers,
        parsed,
        kind,
        started,
        identity,
        inbound_guard,
        live_lane: Some(lane),
        raw_client_request,
    })
    .await
}

struct ChatCoreArgs<'a> {
    state: &'a std::sync::Arc<AppState>,
    caller_headers: &'a CallerHeaders,
    parsed: &'a router_translator::value::Value,
    kind: &'a str,
    started: std::time::Instant,
    identity: Option<&'a keys::AuthIdentity>,
    inbound_guard: &'a guardrails::InboundGuard,
    live_lane: Option<LiveLane>,
    raw_client_request: &'a str,
}

async fn forward_chat_core(args: ChatCoreArgs<'_>) -> Result<ChatOutcome, Box<ForwardError>> {
    let ChatCoreArgs {
        state,
        caller_headers,
        parsed,
        kind,
        started,
        identity,
        inbound_guard,
        live_lane,
        raw_client_request,
    } = args;
    let mut ingress = prepare_forward(
        state,
        caller_headers,
        parsed,
        identity,
        inbound_guard,
        live_lane,
        raw_client_request,
    )
    .await?;
    let parsed_owned;
    let parsed = match &ingress.trimmed {
        Some(trimmed) => {
            parsed_owned = trimmed.clone();
            &parsed_owned
        }
        None => parsed,
    };
    let (outcome, mut savings) = forward_chat_inner(
        state,
        caller_headers,
        parsed,
        identity,
        &ingress.hook_run,
        ingress.live_allowed,
    )
    .await;
    let result: Result<UpstreamReply, Box<ForwardError>> = match outcome {
        Ok(SendOutcome::Live(live)) => {
            match commit_live(
                state,
                kind,
                started,
                savings,
                ingress,
                *live,
                &parsed.clone(),
            ) {
                Ok(live_response) => return Ok(ChatOutcome::Live(live_response)),
                // Guardrail block before any released
                // byte: precommit 451, buffered parity;
                // ingress/savings return for recording.
                Err((blocked, returned_ingress, returned_savings)) => {
                    ingress = *returned_ingress;
                    savings = returned_savings;
                    Err(blocked)
                }
            }
        }
        Ok(outcome) => outcome.drain_buffered().await,
        Err(error) => Err(error),
    };
    finish_buffered(BufferedTail {
        state,
        kind,
        started,
        savings,
        identity,
        parsed,
        inbound_guard,
        ingress,
        result,
    })
    .await
}

/// Buffered tail: outbound guardrails, post hooks,
/// privacy restore, activity record + settlement.
struct BufferedTail<'a> {
    state: &'a std::sync::Arc<AppState>,
    kind: &'a str,
    started: std::time::Instant,
    savings: crate::RtkSavings,
    identity: Option<&'a keys::AuthIdentity>,
    parsed: &'a router_translator::value::Value,
    inbound_guard: &'a guardrails::InboundGuard,
    ingress: ForwardIngress,
    result: Result<UpstreamReply, Box<ForwardError>>,
}

async fn finish_buffered(tail: BufferedTail<'_>) -> Result<ChatOutcome, Box<ForwardError>> {
    let BufferedTail {
        state,
        kind,
        started,
        savings,
        identity,
        parsed,
        inbound_guard,
        ingress,
        mut result,
    } = tail;
    // Outbound guardrails scan the final reply once
    // (non-retryable block; see guardrails module).
    let (mut guardrail_block, post_input) = apply_outbound_guardrails(
        state,
        identity,
        parsed,
        &ingress.requested,
        &OutboundStage {
            hook_run: &ingress.hook_run,
            schema: ingress.response_schema.as_ref(),
            mask_allow: &inbound_guard.mask_allow,
        },
        &mut result,
    );
    apply_post_hooks(
        state,
        &ingress.hook_run,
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
    let activity_id = record_and_settle(
        ingress.session_settle.as_deref(),
        &ForwardRecord {
            state,
            kind,
            requested: ingress.requested,
            client: ingress.client,
            api_key_id: ingress.api_key_id,
            api_key_name: ingress.api_key_name,
            api_key_display: ingress.api_key_display,
            flight: ingress.flight,
            started,
            savings,
            guardrail_block,
            detail: ingress.detail,
            result: &result,
        },
        &ingress.concurrency_permit,
    );
    match result {
        Ok(reply) => Ok(ChatOutcome::Buffered(Box::new(reply), activity_id)),
        Err(mut error) => {
            error.activity_id = activity_id;
            Err(error)
        }
    }
}

/// Commit a live stream: producer owns activity,
/// settlement and the concurrency permit from here.
fn commit_live(
    state: &std::sync::Arc<AppState>,
    kind: &str,
    started: std::time::Instant,
    savings: crate::RtkSavings,
    mut ingress: ForwardIngress,
    mut live: LiveReply,
    parsed: &router_translator::value::Value,
) -> Result<LiveResponse, (Box<ForwardError>, Box<ForwardIngress>, crate::RtkSavings)> {
    let mut lane = ingress.live_lane.take().unwrap_or(LiveLane::Chat);
    if let LiveLane::Anthropic { seed, .. } = &mut lane
        && seed.is_none()
    {
        *seed = Some(pricing_seed(state, &live.source, &live.model_id));
    }
    let target = guardrails::Target {
        api_key_id: ingress.api_key_id.clone(),
        model: ingress.requested.clone(),
        provider: live.source.clone(),
    };
    let guard = {
        let raw = crate::fresh_raw(state);
        match state.guardrails.lock() {
            Ok(store) => store.as_ref().and_then(|store| {
                guardrails::live_guard(
                    store,
                    &raw,
                    &target,
                    ingress.response_schema.clone(),
                    &ingress.mask_allow,
                )
            }),
            Err(_) => None,
        }
    };
    let mut pipeline = ForwardPipeline::new(
        state.clone(),
        guard,
        ingress.privacy.clone(),
        lane,
        &live.model_id,
        &live.source,
        parsed,
    );
    // Feed the peeked prefix through the pipeline
    // before committing: a guardrail block with no
    // released byte is the buffered precommit 451.
    let prefix_out = pipeline.push(&live.prefix);
    if prefix_out.blocked && !pipeline.guard_released_any() {
        let mut shim = UpstreamReply {
            status: 200,
            content_type: None,
            headers: std::collections::BTreeMap::new(),
            body: Vec::new(),
            model_id: live.model_id.clone(),
            source: live.source.clone(),
            connection_id: live.connection_id.clone(),
            responses_wire: false,
            extra_activity: std::mem::take(&mut live.extra_activity),
            guardrail_stream_block: true,
            warp: crate::WarpMark::new(false, live.warp_routed),
            egress: crate::EgressAttribution::default(),
            provider_request_payload: String::new(),
            provider_request_headers: std::collections::BTreeMap::new(),
            provider_response_payload: String::new(),
        };
        return Err((
            guardrail_block_error(&mut shim, 451, true),
            Box::new(ingress),
            savings,
        ));
    }
    live.prefix_out = prefix_out.bytes;
    live.prefix_pipelined = true;
    let record = LiveRecord {
        state: state.clone(),
        kind: kind.to_string(),
        requested: ingress.requested,
        client: ingress.client,
        api_key_id: ingress.api_key_id,
        api_key_name: ingress.api_key_name,
        api_key_display: ingress.api_key_display,
        flight: ingress.flight,
        started,
        savings,
        session_settle: ingress.session_settle,
        permit: ingress.concurrency_permit,
        model_id: live.model_id.clone(),
        source: live.source.clone(),
        connection_id: live.connection_id.clone(),
        extra_activity: live.extra_activity.clone(),
        warp_routed: live.warp_routed,
        egress: live.egress.clone(),
        provider_request_payload: live.provider_request_payload.clone(),
        provider_request_headers: live.provider_request_headers.clone(),
        detail: ingress.detail,
        response_headers: live.headers.clone(),
        ttft_ms: Some(i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX)),
    };
    Ok(spawn_live(live, Box::new(pipeline), move |outcome| {
        record_live_completion(&record, &outcome);
    }))
}

/// Ingress state for one forward: identity labels,
/// governance gate outcome, flight registration, hooks,
/// response schema and slice-1 live eligibility.
struct ForwardIngress {
    api_key_id: String,
    api_key_name: String,
    api_key_display: String,
    requested: String,
    client: String,
    session_settle: Option<String>,
    trimmed: Option<router_translator::value::Value>,
    concurrency_permit: governance::ConcurrencyPermit,
    flight: i64,
    hook_run: HookRun,
    response_schema: Option<guardrails::ResponseSchema>,
    live_allowed: bool,
    live_lane: Option<LiveLane>,
    mask_allow: guardrails::MaskAllow,
    privacy: Option<guardrails::PrivacyMasker>,
    detail: LogDetail,
}

/// Register the pending Request Logs row at ingress,
/// with the caps/effort/thinking snapshot the completed
/// row will record.
fn register_flight(
    state: &std::sync::Arc<AppState>,
    client: &str,
    requested: &str,
    api_key_name: &str,
    live_lane: Option<&LiveLane>,
    detail: &LogDetail,
) -> i64 {
    let (context_window, max_output_tokens) = caps_of(state, requested, requested);
    state.activity.lock().map_or(0, |mut store| {
        store.start_request(activity::InFlight {
            id: 0,
            timestamp: now_ms(),
            client: client.to_string(),
            model: requested.to_string(),
            requested_model: requested.to_string(),
            upstream: source_of(state, requested),
            kind: match live_lane {
                Some(LiveLane::Anthropic { .. }) => "anthropic".to_string(),
                Some(LiveLane::Responses { .. }) => "responses".to_string(),
                _ => "chat".to_string(),
            },
            api_key_name: api_key_name.to_string(),
            context_window,
            max_output_tokens,
            effort: detail.effort.clone(),
            thinking: detail.thinking.clone(),
            correlation_id: detail.correlation_id.clone(),
            request_headers: detail.request_headers.clone(),
            client_raw_request_payload: detail.client_raw_request_payload.clone(),
            request_payload: detail.request_payload.clone(),
        })
    })
}

async fn prepare_forward(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    parsed: &router_translator::value::Value,
    identity: Option<&keys::AuthIdentity>,
    inbound_guard: &guardrails::InboundGuard,
    live_lane: Option<LiveLane>,
    raw_client_request: &str,
) -> Result<ForwardIngress, Box<ForwardError>> {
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
    // forward (a committed live stream moves it into the
    // producer, released at stream end).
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
    let detail = LogDetail::capture_gated_raw(
        caller_headers,
        parsed,
        &state.activity.lock().map_or_else(
            |_| "full".to_string(),
            |store| store.retention_settings().mode.clone(),
        ),
        raw_client_request,
    );
    let flight = register_flight(
        state,
        &client,
        &requested,
        &api_key_name,
        live_lane.as_ref(),
        &detail,
    );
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
    // Live eligibility: live-capable lane +
    // stream:true. Guardrails/privacy/post-hooks ride
    // the outbound pipeline.
    let live_allowed = live_lane.is_some()
        && live_eligible(
            LiveEligibility::default()
                .stream_requested(
                    parsed
                        .get("stream")
                        .and_then(TtValue::as_bool)
                        .unwrap_or(false),
                )
                .guardrails_on(guardrails_enabled_now(state))
                .privacy_active(
                    inbound_guard
                        .privacy
                        .as_ref()
                        .is_some_and(|masker| !masker.is_empty()),
                )
                .mask_allow_active(!inbound_guard.mask_allow.is_empty())
                .post_hooks(!hook_run.lists.post.is_empty()),
        );
    Ok(ForwardIngress {
        api_key_id,
        api_key_name,
        api_key_display,
        requested,
        client,
        session_settle,
        trimmed,
        concurrency_permit,
        flight,
        hook_run,
        response_schema,
        live_allowed,
        live_lane,
        mask_allow: inbound_guard.mask_allow.clone(),
        privacy: inbound_guard.privacy.clone(),
        detail,
    })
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
) -> i64 {
    let activity_id = record_forward(rec);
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
    activity_id
}

/// Owned completion state for a committed live stream:
/// everything the buffered record/settle stage needs,
/// moved into the producer and run at stream end.
struct LiveRecord {
    state: std::sync::Arc<AppState>,
    kind: String,
    requested: String,
    client: String,
    api_key_id: String,
    api_key_name: String,
    api_key_display: String,
    flight: i64,
    started: std::time::Instant,
    savings: crate::RtkSavings,
    session_settle: Option<String>,
    permit: governance::ConcurrencyPermit,
    model_id: String,
    source: String,
    connection_id: String,
    extra_activity: Vec<ActivityLeg>,
    warp_routed: bool,
    egress: crate::EgressAttribution,
    provider_request_payload: String,
    provider_request_headers: std::collections::BTreeMap<String, String>,
    detail: LogDetail,
    response_headers: std::collections::BTreeMap<String, String>,
    /// Time to first decisive frame, stamped at commit
    /// (the peek already consumed it); detailed-log TTFT.
    ttft_ms: Option<i64>,
}

/// Stream-end record + settlement, mirroring
/// `record_main` (ok branch) / `record_error` and
/// `record_and_settle`: usage/cost from the frames as
/// scanned, TPM/session settled on metered usage, the
/// concurrency permit released by the caller dropping
/// the record right after. Transport failure
/// records 502/`stream_error`, client disconnect
/// 499/`client_disconnected`; a provider error frame
/// mid-stream passed through verbatim and records ok,
/// buffered parity.
fn record_live_legs(store: &mut activity::Store, record: &LiveRecord) {
    for (index, leg) in record.extra_activity.iter().enumerate() {
        store.record(
            activity::Input {
                kind: record.kind.clone(),
                model: auth::published_id(&leg.upstream, &leg.model),
                requested_model: record.requested.clone(),
                upstream: leg.upstream.clone(),
                connection_id: leg.connection_id.clone(),
                input_tokens: leg.input_tokens,
                output_tokens: leg.output_tokens,
                cost: leg.cost,
                duration_ms: leg.duration_ms,
                status: leg.status.clone(),
                status_code: leg.status_code,
                finish_reason: String::new(),
                client: record.client.clone(),
                api_key_id: record.api_key_id.clone(),
                api_key_name: record.api_key_name.clone(),
                api_key_display: record.api_key_display.clone(),
                context_window: leg.context_window,
                max_output_tokens: leg.max_output_tokens,
                effort: record.detail.effort.clone(),
                thinking: record.detail.thinking.clone(),
                upstream_error: leg.upstream_error.clone(),
                // Provider leg: never the client headers/payload
                // relabelled; empty means not captured.
                request_headers: leg.provider_request_headers.clone(),
                response_headers: leg.response_headers.clone(),
                correlation_id: record.detail.correlation_id.clone(),
                attempt_index: if leg.attempt_index > 0 {
                    leg.attempt_index
                } else {
                    i64::try_from(index + 1).unwrap_or(0)
                },
                started_at_ms: leg.started_at_ms,
                provider_request_payload: leg.provider_request_payload.clone(),
                provider_response_payload: leg.provider_response_payload.clone(),
                provider_request_headers: leg.provider_request_headers.clone(),
                warp_routed: leg.warp_routed,
                egress_key: leg.egress.key.clone(),
                egress_epoch: leg.egress.epoch,
                reset_at: leg.egress.reset_at,
                leg: true,
                ..activity::Input::default()
            },
            now_ms(),
        );
    }
}

fn record_live_completion(record: &LiveRecord, outcome: &LiveOutcome) {
    let usage = outcome.usage;
    let cost = live_cost(record, usage);
    let duration_ms = i64::try_from(record.started.elapsed().as_millis()).unwrap_or(i64::MAX);
    if let Ok(mut store) = record.state.activity.lock() {
        store.end_request(record.flight);
        let (context_window, max_output_tokens) =
            caps_of(&record.state, &record.model_id, &record.requested);
        let (status, status_code, finish_reason) = match outcome.error {
            Some((code, reason)) if outcome.guardrail_block => {
                ("error", Some(code), reason.to_string())
            }
            Some((code, reason)) => ("error", Some(code), reason.to_string()),
            None => ("ok", None, outcome.finish_reason.clone()),
        };
        store.record(
            activity::Input {
                kind: record.kind.clone(),
                model: auth::published_id(&record.source, &record.model_id),
                requested_model: record.requested.clone(),
                upstream: record.source.clone(),
                connection_id: record.connection_id.clone(),
                input_tokens: usage.map_or(0, |u| u.input),
                output_tokens: usage.map_or(0, |u| u.output),
                cached_tokens: Some(usage.map_or(0, |u| u.cached)),
                cache_creation_tokens: usage.map(|u| u.cache_creation),
                cache_creation_1h_tokens: usage.map(|u| u.cache_creation_1h),
                reasoning_tokens: usage.map(|u| u.reasoning),
                cost,
                duration_ms,
                status: status.to_string(),
                status_code,
                finish_reason,
                tool_calls: None,
                failover_from: auth::failover_from(
                    &record.requested,
                    &record.source,
                    &record.model_id,
                ),
                client: record.client.clone(),
                tokens_saved: record.savings.tokens_saved,
                rtk_original_tokens: record.savings.original_tokens,
                rtk_category_counts: record.savings.categories.clone(),
                api_key_id: record.api_key_id.clone(),
                api_key_name: record.api_key_name.clone(),
                api_key_display: record.api_key_display.clone(),
                context_window,
                max_output_tokens,
                effort: record.detail.effort.clone(),
                thinking: record.detail.thinking.clone(),
                upstream_error: if outcome.upstream_error.is_empty() {
                    match outcome.error {
                        Some((_, reason)) if !outcome.guardrail_block => reason.to_string(),
                        _ => String::new(),
                    }
                } else {
                    outcome.upstream_error.clone()
                },
                request_headers: record.detail.request_headers.clone(),
                response_headers: record.response_headers.clone(),
                correlation_id: record.detail.correlation_id.clone(),
                ttft_ms: record.ttft_ms,
                stream_chunks: Some(outcome.stream_chunks),
                request_payload: record.detail.request_payload.clone(),
                response_payload: outcome.provider_response_payload.clone(),
                client_raw_request_payload: record.detail.client_raw_request_payload.clone(),
                client_response_payload: outcome.response_payload.clone(),
                attempt_index: i64::try_from(record.extra_activity.len() + 1).unwrap_or(0),
                provider_request_payload: record.provider_request_payload.clone(),
                provider_response_payload: outcome.provider_response_payload.clone(),
                provider_request_headers: record.provider_request_headers.clone(),
                warp_routed: record.warp_routed,
                egress_key: record.egress.key.clone(),
                egress_epoch: record.egress.epoch,
                reset_at: record.egress.reset_at,
                ..activity::Input::default()
            },
            now_ms(),
        );
        record_live_legs(&mut store, record);
    }
    settle_live(record, usage, cost);
}

fn live_cost(record: &LiveRecord, usage: Option<dashboard::TokenUsage>) -> f64 {
    // Pricing shim: activity_cost keys on source/model.
    let shim = UpstreamReply {
        status: 200,
        content_type: None,
        headers: std::collections::BTreeMap::new(),
        body: Vec::new(),
        model_id: record.model_id.clone(),
        source: record.source.clone(),
        connection_id: record.connection_id.clone(),
        responses_wire: false,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
        warp: crate::WarpMark::new(false, false),
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: std::collections::BTreeMap::new(),
        provider_response_payload: String::new(),
    };
    activity_cost(&record.state, &shim, usage)
}

fn settle_live(record: &LiveRecord, usage: Option<dashboard::TokenUsage>, cost: f64) {
    if let Some(usage) = usage {
        record
            .permit
            .settle_tpm(&record.state.rate_limiter, usage.input + usage.output);
    }
    if let Some(session_id) = &record.session_settle {
        governance::session::settle_cost(
            &record.state.rate_limiter,
            &record.api_key_id,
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
                    error.warp_routed = reply.warp_routed();
                    error.egress = reply.egress.clone();
                    error
                        .provider_request_payload
                        .clone_from(&reply.provider_request_payload);
                    error
                        .provider_request_headers
                        .clone_from(&reply.provider_request_headers);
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
    pub(crate) detail: LogDetail,
    pub(crate) result: &'a Result<UpstreamReply, Box<ForwardError>>,
}

/// Caps snapshot for the served model (falling back to
/// the requested id): `(context_window, max_output)`,
/// `None` when the catalog does not know them — the
/// Gemini/Kiro caps Harry reads in the request log.
fn caps_of(state: &AppState, model: &str, requested: &str) -> (Option<i64>, Option<i64>) {
    let catalog = catalog_snapshot(state);
    let entry = failover::resolve_entry(&catalog, model)
        .or_else(|| failover::resolve_entry(&catalog, requested));
    entry.map_or((None, None), |entry| {
        (
            (entry.context_window > 0).then_some(entry.context_window),
            (entry.max_tokens > 0).then_some(entry.max_tokens),
        )
    })
}

/// Buffered reply body as detailed-log payload text
/// (lossy, headroom over the store's 1 Mi cap; the
/// store redacts secret keys/images and truncates
/// with a marker).
fn payload_text(body: &[u8]) -> String {
    const CAP: usize = 1_100_000;
    String::from_utf8_lossy(&body[..body.len().min(CAP)]).into_owned()
}

/// SSE frame count of a buffered reply (`data:` lines),
/// `None` for a plain JSON/text body.
fn buffered_stream_chunks(body: &[u8]) -> Option<i64> {
    let text = String::from_utf8_lossy(body);
    let count = text
        .lines()
        .filter(|line| line.starts_with("data:"))
        .count();
    (count > 0).then(|| i64::try_from(count).unwrap_or(i64::MAX))
}

fn record_legs(store: &mut activity::Store, rec: &ForwardRecord<'_>) {
    let legs: &[ActivityLeg] = match &rec.result {
        Ok(reply) => &reply.extra_activity,
        Err(error) => &error.extra_activity,
    };
    for (index, leg) in legs.iter().enumerate() {
        store.record(
            activity::Input {
                kind: rec.kind.to_string(),
                model: auth::published_id(&leg.upstream, &leg.model),
                requested_model: rec.requested.clone(),
                upstream: leg.upstream.clone(),
                connection_id: leg.connection_id.clone(),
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
                context_window: leg.context_window,
                max_output_tokens: leg.max_output_tokens,
                effort: rec.detail.effort.clone(),
                thinking: rec.detail.thinking.clone(),
                upstream_error: leg.upstream_error.clone(),
                request_headers: leg.provider_request_headers.clone(),
                response_headers: leg.response_headers.clone(),
                correlation_id: rec.detail.correlation_id.clone(),
                attempt_index: if leg.attempt_index > 0 {
                    leg.attempt_index
                } else {
                    i64::try_from(index + 1).unwrap_or(0)
                },
                started_at_ms: leg.started_at_ms,
                provider_request_payload: leg.provider_request_payload.clone(),
                provider_response_payload: leg.provider_response_payload.clone(),
                provider_request_headers: leg.provider_request_headers.clone(),
                warp_routed: leg.warp_routed,
                egress_key: leg.egress.key.clone(),
                egress_epoch: leg.egress.epoch,
                reset_at: leg.egress.reset_at,
                ..activity::Input::default()
            },
            now_ms(),
        );
    }
}

/// Post-commit streaming guardrail block row (see
/// `record_main`).
fn record_guardrail_block(
    store: &mut activity::Store,
    rec: &ForwardRecord<'_>,
    reply: &UpstreamReply,
    duration_ms: i64,
) -> Option<i64> {
    // Post-commit streaming block: rec.client got the
    // settled prefix + lane terminal, but the turn
    // is a guardrail refusal — error row, verdict
    // status 451, provider usage/cost retained.
    let (usage, cost) = rec.guardrail_block.unwrap_or((None, 0.0));
    let (context_window, max_output_tokens) = caps_of(rec.state, &reply.model_id, &rec.requested);
    store.record(
        activity::Input {
            kind: rec.kind.to_string(),
            model: auth::published_id(&reply.source, &reply.model_id),
            requested_model: rec.requested.clone(),
            upstream: reply.source.clone(),
            connection_id: reply.connection_id.clone(),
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
            context_window,
            max_output_tokens,
            effort: rec.detail.effort.clone(),
            thinking: rec.detail.thinking.clone(),
            request_headers: rec.detail.request_headers.clone(),
            response_headers: reply.headers.clone(),
            correlation_id: rec.detail.correlation_id.clone(),
            stream_chunks: buffered_stream_chunks(&reply.body),
            request_payload: rec.detail.request_payload.clone(),
            response_payload: payload_text(&reply.body),
            client_raw_request_payload: rec.detail.client_raw_request_payload.clone(),
            attempt_index: i64::try_from(reply.extra_activity.len() + 1).unwrap_or(0),
            provider_request_payload: reply.provider_request_payload.clone(),
            provider_response_payload: provider_response_of(reply),
            provider_request_headers: reply.provider_request_headers.clone(),
            warp_routed: reply.warp_routed(),
            egress_key: reply.egress.key.clone(),
            egress_epoch: reply.egress.epoch,
            reset_at: reply.egress.reset_at,
            ..activity::Input::default()
        },
        now_ms(),
    )
}

fn reply_error_outcome(reply: &UpstreamReply) -> Option<(i64, String)> {
    if reply.status >= 400 {
        Some((
            i64::from(reply.status),
            upstream_error_parts(&reply.body, false).0,
        ))
    } else {
        let message = body_error_message(&reply.body);
        (!message.is_empty()).then_some((502, message))
    }
}

fn record_main(
    store: &mut activity::Store,
    rec: &ForwardRecord<'_>,
    duration_ms: i64,
) -> Option<i64> {
    match &rec.result {
        Ok(reply) if reply.guardrail_stream_block => {
            record_guardrail_block(store, rec, reply, duration_ms)
        }
        Ok(reply) if reply.warp_429_terminal() => {
            // Verbatim terminal 429: error row, not success.
            let (message, _) = upstream_error_parts(&reply.body, false);
            let mut error = forward_error(i64::from(reply.status), message);
            error.model.clone_from(&reply.model_id);
            error.source.clone_from(&reply.source);
            error.connection_id.clone_from(&reply.connection_id);
            error.warp_routed = reply.warp_routed();
            error.egress = reply.egress.clone();
            error
                .provider_request_payload
                .clone_from(&reply.provider_request_payload);
            error
                .provider_request_headers
                .clone_from(&reply.provider_request_headers);
            record_error(store, rec, &error, duration_ms)
        }
        Ok(reply) => {
            // Log truth = client outcome: a >=400 reply or
            // a 2xx body carrying a provider error frame /
            // envelope is an error row, never ok/200.
            let error_outcome = reply_error_outcome(reply);
            let usage = usage_from_reply(reply);
            let cost = activity_cost(rec.state, reply, usage);
            let (context_window, max_output_tokens) =
                caps_of(rec.state, &reply.model_id, &rec.requested);
            store.record(
                activity::Input {
                    kind: rec.kind.to_string(),
                    model: auth::published_id(&reply.source, &reply.model_id),
                    requested_model: rec.requested.clone(),
                    upstream: reply.source.clone(),
                    connection_id: reply.connection_id.clone(),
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
                    status: if error_outcome.is_some() {
                        "error".to_string()
                    } else {
                        "ok".to_string()
                    },
                    status_code: error_outcome.as_ref().map(|(code, _)| *code),
                    finish_reason: if error_outcome.is_some() {
                        "stream_error".to_string()
                    } else {
                        finish_reason_from_reply(reply)
                    },
                    tool_calls: None,
                    failover_from: auth::failover_from(
                        &rec.requested,
                        &reply.source,
                        &reply.model_id,
                    ),
                    client: rec.client.clone(),
                    tokens_saved: rec.savings.tokens_saved,
                    rtk_original_tokens: rec.savings.original_tokens,
                    rtk_category_counts: rec.savings.categories.clone(),
                    api_key_id: rec.api_key_id.clone(),
                    api_key_name: rec.api_key_name.clone(),
                    api_key_display: rec.api_key_display.clone(),
                    context_window,
                    max_output_tokens,
                    effort: rec.detail.effort.clone(),
                    thinking: rec.detail.thinking.clone(),
                    upstream_error: error_outcome
                        .as_ref()
                        .map_or_else(String::new, |(_, message)| message.clone()),
                    request_headers: rec.detail.request_headers.clone(),
                    response_headers: reply.headers.clone(),
                    correlation_id: rec.detail.correlation_id.clone(),
                    stream_chunks: buffered_stream_chunks(&reply.body),
                    request_payload: rec.detail.request_payload.clone(),
                    response_payload: payload_text(&reply.body),
                    client_raw_request_payload: rec.detail.client_raw_request_payload.clone(),
                    attempt_index: i64::try_from(reply.extra_activity.len() + 1).unwrap_or(0),
                    provider_request_payload: reply.provider_request_payload.clone(),
                    provider_response_payload: provider_response_of(reply),
                    provider_request_headers: reply.provider_request_headers.clone(),
                    warp_routed: reply.warp_routed(),
                    egress_key: reply.egress.key.clone(),
                    egress_epoch: reply.egress.epoch,
                    reset_at: reply.egress.reset_at,
                    ..activity::Input::default()
                },
                now_ms(),
            )
        }
        Err(error) => record_error(store, rec, error, duration_ms),
    }
}

fn record_error(
    store: &mut activity::Store,
    rec: &ForwardRecord<'_>,
    error: &ForwardError,
    duration_ms: i64,
) -> Option<i64> {
    let upstream = if error.source.is_empty() {
        source_of(rec.state, &rec.requested)
    } else {
        error.source.clone()
    };
    let model = if error.model.is_empty() {
        rec.requested.clone()
    } else {
        auth::published_id(&upstream, &error.model)
    };
    // Guardrail-blocked turn: the provider did the
    // work, so usage/cost stay on the error row
    // (truthful billing, no fabricated success);
    // finish_reason names the refusal.
    let (usage, cost) = rec.guardrail_block.unwrap_or((None, 0.0));
    let (context_window, max_output_tokens) = caps_of(rec.state, &model, &rec.requested);
    store.record(
        activity::Input {
            kind: rec.kind.to_string(),
            model,
            requested_model: rec.requested.clone(),
            upstream,
            connection_id: error.connection_id.clone(),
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
            context_window,
            max_output_tokens,
            effort: rec.detail.effort.clone(),
            thinking: rec.detail.thinking.clone(),
            // Policy/hook refusals are not upstream errors;
            // everything else carries the upstream message
            // (terminal Warp 429 body included via caller).
            upstream_error: if error.guardrail_blocked || error.hook.is_some() {
                String::new()
            } else {
                error.message.clone()
            },
            request_headers: rec.detail.request_headers.clone(),
            response_headers: match &rec.result {
                Ok(reply) => reply.headers.clone(),
                Err(_) => std::collections::BTreeMap::new(),
            },
            correlation_id: rec.detail.correlation_id.clone(),
            stream_chunks: match &rec.result {
                Ok(reply) => buffered_stream_chunks(&reply.body),
                Err(_) => None,
            },
            request_payload: rec.detail.request_payload.clone(),
            client_raw_request_payload: rec.detail.client_raw_request_payload.clone(),
            response_payload: match &rec.result {
                Ok(reply) => payload_text(&reply.body),
                Err(_) => error.message.clone(),
            },
            attempt_index: i64::try_from(error.extra_activity.len() + 1).unwrap_or(0),
            provider_request_payload: error.provider_request_payload.clone(),
            provider_response_payload: match &rec.result {
                Ok(reply) => provider_response_of(reply),
                Err(_) => error.provider_response_payload.clone(),
            },
            provider_request_headers: error.provider_request_headers.clone(),
            warp_routed: error.warp_routed,
            egress_key: error.egress.key.clone(),
            egress_epoch: error.egress.epoch,
            reset_at: error.egress.reset_at,
            ..activity::Input::default()
        },
        now_ms(),
    )
}

pub(crate) fn record_forward(rec: &ForwardRecord<'_>) -> i64 {
    let duration_ms = i64::try_from(rec.started.elapsed().as_millis()).unwrap_or(i64::MAX);
    if let Ok(mut store) = rec.state.activity.lock() {
        store.end_request(rec.flight);
        record_legs(&mut store, rec);
        return record_main(&mut store, rec, duration_ms).unwrap_or(0);
    }
    0
}

/// Provider-stage response: the raw upstream body the
/// lane captured at the dial when it has one, else the
/// normalized reply body (direct chat-wire lanes, where
/// normalized == provider wire).
fn provider_response_of(reply: &UpstreamReply) -> String {
    if reply.provider_response_payload.is_empty() {
        payload_text(&reply.body)
    } else {
        reply.provider_response_payload.clone()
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

#[cfg(test)]
mod log_prefix_tests {
    use super::*;

    fn reply(model_id: &str, source: &str, legs: Vec<ActivityLeg>) -> UpstreamReply {
        UpstreamReply {
            status: 200,
            content_type: Some("application/json".to_string()),
            headers: std::collections::BTreeMap::new(),
            body: br#"{"choices":[{"message":{"content":"hi"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#
                .to_vec(),
            model_id: model_id.to_string(),
            source: source.to_string(),
            connection_id: String::new(),
            responses_wire: false,
            extra_activity: legs,
            guardrail_stream_block: false,
            warp: crate::WarpMark::new(false, false),
            egress: crate::EgressAttribution::default(),
            provider_request_payload: String::new(),
            provider_request_headers: std::collections::BTreeMap::new(),
            provider_response_payload: String::new(),
        }
    }

    fn record(
        state: &std::sync::Arc<AppState>,
        requested: &str,
        result: &Result<UpstreamReply, Box<ForwardError>>,
    ) {
        record_forward(&ForwardRecord {
            state,
            kind: "chat",
            requested: requested.to_string(),
            client: String::new(),
            api_key_id: String::new(),
            api_key_name: String::new(),
            api_key_display: String::new(),
            flight: 0,
            started: std::time::Instant::now(),
            savings: crate::RtkSavings::default(),
            guardrail_block: None,
            detail: LogDetail::default(),
            result,
        });
    }

    /// Direct kc/oc success logs the published id, not
    /// the bare catalog id, and is not a failover.
    /// Combo fallback legs keep their lane prefix.
    #[test]
    fn request_log_keeps_kc_oc_prefix() {
        let dir =
            std::env::temp_dir().join(format!("log-prefix-{}-{}", std::process::id(), now_ms()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let config = crate::Config {
            data_dir: dir.clone(),
            vault: router_core::vault::Vault::new([7u8; 32]),
            ..crate::Config::default()
        };
        let state = crate::build_state(&config);
        record(
            &state,
            "kc/intellect",
            &Ok(reply("intellect", "kilo", vec![])),
        );
        record(
            &state,
            "oc/hy4-flash",
            &Ok(reply("hy4-flash", "zen", vec![])),
        );
        // Bare requested, published prefixed served: same
        // model, never a failover (device: kilo-auto/free
        // -> kc/kilo-auto/free).
        for (requested, served, source) in [
            ("kilo-auto/free", "kilo-auto/free", "kilo"),
            ("hy4-flash", "hy4-flash", "zen"),
            ("qfmodel", "qd/qfmodel", "qoder"),
            ("qfmodel", "qdcn/qfmodel", "qoder-cn"),
            ("gemini-x", "agy/gemini-x", "antigravity-cli"),
            ("claude-x", "kr/claude-x", "kiro"),
            ("mini-x", "mmc/mini-x", "minimax-code"),
        ] {
            record(&state, requested, &Ok(reply(served, source, vec![])));
        }
        // Genuine: cross-lane same bare, and different model.
        record(
            &state,
            "kc/kilo-auto/free",
            &Ok(reply("kilo-auto/free", "zen", vec![])),
        );
        record(
            &state,
            "kilo-auto/free",
            &Ok(reply("other/free", "kilo", vec![])),
        );
        let leg = ActivityLeg {
            model: "intellect".to_string(),
            upstream: "kilo".to_string(),
            status: "error".to_string(),
            status_code: Some(429),
            ..ActivityLeg::default()
        };
        record(
            &state,
            "combo/mix",
            &Ok(reply("hy4-flash", "zen", vec![leg])),
        );
        let events = state
            .activity
            .lock()
            .expect("activity lock")
            .get_detail_events();
        assert_eq!(events.len(), 13, "{events:?}");
        assert_eq!(events[0].model, "kc/intellect");
        assert_eq!(events[0].requested_model, "kc/intellect");
        assert_eq!(events[0].failover_from, "");
        assert_eq!(events[1].model, "oc/hy4-flash");
        assert_eq!(events[1].failover_from, "");
        for event in &events[2..9] {
            assert_eq!(event.failover_from, "", "{event:?}");
        }
        assert_eq!(events[2].model, "kc/kilo-auto/free");
        assert_eq!(events[9].model, "oc/kilo-auto/free");
        assert_eq!(events[9].failover_from, "kc/kilo-auto/free");
        assert_eq!(events[10].failover_from, "kilo-auto/free");
        assert!(events[11].leg);
        assert_eq!(events[11].model, "kc/intellect");
        assert_eq!(events[12].model, "oc/hy4-flash");
        assert_eq!(events[12].failover_from, "combo/mix");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
