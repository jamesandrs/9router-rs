//! Activity/usage dashboard reads and the usage SSE stream.

use crate::{
    AppState, HttpResponse, Json, Response, State, Uri, Value, activity, dashboard, header, json,
    keys, now_ms, reply_response, web,
};

// ---------- dashboard usage/models /api reads ----------

/// Query value with presence (`None` when the key is absent,
/// unlike `dashboard::query_get` which answers `""`).
pub(crate) fn query_opt(query: Option<&str>, key: &str) -> Option<String> {
    let query = query?;
    query
        .split('&')
        .any(|pair| {
            !dashboard::query_get(Some(pair), key).is_empty()
                || pair == key
                || pair.starts_with(&format!("{key}="))
        })
        .then(|| dashboard::query_get(Some(query), key))
}

pub(crate) fn activity_snapshot(
    state: &AppState,
    now: i64,
) -> (Vec<activity::Event>, Vec<activity::InFlight>) {
    state.activity.lock().map_or_else(
        |_| (Vec::new(), Vec::new()),
        |mut store| (store.get_all_events(), store.get_in_flight(now)),
    )
}

fn detail_snapshot(state: &AppState) -> Vec<activity::Event> {
    state
        .activity
        .lock()
        .map_or_else(|_| Vec::new(), |store| store.get_detail_events())
}

pub(crate) async fn api_usage_stats(State(state): State, uri: Uri) -> Json<Value> {
    let now = now_ms();
    let (events, in_flight) = activity_snapshot(&state, now);
    let period = dashboard::query_get(uri.query(), "period");
    let views = query_opt(uri.query(), "views");
    Json(crate::dashboard::usage::stats_view(
        &events,
        &in_flight,
        &period,
        views.as_deref(),
        now,
        &activity::Tz::local(),
    ))
}

pub(crate) async fn api_usage_chart(State(state): State, uri: Uri) -> Json<Value> {
    let now = now_ms();
    let (events, _) = activity_snapshot(&state, now);
    let period = dashboard::query_get(uri.query(), "period");
    Json(crate::dashboard::usage::chart_view(
        &events,
        &period,
        now,
        &activity::Tz::local(),
    ))
}

pub(crate) async fn api_usage_dashboard(State(state): State) -> Json<Value> {
    let now = now_ms();
    let (events, _) = activity_snapshot(&state, now);
    Json(crate::dashboard::usage::dashboard_view(
        &events,
        now,
        &activity::Tz::local(),
    ))
}

pub(crate) async fn api_usage_api_keys(State(state): State, uri: Uri) -> Json<Value> {
    let period = dashboard::query_get(uri.query(), "period");
    let (events, _) = activity_snapshot(&state, now_ms());
    let live = state
        .keys
        .lock()
        .ok()
        .and_then(|guard| guard.as_ref().map(keys::KeyStore::live_labels))
        .unwrap_or_default();
    Json(crate::dashboard::usage::usage_api_keys_view(
        &events,
        &live,
        &period,
        now_ms(),
        &activity::Tz::local(),
    ))
}

pub(crate) async fn api_request_details(State(state): State, uri: Uri) -> Json<Value> {
    let now = now_ms();
    // Retained detail rows only: the ledger is never
    // auto-pruned, so listing it kept the total above the
    // maxRequestRecords cap forever.
    let events = detail_snapshot(&state);
    let in_flight = state
        .activity
        .lock()
        .map_or_else(|_| Vec::new(), |mut store| store.get_in_flight(now));
    let limit = query_opt(uri.query(), "limit");
    let offset = query_opt(uri.query(), "offset");
    let period = dashboard::query_get(uri.query(), "period");
    let q = dashboard::query_get(uri.query(), "q");
    let status = dashboard::query_get(uri.query(), "status");
    Json(crate::dashboard::usage::request_details_with_pending(
        &events,
        &in_flight,
        &crate::dashboard::usage::DetailsQuery {
            limit: limit.as_deref(),
            offset: offset.as_deref(),
            period: &period,
            q: &q,
            status: &status,
        },
        now,
        &activity::Tz::local(),
    ))
}

pub(crate) async fn api_request_detail(State(state): State, path: web::Path<String>) -> Response {
    let id = path.into_inner();
    if id.starts_with("pending-") {
        let in_flight = state
            .activity
            .lock()
            .map_or_else(|_| Vec::new(), |mut store| store.get_in_flight(now_ms()));
        if let Some(view) = crate::dashboard::usage::pending_detail_view(&in_flight, &id, now_ms())
        {
            return reply_response(200, Some("application/json"), view.to_string().into_bytes());
        }
    }
    // Detail key is `{timestamp_ms}-{model}`: resolve and
    // load payload stages for that one row only — the
    // list snapshot is payload-free by design.
    let events = id
        .split_once('-')
        .and_then(|(stamp, model)| stamp.parse::<i64>().ok().map(|ts| (ts, model.to_string())))
        .and_then(|(ts, model)| {
            state
                .activity
                .lock()
                .ok()
                .and_then(|store| store.get_detail_event(ts, &model))
        })
        .map_or_else(|| detail_snapshot(&state), |event| vec![event]);
    let (status, view) = crate::dashboard::usage::request_detail_view(&events, &id);
    reply_response(
        status,
        Some("application/json"),
        view.to_string().into_bytes(),
    )
}

