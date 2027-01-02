//! HTTP surface: OpenAI/Anthropic-compatible API plus management routes.
//!
//! The Zen and Kilo free lanes are live here: `/v1/models` (catalog
//! fetch with seed fallback), `/v1/chat/completions` (attempt build
//! and executor rotation over the Bun-fingerprint client,
//! responses-wire replies decoded back to chat, streamed replies
//! through the injected-tool-call filter) and `/v1/messages`
//! (Anthropic request lowered to chat, reply raised back through
//! the Anthropic translator/encoder). Upstream bodies are buffered
//! whole, then translated on a blocking thread; the translation
//! itself is the recorded translator sub-unit B behavior.
//!
//! Dashboard `/api/*` reads/writes are the framework-thin cores
//! in [`dashboard::api`], [`dashboard::usage`], [`dashboard::models`]
//! and [`dashboard::writes`] over the [`activity`] store; completed
//! forwards record activity there. The dashboard SPA itself is
//! the vendored 9router-go `web/` bundle served by [`dashboard::ui`]
//! (embedded when `web/dist` exists at compile time, placeholder
//! otherwise). Serving is actix-web (all routes; migrated from
//! axum 2026-12-22 for its release cadence).

pub(crate) use std::collections::{BTreeMap, BTreeSet};

pub mod activity;
pub mod auth;
pub(crate) mod checkin;
pub mod dashboard;
pub(crate) mod error;
pub mod evals;
pub mod failover;
pub(crate) mod minimax_usage;
pub use forward::executor as combo_exec;
pub(crate) mod antigravity;
pub(crate) mod buddy;
pub(crate) mod forward;
pub mod governance;
pub mod guardrails;
pub mod health;
pub mod hooks;
pub mod keys;
pub(crate) mod kiro;
pub mod oauth;
pub mod providers;
pub(crate) mod qoder;
pub(crate) mod qoder_chat;
pub(crate) mod routes;
pub(crate) mod state;
pub mod sync;
#[cfg(test)]
mod tests;
pub mod tokensaver;
pub mod warp;

pub(crate) use std::sync::Mutex;
pub(crate) use std::sync::atomic::Ordering;

pub(crate) use actix_web::http::StatusCode;
pub(crate) use actix_web::http::header::{self, HeaderMap};
pub(crate) use actix_web::{App, HttpRequest, HttpResponse, HttpServer, Responder, web};
pub(crate) use router_core::Config;
pub(crate) use router_providers::kilo::{self, KILO_CHAT_URL};
pub(crate) use router_providers::zen_catalog::ModelDef;
pub(crate) use router_providers::zen_executor::{
    ZenAttempt, attempt_plan, client_error, execute_zen, parse_request_body, retry_headers,
};
pub(crate) use router_providers::zen_executor::{
    clamp_max_tokens, ensure_gemini_thought_signatures, normalize_gemini_body,
    strip_reasoning_details_history,
};
pub(crate) use router_providers::zen_identity::{ZenIdentityStore, now_ms, zen_rotation_disabled};
pub(crate) use router_providers::{ZEN_BASE_URL, ZEN_LISTING_BASE_URL, endpoint};
pub(crate) use router_translator::anthropic::{
    openai_completion_to_anthropic_message_priced, parse_anthropic_request,
};
pub(crate) use router_translator::caller_tools::DeclaredTools;
pub(crate) use router_translator::responses::render_response;
pub(crate) use router_translator::responses::to_chat_response;
pub(crate) use router_translator::responses_endpoint::{
    err_body, responses_turn_to_chat_body, sse_error_message,
};
pub(crate) use router_translator::stream::{
    AnthropicEncoder, ChatStreamDecoder, ChatToolCallFilter, PendingJson, PendingJsonRejoiner,
    ResponsesEncoder, SseFrameSplitter, frame_data,
};
pub(crate) use router_translator::value::Value as TtValue;
pub(crate) use serde_json::{Value, json};

