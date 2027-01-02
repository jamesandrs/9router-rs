//! Connection/provider validation, probe and caps routes.

use crate::{
    AppState, CallerHeaders, HeaderMap, Json, Response, State, Value, catalog_snapshot,
    fetch_catalog, forward_chat, fresh_raw, fresh_stored, gap_response, json, lane_model_ids,
    now_ms, persist_raw, reply_response, run_write, run_write_no_state, synced_snapshot,
    transform_chat_reply, web,
};

pub(crate) async fn api_connection_update(
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    let id = crate::dashboard::stub::unescape_segment(&path.into_inner());
    if crate::routes::custom::is_custom_connection(&state, &id) {
        return crate::routes::custom::api_custom_connection_update(&state, &id, &body);
    }
    // OAuth accounts (Kiro/Antigravity/Claude/Codex/...):
    // enable/disable must land on their row, not the
    // Zen/Kilo-free gap (Harry device toggle failure).
    if crate::routes::custom::is_oauth_connection(&state, &id) {
        return crate::routes::custom::api_oauth_connection_update(&state, &id, &body);
    }
    run_write(
        &state,
        &crate::dashboard::stub::connection_update(&fresh_raw(&state), &id, &body),
    )
}

pub(crate) async fn api_connection_reorder(
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    let id = crate::dashboard::stub::unescape_segment(&path.into_inner());
    if let Some(response) = crate::routes::custom::api_oauth_connection_reorder(&state, &id, &body)
    {
        return response;
    }
    if let Some(response) = crate::routes::custom::api_custom_connection_reorder(&state, &id, &body)
    {
        return response;
    }
    let outcome = crate::dashboard::stub::connection_reorder(&fresh_raw(&state), &id, &body);
    if outcome.status != 200 {
        return run_write(&state, &outcome);
    }
    // Go answers sanitized connection rows in the new order.
    let raw = outcome.raw.clone().unwrap_or_else(|| fresh_raw(&state));
    if let Err(response) = persist_raw(&state, &raw) {
        return *response;
    }
    let (zen_ids, kilo_ids) = lane_model_ids(&state);
    let connections =
        crate::dashboard::api::connections_view_state(&raw, &zen_ids, &kilo_ids, now_ms());
    Json(json!({
        "status": "ok",
        "id": id,
        "connections": connections,
    }))
    .into_response()
}

/// `OVHcloud` validate: the locked public listing,
/// Bearer when a key is sent, anonymous without; a
/// sent baseUrl is never used to probe elsewhere.
/// `None` = not OVH.
async fn validate_ovh(
    provider: &str,
    node: &crate::providers::Node,
    api_key: &str,
    allow_private: bool,
    auth_on: bool,
) -> Option<Response> {
    let optional_api_key = crate::providers::builtin::builtin(provider)
        .is_some_and(|row| row.optional_api_key)
        || crate::providers::builtin::row_for_node(node).is_some_and(|row| row.optional_api_key);
    if !optional_api_key {
        return None;
    }
    if node.base_url != crate::providers::builtin::OVH_BASE_URL {
        return Some(
            Json(json!({
                "valid": false,
                "supported": true,
                "error": crate::providers::builtin::OVH_LOCKED,
            }))
            .into_response(),
        );
    }
    Some(
        super::provider_probe::probe_base_url(
            &node.base_url,
            (!api_key.is_empty()).then_some(api_key),
            &node.node_type,
            allow_private,
            auth_on,
        )
        .await,
    )
}

fn is_keyless_local(provider: &str, node: &crate::providers::Node) -> bool {
    crate::providers::builtin::builtin(provider).is_some_and(|row| row.keyless_local)
        || crate::providers::builtin::row_for_node(node).is_some_and(|row| row.keyless_local)
}