/// `OVHcloud` anonymous usage: no quota API exists;
/// bare rate-limit note, never a fabricated balance.
/// `None` = not an OVH connection.
fn ovh_usage_view(state: &AppState, connection_id: &str) -> Option<Value> {
    let is_ovh = state.providers.lock().is_ok_and(|guard| {
        guard.as_ref().is_some_and(|store| {
            store.connections().is_ok_and(|connections| {
                connections.iter().any(|conn| {
                    conn.id == connection_id
                        && store
                            .node(&conn.node_id)
                            .is_ok_and(|node| node.is_some_and(|node| node.prefix == "ovh"))
                })
            })
        })
    });
    is_ovh.then(|| {
        json!({
            "plan": "ovh",
            "provider": "ovh",
            "quotas": {},
            "message": "OVHcloud AI is keyless anonymous with no quota API; \
                the upstream rate limit is the only limit (a 429 parks \
                the connection for its Retry-After). Not zero usage.",
        })
    })
}

pub(crate) async fn api_connection_usage(State(state): State, path: web::Path<String>) -> Response {
    let connection_id = path.into_inner();
    // OAuth connections with a live quota fetcher (Kiro
    // getUsageLimits, Antigravity retrieveUserQuotaSummary)
    // answer the quota-card shape for that exact connection;
    // synthetic lanes and unknown ids keep the Go fallback.
    let (provider, disabled) = state.providers.lock().ok().map_or((None, false), |guard| {
        guard.as_ref().map_or((None, false), |store| {
            let provider = store.oauth_provider(&connection_id).ok().flatten();
            let disabled = store
                .oauth_credentials(&connection_id)
                .ok()
                .flatten()
                .is_some_and(|creds| !creds.active);
            (provider, disabled)
        })
    });
    // Disabled account: no quota dial, no refresh/backfill.
    if disabled {
        let view = crate::dashboard::usage::connection_usage_error_view("connection is disabled");
        return reply_response(200, Some("application/json"), view.to_string().into_bytes());
    }
    let live = match provider.as_deref() {
        Some("kiro") => Some(crate::kiro::usage_for(&state, Some(&connection_id)).await),
        Some("antigravity-cli" | "antigravity") => {
            Some(crate::antigravity::usage_for(&state, Some(&connection_id)).await)
        }
        Some("minimax-code" | "minimax-code-global") => {
            Some(crate::minimax_usage::minimax_usage_for(&state, &connection_id).await)
        }
        Some("qoder" | "qoder-cn" | "qoder-team") => {
            Some(crate::qoder::usage_for(&state, &connection_id).await)
        }
        Some("workbuddy" | "codebuddy-cn" | "codebuddy-intl") => {
            Some(crate::buddy::quota::usage_for(&state, &connection_id).await)
        }
        _ => None,
    };
    if let Some(result) = live {
        let (status, view) = match result {
            Ok(view) => (200, view),
            Err(message) => (
                502,
                crate::dashboard::usage::connection_usage_error_view(&message),
            ),
        };
        return reply_response(
            status,
            Some("application/json"),
            view.to_string().into_bytes(),
        );
    }
    // PKCE connections (claude/codex/xai/gitlab) have no
    // quota fetcher yet, but a usage read is their live
    // caller pre-inference-lanes: refresh when due and
    // backfill email, both best-effort (cooldown/throttle
    // inside keep polls from hammering upstreams) and
    // never failing the usage view.
    if provider.as_deref().is_some_and(crate::oauth::ack_required) {
        let creds = state.providers.lock().ok().and_then(|guard| {
            guard
                .as_ref()
                .and_then(|store| store.oauth_credentials(&connection_id).ok().flatten())
        });
        if let Some(creds) = creds {
            // On refresh failure/cooldown the stored
            // token stands; backfill still tries it.
            let fallback = creds.clone();
            let creds = crate::oauth::ensure_fresh(&state, creds, false)
                .await
                .unwrap_or(fallback);
            let _ = crate::oauth::backfill_email(&state, &creds).await;
        }
    }
    if let Some(view) = ovh_usage_view(&state, &connection_id) {
        return reply_response(200, Some("application/json"), view.to_string().into_bytes());
    }
    let window = match connection_id.as_str() {
        "opencode" | "kilocode" => {
            let lane = if connection_id == "opencode" {
                "zen"
            } else {
                "kilo"
            };
            let burnt_minutes = crate::fresh_stored(&state).warp.burnt_minutes;
            Some(state.warp.quota_window(lane, burnt_minutes).await)
        }
        _ => None,
    };
    let (status, view) =
        crate::dashboard::usage::connection_usage_view_with_window(&connection_id, window.as_ref());
    reply_response(
        status,
        Some("application/json"),
        view.to_string().into_bytes(),
    )
}