// Wiring re-exports: domain modules below own the code; the
// crate root re-exports the names other modules and the
// crate-root tests reference unqualified.
pub(crate) use error::{auth_json_response, envelope_error_response, flat_error_response};
#[cfg(test)]
pub(crate) use forward::attempt::ForwardCtx;
pub(crate) use forward::attempt::{attempt_driver, forward_chat_inner};
pub(crate) use forward::auth::{
    ActivityLeg, AuthLane, EgressAttribution, ForwardError, ProviderCapture, RtkSavings,
    UpstreamReply, WarpMark, authenticate, body_stream_flag, capture_provider_request_url,
    capture_provider_response, error_response, forward_error, forward_error_for, governance_error,
    governance_refusal, guardrail_block_error, models, new_provider_capture,
};
pub(crate) use forward::combo::{
    AttemptOpts, clear_smart_pin, disabled_bare_ids, fusion_driver, model_disabled,
    parse_combo_exec_cfg, smart_order,
};
#[cfg(test)]
pub(crate) use forward::combo::{SmartEvaluator, attach_legs, resolve_judge, smart_order_with};
pub(crate) use forward::media::{
    audio_speech, embeddings, images_generations, moderations, rerank,
};
pub(crate) use forward::media_multipart::{audio_transcriptions, audio_translations, images_edits};
pub(crate) use forward::reply::{
    anthropic_error_response, decode_responses_reply, fold_chat_sse, fold_tools, is_event_stream,
    looks_like_sse, split_frames, transform_anthropic_reply, transform_chat_reply,
    zen_caller_tools,
};
pub(crate) use forward::send::{send_once, upstream_error_parts};
pub(crate) use forward::{
    activity_cost, chat_completions, forward_chat, reply_response, usage_from_reply,
};
pub(crate) use routes::admin::{
    api_breaker_reset, api_breakers_reset_all, api_cache_delete, api_cache_entry_delete,
    api_console_clear, api_console_level_write, api_gap_custom, api_gap_proxy, api_gap_tunnel,
    api_gap_version, api_models_alias_delete, api_models_alias_write, api_models_auto_disable,
    api_models_custom_delete, api_models_custom_write, api_models_disabled_write,
    api_models_health_write, api_playground_chat, api_provider_models_delete, api_system_restart,
    api_vault_rotate, api_vault_status, gap_response, run_write_no_state,
};
pub(crate) use routes::auth::{
    api_auth_login, api_auth_logout, api_lockouts, api_lockouts_unlock, api_setup_get,
    api_setup_post, auth_snapshot, auth_status, cookie_secure_for, csrf_ok_for, dashboard_gate,
    has_valid_session, header_str, issue_session_cookie, loopback_guard_ok, require_login,
};
pub(crate) use routes::catalog::{
    api_combos, api_connections, api_providers_catalog, api_providers_client, api_settings,
    api_suggested_models, catalog_snapshot, fresh_stored, health, health_preflight, lane_model_ids,
    model_sync_view, pricing_overlay_from_raw, pricing_seed, pricing_snapshot, providers,
    raw_config_map, settings_view_now, synced_snapshot,
};
#[cfg(test)]
pub(crate) use routes::compat::transform_responses_reply;
pub(crate) use routes::compat::{messages, responses};
pub(crate) use routes::custom::{
    api_connection_create, api_connection_delete, api_provider_node_create,
    api_provider_node_delete, api_provider_node_update, api_provider_nodes,
};
pub(crate) use routes::database::{
    api_changelog, api_currency_refresh, api_database_export, api_database_import,
    api_database_prune, api_database_prune_usage, api_database_stats, api_database_vacuum,
    api_logo_serve, api_logo_upload, api_request_details_clear,
};
pub(crate) use routes::evals::{
    api_eval_suite, api_eval_suite_delete, api_eval_suite_save, api_evals, api_evals_run,
};
pub(crate) use routes::headroom::{api_headroom_gap, api_headroom_proxy, api_headroom_status};
pub(crate) use routes::keys::{
    api_keys, api_keys_budget, api_keys_bulk_delete, api_keys_create, api_keys_delete,
    api_keys_import, api_keys_models, api_keys_models_put, api_keys_reset_quota, api_keys_rotate,
    api_keys_toggle, api_keys_update, api_notifications, api_plans_create, api_plans_delete,
    api_plans_get, api_plans_keys, api_plans_list, api_plans_update, api_templates_create,
    api_templates_list, api_templates_preview, api_version,
};
pub(crate) use routes::models::{
    api_console_level, api_console_logs, api_console_stream, api_model_breakers, api_models_alias,
    api_models_caps, api_models_custom, api_models_deprecations, api_models_disabled,
    api_models_health, api_models_inventory, api_models_list, api_models_meta, api_models_routable,
    api_models_route_check, console_log_path, fetch_catalog, fetch_kilo_models, fetch_zen_models,
    to_header_map,
};
pub(crate) use routes::policy::{
    HookRun, api_caveman_test, api_guardrails, api_guardrails_id, api_rtk_filters, api_rtk_test,
    api_rtk_trust, guardrails_apply, guardrails_apply_chat, guardrails_enabled_now,
    guardrails_outbound, guardrails_outbound_block_response, guardrails_outbound_stream,
    guardrails_stream_precommit_response, hook_forward_error, hook_forward_error_parts,
    hook_rejection_response, hook_run,
};
#[cfg(test)]
pub(crate) use routes::provider::probe_verdict;
pub(crate) use routes::provider::{
    api_caps_get, api_caps_put, api_combo_test_models, api_connection_reorder, api_connection_test,
    api_connection_update, api_jailbreak_catalog, api_model_test, api_node_availability,
    api_node_validate, api_notifications_post, api_overrides_get, api_overrides_put,
    api_provider_models, api_provider_validate, api_proxy_pools, api_tailscale_check,
    api_tunnel_status, api_warp_rotate, api_warp_status,
};
pub(crate) use routes::sync::{
    api_live_catalog_refresh, api_models_sync, api_version_check, prune_dead_models, sync_due_lanes,
};
pub(crate) use routes::totp::{api_totp_get, api_totp_post};
pub(crate) use routes::usage::{
    api_cache, api_cache_entries, api_compression, api_connection_usage, api_minimax_checkin_now,
    api_minimax_checkins, api_qoder_checkin_now, api_qoder_checkins, api_request_detail,
    api_request_details, api_usage_api_keys, api_usage_chart, api_usage_dashboard, api_usage_stats,
    api_usage_stream, query_opt, sse_response,
};
pub(crate) use routes::write::{
    api_combo_create, api_combo_delete, api_combo_load, api_combo_preview, api_combo_reconcile,
    api_combo_update, api_settings_write, fresh_raw, persist_raw, persist_raw_rewrapped, run_write,
};
pub(crate) use routes::{routes, trace};
pub(crate) use state::{
    AppState, CallerHeaders, Json, Response, State, Uri, build_state, stored_snapshot,
};