pub(crate) async fn api_provider_validate(State(state): State, body: String) -> Response {
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let provider = parsed
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if provider.is_empty() {
        return run_write_no_state(&crate::dashboard::writes::error(
            400,
            "Provider and API key required",
        ));
    }
    // Custom node: probe its base_url with the supplied key
    // (or a stored connection key when none supplied).
    // Built-in API-key provider (gemini/google,
    // tokenharbor): probe the registry base, or the
    // seeded node's repointed base when one exists.
    // Validate never seeds a node.
    let node = state.providers.lock().ok().and_then(|guard| {
        guard.as_ref().and_then(|store| {
            store.node(provider).ok().flatten().or_else(|| {
                crate::providers::builtin::builtin(provider)
                    .and_then(|row| store.node(&row.node_id()).ok().flatten())
            })
        })
    });
    let builtin_base = crate::providers::builtin::builtin(provider).map(|row| row.base_url);
    if node.is_some() || builtin_base.is_some() {
        let node = node.unwrap_or_else(|| crate::providers::Node {
            id: String::new(),
            node_type: "openai-compatible".to_string(),
            name: String::new(),
            prefix: provider.to_string(),
            api_type: "chat".to_string(),
            base_url: builtin_base.unwrap_or_default().to_string(),
            url_suffix: String::new(),
            url_suffix_generated: false,
            created_at: String::new(),
            updated_at: String::new(),
        });
        let api_key = parsed
            .get("apiKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let allow_private = parsed
            .get("allowPrivateNetworking")
            .and_then(crate::dashboard::api::parse_media_bool)
            .unwrap_or(false)
            || parsed
                .get("providerSpecificData")
                .and_then(|psd| psd.get("allowPrivateNetworking"))
                .and_then(crate::dashboard::api::parse_media_bool)
                .unwrap_or(false);
        let auth_on =
            crate::auth_snapshot(&state).is_ok_and(crate::auth::Snapshot::gate_requires_session);
        // Ollama Local: keyless validate against the
        // locked loopback base only, opt-in + login
        // required, no Authorization header. A sent
        // key/baseUrl is never used to probe elsewhere.
        let keyless_local = is_keyless_local(provider, &node);
        if keyless_local {
            return super::provider_probe::validate_keyless_local(&node, allow_private, auth_on)
                .await;
        }
        if let Some(response) =
            validate_ovh(provider, &node, &api_key, allow_private, auth_on).await
        {
            return response;
        }
        if api_key.is_empty() {
            return Json(json!({
                "valid": false,
                "supported": true,
                "error": "API key required",
            }))
            .into_response();
        }
        if crate::providers::builtin::builtin(provider).is_some_and(|row| row.needs_account_id())
            || crate::providers::builtin::row_for_node(&node)
                .is_some_and(|row| row.needs_account_id())
        {
            return super::provider_probe::probe_cloudflare(
                &parsed,
                &node,
                &api_key,
                allow_private,
                auth_on,
            )
            .await;
        }
        return super::provider_probe::probe_base_url(
            &node.base_url,
            Some(&api_key),
            &node.node_type,
            allow_private,
            auth_on,
        )
        .await;
    }
    // Go/UI shape for an unsupported provider: a clear
    // named-gap refusal, never a fake valid.
    Json(json!({
        "valid": false,
        "supported": false,
        "error": crate::dashboard::stub::CUSTOM_GAP,
    }))
    .into_response()
}

/// `OAuth` lane ids + aliases for provider-models routing.
const OAUTH_PROVIDER_IDS: &[&str] = &[
    "kiro",
    "kr",
    "antigravity-cli",
    "antigravity",
    "ag",
    "agy",
    "minimax-code",
    "mmc",
    "minimax-code-global",
    "mmg",
    "qoder",
    "qd",
    "qoder-cn",
    "qdcn",
    "qoder-team",
    "qdteam",
    "workbuddy",
    "wb",
    "codebuddy-cn",
    "cbcn",
    "codebuddy-intl",
    "cbai",
];

/// Canonical `OAuth` lane providers (per-connection routing).
const OAUTH_LANE_PROVIDERS: &[&str] = &[
    "kiro",
    "antigravity-cli",
    "minimax-code",
    "minimax-code-global",
    "qoder",
    "qoder-cn",
    "qoder-team",
    "workbuddy",
    "codebuddy-cn",
    "codebuddy-intl",
];

pub(crate) async fn api_provider_models(State(state): State, path: web::Path<String>) -> Response {
    let id = crate::dashboard::stub::unescape_segment(&path.into_inner());
    // Custom node/connection (C2a): its synced models, bare
    // upstream ids, same envelope as the lanes. Disabled or
    // never-synced lists empty (snapshot rule), never a gap.
    if let Some((node, _)) = crate::routes::custom::resolve_custom_node(&state, &id) {
        let models: Vec<Value> = catalog_snapshot(&state)
            .iter()
            .filter(|model| model.source == node.prefix)
            .map(|model| {
                let bare = model
                    .id
                    .strip_prefix(&format!("{}/", node.prefix))
                    .unwrap_or(&model.id);
                super::provider_models::provider_model_entry(&state, model, bare)
            })
            .collect();
        // Built-in materialized node (gemini/tokenharbor)
        // reports the catalog id, same as the no-connection
        // envelope below — seeding must not flip the public
        // provider identity to the internal node id (Harry
        // device probe: harbor-models-provider). Custom
        // nodes keep their node id.
        let model_count = models.len();
        // Sync truth for every node, custom included: the
        // compatible page renders its synced list + meta
        // from this envelope, like the built-in lanes.
        // Withholding it for custom nodes left that page
        // showing only manually added rows, so auto-sync
        // looked like it never happened (Jayden device).
        return Json(json!({
            "provider": crate::providers::builtin::provider_id_for_node(&node),
            "connectionId": id,
            "models": models,
            "sync": super::provider_models::builtin_sync_view(&state, &node.id, model_count),
        }))
        .into_response();
    }
    // Built-in API-key provider with no connection yet:
    // empty list in the same envelope, never a gap.
    if let Some(row) = crate::providers::builtin::builtin(&id) {
        return Json(json!({
            "provider": row.id,
            "connectionId": id,
            "models": [],
            "sync": super::provider_models::builtin_sync_view(&state, &row.node_id(), 0),
        }))
        .into_response();
    }
    if OAUTH_PROVIDER_IDS.contains(&id.as_str()) {
        return super::provider_models::oauth_provider_models(&state, &id);
    }
    // OAuth connection id (`kiro-<hash>` /
    // `antigravity-<hash>` / `minimax-code-<hash>`): the
    // picker/import asks per connection; resolve the
    // account's lane instead of falling into the
    // Zen/Kilo-free 501 gap (Harry device log, repeated
    // for every account).
    if let Some(provider) = crate::routes::custom::oauth_connection_provider(&state, &id)
        && OAUTH_LANE_PROVIDERS.contains(&provider.as_str())
    {
        return super::provider_models::oauth_provider_models_for(&state, &provider, &id);
    }
    // Stale OAuth connection id (account deleted): a
    // named 404, not the scope-gap 501.
    if id.starts_with("kiro-")
        || id.starts_with("antigravity-")
        || id.starts_with("minimax-code-")
        || id.starts_with("qoder-")
        || id.starts_with("workbuddy-")
        || id.starts_with("codebuddy-")
    {
        return reply_response(
            404,
            Some("application/json"),
            json!({ "error": { "message": "Connection not found" } })
                .to_string()
                .into_bytes(),
        );
    }
    let canonical = crate::dashboard::stub::canonical_provider(&id);
    let source = match canonical.as_str() {
        "opencode" => "zen",
        "kilocode" => "kilo",
        _ => return gap_response(crate::dashboard::stub::CUSTOM_GAP),
    };
    let models: Vec<Value> = catalog_snapshot(&state)
        .iter()
        .filter(|model| model.source == source)
        .map(|model| super::provider_models::provider_model_entry(&state, model, &model.id))
        .collect();
    Json(json!({
        "provider": canonical,
        "connectionId": id,
        "models": models,
    }))
    .into_response()
}

/// Probe one model through the chat machinery with a tiny
/// prompt; Go's `{ok, latencyMs, status?, error?}` verdict.
/// Tool-only models (`TokenHarbor` toolcall rows, Harry
/// 2026-12-30) 400 the plain probe demanding a non-empty
/// tools array; retry once with a dummy tool so the
/// verdict judges the model, not the probe shape.
fn probe_needs_tools(verdict: &Value) -> bool {
    let error = verdict["error"].as_str().unwrap_or_default().to_lowercase();
    verdict["ok"].as_bool() != Some(true)
        && (error.contains("tools array")
            || error.contains("non-empty tools")
            || error.contains("toolcall")
            || error.contains("tool_choice"))
}

pub(crate) async fn probe_model(state: &std::sync::Arc<AppState>, model: &str) -> Value {
    let verdict = probe_model_once(state, model, false).await;
    if probe_needs_tools(&verdict) {
        return probe_model_once(state, model, true).await;
    }
    verdict
}

async fn probe_model_once(
    state: &std::sync::Arc<AppState>,
    model: &str,
    with_dummy_tool: bool,
) -> Value {
    let started = std::time::Instant::now();
    let target = crate::dashboard::stub::strip_lane_prefix(model);
    let mut body = json!({
        "model": target,
        "messages": [{ "role": "user", "content": "hi" }],
        "max_tokens": 1024,
        "stream": false,
    });
    if with_dummy_tool {
        body["tools"] = json!([{
            "type": "function",
            "function": {
                "name": "probe_ping",
                "description": "Model test probe tool",
                "parameters": { "type": "object", "properties": {} },
            },
        }]);
        body["tool_choice"] = json!("auto");
    }
    let parsed = router_translator::value::Value::parse(&body.to_string())
        .unwrap_or(router_translator::value::Value::Null);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(45),
        forward_chat(
            state,
            &CallerHeaders(HeaderMap::new()),
            &parsed,
            "probe",
            started,
            None,
            &crate::guardrails::InboundGuard::default(),
        ),
    )
    .await;
    let latency = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
    match result {
        Ok(Ok(reply)) => {
            // The probe verdict reads the reply a chat client
            // would see (Go dispatchProbe -> HandleChatCompletions):
            // Zen forces upstream SSE even for stream:false, so
            // the raw body is an event stream, not completion
            // JSON. Fold/translate first, then judge.
            let request = parsed.clone();
            let (status, _content_type, body) =
                tokio::task::spawn_blocking(move || transform_chat_reply(reply, &request))
                    .await
                    .unwrap_or_else(|_| {
                        (
                            502,
                            Some("application/json".to_string()),
                            br#"{"error":{"message":"translation failed"}}"#.to_vec(),
                        )
                    });
            probe_verdict(status, &body, latency)
        }
        Ok(Err(err)) => json!({
            "ok": false,
            "latencyMs": latency,
            "status": err.status,
            "error": format!("HTTP {}: {}", err.status, err.message),
        }),
        Err(_) => json!({
            "ok": false,
            "latencyMs": latency,
            "error": "probe timed out",
        }),
    }
}

