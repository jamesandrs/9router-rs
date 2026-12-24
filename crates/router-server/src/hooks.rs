//! Operator HTTP hooks (Go `internal/guardrails/hooks.go`,
//! issue #2715): settings `preCallHooks` / `postCallHooks`
//! name operator URLs; the gateway POSTs
//! `{stage, request_id, api_key_id, model, body}` around
//! every dispatch. Pre-call may reject (its 4xx status and
//! body relay verbatim, upstream never dialed, terminal —
//! no failover) or rewrite the request body (2xx JSON
//! object, chained in settings order); post-call may
//! observe or rewrite the buffered response. Fail-open by
//! default; `blocking: true` turns an infrastructure
//! failure into a 503 `hook_error` naming the hook index,
//! never the URL (URLs routinely carry tokens).
//!
//! Order (documented trust decision, Go parity): pre hooks
//! run per attempt after tokensavers and inbound
//! guardrails, last before dial; a pre mutation is NOT
//! re-scanned by guardrails. Post hooks run after outbound
//! guardrails (incl. the streaming transform) on the
//! buffered normalized chat-shape reply, before dialect
//! render, so a post rewrite can reintroduce content
//! guardrails masked. The hook endpoint is the operator's
//! own service, trusted like the config file.
//!
//! SSRF / DNS rebinding: every hop (initial + each manual
//! redirect, max 5) resolves the hostname, validates
//! EVERY resolved address, and pins the dial to a
//! validated address via the client's resolve override,
//! so the address checked is the address dialed. Loopback
//! is allowed (the Termux operator hook is a local
//! service; documented divergence from Go's safe
//! transport). Metadata / link-local addresses and
//! metadata hostnames are always blocked. Private
//! non-loopback addresses are blocked unless
//! `ALLOW_PRIVATE_NETWORKING=1` (Go env parity). The hook
//! client is plain: no Bun/Zen fingerprint emulation, no
//! system proxy, TLS verification on, only
//! `content-type: application/json` is sent. Audit lines
//! carry stage/index/outcome/status/latency only — never
//! the URL, headers, or body.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

pub const STAGE_PRE: &str = "pre_call";
pub const STAGE_POST: &str = "post_call";
const DEFAULT_TIMEOUT_MS: u64 = 5_000;
const MAX_TIMEOUT_MS: u64 = 30_000;
/// Go `constants.MaxUpstreamBodyBytes` parity for the hook
/// response read (truncated at the cap, like `LimitReader`).
const MAX_HOOK_RESPONSE_BYTES: usize = 10 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

/// One configured hook (`db.HookConfig`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookConfig {
    pub url: String,
    pub timeout_ms: u64,
    pub blocking: bool,
}

/// Resolved hook lists from raw settings. Malformed
/// entries are skipped (settings write validates shape;
/// hand-edited config must not break dispatch).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HookLists {
    pub pre: Vec<HookConfig>,
    pub post: Vec<HookConfig>,
}

impl HookLists {
    pub fn is_empty(&self) -> bool {
        self.pre.is_empty() && self.post.is_empty()
    }
}

