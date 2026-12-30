//! Warp MASQUE L4 rotation (W0 spike, 2026-12-28).
//!
//! Harry rules: no `WireGuard` transport, no Go, own Rust
//! port; MIT usque-rs L4 subset is the port source with
//! attribution (NOTICE), GPL/AGPL/no-license repos are
//! behavior reference only. The spike proves registration,
//! L4 CONNECT egress rotation across reconnects on one
//! registration, Zen/Kilo reachability through the lane,
//! and the H2 fallback. It routes no production traffic;
//! the W2 supervisor owns concurrency, pre-warmed spares,
//! burnt-egress ledger and fail-closed routing.

pub mod regions;
mod status;
pub mod supervisor;

mod build;
mod connectip;
mod fresh;
mod register;
mod rotate;
mod session;
mod socks;
mod tls;

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, ensure};
use tokio::net::TcpListener;

use socks::DnsCache;

const TRACE_HOST: &str = "www.cloudflare.com";
const ZEN_HOST: &str = "opencode.ai";
const KILO_HOST: &str = "ai-gateway.kilo.ai";

pub(crate) fn proxied_client(port: u16, bun: bool) -> anyhow::Result<wreq::Client> {
    proxied_client_timed(port, bun, 30, 15)
}

/// Proxied client with explicit total/connect budgets:
/// egress sampling must fail fast (device: 30s trace x
/// primary+fallback x attempts x hops = 115s Zen 429).
fn proxied_client_timed(
    port: u16,
    bun: bool,
    total_secs: u64,
    connect_secs: u64,
) -> anyhow::Result<wreq::Client> {
    // Sequential spike driver: close each connection so
    // the next SOCKS request is not queued behind a
    // keepalive pump. W2 concurrent driver drops this.
    let mut headers = wreq::header::HeaderMap::new();
    headers.insert(
        wreq::header::CONNECTION,
        wreq::header::HeaderValue::from_static("close"),
    );
    let mut builder = wreq::Client::builder()
        .default_headers(headers)
        .proxy(wreq::Proxy::all(format!("socks5h://127.0.0.1:{port}"))?)
        .timeout(Duration::from_secs(total_secs))
        .connect_timeout(Duration::from_secs(connect_secs));
    if bun {
        builder = builder
            .tls_options(router_providers::fingerprint::bun_tls_options())
            .http1_only();
    }
    Ok(builder.build()?)
}

/// Resolve `host` via `DoH` JSON through the tunnel itself
/// (CONNECT to 1.1.1.1, TLS end-to-end), then cache it for
/// the SOCKS front. No host resolver is ever consulted.
pub(crate) async fn resolve_via_doh(
    port: u16,
    cache: &DnsCache,
    host: &str,
) -> anyhow::Result<IpAddr> {
    if let Some(ip) = cache
        .lock()
        .map_err(|_| anyhow::anyhow!("DNS cache poisoned"))?
        .get(host)
        .copied()
    {
        return Ok(ip);
    }
    // IPv6 first: L4 v4 egress is a tiny shared NAT pool
    // per colo (device SIN: only 104.28.219.244/245 +
    // 251.244/245, all Zen-quota-burnt), while v6 egress
    // follows the per-registration /64 (pi-bansos IPv6
    // pin lesson). A is the fallback for v4-only hosts.
    let client = proxied_client_timed(port, false, 8, 5)?;
    let mut found = None;
    for (record, code) in [("AAAA", 28), ("A", 1)] {
        let body: serde_json::Value = client
            .get(format!(
                "https://1.1.1.1/dns-query?name={host}&type={record}"
            ))
            .header("accept", "application/dns-json")
            .send()
            .await
            .context("DoH request through tunnel failed")?
            .json()
            .await
            .context("DoH response invalid")?;
        found = body["Answer"].as_array().and_then(|answers| {
            answers
                .iter()
                .filter(|answer| answer["type"].as_u64() == Some(code))
                .find_map(|answer| answer["data"].as_str()?.parse::<IpAddr>().ok())
        });
        if found.is_some() {
            break;
        }
    }
    let ip = found.with_context(|| format!("DoH returned no AAAA/A record for {host}"))?;
    cache
        .lock()
        .map_err(|_| anyhow::anyhow!("DNS cache poisoned"))?
        .insert(host.to_string(), ip);
    Ok(ip)
}

