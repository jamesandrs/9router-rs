//! Incremental streaming, all lanes: every upstream
//! attempt that can stream normalizes to chat SSE
//! incrementally (Zen chat/responses wire, Kilo,
//! custom openai/anthropic-compatible, Kiro
//! eventstream; combo
//! fallback/smart/sticky and the fusion final leg
//! commit the winning attempt live, panel legs stay
//! buffered by construction). Pre-commit failover
//! peeks the first decisive normalized frame before
//! the response is committed: an error frame, a
//! transport failure, or no decisive frame inside the
//! first-frame bound fails the attempt over exactly
//! like the buffered peek. After commit a bounded
//! mpsc channel carries chunks through the outbound
//! pipeline (guardrails hold-back, privacy restore,
//! lane encoder for messages/responses) with
//! backpressure — a slow client stalls the producer,
//! which stalls the upstream read; never an unbounded
//! buffer, never a fake drip.

use std::pin::Pin;
use std::task::{Context, Poll};

use futures_core::Stream;

use crate::{
    ActivityLeg, BTreeMap, ForwardError, SseFrameSplitter, TtValue, UpstreamReply, dashboard,
    forward_error,
};

/// First decisive frame bound for a live attempt,
/// measured from dial: the custom lane's existing 20s
/// first-byte bound extended to the first frame (a
/// thinking upstream that sends headers/keepalives but
/// no frame fails over instead of holding the caller).
/// Live streams carry no wreq total timeout (a long
/// generation past 120s was cut as "upstream ended");
/// the producer idle/total bounds below govern instead.
/// Buffered attempts keep the 120s total bound.
pub(crate) const FIRST_FRAME_SECONDS: u64 = 20;
/// Disable-fallback first-frame bound: with no other
/// model/account to fail over to, ending a thinking
/// upstream (`TokenHarbor`) at 20s only surfaces the
/// failure — hold for the frame instead.
pub(crate) const FIRST_FRAME_SECONDS_NO_FALLBACK: u64 = 120;

/// First-frame deadline from dial for one attempt.
#[must_use]
pub(crate) fn first_frame_deadline(
    dial_started: tokio::time::Instant,
    disable_fallback: bool,
) -> tokio::time::Instant {
    dial_started
        + std::time::Duration::from_secs(if disable_fallback {
            FIRST_FRAME_SECONDS_NO_FALLBACK
        } else {
            FIRST_FRAME_SECONDS
        })
}

/// Pre-response connect failures (DNS/TCP/TLS/proxy)
/// retry on a fresh client this many extra times on
/// the same model/account/endpoint before surfacing:
/// one transient dial failure (mobile/VPN egress)
/// must not end the request or trigger model fallback.
/// Warp lanes rotate egress instead of same-egress
/// retry. Post-headers/body failures never retry —
/// the upstream may already be generating.
pub(crate) const CONNECT_RETRIES: usize = 2;

/// Connect redials allowed for one attempt:
/// disable-fallback is strict one attempt (first
/// model only, its error surfaces), so no redial.
#[must_use]
pub(crate) fn connect_retries(disable_fallback: bool) -> usize {
    if disable_fallback { 0 } else { CONNECT_RETRIES }
}

/// Backoff before connect retry `attempt` (0-based).
#[must_use]
pub(crate) fn connect_retry_delay(attempt: usize) -> std::time::Duration {
    std::time::Duration::from_millis(if attempt == 0 { 200 } else { 600 })
}

/// Whether a wreq failure happened before any response
/// (safe to redial the identical request).
#[must_use]
pub(crate) fn is_connect_failure(error: &wreq::Error) -> bool {
    error.is_connect() || error.is_dns() || error.is_proxy_connect()
}

/// Transport failure label without the request URL
/// (custom base URLs are operator-private): the kind
/// the operator needs to tell DNS from TLS from proxy.
#[must_use]
pub(crate) fn transport_label(error: &wreq::Error) -> &'static str {
    if error.is_dns() {
        "dns"
    } else if error.is_proxy_connect() {
        "proxy connect"
    } else if error.is_timeout() {
        "timeout"
    } else if error.is_connection_reset() {
        "connection reset"
    } else if error.is_connect() {
        "connect"
    } else {
        "transport"
    }
}

/// Full error chain for public-URL lanes (Zen): the
/// top string alone ("client error (Connect)") hid
/// whether DNS, TCP, TLS, or the proxy failed.
#[must_use]
pub(crate) fn error_chain(error: &wreq::Error) -> String {
    use std::error::Error as _;
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !cause_text.is_empty() && !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}
/// Peek cap: buffered `peek_stream_error` scans 64KiB;
/// a stream with no decisive frame inside the cap
/// commits as-is (the buffered peek also gives up
/// there and passes the body through).
const PEEK_CAP_BYTES: usize = 65_536;
/// Committed channel bound: 16 chunks of at most
/// 64KiB queued — at most ~1MiB between upstream and
/// client, then backpressure.
const CHANNEL_CAPACITY: usize = 16;
const SEND_PIECE_BYTES: usize = 65_536;
/// Whole-body drain cap (guardrail-switch drain, non-SSE
/// peek drain): beyond this the attempt fails named
/// instead of buffering an unbounded upstream body.
const DRAIN_CAP_BYTES: usize = 32 * 1024 * 1024;
/// Committed-producer bounds for non-wreq transforms
/// (Kiro/custom), which have no transport
/// total timeout: no chunk for the idle bound, or a
/// stream past the total bound, ends with the lane
/// terminal instead of holding client + permit forever.
/// Keepalive chunks reset the idle bound.
/// 180s: thinking pauses (`TokenHarbor`) past 60s were
/// killed mid-stream despite client keepalives.
const PRODUCER_IDLE_SECONDS: u64 = 180;
/// SSE comment keepalive while the upstream stalls
/// post-commit (`TokenHarbor` thinking pauses): without
/// bytes the client's own idle timeout drops the
/// connection and the leg records 499
/// `client_disconnected` even though the upstream was
/// still working. Comments are ignored by every SSE
/// lane encoder/client; they do not reset the upstream
/// idle bound above.
const KEEPALIVE_SECONDS: u64 = 15;
const PRODUCER_TOTAL_SECONDS: u64 = 1800;

/// Upstream chunk stream, errors already flattened to a
/// fixed string (a wreq error would embed the
/// operator-private custom base URL).
pub(crate) type ChunkStream = Pin<Box<dyn Stream<Item = Result<bytes::Bytes, String>> + Send>>;

/// A committed live reply: first decisive frame already
/// peeked good, `prefix` is every byte read while
/// peeking (keepalives included, replayed first).
pub(crate) struct LiveReply {
    pub(crate) status: u16,
    pub(crate) content_type: Option<String>,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) prefix: Vec<u8>,
    /// Prefix already run through the outbound
    /// pipeline at commit (sent verbatim; empty =
    /// producer pipelines the prefix itself).
    pub(crate) prefix_out: Vec<u8>,
    pub(crate) prefix_pipelined: bool,
    pub(crate) model_id: String,
    pub(crate) source: String,
    pub(crate) connection_id: String,
    pub(crate) body: ChunkStream,
    /// Fusion panel legs recorded with the final leg.
    pub(crate) extra_activity: Vec<ActivityLeg>,
    /// This attempt's provider dial went through the
    /// Warp egress (stamped at dispatch, `send_once`).
    pub(crate) warp_routed: bool,
    pub(crate) egress: crate::forward::auth::EgressAttribution,
    /// Exact provider request this attempt dialed.
    pub(crate) provider_request_payload: String,
    pub(crate) provider_request_headers: BTreeMap<String, String>,
    /// Live raw-provider-response capture slot (filled
    /// by the lane transform wrapper while streaming).
    pub(crate) provider_capture: Option<crate::ProviderCapture>,
}

/// One attempt outcome: buffered whole-body (the
/// historical shape every judge/failover leg consumes)
/// or a committed live stream.
pub(crate) enum SendOutcome {
    Buffered(Box<UpstreamReply>),
    Live(Box<LiveReply>),
}

