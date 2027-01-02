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

mod bench;
mod build;
mod connectip;
mod endpoints;
mod fresh;
mod register;
mod rotation;
mod session;
mod socks;
mod spike;
mod tls;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use tokio::net::TcpListener;

use socks::DnsCache;

/// Unix seconds now (exact-reset extraction at burn).
pub(crate) fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Masked egress for info logs: truncated hash,
/// never the stored IP (status API masks it too).
pub(super) fn masked_ip(ip: &str) -> String {
    if ip.is_empty() {
        return "-".to_string();
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in ip.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("ip#{:08x}", h & 0xffff_ffff)
}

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
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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

pub(crate) async fn trace(
    port: u16,
    cache: &DnsCache,
    deadline: Option<tokio::time::Instant>,
) -> anyhow::Result<Trace> {
    // Primary hostname trace, fallback IP-literal trace
    // (1.1.1.1 serves cdn-cgi/trace, cert valid for the
    // IP): a reset on one target must not brick egress
    // sampling when the tunnel itself is healthy.
    // Hard 10s sample budget total (primary+fallback),
    // capped by the threaded rotation deadline when
    // present: a hung trace must not multiply across
    // attempts or outlive the rotation budget.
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
    let budget = supervisor::deadline_capped(deadline, Duration::from_secs(10));
    if budget.is_zero() {
        anyhow::bail!("warp egress trace deadline exhausted (fail-closed)");
    }
    tokio::time::timeout(budget, sampled)
        .await
        .context("warp egress trace timed out (10s budget, deadline-capped)")?
}

async fn trace_host(port: u16, cache: &DnsCache, host: &str) -> anyhow::Result<Trace> {
    if cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
            // Bounded permit wait + handshake: a stalled
            // SOCKS client must not hold a permit (or the
            // generation) forever.
            let Ok(Ok(_permit)) =
                tokio::time::timeout(Duration::from_secs(30), semaphore.acquire_owned()).await
            else {
                return;
            };
            let read =
                tokio::time::timeout(Duration::from_secs(15), socks::read_request(&mut tcp)).await;
            let (target, target_port) = match read
                .unwrap_or_else(|_| Err(anyhow::anyhow!("warp socks handshake timed out")))
            {
                Ok(request) => request,
                Err(error) => {
                    tracing::debug!(%error, "warp socks rejected");
                    return;
                }
            };
            let (ip, host) = match target {
                socks::Target::Ip(ip) => (ip, None),
                socks::Target::Domain(name) => match tokio::time::timeout(
                    Duration::from_secs(20),
                    resolve_via_doh(port, &cache, &name),
                )
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("warp DoH timed out")))
                {
                    Ok(ip) => (ip, Some(name)),
                    Err(error) => {
                        tracing::debug!(%error, "warp DoH failed (fail-closed)");
                        socks::reply_fail(&mut tcp).await;
                        return;
                    }
                },
            };
            if tokio::time::timeout(Duration::from_secs(5), socks::reply_ok(&mut tcp))
                .await
                .is_err()
            {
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
    deadline: Option<tokio::time::Instant>,
) -> anyhow::Result<(Driver, &'static str, u128, SocketAddr)> {
    static UDP_BLOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    // Pin cooling: auto keeps scanning H3 (build.rs).
    let pin_cooling = build::pin_cooling(credentials);
    let h2_only = build::h2_short_circuit(
        transport,
        UDP_BLOCKED.load(std::sync::atomic::Ordering::Relaxed),
        pin_cooling,
    );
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
            // Per-endpoint budget capped by the threaded
            // rotation deadline: the scan shares one
            // budget instead of stacking 2.5s legs.
            let budget = supervisor::deadline_capped(deadline, Duration::from_millis(2500));
            if budget.is_zero() {
                last_error = Some(anyhow::anyhow!(
                    "warp connect deadline exhausted endpoint={endpoint} (fail-closed)"
                ));
                break;
            }
            match tokio::time::timeout(budget, session::Session::connect(tls, *endpoint)).await {
                Ok(Ok(session)) => {
                    // UDP works again: unlatch so a past
                    // block does not pin auto to H2 forever.
                    UDP_BLOCKED.store(false, std::sync::atomic::Ordering::Relaxed);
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
        if let Some(error) = last_error.take() {
            last_error = Some(build::with_tried_endpoints(error, &ordered));
        }
        if transport == "h3" || transport == "auto-h3" {
            if transport == "auto-h3" && last_error.as_ref().is_some_and(should_latch_udp_blocked) {
                // Only an H3 connect timeout evidences
                // blocked UDP. Cert/pin, reset, and IO
                // failures are endpoint/data-path scope:
                // latching UDP_BLOCKED on any of them
                // forced later builds onto the H2 pin
                // endpoint, which cert-fails at SIN
                // (probe 107/6 log-no-cert-spam).
                UDP_BLOCKED.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            return Err(
                last_error.unwrap_or_else(|| anyhow::anyhow!("no warp endpoint candidates"))
            );
        }
        if last_error.as_ref().is_some_and(should_latch_udp_blocked) {
            UDP_BLOCKED.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if pin_cooling {
            return Err(last_error
                .unwrap_or_else(|| anyhow::anyhow!("no warp endpoint candidates"))
                .context("warp h3 failed and h2 pin in cert cooldown; h3 diversity fallback"));
        }
        tracing::info!("warp h3 unavailable, falling back to h2 connect-ip");
    }
    connect_ip(tls, credentials, candidates, deadline).await
}

/// UDP-blocked latch evidence: H3 connect timeout
/// only. Any other failure (cert pin, reset, IO)
/// must not pin later builds to the H2 endpoint.
fn should_latch_udp_blocked(error: &anyhow::Error) -> bool {
    format!("{error:#}").contains("h3 timed out")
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

pub(crate) fn h2_pin_failed(endpoint: &SocketAddr, pin: &str) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    pin_failures()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(&pin_failure_key(endpoint, pin))
        .is_some_and(|until| *until > now)
}

/// Pin-failure memory key: endpoint + enrolled pin.
/// A fresh registration on the same endpoint carries
/// a NEW pin; keying by endpoint alone poisoned every
/// later account's H2 leg for 30min after one cert
/// failure (VM repro 2026-12-30).
fn pin_failure_key(endpoint: &SocketAddr, pin: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    pin.hash(&mut hasher);
    format!("{endpoint}#{:x}", hasher.finish())
}

fn record_pin_failure(endpoint: &SocketAddr, pin: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    pin_failures()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(pin_failure_key(endpoint, pin), now + 1800);
}

async fn connect_ip(
    tls: &tls::TlsMaterial,
    credentials: &register::Credentials,
    candidates: &[SocketAddr],
    deadline: Option<tokio::time::Instant>,
) -> anyhow::Result<(Driver, &'static str, u128, SocketAddr)> {
    // H2 pin scope is the enrolled credential endpoint
    // alone (device PASS18 FAIL5: anycast candidates
    // CERTIFICATE_VERIFY_FAILED, credential 198.2
    // worked). Auto fallback must not wander the H3
    // diversity list; two retries on the one endpoint.
    let restricted = endpoints::h2_candidates(credentials, candidates);
    let mut last_error = None;
    for endpoint in &restricted {
        if h2_pin_failed(endpoint, &credentials.endpoint_pub_key) {
            last_error = Some(anyhow::anyhow!(
                "warp h2 pin endpoint={endpoint} in cert-failure cooldown (not retried)"
            ));
            continue;
        }
        if supervisor::deadline_remaining(deadline).is_some_and(|remaining| remaining.is_zero()) {
            last_error = Some(anyhow::anyhow!(
                "warp h2 connect deadline exhausted endpoint={endpoint} (fail-closed)"
            ));
            break;
        }
        // Single attempt: retrying a failed pin in-place
        // only repeats CERTIFICATE_VERIFY_FAILED. The
        // H2 leg shares the threaded rotation deadline
        // (its internal 5s+8s budgets are capped by it).
        let connect = connectip::IpSession::connect(tls, credentials, *endpoint);
        let connected = match deadline {
            Some(deadline) => tokio::time::timeout_at(deadline, connect)
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "warp h2 connect deadline exhausted endpoint={endpoint} (fail-closed)"
                    )
                }),
            None => Ok(connect.await),
        };
        match connected.and_then(|result| result) {
            Ok(session) => {
                let ms = session.handshake.as_millis();
                return Ok((Driver::Ip(session), "h2-connect-ip", ms, *endpoint));
            }
            Err(error) => {
                if build::classify_warp_error(&error) == "tls-pin" {
                    record_pin_failure(endpoint, &credentials.endpoint_pub_key);
                }
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        anyhow::anyhow!("warp h2: enrolled credential endpoint unavailable/excluded (fail-closed)")
    }))
}

pub use spike::spike;