fn parse_list(raw: &Map<String, Value>, key: &str) -> Vec<HookConfig> {
    let Some(rows) = raw.get(key).and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(Value::as_object)
        .filter_map(|row| {
            let url = row.get("url")?.as_str()?.trim().to_string();
            if url.is_empty() {
                return None;
            }
            let timeout_ms = row
                .get("timeoutMs")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                // Clamp before cast: v in (0, MAX] here.
                .map_or(DEFAULT_TIMEOUT_MS, |v| {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let ms = v.min(30_000.0).round() as u64; // MAX_TIMEOUT_MS
                    ms
                })
                .min(MAX_TIMEOUT_MS);
            Some(HookConfig {
                url,
                timeout_ms,
                blocking: row
                    .get("blocking")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

pub fn from_raw(raw: &Map<String, Value>) -> HookLists {
    HookLists {
        pre: parse_list(raw, "preCallHooks"),
        post: parse_list(raw, "postCallHooks"),
    }
}

/// Doctor line: counts only, never URLs.
pub fn doctor_line(lists: &HookLists) -> String {
    if lists.is_empty() {
        "hooks:    none configured (preCallHooks/postCallHooks in settings JSON; no dashboard editor)".to_string()
    } else {
        format!(
            "hooks:    pre {} post {} (operator HTTP hooks; loopback allowed, metadata/link-local blocked, private needs ALLOW_PRIVATE_NETWORKING=1)",
            lists.pre.len(),
            lists.post.len()
        )
    }
}

/// Doctor line from raw config file bytes (counts only).
pub fn doctor_line_from_content(content: Option<&[u8]>) -> String {
    let lists = content
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok())
        .and_then(|value| value.as_object().cloned())
        .map_or_else(HookLists::default, |raw| from_raw(&raw));
    doctor_line(&lists)
}

/// A hook stage refusal: the hook's own 4xx verdict
/// (pre only) or a blocking hook's 503. Relayed verbatim
/// and terminal for the whole turn.
#[derive(Debug, Clone)]
pub struct HookRejection {
    pub status: u16,
    pub body: Vec<u8>,
    pub content_type: Option<String>,
    /// `hook_rejected` (verdict) or `hook_error` (blocking
    /// infrastructure failure), for activity `finish_reason`.
    pub kind: &'static str,
}

fn failure_rejection(stage: &str, index: usize, cause: &str) -> HookRejection {
    // Go hookFailureRejection shape; cause is a fixed
    // category string here, never a URL or transport error
    // text that could embed one.
    let body = json!({
        "error": {
            "message": format!("{stage} hook #{index} failed: {cause}"),
            "type": "hook_error",
            "code": 503,
        }
    })
    .to_string()
    .into_bytes();
    HookRejection {
        status: 503,
        body,
        content_type: Some("application/json".to_string()),
        kind: "hook_error",
    }
}

// ---------- SSRF classification ----------

fn metadata_hostname(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    matches!(
        host.as_str(),
        "metadata.google.internal" | "metadata" | "instance-data"
    )
}

/// Classify one dial address. `Ok` = dialable under the
/// operator-hook policy; `Err(category)` = blocked.
/// Loopback allowed; metadata/link-local/unspecified/
/// multicast/broadcast always blocked; private
/// non-loopback blocked unless `allow_private`.
pub fn classify_ip(ip: IpAddr, allow_private: bool) -> Result<(), &'static str> {
    match ip {
        IpAddr::V4(v4) => classify_v4(v4, allow_private),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return classify_v4(v4, allow_private);
            }
            if v6.is_loopback() {
                return Ok(());
            }
            // fe80::/10 link-local (incl. cloud metadata
            // fd00:ec2::254 is ULA, caught by private below;
            // the well-known metadata v6 is named here).
            if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                return Err("link-local address blocked");
            }
            if v6 == "fd00:ec2::254".parse::<Ipv6Addr>().unwrap() {
                return Err("metadata address blocked");
            }
            if v6.is_unspecified() || v6.is_multicast() {
                return Err("non-routable address blocked");
            }
            // fc00::/7 unique-local = private.
            if (v6.segments()[0] & 0xfe00) == 0xfc00 && !allow_private {
                return Err("private address blocked (set ALLOW_PRIVATE_NETWORKING=1)");
            }
            Ok(())
        }
    }
}

fn classify_v4(v4: Ipv4Addr, allow_private: bool) -> Result<(), &'static str> {
    if v4.is_loopback() {
        return Ok(());
    }
    if v4 == Ipv4Addr::new(169, 254, 169, 254) || v4 == Ipv4Addr::new(100, 100, 100, 200) {
        return Err("metadata address blocked");
    }
    if v4.is_link_local() {
        return Err("link-local address blocked");
    }
    if v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast() {
        return Err("non-routable address blocked");
    }
    // CGNAT 100.64/10 counts as private for hook dials.
    let cgnat = v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]);
    if (v4.is_private() || cgnat) && !allow_private {
        return Err("private address blocked (set ALLOW_PRIVATE_NETWORKING=1)");
    }
    Ok(())
}