pub(crate) async fn api_cache(uri: Uri) -> Json<Value> {
    let period = query_opt(uri.query(), "period");
    let since = query_opt(uri.query(), "since");
    let trend = query_opt(uri.query(), "trendHours");
    Json(crate::dashboard::usage::cache_stats_view(
        period.as_deref(),
        since.as_deref(),
        trend.as_deref(),
        now_ms(),
        &activity::Tz::local(),
    ))
}

pub(crate) async fn api_cache_entries(uri: Uri) -> Json<Value> {
    let page = query_opt(uri.query(), "page");
    let limit = query_opt(uri.query(), "limit");
    Json(crate::dashboard::usage::cache_entries_view(
        page.as_deref(),
        limit.as_deref(),
    ))
}

pub(crate) async fn api_compression(State(state): State, uri: Uri) -> Json<Value> {
    let period = query_opt(uri.query(), "period");
    let since = query_opt(uri.query(), "since");
    let (events, _) = activity_snapshot(&state, now_ms());
    Json(crate::dashboard::usage::compression_analytics_view(
        &events,
        period.as_deref(),
        since.as_deref(),
        now_ms(),
        &activity::Tz::local(),
    ))
}

/// Minimal SSE body stream over an mpsc channel (no extra
/// stream combinator dependency beyond futures-core traits).
pub(crate) struct SseStream {
    pub(crate) rx: tokio::sync::mpsc::Receiver<Result<web::Bytes, std::convert::Infallible>>,
}

impl futures_core::Stream for SseStream {
    type Item = Result<web::Bytes, std::convert::Infallible>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

pub(crate) fn sse_response(
    rx: tokio::sync::mpsc::Receiver<Result<web::Bytes, std::convert::Infallible>>,
) -> Response {
    HttpResponse::Ok()
        .content_type("text/event-stream")
        .insert_header((header::CACHE_CONTROL, "no-cache, no-transform"))
        .insert_header((header::CONNECTION, "keep-alive"))
        .insert_header(("x-accel-buffering", "no"))
        .streaming(SseStream { rx })
}

pub(crate) async fn api_usage_stream(State(state): State) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel(16);
    tokio::spawn(async move {
        let mut last = String::new();
        let mut ticks: u64 = 0;
        loop {
            let now = now_ms();
            let (events, in_flight) = activity_snapshot(&state, now);
            let payload =
                crate::dashboard::usage::stream_payload(&events, &in_flight, now).to_string();
            let frame = if payload != last {
                last = payload.clone();
                Some(format!("data: {payload}\n\n"))
            } else if ticks.is_multiple_of(25) && ticks > 0 {
                Some(": ping\n\n".to_string())
            } else {
                None
            };
            if let Some(frame) = frame
                && tx.send(Ok(web::Bytes::from(frame))).await.is_err()
            {
                return;
            }
            ticks += 1;
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    });
    sse_response(rx)
}

pub(crate) async fn api_minimax_checkins(State(state): State) -> Json<Value> {
    Json(crate::checkin::ledger_view(&state.data_dir, "minimax"))
}

pub(crate) async fn api_qoder_checkins(State(state): State) -> Json<Value> {
    Json(crate::checkin::ledger_view(&state.data_dir, "qoder"))
}

pub(crate) async fn api_minimax_checkin_now(
    State(state): State,
    path: web::Path<String>,
) -> Response {
    checkin_now(&state, &path, &crate::checkin::MINIMAX_PROVIDERS).await
}

pub(crate) async fn api_qoder_checkin_now(
    State(state): State,
    path: web::Path<String>,
) -> Response {
    checkin_now(&state, &path, &crate::checkin::QODER_PROVIDERS).await
}

async fn checkin_now(
    state: &std::sync::Arc<crate::state::AppState>,
    id: &str,
    providers: &[&str],
) -> Response {
    let Some(creds) = crate::checkin::account_by_id(state, id) else {
        return crate::reply_response(
            404,
            Some("application/json"),
            br#"{"error":"connection not found"}"#.to_vec(),
        );
    };
    if !providers.contains(&creds.provider.as_str()) {
        return crate::reply_response(
            400,
            Some("application/json"),
            br#"{"error":"not a check-in provider connection"}"#.to_vec(),
        );
    }
    if !creds.active {
        return crate::reply_response(
            400,
            Some("application/json"),
            br#"{"error":"connection is disabled"}"#.to_vec(),
        );
    }
    let entry = if providers == crate::checkin::MINIMAX_PROVIDERS {
        if creds.auth_type != "oauth" {
            return crate::reply_response(400, Some("application/json"),
                br#"{"error":"check-in needs an OAuth sign-in; a desktop lease has no stored token"}"#.to_vec());
        }
        crate::checkin::check_minimax(state, &creds).await
    } else {
        crate::checkin::check_qoder(state, &creds).await
    };
    crate::reply_response(
        200,
        Some("application/json"),
        entry.to_string().into_bytes(),
    )
}