fn probe_failure(status: u16, latency: i64, error: &str) -> Value {
    json!({
        "ok": false,
        "latencyMs": latency,
        "status": status,
        "error": error,
    })
}

fn probe_error_message(parsed: &Value) -> Option<String> {
    match parsed.get("error") {
        Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
        Some(error) => error
            .get("message")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty())
            .map(str::to_string),
        None => None,
    }
}

fn probe_http_failure(
    parsed: &Value,
    status: u16,
    latency: i64,
    error_message: Option<String>,
) -> Value {
    let detail = error_message
        .or_else(|| {
            ["msg", "message", "detail"]
                .iter()
                .find_map(|key| parsed.get(key).and_then(Value::as_str))
                .filter(|m| !m.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let error = if detail.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {detail}")
    };
    probe_failure(status, latency, &error)
}

fn probe_provider_status_failure(parsed: &Value, status: u16, latency: i64) -> Option<Value> {
    let provider_status = parsed.get("status").and_then(Value::as_str)?;
    if matches!(provider_status, "" | "200" | "0") {
        return None;
    }
    let text = ["msg", "message"]
        .iter()
        .find_map(|key| parsed.get(key).and_then(Value::as_str))
        .filter(|m| !m.is_empty())?;
    Some(probe_failure(
        status,
        latency,
        &format!("Provider status {provider_status}: {text}"),
    ))
}

fn probe_completion_verdict(parsed: &Value, status: u16, latency: i64) -> Value {
    let choice = parsed
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first());
    let Some(choice) = choice else {
        return probe_failure(
            status,
            latency,
            "Provider returned no completion choices for this model",
        );
    };
    let message = choice.get("message");
    let content = message
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let reasoning = [
        "reasoning",
        "reasoning_content",
        "thinking",
        "thinking_content",
    ]
    .iter()
    .find_map(|key| {
        message
            .and_then(|m| m.get(key))
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty())
    });
    let has_tool_calls = message
        .and_then(|m| m.get("tool_calls"))
        .and_then(Value::as_array)
        .is_some_and(|calls| !calls.is_empty());
    if choice.get("finish_reason").and_then(Value::as_str) == Some("length")
        && reasoning.is_some()
        && content.trim().is_empty()
        && !has_tool_calls
    {
        return json!({
            "ok": true,
            "latencyMs": latency,
            "status": status,
            "note": "reasoning-only response (length-limited)",
            "content": reasoning.unwrap_or_default().chars().take(500).collect::<String>(),
        });
    }
    // Empty content is not a pass the operator can see
    // (Harry 2026-12-29: Google stats counted tokens, model
    // test showed nothing): name it instead of fake success.
    // The reply text rides along (bounded) so the UI can show
    // what the model actually answered, like the playground.
    if content.trim().is_empty() && !has_tool_calls {
        return probe_failure(
            status,
            latency,
            "Provider returned empty content for this model",
        );
    }
    json!({
        "ok": true,
        "latencyMs": latency,
        "status": status,
        "content": content.chars().take(500).collect::<String>(),
    })
}