fn allow_private_from_env() -> bool {
    router_core::config::env::value("ALLOW_PRIVATE_NETWORKING")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Parsed hook URL pieces needed for the pinned dial.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HookUrl {
    scheme: String,
    host: String,
    port: u16,
    /// Path + query, for manual redirect resolution.
    path_query: String,
    /// Original URL for the request line / TLS SNI + Host.
    full: String,
}

fn parse_hook_url(url: &str) -> Result<HookUrl, &'static str> {
    let (scheme, rest) = url.split_once("://").ok_or("hook url is not absolute")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("hook url scheme blocked");
    }
    // Userinfo would ride in the URL; Go allows it, but it
    // is a credential-in-URL footgun in logs we refuse to
    // carry — operator tokens belong in the path/query.
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.contains('@') {
        return Err("hook url userinfo blocked");
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let (host, tail) = stripped.split_once(']').ok_or("hook url host invalid")?;
        let port = match tail.strip_prefix(':') {
            Some(p) => p.parse::<u16>().map_err(|_| "hook url port invalid")?,
            None if tail.is_empty() => default_port(&scheme),
            None => return Err("hook url authority invalid"),
        };
        (host.to_string(), port)
    } else if let Some((host, p)) = authority.rsplit_once(':') {
        (
            host.to_string(),
            p.parse::<u16>().map_err(|_| "hook url port invalid")?,
        )
    } else {
        (authority.to_string(), default_port(&scheme))
    };
    if host.is_empty() {
        return Err("hook url host missing");
    }
    let path_query = if authority_end < rest.len() && rest.as_bytes()[authority_end] == b'/' {
        rest[authority_end..]
            .split('#')
            .next()
            .unwrap_or("/")
            .to_string()
    } else {
        "/".to_string()
    };
    Ok(HookUrl {
        scheme,
        host,
        port,
        path_query,
        full: url.to_string(),
    })
}

fn default_port(scheme: &str) -> u16 {
    if scheme == "https" { 443 } else { 80 }
}

/// Resolve a redirect `Location` against the current URL
/// (absolute, scheme-relative, root-relative, relative).
fn resolve_redirect(current: &HookUrl, location: &str) -> String {
    let location = location.trim();
    if location.contains("://") {
        return location.to_string();
    }
    let authority = if current.host.contains(':') {
        format!("[{}]:{}", current.host, current.port)
    } else {
        format!("{}:{}", current.host, current.port)
    };
    if let Some(rest) = location.strip_prefix("//") {
        return format!("{}://{rest}", current.scheme);
    }
    if location.starts_with('/') {
        return format!("{}://{authority}{location}", current.scheme);
    }
    let base_dir = current
        .path_query
        .rsplit_once('/')
        .map_or("/", |(dir, _)| dir);
    format!("{}://{authority}{base_dir}/{location}", current.scheme)
}

/// Resolve + validate + pin: returns the socket address
/// the dial is pinned to. Every resolved address must
/// pass classification (a mixed public/private answer is
/// a rebinding attempt, refused whole).
async fn resolve_pinned(url: &HookUrl, allow_private: bool) -> Result<SocketAddr, &'static str> {
    if metadata_hostname(&url.host) {
        return Err("metadata hostname blocked");
    }
    if let Ok(ip) = url.host.parse::<IpAddr>() {
        classify_ip(ip, allow_private)?;
        return Ok(SocketAddr::new(ip, url.port));
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((url.host.as_str(), url.port))
        .await
        .map_err(|_| "hook host resolution failed")?
        .collect();
    if addrs.is_empty() {
        return Err("hook host resolution failed");
    }
    for addr in &addrs {
        classify_ip(addr.ip(), allow_private)?;
    }
    Ok(addrs[0])
}

