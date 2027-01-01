//! The actix route table and request tracing.

pub(crate) mod admin;
pub(crate) mod auth;
pub(crate) mod catalog;
pub(crate) mod compat;
pub(crate) mod custom;
pub(crate) mod database;
pub(crate) mod evals;
pub(crate) mod headroom;
pub(crate) mod keys;
pub(crate) mod models;
pub(crate) mod oauth;
pub(crate) mod policy;
pub(crate) mod provider;
pub(crate) mod provider_models;
pub(crate) mod provider_probe;
pub(crate) mod sync;
pub(crate) mod totp;
pub(crate) mod usage;
pub(crate) mod write;

use crate::{
    HttpResponse, Response, api_auth_login, api_auth_logout, api_breaker_reset,
    api_breakers_reset_all, api_cache, api_cache_delete, api_cache_entries, api_cache_entry_delete,
    api_caps_get, api_caps_put, api_caveman_test, api_changelog, api_combo_create,
    api_combo_delete, api_combo_load, api_combo_preview, api_combo_reconcile,
    api_combo_test_models, api_combo_update, api_combos, api_compression, api_connection_create,
    api_connection_delete, api_connection_reorder, api_connection_test, api_connection_update,
    api_connection_usage, api_connections, api_console_clear, api_console_level,
    api_console_level_write, api_console_logs, api_console_stream, api_currency_refresh,
    api_database_export, api_database_import, api_database_prune, api_database_prune_usage,
    api_database_stats, api_database_vacuum, api_eval_suite, api_eval_suite_delete,
    api_eval_suite_save, api_evals, api_evals_run, api_gap_custom, api_gap_proxy, api_gap_tunnel,
    api_gap_version, api_guardrails, api_guardrails_id, api_headroom_gap, api_headroom_proxy,
    api_headroom_status, api_jailbreak_catalog, api_keys, api_keys_budget, api_keys_bulk_delete,
    api_keys_create, api_keys_delete, api_keys_import, api_keys_models, api_keys_models_put,
    api_keys_reset_quota, api_keys_rotate, api_keys_toggle, api_keys_update,
    api_live_catalog_refresh, api_lockouts, api_lockouts_unlock, api_logo_serve, api_logo_upload,
    api_minimax_checkin_now, api_minimax_checkins, api_model_breakers, api_model_test,
    api_models_alias, api_models_alias_delete, api_models_alias_write, api_models_auto_disable,
    api_models_caps, api_models_custom, api_models_custom_delete, api_models_custom_write,
    api_models_deprecations, api_models_disabled, api_models_disabled_write, api_models_health,
    api_models_health_write, api_models_inventory, api_models_list, api_models_meta,
    api_models_routable, api_models_route_check, api_models_sync, api_node_availability,
    api_node_validate, api_notifications, api_notifications_post, api_overrides_get,
    api_overrides_put, api_plans_create, api_plans_delete, api_plans_get, api_plans_keys,
    api_plans_list, api_plans_update, api_playground_chat, api_provider_models,
    api_provider_models_delete, api_provider_node_create, api_provider_node_delete,
    api_provider_node_update, api_provider_nodes, api_provider_validate, api_providers_catalog,
    api_providers_client, api_proxy_pools, api_qoder_checkin_now, api_qoder_checkins,
    api_request_detail, api_request_details, api_request_details_clear, api_rtk_filters,
    api_rtk_test, api_rtk_trust, api_settings, api_settings_write, api_setup_get, api_setup_post,
    api_suggested_models, api_system_restart, api_tailscale_check, api_templates_create,
    api_templates_list, api_templates_preview, api_totp_get, api_totp_post, api_tunnel_status,
    api_usage_api_keys, api_usage_chart, api_usage_dashboard, api_usage_stats, api_usage_stream,
    api_vault_rotate, api_vault_status, api_version, api_version_check, api_warp_rotate,
    api_warp_status, audio_speech, audio_transcriptions, audio_translations, auth_status,
    chat_completions, dashboard_gate, embeddings, health, health_preflight, images_edits,
    images_generations, messages, models, moderations, providers, require_login, rerank, responses,
    web,
};

