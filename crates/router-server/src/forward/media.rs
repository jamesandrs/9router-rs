//! Media lane (M1-M4): `POST /v1/embeddings`,
//! `/v1/rerank`, `/v1/moderations`,
//! `/v1/images/generations`, `/v1/audio/speech` (plus
//! multipart STT/image edits in `media_multipart`) as generic
//! OpenAI-shaped passthrough to custom provider nodes.
//! Zen/Kilo free lanes carry no media, so a lane model is
//! a named 501, never a silent chat reroute. Resolution,
//! combo failover, governance, activity and the pinned
//! SSRF connection walk are the chat lane's machinery
//! (`forward::custom`); only the upstream path and the
//! request validation differ. Inbound guardrails scan the
//! input text like chat; outbound guardrails and operator
//! hooks are chat-shaped and do not run here (vectors and
//! scores are not prose to mask).

use crate::forward::log_detail::LogDetail;
use crate::forward::{ForwardRecord, caps_of, record_forward};
use crate::{
    AppState, AuthLane, CallerHeaders, ForwardError, HttpRequest, ModelDef, Response, RtkSavings,
    State, TtValue, UpstreamReply, activity, authenticate, dashboard, error_response, failover,
    fetch_catalog, forward_error, fresh_raw, governance, governance_error, governance_refusal,
    guardrails_apply, keys, model_disabled, now_ms, parse_request_body, reply_response,
    stored_snapshot,
};

/// One media endpoint: upstream path, activity kind and
/// the required input field with its item cap. Caps are
/// named 413s (Go `media_caps.go` shape); the global
/// 2MiB payload cap still bounds the whole body.
#[derive(Clone, Copy)]
pub(super) struct Lane {
    pub(super) path: &'static str,
    pub(super) kind: &'static str,
    pub(super) field: &'static str,
    pub(super) max_items: usize,
}

const EMBEDDINGS: Lane = Lane {
    path: "embeddings",
    kind: "embeddings",
    field: "input",
    max_items: 2048,
};
const RERANK: Lane = Lane {
    path: "rerank",
    kind: "rerank",
    field: "documents",
    max_items: 1000,
};
const MODERATIONS: Lane = Lane {
    path: "moderations",
    kind: "moderations",
    field: "input",
    max_items: 32,
};
/// Images (M2): `max_items` is the `n` cap (Go media
/// items cap 8); the reply (`data[].url` / `b64_json`)
/// passes through opaque, usage counted when reported.
const IMAGES: Lane = Lane {
    path: "images/generations",
    kind: "images",
    field: "prompt",
    max_items: 8,
};
/// Speech (M3): binary audio passthrough, content-type
/// preserved; `max_items` unused (input is one string,
/// char-capped in `validate_speech`).
const SPEECH: Lane = Lane {
    path: "audio/speech",
    kind: "tts",
    field: "input",
    max_items: 1,
};
/// Multipart lanes (M4, `media_multipart`): file parts
/// capped at 8 items / 25MiB each, 32MiB route body.
pub(super) const TRANSCRIPTIONS: Lane = Lane {
    path: "audio/transcriptions",
    kind: "stt",
    field: "file",
    max_items: 8,
};
pub(super) const TRANSLATIONS: Lane = Lane {
    path: "audio/translations",
    kind: "stt",
    field: "file",
    max_items: 8,
};
pub(super) const IMAGE_EDITS: Lane = Lane {
    path: "images/edits",
    kind: "images",
    field: "image",
    max_items: 8,
};

/// Prompt length cap (chars) and per-side size cap (px)
/// for image generations; named 413s, never truncation.
const MAX_PROMPT_CHARS: usize = 32_000;
const MAX_IMAGE_SIDE: u32 = 4096;