struct HookResponse {
    status: u16,
    body: Vec<u8>,
    content_type: Option<String>,
}

/// One hook call with manual redirect revalidation: each
/// hop re-resolves, re-validates, re-pins. Redirects
/// follow Go's client shape for POST: 301/302/303 become
/// GET without body, 307/308 keep method + body.
async fn call_hook(hook: &HookConfig, payload: &[u8]) -> Result<HookResponse, &'static str> {
    let allow_private = allow_private_from_env();
    let deadline = Instant::now() + Duration::from_millis(hook.timeout_ms);
    let mut url_text = hook.url.clone();
    let mut method_post = true;
    for hop in 0..=MAX_REDIRECTS {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or("hook timed out")?;
        let url = parse_hook_url(&url_text)?;
        let pinned = tokio::time::timeout(remaining, resolve_pinned(&url, allow_private))
            .await
            .map_err(|_| "hook timed out")??;
        // Plain client: no fingerprint emulation, no proxy,
        // no auto-redirect, dial pinned to the validated
        // address while Host/SNI keep the URL hostname.
        let mut builder = wreq::Client::builder()
            .redirect(wreq::redirect::Policy::none())
            .no_proxy()
            .http1_only()
            .connect_timeout(remaining)
            .timeout(remaining);
        if url.host.parse::<IpAddr>().is_err() {
            builder = builder.resolve(url.host.clone(), pinned);
        }
        let client = builder.build().map_err(|_| "hook client build failed")?;
        let request = if method_post {
            client
                .post(&url.full)
                .header("content-type", "application/json")
                .body(payload.to_vec())
        } else {
            client.get(&url.full)
        };
        let response = request
            .timeout(remaining)
            .send()
            .await
            .map_err(|_| "hook call failed")?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        if matches!(status, 301 | 302 | 303 | 307 | 308)
            && let Some(location) = location
        {
            if hop == MAX_REDIRECTS {
                return Err("hook redirect limit exceeded");
            }
            if matches!(status, 301..=303) {
                method_post = false;
            }
            url_text = resolve_redirect(&url, &location);
            continue;
        }
        let mut body = response
            .bytes()
            .await
            .map_err(|_| "hook response read failed")?
            .to_vec();
        body.truncate(MAX_HOOK_RESPONSE_BYTES);
        return Ok(HookResponse {
            status,
            body,
            content_type,
        });
    }
    Err("hook redirect limit exceeded")
}

/// Correlation fields every envelope carries.
#[derive(Debug, Clone, Default)]
pub struct HookContext {
    pub request_id: String,
    pub api_key_id: String,
    pub model: String,
}

fn audit(stage: &str, index: usize, outcome: &str, status: u16, started: Instant) {
    // Audit row: stage/index/outcome/status/latency only.
    // Never the URL (token carrier), headers, or body.
    tracing::info!(
        hook_stage = stage,
        hook_index = index,
        hook_outcome = outcome,
        hook_status = status,
        hook_latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "operator hook"
    );
}