/// Sampled egress identity (cdn-cgi/trace): IP, country
/// (`loc`), colo/region, warp state. No secret material.
#[derive(Clone, Default)]
pub struct Trace {
    pub ip: String,
    pub warp_on: bool,
    pub country: String,
    pub colo: String,
}

pub(crate) async fn trace(port: u16, cache: &DnsCache) -> anyhow::Result<Trace> {
    // Primary hostname trace, fallback IP-literal trace
    // (1.1.1.1 serves cdn-cgi/trace, cert valid for the
    // IP): a reset on one target must not brick egress
    // sampling when the tunnel itself is healthy.
    // Hard 10s sample budget total (primary+fallback):
    // a hung trace must not multiply across attempts.
    let sampled = async {
        match trace_host(port, cache, TRACE_HOST).await {
            Ok(sampled) => Ok(sampled),
            Err(primary) => {
                match trace_url(port, "https://[2606:4700:4700::1111]/cdn-cgi/trace").await {
                    Ok(sampled) => Ok(sampled),
                    Err(v6) => trace_url(port, "https://1.1.1.1/cdn-cgi/trace")
                        .await
                        .map_err(|fallback| {
                            fallback.context(format!(
                                "trace fallback failed; primary: {primary:#}; v6: {v6:#}"
                            ))
                        }),
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), sampled)
        .await
        .context("warp egress trace timed out (10s budget)")?
}

async fn trace_host(port: u16, cache: &DnsCache, host: &str) -> anyhow::Result<Trace> {
    if cache
        .lock()
        .map_err(|_| anyhow::anyhow!("DNS cache poisoned"))?
        .get(host)
        .is_none()
    {
        resolve_via_doh(port, cache, host).await?;
    }
    trace_url(port, &format!("https://{host}/cdn-cgi/trace")).await
}

async fn trace_url(port: u16, url: &str) -> anyhow::Result<Trace> {
    let client = proxied_client_timed(port, false, 6, 4)?;
    let body = client
        .get(url)
        .send()
        .await
        .with_context(|| format!("trace request through tunnel failed url={url}"))?
        .text()
        .await?;
    let field = |name: &str| {
        body.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
            .map(str::to_string)
    };
    Ok(Trace {
        ip: field("ip").context("trace missing ip")?,
        warp_on: field("warp").as_deref() == Some("on"),
        country: field("loc").unwrap_or_default(),
        colo: field("colo").unwrap_or_default(),
    })
}

pub(crate) enum Driver {
    H3(session::Session),
    Ip(connectip::IpSession),
}

impl Driver {
    pub(crate) async fn pump(
        &self,
        addr: SocketAddr,
        host: Option<&str>,
        tcp: &mut tokio::net::TcpStream,
    ) -> anyhow::Result<()> {
        match self {
            Self::H3(session) => session.pump(addr, host, tcp).await,
            Self::Ip(session) => session.pump(addr, host, tcp).await,
        }
    }
}

/// Serve SOCKS on a loopback listener, pumping each
/// connection concurrently through the driver. Domain
/// targets resolve via `DoH` through this same front
/// (on demand, cached); failures fail closed.
pub(crate) async fn serve_socks(
    listener: TcpListener,
    cache: DnsCache,
    driver: Arc<Driver>,
    port: u16,
    semaphore: Arc<tokio::sync::Semaphore>,
) {
    loop {
        let Ok((mut tcp, _peer)) = listener.accept().await else {
            return;
        };
        let cache = cache.clone();
        let driver = driver.clone();
        let semaphore = semaphore.clone();
        tokio::spawn(async move {
            let Ok(_permit) = semaphore.acquire_owned().await else {
                return;
            };
            let (target, target_port) = match socks::read_request(&mut tcp).await {
                Ok(request) => request,
                Err(error) => {
                    tracing::debug!(%error, "warp socks rejected");
                    return;
                }
            };
            let (ip, host) = match target {
                socks::Target::Ip(ip) => (ip, None),
                socks::Target::Domain(name) => match resolve_via_doh(port, &cache, &name).await {
                    Ok(ip) => (ip, Some(name)),
                    Err(error) => {
                        tracing::debug!(%error, "warp DoH failed (fail-closed)");
                        socks::reply_fail(&mut tcp).await;
                        return;
                    }
                },
            };
            if socks::reply_ok(&mut tcp).await.is_err() {
                return;
            }
            let addr = SocketAddr::new(ip, target_port);
            if let Err(error) = driver.pump(addr, host.as_deref(), &mut tcp).await {
                tracing::debug!(%error, "warp pump ended");
            }
        });
    }
}

pub(crate) async fn bind_socks() -> anyhow::Result<(TcpListener, u16)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    Ok((listener, port))
}

/// Connect one session honoring transport preference
/// (`auto`/`auto-h3`/`h3`/`h2`) with endpoint
/// failover across `candidates`. H3 L4 first in
/// auto; UDP-blocked falls back to H2 CONNECT-IP
/// (remembered per process). `auto-h3` is the build
/// retry sequencing: H3 diversity only, no H2 drop
/// (the caller reserves H2 for its final attempt),
/// but UDP-blocked memory still short-circuits to
/// H2 instead of rescanning every candidate.
pub(crate) async fn connect_driver(
    tls: &tls::TlsMaterial,
    credentials: &register::Credentials,
    candidates: &[SocketAddr],
    transport: &str,
) -> anyhow::Result<(Driver, &'static str, u128, SocketAddr)> {
    static UDP_BLOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let h2_only = transport == "h2"
        || (transport != "h3" && UDP_BLOCKED.load(std::sync::atomic::Ordering::Relaxed));
    if !h2_only {
        let mut last_error = None;
        // Auto modes scan a bounded window per attempt:
        // Harry device walked endpoint after endpoint
        // (~1s EIO each) inside one sample attempt.
        // The build loop rotates/excludes between
        // attempts, so diversity survives the cap;
        // forced h3 keeps the full list.
        let scan = if transport == "h3" {
            candidates.len()
        } else {
            candidates.len().min(3)
        };
        // Enrolled credential endpoint first: its SPKI pin
        // is the one enrollment issued. Slot/attempt
        // rotation pushed it out of the bounded scan
        // window, so SIN builds only tried anycast
        // endpoints whose certs fail the pin, then fell
        // to the H2 pin (Harry cert-failed SIN 2026-12-30).
        let mut ordered: Vec<SocketAddr> = Vec::with_capacity(scan);
        if let Ok(enrolled) = credentials.endpoint()
            && candidates.contains(&enrolled)
        {
            ordered.push(enrolled);
        }
        for endpoint in candidates {
            if ordered.len() >= scan {
                break;
            }
            if !ordered.contains(endpoint) {
                ordered.push(*endpoint);
            }
        }
        for endpoint in &ordered {
            match tokio::time::timeout(
                Duration::from_millis(2500),
                session::Session::connect(tls, *endpoint),
            )
            .await
            {
                Ok(Ok(session)) => {
                    let ms = session.handshake.as_millis();
                    return Ok((Driver::H3(session), "h3", ms, *endpoint));
                }
                Ok(Err(error)) => {
                    last_error = Some(error.context(format!("endpoint={endpoint}")));
                }
                Err(_) => {
                    last_error = Some(anyhow::anyhow!(
                        "h3 timed out (UDP blocked?) endpoint={endpoint}"
                    ));
                }
            }
        }
        if transport == "h3" || transport == "auto-h3" {
            if transport == "auto-h3"
                && last_error
                    .as_ref()
                    .is_none_or(|e| build::classify_warp_error(e) != "tls-pin")
            {
                // H3 data-path failed: remember UDP-blocked
                // so later attempts do not rescan. A cert/pin
                // failure is per-endpoint scope — latching
                // UDP_BLOCKED on it forced every later build
                // onto the H2 pin endpoint (SIN cert loop).
                UDP_BLOCKED.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            return Err(
                last_error.unwrap_or_else(|| anyhow::anyhow!("no warp endpoint candidates"))
            );
        }
        if last_error
            .as_ref()
            .is_none_or(|e| build::classify_warp_error(e) != "tls-pin")
        {
            UDP_BLOCKED.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        tracing::info!("warp h3 unavailable, falling back to h2 connect-ip");
    }
    connect_ip(tls, credentials, candidates).await
}

/// Process pin-failure memory: endpoint -> retry-after
/// unix. A `CERTIFICATE_VERIFY_FAILED` pin does not heal
/// between attempts/builds/rotations (Harry: 198.2
/// attempts 3/4/6 repeated); cool it down 30min.
fn pin_failures() -> &'static std::sync::Mutex<std::collections::HashMap<String, i64>> {
    static FAILURES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, i64>>> =
        std::sync::OnceLock::new();
    FAILURES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn h2_pin_failed(endpoint: &SocketAddr) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    pin_failures().lock().is_ok_and(|map| {
        map.get(&endpoint.to_string())
            .is_some_and(|until| *until > now)
    })
}

fn record_pin_failure(endpoint: &SocketAddr) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    if let Ok(mut map) = pin_failures().lock() {
        map.insert(endpoint.to_string(), now + 1800);
    }
}

async fn connect_ip(
    tls: &tls::TlsMaterial,
    credentials: &register::Credentials,
    candidates: &[SocketAddr],
) -> anyhow::Result<(Driver, &'static str, u128, SocketAddr)> {
    // H2 pin scope is the enrolled credential endpoint
    // alone (device PASS18 FAIL5: anycast candidates
    // CERTIFICATE_VERIFY_FAILED, credential 198.2
    // worked). Auto fallback must not wander the H3
    // diversity list; two retries on the one endpoint.
    let restricted = build::h2_candidates(credentials, candidates);
    let mut last_error = None;
    for endpoint in &restricted {
        if h2_pin_failed(endpoint) {
            last_error = Some(anyhow::anyhow!(
                "warp h2 pin endpoint={endpoint} in cert-failure cooldown (not retried)"
            ));
            continue;
        }
        // Single attempt: retrying a failed pin in-place
        // only repeats CERTIFICATE_VERIFY_FAILED.
        match connectip::IpSession::connect(tls, credentials, *endpoint).await {
            Ok(session) => {
                let ms = session.handshake.as_millis();
                return Ok((Driver::Ip(session), "h2-connect-ip", ms, *endpoint));
            }
            Err(error) => {
                if build::classify_warp_error(&error) == "tls-pin" {
                    record_pin_failure(endpoint);
                }
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        anyhow::anyhow!("warp h2: enrolled credential endpoint unavailable/excluded (fail-closed)")
    }))
}

/// Run `legs` against a fresh session's SOCKS front.
async fn with_session<T, F, Fut>(
    tls: &tls::TlsMaterial,
    credentials: &register::Credentials,
    endpoint: SocketAddr,
    cache: &DnsCache,
    legs: F,
) -> anyhow::Result<(T, &'static str, u128)>
where
    F: FnOnce(u16) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<T>>,
{
    let (driver_state, transport, handshake_ms, _) =
        connect_driver(tls, credentials, &[endpoint], "auto").await?;
    let (listener, port) = bind_socks().await?;
    let driver = tokio::spawn(serve_socks(
        listener,
        cache.clone(),
        Arc::new(driver_state),
        port,
        Arc::new(tokio::sync::Semaphore::new(64)),
    ));
    let result = legs(port).await;
    driver.abort();
    Ok((result?, transport, handshake_ms))
}

/// 10 pooled-registration reconnects: egress change rate,
/// duplicates, handshake cost. `CONNECT-IP` egress identity
/// follows the registration (interface /64), so rotation
/// pools pre-registered devices; L4 H3 rotates per session
/// on one device (device leg proves that path).
async fn reconnect_stats(
    data_dir: &Path,
    endpoint: SocketAddr,
    cache: &DnsCache,
) -> anyhow::Result<()> {
    let mut egresses: Vec<String> = Vec::new();
    for attempt in 1..=10 {
        let pool_path = data_dir.join(format!("warp-spike-pool-{attempt}.json"));
        let (pool_credentials, _) = register::load_or_register(&pool_path).await?;
        let pool_tls = tls::prepare(&pool_credentials)?;
        let cache_leg = cache.clone();
        let (trace, transport, handshake_ms) = with_session(
            &pool_tls,
            &pool_credentials,
            endpoint,
            cache,
            |port| async move { trace(port, &cache_leg).await },
        )
        .await
        .with_context(|| format!("reconnect {attempt} failed"))?;
        ensure!(trace.warp_on, "reconnect {attempt}: warp not on");
        println!(
            "warp spike: reconnect {attempt}/10 {transport} handshake {handshake_ms}ms egress {} warp=on",
            trace.ip
        );
        egresses.push(trace.ip);
    }
    let unique: HashSet<&String> = egresses.iter().collect();
    println!(
        "warp spike: egress rotation {}/10 unique, {} duplicates",
        unique.len(),
        egresses.len() - unique.len()
    );

    Ok(())
}

/// Provider legs, each on its own pooled registration
/// (sequential spike driver). Zen chat rotates through the
/// pool on 429 or transport error: the reactive
/// smart-rotation proof, max 4 hops.
async fn provider_proof(
    data_dir: &Path,
    endpoint: SocketAddr,
    cache: &DnsCache,
) -> anyhow::Result<()> {
    for (name, zen) in [("zen", true), ("kilo", false)] {
        let pool_path = data_dir.join(format!("warp-spike-pool-{}.json", if zen { 1 } else { 2 }));
        let (pool_credentials, _) = register::load_or_register(&pool_path).await?;
        let pool_tls = tls::prepare(&pool_credentials)?;
        let cache_leg = cache.clone();
        let (status, transport, _) = with_session(
            &pool_tls,
            &pool_credentials,
            endpoint,
            cache,
            |port| async move { models_leg(port, &cache_leg, zen).await },
        )
        .await
        .with_context(|| format!("{name} models leg failed"))?;
        println!("warp spike: {name} models via {transport} HTTP {status}");
        ensure!(status == 200, "{name} models leg not 200");
    }
    let mut chat_status = 0u16;
    for hop in 0..4 {
        let pool_path = data_dir.join(format!("warp-spike-pool-{}.json", hop + 3));
        let (pool_credentials, _) = register::load_or_register(&pool_path).await?;
        let pool_tls = tls::prepare(&pool_credentials)?;
        let cache_leg = cache.clone();
        match with_session(
            &pool_tls,
            &pool_credentials,
            endpoint,
            cache,
            |port| async move { zen_chat(port, &cache_leg).await },
        )
        .await
        {
            Ok((status, transport, _)) => {
                println!("warp spike: zen chat hop {hop} via {transport} HTTP {status}");
                chat_status = status;
                if status == 200 {
                    break;
                }
                println!("warp spike: zen chat {status}, rotating pooled registration");
            }
            Err(error) => {
                println!("warp spike: zen chat hop {hop} failed ({error:#}), rotating");
            }
        }
    }
    ensure!(chat_status == 200, "zen chat not 200 after pool rotation");
    Ok(())
}

/// `warp spike`: register/enroll if needed, then prove
/// egress rotation + real provider requests. Prints only
/// non-secret evidence (egress IPs, statuses, timings).
///
/// # Errors
/// Any spike leg failure (registration, tunnel, provider).
pub async fn spike(data_dir: &Path) -> anyhow::Result<()> {
    let credentials_path = data_dir.join("warp-spike.json");
    let (credentials, fresh) = register::load_or_register(&credentials_path).await?;
    println!(
        "warp spike: registration {} (interface {}, endpoint {})",
        if fresh { "new" } else { "reused" },
        credentials.interface_v6,
        credentials.endpoint_v4
    );
    let endpoint = credentials.endpoint()?;
    let cache: DnsCache = Arc::new(Mutex::new(HashMap::from([(
        "1.1.1.1".to_string(),
        IpAddr::from([1, 1, 1, 1]),
    )])));

    // Rotation logic proof (sandbox-independent).
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
        });
    println!(
        "warp spike: rotation self-check {}",
        rotate::self_check(now_unix)?
    );

    // Control leg: real Zen chat direct (no tunnel), so a
    // tunnel-leg failure is attributable to the tunnel or
    // the sandbox egress, never to the Zen request shape.
    match zen_chat_direct().await {
        Ok(status) => println!("warp spike: direct zen chat control HTTP {status}"),
        Err(error) => println!("warp spike: direct zen chat control failed: {error:#}"),
    }

    for host in [TRACE_HOST, ZEN_HOST, KILO_HOST] {
        match resolve_direct_doh(&cache, host).await {
            Ok(ip) => println!("warp spike: dns seed {host} -> {ip}"),
            Err(error) => println!("warp spike: dns seed {host} failed: {error:#}"),
        }
    }

    reconnect_stats(data_dir, endpoint, &cache).await?;
    provider_proof(data_dir, endpoint, &cache).await?;
    println!("warp spike: done (JA4 capture leg is a named gap; SOCKS sits below wreq TLS)");
    Ok(())
}