/// Validate an images request beyond the prompt itself:
/// `n` an integer within the item cap, `size` `auto` or
/// `WxH` within the side cap, `response_format` one of
/// the `OpenAI` pair. Unknown fields pass opaque.
fn validate_images(parsed: &TtValue) -> Result<(), (i64, String)> {
    let prompt = parsed
        .get("prompt")
        .and_then(TtValue::as_str)
        .unwrap_or_default();
    if prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err((
            413,
            format!(
                "prompt has {} chars, cap is {MAX_PROMPT_CHARS}",
                prompt.chars().count()
            ),
        ));
    }
    if let Some(n) = parsed.get("n") {
        let Some(n) = n.as_f64().filter(|n| n.fract() == 0.0) else {
            return Err((400, "n must be an integer".to_string()));
        };
        if n < 1.0 {
            return Err((400, "n must be at least 1".to_string()));
        }
        if n > 8.0 {
            return Err((413, format!("n is {n}, cap is {}", IMAGES.max_items)));
        }
    }
    if let Some(size) = parsed.get("size") {
        let Some(size) = size.as_str() else {
            return Err((400, "size must be a string".to_string()));
        };
        if size != "auto" {
            let sides = size
                .split_once('x')
                .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)));
            let Some((width, height)) = sides else {
                return Err((400, "size must be auto or WxH".to_string()));
            };
            if width == 0 || height == 0 {
                return Err((400, "size sides must be positive".to_string()));
            }
            if width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
                return Err((
                    413,
                    format!("size {size} exceeds the {MAX_IMAGE_SIDE}px side cap"),
                ));
            }
        }
    }
    if let Some(format) = parsed.get("response_format")
        && !matches!(format.as_str(), Some("url" | "b64_json"))
    {
        return Err((400, "response_format must be url or b64_json".to_string()));
    }
    Ok(())
}

/// Speech caps: `OpenAI` input limit 4096 chars, voice
/// name bound, reply bound (buffered whole upstream, so
/// an oversize reply is a named 502, never served).
const MAX_SPEECH_CHARS: usize = 4096;
const MAX_VOICE_CHARS: usize = 128;
const MAX_SPEECH_REPLY_BYTES: usize = 32 * 1024 * 1024;

/// Validate a speech request: non-empty string `input`
/// within cap, `voice` a bounded non-empty string when
/// present, `response_format` an `OpenAI` audio format or
/// the UI `json` variant, `speed` within 0.25..=4.
/// Unknown fields (`instructions`, ...) pass opaque.
fn validate_speech(parsed: &TtValue) -> Result<(), (i64, String)> {
    let input = parsed
        .get("input")
        .and_then(TtValue::as_str)
        .unwrap_or_default();
    if input.trim().is_empty() {
        return Err((400, "input is required".to_string()));
    }
    if input.chars().count() > MAX_SPEECH_CHARS {
        return Err((
            413,
            format!(
                "input has {} chars, cap is {MAX_SPEECH_CHARS}",
                input.chars().count()
            ),
        ));
    }
    if let Some(voice) = parsed.get("voice") {
        let Some(voice) = voice.as_str().filter(|v| !v.trim().is_empty()) else {
            return Err((400, "voice must be a non-empty string".to_string()));
        };
        if voice.chars().count() > MAX_VOICE_CHARS {
            return Err((
                413,
                format!(
                    "voice has {} chars, cap is {MAX_VOICE_CHARS}",
                    voice.chars().count()
                ),
            ));
        }
    }
    if let Some(format) = parsed.get("response_format")
        && !matches!(
            format.as_str(),
            Some("mp3" | "opus" | "aac" | "flac" | "wav" | "pcm" | "json")
        )
    {
        return Err((
            400,
            "response_format must be mp3, opus, aac, flac, wav, pcm or json".to_string(),
        ));
    }
    if let Some(speed) = parsed.get("speed") {
        let Some(speed) = speed.as_f64() else {
            return Err((400, "speed must be a number".to_string()));
        };
        if !(0.25..=4.0).contains(&speed) {
            return Err((400, "speed must be within 0.25..=4".to_string()));
        }
    }
    Ok(())
}

/// Validate the lane input: present, a string or an array
/// of strings/objects (multimodal embedding items pass
/// opaque), item count within cap. `Err((status, msg))`.
fn validate_input(lane: Lane, parsed: &TtValue) -> Result<(), (i64, String)> {
    if lane.kind == "tts" {
        return validate_speech(parsed);
    }
    if lane.kind == "rerank"
        && parsed
            .get("query")
            .and_then(TtValue::as_str)
            .is_none_or(str::is_empty)
    {
        return Err((400, "query is required".to_string()));
    }
    match parsed.get(lane.field) {
        Some(TtValue::String(text)) if !text.is_empty() => {
            if lane.kind == "images" {
                validate_images(parsed)
            } else {
                Ok(())
            }
        }
        Some(TtValue::Array(items)) if !items.is_empty() => {
            if items.len() > lane.max_items {
                return Err((
                    413,
                    format!(
                        "{} has {} items, cap is {}",
                        lane.field,
                        items.len(),
                        lane.max_items
                    ),
                ));
            }
            Ok(())
        }
        _ => Err((400, format!("{} is required", lane.field))),
    }
}