/// One resource with its method routes.
macro_rules! route {
    // GET routes also answer HEAD (axum parity; actix strips
    // the body at the HTTP layer).
    ($cfg:expr, $path:expr, get $handler:expr $(, $method:ident $rest:expr)* $(,)?) => {
        $cfg.service(
            web::resource($path)
                .route(web::get().to($handler))
                .route(web::head().to($handler))
                $(.route(web::$method().to($rest)))*,
        );
    };
    ($cfg:expr, $path:expr, $($method:ident $handler:expr),+ $(,)?) => {
        $cfg.service(
            web::resource($path)
                $(.route(web::$method().to($handler)))+,
        );
    };
}

/// The whole route table (actix). Trailing-slash variants are
/// registered explicitly, matching the original's
/// trim-trailing-slash routing.
pub(crate) fn routes(cfg: &mut web::ServiceConfig) {
    // Dashboard gate (1a-iii) wraps the whole table so every
    // construction path (serve, tests) gets the same gate.
    cfg.service(
        web::scope("")
            .wrap(actix_web::middleware::from_fn(dashboard_gate))
            .configure(route_table),
    );
}

pub(crate) fn route_table(cfg: &mut web::ServiceConfig) {
    // Body cap parity with the axum `String` extractor default
    // (2MiB) plus multipart overhead for the 2MiB logo cap;
    // actix's own default is 256KiB.
    cfg.app_data(web::PayloadConfig::new(2 * 1024 * 1024 + 256 * 1024));
    core_routes(cfg);
    usage_model_auth_routes(cfg);
    stub_database_engine_routes(cfg);
    spa_routes(cfg);
}

