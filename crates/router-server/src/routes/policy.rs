//! Tokensaver/RTK test routes, guardrails and hook wiring.

use crate::{
    AppState, ForwardError, HttpRequest, ModelDef, Ordering, Response, State, Uri, error_response,
    forward_error, fresh_raw, guardrails, hooks, json, keys, now_ms, reply_response, tokensaver,
    web,
};

/// `POST /api/tokensaver/caveman/test` (T1a): dashboard-gated
/// like every `/api/*` route (session once login is on, CSRF
/// on mutation); the sample text is answered, never logged.
pub(crate) async fn api_caveman_test(body: String) -> Response {
    let (status, value) = tokensaver::caveman_test(&body);
    reply_response(
        status,
        Some("application/json"),
        value.to_string().into_bytes(),
    )
}

/// `POST /api/tokensaver/rtk/test` (R6): dashboard-gated
/// like caveman/test (session once login is on, CSRF on
/// mutation, client key never grants); the payload rides
/// the route table cap (2MiB + 256KiB) via the `String`
/// extractor and the sample is answered, never logged or
/// persisted. Body `{text, command?, stderr?}`; no
/// command means verbatim passthrough, legacy `config`
/// is accepted and ignored (levels deprecated).
pub(crate) async fn api_rtk_test(State(state): State, body: String) -> Response {
    let raw = fresh_raw(&state);
    let disabled = tokensaver::rtk::config::disabled_from_raw(&raw);
    let custom = tokensaver::rtk::custom::load_fresh(&state.data_dir, &raw);
    let (status, value) = tokensaver::rtk::rtk_test_custom(&body, &disabled, &custom.registry);
    reply_response(
        status,
        Some("application/json"),
        value.to_string().into_bytes(),
    )
}

/// `GET /api/tokensaver/rtk/filters` (R6): the embedded
/// TOML catalog plus claimed handler commands,
/// dashboard-gated like `rtk/test`.
pub(crate) async fn api_rtk_filters(State(state): State) -> Response {
    let raw = fresh_raw(&state);
    let disabled = tokensaver::rtk::config::disabled_from_raw(&raw);
    let marker = tokensaver::rtk::config::stats_marker(&raw);
    let custom = tokensaver::rtk::custom::load_fresh(&state.data_dir, &raw);
    let (status, value) =
        tokensaver::rtk::rtk_filters_custom(&disabled, marker.as_ref(), Some(&custom));
    reply_response(
        status,
        Some("application/json"),
        value.to_string().into_bytes(),
    )
}

/// `POST /api/tokensaver/rtk/trust` (R8): trust/revoke
/// a custom TOML source by SHA-256 pin. Dashboard-gated
/// like every `/api/*` mutation (session once login is
/// on, CSRF on mutation, client key never grants).
pub(crate) async fn api_rtk_trust(State(state): State, body: String) -> Response {
    let raw = fresh_raw(&state);
    let (status, value) = tokensaver::rtk::rtk_trust(&state.data_dir, &raw, &body);
    reply_response(
        status,
        Some("application/json"),
        value.to_string().into_bytes(),
    )
}

/// Guardrails dashboard routes: one core
/// over the store; a store that failed to open answers an
/// honest 500 instead of bricking the server.
pub(crate) fn guardrails_reply(
    state: &AppState,
    method: &str,
    path: &str,
    id: Option<&str>,
    query: Option<&str>,
    body: &str,
) -> Response {
    let outcome = state.guardrails.lock().map_or_else(
        |_| {
            (
                500,
                json!({"error": {"message": "guardrails store lock poisoned",
                        "type": "server_error", "code": "internal_server_error"}}),
            )
        },
        |guard| match guard.as_ref() {
            Some(store) => guardrails::dashboard_op(store, method, path, id, query, body, now_ms()),
            None => (
                500,
                json!({"error": {"message": format!(
                            "guardrails store unavailable: {}",
                            state.guardrails_error.as_deref().unwrap_or("unknown error")),
                        "type": "server_error", "code": "internal_server_error"}}),
            ),
        },
    );
    reply_response(
        outcome.0,
        Some("application/json"),
        outcome.1.to_string().into_bytes(),
    )
}

pub(crate) async fn api_guardrails(
    req: HttpRequest,
    State(state): State,
    uri: Uri,
    body: String,
) -> Response {
    guardrails_reply(
        &state,
        req.method().as_str(),
        req.path(),
        None,
        uri.query(),
        &body,
    )
}

pub(crate) async fn api_guardrails_id(
    req: HttpRequest,
    State(state): State,
    uri: Uri,
    path: web::Path<String>,
    body: String,
) -> Response {
    guardrails_reply(
        &state,
        req.method().as_str(),
        "/api/guardrails/policies",
        Some(&path),
        uri.query(),
        &body,
    )
}

