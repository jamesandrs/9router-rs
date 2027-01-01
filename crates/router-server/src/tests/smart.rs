//! Fusion jev F2: smart-router System One eval proof
//! against a loopback stub upstream, plus the
//! judgeModel=systemone block. Production evaluator
//! target is unchanged (Zen listing, 8s); tests inject
//! the stub endpoint/timeout via `SmartEvaluator`.

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use crate::forward::combo::ComboExecCfg;
use crate::*;

type StubRequests = Arc<Mutex<Vec<String>>>;

/// Loopback stub `systemone` upstream answering queued
/// `(status, delay_ms, body)` responses, capturing raw
/// requests for payload assertions.
fn stub_systemone(responses: Vec<(u16, u64, String)>) -> (String, StubRequests) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("stub bind");
    let addr = listener.local_addr().expect("stub addr");
    let requests: StubRequests = Arc::new(Mutex::new(Vec::new()));
    let captured = requests.clone();
    std::thread::spawn(move || {
        for (status, delay_ms, body) in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut raw = Vec::new();
            let mut buf = [0_u8; 4096];
            // Read headers, then the content-length body.
            let mut need = usize::MAX;
            loop {
                match stream.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        raw.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&raw);
                        if need == usize::MAX
                            && let Some(split) = text.find("\r\n\r\n")
                        {
                            let len = text[..split]
                                .lines()
                                .find_map(|line| {
                                    line.to_lowercase()
                                        .strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            need = split + 4 + len;
                        }
                        if raw.len() >= need {
                            break;
                        }
                    }
                }
            }
            if let Ok(mut guard) = captured.lock() {
                guard.push(String::from_utf8_lossy(&raw).into_owned());
            }
            if delay_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            let reply = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    (format!("http://{addr}/systemone"), requests)
}

fn answer(choice: &str, confidence: f64) -> String {
    json!({"answers": {"route": {
        "choice": choice,
        "confidence": confidence,
        "probabilities": {"opencode/a-free": 0.1, "opencode/b-free": 0.9},
    }}})
    .to_string()
}

fn model(id: &str, kind: &str) -> ModelDef {
    ModelDef {
        id: id.to_string(),
        source: "zen".to_string(),
        kind: kind.to_string(),
        ..ModelDef::default()
    }
}

fn catalog() -> Vec<ModelDef> {
    vec![
        model("a-free", ""),
        model("b-free", ""),
        model("jev-1.13-free", "systemone"),
    ]
}

struct Fixture {
    dir: std::path::PathBuf,
    state: Arc<AppState>,
    headers: CallerHeaders,
    hook: HookRun,
    combo: router_core::config_store::Combo,
    catalog: Vec<ModelDef>,
}

fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("smart-f2-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let config = Config {
        data_dir: dir.clone(),
        ..Config::default()
    };
    let state = build_state(&config);
    let hook = hook_run(&state, None);
    Fixture {
        dir,
        state,
        headers: CallerHeaders(HeaderMap::new()),
        hook,
        combo: router_core::config_store::Combo {
            name: "smart".to_string(),
            models: vec!["oc/a-free".to_string(), "oc/b-free".to_string()],
        },
        catalog: catalog(),
    }
}

impl Fixture {
    fn ctx(&self) -> ForwardCtx<'_> {
        ForwardCtx {
            state: &self.state,
            caller_headers: &self.headers,
            catalog: &self.catalog,
            hook_run: &self.hook,
            warp_budget: crate::forward::send::WarpHopBudget::for_request(&self.state, false),
            disable_fallback: false,
        }
    }

    fn queue() -> Vec<ModelDef> {
        vec![model("a-free", ""), model("b-free", "")]
    }
}

fn cfg() -> ComboExecCfg {
    ComboExecCfg {
        smart_policy: "smart".to_string(),
        ..ComboExecCfg::default()
    }
}

fn body(session: &str, text: &str) -> TtValue {
    TtValue::parse(
        &json!({
            "model": "combo/smart",
            "messages": [{"role": "user", "content": text}],
            "metadata": {"session_id": session},
        })
        .to_string(),
    )
    .expect("body parses")
}

fn ids(queue: &[ModelDef]) -> Vec<String> {
    queue.iter().map(|m| m.id.clone()).collect()
}