fn core_routes(cfg: &mut web::ServiceConfig) {
    route!(cfg, "/api/providers", get providers);
    // 9router-go healthH: GET + OPTIONS preflight only.
    for path in ["/health", "/health/", "/api/health", "/api/health/"] {
        cfg.service(
            web::resource(path)
                .route(web::get().to(health))
                .route(web::head().to(health))
                .route(
                    web::route()
                        .method(actix_web::http::Method::OPTIONS)
                        .to(health_preflight),
                ),
        );
    }
    route!(cfg, "/api/settings", get api_settings, put api_settings_write, patch api_settings_write);
    route!(cfg, "/api/settings/", get api_settings, put api_settings_write, patch api_settings_write);
    route!(cfg, "/api/connections", get api_connections, post api_connection_create);
    route!(cfg, "/api/connections/", get api_connections);
    route!(cfg, "/api/providers/catalog", get api_providers_catalog);
    route!(cfg, "/api/providers/catalog/", get api_providers_catalog);
    route!(cfg, "/api/providers/client", get api_providers_client);
    route!(cfg, "/api/providers/client/", get api_providers_client);
    route!(cfg, "/api/providers/suggested-models", get api_suggested_models);
    route!(cfg, "/api/providers/suggested-models/", get api_suggested_models);
    route!(cfg, "/api/combos", get api_combos, post api_combo_create);
    route!(cfg, "/api/combos/", get api_combos, post api_combo_create);
    route!(cfg, "/api/combos/reconcile", post api_combo_reconcile);
    route!(cfg, "/api/combos/{id}", put api_combo_update, delete api_combo_delete);
    route!(cfg, "/api/combos/{id}/smart/preview", post api_combo_preview);
    route!(cfg, "/api/combos/{id}/smart/load", post api_combo_load);
    route!(cfg, "/api/playground/chat", post api_playground_chat);
    // Evals (G5): builtin + custom suites, sequential runner.
    route!(cfg, "/api/evals", get api_evals);
    route!(cfg, "/api/evals/", get api_evals);
    route!(cfg, "/api/evals/suites", post api_eval_suite_save);
    route!(cfg, "/api/evals/suites/", post api_eval_suite_save);
    route!(cfg, "/api/evals/suites/{id}", get api_eval_suite, delete api_eval_suite_delete);
    route!(cfg, "/api/evals/run", post api_evals_run);
    route!(cfg, "/api/evals/run/", post api_evals_run);
    // Tokensaver: caveman test/preview (T1a) and the RTK
    // test/filters engine routes (T1b), dashboard-gated.
    route!(cfg, "/api/tokensaver/caveman/test", post api_caveman_test);
    route!(cfg, "/api/tokensaver/caveman/test/", post api_caveman_test);
    route!(cfg, "/api/tokensaver/rtk/test", post api_rtk_test);
    route!(cfg, "/api/tokensaver/rtk/test/", post api_rtk_test);
    route!(cfg, "/api/tokensaver/rtk/filters", get api_rtk_filters);
    route!(cfg, "/api/tokensaver/rtk/filters/", get api_rtk_filters);
    route!(cfg, "/api/tokensaver/rtk/trust", post api_rtk_trust);
    route!(cfg, "/api/tokensaver/rtk/trust/", post api_rtk_trust);
    // Headroom (S5 external-only): status probe + dashboard
    // proxy real; start/stop/restart/extras named 501 (no
    // process management), builtin engine named 501.
    route!(cfg, "/api/headroom/status", get api_headroom_status);
    route!(cfg, "/api/headroom/status/", get api_headroom_status);
    route!(cfg, "/api/headroom/start", post api_headroom_gap);
    route!(cfg, "/api/headroom/stop", post api_headroom_gap);
    route!(cfg, "/api/headroom/restart", post api_headroom_gap);
    route!(cfg, "/api/headroom/extras", get api_headroom_gap, post api_headroom_gap, delete api_headroom_gap);
    route!(cfg, "/api/headroom/proxy", get api_headroom_proxy);
    route!(cfg, "/api/headroom/proxy/{rest:.*}", get api_headroom_proxy);
    // Guardrails: policy CRUD + audit logs/stats
    // (dashboard-gated like keys; inbound enforces
    // global/apikey, outbound global/provider/model/apikey
    // by actual final provider, chain dropped).
    route!(cfg, "/api/guardrails/policies", get api_guardrails, post api_guardrails);
    route!(cfg, "/api/guardrails/policies/", get api_guardrails, post api_guardrails);
    route!(cfg, "/api/guardrails/policies/{id}", put api_guardrails_id, delete api_guardrails_id);
    route!(cfg, "/api/guardrails/logs", get api_guardrails);
    route!(cfg, "/api/guardrails/logs/", get api_guardrails);
    route!(cfg, "/api/guardrails/stats", get api_guardrails);
    route!(cfg, "/api/guardrails/stats/", get api_guardrails);
    route!(cfg, "/api/vault/status", get api_vault_status);
    route!(cfg, "/api/vault/status/", get api_vault_status);
    route!(cfg, "/api/vault/rotate", post api_vault_rotate);
    route!(cfg, "/api/vault/rotate/", post api_vault_rotate);
    route!(cfg, "/api/system/restart", post api_system_restart);
    route!(cfg, "/api/provider-nodes", get api_provider_nodes, post api_provider_node_create);
    route!(cfg, "/api/provider-nodes/", get api_provider_nodes);
    route!(cfg, "/api/keys", get api_keys, post api_keys_create);
    route!(cfg, "/api/keys/", get api_keys, post api_keys_create);
    // Static segments before /api/keys/{id} (Go route order).
    route!(cfg, "/api/keys/bulk", delete api_keys_bulk_delete);
    route!(cfg, "/api/keys/import", post api_keys_import);
    route!(cfg, "/api/keys/{id}", put api_keys_update, delete api_keys_delete);
    route!(cfg, "/api/keys/{id}/toggle", put api_keys_toggle);
    route!(cfg, "/api/keys/{id}/rotate", post api_keys_rotate);
    route!(cfg, "/api/keys/{id}/reset-quota", post api_keys_reset_quota);
    route!(cfg, "/api/keys/{id}/models", get api_keys_models, put api_keys_models_put);
    route!(cfg, "/api/keys/{id}/budget", get api_keys_budget);
    route!(cfg, "/api/plans", get api_plans_list, post api_plans_create);
    route!(cfg, "/api/plans/{id}", get api_plans_get, put api_plans_update, delete api_plans_delete);
    route!(cfg, "/api/plans/{id}/keys", get api_plans_keys);
    route!(cfg, "/api/key-templates", get api_templates_list, post api_templates_create);
    route!(cfg, "/api/key-templates/preview", post api_templates_preview);
    route!(cfg, "/api/notifications", get api_notifications, post api_notifications_post);
    route!(cfg, "/api/notifications/", get api_notifications);
    route!(cfg, "/api/version", get api_version);
    route!(cfg, "/api/version/", get api_version);
}

