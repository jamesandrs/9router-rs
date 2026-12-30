//! Caller authentication, `/v1/models`, forward error types.

use crate::{
    AppState, BTreeMap, HttpRequest, HttpResponse, Json, ModelDef, Response, State, StatusCode,
    Value, anthropic_error_response, client_error, disabled_bare_ids, fetch_catalog, fresh_raw,
    governance, header, hooks, json, keys, model_disabled, now_ms, pricing_snapshot,
    reply_response, retry_headers, stored_snapshot, synced_snapshot, tokensaver,
};

/// Engine lane for the 401 envelope: `OpenAI` shape for
/// chat/models, Anthropic shape for messages, Responses shape
/// (param/retryable) for responses. Messages are Go's
/// `RequireApiKey` strings verbatim on every lane.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AuthLane {
    OpenAi,
    Anthropic,
    Responses,
}

pub(crate) fn auth_refusal(
    lane: AuthLane,
    status: u16,
    message: &str,
    retry_after_secs: Option<u64>,
) -> Response {
    let mut response = match lane {
        AuthLane::Anthropic => anthropic_error_response(status, message),
        AuthLane::OpenAi => {
            let (typ, code) = match status {
                401 => ("authentication_error", "invalid_api_key"),
                429 => ("rate_limit_error", "rate_limit_exceeded"),
                503 => ("api_error", "service_unavailable"),
                _ => ("api_error", "internal_server_error"),
            };
            reply_response(
                status,
                Some("application/json"),
                json!({"error": {"message": message, "type": typ, "code": code}})
                    .to_string()
                    .into_bytes(),
            )
        }
        AuthLane::Responses => {
            let (typ, code) = match status {
                401 => ("authentication_error", "invalid_api_key"),
                429 => ("rate_limit_error", "rate_limit_exceeded"),
                503 => ("api_error", "service_unavailable"),
                _ => ("api_error", "internal_server_error"),
            };
            reply_response(
                status,
                Some("application/json"),
                json!({"error": {
                    "message": message, "type": typ, "param": null,
                    "code": code, "retryable": status == 429 || status == 503,
                }})
                .to_string()
                .into_bytes(),
            )
        }
    };
    if let Some(secs) = retry_after_secs
        && let Ok(value) = header::HeaderValue::from_str(&secs.to_string())
    {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    response
}

/// 1a-ii enforcement gate for one engine request. Stored
/// count > 0 enforces with no loopback exemption; zero stored
/// keys is auth off (`Ok(None)`, local-no-key attribution).
/// A keys store that could not open (corrupt/unreadable DB)
/// fails closed with a named 503 — never open. Failed
/// attempts feed the per-IP backoff (429 + `Retry-After`
/// past the threshold); a correct key always works and
/// clears the window. The presented secret is never logged,
/// echoed, or recorded; failed auth carries no `apiKeyId`.
pub(crate) fn authenticate(
    state: &AppState,
    req: &HttpRequest,
    lane: AuthLane,
    stream_request: bool,
) -> Result<Option<keys::AuthIdentity>, Box<Response>> {
    let header = |name: &str| req.headers().get(name).and_then(|v| v.to_str().ok());
    let presented = keys::extract_presented(
        header("authorization"),
        header("x-api-key"),
        req.uri().query(),
        stream_request,
    );
    let verdict = match state.keys.lock() {
        Ok(mut guard) => match guard.as_mut() {
            Some(store) => store.authenticate(presented.as_deref(), now_ms()),
            // Absent DB opens empty at boot (auth off); a
            // store that failed to open is corrupt/unreadable
            // and fails closed.
            None => keys::AuthVerdict::StoreDown,
        },
        Err(_) => keys::AuthVerdict::StoreDown,
    };
    let peer = req
        .peer_addr()
        .map_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), |a| {
            a.ip()
        });
    match verdict {
        keys::AuthVerdict::Off => Ok(None),
        keys::AuthVerdict::Allowed(mut identity) => {
            if let Ok(mut backoff) = state.auth_backoff.lock() {
                backoff.record_success(peer);
            }
            // V6 global tier (least specific): settings
            // rateLimitEnabled + defaultRpm/Tpm/Concurrency
            // fill only axes plan+key left zero (Go
            // `limitsFor`); read fresh per request.
            let raw = fresh_raw(state);
            if raw.get("rateLimitEnabled").and_then(Value::as_bool) == Some(true) {
                let num = |field: &str| raw.get(field).and_then(Value::as_i64).unwrap_or(0).max(0);
                identity.governance =
                    identity
                        .governance
                        .resolved_with_global(governance::GlobalDefaults {
                            rpm: num("defaultRpm"),
                            tpm: num("defaultTpm"),
                            concurrency: num("defaultConcurrency"),
                        });
            }
            Ok(Some(*identity))
        }
        keys::AuthVerdict::StoreDown => Err(Box::new(auth_refusal(
            lane,
            503,
            keys::MSG_STORE_DOWN,
            None,
        ))),
        refusal => {
            let retry = state
                .auth_backoff
                .lock()
                .ok()
                .and_then(|mut backoff| backoff.record_failure(peer, now_ms()));
            // Count-only attribution: no apiKeyId, no secret.
            tracing::warn!(
                peer = %peer,
                backoff = retry.is_some(),
                "client-key authentication failed"
            );
            let message = refusal.refusal_message().unwrap_or(keys::MSG_INVALID);
            match retry {
                Some(secs) => Err(Box::new(auth_refusal(
                    lane,
                    429,
                    keys::MSG_BACKOFF,
                    Some(secs),
                ))),
                None => Err(Box::new(auth_refusal(lane, 401, message, None))),
            }
        }
    }
}