/// Resolve the requested model/combo to custom catalog
/// rows in attempt order. Lane (zen/kilo) models and
/// disabled rows never enter the queue.
pub(super) fn resolve_queue(
    state: &AppState,
    lane: Lane,
    requested: &str,
    disable_fallback: bool,
) -> Result<Vec<ModelDef>, Box<ForwardError>> {
    let catalog = fetch_catalog(state);
    let combos = stored_snapshot(state).combos;
    let raw = fresh_raw(state);
    // An embedding-kind model never serves images (and
    // vice versa); undeclared custom models pass, since
    // most listings carry no kind at all.
    let kind_ok = |model: &ModelDef| match lane.kind {
        "images" => !matches!(model.kind.as_str(), "embedding" | "tts" | "stt"),
        "embeddings" => !matches!(model.kind.as_str(), "image" | "tts" | "stt"),
        "tts" => !matches!(model.kind.as_str(), "embedding" | "image" | "stt"),
        "stt" => !matches!(model.kind.as_str(), "embedding" | "image" | "tts"),
        _ => true,
    };
    let usable = |model: &ModelDef| {
        model.source != "zen"
            && model.source != "kilo"
            && kind_ok(model)
            && !model_disabled(&raw, model)
    };
    if let Some(combo) = failover::find_combo(&combos, requested, |id| {
        failover::resolve_entry(&catalog, id).is_some()
    }) {
        // Disable-fallback: stored head only; a dead or
        // unusable head surfaces, never filters through
        // to the second member.
        if disable_fallback {
            let head = failover::combo_head(combo, &catalog, &combos)
                .map_err(|message| forward_error(400, message))?;
            if !usable(&head) {
                return Err(forward_error(
                    501,
                    format!("combo head {} cannot serve media endpoints", head.id),
                ));
            }
            return Ok(vec![head]);
        }
        let queue = failover::combo_queue(combo, &catalog, &combos)
            .map_err(|message| forward_error(400, message))?;
        let queue: Vec<ModelDef> = queue.into_iter().filter(usable).collect();
        if queue.is_empty() {
            return Err(forward_error(
                501,
                format!("combo {requested} has no custom provider model for media endpoints"),
            ));
        }
        return Ok(queue);
    }
    let Some(model) = failover::resolve_entry(&catalog, requested) else {
        return Err(forward_error(400, format!("unknown model: {requested}")));
    };
    if model.source == "zen" || model.source == "kilo" {
        return Err(forward_error(
            501,
            format!(
                "{} lane has no media endpoints; use a custom provider model",
                model.source
            ),
        ));
    }
    if !kind_ok(model) {
        return Err(forward_error(
            400,
            format!(
                "{requested} is an {} model; it does not serve {}",
                model.kind, lane.kind
            ),
        ));
    }
    if model_disabled(&raw, model) {
        return Err(forward_error(
            400,
            format!("model is disabled: {requested}"),
        ));
    }
    Ok(vec![model.clone()])
}

