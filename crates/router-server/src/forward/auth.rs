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

/// `/v1/models` published id: Zen/Kilo carry their
/// provider prefix (`oc/<bare>`, `kc/<bare>`, Harry
/// 2026-12-30 — omp showed `9router/hy4-flash`, exact
/// spelling is `9router/oc/hy4-flash`); every other
/// source already publishes prefixed (`kr/`, `ag/`,
/// custom `{prefix}/`) or bare, unchanged. Routing
/// already resolves `oc/`/`kc/` lane-scoped
/// (`resolve_entry`), bare spellings still resolve.
fn published_model_id(model: &ModelDef) -> String {
    let prefix = match model.source.as_str() {
        "zen" => Some("oc"),
        "kilo" => Some("kc"),
        _ => None,
    };
    match prefix {
        Some(prefix) if !model.id.starts_with(&format!("{prefix}/")) => {
            format!("{prefix}/{}", model.id)
        }
        _ => model.id.clone(),
    }
}

/// One combo's `/v1/models` row: same omp discovery
/// shape as model rows (Harry 2026-12-30: combos not
/// recognized in omp — the combo row lacked
/// reasoning/architecture/limits/`top_provider`/
/// thinking ladder model rows carry, and an
/// unresolvable combo lacked even context/output).
/// Caps/limits aggregate narrowest leaf; floor
/// 128k/4k when no leaf resolves. Pricing inherits
/// from the first leaf, as in Go.
fn combo_model_row(
    models: &[ModelDef],
    combos: &[router_core::config_store::Combo],
    combo: &router_core::config_store::Combo,
    user: &router_core::pricing::UserPricing,
    synced: &router_core::pricing::SyncedPricing,
) -> Value {
    // Same omp discovery shape as model rows (Harry
    // 2026-12-30: combos not recognized in omp — the
    // combo row lacked reasoning/architecture/limits/
    // top_provider/thinking ladder model rows carry,
    // and an unresolvable/empty combo lacked even
    // context/output). Caps/limits aggregate narrowest
    // leaf; floor 128k/4k when no leaf resolves.
    let (caps, context, output) =
        crate::dashboard::models::combo_capabilities_value(models, combos, combo, synced)
            .unwrap_or_else(|| {
                (
                    crate::dashboard::models::detected_caps_value(None, synced),
                    128_000,
                    4_096,
                )
            });
    let reasoning = caps["reasoning"].as_bool().unwrap_or(false);
    let mut input_modalities = vec!["text"];
    if caps["vision"].as_bool().unwrap_or(false) {
        input_modalities.push("image");
    }
    if caps["audioInput"].as_bool().unwrap_or(false) {
        input_modalities.push("audio");
    }
    let mut object = json!({
        "id": router_core::config_store::combo_id(&combo.name),
        "object": "model",
        "created": 0,
        "owned_by": "combo",
        "name": combo.name,
        "display_name": combo.name,
        "supported_endpoint_types": ["openai", "anthropic"],
        "reasoning": reasoning,
        "architecture": {
            "input_modalities": input_modalities,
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
    if reasoning {
        object["thinking_levels"] = json!(["none", "low", "medium", "high", "xhigh", "max"]);
        object["supported_reasoning_levels"] =
            json!(["none", "low", "medium", "high", "xhigh", "max"]);
        object["default_reasoning_level"] = json!("medium");
    }
    if let Some(pricing) =
        crate::dashboard::models::combo_pricing_value(models, combos, combo, user, synced)
    {
        object["pricing"] = pricing;
    }
    object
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
        .filter(|m| {
            m.kind != "systemone"
                && (allowed(&m.id) || allowed(&published_model_id(m)))
                && !model_disabled(&raw, m)
        })
        .map(|m| {
            // Go /v1/models entry: capabilities +
            // context_length/max_completion_tokens mirrors,
            // synced snapshot overlaid fill-only.
            let resolved = crate::dashboard::models::resolve_caps(m, &raw, &synced);
            let caps = crate::dashboard::models::resolved_capabilities_value(&resolved);
            let (context, output) = (resolved.context, resolved.output);
            let mut modalities = m.input.clone();
            if resolved.vision() && !modalities.iter().any(|x| x == "image") {
                modalities.push("image".into());
            }
            if !resolved.vision() {
                modalities.retain(|x| x != "image");
            }
            // omp (oh-my-pi) discovery fields: name/
            // display_name, supported_endpoint_types for
            // `discovery.type: proxy`, reasoning ladder,
            // architecture modalities, limits pair. Both
            // wires are served for every published model.
            let name = if m.name.is_empty() { &m.id } else { &m.name };
            let mut object = json!({
                "id": published_model_id(m),
                "object": "model",
                "created": 0,
                "owned_by": m.source,
                "name": name,
                "display_name": name,
                "supported_endpoint_types": ["openai", "anthropic"],
                "reasoning": resolved.reasoning(),
                "architecture": {
                    "input_modalities": modalities,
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
            if resolved.reasoning() {
                object["thinking_levels"] = json!(resolved.efforts);
                object["supported_reasoning_levels"] = json!(resolved.efforts);
                object["default_reasoning_level"] = json!(
                    resolved
                        .efforts
                        .iter()
                        .find(|e| *e == "medium")
                        .cloned()
                        .unwrap_or_else(|| resolved.efforts.first().cloned().unwrap_or_default())
                );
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
        let object = combo_model_row(&models, &combos, combo, &user, &synced);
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
/// Masked dispatch egress attribution.
#[derive(Clone, Default)]
pub(crate) struct EgressAttribution {
    pub(crate) key: String,
    pub(crate) epoch: Option<i64>,
    pub(crate) reset_at: Option<i64>,
}

#[derive(Clone, Default)]
pub(crate) struct ActivityLeg {
    pub(crate) model: String,
    pub(crate) upstream: String,
    pub(crate) connection_id: String,
    pub(crate) input_tokens: i64,
    pub(crate) output_tokens: i64,
    pub(crate) cached_tokens: i64,
    pub(crate) cost: f64,
    pub(crate) duration_ms: i64,
    pub(crate) status: String,
    pub(crate) status_code: Option<i64>,
    /// Detailed-log snapshot for this leg: model caps,
    /// upstream error text, redacted-on-record headers.
    pub(crate) context_window: Option<i64>,
    pub(crate) max_output_tokens: Option<i64>,
    pub(crate) upstream_error: String,
    pub(crate) response_headers: BTreeMap<String, String>,
    /// 1-based attempt index in the turn; 0 = unnumbered
    /// (record path numbers legs in order when unset).
    pub(crate) attempt_index: i64,
    /// Wall-clock attempt start (epoch ms); 0 = unknown.
    pub(crate) started_at_ms: i64,
    /// Provider-side capture where the lane has it;
    /// empty = not captured (never the client payload).
    pub(crate) provider_request_payload: String,
    pub(crate) provider_response_payload: String,
    pub(crate) provider_request_headers: BTreeMap<String, String>,
    /// This attempt's provider dial went through the
    /// Warp egress (stamped at dispatch, `send_once`).
    pub(crate) warp_routed: bool,
    pub(crate) egress: EgressAttribution,
}

/// Exact 9router->provider request capture for one
/// attempt (full in, `OmniRoute` pipeline): the lane
/// records the body/headers it actually dialed into
/// this slot; dispatch stamps it onto the outcome.
/// Headers are redacted by the activity store on
/// record, never stored verbatim.
#[derive(Clone, Default)]
pub(crate) struct ProviderCaptureSlot {
    pub(crate) request: Option<(String, BTreeMap<String, String>)>,
    /// Raw provider response body/stream as dialed,
    /// before lane decoding to chat shape.
    pub(crate) response: String,
}

pub(crate) type ProviderCapture = std::sync::Arc<std::sync::Mutex<ProviderCaptureSlot>>;

pub(crate) fn new_provider_capture() -> ProviderCapture {
    std::sync::Arc::new(std::sync::Mutex::new(ProviderCaptureSlot::default()))
}

/// Record one dial's exact provider request.
pub(crate) fn capture_provider_request(
    slot: &ProviderCapture,
    body: &[u8],
    headers: BTreeMap<String, String>,
) {
    // Above the store's 1 Mi bound so its truncation
    // marker stays truthful; never split a char.
    const CAP: usize = 1_100_000;
    let slice = &body[..body.len().min(CAP)];
    let valid = match std::str::from_utf8(slice) {
        Err(error) if error.error_len().is_none() => error.valid_up_to(),
        _ => slice.len(),
    };
    if let Ok(mut guard) = slot.lock() {
        guard.request = Some((
            String::from_utf8_lossy(&slice[..valid]).into_owned(),
            headers,
        ));
        // A redial replaces the prior attempt's response.
        guard.response.clear();
    }
}

/// Record one dial whose headers are name/value pairs
/// (Kiro/Antigravity inference headers).
pub(crate) fn capture_provider_request_pairs(
    slot: &ProviderCapture,
    body: &[u8],
    headers: &[(String, String)],
) {
    capture_provider_request(slot, body, headers.iter().cloned().collect());
}

/// Record/append the raw provider response (buffered
/// body or live stream chunks), bounded like the
/// request capture.
pub(crate) fn capture_provider_response(slot: &ProviderCapture, body: &[u8]) {
    const CAP: usize = 1_100_000;
    if let Ok(mut guard) = slot.lock() {
        if guard.response.len() >= CAP {
            return;
        }
        let take = (CAP - guard.response.len()).min(body.len());
        let slice = &body[..take];
        let valid = match std::str::from_utf8(slice) {
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            _ => slice.len(),
        };
        guard
            .response
            .push_str(&String::from_utf8_lossy(&slice[..valid]));
    }
}

/// Warp egress mark on one attempt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WarpMark {
    /// Dialed direct (or egress unknown).
    #[default]
    Direct,
    /// Dialed through the Warp egress.
    Routed,
    /// Warp-routed and the reactive-hop budget is
    /// exhausted on this 429 (terminal verbatim).
    Terminal429,
}

impl WarpMark {
    pub(crate) fn new(terminal_429: bool, routed: bool) -> Self {
        if terminal_429 {
            Self::Terminal429
        } else if routed {
            Self::Routed
        } else {
            Self::Direct
        }
    }

    pub(crate) fn routed(self) -> bool {
        self != Self::Direct
    }

    pub(crate) fn terminal_429(self) -> bool {
        self == Self::Terminal429
    }

    pub(crate) fn mark_routed(&mut self) {
        if *self == Self::Direct {
            *self = Self::Routed;
        }
    }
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
    /// Serving connection/account id when the lane picked
    /// one (Antigravity/Kiro), for the detailed log.
    pub(crate) connection_id: String,
    pub(crate) responses_wire: bool,
    pub(crate) extra_activity: Vec<ActivityLeg>,
    /// Post-commit streaming guardrail block: body is the
    /// released settled prefix (chat-shape SSE); lane
    /// transforms append their block terminal frame.
    pub(crate) guardrail_stream_block: bool,
    /// Warp egress mark for this attempt (stamped at
    /// dispatch, `send_once`; media lanes stamp at
    /// their custom dial). `Terminal429` is the Warp
    /// reactive-hop budget exhausted on a 429: terminal
    /// verbatim reply — outer retry/failover layers
    /// must not re-dial or rotate again.
    pub(crate) warp: WarpMark,
    pub(crate) egress: EgressAttribution,
    /// Exact provider request this attempt dialed
    /// (full in); empty when the lane did not capture.
    pub(crate) provider_request_payload: String,
    pub(crate) provider_request_headers: BTreeMap<String, String>,
    /// Raw provider response captured at the dial;
    /// empty = lane did not capture (record falls back
    /// to the normalized reply body).
    pub(crate) provider_response_payload: String,
}

impl UpstreamReply {
    pub(crate) fn warp_routed(&self) -> bool {
        self.warp.routed()
    }

    pub(crate) fn warp_429_terminal(&self) -> bool {
        self.warp.terminal_429()
    }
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
    pub(crate) connection_id: String,
    pub(crate) extra_activity: Box<[ActivityLeg]>,
    /// The failed attempt's provider dial went through
    /// the Warp egress (stamped at dispatch).
    pub(crate) warp_routed: bool,
    pub(crate) egress: EgressAttribution,
    /// Exact provider request the failed attempt
    /// dialed (full in); empty when not captured.
    pub(crate) provider_request_payload: String,
    pub(crate) provider_request_headers: BTreeMap<String, String>,
    pub(crate) provider_response_payload: String,
    /// Retained activity row id for this turn (0 when
    /// unrecorded); lanes stamp the exact final client
    /// error body onto it after rendering.
    pub(crate) activity_id: i64,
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
        connection_id: String::new(),
        extra_activity: Box::default(),
        warp_routed: false,
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: BTreeMap::new(),
        provider_response_payload: String::new(),
        activity_id: 0,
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
        connection_id: String::new(),
        extra_activity: Box::default(),
        warp_routed: false,
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: BTreeMap::new(),
        provider_response_payload: String::new(),
        activity_id: 0,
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
    error.connection_id.clone_from(&reply.connection_id);
    error.extra_activity = std::mem::take(&mut reply.extra_activity).into_boxed_slice();
    error.warp_routed = reply.warp_routed();
    error
        .provider_request_payload
        .clone_from(&reply.provider_request_payload);
    error
        .provider_request_headers
        .clone_from(&reply.provider_request_headers);
    error.guardrail_blocked = true;
    error.guardrail_stream_precommit = stream_precommit;
    error
}