/// Go `chatVerdict` over the folded chat reply: an error
/// envelope under HTTP 200, a provider-reported non-success
/// status, then no completion at all. A length-limited
/// reasoning-only reply is a pass with a note.
pub(crate) fn probe_verdict(status: u16, body: &[u8], latency: i64) -> Value {
    let parsed: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let error_message = probe_error_message(&parsed);
    if status != 200 {
        return probe_http_failure(&parsed, status, latency, error_message);
    }
    if let Some(message) = error_message {
        return probe_failure(status, latency, &message);
    }
    if let Some(failure) = probe_provider_status_failure(&parsed, status, latency) {
        return failure;
    }
    probe_completion_verdict(&parsed, status, latency)
}

pub(crate) async fn api_connection_test(State(state): State, path: web::Path<String>) -> Response {
    let id = crate::dashboard::stub::unescape_segment(&path.into_inner());
    let canonical = crate::dashboard::stub::canonical_provider(&id);
    let source = match canonical.as_str() {
        "opencode" => "zen",
        "kilocode" => "kilo",
        _ => {
            return reply_response(
                404,
                Some("application/json"),
                json!({ "valid": false, "error": "Connection not found" })
                    .to_string()
                    .into_bytes(),
            );
        }
    };
    let catalog = fetch_catalog(&state);
    let Some(model) = catalog.iter().find(|model| model.source == source) else {
        return Json(json!({
            "valid": false,
            "error": "no models available on this lane to probe",
            "refreshed": false,
        }))
        .into_response();
    };
    let verdict = probe_model(&state, &model.id).await;
    let valid = verdict["ok"].as_bool().unwrap_or(false);
    let error = verdict["error"].as_str().map(str::to_string);
    let raw = crate::dashboard::stub::connection_probe_record(
        &fresh_raw(&state),
        &canonical,
        valid,
        error.as_deref().unwrap_or(""),
        now_ms(),
    );
    let _ = persist_raw(&state, &raw);
    Json(json!({
        "valid": valid,
        "error": error,
        "refreshed": false,
    }))
    .into_response()
}