/// Inbound guardrails enforcement (fail-open): resolve
/// global + apikey policy and return the verdict. Disabled
/// switch, missing store, or a poisoned lock forward the
/// original body unscanned (server-log audit only, no
/// matched text). Callers apply `Masked`/`Block` before
/// parse/provider/activity, so blocked requests write no
/// activity row — only the guardrail audit row.
pub(crate) fn guardrails_inbound(
    state: &AppState,
    identity: Option<&keys::AuthIdentity>,
    body: &str,
) -> (guardrails::Verdict, guardrails::MaskAllow) {
    let raw = fresh_raw(state);
    if !guardrails::guardrails_enabled(&raw) && !guardrails::injection_guard_enabled(&raw) {
        return (guardrails::Verdict::Pass, guardrails::MaskAllow::default());
    }
    let Ok(guard) = state.guardrails.lock() else {
        tracing::warn!("guardrails store lock poisoned; forwarding unscanned (fail-open)");
        return (guardrails::Verdict::Pass, guardrails::MaskAllow::default());
    };
    let Some(store) = guard.as_ref() else {
        tracing::warn!("guardrails store unavailable; forwarding unscanned (fail-open)");
        return (guardrails::Verdict::Pass, guardrails::MaskAllow::default());
    };
    guardrails::inbound_scan(
        store,
        &raw,
        identity.map_or("", |identity| identity.id.as_str()),
        body,
        now_ms(),
    )
}

/// Go block response: 400 `OpenAI` envelope, identical on
/// chat/messages/responses/playground. Names no detector
/// and carries no matched text.
pub(crate) fn guardrails_block_response() -> Response {
    reply_response(
        400,
        Some("application/json"),
        guardrails::BLOCK_BODY.as_bytes().to_vec(),
    )
}

/// Apply a verdict to a lane body: `Ok(body)` to forward
/// (original byte-identical on `Pass`/`warn`/`log_only`, masked
/// rewrite on Masked), `Err(response)` on Block.
pub(crate) fn guardrails_apply(
    state: &AppState,
    identity: Option<&keys::AuthIdentity>,
    body: String,
) -> Result<(String, guardrails::MaskAllow), Box<Response>> {
    match guardrails_inbound(state, identity, &body) {
        (guardrails::Verdict::Pass, allow) => Ok((body, allow)),
        (guardrails::Verdict::Masked(masked), allow) => Ok((masked, allow)),
        (guardrails::Verdict::Block, _) => Err(Box::new(guardrails_block_response())),
    }
}

/// Outbound guardrails enforcement (fail-open): resolve
/// global -> provider -> model -> apikey on the requested
/// model and the actual final provider (`reply.source`,
/// the winning attempt / fusion judge — activity
/// `upstream` naming) and scan the buffered non-streaming
/// response once. Disabled
/// switch, missing store, or a poisoned lock forward the
/// response unscanned (server-log audit only). Streaming
/// responses go through `guardrails_outbound_stream`.
/// Chat-lane variant: inbound guardrails, then G4 privacy
/// placeholders when `privacyMaskingEnabled` is on
/// (default off). Fail-closed 503 when masking cannot run
/// (oversize/non-object) — never forward unmasked. Media
/// lanes keep `guardrails_apply` (no restore path there;
/// masking an embedding input would change its meaning).
pub(crate) fn guardrails_apply_chat(
    state: &AppState,
    identity: Option<&keys::AuthIdentity>,
    body: String,
) -> Result<(String, guardrails::InboundGuard), Box<Response>> {
    let (body, mask_allow) = guardrails_apply(state, identity, body)?;
    let raw = fresh_raw(state);
    if !guardrails::privacy_masking_enabled(&raw) {
        return Ok((
            body,
            guardrails::InboundGuard {
                mask_allow,
                privacy: None,
            },
        ));
    }
    match guardrails::PrivacyMasker::mask_body(&body) {
        Some((masked, privacy)) => Ok((
            masked,
            guardrails::InboundGuard {
                mask_allow,
                privacy: Some(privacy),
            },
        )),
        None => Err(Box::new(reply_response(
            503,
            Some("application/json"),
            guardrails::PRIVACY_UNAVAILABLE_BODY.as_bytes().to_vec(),
        ))),
    }
}

pub(crate) fn guardrails_outbound(
    state: &AppState,
    identity: Option<&keys::AuthIdentity>,
    provider: &str,
    requested_model: &str,
    body: &str,
    schema: Option<&guardrails::ResponseSchema>,
    allow: &guardrails::MaskAllow,
) -> guardrails::Verdict {
    let raw = fresh_raw(state);
    if !guardrails::guardrails_enabled(&raw) {
        return guardrails::Verdict::Pass;
    }
    let Ok(guard) = state.guardrails.lock() else {
        tracing::warn!("guardrails store lock poisoned; forwarding response unscanned (fail-open)");
        return guardrails::Verdict::Pass;
    };
    let Some(store) = guard.as_ref() else {
        tracing::warn!("guardrails store unavailable; forwarding response unscanned (fail-open)");
        return guardrails::Verdict::Pass;
    };
    guardrails::outbound_scan_allow(
        store,
        &raw,
        &guardrails::Target {
            provider: provider.to_string(),
            model: requested_model.to_string(),
            api_key_id: identity.map_or_else(String::new, |identity| identity.id.clone()),
        },
        body,
        schema,
        allow,
        now_ms(),
    )
}

