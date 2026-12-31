//! Playground, system, model-write, gap and vault routes.

use crate::{
    AuthLane, CallerHeaders, Json, Response, State, Uri, Value, console_log_path,
    envelope_error_response, error_response, forward_chat, fresh_raw, governance_refusal,
    guardrails_apply_chat, guardrails_outbound_block_response,
    guardrails_stream_precommit_response, header, hook_rejection_response, json,
    parse_request_body, persist_raw_rewrapped, query_opt, reply_response, run_write,
    transform_chat_reply, web,
};

/// Playground: validate + rebuild, then forward through the
/// same chat machinery (combo/failover/activity included);
/// the reply is the chat lane's verbatim, SSE when streamed.
pub(crate) async fn api_playground_chat(
    State(state): State,
    caller_headers: CallerHeaders,
    body: String,
) -> Response {
    let chat = match crate::dashboard::writes::playground_body(&body) {
        Ok(chat) => chat,
        Err(outcome) => return run_write(&state, &outcome),
    };
    let text = chat.to_string();
    // Playground shares the inbound guardrails path (global
    // policy; no client-key identity on this surface).
    let (text, inbound_guard) = match guardrails_apply_chat(&state, None, text) {
        Ok(pair) => pair,
        Err(response) => return *response,
    };
    let Some(parsed) = parse_request_body(&text) else {
        return error_response(400, "", "invalid request body", 0);
    };
    let started = std::time::Instant::now();
    // Dashboard playground: not a client-key surface (1a-iii
    // session governs it); attribution is the local bucket.
    match forward_chat(
        &state,
        &caller_headers,
        &parsed,
        "playground",
        started,
        None,
        &inbound_guard,
    )
    .await
    {
        Ok(reply) => {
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

/// System restart: validate like Go, answer, then re-exec
/// this binary with its original arguments after a short
/// delay so the response flushes first. The listener fd is
/// close-on-exec, so the new image rebinds the same port.
pub(crate) async fn api_system_restart(headers: CallerHeaders, body: String) -> Response {
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    if let Some(outcome) = crate::dashboard::writes::restart_validate(content_type, &body) {
        return reply_response(
            outcome.status,
            Some("application/json"),
            outcome.body.to_string().into_bytes(),
        );
    }
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        restart_process();
    });
    Json(json!({ "success": true, "restarting": true })).into_response()
}

#[cfg(unix)]
pub(crate) fn restart_process() {
    use std::os::unix::process::CommandExt as _;
    let Ok(exe) = std::env::current_exe() else {
        tracing::error!("restart: current_exe unavailable");
        return;
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    let err = std::process::Command::new(exe).args(&args).exec(); // SPAWNS: system restart re-execs this binary, as the original restart handler does
    tracing::error!(%err, "restart: re-exec failed");
}

#[cfg(not(unix))]
pub(crate) fn restart_process() {
    tracing::error!("restart: re-exec unsupported on this platform");
}

pub(crate) async fn api_models_custom_write(State(state): State, body: String) -> Response {
    run_write(
        &state,
        &crate::dashboard::writes::custom_model_write(&fresh_raw(&state), &body),
    )
}

pub(crate) async fn api_models_custom_delete(
    State(state): State,
    path: web::Path<String>,
) -> Response {
    let key = path.into_inner();
    run_write(
        &state,
        &crate::dashboard::writes::custom_model_delete(&fresh_raw(&state), &key),
    )
}

pub(crate) async fn api_provider_models_delete(
    State(state): State,
    path: web::Path<String>,
) -> Response {
    let provider = path.into_inner();
    run_write(
        &state,
        &crate::dashboard::writes::provider_models_delete(&fresh_raw(&state), &provider),
    )
}

pub(crate) async fn api_models_disabled_write(
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    let provider = path.into_inner();
    run_write(
        &state,
        &crate::dashboard::writes::disabled_write(&fresh_raw(&state), &provider, &body),
    )
}

pub(crate) async fn api_models_auto_disable(State(state): State, body: String) -> Response {
    run_write(
        &state,
        &crate::dashboard::writes::auto_disable_write(&fresh_raw(&state), &body),
    )
}

pub(crate) async fn api_models_health_write(State(state): State, body: String) -> Response {
    run_write(
        &state,
        &crate::dashboard::writes::health_write(&fresh_raw(&state), &body),
    )
}

pub(crate) async fn api_models_alias_write(State(state): State, body: String) -> Response {
    run_write(
        &state,
        &crate::dashboard::writes::alias_write(&fresh_raw(&state), &body),
    )
}

pub(crate) async fn api_models_alias_delete(State(state): State, uri: Uri) -> Response {
    let alias = query_opt(uri.query(), "alias");
    run_write(
        &state,
        &crate::dashboard::writes::alias_delete(&fresh_raw(&state), alias.as_deref()),
    )
}

pub(crate) async fn api_cache_delete(uri: Uri) -> Response {
    let model = query_opt(uri.query(), "model");
    let signature = query_opt(uri.query(), "signature");
    let stale = query_opt(uri.query(), "staleMs");
    let outcome = crate::dashboard::writes::cache_delete(
        model.as_deref(),
        signature.as_deref(),
        stale.as_deref(),
    );
    reply_response(
        outcome.status,
        Some("application/json"),
        outcome.body.to_string().into_bytes(),
    )
}

pub(crate) async fn api_cache_entry_delete(uri: Uri) -> Response {
    let id = query_opt(uri.query(), "id");
    let signature = query_opt(uri.query(), "signature");
    let outcome = crate::dashboard::writes::cache_entry_delete(id.as_deref(), signature.as_deref());
    reply_response(
        outcome.status,
        Some("application/json"),
        outcome.body.to_string().into_bytes(),
    )
}

pub(crate) async fn api_breakers_reset_all(State(state): State) -> Response {
    if let Ok(mut cooldowns) = state.cooldowns.lock() {
        cooldowns.clear_all();
    }
    Json(json!({ "status": "ok" })).into_response()
}

pub(crate) async fn api_breaker_reset(
    State(state): State,
    path: web::Path<(String, String)>,
) -> Response {
    let (provider, model) = path.into_inner();
    let outcome = crate::dashboard::writes::breaker_reset(&provider, &model);
    if outcome.status == 200
        && let Ok(mut cooldowns) = state.cooldowns.lock()
    {
        // Cooldowns key by canonical provider/model (F1).
        cooldowns.clear(&format!("{provider}/{model}"));
    }
    reply_response(
        outcome.status,
        Some("application/json"),
        outcome.body.to_string().into_bytes(),
    )
}

pub(crate) async fn api_console_level_write(State(state): State, body: String) -> Response {
    let outcome = crate::dashboard::writes::console_level_write(&body);
    if outcome.status == 200
        && let Some(level) = outcome.body.get("level").and_then(Value::as_str)
        && let Ok(mut guard) = state.console_level.lock()
    {
        *guard = Some(level.to_string());
    }
    reply_response(
        outcome.status,
        Some("application/json"),
        outcome.body.to_string().into_bytes(),
    )
}

pub(crate) async fn api_console_clear(State(state): State) -> Response {
    // Truncate the daemon log (append-mode writers continue
    // at offset 0) and bump the epoch so streams emit clear.
    let path = console_log_path(&state);
    let _ = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&path);
    if let Ok(mut epoch) = state.console_clear_epoch.lock() {
        *epoch += 1;
    }
    Json(json!({ "success": true })).into_response()
}

// ---------- stub sweep (dashboard::stub) ----------

pub(crate) fn gap_response(message: &str) -> Response {
    run_write_no_state(&crate::dashboard::stub::gap(message))
}

pub(crate) fn run_write_no_state(outcome: &crate::dashboard::writes::WriteOutcome) -> Response {
    reply_response(
        outcome.status,
        Some("application/json"),
        outcome.body.to_string().into_bytes(),
    )
}

pub(crate) async fn api_gap_custom() -> Response {
    gap_response(crate::dashboard::stub::CUSTOM_GAP)
}

pub(crate) async fn api_gap_proxy() -> Response {
    gap_response(crate::dashboard::stub::PROXY_GAP)
}

/// `GET /api/vault/status` (Go HandleGetVaultStatus):
/// enabled + sealed/plaintext credential-slot counts.
/// Dashboard-gated by the table-wide gate like every /api.
pub(crate) async fn api_vault_status(State(state): State) -> Response {
    let raw = fresh_raw(&state);
    let (sealed, plaintext) = router_core::config_store::vault_counts(&raw);
    let sealed = sealed
        + state
            .providers
            .lock()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .map(crate::providers::Store::sealed_pair_count)
            })
            .unwrap_or(0)
        + state
            .auth
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(crate::auth::Store::totp_sealed_count))
            .unwrap_or(0);
    let enabled = state.vault.lock().is_ok_and(|vault| vault.enabled());
    Json(json!({
        "enabled": enabled,
        "sealedCount": sealed,
        "plaintextCount": plaintext,
    }))
    .into_response()
}