impl SendOutcome {
    /// Drain a live reply back to buffered (guardrails
    /// switched on mid-flight: whole-body judging must
    /// still see the whole reply before any byte is
    /// committed to the client). A mid-drain transport
    /// failure is the buffered 502, never a partial 200.
    pub(crate) async fn drain_buffered(self) -> Result<UpstreamReply, Box<ForwardError>> {
        match self {
            Self::Buffered(reply) => Ok(*reply),
            Self::Live(live) => {
                let LiveReply {
                    status,
                    content_type,
                    headers,
                    prefix,
                    model_id,
                    source,
                    connection_id,
                    mut body,
                    extra_activity,
                    warp_routed,
                    provider_request_payload,
                    provider_request_headers,
                    ..
                } = *live;
                let mut collected = prefix;
                loop {
                    match next_chunk(&mut body).await {
                        Some(Ok(chunk)) => {
                            if collected.len() + chunk.len() > DRAIN_CAP_BYTES {
                                let mut error = forward_error(
                                    502,
                                    "upstream stream exceeded drain cap".to_string(),
                                );
                                error.model = model_id;
                                error.source = source;
                                error.connection_id = connection_id;
                                error.warp_routed = warp_routed;
                                error.provider_request_payload = provider_request_payload;
                                error.provider_request_headers = provider_request_headers;
                                return Err(error);
                            }
                            collected.extend_from_slice(&chunk);
                        }
                        Some(Err(_)) => {
                            let mut error =
                                forward_error(502, "upstream stream read failed".to_string());
                            error.model = model_id;
                            error.source = source;
                            error.connection_id = connection_id;
                            error.warp_routed = warp_routed;
                            error.provider_request_payload = provider_request_payload;
                            error.provider_request_headers = provider_request_headers;
                            return Err(error);
                        }
                        None => break,
                    }
                }
                Ok(UpstreamReply {
                    status,
                    content_type,
                    headers,
                    body: collected,
                    model_id,
                    source,
                    connection_id,
                    responses_wire: false,
                    extra_activity,
                    guardrail_stream_block: false,
                    warp: crate::WarpMark::new(false, warp_routed),
                    egress: crate::EgressAttribution::default(),
                    provider_request_payload,
                    provider_request_headers,
                    provider_response_payload: String::new(),
                })
            }
        }
    }
}

/// Live eligibility, judged once at ingress: only
/// `stream:true` matters now — guardrails, privacy
/// restore and post hooks are handled by the outbound
/// pipeline (post hooks skip SSE bodies, buffered
/// parity). Conditions ride as bits so each stays
/// named at the call site.
#[derive(Clone, Copy, Default)]
pub(crate) struct LiveEligibility(u8);

impl LiveEligibility {
    const STREAM_REQUESTED: u8 = 1 << 0;
    const GUARDRAILS_ON: u8 = 1 << 1;
    const PRIVACY_ACTIVE: u8 = 1 << 2;
    const MASK_ALLOW_ACTIVE: u8 = 1 << 3;
    const POST_HOOKS: u8 = 1 << 4;

    fn set(mut self, bit: u8, yes: bool) -> Self {
        if yes {
            self.0 |= bit;
        }
        self
    }

    #[must_use]
    pub(crate) fn stream_requested(self, yes: bool) -> Self {
        self.set(Self::STREAM_REQUESTED, yes)
    }

    #[must_use]
    pub(crate) fn guardrails_on(self, yes: bool) -> Self {
        self.set(Self::GUARDRAILS_ON, yes)
    }

    #[must_use]
    pub(crate) fn privacy_active(self, yes: bool) -> Self {
        self.set(Self::PRIVACY_ACTIVE, yes)
    }

    #[must_use]
    pub(crate) fn mask_allow_active(self, yes: bool) -> Self {
        self.set(Self::MASK_ALLOW_ACTIVE, yes)
    }

    #[must_use]
    pub(crate) fn post_hooks(self, yes: bool) -> Self {
        self.set(Self::POST_HOOKS, yes)
    }
}

#[must_use]
pub(crate) fn live_eligible(eligibility: LiveEligibility) -> bool {
    eligibility.0 & LiveEligibility::STREAM_REQUESTED != 0
}

async fn next_chunk(stream: &mut ChunkStream) -> Option<Result<bytes::Bytes, String>> {
    std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)).await
}

/// wreq response body as a [`ChunkStream`]
/// (`bytes_stream`, the `stream` feature). Status and
/// headers must be read before this consumes the
/// response.
pub(crate) fn wreq_chunk_stream(response: wreq::Response) -> ChunkStream {
    struct Mapped {
        inner: Pin<Box<dyn Stream<Item = wreq::Result<bytes::Bytes>> + Send>>,
    }
    impl Stream for Mapped {
        type Item = Result<bytes::Bytes, String>;
        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            match self.inner.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => Poll::Ready(Some(Ok(chunk))),
                Poll::Ready(Some(Err(_))) => {
                    Poll::Ready(Some(Err("upstream stream read failed".to_string())))
                }
                Poll::Ready(None) => Poll::Ready(None),
                Poll::Pending => Poll::Pending,
            }
        }
    }
    Box::pin(Mapped {
        inner: Box::pin(response.bytes_stream()),
    })
}

/// Peek a normalized stream into a live/buffered
/// outcome (shared Zen/Kiro commit).
///
/// # Errors
/// Transport/first-frame failure message.
/// Classified live peek: error frame stays distinct so
/// Warp lanes can rotate before the first client byte
/// instead of committing a 200 error frame.
pub(crate) enum PeekLive {
    Outcome(SendOutcome),
    ErrorFrame(Vec<u8>),
    Failed(String),
}

pub(crate) async fn peek_live_classified(
    normalized: ChunkStream,
    status: u16,
    headers: BTreeMap<String, String>,
    model_id: &str,
    source: &str,
    connection_id: &str,
    deadline: tokio::time::Instant,
) -> PeekLive {
    match peek_first_frame(normalized, Some("text/event-stream"), deadline).await {
        Peek::Live { prefix, body } => PeekLive::Outcome(SendOutcome::Live(Box::new(LiveReply {
            status,
            content_type: Some("text/event-stream".to_string()),
            headers,
            prefix,
            prefix_out: Vec::new(),
            prefix_pipelined: false,
            model_id: model_id.to_string(),
            source: source.to_string(),
            connection_id: connection_id.to_string(),
            body,
            extra_activity: Vec::new(),
            warp_routed: false,
            egress: crate::EgressAttribution::default(),
            provider_request_payload: String::new(),
            provider_request_headers: std::collections::BTreeMap::new(),
            provider_capture: None,
        }))),
        Peek::Buffered(body) => PeekLive::Outcome(SendOutcome::Buffered(Box::new(UpstreamReply {
            status,
            content_type: Some("text/event-stream".to_string()),
            headers,
            body,
            model_id: model_id.to_string(),
            source: source.to_string(),
            connection_id: connection_id.to_string(),
            responses_wire: false,
            extra_activity: Vec::new(),
            guardrail_stream_block: false,
            warp: crate::WarpMark::new(false, false),
            egress: crate::EgressAttribution::default(),
            provider_request_payload: String::new(),
            provider_request_headers: std::collections::BTreeMap::new(),
            provider_response_payload: String::new(),
        }))),
        Peek::ErrorFrame(body) => PeekLive::ErrorFrame(body),
        Peek::Failed(message) => PeekLive::Failed(message),
    }
}