/// Serve until the process is stopped (blocking; owns the
/// actix runtime). Two workers: this is a phone gateway, and
/// handlers are async + `spawn_blocking` for CPU work, so a
/// worker per core would only multiply thread stacks; two
/// keeps a slow handler from head-of-line blocking the rest.
/// Shared state is one `Arc` cloned into both workers.
/// Shutdown timeout 2s so `9router-rs stop` (SIGTERM, 3s
/// wait) reports stopped even with SSE streams open.
///
/// # Errors
/// Returns the bind/serve IO error.
pub fn serve(config: &Config) -> Result<(), router_core::Error> {
    // Bind revisit (1a-iii): re-evaluated from the auth +
    // keys stores here in the serving process, so the
    // `start --bg` child can never inherit a stale verdict.
    auth::bind_verdict(&config.data_dir, config.bind.ip()).map_err(router_core::Error::Config)?;
    if !keys::is_loopback(config.bind.ip()) {
        tracing::warn!("{}", auth::PLAIN_HTTP_WARNING);
    }
    health::start_stall_recorder();
    // Bind before building state: store/catalog loads on a
    // slow phone took 20-52s, during which the port refused
    // connections and `start --bg` had already claimed
    // started. A bound listener queues connects in the
    // backlog until workers run, and a port clash fails
    // fast instead of after the whole load.
    let listener = std::net::TcpListener::bind(config.bind)?;
    let state = build_state(config);
    let bind = config.bind;
    let sync_state = state.clone();
    let model_sync_state = state.clone();
    let checkin_state = state.clone();
    actix_web::rt::System::new().block_on(async move {
        // models.dev pricing sync, off the request path: first
        // pass 30s after boot (promptly for a pre-schema
        // cache heal), then 24h (Go cadence). The
        // kill-switch stops the refresh only; a seeded cache
        // still loads and prices.
        if sync::catalog::sync_disabled() {
            tracing::info!("pricing catalog sync off (ROUTER_CATALOG_SYNC=off)");
        } else {
            tokio::spawn(async move {
                tokio::time::sleep(sync::catalog::first_sync_delay(&sync_state.synced)).await;
                loop {
                    if let Err(error) =
                        sync::catalog::sync_once(&sync_state.synced, &sync_state.data_dir).await
                    {
                        tracing::warn!(%error, "pricing catalog sync failed");
                    }
                    tokio::time::sleep(sync::catalog::SYNC_INTERVAL).await;
                }
            });
        }
        // Provider-direct model sync (U2), off the request
        // path: first pass immediately when a lane is due
        // (never synced / stale / backoff elapsed), then a
        // minute tick re-checks settings + enabled + due.
        // Auto toggle off or provider disabled = no fetch.
        tokio::spawn(async move {
            // Load pass: strip/replace dead stored models against
            // the cached synced lists before the first sync tick.
            prune_dead_models(&model_sync_state, "load");
            loop {
                sync_due_lanes(&model_sync_state).await;
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            }
        });
        tokio::spawn(checkin::run_loops(checkin_state));
        // Explicit SIGTERM: actix drain can wedge behind a
        // failed Warp rotation/build task, and device stop
        // then needed manual kill -9. Bounded: log, give
        // drain 2s (shutdown_timeout), exit regardless.
        #[cfg(unix)]
        tokio::spawn(async {
            if let Ok(mut term) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                term.recv().await;
                tracing::info!("SIGTERM received, shutting down");
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                std::process::exit(0);
            }
        });
        let server = HttpServer::new(move || {
            App::new()
                .app_data(web::Data::new(state.clone()))
                .wrap(actix_web::middleware::from_fn(trace))
                .configure(routes)
        })
        .workers(2)
        .shutdown_timeout(2)
        .listen(listener)?;
        tracing::info!(%bind, "9router-rs listening");
        server.run().await?;
        Ok::<(), std::io::Error>(())
    })?;
    Ok(())
}
