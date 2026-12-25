//! Activity/usage dashboard reads and the usage SSE stream.

use crate::{
    AppState, HttpResponse, Json, Response, State, Uri, Value, activity, dashboard, header, keys,
    now_ms, reply_response, web,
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

pub(crate) async fn api_usage_stats(State(state): State, uri: Uri) -> Json<Value> {
    let now = now_ms();
    let (events, in_flight) = activity_snapshot(&state, now);
    let period = dashboard::query_get(uri.query(), "period");
    let views = query_opt(uri.query(), "views");
    Json(crate::dashboard::usage::usage_stats_view(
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
    Json(crate::dashboard::usage::usage_chart_view(
        &events,
        &period,
        now,
        &activity::Tz::local(),
    ))
}

pub(crate) async fn api_usage_dashboard(State(state): State) -> Json<Value> {
    let now = now_ms();
    let (events, _) = activity_snapshot(&state, now);
    Json(crate::dashboard::usage::usage_dashboard_view(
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
    let (events, _) = activity_snapshot(&state, now);
    let limit = query_opt(uri.query(), "limit");
    let offset = query_opt(uri.query(), "offset");
    let period = dashboard::query_get(uri.query(), "period");
    Json(crate::dashboard::usage::request_details_view(
        &events,
        limit.as_deref(),
        offset.as_deref(),
        &period,
        now,
        &activity::Tz::local(),
    ))
}

pub(crate) async fn api_request_detail(State(state): State, path: web::Path<String>) -> Response {
    let id = path.into_inner();
    let (events, _) = activity_snapshot(&state, now_ms());
    let (status, view) = crate::dashboard::usage::request_detail_view(&events, &id);
    reply_response(
        status,
        Some("application/json"),
        view.to_string().into_bytes(),
    )
}

pub(crate) async fn api_connection_usage(path: web::Path<String>) -> Response {
    let connection_id = path.into_inner();
    let (status, view) = crate::dashboard::usage::connection_usage_view(&connection_id);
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
                crate::dashboard::usage::usage_stream_payload(&events, &in_flight, now).to_string();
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
