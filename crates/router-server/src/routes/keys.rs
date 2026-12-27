//! API-key dashboard routes.

use crate::{
    AppState, HttpRequest, Json, Response, State, Uri, Value, csrf_ok_for, dashboard, fresh_raw,
    has_valid_session, json, keys, now_ms, reply_response, web,
};

pub(crate) fn run_keys(
    req: &HttpRequest,
    state: &AppState,
    op: &str,
    id: &str,
    body: &str,
) -> Response {
    // Keys guard (1a-i loopback guard, augmented 1a-iii —
    // the peer check is not silently dropped): loopback
    // peer + loopback Host + same-origin evidence, OR a
    // valid dashboard session with same-origin evidence
    // (the LAN dashboard case). A client key never counts.
    let header = |name: &str| req.headers().get(name).and_then(|v| v.to_str().ok());
    if let Err(outcome) = keys::guard(
        req.peer_addr().map(|a| a.ip()),
        header("host"),
        header("origin"),
        header("referer"),
        header("sec-fetch-site"),
    ) && !(has_valid_session(state, req) && csrf_ok_for(req))
    {
        return reply_response(
            outcome.status,
            Some("application/json"),
            outcome.body.to_string().into_bytes(),
        );
    }
    let usage = |key_id: &str, since_ms: i64, after_id: i64, reset_at_ms: i64| {
        state.activity.lock().map_or((0, 0), |store| {
            store.usage_for_key_after(key_id, since_ms, after_id, reset_at_ms)
        })
    };
    let activity_head = || {
        state
            .activity
            .lock()
            .map_or(0, |store| store.max_event_id())
    };
    let now = now_ms();
    let mut outcome = match state.keys.lock() {
        Ok(mut guard) => match guard.as_mut() {
            Some(store) => keys::apply_op_with_usage(
                store,
                op,
                id,
                body,
                keys::OpNow {
                    rfc3339: &keys::rfc3339_utc(now),
                    ms: now,
                },
                &keys::mint,
                &keys::UsageSeams {
                    usage: &usage,
                    activity_head: &activity_head,
                },
            ),
            None => keys::store_unavailable(state.keys_error.as_deref()),
        },
        Err(_) => keys::store_unavailable(Some("keys store lock poisoned")),
    };
    // Runtime bind-matrix warning: deleting/toggling away
    // the last active key while bound non-loopback means a
    // restart will refuse the bind.
    if !keys::is_loopback(state.bind_ip)
        && matches!(op, "delete" | "bulk_delete" | "toggle")
        && outcome.status == 200
    {
        let active = state.keys.lock().ok().and_then(|guard| {
            guard
                .as_ref()
                .and_then(|store| store.counts().ok().map(|(_, active)| active))
        });
        if active == Some(0) {
            let note =
                "restart will refuse the non-loopback bind until an active client key exists";
            match outcome.body.get("warning").and_then(Value::as_str) {
                Some(existing) => {
                    outcome.body["warning"] = json!(format!("{existing}; {note}"));
                }
                None => {
                    outcome.body["warning"] = json!(note);
                }
            }
            tracing::warn!(
                "last active client key gone on a non-loopback bind; restart will refuse"
            );
        }
    }
    reply_response(
        outcome.status,
        Some("application/json"),
        outcome.body.to_string().into_bytes(),
    )
}

pub(crate) async fn api_keys(req: HttpRequest, State(state): State) -> Response {
    run_keys(&req, &state, "list", "", "")
}

pub(crate) async fn api_keys_create(
    req: HttpRequest,
    State(state): State,
    body: String,
) -> Response {
    run_keys(&req, &state, "create", "", &body)
}

pub(crate) async fn api_keys_bulk_delete(
    req: HttpRequest,
    State(state): State,
    body: String,
) -> Response {
    run_keys(&req, &state, "bulk_delete", "", &body)
}

pub(crate) async fn api_keys_import(
    req: HttpRequest,
    State(state): State,
    body: String,
) -> Response {
    run_keys(&req, &state, "import", "", &body)
}

pub(crate) async fn api_keys_delete(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
) -> Response {
    run_keys(
        &req,
        &state,
        "delete",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        "",
    )
}

pub(crate) async fn api_keys_update(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    run_keys(
        &req,
        &state,
        "update",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        &body,
    )
}

pub(crate) async fn api_keys_toggle(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    run_keys(
        &req,
        &state,
        "toggle",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        &body,
    )
}

pub(crate) async fn api_keys_rotate(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
) -> Response {
    run_keys(
        &req,
        &state,
        "rotate",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        "",
    )
}

pub(crate) async fn api_keys_reset_quota(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
) -> Response {
    run_keys(
        &req,
        &state,
        "reset_quota",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        "",
    )
}

pub(crate) async fn api_keys_models(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
) -> Response {
    run_keys(
        &req,
        &state,
        "models_get",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        "",
    )
}

pub(crate) async fn api_keys_models_put(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    run_keys(
        &req,
        &state,
        "models_put",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        &body,
    )
}

pub(crate) async fn api_keys_budget(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
) -> Response {
    run_keys(
        &req,
        &state,
        "budget",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        "",
    )
}

pub(crate) async fn api_plans_list(req: HttpRequest, State(state): State) -> Response {
    run_keys(&req, &state, "plans_list", "", "")
}

pub(crate) async fn api_plans_create(
    req: HttpRequest,
    State(state): State,
    body: String,
) -> Response {
    run_keys(&req, &state, "plans_create", "", &body)
}

pub(crate) async fn api_plans_get(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
) -> Response {
    run_keys(
        &req,
        &state,
        "plans_get",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        "",
    )
}

pub(crate) async fn api_plans_update(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
    body: String,
) -> Response {
    run_keys(
        &req,
        &state,
        "plans_update",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        &body,
    )
}

pub(crate) async fn api_plans_delete(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
) -> Response {
    run_keys(
        &req,
        &state,
        "plans_delete",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        "",
    )
}

pub(crate) async fn api_plans_keys(
    req: HttpRequest,
    State(state): State,
    path: web::Path<String>,
) -> Response {
    run_keys(
        &req,
        &state,
        "plans_keys",
        &crate::dashboard::stub::unescape_segment(&path.into_inner()),
        "",
    )
}

pub(crate) async fn api_templates_list(req: HttpRequest, State(state): State) -> Response {
    run_keys(&req, &state, "templates_list", "", "")
}

pub(crate) async fn api_templates_create(
    req: HttpRequest,
    State(state): State,
    body: String,
) -> Response {
    run_keys(&req, &state, "templates_create", "", &body)
}

pub(crate) async fn api_templates_preview(
    req: HttpRequest,
    State(state): State,
    body: String,
) -> Response {
    run_keys(&req, &state, "templates_preview", "", &body)
}

pub(crate) async fn api_notifications(State(state): State, uri: Uri) -> Response {
    let unread_only = matches!(
        dashboard::query_get(uri.query(), "unread").as_str(),
        "1" | "true"
    );
    let body = crate::dashboard::stub::notifications_view(&fresh_raw(&state), unread_only);
    reply_response(200, Some("application/json"), body.to_string().into_bytes())
}

pub(crate) async fn api_version() -> Json<Value> {
    Json(crate::dashboard::api::version_view(
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        now_ms(),
    ))
}

// `/api/health` is the same 9router-go healthH as `/health`
// (registered above); no separate handler.