fn usage_model_auth_routes(cfg: &mut web::ServiceConfig) {
    route!(cfg, "/api/usage/stats", get api_usage_stats);
    route!(cfg, "/api/usage/stats/", get api_usage_stats);
    route!(cfg, "/api/usage/chart", get api_usage_chart);
    route!(cfg, "/api/usage/chart/", get api_usage_chart);
    route!(cfg, "/api/usage/dashboard", get api_usage_dashboard);
    route!(cfg, "/api/usage/dashboard/", get api_usage_dashboard);
    route!(cfg, "/api/usage/api-keys", get api_usage_api_keys);
    route!(cfg, "/api/usage/api-keys/", get api_usage_api_keys);
    route!(cfg, "/api/usage/request-details", get api_request_details);
    route!(cfg, "/api/usage/request-details/", get api_request_details);
    route!(cfg, "/api/usage/request-details/clear", post api_request_details_clear);
    route!(cfg, "/api/usage/request-details/{id}", get api_request_detail);
    route!(cfg, "/api/usage/stream", get api_usage_stream);
    route!(cfg, "/api/usage/{connection_id}", get api_connection_usage);
    route!(cfg, "/api/minimax/checkins", get api_minimax_checkins);
    route!(cfg, "/api/minimax/checkins/{id}", post api_minimax_checkin_now);
    route!(cfg, "/api/qoder/checkins", get api_qoder_checkins);
    route!(cfg, "/api/qoder/checkins/{id}", post api_qoder_checkin_now);
    route!(cfg, "/api/cache", get api_cache, delete api_cache_delete);
    route!(cfg, "/api/cache/", get api_cache, delete api_cache_delete);
    route!(cfg, "/api/cache/entries", get api_cache_entries, delete api_cache_entry_delete);
    route!(cfg, "/api/cache/entries/", get api_cache_entries, delete api_cache_entry_delete);
    route!(cfg, "/api/analytics/compression", get api_compression);
    route!(cfg, "/api/analytics/compression/", get api_compression);
    route!(cfg, "/api/models", get api_models_list);
    route!(cfg, "/api/models/", get api_models_list);
    route!(cfg, "/api/models/inventory", get api_models_inventory);
    route!(cfg, "/api/models/inventory/", get api_models_inventory);
    route!(cfg, "/api/models/routable", get api_models_routable);
    route!(cfg, "/api/models/routable/", get api_models_routable);
    route!(cfg, "/api/models/meta", get api_models_meta);
    route!(cfg, "/api/models/meta/", get api_models_meta);
    route!(cfg, "/api/models/disabled", get api_models_disabled);
    route!(cfg, "/api/models/disabled/", get api_models_disabled);
    route!(cfg, "/api/models/disabled/{provider}", put api_models_disabled_write);
    route!(cfg, "/api/models/auto-disable", post api_models_auto_disable);
    route!(cfg, "/api/models/alias", get api_models_alias, put api_models_alias_write, delete api_models_alias_delete);
    route!(cfg, "/api/models/alias/", get api_models_alias, put api_models_alias_write, delete api_models_alias_delete);
    route!(cfg, "/api/models/custom", get api_models_custom, post api_models_custom_write);
    route!(cfg, "/api/models/custom/", get api_models_custom, post api_models_custom_write);
    route!(cfg, "/api/models/custom/{key}", delete api_models_custom_delete);
    route!(cfg, "/api/providers/{provider}/models", get api_provider_models, delete api_provider_models_delete);
    route!(cfg, "/api/models/deprecations", get api_models_deprecations);
    route!(cfg, "/api/models/deprecations/", get api_models_deprecations);
    route!(cfg, "/api/models/health", get api_models_health, put api_models_health_write);
    route!(cfg, "/api/models/health/", get api_models_health, put api_models_health_write);
    route!(cfg, "/api/models/caps", get api_models_caps);
    route!(cfg, "/api/models/caps/", get api_models_caps);
    route!(cfg, "/api/models/route-check", get api_models_route_check);
    route!(cfg, "/api/models/route-check/", get api_models_route_check);
    route!(cfg, "/api/translator/console-logs", get api_console_logs, delete api_console_clear);
    route!(cfg, "/api/translator/console-logs/", get api_console_logs, delete api_console_clear);
    route!(cfg, "/api/translator/console-logs/level", get api_console_level, put api_console_level_write);
    route!(cfg, "/api/translator/console-logs/stream", get api_console_stream);
    route!(cfg, "/api/model-breakers", get api_model_breakers);
    route!(cfg, "/api/model-breakers/", get api_model_breakers);
    route!(cfg, "/api/model-breakers/reset", post api_breakers_reset_all);
    route!(cfg, "/api/model-breakers/{provider}/{model}/reset", post api_breaker_reset);
    route!(cfg, "/api/settings/require-login", get require_login);
    route!(cfg, "/api/auth/status", get auth_status);
    route!(cfg, "/api/auth/login", post api_auth_login);
    route!(cfg, "/api/auth/logout", post api_auth_logout);
    route!(cfg, "/api/setup", get api_setup_get, post api_setup_post);
    route!(cfg, "/api/setup/", get api_setup_get, post api_setup_post);
    route!(cfg, "/api/security/lockouts", get api_lockouts, post api_lockouts_unlock);
    route!(cfg, "/api/auth/totp", get api_totp_get, post api_totp_post);
}