/// Fresh eval: stub choice+confidence reorders, pin is
/// set for the session, payload carries jev model +
/// criteria keys, and the state text reaches the stub
/// (bounded latest turn) — log capture is separate.
#[tokio::test]
async fn smart_eval_choice_reorders_and_pins() {
    let (url, requests) = stub_systemone(vec![(200, 0, answer("opencode/b-free", 0.9))]);
    let fx = fixture("choice");
    let evaluator = SmartEvaluator {
        endpoint: Some(url),
        timeout_ms: 5_000,
    };
    let (ordered, pin) = smart_order_with(
        fx.ctx(),
        &body("s1", "write a poem"),
        &fx.combo,
        Fixture::queue(),
        &cfg(),
        &evaluator,
    )
    .await;
    assert_eq!(ids(&ordered), ["b-free", "a-free"]);
    assert_eq!(
        pin,
        Some((
            "smart".to_string(),
            "s1".to_string(),
            "opencode/b-free".to_string()
        ))
    );
    let captured = requests.lock().expect("requests").clone();
    assert_eq!(captured.len(), 1);
    assert!(
        captured[0].contains(r#""model":"jev-1.13-free""#),
        "{}",
        captured[0]
    );
    assert!(captured[0].contains("opencode/a-free"), "{}", captured[0]);
    assert!(captured[0].contains("write a poem"), "{}", captured[0]);
    let _ = std::fs::remove_dir_all(&fx.dir);
}

/// Pinned session: switch only at confidence >= 0.8.
/// Below threshold the pin is retained; at/above, the
/// pin moves to the new choice.
#[tokio::test]
async fn smart_pinned_switch_threshold() {
    let (url, _requests) = stub_systemone(vec![
        (200, 0, answer("opencode/b-free", 0.9)),
        (200, 0, answer("opencode/a-free", 0.79)),
        (200, 0, answer("opencode/a-free", 0.8)),
    ]);
    let fx = fixture("switch");
    let evaluator = SmartEvaluator {
        endpoint: Some(url),
        timeout_ms: 5_000,
    };
    let turn = body("s2", "hello");
    let (ordered, _) = smart_order_with(
        fx.ctx(),
        &turn,
        &fx.combo,
        Fixture::queue(),
        &cfg(),
        &evaluator,
    )
    .await;
    assert_eq!(ids(&ordered), ["b-free", "a-free"], "fresh pin b");
    let (ordered, pin) = smart_order_with(
        fx.ctx(),
        &turn,
        &fx.combo,
        Fixture::queue(),
        &cfg(),
        &evaluator,
    )
    .await;
    assert_eq!(ids(&ordered), ["b-free", "a-free"], "0.79 retains pin");
    assert_eq!(pin.expect("pin").2, "opencode/b-free");
    let (ordered, pin) = smart_order_with(
        fx.ctx(),
        &turn,
        &fx.combo,
        Fixture::queue(),
        &cfg(),
        &evaluator,
    )
    .await;
    assert_eq!(ids(&ordered), ["a-free", "b-free"], "0.8 switches");
    assert_eq!(pin.expect("pin").2, "opencode/a-free");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

/// Fail open: stub 500 and stub slower than the eval
/// timeout both keep stored order and set no pin.
#[tokio::test]
async fn smart_eval_fail_open_500_and_timeout() {
    let (url, _requests) = stub_systemone(vec![
        (500, 0, r#"{"error":"boom"}"#.to_string()),
        (200, 400, answer("opencode/b-free", 0.99)),
    ]);
    let fx = fixture("failopen");
    let evaluator = SmartEvaluator {
        endpoint: Some(url),
        timeout_ms: 100,
    };
    for session in ["s3", "s4"] {
        let (ordered, pin) = smart_order_with(
            fx.ctx(),
            &body(session, "hello"),
            &fx.combo,
            Fixture::queue(),
            &cfg(),
            &evaluator,
        )
        .await;
        assert_eq!(
            ids(&ordered),
            ["a-free", "b-free"],
            "stored order {session}"
        );
        assert_eq!(pin, None, "no pin {session}");
    }
    let _ = std::fs::remove_dir_all(&fx.dir);
}

/// Log capture: the eval log line carries router /
/// status / decision, never the state text.
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for Capture {
    fn enabled(&self, _meta: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Visit(String);
        impl tracing::field::Visit for Visit {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                let _ = std::fmt::Write::write_fmt(
                    &mut self.0,
                    format_args!(" {}={value:?}", field.name()),
                );
            }
        }
        let mut visit = Visit(String::new());
        event.record(&mut visit);
        if let Ok(mut guard) = self.0.lock() {
            guard.push(visit.0);
        }
    }
    fn enter(&self, _span: &tracing::span::Id) {}
    fn exit(&self, _span: &tracing::span::Id) {}
}

#[tokio::test]
async fn smart_eval_state_never_logged() {
    let (url, _requests) = stub_systemone(vec![(200, 0, answer("opencode/b-free", 0.9))]);
    let fx = fixture("nolog");
    let evaluator = SmartEvaluator {
        endpoint: Some(url),
        timeout_ms: 5_000,
    };
    let capture = Capture::default();
    let lines = capture.0.clone();
    let guard = tracing::subscriber::set_default(capture);
    let (ordered, _) = smart_order_with(
        fx.ctx(),
        &body("s5", "SECRET-STATE-TEXT-XYZ"),
        &fx.combo,
        Fixture::queue(),
        &cfg(),
        &evaluator,
    )
    .await;
    drop(guard);
    assert_eq!(ids(&ordered), ["b-free", "a-free"]);
    let joined = lines.lock().expect("lines").join("\n");
    assert!(
        joined.contains("smart-router systemone evaluation"),
        "{joined}"
    );
    assert!(joined.contains("jev-1.13-free"), "{joined}");
    assert!(!joined.contains("SECRET-STATE-TEXT-XYZ"), "{joined}");
    let _ = std::fs::remove_dir_all(&fx.dir);
}

/// judgeModel naming a systemone decision model is a
/// named 400; a chat judge resolves, empty means
/// panel[0], unresolved stays 502.
#[test]
fn judge_systemone_blocked() {
    let catalog = catalog();
    let Err(err) = resolve_judge(&catalog, "oc/jev-1.13-free") else {
        panic!("jev judge blocked")
    };
    assert_eq!(err.status, 400);
    assert!(
        err.message.contains("systemone decision model"),
        "{}",
        err.message
    );
    assert!(err.message.contains("oc/jev-1.13-free"), "{}", err.message);
    let Ok(Some(judge)) = resolve_judge(&catalog, "oc/b-free") else {
        panic!("chat judge resolves")
    };
    assert_eq!(judge.id, "b-free");
    assert!(matches!(resolve_judge(&catalog, ""), Ok(None)));
    let Err(err) = resolve_judge(&catalog, "oc/nope-free") else {
        panic!("unresolved")
    };
    assert_eq!(err.status, 502);
}