pub(crate) async fn peek_live_outcome(
    normalized: ChunkStream,
    status: u16,
    headers: BTreeMap<String, String>,
    model_id: &str,
    source: &str,
    connection_id: &str,
    deadline: tokio::time::Instant,
) -> Result<SendOutcome, String> {
    match peek_first_frame(normalized, Some("text/event-stream"), deadline).await {
        Peek::Live { prefix, body } => Ok(SendOutcome::Live(Box::new(LiveReply {
            status,
            content_type: Some("text/event-stream".to_string()),
            headers,
            prefix,
            prefix_out: Vec::new(),
            prefix_pipelined: false,
            model_id: model_id.to_string(),
            source: source.to_string(),
            connection_id: connection_id.to_string(),
            body,
            extra_activity: Vec::new(),
            warp_routed: false,
            egress: crate::EgressAttribution::default(),
            provider_request_payload: String::new(),
            provider_request_headers: std::collections::BTreeMap::new(),
            provider_capture: None,
        }))),
        Peek::Buffered(body) | Peek::ErrorFrame(body) => {
            Ok(SendOutcome::Buffered(Box::new(UpstreamReply {
                status,
                content_type: Some("text/event-stream".to_string()),
                headers,
                body,
                model_id: model_id.to_string(),
                source: source.to_string(),
                connection_id: connection_id.to_string(),
                responses_wire: false,
                extra_activity: Vec::new(),
                guardrail_stream_block: false,
                warp: crate::WarpMark::new(false, false),
                egress: crate::EgressAttribution::default(),
                provider_request_payload: String::new(),
                provider_request_headers: std::collections::BTreeMap::new(),
                provider_response_payload: String::new(),
            })))
        }
        Peek::Failed(message) => Err(message),
    }
}

/// Drain a chunk stream bounded (error bodies).
pub(crate) async fn drain_bounded(mut body: ChunkStream, cap: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while out.len() < cap {
        match next_chunk(&mut body).await {
            Some(Ok(chunk)) => out.extend_from_slice(&chunk[..chunk.len().min(cap - out.len())]),
            _ => break,
        }
    }
    out
}

/// Incremental byte transform normalizing one
/// upstream wire to chat SSE (Zen responses decoder +
/// tool filter, anthropic-compatible decoder, Kiro
/// eventstream decoder).
/// `push` may emit nothing (partial frame held);
/// `finish` flushes the terminal frames or names an
/// empty/error completion as an error frame.
pub(crate) trait ByteTransform: Send {
    fn push(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String>;
    fn finish(&mut self) -> Result<Vec<u8>, String>;
}

/// Wrap a raw upstream chunk stream in a
/// [`ByteTransform`]: output chunks are emitted as
/// soon as the transform produces them (backpressure
/// preserved — the raw stream is only polled when the
/// consumer wants more and no output is queued).
pub(crate) fn transform_stream(
    body: ChunkStream,
    transform: Box<dyn ByteTransform>,
) -> ChunkStream {
    struct Transformed {
        inner: ChunkStream,
        transform: Box<dyn ByteTransform>,
        pending: std::collections::VecDeque<Result<bytes::Bytes, String>>,
        done: bool,
    }
    impl Stream for Transformed {
        type Item = Result<bytes::Bytes, String>;
        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            loop {
                if let Some(item) = self.pending.pop_front() {
                    return Poll::Ready(Some(item));
                }
                if self.done {
                    return Poll::Ready(None);
                }
                match self.inner.as_mut().poll_next(cx) {
                    Poll::Ready(Some(Ok(chunk))) => match self.transform.push(&chunk) {
                        Ok(out) if !out.is_empty() => {
                            self.pending.push_back(Ok(bytes::Bytes::from(out)));
                        }
                        Ok(_) => {}
                        Err(message) => {
                            self.done = true;
                            self.pending.push_back(Err(message));
                        }
                    },
                    Poll::Ready(Some(Err(message))) => {
                        self.done = true;
                        self.pending.push_back(Err(message));
                    }
                    Poll::Ready(None) => {
                        self.done = true;
                        match self.transform.finish() {
                            Ok(out) if !out.is_empty() => {
                                self.pending.push_back(Ok(bytes::Bytes::from(out)));
                            }
                            Ok(_) => {}
                            Err(message) => self.pending.push_back(Err(message)),
                        }
                    }
                    Poll::Pending => return Poll::Pending,
                }
            }
        }
    }
    Box::pin(Transformed {
        inner: body,
        transform,
        pending: std::collections::VecDeque::new(),
        done: false,
    })
}

/// Wrap a raw upstream stream so every chunk is also
/// recorded into the provider capture slot (raw
/// provider JSON/SSE before lane decoding).
pub(crate) fn capture_stream(body: ChunkStream, capture: crate::ProviderCapture) -> ChunkStream {
    struct Captured {
        inner: ChunkStream,
        capture: crate::ProviderCapture,
    }
    impl Stream for Captured {
        type Item = Result<bytes::Bytes, String>;
        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            let item = self.inner.as_mut().poll_next(cx);
            if let Poll::Ready(Some(Ok(chunk))) = &item {
                crate::capture_provider_response(&self.capture, chunk);
            }
            item
        }
    }
    Box::pin(Captured {
        inner: body,
        capture,
    })
}

/// Pre-commit peek verdict over the first decisive
/// frame.
pub(crate) enum Peek {
    /// First decisive frame is usable: commit live,
    /// replaying `prefix` first.
    Live { prefix: Vec<u8>, body: ChunkStream },
    /// Not an SSE stream (JSON/HTML/plain) or EOF before
    /// any frame: whole body, buffered judging/raise
    /// parity.
    Buffered(Vec<u8>),
    /// Error frame before any choices/type frame:
    /// pre-commit failover, body is the peeked prefix
    /// for the buffered stream-error judge. The upstream
    /// stream is dropped (closed) uncommitted.
    ErrorFrame(Vec<u8>),
    /// Transport failure or first-frame deadline before
    /// a decisive frame: attempt failure, fail over.
    Failed(String),
}

enum FrameVerdict {
    Commit,
    ErrorFrame,
    KeepPeeking,
}

/// Judge complete frames in `buf`, mirroring buffered
/// `peek_stream_error`: keepalive/no-data frames and
/// frames with neither `choices` nor `type` do not
/// decide; an error frame decides against; `[DONE]`,
/// `choices`, `type`, or unparseable data decide for.
fn judge_frames(splitter: &mut SseFrameSplitter, chunk: &[u8]) -> FrameVerdict {
    for frame in splitter.push_bytes(chunk) {
        let Some(data) = crate::frame_data(&frame) else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            return FrameVerdict::Commit;
        }
        let Ok(value) = TtValue::parse(data) else {
            return FrameVerdict::Commit;
        };
        if !router_translator::responses_endpoint::sse_error_message(&value).is_empty() {
            return FrameVerdict::ErrorFrame;
        }
        if value.get("choices").is_some() || value.get("type").and_then(TtValue::as_str).is_some() {
            return FrameVerdict::Commit;
        }
    }
    FrameVerdict::KeepPeeking
}

/// Whether the bytes so far can still be SSE: after an
/// optional BOM/blank lines the first line must start
/// with an SSE field (`data:`/`event:`/`id:`/`retry:`/
/// comment `:`) or be a prefix of one. JSON (`{`) and
/// HTML (`<`) decide against immediately.
fn looks_like_sse_prefix(buf: &[u8]) -> bool {
    let mut rest = buf;
    if [0xEF, 0xBB, 0xBF].starts_with(rest) {
        return true; // split BOM: keep peeking
    }
    if rest.starts_with(&[0xEF, 0xBB, 0xBF]) {
        rest = &rest[3..];
    }
    while rest.first().is_some_and(|b| matches!(b, b'\n' | b'\r')) {
        rest = &rest[1..];
    }
    if rest.is_empty() {
        return true;
    }
    ["data:", "event:", "id:", "retry:", ":"]
        .iter()
        .any(|field| rest.starts_with(field.as_bytes()) || field.as_bytes().starts_with(rest))
}