fn agy_oauth_routes(cfg: &mut web::ServiceConfig) {
    route!(cfg, "/api/oauth/revoke", post crate::routes::oauth::api_oauth_revoke);
    route!(cfg, "/api/oauth/agy/authorize", get crate::routes::oauth::api_antigravity_authorize, post crate::routes::oauth::api_antigravity_authorize_post);
    route!(cfg, "/api/oauth/agy/exchange", post crate::routes::oauth::api_antigravity_exchange);
    route!(cfg, "/api/oauth/agy/import", post crate::routes::oauth::api_antigravity_import);
    route!(cfg, "/api/oauth/agy/project", post crate::routes::oauth::api_antigravity_project);
    route!(cfg, "/api/oauth/agy/usage", get crate::routes::oauth::api_antigravity_usage);
}

fn stub_database_engine_routes(cfg: &mut web::ServiceConfig) {
    agy_oauth_routes(cfg);
    // Stub sweep routes.
    route!(cfg, "/api/connections/{id}", put api_connection_update, delete api_connection_delete);
    route!(cfg, "/api/connections/{id}/test", post api_connection_test);
    route!(cfg, "/api/connections/{id}/reorder", post api_connection_reorder);
    route!(cfg, "/api/providers/validate", post api_provider_validate);
    route!(cfg, "/api/providers/{id}", put api_connection_update, delete api_connection_delete);
    route!(cfg, "/api/providers/{id}/test", post api_connection_test);
    route!(cfg, "/api/providers/{id}/reorder", post api_connection_reorder);
    route!(cfg, "/api/providers/{id}/overrides", get api_overrides_get, put api_overrides_put);
    route!(cfg, "/api/providers/{id}/models/{model}/caps", get api_caps_get, put api_caps_put);
    route!(cfg, "/api/combos/{id}/test-models", post api_combo_test_models);
    route!(cfg, "/api/provider-nodes/validate", post api_node_validate);
    route!(cfg, "/api/provider-nodes/availability", post api_node_availability);
    route!(cfg, "/api/provider-nodes/{id}", put api_provider_node_update, delete api_provider_node_delete);
    route!(cfg, "/api/provider-nodes/{id}/limits", put api_gap_custom);
    route!(cfg, "/api/provider-nodes/{id}/quota/reset", post api_gap_custom);
    route!(cfg, "/api/models/test", post api_model_test);
    route!(cfg, "/api/models/sync", post api_models_sync);
    route!(cfg, "/api/models/live-catalog/refresh", post api_live_catalog_refresh);
    route!(cfg, "/api/version/check", get api_version_check);
    route!(cfg, "/api/changelog", get api_changelog);
    route!(cfg, "/changelog", get api_changelog);
    route!(cfg, "/api/version/update", post api_gap_version);
    route!(cfg, "/api/version/shutdown", post api_gap_version);
    route!(cfg, "/api/settings/database", get api_database_export, post api_database_import);
    route!(cfg, "/api/settings/database/stats", get api_database_stats);
    route!(cfg, "/api/settings/database/prune", post api_database_prune);
    route!(cfg, "/api/settings/database/prune-usage", post api_database_prune_usage);
    route!(cfg, "/api/settings/database/vacuum", post api_database_vacuum);
    route!(cfg, "/api/settings/currency/refresh", post api_currency_refresh);
    route!(cfg, "/api/settings/logo", post api_logo_upload);
    route!(cfg, "/uploads/{name}", get api_logo_serve);
    route!(cfg, "/api/proxy-pools", get api_proxy_pools, post api_gap_proxy);
    route!(cfg, "/api/proxy-pools/", get api_proxy_pools);
    route!(cfg, "/api/proxy-pools/test-all", get api_gap_proxy, post api_gap_proxy);
    route!(cfg, "/api/proxy-pools/{id}", put api_gap_proxy, delete api_gap_proxy);
    route!(cfg, "/api/proxy-pools/{id}/test", post api_gap_proxy);
    route!(cfg, "/api/proxy-pools/{id}/deploy", post api_gap_proxy);
    route!(cfg, "/api/jailbreak/models/catalog", get api_jailbreak_catalog);
    route!(cfg, "/api/tunnel/status", get api_tunnel_status);
    route!(cfg, "/api/warp/status", get api_warp_status);
    // OAuth core (O1): pkce/import/callback-result real;
    // remaining flows named 501 (O2/O3), never bare 404.
    route!(cfg, "/api/oauth/pkce/authorize", get crate::routes::oauth::api_oauth_pkce_authorize);
    route!(cfg, "/api/oauth/pkce/exchange", post crate::routes::oauth::api_oauth_pkce_exchange);
    route!(cfg, "/api/oauth/callback-result", get crate::routes::oauth::api_oauth_callback_result);
    // O2/O3 special imports shadow the generic import route
    // (cursor needs machine-id validation the generic core
    // does not claim).
    route!(cfg, "/api/oauth/device/start", post crate::routes::oauth::api_oauth_device_start);
    route!(cfg, "/api/oauth/device/poll", post crate::routes::oauth::api_oauth_device_poll);
    route!(cfg, "/api/oauth/kiro/import", post crate::routes::oauth::api_kiro_import);
    route!(cfg, "/api/oauth/kiro/social-authorize", get crate::routes::oauth::api_kiro_social_authorize);
    route!(cfg, "/api/oauth/kiro/social-exchange", post crate::routes::oauth::api_kiro_social_exchange);
    route!(cfg, "/api/oauth/kiro/usage", get crate::routes::oauth::api_kiro_usage);
    route!(cfg, "/api/oauth/kiro/import-cli-proxy", post crate::routes::oauth::api_oauth_gap);
    route!(cfg, "/api/oauth/kiro/api-key", post crate::routes::oauth::api_kiro_api_key);
    route!(cfg, "/api/oauth/antigravity/authorize", get crate::routes::oauth::api_antigravity_authorize, post crate::routes::oauth::api_antigravity_authorize_post);
    route!(cfg, "/api/oauth/antigravity/exchange", post crate::routes::oauth::api_antigravity_exchange);
    route!(cfg, "/api/oauth/antigravity/import", post crate::routes::oauth::api_antigravity_import);
    route!(cfg, "/api/oauth/antigravity/project", post crate::routes::oauth::api_antigravity_project);
    route!(cfg, "/api/oauth/antigravity/usage", get crate::routes::oauth::api_antigravity_usage);
    route!(cfg, "/api/oauth/antigravity-cli/authorize", get crate::routes::oauth::api_antigravity_authorize, post crate::routes::oauth::api_antigravity_authorize_post);
    route!(cfg, "/api/oauth/antigravity-cli/exchange", post crate::routes::oauth::api_antigravity_exchange);
    route!(cfg, "/api/oauth/antigravity-cli/import", post crate::routes::oauth::api_antigravity_import);
    route!(cfg, "/api/oauth/antigravity-cli/project", post crate::routes::oauth::api_antigravity_project);
    route!(cfg, "/api/oauth/antigravity-cli/usage", get crate::routes::oauth::api_antigravity_usage);
    route!(cfg, "/api/oauth/refresh-status", get crate::routes::oauth::api_oauth_refresh_status);
    route!(cfg, "/api/oauth/cursor/import", post crate::routes::oauth::api_oauth_gap);
    route!(cfg, "/api/oauth/{provider}/import", post crate::routes::oauth::api_oauth_import);
    cfg.service(
        web::resource("/api/oauth/{rest:.*}").route(web::to(crate::routes::oauth::api_oauth_gap)),
    );
    route!(cfg, "/api/warp/rotate", post api_warp_rotate);
    route!(cfg, "/api/tunnel/enable", post api_gap_tunnel);
    route!(cfg, "/api/tunnel/disable", post api_gap_tunnel);
    route!(cfg, "/api/tunnel/repair-origin", post api_gap_tunnel);
    route!(cfg, "/api/tunnel/tailscale-check", get api_tailscale_check);
    route!(cfg, "/api/tunnel/tailscale-enable", post api_gap_tunnel);
    route!(cfg, "/api/tunnel/tailscale-disable", post api_gap_tunnel);
    route!(cfg, "/v1/models", get models);
    route!(cfg, "/v1/chat/completions", post chat_completions);
    route!(cfg, "/v1/messages", post messages);
    route!(cfg, "/v1/responses", post responses);
    route!(cfg, "/v1/embeddings", post embeddings);
    route!(cfg, "/v1/rerank", post rerank);
    route!(cfg, "/v1/moderations", post moderations);
    route!(cfg, "/v1/images/generations", post images_generations);
    route!(cfg, "/v1/audio/speech", post audio_speech);
    // Multipart media (M4): per-route 32MiB body cap
    // (file parts 25MiB / 8 items named 413 in handler).
    cfg.service(
        web::resource("/v1/audio/transcriptions")
            .app_data(web::PayloadConfig::new(32 * 1024 * 1024))
            .route(web::post().to(audio_transcriptions)),
    );
    cfg.service(
        web::resource("/v1/audio/translations")
            .app_data(web::PayloadConfig::new(32 * 1024 * 1024))
            .route(web::post().to(audio_translations)),
    );
    cfg.service(
        web::resource("/v1/images/edits")
            .app_data(web::PayloadConfig::new(32 * 1024 * 1024))
            .route(web::post().to(images_edits)),
    );
    route!(cfg, "/responses", post responses);
}

