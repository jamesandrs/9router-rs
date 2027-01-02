//! Warp Zen+Kilo 429 smart-rotation E2E: real router
//! serve path (actix app) against a loopback stub
//! upstream, scripted egress generations whose SOCKS
//! ports are in-process SOCKS5 stubs tagging the egress
//! index per dial. One client request per case (sticky
//! cases repeat the same request); hops/legs counted
//! inside it. Zen 10 + Kilo 10, plus cross-lane and
//! bench-promotion cases outside the 20.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use crate::tests::support::{TestCall, call_state};
use crate::*;

const LO: &str = "127.0.0.1:12345";
const OK: &str = r#"{"id":"c1","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#;
const SSE_OK: &str = "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"streamed\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}}\n\ndata: [DONE]\n\n";
const SSE_ERROR: &str = "data: {\"error\":{\"message\":\"boom-frame\"}}\n\n";

fn ip(n: u16) -> String {
    format!("2a09:bac5:{n:x}:{n:x}::1")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Lane {
    Zen,
    Kilo,
}

impl Lane {
    fn model(self) -> &'static str {
        match self {
            Lane::Zen => "big-pickle",
            Lane::Kilo => "kc/kilo-auto/free",
        }
    }
    fn identity_header(self) -> &'static str {
        match self {
            Lane::Zen => "x-opencode-session",
            Lane::Kilo => "x-kilocode-taskid",
        }
    }
}

#[derive(Clone)]
enum Egress {
    Live(String),
    Dead(String),
}

impl Egress {
    fn ip(&self) -> String {
        match self {
            Egress::Live(ip) | Egress::Dead(ip) => ip.clone(),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Opts {
    proactive: bool,
    disable_fallback: bool,
    max_hops: i64,
}

type Shared<T> = Arc<Mutex<T>>;

/// Loopback stub upstream: queued responses, raw
/// requests recorded in dial order.
fn stub_upstream(
    responses: Vec<(u16, &'static str, String)>,
) -> (std::net::SocketAddr, Shared<Vec<String>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("upstream bind");
    let addr = listener.local_addr().expect("upstream addr");
    let queue: Shared<VecDeque<(u16, &'static str, String)>> =
        Arc::new(Mutex::new(responses.into()));
    let requests: Shared<Vec<String>> = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let queue = queue.clone();
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut raw = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            raw.extend_from_slice(&buf[..n]);
                            let text = String::from_utf8_lossy(&raw);
                            if let Some(split) = text.find("\r\n\r\n") {
                                let length: usize = text[..split]
                                    .lines()
                                    .find_map(|line| {
                                        line.to_ascii_lowercase()
                                            .strip_prefix("content-length:")
                                            .and_then(|v| v.trim().parse().ok())
                                    })
                                    .unwrap_or(0);
                                if raw.len() >= split + 4 + length {
                                    break;
                                }
                            }
                        }
                    }
                }
                seen.lock()
                    .expect("requests lock")
                    .push(String::from_utf8_lossy(&raw).into_owned());
                let (status, content_type, body) = queue
                    .lock()
                    .expect("queue lock")
                    .pop_front()
                    .unwrap_or((599, "application/json", "{\"error\":\"extra dial\"}".into()));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.flush();
            });
        }
    });
    (addr, requests)
}

/// SOCKS5 stub for one egress index: tags the dial,
/// forwards raw TCP to the stub upstream.
fn stub_socks(index: usize, upstream: std::net::SocketAddr, dials: Shared<Vec<usize>>) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("socks bind");
    let port = listener.local_addr().expect("socks addr").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut client) = stream else { return };
            let dials = dials.clone();
            std::thread::spawn(move || {
                let mut head = [0u8; 2];
                if client.read_exact(&mut head).is_err() {
                    return;
                }
                let mut methods = vec![0u8; usize::from(head[1])];
                if client.read_exact(&mut methods).is_err() || client.write_all(&[5, 0]).is_err() {
                    return;
                }
                let mut req = [0u8; 4];
                if client.read_exact(&mut req).is_err() {
                    return;
                }
                let addr_len = match req[3] {
                    1 => 4,
                    4 => 16,
                    3 => {
                        let mut len = [0u8; 1];
                        if client.read_exact(&mut len).is_err() {
                            return;
                        }
                        usize::from(len[0])
                    }
                    _ => return,
                };
                let mut rest = vec![0u8; addr_len + 2];
                if client.read_exact(&mut rest).is_err() {
                    return;
                }
                dials.lock().expect("dials lock").push(index);
                let Ok(mut server) = std::net::TcpStream::connect(upstream) else {
                    return;
                };
                if client.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).is_err() {
                    return;
                }
                let mut client_read = client.try_clone().expect("clone client");
                let mut server_write = server.try_clone().expect("clone server");
                let pump = std::thread::spawn(move || {
                    let _ = std::io::copy(&mut client_read, &mut server_write);
                    let _ = server_write.shutdown(std::net::Shutdown::Write);
                });
                let _ = std::io::copy(&mut server, &mut client);
                let _ = client.shutdown(std::net::Shutdown::Write);
                let _ = pump.join();
            });
        }
    });
    port
}