pub(crate) async fn api_model_test(State(state): State, body: String) -> Response {
    match crate::dashboard::stub::model_test_validate(&body) {
        Ok(model) => Json(probe_model(&state, &model).await).into_response(),
        Err(outcome) => run_write_no_state(&outcome),
    }
}

pub(crate) async fn api_combo_test_models(
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    let id = crate::dashboard::stub::unescape_segment(&path.into_inner());
    let models = match crate::dashboard::stub::combo_test_models(&fresh_raw(&state), &id, &body) {
        Ok(models) => models,
        Err(outcome) => return run_write_no_state(&outcome),
    };
    let mut results = Vec::new();
    let mut alive = 0;
    for model in &models {
        let verdict = probe_model(&state, model).await;
        let ok = verdict["ok"].as_bool().unwrap_or(false);
        if ok {
            alive += 1;
        }
        let mut row = json!({
            "model": model,
            "ok": ok,
            "latencyMs": verdict["latencyMs"],
        });
        if let Some(status) = verdict.get("status") {
            row["status"] = status.clone();
        }
        if let Some(error) = verdict.get("error") {
            row["error"] = error.clone();
        }
        results.push(row);
    }
    Json(json!({
        "comboId": id,
        "summary": {
            "total": models.len(),
            "alive": alive,
            "dead": models.len() - alive,
        },
        "results": results,
    }))
    .into_response()
}