pub(crate) fn guardrails_enabled_now(state: &AppState) -> bool {
    guardrails::guardrails_enabled(&fresh_raw(state))
}

/// Go outbound block response: 451 envelope, identical on
/// chat/messages/responses/playground. Names no detector
/// and carries no matched text.
pub(crate) fn guardrails_outbound_block_response() -> Response {
    reply_response(
        451,
        Some("application/json"),
        guardrails::OUTBOUND_BLOCK_BODY.as_bytes().to_vec(),
    )
}

/// Outbound streaming guardrails (fail-open): per-channel
/// hold-back transform over the normalized chat-shape SSE.
/// Disabled switch, missing store, or a poisoned lock
/// forward the stream unscanned (server-log audit only).
pub(crate) fn guardrails_outbound_stream(
    state: &AppState,
    identity: Option<&keys::AuthIdentity>,
    provider: &str,
    requested_model: &str,
    body: &str,
    schema: Option<&guardrails::ResponseSchema>,
    allow: &guardrails::MaskAllow,
) -> guardrails::StreamVerdict {
    let raw = fresh_raw(state);
    if !guardrails::guardrails_enabled(&raw) {
        return guardrails::StreamVerdict::Pass;
    }
    let Ok(guard) = state.guardrails.lock() else {
        tracing::warn!("guardrails store lock poisoned; forwarding stream unscanned (fail-open)");
        return guardrails::StreamVerdict::Pass;
    };
    let Some(store) = guard.as_ref() else {
        tracing::warn!("guardrails store unavailable; forwarding stream unscanned (fail-open)");
        return guardrails::StreamVerdict::Pass;
    };
    guardrails::outbound_stream_scan_allow(
        store,
        &raw,
        &guardrails::Target {
            provider: provider.to_string(),
            model: requested_model.to_string(),
            api_key_id: identity.map_or_else(String::new, |identity| identity.id.clone()),
        },
        body,
        schema,
        allow,
        now_ms(),
    )
}

/// Pre-commit streaming block: Go `http.Error` plain 502,
/// identical on every lane (no frame settled yet in the
/// hold-back simulation). Names no detector.
pub(crate) fn guardrails_stream_precommit_response() -> Response {
    reply_response(
        502,
        Some("text/plain; charset=utf-8"),
        format!("{}.\n", guardrails::STREAM_BLOCK_MESSAGE).into_bytes(),
    )
}

/// Hook refusal relay: the hook's own status/body/
/// content-type verbatim (pre verdict) or the blocking
/// 503 `hook_error` envelope. Never contains the hook URL.
pub(crate) fn hook_rejection_response(error: &ForwardError) -> Response {
    match &error.hook {
        Some(rejection) => reply_response(
            rejection.status,
            rejection.content_type.as_deref(),
            rejection.body.clone(),
        ),
        None => error_response(error.status, &error.typ, &error.message, 0),
    }
}

/// Per-request hook stage: resolved lists + correlation.
/// Empty lists = zero-latency pass-through everywhere.
#[derive(Clone)]
pub(crate) struct HookRun {
    pub(crate) lists: hooks::HookLists,
    pub(crate) ctx: hooks::HookContext,
}

pub(crate) fn hook_run(state: &AppState, identity: Option<&keys::AuthIdentity>) -> HookRun {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    HookRun {
        lists: hooks::from_raw(&fresh_raw(state)),
        ctx: hooks::HookContext {
            request_id: format!("req-{}-{n}", now_ms()),
            api_key_id: identity.map_or_else(String::new, |i| i.id.clone()),
            model: String::new(),
        },
    }
}

pub(crate) fn hook_forward_error(
    rejection: hooks::HookRejection,
    model: &ModelDef,
) -> Box<ForwardError> {
    hook_forward_error_parts(rejection, &model.id, &model.source)
}

pub(crate) fn hook_forward_error_parts(
    rejection: hooks::HookRejection,
    model_id: &str,
    source: &str,
) -> Box<ForwardError> {
    let mut error = forward_error(
        i64::from(rejection.status),
        if rejection.kind == "hook_rejected" {
            "request rejected by an operator pre-call hook".to_string()
        } else {
            "operator hook failed (blocking)".to_string()
        },
    );
    error.typ = "hook_error".to_string();
    error.model = model_id.to_string();
    error.source = source.to_string();
    error.hook = Some(Box::new(rejection));
    error
}