/// `POST /api/vault/rotate` (Go HandleRotateVault): re-wrap
/// every DEK under the supplied new master key; failures
/// named and left byte-identical. The new key is never
/// logged or persisted — operator updates the env.
pub(crate) async fn api_vault_rotate(State(state): State, body: String) -> Response {
    let mut vault = match state.vault.lock() {
        Ok(guard) => guard.clone(),
        Err(_) => return envelope_error_response(500, "vault state unavailable"),
    };
    if !vault.enabled() {
        return envelope_error_response(
            400,
            "Credential vault is disabled. Set ROUTER_MASTER_KEY before rotating.",
        );
    }
    let master_key = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("masterKey")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_default();
    let new_key = match router_core::vault::decode_master_key(&master_key) {
        Ok(key) => key,
        Err(error) => return envelope_error_response(400, &error.to_string()),
    };
    let mut raw = fresh_raw(&state);
    let (rewrapped, failures) =
        router_core::config_store::rewrap_raw_secrets(&mut raw, &vault, &new_key);
    if let Err(response) = persist_raw_rewrapped(&state, &raw) {
        return *response;
    }
    if vault.rotate(new_key).is_err() {
        return envelope_error_response(500, "vault: rotate failed");
    }
    // TOTP sealed secrets rewrap under the new master
    // (store still holds the old vault for unwrapping),
    // then new setups seal under the rotated master. An
    // unavailable auth store is a named failure, never a
    // silent skip that orphans the second factor.
    let (totp_rewrapped, totp_failures) = match state.auth.lock() {
        Ok(mut guard) => match guard.as_mut() {
            Some(store) => {
                let result = store.rewrap_totp(new_key);
                store.set_vault(vault.clone());
                result
            }
            None => (
                0,
                vec!["totp: auth store unavailable; sealed TOTP secret not rewrapped".to_string()],
            ),
        },
        Err(_) => (
            0,
            vec!["totp: auth store unavailable; sealed TOTP secret not rewrapped".to_string()],
        ),
    };
    // Provider keys + OAuth tokens/data likewise; an
    // unavailable providers store is named, not skipped.
    let (provider_rewrapped, provider_failures) = match state.providers.lock() {
        Ok(mut guard) => match guard.as_mut() {
            Some(store) => {
                let result = store.rewrap_keys(new_key);
                store.set_vault(vault.clone());
                result
            }
            None => (
                0,
                vec![
                    "providers/oauth: store unavailable; sealed credentials not rewrapped"
                        .to_string(),
                ],
            ),
        },
        Err(_) => (
            0,
            vec![
                "providers/oauth: store unavailable; sealed credentials not rewrapped".to_string(),
            ],
        ),
    };
    if let Ok(mut guard) = state.vault.lock() {
        *guard = vault;
    }
    let mut failures = failures;
    failures.extend(totp_failures);
    failures.extend(provider_failures);
    Json(json!({
        "status": "ok",
        "rewrapped": rewrapped + totp_rewrapped + provider_rewrapped,
        "failures": failures,
    }))
    .into_response()
}

pub(crate) async fn api_gap_tunnel() -> Response {
    gap_response(crate::dashboard::stub::TUNNEL_GAP)
}

pub(crate) async fn api_gap_version() -> Response {
    gap_response(crate::dashboard::stub::VERSION_GAP)
}