/// Whether a chat-shaped request body asks for streaming
/// (the only turns a query-string key may authenticate).
pub(crate) fn body_stream_flag(body: &str) -> bool {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|value| value.get("stream").and_then(Value::as_bool))
        .unwrap_or(false)
}

pub(crate) async fn models(req: HttpRequest, State(state): State) -> Response {
    let identity = match authenticate(&state, &req, AuthLane::OpenAi, false) {
        Ok(identity) => identity,
        Err(refusal) => return *refusal,
    };
    // Governance allowlist filters the catalog for this key
    // (models + combos); ungoverned/no-key sees everything.
    let allowed = |id: &str| {
        identity
            .as_ref()
            .is_none_or(|identity| identity.governance.model_allowed(id))
    };
    let models = fetch_catalog(&state);
    // Disabled models are not listed: the provider page's
    // disable toggle gates /v1/models (routable/published
    // already excluded them; this handler did not).
    let raw = fresh_raw(&state);
    let disabled_combos = disabled_bare_ids(&raw, &["combos", "combo"]);
    let user = pricing_snapshot(&state);
    let synced = synced_snapshot(&state);
    let mut data: Vec<Value> = models
        .iter()
        .filter(|m| m.kind != "systemone" && allowed(&m.id) && !model_disabled(&raw, m))
        .map(|m| {
            // Go /v1/models entry: capabilities +
            // context_length/max_completion_tokens mirrors,
            // synced snapshot overlaid fill-only.
            let (caps, context, output) =
                crate::dashboard::models::model_capabilities_value(m, &synced);
            // omp (oh-my-pi) discovery fields: name/
            // display_name, supported_endpoint_types for
            // `discovery.type: proxy`, reasoning ladder,
            // architecture modalities, limits pair. Both
            // wires are served for every published model.
            let name = if m.name.is_empty() { &m.id } else { &m.name };
            let mut object = json!({
                "id": m.id,
                "object": "model",
                "created": 0,
                "owned_by": m.source,
                "name": name,
                "display_name": name,
                "supported_endpoint_types": ["openai", "anthropic"],
                "reasoning": m.reasoning,
                "architecture": {
                    "input_modalities": m.input,
                    "output_modalities": ["text"],
                },
                "capabilities": caps,
                "context_length": context,
                "max_completion_tokens": output,
                "limits": {
                    "max_input_tokens": context.saturating_sub(output),
                    "max_output_tokens": output,
                },
                "top_provider": { "max_completion_tokens": output },
            });
            if m.reasoning {
                object["thinking_levels"] =
                    json!(["none", "low", "medium", "high", "xhigh", "max"]);
                object["supported_reasoning_levels"] =
                    json!(["none", "low", "medium", "high", "xhigh", "max"]);
                object["default_reasoning_level"] = json!("medium");
            }
            if let Some(pricing) = crate::dashboard::models::model_pricing_value(
                &router_core::pricing::canonical_provider(&m.source),
                &m.id,
                &user,
                &synced,
            ) {
                object["pricing"] = pricing;
            }
            object
        })
        .collect();
    // Stored combos are listed as combo/<name> and execute with
    // member-order failover in the forward path. Pricing
    // inherits from the first leaf, as in Go.
    let combos = stored_snapshot(&state).combos;
    for combo in combos.iter().filter(|combo| {
        allowed(&router_core::config_store::combo_id(&combo.name))
            && !disabled_combos.contains(&combo.name)
    }) {
        let mut object = json!({
            "id": router_core::config_store::combo_id(&combo.name),
            "object": "model",
            "created": 0,
            "owned_by": "combo",
            "name": combo.name,
            "display_name": combo.name,
            "supported_endpoint_types": ["openai", "anthropic"],
        });
        if let Some((caps, context, output)) =
            crate::dashboard::models::combo_capabilities_value(&models, &combos, combo, &synced)
        {
            object["capabilities"] = caps;
            object["context_length"] = json!(context);
            object["max_completion_tokens"] = json!(output);
        }
        if let Some(pricing) =
            crate::dashboard::models::combo_pricing_value(&models, &combos, combo, &user, &synced)
        {
            object["pricing"] = pricing;
        }
        data.push(object);
    }
    Json(json!({ "object": "list", "data": data })).into_response()
}

