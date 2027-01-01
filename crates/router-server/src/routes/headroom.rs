//! Headroom dashboard routes (built-in + external).
//!
//! `GET /api/headroom/status` reports the Go status
//! shape honestly: the built-in engine compresses large
//! tool results in-process; external probes the
//! configured proxy (`/health`, SSRF-guarded), no
//! process detection. `installed`/`running` are false
//! while headroom is disabled — a disabled saver is not
//! running, whatever engine is selected.
//! `GET /api/headroom/proxy/{rest}` reverse-proxies the
//! external dashboard (GET only, no caller credentials
//! forwarded, dashboard fetch paths rewritten back
//! through the proxy like Go). Start/stop/restart and
//! extras are named 501 gaps: 9router-rs never manages
//! the proxy process. All routes are dashboard-gated by
//! the table-wide gate like every `/api/*` route.

use crate::tokensaver::headroom::{
    BUILTIN_GAP, Config, Engine, PROCESS_GAP, is_loopback_url, probe_running, proxy_get,
};
use crate::{HttpRequest, HttpResponse, Json, Response, State, fresh_raw, json, reply_response};

fn config(state: &crate::AppState) -> Config {
    Config::from_raw(&fresh_raw(state))
}

/// `GET /api/headroom/status` (Go `HandleHeadroomStatus`
/// shape, built-in + external honesty).
pub(crate) async fn api_headroom_status(State(state): State) -> Response {
    let cfg = config(&state);
    let builtin = cfg.engine == Engine::Builtin;
    let running = cfg.enabled && (builtin || probe_running(&cfg).await);
    let body = json!({
        "installed": cfg.enabled && builtin,
        "running": running,
        "python": null,
        "localUrl": is_loopback_url(&cfg.url),
        "canStart": false,
        "managedPid": null,
        "path": null,
        "version": null,
        "extras": {"code": false, "ml": false},
        "url": cfg.url,
        "engine": cfg.engine.as_str(),
        "enabled": cfg.enabled,
    });
    Json(body).into_response()
}

fn gap(message: &str) -> Response {
    reply_response(
        501,
        Some("application/json"),
        json!({"error": message, "code": "NOT_IMPLEMENTED"})
            .to_string()
            .into_bytes(),
    )
}

/// Start/stop/restart/extras: named 501 (no process
/// management in 9router-rs).
pub(crate) async fn api_headroom_gap() -> Response {
    gap(PROCESS_GAP)
}

/// `GET /api/headroom/proxy/{rest}`: external dashboard
/// reverse proxy. Built-in engine has no dashboard to
/// proxy — named 501 instead of a dead link.
pub(crate) async fn api_headroom_proxy(req: HttpRequest, State(state): State) -> Response {
    let cfg = config(&state);
    if cfg.engine == Engine::Builtin {
        return gap(BUILTIN_GAP);
    }
    let suffix = req
        .path()
        .strip_prefix("/api/headroom/proxy")
        .unwrap_or("")
        .trim_start_matches('/');
    let suffix = if suffix.is_empty() {
        "dashboard"
    } else {
        suffix
    };
    match proxy_get(&cfg, suffix, Some(req.query_string())).await {
        Ok(reply) => {
            let mut body = reply.body;
            if suffix == "dashboard"
                && reply
                    .content_type
                    .as_deref()
                    .is_some_and(|ct| ct.contains("text/html"))
            {
                body = rewrite_dashboard_html(&String::from_utf8_lossy(&body)).into_bytes();
            }
            let mut builder = HttpResponse::build(
                actix_web::http::StatusCode::from_u16(reply.status)
                    .unwrap_or(actix_web::http::StatusCode::BAD_GATEWAY),
            );
            if let Some(content_type) = &reply.content_type {
                builder.insert_header(("content-type", content_type.as_str()));
            }
            if let Some(location) = &reply.location {
                builder.insert_header(("location", location.as_str()));
            }
            builder.body(body)
        }
        Err(cause) => reply_response(
            502,
            Some("application/json"),
            json!({"error": cause}).to_string().into_bytes(),
        ),
    }
}

/// Go `RewriteDashboardHTML`: dashboard fetches route
/// back through this proxy instead of the proxy origin.
fn rewrite_dashboard_html(html: &str) -> String {
    let mut out = html.to_string();
    for path in [
        "/stats-history",
        "/transformations/feed",
        "/stats",
        "/health",
    ] {
        out = out
            .replace(
                &format!("fetch('{path}"),
                &format!("fetch('/api/headroom/proxy{path}"),
            )
            .replace(
                &format!("fetch(\"{path}"),
                &format!("fetch(\"/api/headroom/proxy{path}"),
            );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashboard_rewrite() {
        let html = "fetch('/stats');fetch(\"/health\");fetch('/other')";
        let out = rewrite_dashboard_html(html);
        assert!(out.contains("fetch('/api/headroom/proxy/stats')"), "{out}");
        assert!(
            out.contains("fetch(\"/api/headroom/proxy/health\")"),
            "{out}"
        );
        assert!(out.contains("fetch('/other')"), "{out}");
    }
}
