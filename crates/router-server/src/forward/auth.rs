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
pub(crate) fn published_model_id(model: &ModelDef) -> String {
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

/// Published id from a `(source, bare id)` pair —
/// log-boundary form for replies/legs that carry
/// identity as two fields, not a catalog row.
#[must_use]
pub(crate) fn published_id(source: &str, id: &str) -> String {
    let prefix = match source {
        "zen" => Some("oc"),
        "kilo" => Some("kc"),
        _ => None,
    };
    match prefix {
        Some(prefix) if !id.starts_with(&format!("{prefix}/")) => format!("{prefix}/{id}"),
        _ => id.to_string(),
    }
}

/// Canonical lane prefix for a lane spelling, `None`
/// when the segment is part of a bare model id
/// (`kilo-auto/free` is bare, `kc/kilo-auto/free` is
/// lane `kc` + bare `kilo-auto/free`).
fn canonical_lane(segment: &str) -> Option<&'static str> {
    Some(match segment {
        "oc" | "opencode" | "zen" => "oc",
        "kc" | "kilocode" | "kilo" => "kc",
        "kr" | "kiro" => "kr",
        "qd" | "qoder" => "qd",
        "qdcn" | "qoder-cn" => "qdcn",
        "qdteam" | "qoder-team" => "qdteam",
        "mmc" | "minimax-code" => "mmc",
        "mmg" | "minimax-code-global" => "mmg",
        "wb" | "workbuddy" => "wb",
        // Historical rows only: the Antigravity lane is
        // removed, but stored logs keep their labels and
        // the bare-vs-published heal must still recognize
        // them. New agy/ requests are refused pre-dial.
        "agy" | "ag" | "antigravity" | "antigravity-cli" => "agy",
        _ => return None,
    })
}

/// `(lane, bare)` for a model id: known lane spellings
/// canonicalize (`kilocode/x` = `kc/x`); anything
/// else is bare whole.
fn split_lane(id: &str) -> (Option<&str>, &str) {
    match id.split_once('/') {
        Some((segment, rest)) if !rest.is_empty() => match canonical_lane(segment) {
            Some(lane) => (Some(lane), rest),
            None => (None, id),
        },
        _ => (None, id),
    }
}

/// Whether `requested` and the served `(source, id)`
/// name the same model, bare vs published spelling
/// aside: `kilo-auto/free` served `kc/kilo-auto/free`
/// is direct, not a failover. Lane-aware: a lane-
/// prefixed request served by another lane
/// (`kc/x` -> `oc/x`) is a genuine failover, as is
/// any different bare id (combo head included).
#[must_use]
pub(crate) fn same_model_id(requested: &str, source: &str, served_id: &str) -> bool {
    let requested = requested.trim();
    let served = published_id(source, served_id.trim());
    if requested == served {
        return true;
    }
    let (req_lane, req_bare) = split_lane(requested);
    // Served lane: published prefix, else the source
    // itself for custom nodes (`{prefix}/{bare}`,
    // source = prefix), else the source's lane.
    let (mut served_lane, mut served_bare) = split_lane(&served);
    if served_lane.is_none() {
        if let Some(rest) = served
            .strip_prefix(source)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|rest| !rest.is_empty())
        {
            served_lane = Some(source);
            served_bare = rest;
        } else {
            served_lane = canonical_lane(source);
        }
    }
    // Custom node-id spelling (`openai-compatible-
    // chat-<prefix>/<bare>`) names the same model as
    // canonical `<prefix>/<bare>`.
    let req_bare = match (req_lane, served_lane) {
        (None, Some(lane)) => requested
            .split_once('/')
            .filter(|(segment, _)| {
                [
                    "openai-compatible-chat-",
                    "openai-compatible-responses-",
                    "openai-compatible-custom-json-",
                    "anthropic-compatible-",
                    "custom-embedding-",
                ]
                .iter()
                .any(|family| segment.strip_prefix(family) == Some(lane))
            })
            .map_or(req_bare, |(_, rest)| rest),
        _ => req_bare,
    };
    req_bare == served_bare
        && match (req_lane, served_lane) {
            (Some(req), Some(served)) => req == served,
            _ => true,
        }
}

/// `failoverFrom` for a completion row: the requested
/// id only when a different model/lane actually
/// served; bare-vs-published spelling is direct.
#[must_use]
pub(crate) fn failover_from(requested: &str, source: &str, served_id: &str) -> String {
    if same_model_id(requested, source, served_id) {
        String::new()
    } else {
        requested.to_string()
    }
}

/// Heal a stored `failoverFrom` at serve time: rows
/// recorded before the bare-vs-published fix carry
/// `failoverFrom == requested` for a direct serve.
/// Only that exact pattern clears — an account/lane
/// marker (`kiro`) is a genuine failover record.
#[must_use]
pub(crate) fn healed_failover_from(
    requested: &str,
    upstream: &str,
    model: &str,
    stored: &str,
) -> String {
    if stored == requested && same_model_id(requested, upstream, model) {
        String::new()
    } else {
        stored.to_string()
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

mod errors;
pub(crate) use errors::*;