/// Drain the rest of a non-SSE body (buffered parity:
/// no first-frame deadline, the wreq total timeout
/// still applies).
async fn drain_rest(mut body: ChunkStream, mut buf: Vec<u8>) -> Peek {
    loop {
        match tokio::time::timeout(
            std::time::Duration::from_secs(PRODUCER_IDLE_SECONDS),
            next_chunk(&mut body),
        )
        .await
        {
            Ok(Some(Ok(chunk))) => {
                if buf.len() + chunk.len() > DRAIN_CAP_BYTES {
                    return Peek::Failed("upstream stream exceeded drain cap".to_string());
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(Some(Err(message))) => return Peek::Failed(message),
            Ok(None) => return Peek::Buffered(buf),
            Err(_) => return Peek::Failed("upstream stream idle timeout".to_string()),
        }
    }
}

/// Replay split-off peek remainder bytes before `body`.
fn prepend_chunk(head: bytes::Bytes, body: ChunkStream) -> ChunkStream {
    struct Prepend {
        head: Option<bytes::Bytes>,
        body: ChunkStream,
    }
    impl Stream for Prepend {
        type Item = Result<bytes::Bytes, String>;
        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            if let Some(head) = self.head.take() {
                return Poll::Ready(Some(Ok(head)));
            }
            self.body.as_mut().poll_next(cx)
        }
    }
    Box::pin(Prepend {
        head: Some(head),
        body,
    })
}

/// Peek the first decisive frame before committing.
/// `deadline` bounds dial-to-decisive-frame; a JSON
/// content type never peeks (envelope/raise judging is
/// whole-body).
pub(crate) async fn peek_first_frame(
    mut body: ChunkStream,
    content_type: Option<&str>,
    deadline: tokio::time::Instant,
) -> Peek {
    if content_type.is_some_and(|ct| ct.contains("json")) {
        return drain_rest(body, Vec::new()).await;
    }
    let mut buf: Vec<u8> = Vec::new();
    let mut splitter = SseFrameSplitter::new();
    // Bytes past the peek cap split off one huge chunk;
    // replayed before the body on commit/drain so no
    // byte is lost and the peek buffer never exceeds
    // the cap by a whole chunk.
    let mut remainder: Option<bytes::Bytes> = None;
    loop {
        if !buf.is_empty() && !looks_like_sse_prefix(&buf) {
            let body = match remainder.take() {
                Some(head) => prepend_chunk(head, body),
                None => body,
            };
            return drain_rest(body, buf).await;
        }
        if buf.len() > PEEK_CAP_BYTES {
            // No decisive frame inside the buffered
            // peek cap: commit as-is, parity.
            let body = match remainder.take() {
                Some(head) => prepend_chunk(head, body),
                None => body,
            };
            return Peek::Live { prefix: buf, body };
        }
        match tokio::time::timeout_at(deadline, next_chunk(&mut body)).await {
            Ok(Some(Ok(chunk))) => {
                let room = (PEEK_CAP_BYTES + 1).saturating_sub(buf.len());
                let (head, tail) = if chunk.len() > room {
                    chunk.split_at(room)
                } else {
                    (&chunk[..], &[][..])
                };
                if !tail.is_empty() {
                    remainder = Some(bytes::Bytes::copy_from_slice(tail));
                }
                buf.extend_from_slice(head);
                match judge_frames(&mut splitter, head) {
                    FrameVerdict::Commit => {
                        let body = match remainder.take() {
                            Some(rest) => prepend_chunk(rest, body),
                            None => body,
                        };
                        return Peek::Live { prefix: buf, body };
                    }
                    FrameVerdict::ErrorFrame => return Peek::ErrorFrame(buf),
                    FrameVerdict::KeepPeeking => {}
                }
            }
            Ok(Some(Err(message))) => return Peek::Failed(message),
            Ok(None) => return Peek::Buffered(buf),
            Err(_) => {
                return Peek::Failed(format!(
                    "upstream first frame timeout after {FIRST_FRAME_SECONDS}s (stream)"
                ));
            }
        }
    }
}

/// What the producer learned by stream end, for the
/// activity/settlement record the buffered path writes
/// before responding. `error` is `(status, finish
/// reason)` for transport failure / client disconnect /
/// a post-commit provider error frame before any valid
/// finish (client outcome 502, log says so). An error
/// frame after a valid finish is dropped upstream of
/// here and records ok (completed tool stream).
pub(crate) struct LiveOutcome {
    pub(crate) usage: Option<dashboard::TokenUsage>,
    pub(crate) finish_reason: String,
    pub(crate) error: Option<(i64, &'static str)>,
    pub(crate) upstream_error: String,
    /// Outbound guardrails blocked mid-stream (the
    /// released prefix + lane terminal were sent).
    pub(crate) guardrail_block: bool,
    /// Non-empty upstream chunks received (prefix counts
    /// as one) for the detailed log.
    pub(crate) stream_chunks: i64,
    /// Client-bound bytes accumulated up to the store's
    /// payload bound (the store redacts/truncates).
    pub(crate) response_payload: String,
    /// Provider-stage bytes: raw upstream capture when
    /// the lane recorded it, else the normalized chat
    /// SSE fed into the outbound pipeline.
    pub(crate) provider_response_payload: String,
}

/// One outbound-pipeline step: bytes to send now and
/// whether guardrails blocked (terminal frames are
/// already included in `bytes`; upstream reading
/// stops).
pub(crate) struct PipelineOut {
    pub(crate) bytes: Vec<u8>,
    pub(crate) blocked: bool,
}

impl PipelineOut {
    pub(crate) fn pass(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            blocked: false,
        }
    }
}

/// Outbound pipeline over normalized chat SSE:
/// guardrails hold-back -> privacy restore -> lane
/// encoder (chat passthrough / Anthropic / Responses).
/// `finish` flushes hold-back + encoder terminal;
/// `fail` renders the lane terminal for a mid-stream
/// transport failure.
pub(crate) trait LivePipeline: Send {
    fn push(&mut self, bytes: &[u8]) -> PipelineOut;
    fn finish(&mut self) -> PipelineOut;
    fn fail(&mut self, _message: &str) -> Vec<u8> {
        b"data: {\"error\":{\"message\":\"upstream stream interrupted\",\"type\":\"api_error\"}}\n\ndata: [DONE]\n\n".to_vec()
    }
}

/// Chat-lane passthrough pipeline: guarantees the
/// `[DONE]` terminator (buffered transform parity).
#[derive(Default)]
#[cfg(test)]
pub(crate) struct ChatPipeline {
    saw_done: bool,
}

#[cfg(test)]
impl LivePipeline for ChatPipeline {
    fn push(&mut self, bytes: &[u8]) -> PipelineOut {
        if bytes.windows(6).any(|window| window == b"[DONE]") {
            self.saw_done = true;
        }
        PipelineOut::pass(bytes.to_vec())
    }

    fn finish(&mut self) -> PipelineOut {
        if self.saw_done {
            PipelineOut::pass(Vec::new())
        } else {
            self.saw_done = true;
            PipelineOut::pass(b"\ndata: [DONE]\n\n".to_vec())
        }
    }
}

/// Committed response body: the bounded mpsc receiver
/// as an actix streaming body.
pub(crate) struct MpscStream {
    rx: tokio::sync::mpsc::Receiver<Result<bytes::Bytes, std::io::Error>>,
}

impl Stream for MpscStream {
    type Item = Result<bytes::Bytes, std::io::Error>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

pub(crate) struct LiveResponse {
    pub(crate) status: u16,
    pub(crate) body: MpscStream,
}

/// Usage/finish/`[DONE]` scanning over frames as they
/// pass (the producer never holds the whole body).
#[derive(Default)]
struct FrameScan {
    splitter: SseFrameSplitter,
    usage: Option<dashboard::TokenUsage>,
    finish_reason: String,
    saw_done: bool,
    /// Post-commit provider error frame before any valid
    /// finish: client outcome is a 502, log must say so.
    error_message: String,
}

impl FrameScan {
    fn feed(&mut self, bytes: &[u8]) {
        for frame in self.splitter.push_bytes(bytes) {
            self.frame(&frame);
        }
    }
    fn finish(&mut self) {
        if let Some(rest) = self.splitter.finish() {
            self.frame(&rest);
        }
    }
    fn frame(&mut self, frame: &str) {
        let Some(data) = crate::frame_data(frame) else {
            return;
        };
        let data = data.trim();
        if data == "[DONE]" {
            self.saw_done = true;
            return;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(data) else {
            return;
        };
        if self.finish_reason.is_empty()
            && !self.saw_done
            && self.error_message.is_empty()
            && let Some(message) = value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(serde_json::Value::as_str)
                .filter(|message| !message.is_empty())
        {
            message.clone_into(&mut self.error_message);
        }
        if let Some(usage) = dashboard::extract_usage(&value) {
            self.usage = Some(usage);
        }
        if let Some(reason) = value
            .get("choices")
            .and_then(|choices| choices.get(0))
            .and_then(|choice| choice.get("finish_reason"))
            .and_then(serde_json::Value::as_str)
            .filter(|reason| !reason.is_empty())
        {
            reason.clone_into(&mut self.finish_reason);
        }
    }
}

/// Spawn the committed producer: prefix first, then
/// upstream chunks split to bounded pieces through the
/// bounded channel. Client disconnect (receiver
/// dropped) stops the upstream read promptly, even
/// while the upstream is stalled. `on_complete` runs
/// exactly once at producer end (activity, settlement,
/// permit release live there).
pub(crate) fn spawn_live(
    live: LiveReply,
    pipeline: Box<dyn LivePipeline>,
    on_complete: impl FnOnce(LiveOutcome) + Send + 'static,
) -> LiveResponse {
    let status = live.status;
    let (tx, rx) = tokio::sync::mpsc::channel(CHANNEL_CAPACITY);
    tokio::spawn(async move {
        // Producer panic isolation: on_complete (log +
        // permit release) must run even if produce panics.
        let joined = tokio::spawn(async move {
            produce(
                live,
                pipeline,
                &tx,
                std::time::Duration::from_secs(KEEPALIVE_SECONDS),
            )
            .await
        })
        .await;
        let outcome = match joined {
            Ok(outcome) => outcome,
            Err(_) => LiveOutcome {
                usage: None,
                finish_reason: "stream_error".to_string(),
                error: Some((502, "stream_error")),
                upstream_error: "stream producer panicked".to_string(),
                guardrail_block: false,
                stream_chunks: 0,
                response_payload: String::new(),
                provider_response_payload: String::new(),
            },
        };
        on_complete(outcome);
    });
    LiveResponse {
        status,
        body: MpscStream { rx },
    }
}

async fn send_pieces(
    tx: &tokio::sync::mpsc::Sender<Result<bytes::Bytes, std::io::Error>>,
    bytes: &[u8],
) -> Result<(), ()> {
    for piece in bytes.chunks(SEND_PIECE_BYTES) {
        tx.send(Ok(bytes::Bytes::copy_from_slice(piece)))
            .await
            .map_err(|_| ())?;
    }
    Ok(())
}

/// Bounded client-response capture for the detailed
/// log; the activity store redacts and truncates to
/// its payload cap, so a little headroom is enough.
fn capture_payload(payload: &mut String, bytes: &[u8]) {
    // Full out: above the store's 1 Mi bound so its
    // truncation marker stays truthful.
    const CAP: usize = 1_100_000;
    if payload.len() < CAP {
        let take = (CAP - payload.len()).min(bytes.len());
        // Never split a multi-byte char at the cap: a
        // trailing incomplete sequence is dropped, not
        // lossy-replaced into the stored payload.
        let slice = &bytes[..take];
        let valid = match std::str::from_utf8(slice) {
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            _ => take,
        };
        payload.push_str(&String::from_utf8_lossy(&slice[..valid]));
    }
}

/// Producer bookkeeping for the detailed log + settle.
#[derive(Default)]
struct ProduceState {
    scan: FrameScan,
    stream_chunks: i64,
    response_payload: String,
    provider_response_payload: String,
    provider_capture: Option<crate::ProviderCapture>,
}

impl ProduceState {
    /// Client gone: 499 mid-generation, but ok once the
    /// finish/[DONE] chunk was queued to it (generation
    /// complete; only usage/[DONE]/EOF could follow).
    fn disconnect(self, terminal_sent: bool, blocked: bool) -> LiveOutcome {
        self.outcome(
            (!terminal_sent || blocked).then_some((499, "client_disconnected")),
            blocked,
        )
    }

    fn outcome(self, error: Option<(i64, &'static str)>, guardrail_block: bool) -> LiveOutcome {
        let error = if !self.scan.error_message.is_empty()
            && matches!(error, None | Some((502, "stream_truncated")))
        {
            Some((502, "stream_error"))
        } else {
            error
        };
        LiveOutcome {
            usage: self.scan.usage,
            finish_reason: if error == Some((502, "stream_error"))
                && !self.scan.error_message.is_empty()
            {
                "stream_error".to_string()
            } else {
                self.scan.finish_reason
            },
            error,
            upstream_error: self.scan.error_message,
            guardrail_block,
            stream_chunks: self.stream_chunks,
            response_payload: self.response_payload,
            provider_response_payload: self
                .provider_capture
                .as_ref()
                .and_then(|slot| slot.lock().ok().map(|guard| guard.response.clone()))
                .filter(|raw| !raw.is_empty())
                .unwrap_or(self.provider_response_payload),
        }
    }
}

enum WaitChunk {
    Chunk(Option<Result<bytes::Bytes, String>>),
    Disconnected,
    Timeout,
}

/// Wait for the next upstream chunk, emitting SSE
/// comment keepalives so a thinking stall (Harbor)
/// does not trip the client idle timeout into a 499
/// `client_disconnected`. Keepalives do not extend
/// the upstream idle/total deadline.
async fn wait_chunk(
    body: &mut ChunkStream,
    tx: &tokio::sync::mpsc::Sender<Result<bytes::Bytes, std::io::Error>>,
    deadline: tokio::time::Instant,
    keepalive: std::time::Duration,
) -> WaitChunk {
    loop {
        tokio::select! {
            () = tx.closed() => return WaitChunk::Disconnected,
            () = tokio::time::sleep_until(deadline) => {
                return WaitChunk::Timeout;
            }
            () = tokio::time::sleep(keepalive) => {
                if send_pieces(tx, b": keepalive\n\n").await.is_err() {
                    return WaitChunk::Disconnected;
                }
            }
            chunk = next_chunk(body) => {
                return WaitChunk::Chunk(chunk);
            }
        }
    }
}

/// Flush the pipeline terminal to the client
/// (best-effort: it may already have closed on
/// [DONE]) and build the completion outcome.
async fn finish_outcome(
    mut state: ProduceState,
    pipeline: &mut Box<dyn LivePipeline>,
    tx: &tokio::sync::mpsc::Sender<Result<bytes::Bytes, std::io::Error>>,
    truncated: bool,
) -> LiveOutcome {
    state.scan.finish();
    let out = pipeline.finish();
    capture_payload(&mut state.response_payload, &out.bytes);
    if !out.bytes.is_empty() {
        let _ = send_pieces(tx, &out.bytes).await;
    }
    state.outcome(
        if out.blocked {
            Some((451, "guardrail_blocked"))
        } else if truncated {
            Some((502, "stream_truncated"))
        } else {
            None
        },
        out.blocked,
    )
}

async fn produce(
    live: LiveReply,
    mut pipeline: Box<dyn LivePipeline>,
    tx: &tokio::sync::mpsc::Sender<Result<bytes::Bytes, std::io::Error>>,
    keepalive: std::time::Duration,
) -> LiveOutcome {
    let LiveReply {
        prefix,
        prefix_out,
        prefix_pipelined,
        mut body,
        provider_capture,
        ..
    } = live;
    let mut state = ProduceState {
        provider_capture,
        ..ProduceState::default()
    };
    // Prefix first, through the pipeline (the commit
    // stage may already have fed it; then it arrives
    // as pre-pipelined bytes with an empty prefix —
    // see `commit_live`).
    let mut first = true;
    let mut first_chunk = true;
    // Finish/[DONE] chunk queued to the client (see
    // `ProduceState::disconnect`).
    let mut terminal_sent = false;
    let mut pending_prefix = prefix;
    let total_deadline =
        tokio::time::Instant::now() + std::time::Duration::from_secs(PRODUCER_TOTAL_SECONDS);
    let mut idle_deadline =
        tokio::time::Instant::now() + std::time::Duration::from_secs(PRODUCER_IDLE_SECONDS);
    loop {
        let chunk = if first {
            first = false;
            Some(Ok(bytes::Bytes::from(std::mem::take(&mut pending_prefix))))
        } else {
            match wait_chunk(&mut body, tx, idle_deadline.min(total_deadline), keepalive).await {
                WaitChunk::Chunk(chunk) => chunk,
                WaitChunk::Disconnected => return state.disconnect(terminal_sent, false),
                WaitChunk::Timeout => {
                    if terminal_sent {
                        // Answer already delivered; the
                        // upstream just never closed.
                        return finish_outcome(state, &mut pipeline, tx, false).await;
                    }
                    state.scan.finish();
                    let terminal = pipeline.fail("upstream stream timeout");
                    capture_payload(&mut state.response_payload, &terminal);
                    let _ = send_pieces(tx, &terminal).await;
                    return state.outcome(Some((502, "stream_timeout")), false);
                }
            }
        };
        idle_deadline =
            tokio::time::Instant::now() + std::time::Duration::from_secs(PRODUCER_IDLE_SECONDS);
        match chunk {
            Some(Ok(chunk)) => {
                if chunk.is_empty() && !first {
                    continue;
                }
                if !chunk.is_empty() || (first_chunk && !prefix_out.is_empty()) {
                    state.stream_chunks += 1;
                }
                capture_payload(&mut state.provider_response_payload, &chunk);
                state.scan.feed(&chunk);
                let out = if first_chunk && prefix_pipelined {
                    PipelineOut {
                        bytes: prefix_out.clone(),
                        blocked: false,
                    }
                } else {
                    pipeline.push(&chunk)
                };
                capture_payload(&mut state.response_payload, &out.bytes);
                if !out.bytes.is_empty() && send_pieces(tx, &out.bytes).await.is_err() {
                    return state.disconnect(terminal_sent, out.blocked);
                }
                first_chunk = false;
                if out.blocked {
                    state.scan.finish();
                    return state.outcome(Some((451, "guardrail_blocked")), true);
                }
                if !out.bytes.is_empty()
                    && (state.scan.saw_done || !state.scan.finish_reason.is_empty())
                {
                    terminal_sent = true;
                }
                if state.scan.saw_done {
                    // [DONE] is terminal: flush the lane
                    // terminal and complete now. Waiting
                    // for upstream EOF raced the client
                    // closing on [DONE] (Harbor holds the
                    // socket past it) into a false 499.
                    return finish_outcome(state, &mut pipeline, tx, false).await;
                }
            }
            Some(Err(_)) => {
                if terminal_sent {
                    return finish_outcome(state, &mut pipeline, tx, false).await;
                }
                // Committed: no failover is possible, so
                // the client gets the lane terminal
                // instead of a silent cut.
                state.scan.finish();
                let terminal = pipeline.fail("upstream stream interrupted");
                capture_payload(&mut state.response_payload, &terminal);
                let _ = send_pieces(tx, &terminal).await;
                return state.outcome(Some((502, "stream_error")), false);
            }
            None => {
                state.scan.finish();
                // EOF with no [DONE] and no finish_reason
                // is a truncated upstream stream, not a
                // clean end: the pipeline still appends
                // the lane terminal for the client, but
                // the record names the truncation instead
                // of logging ok.
                let truncated = !state.scan.saw_done
                    && state.scan.finish_reason.is_empty()
                    && state.stream_chunks > 0;
                return finish_outcome(state, &mut pipeline, tx, truncated).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Upstream that stalls forever (never yields).
    struct Stall;

    impl Stream for Stall {
        type Item = Result<bytes::Bytes, String>;
        fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            Poll::Pending
        }
    }

    fn chunk_stream(chunks: Vec<Result<&'static [u8], &'static str>>) -> ChunkStream {
        struct List(std::collections::VecDeque<Result<&'static [u8], &'static str>>);
        impl Stream for List {
            type Item = Result<bytes::Bytes, String>;
            fn poll_next(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                Poll::Ready(
                    self.0
                        .pop_front()
                        .map(|item| item.map(bytes::Bytes::from_static).map_err(str::to_string)),
                )
            }
        }
        Box::pin(List(chunks.into_iter().collect()))
    }

    fn deadline() -> tokio::time::Instant {
        tokio::time::Instant::now() + std::time::Duration::from_secs(5)
    }

    #[test]
    fn connect_retries_strict_one_attempt() {
        assert_eq!(connect_retries(true), 0);
        assert_eq!(connect_retries(false), CONNECT_RETRIES);
    }

    #[test]
    fn eligibility_matrix() {
        let streaming = || LiveEligibility::default().stream_requested(true);
        assert!(live_eligible(streaming()));
        assert!(!live_eligible(LiveEligibility::default()));
        // Guardrails/privacy/post-hooks ride the
        // outbound pipeline now: still live.
        assert!(live_eligible(streaming().guardrails_on(true)));
        assert!(live_eligible(streaming().privacy_active(true)));
        assert!(live_eligible(streaming().mask_allow_active(true)));
        assert!(live_eligible(streaming().post_hooks(true)));
    }

    #[tokio::test]
    async fn peek_commits_on_first_choices_frame_split_across_chunks() {
        let peek = peek_first_frame(
            chunk_stream(vec![
                Ok(b": keepalive\n\n".as_slice()),
                Ok(b"data: {\"choices\":[{\"delta\":{\"content\":\"he".as_slice()),
                Ok(b"llo\"}}]}\n\n".as_slice()),
                Ok(b"data: [DONE]\n\n".as_slice()),
            ]),
            Some("text/event-stream"),
            deadline(),
        )
        .await;
        match peek {
            Peek::Live { prefix, .. } => {
                let text = String::from_utf8(prefix).expect("utf8");
                assert!(text.contains("keepalive"), "{text}");
                assert!(text.contains("hello"), "{text}");
                assert!(
                    !text.contains("[DONE]"),
                    "peek stops at first frame: {text}"
                );
            }
            _ => panic!("expected live commit"),
        }
    }

    #[tokio::test]
    async fn peek_error_frame_fails_pre_commit() {
        let peek = peek_first_frame(
            chunk_stream(vec![Ok(
                b"data: {\"error\":{\"message\":\"quota\"}}\n\n".as_slice()
            )]),
            Some("text/event-stream"),
            deadline(),
        )
        .await;
        assert!(matches!(peek, Peek::ErrorFrame(_)));
    }

    #[tokio::test]
    async fn peek_json_and_eof_buffer() {
        let peek = peek_first_frame(
            chunk_stream(vec![Ok(b"{\"choices\":[]}".as_slice())]),
            Some("application/json"),
            deadline(),
        )
        .await;
        assert!(matches!(peek, Peek::Buffered(body) if body == b"{\"choices\":[]}".to_vec()));
        // JSON under a wrong content type still buffers.
        let peek = peek_first_frame(
            chunk_stream(vec![Ok(b"{\"error\":{\"message\":\"x\"}}".as_slice())]),
            Some("text/plain"),
            deadline(),
        )
        .await;
        assert!(matches!(peek, Peek::Buffered(_)));
        // EOF before any frame buffers (empty reply parity).
        let peek =
            peek_first_frame(chunk_stream(vec![]), Some("text/event-stream"), deadline()).await;
        assert!(matches!(peek, Peek::Buffered(body) if body.is_empty()));
    }

    #[tokio::test]
    async fn peek_transport_failure_and_deadline_fail() {
        let peek = peek_first_frame(
            chunk_stream(vec![Err("boom")]),
            Some("text/event-stream"),
            deadline(),
        )
        .await;
        assert!(matches!(peek, Peek::Failed(_)));
        // Keepalives only, deadline already passed.
        let peek = peek_first_frame(
            chunk_stream(vec![Ok(b": ping\n\n".as_slice())]),
            Some("text/event-stream"),
            tokio::time::Instant::now() - std::time::Duration::from_millis(1),
        )
        .await;
        // The queued chunk wins the race against the
        // expired deadline once, then EOF buffers; a
        // stalled stream is covered by the producer
        // tests. Either way it must not commit live on
        // a keepalive alone.
        assert!(!matches!(peek, Peek::Live { .. }));
    }

    #[test]
    fn sse_prefix_partial_field_and_bom_keep_peeking() {
        assert!(looks_like_sse_prefix(b"data"));
        assert!(looks_like_sse_prefix(b"dat"));
        assert!(looks_like_sse_prefix(&[0xEF, 0xBB]));
        assert!(!looks_like_sse_prefix(b"{\"error\":1}"));
    }

    #[tokio::test]
    async fn peek_huge_chunk_remainder_replayed() {
        struct One(Option<Vec<u8>>);
        impl Stream for One {
            type Item = Result<bytes::Bytes, String>;
            fn poll_next(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                Poll::Ready(self.0.take().map(|c| Ok(bytes::Bytes::from(c))))
            }
        }
        let mut chunk = b"data: {\"choices\":[{\"delta\":{\"content\":\"".to_vec();
        chunk.extend(std::iter::repeat_n(b'x', PEEK_CAP_BYTES));
        chunk.extend_from_slice(b"\"}}]}\n\ndata: [DONE]\n\n");
        let total = chunk.len();
        let peek = peek_first_frame(
            Box::pin(One(Some(chunk))),
            Some("text/event-stream"),
            deadline(),
        )
        .await;
        match peek {
            Peek::Live { prefix, mut body } => {
                assert!(prefix.len() <= PEEK_CAP_BYTES + 1);
                let mut rest = Vec::new();
                while let Some(item) = next_chunk(&mut body).await {
                    rest.extend_from_slice(&item.expect("chunk"));
                }
                assert_eq!(prefix.len() + rest.len(), total, "no byte lost");
            }
            _ => panic!("expected live commit"),
        }
    }

    fn live_reply(chunks: Vec<Result<&'static [u8], &'static str>>) -> LiveReply {
        LiveReply {
            status: 200,
            content_type: Some("text/event-stream".to_string()),
            headers: BTreeMap::new(),
            prefix:
                b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n"
                    .to_vec(),
            model_id: "mine/model-a".to_string(),
            source: "mine".to_string(),
            connection_id: String::new(),
            body: chunk_stream(chunks),
            extra_activity: Vec::new(),
            warp_routed: false,
            egress: crate::EgressAttribution::default(),
            provider_request_payload: String::new(),
            provider_request_headers: BTreeMap::new(),
            prefix_out: Vec::new(),
            provider_capture: None,
            prefix_pipelined: false,
        }
    }

    #[tokio::test]
    async fn producer_appends_done_and_scans_usage() {
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let mut response = spawn_live(
            live_reply(vec![Ok(
                b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n"
                    .as_slice(),
            )]),
            Box::new(ChatPipeline::default()),
            move |outcome| {
                let _ = done_tx.send(outcome);
            },
        );
        let mut body = Vec::new();
        while let Some(item) =
            std::future::poll_fn(|cx| Pin::new(&mut response.body).poll_next(cx)).await
        {
            body.extend_from_slice(&item.expect("chunk"));
        }
        let text = String::from_utf8(body).expect("utf8");
        assert!(text.ends_with("data: [DONE]\n\n"), "{text}");
        let outcome = done_rx.await.expect("completion");
        assert!(outcome.error.is_none());
        assert_eq!(outcome.finish_reason, "stop");
        let usage = outcome.usage.expect("usage");
        assert_eq!((usage.input, usage.output), (3, 2));
    }

    #[tokio::test]
    async fn producer_eof_without_done_or_finish_records_truncated() {
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let mut response = spawn_live(
            live_reply(vec![Ok(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"cut\"}}]}\n\n".as_slice(),
            )]),
            Box::new(ChatPipeline::default()),
            move |outcome| {
                let _ = done_tx.send(outcome);
            },
        );
        let mut body = Vec::new();
        while let Some(item) =
            std::future::poll_fn(|cx| Pin::new(&mut response.body).poll_next(cx)).await
        {
            body.extend_from_slice(&item.expect("chunk"));
        }
        assert!(String::from_utf8_lossy(&body).ends_with("data: [DONE]\n\n"));
        let outcome = done_rx.await.expect("completion");
        assert_eq!(outcome.error, Some((502, "stream_truncated")));
    }

    #[test]
    fn first_frame_deadline_holds_longer_without_fallback() {
        let dial = tokio::time::Instant::now();
        assert_eq!(
            first_frame_deadline(dial, false) - dial,
            std::time::Duration::from_secs(FIRST_FRAME_SECONDS)
        );
        assert_eq!(
            first_frame_deadline(dial, true) - dial,
            std::time::Duration::from_secs(FIRST_FRAME_SECONDS_NO_FALLBACK)
        );
        assert!(connect_retry_delay(0) < connect_retry_delay(1));
    }

    #[tokio::test]
    async fn producer_mid_stream_error_sends_terminal_frame() {
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let mut response = spawn_live(
            live_reply(vec![Err("cut")]),
            Box::new(ChatPipeline::default()),
            move |outcome| {
                let _ = done_tx.send(outcome);
            },
        );
        let mut body = Vec::new();
        while let Some(item) =
            std::future::poll_fn(|cx| Pin::new(&mut response.body).poll_next(cx)).await
        {
            body.extend_from_slice(&item.expect("chunk"));
        }
        let text = String::from_utf8(body).expect("utf8");
        assert!(text.contains("upstream stream interrupted"), "{text}");
        assert!(text.ends_with("data: [DONE]\n\n"), "{text}");
        let outcome = done_rx.await.expect("completion");
        assert_eq!(outcome.error, Some((502, "stream_error")));
    }

    #[tokio::test]
    async fn producer_post_commit_error_frame_records_502() {
        // Custom lane: 200 committed, content, then a
        // provider error frame before any finish. Client
        // outcome is a failed stream; log must not say ok.
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let mut response = spawn_live(
            live_reply(vec![Ok(
                b"data: {\"error\":{\"message\":\"provider did not return valid completion\"}}\n\n"
                    as &[u8],
            )]),
            Box::new(ChatPipeline::default()),
            move |outcome| {
                let _ = done_tx.send(outcome);
            },
        );
        while let Some(item) =
            std::future::poll_fn(|cx| Pin::new(&mut response.body).poll_next(cx)).await
        {
            item.expect("chunk");
        }
        let outcome = done_rx.await.expect("completion");
        assert_eq!(outcome.error, Some((502, "stream_error")));
        assert!(outcome.upstream_error.contains("valid completion"));
    }

    #[tokio::test]
    async fn producer_client_disconnect_stops_and_records() {
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        // Upstream stalls forever after the prefix.
        let mut live = live_reply(vec![]);
        live.body = Box::pin(Stall);
        let response = spawn_live(live, Box::new(ChatPipeline::default()), move |outcome| {
            let _ = done_tx.send(outcome);
        });
        drop(response);
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), done_rx)
            .await
            .expect("producer must stop on disconnect")
            .expect("completion");
        assert_eq!(outcome.error, Some((499, "client_disconnected")));
    }

    /// Upstream that yields its chunks, then holds the
    /// socket open forever (Harbor past [DONE]).
    struct ThenStall(std::collections::VecDeque<&'static [u8]>);

    impl Stream for ThenStall {
        type Item = Result<bytes::Bytes, String>;
        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            match self.0.pop_front() {
                Some(chunk) => Poll::Ready(Some(Ok(bytes::Bytes::from_static(chunk)))),
                None => Poll::Pending,
            }
        }
    }

    #[tokio::test]
    async fn producer_done_completes_without_upstream_eof() {
        // Harbor: finish + usage + [DONE], then the
        // socket stays open. The producer must flush
        // and complete ok, not wait for EOF while the
        // client closes on [DONE] (499 race).
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let mut live = live_reply(vec![]);
        live.body = Box::pin(ThenStall(
            [
                b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n".as_slice(),
                b"data: [DONE]\n\n".as_slice(),
            ]
            .into_iter()
            .collect(),
        ));
        let mut response = spawn_live(live, Box::new(ChatPipeline::default()), move |outcome| {
            let _ = done_tx.send(outcome);
        });
        let mut body = Vec::new();
        loop {
            let item = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                std::future::poll_fn(|cx| Pin::new(&mut response.body).poll_next(cx)),
            )
            .await
            .expect("body must end after [DONE], not wait for upstream EOF");
            match item {
                Some(item) => body.extend_from_slice(&item.expect("chunk")),
                None => break,
            }
        }
        assert!(String::from_utf8_lossy(&body).ends_with("data: [DONE]\n\n"));
        let outcome = done_rx.await.expect("completion");
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.finish_reason, "stop");
        assert!(outcome.usage.is_some());
    }

    #[tokio::test]
    async fn producer_disconnect_after_finish_records_ok() {
        // Finish delivered, upstream stalls before
        // [DONE]/EOF, client closes: completed
        // request, not 499 client_disconnected.
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let mut live = live_reply(vec![]);
        live.body = Box::pin(ThenStall(
            [b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n".as_slice()]
                .into_iter()
                .collect(),
        ));
        let mut response = spawn_live(live, Box::new(ChatPipeline::default()), move |outcome| {
            let _ = done_tx.send(outcome);
        });
        let mut seen = Vec::new();
        while !String::from_utf8_lossy(&seen).contains("finish_reason") {
            let item = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                std::future::poll_fn(|cx| Pin::new(&mut response.body).poll_next(cx)),
            )
            .await
            .expect("finish frame")
            .expect("channel open")
            .expect("chunk");
            seen.extend_from_slice(&item);
        }
        drop(response);
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), done_rx)
            .await
            .expect("producer must stop on disconnect")
            .expect("completion");
        assert_eq!(outcome.error, None);
        assert_eq!(outcome.finish_reason, "stop");
    }

    #[tokio::test]
    async fn producer_keepalive_during_upstream_stall() {
        // Harbor thinking stall post-commit: keepalive
        // comments reach the client instead of silence
        // until its idle timeout (499). Direct produce
        // with a short keepalive; drop ends it.
        let (tx, mut rx) = tokio::sync::mpsc::channel(CHANNEL_CAPACITY);
        let mut live = live_reply(vec![]);
        live.body = Box::pin(Stall);
        let task = tokio::spawn(async move {
            produce(
                live,
                Box::new(ChatPipeline::default()),
                &tx,
                std::time::Duration::from_millis(30),
            )
            .await
        });
        let mut seen = Vec::new();
        for _ in 0..3 {
            let item = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
                .await
                .expect("keepalive within bound")
                .expect("channel open")
                .expect("chunk");
            seen.extend_from_slice(&item);
        }
        assert!(
            String::from_utf8_lossy(&seen).contains(": keepalive"),
            "{}",
            String::from_utf8_lossy(&seen)
        );
        drop(rx);
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("producer stops")
            .expect("join");
        assert_eq!(outcome.error, Some((499, "client_disconnected")));
    }

    /// Drip chunk stream: one chunk every 300ms.
    fn drip_stream(chunks: Vec<Vec<u8>>) -> ChunkStream {
        struct Drip {
            chunks: std::collections::VecDeque<Vec<u8>>,
            sleep: Option<Pin<Box<tokio::time::Sleep>>>,
            first: bool,
        }
        impl Stream for Drip {
            type Item = Result<bytes::Bytes, String>;
            fn poll_next(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                if self.chunks.is_empty() {
                    return Poll::Ready(None);
                }
                if !self.first {
                    let sleep = self.sleep.get_or_insert_with(|| {
                        Box::pin(tokio::time::sleep(std::time::Duration::from_millis(300)))
                    });
                    if sleep.as_mut().poll(cx).is_pending() {
                        return Poll::Pending;
                    }
                    self.sleep = None;
                }
                self.first = false;
                Poll::Ready(
                    self.chunks
                        .pop_front()
                        .map(|chunk| Ok(bytes::Bytes::from(chunk))),
                )
            }
        }
        Box::pin(Drip {
            chunks: chunks.into(),
            sleep: None,
            first: true,
        })
    }

    async fn collect_timed(
        mut body: ChunkStream,
        started: std::time::Instant,
    ) -> Vec<(std::time::Duration, String)> {
        let mut out = Vec::new();
        while let Some(item) = next_chunk(&mut body).await {
            out.push((
                started.elapsed(),
                String::from_utf8_lossy(&item.expect("chunk")).into_owned(),
            ));
        }
        out
    }

    fn assert_drip(label: &str, chunks: &[(std::time::Duration, String)]) {
        let evidence: Vec<String> = chunks
            .iter()
            .map(|(at, text)| format!("+{}ms {:?}", at.as_millis(), text.trim()))
            .collect();
        eprintln!("drip {label}: {evidence:?}");
        assert!(chunks.len() >= 3, "{label}: {evidence:?}");
        assert!(
            chunks[0].0 < std::time::Duration::from_millis(250),
            "{label} first chunk immediate: {evidence:?}"
        );
        let span = chunks
            .last()
            .expect("last")
            .0
            .checked_sub(chunks[0].0)
            .expect("monotonic");
        assert!(
            span >= std::time::Duration::from_millis(500),
            "{label} span {span:?}: {evidence:?}"
        );
    }

    #[tokio::test]
    async fn zen_chat_wire_transform_drips() {
        let frames = vec![
            b"data: {\"choices\":[{\"delta\":{\"content\":\"one\"},\"finish_reason\":null}]}\n\n"
                .to_vec(),
            b"data: {\"choices\":[{\"delta\":{\"content\":\" two\"},\"finish_reason\":null}]}\n\n"
                .to_vec(),
            b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                .to_vec(),
        ];
        let request = TtValue::parse(r#"{"messages":[]}"#).expect("request");
        let body = transform_stream(
            drip_stream(frames),
            Box::new(crate::forward::reply::ZenStreamTransform::new(
                "oc/big-pickle",
                false,
                &request,
            )),
        );
        let chunks = collect_timed(body, std::time::Instant::now()).await;
        assert_drip("zen-chat", &chunks);
        let joined: String = chunks.iter().map(|(_, t)| t.as_str()).collect();
        assert!(
            joined.contains("one") && joined.contains("[DONE]"),
            "{joined}"
        );
    }

    #[tokio::test]
    async fn zen_responses_wire_transform_drips() {
        let frames = vec![
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"one\"}\n\n".to_vec(),
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\" two\"}\n\n".to_vec(),
            b"data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":2}}}\n\n".to_vec(),
        ];
        let request = TtValue::parse(r#"{"messages":[]}"#).expect("request");
        let body = transform_stream(
            drip_stream(frames),
            Box::new(crate::forward::reply::ZenStreamTransform::new(
                "oc/big-pickle",
                true,
                &request,
            )),
        );
        let chunks = collect_timed(body, std::time::Instant::now()).await;
        assert_drip("zen-responses", &chunks);
        let joined: String = chunks.iter().map(|(_, t)| t.as_str()).collect();
        assert!(
            joined.contains("one") && joined.contains("[DONE]"),
            "{joined}"
        );
    }

    #[tokio::test]
    async fn kiro_eventstream_transform_drips() {
        let frames = vec![
            crate::kiro::eventstream::encode("assistantResponseEvent", br#"{"content":"one"}"#),
            crate::kiro::eventstream::encode("assistantResponseEvent", br#"{"content":" two"}"#),
            crate::kiro::eventstream::encode("meteringEvent", br#"{"usage":1.3}"#),
        ];
        let body = transform_stream(
            drip_stream(frames),
            Box::new(crate::kiro::chat_transform_for_test("kr/auto")),
        );
        let chunks = collect_timed(body, std::time::Instant::now()).await;
        assert_drip("kiro", &chunks);
        let joined: String = chunks.iter().map(|(_, t)| t.as_str()).collect();
        assert!(
            joined.contains("one") && joined.contains("[DONE]"),
            "{joined}"
        );
    }
}