fn spa_routes(cfg: &mut web::ServiceConfig) {
    // Dashboard SPA pages + assets (9router-go router.go route
    // set; auth off, so /dashboard is not login-gated here).
    for path in [
        "/",
        "/login",
        "/callback",
        "/oauth/callback",
        "/dashboard",
        "/media",
        "/connections",
        "/add",
        "/combos",
        "/analytics",
        "/terminal",
        "/keys",
        "/settings",
        "/providers",
        "/usage",
        "/quota",
        "/favicon.ico",
        "/favicon.svg",
        "/logo.svg",
        "/icons.svg",
        "/sw.js",
        "/manifest.webmanifest",
        "/manifest.json",
    ] {
        route!(cfg, path, get crate::dashboard::ui::serve);
    }
    for path in [
        "/dashboard/{rest:.*}",
        "/media-providers/{rest:.*}",
        "/assets/{rest:.*}",
        "/providers/{rest:.*}",
        "/icons/{rest:.*}",
    ] {
        route!(cfg, path, get crate::dashboard::ui::serve);
    }
    // Unknown paths: bare 404, the pre-migration shape (this
    // also answers the removed `/bansos-go/*` reads).
    cfg.service(web::resource("/{tail:.*}").route(web::to(not_found)));
}

pub(crate) async fn not_found() -> Response {
    HttpResponse::NotFound().finish()
}

