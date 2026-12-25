//! Shared helpers for the crate-root test modules (moved from
//! the former inline `mod tests`).

use super::*;

/// One in-process request through the actix app (fresh
/// state per call, like the pre-migration oneshot tests).
pub(crate) async fn call(
    config: &Config,
    method: &str,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, String) {
    let app = actix_web::test::init_service(
        App::new()
            .app_data(web::Data::new(build_state(config)))
            .configure(routes),
    )
    .await;
    // The harness models the loopback dashboard caller
    // (keys routes are loopback-only pre-login).
    let mut request = actix_web::test::TestRequest::default()
        .method(actix_web::http::Method::from_bytes(method.as_bytes()).expect("method"))
        .uri(uri)
        .peer_addr("127.0.0.1:12345".parse().expect("peer"))
        .insert_header(("host", "127.0.0.1:20128"));
    if let Some(body) = body {
        request = request.set_payload(body.to_string());
    }
    let response = actix_web::test::call_service(&app, request.to_request()).await;
    let status = response.status();
    let bytes = actix_web::test::read_body(response).await;
    (
        status,
        String::from_utf8(bytes.to_vec()).expect("utf8 body"),
    )
}

pub(crate) async fn futures_join<A, B>(
    a: impl std::future::Future<Output = A>,
    b: impl std::future::Future<Output = B>,
) -> (A, B) {
    tokio::join!(a, b)
}

pub(crate) fn reply(
    status: u16,
    content_type: &str,
    body: &str,
    responses_wire: bool,
) -> UpstreamReply {
    UpstreamReply {
        status,
        content_type: Some(content_type.to_string()),
        headers: BTreeMap::new(),
        body: body.as_bytes().to_vec(),
        model_id: "big-pickle".to_string(),
        source: "zen".to_string(),
        responses_wire,
        extra_activity: Vec::new(),
        guardrail_stream_block: false,
    }
}

/// One request against a shared state (sessions/backoff
/// persist across calls), returning status, body and
/// the `Set-Cookie` header if any.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn call_state(
    state: &std::sync::Arc<AppState>,
    method: &str,
    uri: &str,
    body: Option<&str>,
    cookie: Option<&str>,
    extra: &[(&str, &str)],
    peer: &str,
) -> (StatusCode, String, Option<String>) {
    let app = actix_web::test::init_service(
        App::new()
            .app_data(web::Data::new(state.clone()))
            .configure(routes),
    )
    .await;
    let mut request = actix_web::test::TestRequest::default()
        .method(actix_web::http::Method::from_bytes(method.as_bytes()).expect("method"))
        .uri(uri)
        .peer_addr(peer.parse().expect("peer"))
        .insert_header(("host", "127.0.0.1:20128"));
    if let Some(cookie) = cookie {
        request = request.insert_header(("cookie", cookie));
    }
    for (name, value) in extra {
        request = request.insert_header((*name, *value));
    }
    if let Some(body) = body {
        request = request.set_payload(body.to_string());
    }
    let response = actix_web::test::call_service(&app, request.to_request()).await;
    let status = response.status();
    let set_cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = actix_web::test::read_body(response).await;
    (
        status,
        String::from_utf8(bytes.to_vec()).expect("utf8 body"),
        set_cookie,
    )
}

#[allow(clippy::ref_option)] // test helper mirrors call sites
pub(crate) fn cookie_pair(set_cookie: &Option<String>) -> String {
    let raw = set_cookie
        .as_ref()
        .map(String::as_str)
        .expect("set-cookie present");
    assert!(raw.contains("HttpOnly"), "{raw}");
    assert!(raw.contains("SameSite=Lax"), "{raw}");
    assert!(raw.contains("Path=/"), "{raw}");
    raw.split(';').next().expect("pair").to_string()
}