/// Run one stage over `body` (raw JSON bytes). Returns the
/// possibly-mutated body, or the stage refusal. Mirrors
/// Go `runStage` decision table exactly:
/// - transport/SSRF/timeout/5xx/3xx-unfollowed failure:
///   fail-open, or 503 when `blocking`;
/// - pre 4xx: verdict relayed verbatim, terminal;
/// - 2xx empty: observe; 2xx JSON object: mutation
///   chained; 2xx non-object: ignored;
/// - non-JSON input body: stage skipped (fail-open).
pub async fn run_stage(
    stage: &str,
    hooks: &[HookConfig],
    ctx: &HookContext,
    body: Vec<u8>,
) -> Result<Vec<u8>, HookRejection> {
    if hooks.is_empty() {
        return Ok(body);
    }
    let Ok(body_value) = serde_json::from_slice::<Value>(&body) else {
        tracing::warn!(
            hook_stage = stage,
            "hook payload is not valid JSON, stage skipped"
        );
        return Ok(body);
    };
    let mut body = body;
    // Go hookEnvelope field order: stage, request_id,
    // api_key_id, model (omitempty), body.
    let mut envelope = Map::new();
    envelope.insert("stage".to_string(), json!(stage));
    envelope.insert("request_id".to_string(), json!(ctx.request_id));
    envelope.insert("api_key_id".to_string(), json!(ctx.api_key_id));
    if !ctx.model.is_empty() {
        envelope.insert("model".to_string(), json!(ctx.model));
    }
    envelope.insert("body".to_string(), body_value);
    let mut envelope = Value::Object(envelope);
    for (index, hook) in hooks.iter().enumerate() {
        let payload = envelope.to_string().into_bytes();
        let started = Instant::now();
        match call_hook(hook, &payload).await {
            Err(cause) => {
                audit(stage, index, "failed", 0, started);
                if hook.blocking {
                    return Err(failure_rejection(stage, index, cause));
                }
                tracing::warn!(
                    hook_stage = stage,
                    hook_index = index,
                    hook_cause = cause,
                    "hook failed, failing open"
                );
            }
            Ok(resp) if stage == STAGE_PRE && (400..500).contains(&resp.status) => {
                audit(stage, index, "verdict", resp.status, started);
                return Err(HookRejection {
                    status: resp.status,
                    body: resp.body,
                    content_type: resp.content_type,
                    kind: "hook_rejected",
                });
            }
            Ok(resp) if (200..300).contains(&resp.status) => {
                if resp.body.is_empty() {
                    audit(stage, index, "observe", resp.status, started);
                    continue;
                }
                if let Ok(mutated @ Value::Object(_)) = serde_json::from_slice::<Value>(&resp.body)
                {
                    audit(stage, index, "mutated", resp.status, started);
                    body = resp.body;
                    envelope["body"] = mutated;
                } else {
                    audit(stage, index, "mutation_ignored", resp.status, started);
                    tracing::warn!(
                        hook_stage = stage,
                        hook_index = index,
                        hook_status = resp.status,
                        "hook mutation is not a JSON object, ignored"
                    );
                }
            }
            Ok(resp) => {
                audit(stage, index, "failed", resp.status, started);
                if hook.blocking {
                    return Err(failure_rejection(
                        stage,
                        index,
                        &format!("hook answered {}", resp.status),
                    ));
                }
                tracing::warn!(
                    hook_stage = stage,
                    hook_index = index,
                    hook_status = resp.status,
                    "hook answered with an error status, failing open"
                );
            }
        }
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn ssrf_classification() {
        // Loopback always allowed (operator local service).
        assert!(classify_ip(ip("127.0.0.1"), false).is_ok());
        assert!(classify_ip(ip("::1"), false).is_ok());
        assert!(classify_ip(ip("::ffff:127.0.0.1"), false).is_ok());
        // Metadata + link-local always blocked, even with
        // private networking allowed.
        for blocked in [
            "169.254.169.254",
            "169.254.1.1",
            "100.100.100.200",
            "fe80::1",
            "fd00:ec2::254",
            "0.0.0.0",
            "::",
            "224.0.0.1",
            "::ffff:169.254.169.254",
        ] {
            assert!(classify_ip(ip(blocked), true).is_err(), "{blocked}");
        }
        // Private blocked by default, allowed with env.
        for private in [
            "10.0.0.5",
            "172.16.1.1",
            "192.168.1.1",
            "100.64.1.1",
            "fd00::1",
        ] {
            assert!(classify_ip(ip(private), false).is_err(), "{private}");
            assert!(classify_ip(ip(private), true).is_ok(), "{private}");
        }
        assert!(classify_ip(ip("8.8.8.8"), false).is_ok());
        assert!(metadata_hostname("metadata.google.internal"));
        assert!(metadata_hostname("Metadata."));
        assert!(!metadata_hostname("hooks.example.com"));
    }

    #[test]
    fn url_parse_and_redirect() {
        let url = parse_hook_url("http://127.0.0.1:9999/hook?token=x").unwrap();
        assert_eq!(url.host, "127.0.0.1");
        assert_eq!(url.port, 9999);
        assert_eq!(url.path_query, "/hook?token=x");
        assert!(parse_hook_url("file:///etc/passwd").is_err());
        assert!(parse_hook_url("http://user:pass@127.0.0.1/").is_err());
        assert!(parse_hook_url("127.0.0.1/hook").is_err());
        let v6 = parse_hook_url("https://[::1]/h").unwrap();
        assert_eq!((v6.host.as_str(), v6.port), ("::1", 443));
        assert_eq!(
            resolve_redirect(&url, "/other"),
            "http://127.0.0.1:9999/other"
        );
        assert_eq!(resolve_redirect(&url, "next"), "http://127.0.0.1:9999/next");
        assert_eq!(
            resolve_redirect(&url, "http://169.254.169.254/latest"),
            "http://169.254.169.254/latest"
        );
    }

    #[test]
    fn parse_lists_shape() {
        let raw: Map<String, Value> = serde_json::from_value(json!({
            "preCallHooks": [
                {"url": " http://127.0.0.1:1/a ", "timeoutMs": 999_999, "blocking": true},
                {"url": ""},
                {"timeoutMs": 5},
                "junk"
            ],
            "postCallHooks": [{"url": "https://hooks.example.com/x"}]
        }))
        .unwrap();
        let lists = from_raw(&raw);
        assert_eq!(lists.pre.len(), 1);
        assert_eq!(lists.pre[0].timeout_ms, MAX_TIMEOUT_MS);
        assert!(lists.pre[0].blocking);
        assert_eq!(lists.post[0].timeout_ms, DEFAULT_TIMEOUT_MS);
        assert!(doctor_line(&lists).contains("pre 1 post 1"));
        assert!(doctor_line(&HookLists::default()).contains("none configured"));
    }

    /// Decision-table invariants over synthetic hook
    /// outcomes, exercised through a loopback server:
    /// mutation chaining, non-object ignored, verdict,
    /// fail-open vs blocking. Deterministic LCG fuzz over
    /// status/body shapes asserts the stage never panics,
    /// never returns a non-object mutation, and a verdict
    /// is always terminal.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // decision table + fuzz in one fixture
    async fn stage_decision_table_and_fuzz() {
        use std::io::{Read, Write};
        // One-shot loopback hook server: answers each
        // connection with the next queued response.
        fn serve(responses: Vec<(u16, &'static str)>) -> String {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            std::thread::spawn(move || {
                for (status, body) in responses {
                    let Ok((mut stream, _)) = listener.accept() else {
                        return;
                    };
                    let mut buf = [0u8; 8192];
                    let _ = stream.read(&mut buf);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
            format!("http://{addr}/hook?token=secret-token")
        }
        let ctx = HookContext {
            request_id: "req-1".to_string(),
            api_key_id: "key-1".to_string(),
            model: "big-pickle".to_string(),
        };
        let hook = |url: String, blocking: bool| HookConfig {
            url,
            timeout_ms: 2_000,
            blocking,
        };
        // Mutation chain: second hook sees first mutation.
        let url = serve(vec![
            (200, r#"{"model":"m","step":1}"#),
            (200, r#"{"model":"m","step":2}"#),
        ]);
        let out = run_stage(
            STAGE_PRE,
            &[hook(url.clone(), false), hook(url, false)],
            &ctx,
            br#"{"model":"m"}"#.to_vec(),
        )
        .await
        .unwrap();
        assert_eq!(out, br#"{"model":"m","step":2}"#.to_vec());
        // Non-object mutation ignored, original stands.
        let url = serve(vec![(200, "[1,2]"), (200, r#""text""#), (204, "")]);
        let out = run_stage(
            STAGE_PRE,
            &[
                hook(url.clone(), false),
                hook(url.clone(), false),
                hook(url, false),
            ],
            &ctx,
            br#"{"model":"m"}"#.to_vec(),
        )
        .await
        .unwrap();
        assert_eq!(out, br#"{"model":"m"}"#.to_vec());
        // Pre verdict verbatim terminal.
        let url = serve(vec![(403, r#"{"error":"no"}"#)]);
        let err = run_stage(STAGE_PRE, &[hook(url, false)], &ctx, b"{}".to_vec())
            .await
            .unwrap_err();
        assert_eq!((err.status, err.kind), (403, "hook_rejected"));
        assert_eq!(err.body, br#"{"error":"no"}"#.to_vec());
        // Post 4xx is infra failure, not verdict: fail-open
        // passes, blocking withholds with 503 hook_error.
        let url = serve(vec![(403, "no"), (500, "boom")]);
        let out = run_stage(
            STAGE_POST,
            &[hook(url.clone(), false)],
            &ctx,
            b"{}".to_vec(),
        )
        .await
        .unwrap();
        assert_eq!(out, b"{}".to_vec());
        let err = run_stage(STAGE_POST, &[hook(url, true)], &ctx, b"{}".to_vec())
            .await
            .unwrap_err();
        assert_eq!((err.status, err.kind), (503, "hook_error"));
        assert!(!String::from_utf8_lossy(&err.body).contains("secret-token"));
        // SSRF: metadata literal blocked before dial;
        // fail-open passes, blocking 503s, no URL in body.
        let meta = hook(
            "http://169.254.169.254/latest/meta-data?token=secret-token".to_string(),
            true,
        );
        let err = run_stage(STAGE_PRE, &[meta], &ctx, b"{}".to_vec())
            .await
            .unwrap_err();
        assert_eq!(err.status, 503);
        assert!(!String::from_utf8_lossy(&err.body).contains("169.254"));
        // Redirect to metadata revalidated + blocked.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let _ = write!(
                    stream,
                    "HTTP/1.1 302 X\r\nlocation: http://169.254.169.254/latest\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                );
            }
        });
        let err = run_stage(
            STAGE_PRE,
            &[hook(format!("http://{addr}/r"), true)],
            &ctx,
            b"{}".to_vec(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, 503);
        // Fuzz: random status/body shapes, invariants hold.
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let bodies: [&'static str; 6] = ["", "{}", r#"{"a":1}"#, "[1]", "null", "not json"];
        for _ in 0..240 {
            let status = [200u16, 201, 204, 301, 400, 403, 404, 500, 503][(next() % 9) as usize];
            let body = bodies[(next() % 6) as usize];
            let blocking = next() % 2 == 0;
            let stage = if next() % 2 == 0 {
                STAGE_PRE
            } else {
                STAGE_POST
            };
            let url = serve(vec![(status, body)]);
            let result =
                run_stage(stage, &[hook(url, blocking)], &ctx, br#"{"m":1}"#.to_vec()).await;
            match result {
                Ok(out) => {
                    // Returned body is always a JSON object.
                    assert!(matches!(
                        serde_json::from_slice::<Value>(&out),
                        Ok(Value::Object(_))
                    ));
                }
                Err(rejection) => {
                    if rejection.kind == "hook_rejected" {
                        assert_eq!(stage, STAGE_PRE);
                        assert!((400..500).contains(&rejection.status));
                    } else {
                        assert_eq!(rejection.status, 503);
                        assert!(blocking);
                    }
                    assert!(!String::from_utf8_lossy(&rejection.body).contains("secret-token"));
                }
            }
        }
    }
}