pub(crate) async fn api_node_availability(State(state): State, body: String) -> Response {
    let outcome = crate::dashboard::stub::node_availability(&body);
    let mut view = outcome.body.clone();
    if let Ok(guard) = state.providers.lock()
        && let Some(store) = guard.as_ref()
        && let Ok(nodes) = store.nodes()
    {
        if let Some(prefix) = view["prefix"]["value"].as_str()
            && !prefix.is_empty()
            && view["prefix"]["status"] == "available"
            && let Some(existing) = nodes
                .iter()
                .find(|node| node.prefix.eq_ignore_ascii_case(prefix))
        {
            view["prefix"] = json!({
                "value": prefix,
                "status": "taken",
                "reason": format!("Already used by \"{}\"", existing.name),
            });
        }
        if let Some(provider_id) = view["urlSuffix"]["providerId"].as_str()
            && view["urlSuffix"]["status"] == "available"
            && nodes.iter().any(|node| node.id == provider_id)
        {
            view["urlSuffix"]["status"] = json!("taken");
            view["urlSuffix"]["reason"] = json!("URL suffix is already taken");
        }
    }
    Json(view).into_response()
}

pub(crate) async fn api_node_validate(State(state): State, body: String) -> Response {
    let (base_url, api_key, allow_private) = match crate::dashboard::stub::node_validate(&body) {
        crate::dashboard::stub::NodeValidate::Done(outcome) => return run_write_no_state(&outcome),
        crate::dashboard::stub::NodeValidate::Probe {
            base_url,
            api_key,
            allow_private,
        } => (base_url, api_key, allow_private),
    };
    let node_type = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("type")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    let auth_on =
        crate::auth_snapshot(&state).is_ok_and(crate::auth::Snapshot::gate_requires_session);
    super::provider_probe::probe_base_url(
        &base_url,
        Some(&api_key),
        &node_type,
        allow_private,
        auth_on,
    )
    .await
}

pub(crate) async fn api_overrides_get(State(state): State, path: web::Path<String>) -> Response {
    let id = crate::dashboard::stub::unescape_segment(&path.into_inner());
    run_write_no_state(&crate::dashboard::stub::overrides_get(
        &fresh_raw(&state),
        &id,
    ))
}

pub(crate) async fn api_overrides_put(
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    let id = crate::dashboard::stub::unescape_segment(&path.into_inner());
    run_write(
        &state,
        &crate::dashboard::stub::overrides_put(&fresh_raw(&state), &id, &body),
    )
}

pub(crate) fn detected_caps_for(state: &AppState, provider: &str, model: &str) -> Value {
    // One caps source: resolve ANY provider spelling to its
    // catalog source (zen/kilo lanes, Kiro/Antigravity OAuth,
    // Gemini/TokenHarbor builtin nodes, custom prefixes) and
    // read the shared synced overlay. The old zen/kilo-only
    // lookup answered 128k/4k/no-thinking in model settings
    // while the provider page showed synced caps (Harry
    // device 2026-12-30).
    let canonical = crate::dashboard::stub::canonical_provider(provider);
    let sources: Vec<&str> = match canonical.as_str() {
        "opencode" | "oc" | "zen" => vec!["zen"],
        "kilocode" | "kc" | "kilo" => vec!["kilo"],
        "kiro" | "kr" => vec!["kiro"],
        "antigravity-cli" | "antigravity" | "ag" | "agy" => vec!["antigravity-cli", "antigravity"],
        "gemini" | "google" => vec!["gemini", "google"],
        "tokenharbor" | "th" => vec!["tokenharbor", "th"],
        other => vec![other],
    };
    // Node-id spelling resolves to its prefix source.
    let node_prefix = crate::routes::custom::custom_nodes(state)
        .into_iter()
        .find(|(node, _)| node.id == provider)
        .map(|(node, _)| node.prefix);
    let catalog = catalog_snapshot(state);
    let found = catalog.iter().find(|entry| {
        let source_ok = sources.contains(&entry.source.as_str())
            || node_prefix.as_deref() == Some(entry.source.as_str());
        let bare = entry
            .id
            .strip_prefix(&format!("{}/", entry.source))
            .unwrap_or(&entry.id);
        source_ok
            && (entry.id == model || bare == model || entry.aliases.iter().any(|a| a == model))
    });
    crate::dashboard::models::detected_caps_value(found, &synced_snapshot(state))
}

