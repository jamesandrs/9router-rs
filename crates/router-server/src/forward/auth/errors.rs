//! Forward error/reply types split from auth.rs (>800 cap).

use super::{
    AuthLane, BTreeMap, HttpResponse, ModelDef, Response, StatusCode, anthropic_error_response,
    client_error, governance, header, hooks, json, reply_response, retry_headers, tokensaver,
};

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
/// Mask secret header values at capture time (stored
/// logs must never carry credentials, even before the
/// activity-store redaction pass).
fn masked_headers(headers: BTreeMap<String, String>) -> BTreeMap<String, String> {
    headers
        .into_iter()
        .map(|(name, value)| {
            let lower = name.to_ascii_lowercase();
            let secret = [
                "authorization",
                "api-key",
                "x-api-key",
                "cookie",
                "x-amz-security-token",
                "proxy-authorization",
            ]
            .iter()
            .any(|needle| lower.contains(needle));
            (name, if secret { "***".to_string() } else { value })
        })
        .collect()
}

pub(crate) fn capture_provider_request(
    slot: &ProviderCapture,
    body: &[u8],
    headers: BTreeMap<String, String>,
) {
    const CAP: usize = 1_100_000;
    let headers = masked_headers(headers);
    // Above the store's 1 Mi bound so its truncation
    // marker stays truthful; never split a char.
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

/// Capture with the exact dial URL recorded as the
/// `:url` pseudo-header (logs show where it dialed).
pub(crate) fn capture_provider_request_url(
    slot: &ProviderCapture,
    url: &str,
    body: &[u8],
    mut headers: BTreeMap<String, String>,
) {
    headers.insert(
        ":url".to_string(),
        url.split('?').next().unwrap_or(url).to_string(),
    );
    capture_provider_request(slot, body, headers);
}

pub(crate) fn capture_provider_request_pairs_url(
    slot: &ProviderCapture,
    url: &str,
    body: &[u8],
    headers: &[(String, String)],
) {
    let mut map: BTreeMap<String, String> = headers.iter().cloned().collect();
    map.insert(
        ":url".to_string(),
        url.split('?').next().unwrap_or(url).to_string(),
    );
    capture_provider_request(slot, body, map);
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

#[cfg(test)]
mod capture_tests {
    use super::*;

    #[test]
    fn capture_masks_secrets_and_records_url_without_query() {
        let slot = new_provider_capture();
        capture_provider_request_url(
            &slot,
            "https://api.example.com/v1/chat?token=secret",
            b"{}",
            BTreeMap::from([
                ("authorization".to_string(), "Bearer abc".to_string()),
                ("x-api-key".to_string(), "key".to_string()),
                ("content-type".to_string(), "application/json".to_string()),
            ]),
        );
        let guard = slot.lock().unwrap();
        let (_, headers) = guard.request.as_ref().unwrap();
        assert_eq!(headers["authorization"], "***");
        assert_eq!(headers["x-api-key"], "***");
        assert_eq!(headers[":url"], "https://api.example.com/v1/chat");
        assert_eq!(headers["content-type"], "application/json");
    }
}