fn dead_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("dead bind");
    listener.local_addr().expect("dead addr").port()
}

struct Harness {
    dir: std::path::PathBuf,
    state: Arc<AppState>,
    dials: Shared<Vec<usize>>,
    requests: Shared<Vec<String>>,
    _guard: tokio::sync::MutexGuard<'static, ()>,
}

async fn setup(
    tag: &str,
    responses: Vec<(u16, &'static str, String)>,
    egresses: Vec<Egress>,
    spares: Vec<Egress>,
    opts: Opts,
) -> Harness {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    let guard = LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    let (upstream, requests) = stub_upstream(responses);
    let dials: Shared<Vec<usize>> = Arc::new(Mutex::new(Vec::new()));
    let mut index = 0usize;
    let mut queue = Vec::new();
    for egress in &egresses {
        let port = match egress {
            Egress::Live(_) => stub_socks(index, upstream, dials.clone()),
            Egress::Dead(_) => dead_port(),
        };
        queue.push((port, egress.ip()));
        index += 1;
    }
    let mut spare_queue = Vec::new();
    for egress in &spares {
        let port = match egress {
            Egress::Live(_) => stub_socks(index, upstream, dials.clone()),
            Egress::Dead(_) => dead_port(),
        };
        spare_queue.push((port, egress.ip()));
        index += 1;
    }
    let dir = std::env::temp_dir().join(format!(
        "warp-rotation-{tag}-{}-{}",
        std::process::id(),
        now_ms()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let max_hops = if opts.max_hops == 0 {
        60
    } else {
        opts.max_hops
    };
    let config_json = format!(
        r#"{{"disableFallback":{},"warp":{{"enabled":true,"proactive":{},"reactive":true,"lanes":["zen","kilo"],"maxHops":{max_hops},"proactiveTurns":1,"proactiveMinutes":10080,"minRotateSeconds":0,"spareCount":0,"poolSize":2,"sampleAttempts":8}}}}"#,
        opts.disable_fallback, opts.proactive
    );
    std::fs::write(dir.join("config.json"), &config_json).expect("config");
    let config = Config {
        data_dir: dir.clone(),
        vault: router_core::vault::Vault::new([7u8; 32]),
        ..Config::default()
    };
    let mut state = build_state(&config);
    {
        let inner = Arc::get_mut(&mut state).expect("unique state");
        inner.warp = crate::warp::supervisor::Supervisor::scripted(&dir, queue, spare_queue);
    }
    // Kilo has no static fallback catalog: seed the
    // synced lane like a completed models sync.
    state
        .model_sync
        .lock()
        .expect("sync lock")
        .providers
        .entry("kilocode".to_string())
        .or_default()
        .apply_success(
            vec![ModelDef {
                id: "kilo-auto/free".to_string(),
                name: "kilo-auto/free".to_string(),
                source: "kilo".to_string(),
                ..ModelDef::default()
            }],
            now_ms(),
        );
    if opts.disable_fallback {
        let mut stored = state.stored.lock().expect("stored lock");
        stored
            .raw
            .get_or_insert_with(Default::default)
            .insert("disableFallback".to_string(), b"true".to_vec());
    }
    crate::forward::send::set_test_upstream_override(
        &format!("http://{upstream}/v1"),
        &format!("http://{upstream}/v1/chat/completions"),
    );
    Harness {
        dir,
        state,
        dials,
        requests,
        _guard: guard,
    }
}

impl Harness {
    async fn request(&self, lane: Lane, stream: bool) -> (StatusCode, String) {
        let body = format!(
            r#"{{"model":"{}","stream":{stream},"messages":[{{"role":"user","content":"hi"}}]}}"#,
            lane.model()
        );
        let (status, text, _) = call_state(
            &self.state,
            TestCall::new("POST", "/v1/chat/completions", Some(&body), None, &[], LO),
        )
        .await;
        (status, text)
    }

    fn dials(&self) -> Vec<usize> {
        self.dials.lock().expect("dials lock").clone()
    }

    fn identities(&self, lane: Lane) -> Vec<String> {
        let header = lane.identity_header();
        self.requests
            .lock()
            .expect("requests lock")
            .iter()
            .map(|raw| {
                raw.lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.trim()
                            .eq_ignore_ascii_case(header)
                            .then(|| value.trim().to_string())
                    })
                    .unwrap_or_default()
            })
            .collect()
    }

    fn request_count(&self) -> usize {
        self.requests.lock().expect("requests lock").len()
    }

    async fn legs(&self) -> usize {
        // Live-stream activity lands on producer
        // completion; poll bounded.
        for _ in 0..50 {
            let legs = self
                .state
                .activity
                .lock()
                .expect("activity lock")
                .get_detail_events()
                .iter()
                .filter(|event| event.leg)
                .count();
            if legs > 0 {
                return legs;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        0
    }

    fn finish(self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn ok() -> (u16, &'static str, String) {
    (200, "application/json", OK.to_string())
}
fn quota(n: usize) -> (u16, &'static str, String) {
    (
        429,
        "application/json",
        format!(r#"{{"error":{{"message":"free limit reached quota-{n}"}}}}"#),
    )
}
fn live(n: u16) -> Egress {
    Egress::Live(ip(n))
}

async fn case_sticky(lane: Lane) {
    let h = setup(
        "sticky",
        vec![ok(), ok(), ok()],
        vec![live(1), live(2)],
        vec![],
        Opts {
            proactive: true,
            ..Opts::default()
        },
    )
    .await;
    for _ in 0..3 {
        let (status, text) = h.request(lane, false).await;
        assert_eq!(status, StatusCode::OK, "{lane:?} {text}");
        assert!(text.contains("hello"), "{text}");
    }
    assert_eq!(
        h.dials(),
        [0, 0, 0],
        "{lane:?} proven-200 sticky, no proactive abandon"
    );
    let ids = h.identities(lane);
    assert!(
        ids.iter().all(|id| !id.is_empty() && *id == ids[0]),
        "{lane:?} identity sticky {ids:?}"
    );
    h.finish();
}

async fn case_rotate(lane: Lane, first: (u16, &'static str, String), expect_status: u16) {
    let h = setup(
        "rotate",
        vec![first, ok()],
        vec![live(1), live(2)],
        vec![],
        Opts::default(),
    )
    .await;
    let (status, text) = h.request(lane, false).await;
    assert_eq!(status.as_u16(), expect_status, "{lane:?} {text}");
    assert!(text.contains("hello"), "{lane:?} {text}");
    assert_eq!(h.dials(), [0, 1], "{lane:?} rotated in-request");
    assert_eq!(h.request_count(), 2);
    let ids = h.identities(lane);
    assert_eq!(ids.len(), 2);
    assert!(
        !ids[0].is_empty() && ids[0] != ids[1],
        "{lane:?} identity rotates per hop {ids:?}"
    );
    assert!(h.legs().await >= 1, "{lane:?} hop leg in Request Logs");
    h.finish();
}

async fn case_connect(lane: Lane) {
    let h = setup(
        "connect",
        vec![quota(1), ok()],
        vec![live(1), Egress::Dead(ip(2)), live(3)],
        vec![],
        Opts::default(),
    )
    .await;
    let (status, text) = h.request(lane, false).await;
    assert_eq!(status, StatusCode::OK, "{lane:?} {text}");
    assert_eq!(
        h.dials(),
        [0, 2],
        "{lane:?} dead egress rebuilt+rotated, never 502 mid-rotation"
    );
    assert!(h.legs().await >= 2, "{lane:?} both failed legs logged");
    h.finish();
}

async fn case_repeated_429(lane: Lane) {
    let h = setup(
        "repeated",
        vec![quota(1), quota(2), quota(3), ok()],
        vec![live(1), live(2), live(3), live(4)],
        vec![],
        Opts::default(),
    )
    .await;
    let (status, text) = h.request(lane, false).await;
    assert_eq!(status, StatusCode::OK, "{lane:?} {text}");
    assert_eq!(
        h.dials(),
        [0, 1, 2, 3],
        "{lane:?} repeated hops eventual 200"
    );
    let ids = h.identities(lane);
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 4, "{lane:?} identity per hop {ids:?}");
    h.finish();
}

async fn case_budget(lane: Lane) {
    let h = setup(
        "budget",
        vec![quota(1), quota(2), quota(3), quota(4), quota(5)],
        vec![live(1), live(2), live(3), live(4), live(5)],
        vec![],
        Opts {
            max_hops: 4,
            ..Opts::default()
        },
    )
    .await;
    let (status, text) = h.request(lane, false).await;
    assert_eq!(
        status.as_u16(),
        429,
        "{lane:?} verbatim 429 not 502: {text}"
    );
    assert!(
        text.contains("quota-5"),
        "{lane:?} last verdict verbatim {text}"
    );
    assert_eq!(
        h.dials(),
        [0, 1, 2, 3, 4],
        "{lane:?} bounded hops, no infinite loop"
    );
    h.finish();
}

async fn case_burnt_not_reused(lane: Lane) {
    let same64 = |host: u16| Egress::Live(format!("2a09:bac5:1:1::{host:x}"));
    let h = setup(
        "burnt",
        vec![quota(1), ok()],
        vec![live(1), same64(0x99), same64(0x98), same64(0x97), live(2)],
        vec![],
        Opts::default(),
    )
    .await;
    let (status, text) = h.request(lane, false).await;
    assert_eq!(status, StatusCode::OK, "{lane:?} {text}");
    assert_eq!(h.dials(), [0, 4], "{lane:?} burnt /64 never redialed");
    let ids = h.identities(lane);
    assert!(ids[0] != ids[1], "{lane:?} identity rotates {ids:?}");
    h.finish();
}

async fn case_streaming(lane: Lane) {
    let h = setup(
        "streaming",
        vec![
            (200, "text/event-stream", SSE_ERROR.to_string()),
            (200, "text/event-stream", SSE_OK.to_string()),
        ],
        vec![live(1), live(2)],
        vec![],
        Opts::default(),
    )
    .await;
    let (status, text) = h.request(lane, true).await;
    assert_eq!(status, StatusCode::OK, "{lane:?} {text}");
    assert!(
        text.contains("streamed"),
        "{lane:?} stream completes {text}"
    );
    assert!(text.contains("[DONE]"), "{lane:?} {text}");
    assert!(
        !text.contains("boom-frame"),
        "{lane:?} no error frame to client {text}"
    );
    assert_eq!(h.dials(), [0, 1], "{lane:?} rotation before first byte");
    assert!(h.legs().await >= 1, "{lane:?} streaming hop leg logged");
    h.finish();
}

async fn case_disable_fallback(lane: Lane) {
    let h = setup(
        "disable",
        vec![ok(), quota(1), ok()],
        vec![live(1), live(2)],
        vec![],
        Opts {
            proactive: true,
            disable_fallback: true,
            ..Opts::default()
        },
    )
    .await;
    let (status, text) = h.request(lane, false).await;
    assert_eq!(status, StatusCode::OK, "{lane:?} {text}");
    let (status, text) = h.request(lane, false).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{lane:?} intra-lane rotation {text}"
    );
    assert_eq!(h.dials(), [0, 0, 1], "{lane:?} no proactive, reactive only");
    // No cross-provider: every upstream dial is the
    // same lane model.
    let requests = h.requests.lock().expect("requests lock").clone();
    assert!(
        requests
            .iter()
            .all(|raw| raw.contains(lane.model().trim_start_matches("kc/"))),
        "{lane:?} same model every dial {requests:?}"
    );
    h.finish();
}

#[tokio::test]
async fn zen_01_sticky_proven_200() {
    case_sticky(Lane::Zen).await;
}

#[tokio::test]
async fn zen_02_429_rotate_200() {
    case_rotate(Lane::Zen, quota(1), 200).await;
}

#[tokio::test]
async fn zen_03_403_rotate_200() {
    case_rotate(
        Lane::Zen,
        (
            403,
            "application/json",
            r#"{"error":{"message":"forbidden"}}"#.to_string(),
        ),
        200,
    )
    .await;
}

#[tokio::test]
async fn zen_04_5xx_rotate_200() {
    case_rotate(
        Lane::Zen,
        (
            503,
            "application/json",
            r#"{"error":{"message":"upstream error"}}"#.to_string(),
        ),
        200,
    )
    .await;
}

#[tokio::test]
async fn zen_05_connect_rebuild_rotate_200() {
    case_connect(Lane::Zen).await;
}

#[tokio::test]
async fn zen_06_repeated_429_eventual_200() {
    case_repeated_429(Lane::Zen).await;
}

#[tokio::test]
async fn zen_07_budget_verbatim_429() {
    case_budget(Lane::Zen).await;
}

#[tokio::test]
async fn zen_08_burnt_not_reused_identity_rotates() {
    case_burnt_not_reused(Lane::Zen).await;
}

#[tokio::test]
async fn zen_09_streaming_rotate_before_first_byte() {
    case_streaming(Lane::Zen).await;
}

#[tokio::test]
async fn zen_10_disable_fallback_intra_lane() {
    case_disable_fallback(Lane::Zen).await;
}

#[tokio::test]
async fn kilo_01_sticky_proven_200() {
    case_sticky(Lane::Kilo).await;
}

#[tokio::test]
async fn kilo_02_429_rotate_200() {
    case_rotate(Lane::Kilo, quota(1), 200).await;
}

#[tokio::test]
async fn kilo_03_403_rotate_200() {
    case_rotate(
        Lane::Kilo,
        (
            403,
            "application/json",
            r#"{"error":{"message":"forbidden"}}"#.to_string(),
        ),
        200,
    )
    .await;
}

#[tokio::test]
async fn kilo_04_5xx_rotate_200() {
    case_rotate(
        Lane::Kilo,
        (
            503,
            "application/json",
            r#"{"error":{"message":"upstream error"}}"#.to_string(),
        ),
        200,
    )
    .await;
}

#[tokio::test]
async fn kilo_05_connect_rebuild_rotate_200() {
    case_connect(Lane::Kilo).await;
}

#[tokio::test]
async fn kilo_06_repeated_429_eventual_200() {
    case_repeated_429(Lane::Kilo).await;
}

#[tokio::test]
async fn kilo_07_budget_verbatim_429() {
    case_budget(Lane::Kilo).await;
}

#[tokio::test]
async fn kilo_08_burnt_not_reused_identity_rotates() {
    case_burnt_not_reused(Lane::Kilo).await;
}

#[tokio::test]
async fn kilo_09_streaming_rotate_before_first_byte() {
    case_streaming(Lane::Kilo).await;
}

#[tokio::test]
async fn kilo_10_disable_fallback_intra_lane() {
    case_disable_fallback(Lane::Kilo).await;
}

/// Extra (outside the 20): Zen rotation must not churn
/// Kilo's proven egress and vice versa.
#[tokio::test]
async fn cross_lane_no_churn() {
    let h = setup(
        "cross",
        vec![quota(1), ok(), ok(), ok(), ok()],
        vec![live(1), live(2), live(3)],
        vec![],
        Opts {
            proactive: true,
            ..Opts::default()
        },
    )
    .await;
    let (status, text) = h.request(Lane::Zen, false).await;
    assert_eq!(status, StatusCode::OK, "zen {text}");
    let (status, text) = h.request(Lane::Kilo, false).await;
    assert_eq!(status, StatusCode::OK, "kilo {text}");
    let (status, text) = h.request(Lane::Zen, false).await;
    assert_eq!(status, StatusCode::OK, "zen sticky {text}");
    let (status, text) = h.request(Lane::Kilo, false).await;
    assert_eq!(status, StatusCode::OK, "kilo sticky {text}");
    assert_eq!(h.dials(), [0, 1, 2, 1, 2], "per-lane egress isolation");
    h.finish();
}

/// Extra (outside the 20): reactive hop promotes a
/// clean bench spare, paying no fresh registration
/// (scripted queue holds only the initial egress).
#[tokio::test]
async fn bench_promotion_before_fresh() {
    let h = setup(
        "bench",
        vec![quota(1), ok()],
        vec![live(1)],
        vec![live(2)],
        Opts::default(),
    )
    .await;
    let (status, text) = h.request(Lane::Zen, false).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(h.dials(), [0, 1], "bench spare dialed");
    assert_eq!(h.state.warp.bench_promotions().await, 1);
    h.finish();
}