/// Request tracing (the tower-http `TraceLayer` equivalent):
/// routine 2xx/3xx at debug (Harry: INFO 200 spam),
/// slow (>=1s) at info, 4xx warn, 5xx error. Path logged
/// without the query string, so a stream query key
/// (`?key=…`) can never reach the log file or the dashboard
/// console that tails it (Pax 1a-ii blocker; probe-grepped).
/// No CORS layer existed before the migration, so none is
/// added here.
fn request_log_level(status: u16, latency_ms: u64) -> tracing::Level {
    if status >= 500 {
        tracing::Level::ERROR
    } else if status >= 400 {
        tracing::Level::WARN
    } else if latency_ms >= 30_000 {
        tracing::Level::INFO
    } else {
        tracing::Level::DEBUG
    }
}

pub(crate) async fn trace(
    req: actix_web::dev::ServiceRequest,
    next: actix_web::middleware::Next<actix_web::body::BoxBody>,
) -> Result<actix_web::dev::ServiceResponse<actix_web::body::BoxBody>, actix_web::Error> {
    let started = std::time::Instant::now();
    let method = req.method().clone();
    let path = req.path().to_string();
    let response = next.call(req).await?;
    let status = response.status().as_u16();
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match request_log_level(status, latency_ms) {
        tracing::Level::ERROR => {
            tracing::error!(%method, path, status, latency_ms, "request");
        }
        tracing::Level::WARN => {
            tracing::warn!(%method, path, status, latency_ms, "request");
        }
        tracing::Level::INFO => {
            tracing::info!(%method, path, status, latency_ms, "request slow");
        }
        _ => {
            tracing::debug!(%method, path, status, latency_ms, "request");
        }
    }
    Ok(response)
}