/// Walk the queue: 429/5xx/network fail over to the next
/// member (connection-level failover already ran inside
/// `send_custom_path`); success and other 4xx return.
async fn dispatch(
    state: &std::sync::Arc<AppState>,
    lane: Lane,
    parsed: &TtValue,
    requested: &str,
) -> Result<UpstreamReply, Box<ForwardError>> {
    let disable_fallback = crate::forward::attempt::disable_fallback(state);
    let mut queue = resolve_queue(state, lane, requested, disable_fallback)?;
    if disable_fallback {
        queue.truncate(1);
    }
    // One global warp hop budget for the whole media
    // request, across every queue member (W3).
    let budget = super::send::WarpHopBudget::for_request(state, disable_fallback);
    let mut last_reply: Option<UpstreamReply> = None;
    let mut last_error: Option<Box<ForwardError>> = None;
    for model in &queue {
        let capture: crate::ProviderCapture = crate::new_provider_capture();
        let routed = super::send::warp_routed_for(state, &model.source);
        let egress = super::send::dispatch_egress(state, &model.source, &model.id, routed).await;
        let mut outcome = crate::forward::custom::send_custom_path(
            state,
            model,
            parsed,
            Some(lane.path),
            &budget,
            disable_fallback,
            &capture,
        )
        .await;
        super::send::stamp_warp_reply(&mut outcome, routed, &egress);
        super::send::stamp_provider_reply(&mut outcome, &capture);
        match outcome {
            Ok(reply) if reply.warp_429_terminal() => return Ok(reply),
            Ok(reply) if reply.status == 429 || reply.status >= 500 => {
                tracing::warn!(
                    model = %model.id,
                    status = reply.status,
                    kind = lane.kind,
                    "media member failed, trying next"
                );
                last_reply = Some(reply);
            }
            Ok(reply) => return Ok(reply),
            Err(error) => last_error = Some(error),
        }
    }
    if let Some(reply) = last_reply {
        return Ok(reply);
    }
    Err(last_error
        .unwrap_or_else(|| forward_error(502, format!("{}: no model available", lane.kind))))
}

/// Rewrite a JSON reply's `model` to the catalog id the
/// caller asked for (upstream answers the bare id).
pub(super) fn relabel_model(reply: &mut UpstreamReply) {
    if let Ok(value) = TtValue::parse_bytes(&reply.body)
        && value.get("model").and_then(TtValue::as_str).is_some()
    {
        reply.body = value
            .with("model", TtValue::from(reply.model_id.as_str()))
            .to_json_string()
            .into_bytes();
    }
}

/// Split a speech `{model}/{voice}` spelling (UI shape:
/// qualified model + `/` + voice). Exact resolution wins
/// first — a catalog id or combo name containing `/` is
/// never truncated; only when the whole spelling does not
/// resolve and its head does is the tail taken as voice.
/// Governance/activity then see the model spelling, so an
/// allowlist entry for the model covers every voice.
fn speech_split(state: &AppState, requested: &str) -> (String, Option<String>) {
    let catalog = fetch_catalog(state);
    let combos = stored_snapshot(state).combos;
    let resolves = |name: &str| {
        failover::find_combo(&combos, name, |id| {
            failover::resolve_entry(&catalog, id).is_some()
        })
        .is_some()
            || failover::resolve_entry(&catalog, name).is_some()
    };
    if resolves(requested) {
        return (requested.to_string(), None);
    }
    if let Some((head, tail)) = requested.rsplit_once('/')
        && !tail.is_empty()
        && resolves(head)
    {
        return (head.to_string(), Some(tail.to_string()));
    }
    (requested.to_string(), None)
}

/// Audio format name for the `json` speech variant, from
/// the upstream content-type (`mp3` fallback, the format
/// requested upstream in place of `json`).
fn speech_format(content_type: Option<&str>) -> &'static str {
    let ct = content_type.unwrap_or_default().to_ascii_lowercase();
    if ct.contains("wav") {
        "wav"
    } else if ct.contains("opus") || ct.contains("ogg") {
        "opus"
    } else if ct.contains("aac") {
        "aac"
    } else if ct.contains("flac") {
        "flac"
    } else if ct.contains("pcm") || ct.contains("l16") {
        "pcm"
    } else {
        "mp3"
    }
}

/// Wrap a binary speech reply as the UI `json` variant
/// `{format, audio}` (base64). A reply already JSON
/// (upstream honored `json` itself, or an error body)
/// passes through untouched.
fn speech_json_wrap(reply: &mut UpstreamReply) {
    let is_json = reply
        .content_type
        .as_deref()
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("json"));
    if is_json || !(200..300).contains(&reply.status) {
        return;
    }
    let format = speech_format(reply.content_type.as_deref());
    let audio = router_core::vault::b64_encode(&reply.body);
    reply.body = format!(r#"{{"format":"{format}","audio":"{audio}"}}"#).into_bytes();
    reply.content_type = Some("application/json".to_string());
}

