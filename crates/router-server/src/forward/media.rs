//! Media JSON lane (M1): `POST /v1/embeddings`,
//! `/v1/rerank`, `/v1/moderations` as generic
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

use crate::forward::{ForwardRecord, record_forward};
use crate::{
    AppState, AuthLane, CallerHeaders, ForwardError, HttpRequest, ModelDef, Response, RtkSavings,
    State, TtValue, UpstreamReply, activity, authenticate, dashboard, error_response, failover,
    fetch_catalog, forward_error, fresh_raw, governance, governance_error, governance_refusal,
    guardrails_apply, header, keys, model_disabled, now_ms, parse_request_body, reply_response,
    stored_snapshot,
};

/// One media endpoint: upstream path, activity kind and
/// the required input field with its item cap. Caps are
/// named 413s (Go `media_caps.go` shape); the global
/// 2MiB payload cap still bounds the whole body.
#[derive(Clone, Copy)]
struct Lane {
    path: &'static str,
    kind: &'static str,
    field: &'static str,
    max_items: usize,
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

/// Validate the lane input: present, a string or an array
/// of strings/objects (multimodal embedding items pass
/// opaque), item count within cap. `Err((status, msg))`.
fn validate_input(lane: Lane, parsed: &TtValue) -> Result<(), (i64, String)> {
    if lane.kind == "rerank"
        && parsed
            .get("query")
            .and_then(TtValue::as_str)
            .is_none_or(str::is_empty)
    {
        return Err((400, "query is required".to_string()));
    }
    match parsed.get(lane.field) {
        Some(TtValue::String(text)) if !text.is_empty() => Ok(()),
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
fn resolve_queue(state: &AppState, requested: &str) -> Result<Vec<ModelDef>, Box<ForwardError>> {
    let catalog = fetch_catalog(state);
    let combos = stored_snapshot(state).combos;
    let raw = fresh_raw(state);
    let usable = |model: &ModelDef| {
        model.source != "zen" && model.source != "kilo" && !model_disabled(&raw, model)
    };
    if let Some(combo) = failover::find_combo(&combos, requested, |id| {
        failover::resolve_entry(&catalog, id).is_some()
    }) {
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
    let queue = resolve_queue(state, requested)?;
    let mut last_reply: Option<UpstreamReply> = None;
    let mut last_error: Option<Box<ForwardError>> = None;
    for model in &queue {
        match crate::forward::custom::send_custom_path(state, model, parsed, Some(lane.path)).await
        {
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
fn relabel_model(reply: &mut UpstreamReply) {
    if let Ok(value) = TtValue::parse_bytes(&reply.body)
        && value.get("model").and_then(TtValue::as_str).is_some()
    {
        reply.body = value
            .with("model", TtValue::from(reply.model_id.as_str()))
            .to_json_string()
            .into_bytes();
    }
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
        Ok(body) => body,
        Err(response) => return *response,
    };
    let Some(parsed) = parse_request_body(&body) else {
        return error_response(400, "", "invalid request body", 0);
    };
    let requested = parsed
        .get("model")
        .and_then(TtValue::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if requested.is_empty() {
        return error_response(400, "", "model is required", 0);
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
            relabel_model(&mut reply);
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
        caller_headers
            .get("x-9router-client")
            .and_then(|v| v.to_str().ok()),
        caller_headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok()),
    );
    let _concurrency_permit = governance::gate(
        &state.rate_limiter,
        &state.activity,
        identity,
        requested,
        now_ms(),
    )
    .map_err(|denial| governance_error(denial, requested))?;
    let flight = state.activity.lock().map_or(0, |mut store| {
        store.start_request(activity::InFlight {
            id: 0,
            timestamp: now_ms(),
            client: client.clone(),
            model: requested.to_string(),
            requested_model: requested.to_string(),
            upstream: lane.kind.to_string(),
        })
    });
    let result = dispatch(state, lane, parsed, requested).await;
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
}