pub(crate) fn error_response(
    status: i64,
    typ: &str,
    message: &str,
    retry_after_ms: i64,
) -> Response {
    let error = client_error(status, typ, message, retry_after_ms);
    let body = json!({
        "error": {
            "message": message,
            "type": error.typ,
            "code": error.code,
        }
    });
    let status = StatusCode::from_u16(u16::try_from(error.status).unwrap_or(500))
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut builder = HttpResponse::build(status);
    builder.content_type("application/json");
    for (key, value) in retry_headers(&error) {
        if let (Ok(name), Ok(value)) = (
            header::HeaderName::from_bytes(key.as_bytes()),
            header::HeaderValue::from_str(&value),
        ) {
            builder.insert_header((name, value));
        }
    }
    builder.body(body.to_string())
}

/// RTK savings for one request, recorded on the main/judge
/// activity row only (legs stay zero: RTK ran once pre-combo,
/// counting it per leg would double count). Counts only.
#[derive(Clone, Default)]
pub(crate) struct RtkSavings {
    pub(crate) tokens_saved: i64,
    pub(crate) original_tokens: i64,
    pub(crate) categories: tokensaver::rtk::CategoryCounts,
}

/// One fusion panel leg's activity row data (recorded before
/// the judge row; requested model is the combo, model is the
/// leg). Cost is priced at leg completion so dashboard totals
/// sum legs + judge while client usage stays judge-only.
#[derive(Clone)]
pub(crate) struct ActivityLeg {
    pub(crate) model: String,
    pub(crate) upstream: String,
    pub(crate) input_tokens: i64,
    pub(crate) output_tokens: i64,
    pub(crate) cached_tokens: i64,
    pub(crate) cost: f64,
    pub(crate) duration_ms: i64,
    pub(crate) status: String,
    pub(crate) status_code: Option<i64>,
}

/// A buffered upstream reply, before wire translation.
#[derive(Clone)]
pub(crate) struct UpstreamReply {
    pub(crate) status: u16,
    pub(crate) content_type: Option<String>,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) body: Vec<u8>,
    pub(crate) model_id: String,
    /// Serving upstream id (`zen`/`kilo`), for activity.
    pub(crate) source: String,
    pub(crate) responses_wire: bool,
    pub(crate) extra_activity: Vec<ActivityLeg>,
    /// Post-commit streaming guardrail block: body is the
    /// released settled prefix (chat-shape SSE); lane
    /// transforms append their block terminal frame.
    pub(crate) guardrail_stream_block: bool,
    /// Warp reactive-hop budget exhausted on this 429:
    /// terminal verbatim reply — outer retry/failover
    /// layers must not re-dial or rotate again.
    pub(crate) warp_429_terminal: bool,
}