async fn media(
    req: HttpRequest,
    state: std::sync::Arc<AppState>,
    caller_headers: CallerHeaders,
    body: String,
    lane: Lane,
) -> Response {
    let started = std::time::Instant::now();
    let identity = match authenticate(&state, &req, AuthLane::OpenAi, false) {
        Ok(identity) => identity,
        Err(refusal) => return *refusal,
    };
    let body = match guardrails_apply(&state, identity.as_ref(), body) {
        Ok((body, _mask_allow)) => body,
        Err(response) => return *response,
    };
    let Some(parsed) = parse_request_body(&body) else {
        return error_response(400, "", "invalid request body", 0);
    };
    let mut parsed = parsed;
    let mut requested = parsed
        .get("model")
        .and_then(TtValue::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if requested.is_empty() {
        return error_response(400, "", "model is required", 0);
    }
    // Speech: `{model}/{voice}` split (explicit `voice`
    // field wins over the suffix) and the `json` variant
    // (body or `?response_format=json`, UI shape) — `json`
    // is not an upstream audio format, so upstream is
    // asked for mp3 and the binary reply wrapped on return.
    let speech_json = lane.kind == "tts"
        && (parsed.get("response_format").and_then(TtValue::as_str) == Some("json")
            || req
                .query_string()
                .split('&')
                .any(|pair| pair == "response_format=json"));
    if lane.kind == "tts" {
        let (model_part, voice) = speech_split(&state, &requested);
        requested = model_part;
        if let Some(voice) = voice
            && parsed
                .get("voice")
                .and_then(TtValue::as_str)
                .is_none_or(|v| v.trim().is_empty())
        {
            parsed = parsed.with("voice", TtValue::from(voice.as_str()));
        }
        if speech_json {
            parsed = parsed.with("response_format", TtValue::from("mp3"));
        }
    }
    if let Err((status, message)) = validate_input(lane, &parsed) {
        return error_response(status, "", &message, 0);
    }
    let result = forward_media(
        &state,
        &caller_headers,
        &parsed,
        lane,
        &requested,
        started,
        identity.as_ref(),
    )
    .await;
    match result {
        Ok(mut reply) => {
            if lane.kind == "tts" && reply.body.len() > MAX_SPEECH_REPLY_BYTES {
                return error_response(
                    502,
                    "",
                    &format!(
                        "speech reply is {} bytes, cap is {MAX_SPEECH_REPLY_BYTES}",
                        reply.body.len()
                    ),
                    0,
                );
            }
            if speech_json {
                speech_json_wrap(&mut reply);
            } else {
                relabel_model(&mut reply);
            }
            reply_response(reply.status, reply.content_type.as_deref(), reply.body)
        }
        Err(e) if e.governance.is_some() => {
            governance_refusal(AuthLane::OpenAi, e.governance.as_deref().unwrap())
        }
        Err(e) => error_response(e.status, &e.typ, &e.message, e.retry_after_ms),
    }
}

/// Governance gate + flight + activity around `dispatch`,
/// mirroring `forward_chat` (allowlist sees the requested
/// spelling, combo names included).
async fn forward_media(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    parsed: &TtValue,
    lane: Lane,
    requested: &str,
    started: std::time::Instant,
    identity: Option<&keys::AuthIdentity>,
) -> Result<UpstreamReply, Box<ForwardError>> {
    govern_record(
        state,
        LogDetail::capture_gated(
            caller_headers,
            parsed,
            &state.activity.lock().map_or_else(
                |_| "full".to_string(),
                |store| store.retention_settings().mode.clone(),
            ),
        ),
        lane,
        requested,
        started,
        identity,
        dispatch(state, lane, parsed, requested),
    )
    .await
}

/// Governance gate + flight + activity around one media
/// dispatch future (JSON and multipart lanes share it).
pub(super) async fn govern_record<F>(
    state: &std::sync::Arc<AppState>,
    detail: LogDetail,
    lane: Lane,
    requested: &str,
    started: std::time::Instant,
    identity: Option<&keys::AuthIdentity>,
    dispatch: F,
) -> Result<UpstreamReply, Box<ForwardError>>
where
    F: std::future::Future<Output = Result<UpstreamReply, Box<ForwardError>>>,
{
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
    let client = dashboard::detect_harness(
        detail
            .request_headers
            .get("x-9router-client")
            .map(String::as_str),
        detail.request_headers.get("user-agent").map(String::as_str),
    );
    let _concurrency_permit = governance::gate_queued(
        &state.rate_limiter,
        &state.activity,
        identity,
        requested,
        now_ms(),
    )
    .await
    .map_err(|denial| governance_error(denial, requested))?;
    let (context_window, max_output_tokens) = caps_of(state, requested, requested);
    let flight = state.activity.lock().map_or(0, |mut store| {
        store.start_request(activity::InFlight {
            id: 0,
            timestamp: now_ms(),
            client: client.clone(),
            model: requested.to_string(),
            requested_model: requested.to_string(),
            upstream: lane.kind.to_string(),
            kind: lane.kind.to_string(),
            api_key_name: api_key_name.clone(),
            context_window,
            max_output_tokens,
            effort: detail.effort.clone(),
            thinking: detail.thinking.clone(),
            correlation_id: detail.correlation_id.clone(),
            request_headers: detail.request_headers.clone(),
            client_raw_request_payload: detail.client_raw_request_payload.clone(),
            request_payload: detail.request_payload.clone(),
        })
    });
    let result = dispatch.await;
    record_forward(&ForwardRecord {
        state,
        kind: lane.kind,
        requested: requested.to_string(),
        client,
        api_key_id,
        api_key_name,
        api_key_display,
        flight,
        started,
        savings: RtkSavings::default(),
        guardrail_block: None,
        detail,
        result: &result,
    });
    result
}

pub(crate) async fn embeddings(
    req: HttpRequest,
    State(state): State,
    caller_headers: CallerHeaders,
    body: String,
) -> Response {
    media(req, state, caller_headers, body, EMBEDDINGS).await
}

pub(crate) async fn rerank(
    req: HttpRequest,
    State(state): State,
    caller_headers: CallerHeaders,
    body: String,
) -> Response {
    media(req, state, caller_headers, body, RERANK).await
}

pub(crate) async fn images_generations(
    req: HttpRequest,
    State(state): State,
    caller_headers: CallerHeaders,
    body: String,
) -> Response {
    media(req, state, caller_headers, body, IMAGES).await
}

pub(crate) async fn audio_speech(
    req: HttpRequest,
    State(state): State,
    caller_headers: CallerHeaders,
    body: String,
) -> Response {
    media(req, state, caller_headers, body, SPEECH).await
}

pub(crate) async fn moderations(
    req: HttpRequest,
    State(state): State,
    caller_headers: CallerHeaders,
    body: String,
) -> Response {
    media(req, state, caller_headers, body, MODERATIONS).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(body: &str) -> TtValue {
        TtValue::parse(body).expect("json")
    }

    #[test]
    fn validate_input_caps_and_required() {
        assert!(validate_input(EMBEDDINGS, &parsed(r#"{"input":"x"}"#)).is_ok());
        assert!(validate_input(EMBEDDINGS, &parsed(r#"{"input":["a","b"]}"#)).is_ok());
        assert_eq!(
            validate_input(EMBEDDINGS, &parsed(r"{}")).unwrap_err().0,
            400
        );
        assert_eq!(
            validate_input(MODERATIONS, &parsed(r#"{"input":""}"#))
                .unwrap_err()
                .0,
            400
        );
        let many = format!("{{\"input\":[{}]}}", vec!["\"x\""; 33].join(","));
        let (status, message) = validate_input(MODERATIONS, &parsed(&many)).unwrap_err();
        assert_eq!(status, 413);
        assert!(message.contains("cap is 32"), "{message}");
        assert_eq!(
            validate_input(RERANK, &parsed(r#"{"documents":["a"]}"#))
                .unwrap_err()
                .0,
            400
        );
        assert!(validate_input(RERANK, &parsed(r#"{"query":"q","documents":["a"]}"#)).is_ok());
    }

    #[test]
    fn validate_images_caps() {
        let ok = |body: &str| validate_input(IMAGES, &parsed(body)).is_ok();
        let err = |body: &str| validate_input(IMAGES, &parsed(body)).unwrap_err();
        assert!(ok(r#"{"prompt":"a cat"}"#));
        assert!(ok(
            r#"{"prompt":"a cat","n":8,"size":"1024x1024","response_format":"b64_json"}"#
        ));
        assert!(ok(
            r#"{"prompt":"a cat","size":"auto","response_format":"url"}"#
        ));
        assert_eq!(err(r#"{"n":1}"#).0, 400, "prompt required");
        assert_eq!(err(r#"{"prompt":""}"#).0, 400);
        let (status, message) = err(r#"{"prompt":"x","n":9}"#);
        assert_eq!(status, 413);
        assert!(message.contains("cap is 8"), "{message}");
        assert_eq!(err(r#"{"prompt":"x","n":0}"#).0, 400);
        assert_eq!(err(r#"{"prompt":"x","n":1.5}"#).0, 400);
        assert_eq!(err(r#"{"prompt":"x","n":"2"}"#).0, 400);
        let (status, message) = err(r#"{"prompt":"x","size":"8192x1024"}"#);
        assert_eq!(status, 413);
        assert!(message.contains("4096"), "{message}");
        assert_eq!(err(r#"{"prompt":"x","size":"big"}"#).0, 400);
        assert_eq!(err(r#"{"prompt":"x","size":"0x1024"}"#).0, 400);
        assert_eq!(err(r#"{"prompt":"x","response_format":"png"}"#).0, 400);
        let long = format!("{{\"prompt\":\"{}\"}}", "x".repeat(32_001));
        assert_eq!(validate_input(IMAGES, &parsed(&long)).unwrap_err().0, 413);
    }

    #[test]
    fn validate_speech_caps() {
        let ok = |body: &str| validate_input(SPEECH, &parsed(body)).is_ok();
        let err = |body: &str| validate_input(SPEECH, &parsed(body)).unwrap_err();
        assert!(ok(r#"{"input":"hello","voice":"alloy"}"#));
        assert!(ok(
            r#"{"input":"hello","response_format":"json","speed":4}"#
        ));
        assert!(ok(
            r#"{"input":"hello","response_format":"wav","speed":0.25}"#
        ));
        assert_eq!(err(r"{}").0, 400, "input required");
        assert_eq!(err(r#"{"input":"  "}"#).0, 400);
        assert_eq!(err(r#"{"input":["hello"]}"#).0, 400, "string only");
        let long = format!("{{\"input\":\"{}\"}}", "x".repeat(4097));
        let (status, message) = validate_input(SPEECH, &parsed(&long)).unwrap_err();
        assert_eq!(status, 413);
        assert!(message.contains("cap is 4096"), "{message}");
        assert_eq!(err(r#"{"input":"hi","voice":""}"#).0, 400);
        assert_eq!(err(r#"{"input":"hi","voice":7}"#).0, 400);
        assert_eq!(err(r#"{"input":"hi","response_format":"ogg"}"#).0, 400);
        assert_eq!(err(r#"{"input":"hi","speed":0.1}"#).0, 400);
        assert_eq!(err(r#"{"input":"hi","speed":5}"#).0, 400);
        assert_eq!(err(r#"{"input":"hi","speed":"fast"}"#).0, 400);
    }

    #[test]
    fn speech_format_and_wrap() {
        assert_eq!(speech_format(Some("audio/mpeg")), "mp3");
        assert_eq!(speech_format(Some("audio/x-wav")), "wav");
        assert_eq!(speech_format(Some("audio/ogg; codecs=opus")), "opus");
        assert_eq!(speech_format(None), "mp3");
        let mut reply = UpstreamReply {
            status: 200,
            content_type: Some("audio/mpeg".to_string()),
            headers: std::collections::BTreeMap::new(),
            body: vec![0xff, 0xfb, 0x90],
            model_id: "p/m".to_string(),
            source: "p".to_string(),
            connection_id: String::new(),
            responses_wire: false,
            extra_activity: Vec::new(),
            guardrail_stream_block: false,
            warp: crate::WarpMark::new(false, false),
            egress: crate::EgressAttribution::default(),
            provider_request_payload: String::new(),
            provider_request_headers: std::collections::BTreeMap::new(),
            provider_response_payload: String::new(),
        };
        speech_json_wrap(&mut reply);
        assert_eq!(reply.content_type.as_deref(), Some("application/json"));
        let body = String::from_utf8(reply.body.clone()).expect("utf8");
        assert_eq!(body, r#"{"format":"mp3","audio":"//uQ"}"#);
        // Error replies pass through unwrapped.
        reply.status = 500;
        reply.body = b"boom".to_vec();
        speech_json_wrap(&mut reply);
        assert_eq!(reply.body, b"boom");
    }
}