pub(crate) async fn api_caps_get(
    State(state): State,
    path: web::Path<(String, String)>,
) -> Response {
    let (provider, model) = path.into_inner();
    let provider = crate::dashboard::stub::unescape_segment(&provider);
    let model = crate::dashboard::stub::unescape_segment(&model);
    let detected = detected_caps_for(&state, &provider, &model);
    run_write_no_state(&crate::dashboard::stub::caps_get(
        &fresh_raw(&state),
        &provider,
        &model,
        &detected,
    ))
}

pub(crate) async fn api_caps_put(
    State(state): State,
    path: web::Path<(String, String)>,
    body: String,
) -> Response {
    let (provider, model) = path.into_inner();
    let provider = crate::dashboard::stub::unescape_segment(&provider);
    let model = crate::dashboard::stub::unescape_segment(&model);
    let detected = detected_caps_for(&state, &provider, &model);
    run_write(
        &state,
        &crate::dashboard::stub::caps_put(&fresh_raw(&state), &provider, &model, &body, &detected),
    )
}

pub(crate) async fn api_notifications_post(State(state): State, body: String) -> Response {
    run_write(
        &state,
        &crate::dashboard::stub::notifications_action(&fresh_raw(&state), &body, now_ms()),
    )
}

pub(crate) async fn api_proxy_pools() -> Json<Value> {
    Json(crate::dashboard::stub::proxy_pools_view())
}

pub(crate) async fn api_jailbreak_catalog(State(state): State) -> Json<Value> {
    let mut ids: Vec<String> = catalog_snapshot(&state)
        .iter()
        .map(|model| model.id.clone())
        .collect();
    for combo in &fresh_stored(&state).combos {
        ids.push(format!("combo/{}", combo.name));
    }
    Json(crate::dashboard::stub::jailbreak_catalog_view(ids))
}

pub(crate) async fn api_tunnel_status() -> Json<Value> {
    Json(crate::dashboard::stub::tunnel_status_view())
}

pub(crate) async fn api_tailscale_check() -> Json<Value> {
    Json(crate::dashboard::stub::tailscale_check_view(
        std::env::consts::OS,
    ))
}

/// `GET /api/warp/status`: rich warp status (options,
/// live egress IP/country/colo/transport/latency,
/// counters; no secrets). Dashboard-gated like /api/*.
pub(crate) async fn api_warp_status(State(state): State, uri: crate::Uri) -> Json<Value> {
    let config = crate::fresh_stored(&state).warp;
    let probe = crate::routes::usage::query_opt(uri.query(), "probe").as_deref() != Some("0");
    Json(state.warp.status_probe(&config, probe).await)
}

/// `POST /api/warp/rotate`: rotate egress now (manual),
/// returns fresh status. Fail-closed error shape on
/// rotation failure; never direct egress.
pub(crate) async fn api_warp_rotate(State(state): State, uri: crate::Uri) -> Response {
    let mut config = crate::fresh_stored(&state).warp;
    // ?fresh=1: one-shot fresh registration (/64 reset).
    if crate::routes::usage::query_opt(uri.query(), "fresh").as_deref() == Some("1") {
        config.force_registration = true;
    }
    if !config.enabled {
        return crate::flat_error_response(400, "warp is disabled");
    }
    match state.warp.rotate(&config, false, "manual").await {
        Ok(_) => crate::Json(state.warp.status(&config).await).into_response(),
        Err(error) => crate::flat_error_response(
            502,
            &format!("warp rotation failed (fail-closed): {error:#}"),
        ),
    }
}

#[cfg(test)]
mod probe_tests {
    use super::probe_needs_tools;
    use serde_json::json;

    #[test]
    fn tool_only_probe_retry_detection() {
        assert!(probe_needs_tools(&json!({
            "ok": false,
            "error": "HTTP 400: toolcall model requires non-empty tools array"
        })));
        assert!(!probe_needs_tools(
            &json!({ "ok": true, "error": "tools array" })
        ));
        assert!(!probe_needs_tools(&json!({
            "ok": false,
            "error": "HTTP 401: unauthorized"
        })));
    }
}