pub(crate) struct ForwardError {
    pub(crate) status: i64,
    pub(crate) message: String,
    pub(crate) typ: String,
    pub(crate) retry_after_ms: i64,
    /// Model/upstream the attempt died on, for activity;
    /// empty when resolution never got that far.
    pub(crate) model: String,
    pub(crate) source: String,
    pub(crate) extra_activity: Box<[ActivityLeg]>,
    /// Outbound guardrail block (451): lanes answer the exact
    /// Go envelope instead of their lane error shape, and the
    /// failure is non-retryable by construction (the scan runs
    /// after every combo/fusion attempt, on the final reply).
    pub(crate) guardrail_blocked: bool,
    /// Streaming block before any frame settled: lanes
    /// answer plain 502 (Go `http.Error` pre-commit shape)
    /// instead of the buffered 451 envelope.
    pub(crate) guardrail_stream_precommit: bool,
    /// Operator hook refusal (pre verdict verbatim or
    /// blocking 503): lanes relay status/body/content-type
    /// unchanged; terminal, never failover.
    pub(crate) hook: Option<Box<hooks::HookRejection>>,
    /// Per-key governance denial (allowlist/quota/budget/
    /// rate/concurrency): lanes render their own error
    /// shape with the governance code — never through
    /// `client_error`, which would remap 403 to a provider
    /// 503. Terminal, pre-dial, no activity row (like an
    /// inbound guardrail block).
    pub(crate) governance: Option<Box<governance::Denial>>,
}

pub(crate) fn governance_error(denial: governance::Denial, requested: &str) -> Box<ForwardError> {
    Box::new(ForwardError {
        status: i64::from(denial.status),
        message: denial.message.clone(),
        typ: String::new(),
        retry_after_ms: denial
            .retry_after_secs
            .map_or(0, |secs| i64::try_from(secs).unwrap_or(0) * 1000),
        model: requested.to_string(),
        source: String::new(),
        extra_activity: Box::default(),
        guardrail_blocked: false,
        guardrail_stream_precommit: false,
        hook: None,
        governance: Some(Box::new(denial)),
    })
}

/// Lane shape for a governance denial (same envelopes as
/// auth refusals, governance code preserved).
pub(crate) fn governance_refusal(lane: AuthLane, denial: &governance::Denial) -> Response {
    // Go error-type parity for the V5 session shapes:
    // 402 billing_error, iteration 429 insufficient_quota
    // (WriteJSONErrorType), require-id 400 invalid_request.
    let typ = match (denial.status, denial.code) {
        (403, _) => "permission_error",
        (402, _) => "billing_error",
        (429, "insufficient_quota") => "insufficient_quota",
        (429, _) => "rate_limit_error",
        (400, _) => "invalid_request_error",
        _ => "api_error",
    };
    let mut response = match lane {
        AuthLane::OpenAi => reply_response(
            denial.status,
            Some("application/json"),
            json!({"error": {
                "message": denial.message, "type": typ, "code": denial.code,
            }})
            .to_string()
            .into_bytes(),
        ),
        AuthLane::Anthropic => anthropic_error_response(denial.status, &denial.message),
        AuthLane::Responses => reply_response(
            denial.status,
            Some("application/json"),
            json!({"error": {
                "message": denial.message, "type": typ, "param": null,
                "code": denial.code, "retryable": denial.status == 429,
            }})
            .to_string()
            .into_bytes(),
        ),
    };
    if let Some(secs) = denial.retry_after_secs
        && let Ok(value) = header::HeaderValue::from_str(&secs.to_string())
    {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    for (name, value) in &denial.headers {
        if let (Ok(name), Ok(value)) = (
            header::HeaderName::from_bytes(name.as_bytes()),
            header::HeaderValue::from_str(value),
        ) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

pub(crate) fn forward_error(status: i64, message: String) -> Box<ForwardError> {
    Box::new(ForwardError {
        status,
        message,
        typ: String::new(),
        retry_after_ms: 0,
        model: String::new(),
        source: String::new(),
        extra_activity: Box::default(),
        guardrail_blocked: false,
        guardrail_stream_precommit: false,
        hook: None,
        governance: None,
    })
}

pub(crate) fn forward_error_for(
    model: &ModelDef,
    status: i64,
    message: String,
) -> Box<ForwardError> {
    let mut error = forward_error(status, message);
    error.model.clone_from(&model.id);
    error.source.clone_from(&model.source);
    error
}

/// Guardrail refusal error carrying reply identity/legs.
pub(crate) fn guardrail_block_error(
    reply: &mut UpstreamReply,
    status: i64,
    stream_precommit: bool,
) -> Box<ForwardError> {
    let mut error = forward_error(
        status,
        "Response blocked by a configured guardrail policy.".to_string(),
    );
    error.typ = "guardrail_error".to_string();
    error.model.clone_from(&reply.model_id);
    error.source.clone_from(&reply.source);
    error.extra_activity = std::mem::take(&mut reply.extra_activity).into_boxed_slice();
    error.guardrail_blocked = true;
    error.guardrail_stream_precommit = stream_precommit;
    error
}