/// Models listing through the tunnel for one lane.
async fn models_leg(port: u16, cache: &DnsCache, zen: bool) -> anyhow::Result<u16> {
    let (host, base) = if zen {
        (ZEN_HOST, router_providers::ZEN_LISTING_BASE_URL)
    } else {
        (KILO_HOST, router_providers::KILO_BASE_URL)
    };
    resolve_via_doh(port, cache, host).await?;
    let client = proxied_client(port, zen)?;
    let status = client
        .get(format!("{base}/models"))
        .send()
        .await
        .context("models through tunnel failed")?
        .status();
    Ok(status.as_u16())
}

/// Production-shaped Zen identity headers for one spike
/// attempt (fresh session/project/parent per hop, as the
/// identity rotation mints). Values are never printed.
fn zen_identity_headers() -> anyhow::Result<(String, Vec<(&'static str, String)>)> {
    use std::fmt::Write as _;
    let now = router_providers::zen_identity::now_ms();
    let mut random = [0u8; 14];
    btls::rand::rand_bytes(&mut random)?;
    let session = router_providers::zen_identity::session_id_at(now, 1, &random);
    btls::rand::rand_bytes(&mut random)?;
    let parent = router_providers::zen_identity::session_id_at(now, 2, &random);
    btls::rand::rand_bytes(&mut random)?;
    let request = router_providers::zen_identity::request_id_at(now, &random);
    let hex = |n: usize| -> anyhow::Result<String> {
        let mut bytes = vec![0u8; n];
        btls::rand::rand_bytes(&mut bytes)?;
        let mut out = String::with_capacity(n * 2);
        for byte in bytes {
            let _ = write!(out, "{byte:02x}");
        }
        Ok(out)
    };
    let project = hex(20)?;
    let trace_id = hex(16)?;
    let span_id = hex(8)?;
    let parent_span_id = hex(8)?;
    Ok((
        session.clone(),
        vec![
            ("content-type", "application/json".to_string()),
            ("user-agent", "opencode/latest/2.1.3/cli".to_string()),
            ("x-opencode-client", "cli".to_string()),
            ("x-opencode-session", session.clone()),
            ("x-opencode-session-id", session),
            ("x-opencode-parent-session-id", parent.clone()),
            ("x-session-affinity", parent.clone()),
            ("x-session-id", parent),
            ("x-opencode-project", project),
            ("authorization", "Bearer public".to_string()),
            ("x-opencode-request", request),
            ("traceparent", format!("00-{trace_id}-{span_id}-01")),
            ("b3", format!("{trace_id}-{span_id}-1-{parent_span_id}")),
            ("accept", "*/*".to_string()),
            ("accept-encoding", "gzip, deflate".to_string()),
        ],
    ))
}

/// Production Zen attempt payload: gate transform adds
/// stream, fingerprint tools, and the opencode system
/// prompt — a bare chat body is 429-gated regardless of IP.
fn zen_payload(session: &str) -> anyhow::Result<Vec<u8>> {
    let body = router_translator::value::Value::parse_bytes(
        br#"{"model":"big-pickle","messages":[{"role":"user","content":"Reply with exactly: ok"}],"max_tokens":64}"#,
    )
    .map_err(|error| anyhow::anyhow!("zen payload parse: {error}"))?;
    Ok(
        router_providers::zen_executor::attempt_plan(
            &body,
            "big-pickle",
            "chat",
            0,
            false,
            session,
        )
        .outbound,
    )
}

/// One real Zen free-lane chat request through the tunnel
/// with the Bun fingerprint client. Body is not printed.
async fn zen_chat(port: u16, cache: &DnsCache) -> anyhow::Result<u16> {
    resolve_via_doh(port, cache, ZEN_HOST).await?;
    let client = proxied_client(port, true)?;
    let mut request = client.post(format!(
        "{}/chat/completions",
        router_providers::ZEN_BASE_URL
    ));
    let (session, headers) = zen_identity_headers()?;
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = request
        .body(zen_payload(&session)?)
        .send()
        .await
        .context("zen chat through tunnel failed")?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    let has_choices = body.contains("\"choices\"");
    println!(
        "warp spike: zen chat HTTP {status} choices={has_choices} bytes={}",
        body.len()
    );
    Ok(status)
}

/// Real Zen chat without the tunnel (control leg).
async fn zen_chat_direct() -> anyhow::Result<u16> {
    let store = register::trust_store()?;
    let client = wreq::Client::builder()
        .tls_cert_store(store)
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut request = client.post(format!(
        "{}/chat/completions",
        router_providers::ZEN_BASE_URL
    ));
    let (session, headers) = zen_identity_headers()?;
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = request
        .body(zen_payload(&session)?)
        .send()
        .await
        .context("direct zen chat failed")?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    println!(
        "warp spike: direct zen choices={} bytes={}",
        body.contains("\"choices\""),
        body.len()
    );
    Ok(status)
}

/// Seed the SOCKS DNS cache via direct `DoH` (registration
/// path). Tunnel `DoH` remains the W2 on-demand design; the
/// spike seeds known hosts so the first CONNECT leg is a
/// provider/trace target, not the resolver itself.
async fn resolve_direct_doh(cache: &DnsCache, host: &str) -> anyhow::Result<IpAddr> {
    let store = register::trust_store()?;
    let client = wreq::Client::builder()
        .tls_cert_store(store)
        .http1_only()
        .timeout(Duration::from_secs(15))
        .build()?;
    let body: serde_json::Value = client
        .get(format!("https://1.1.1.1/dns-query?name={host}&type=A"))
        .header("accept", "application/dns-json")
        .send()
        .await?
        .json()
        .await?;
    let ip = body["Answer"]
        .as_array()
        .and_then(|answers| {
            answers
                .iter()
                .filter(|answer| answer["type"].as_u64() == Some(1))
                .find_map(|answer| answer["data"].as_str()?.parse::<IpAddr>().ok())
        })
        .with_context(|| format!("DoH returned no A record for {host}"))?;
    cache
        .lock()
        .map_err(|_| anyhow::anyhow!("DNS cache poisoned"))?
        .insert(host.to_string(), ip);
    Ok(ip)
}
