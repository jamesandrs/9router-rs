//! Upstream send: error parts, Zen attempt, Kilo chat.

use super::stream::{
    LiveReply, Peek, SendOutcome, connect_retry_delay, error_chain, first_frame_deadline,
    is_connect_failure, peek_first_frame, wreq_chunk_stream,
};
use crate::{
    AppState, BTreeMap, CallerHeaders, ForwardError, HookRun, KILO_CHAT_URL, ModelDef, Mutex,
    ProviderCapture, UpstreamReply, ZEN_BASE_URL, attempt_plan, capture_provider_request_url,
    clamp_max_tokens, endpoint, execute_zen, forward_error, forward_error_for, fresh_raw,
    hook_forward_error, hooks, kilo, now_ms, strip_reasoning_details_history, to_header_map,
    zen_rotation_disabled,
};

/// Test-only upstream base-URL injection (Zen base,
/// Kilo chat URL) for deterministic Warp rotation E2E
/// against a loopback stub. Production always dials
/// the registry constants.
#[cfg(test)]
static TEST_UPSTREAM: Mutex<Option<(String, String)>> = Mutex::new(None);

#[cfg(test)]
pub(crate) fn set_test_upstream_override(zen_base: &str, kilo_url: &str) {
    *TEST_UPSTREAM
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some((zen_base.to_string(), kilo_url.to_string()));
}

fn zen_base_url() -> String {
    #[cfg(test)]
    if let Some((zen, _)) = TEST_UPSTREAM
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
    {
        return zen;
    }
    ZEN_BASE_URL.to_string()
}

fn kilo_chat_url() -> String {
    #[cfg(test)]
    if let Some((_, kilo)) = TEST_UPSTREAM
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
    {
        return kilo;
    }
    KILO_CHAT_URL.to_string()
}

/// Error message/code extraction from an upstream error body
/// (strict security suppresses the upstream message text).
pub(crate) fn upstream_error_parts(body: &[u8], strict: bool) -> (String, String) {
    // Status is filled by the caller; the default message needs it,
    // so this returns the extracted parts only.
    let mut err_msg = String::new();
    let mut err_code = String::new();
    if let Ok(parsed) = router_translator::value::Value::parse(&String::from_utf8_lossy(body)) {
        if let Some(code) = parsed
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(|c| c.as_str())
        {
            err_code = code.to_string();
        }
        if err_code.is_empty()
            && let Some(code) = parsed.get("error_type").and_then(|c| c.as_str())
        {
            err_code = code.to_string();
        }
        if !strict {
            if let Some(message) = parsed
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
            {
                err_msg = message.to_string();
            } else if let Some(message) = parsed.get("message").and_then(|m| m.as_str()) {
                err_msg = message.to_string();
            } else if !body.is_empty() {
                err_msg = String::from_utf8_lossy(&body[..body.len().min(256)]).into_owned();
            }
        }
    } else if !strict && !body.is_empty() {
        err_msg = String::from_utf8_lossy(&body[..body.len().min(256)]).into_owned();
    }
    (err_msg, err_code)
}

/// Warp lane gate (W2) with connect-failure retry: when
/// ensuring the egress fails, claim one global hop and
/// rotate to a fresh egress instead of surfacing 502
/// immediately. Budget exhausted (or inactive) keeps
/// the fail-closed 502.
pub(crate) async fn warp_lane_port_budget(
    state: &std::sync::Arc<AppState>,
    lane: &str,
    budget: &WarpHopBudget,
    disable_fallback: bool,
) -> Result<Option<(u16, router_core::config_store::WarpConfig)>, Box<ForwardError>> {
    warp_lane_port_budget_scoped(state, lane, lane, budget, disable_fallback).await
}

/// [`warp_lane_port_budget`] with a model-scoped burnt
/// lane (`zen:<model>`): config enablement judges the
/// plain lane, burnt admission judges the scope, so an
/// egress burnt for one model still serves another.
pub(crate) async fn warp_lane_port_budget_scoped(
    state: &std::sync::Arc<AppState>,
    lane: &str,
    scope_lane: &str,
    budget: &WarpHopBudget,
    disable_fallback: bool,
) -> Result<Option<(u16, router_core::config_store::WarpConfig)>, Box<ForwardError>> {
    // Egress ensure/rotation is same-model: disable-
    // fallback (cross-provider) never gates reactive
    // rotation, but it does gate proactive rotation:
    // intra-lane reactive only under disableFallback.
    let config = crate::fresh_stored(state).warp;
    // Ollama Local is loopback-only: naming it in
    // warp.lanes is a named failure, never a warp dial
    // (unreachable) or a silent direct fallback.
    if let Some(message) =
        crate::providers::builtin::warp_lane_refusal(lane, config.lane_enabled(lane))
    {
        return Err(forward_error(502, message.to_string()));
    }
    if !config.lane_enabled(lane) {
        return Ok(None);
    }
    match Box::pin(
        state
            .warp
            .ensure_active_lane_policy(&config, scope_lane, !disable_fallback),
    )
    .await
    {
        Ok(port) => Ok(Some((port, config))),
        Err(error) => {
            // Rotate failures (duplicate/burnt fresh
            // sample, H3 reset) claim another global hop
            // and retry instead of surfacing 502 while
            // budget remains.
            let mut claimed = budget.claim();
            let mut attempts = 0usize;
            while claimed {
                tracing::warn!(
                    lane = scope_lane,
                    "warp ensure/rotate failed; rotating egress within hop budget"
                );
                if let Ok(port) = Box::pin(state.warp.rotate_lane_deadline(
                    &config,
                    false,
                    "connect-retry",
                    scope_lane,
                    budget.remaining_time(),
                ))
                .await
                {
                    return Ok(Some((port, config)));
                }
                // Rebuild/resample is part of the same
                // claimed hop (see warp_rotate_reactive).
                attempts += 1;
                claimed = rotation_retry_left(budget, attempts);
                if claimed && !state.warp.is_scripted() {
                    tokio::time::sleep(std::time::Duration::from_millis(jittered_ms(1_500))).await;
                }
            }
            // Known-burnt lane egress and no clean
            // rotation: parked 429, never a burnt dial
            // and never a synthetic 502.
            if format!("{error:#}").contains("burnt") {
                let retry_after = state.warp.lane_parked(scope_lane).await.unwrap_or(60);
                let mut parked = forward_error(
                    429,
                    format!("warp egress pool burnt for this model, retry after {retry_after}s"),
                );
                parked.retry_after_ms = retry_after.saturating_mul(1_000);
                return Err(parked);
            }
            Err(forward_error(
                502,
                format!("warp egress unavailable (fail-closed): {error:#}"),
            ))
        }
    }
}

/// Automatic rotate-until-200 bound: hops keep
/// rotating bench/keypool candidates until a 200 or
/// this deadline from the first claim. Fresh
/// registrations take ~10-25s each and burnt pools
/// (SIN/EWR) need many samples, so the old 75s/3-hop
/// bound died on the 4th burnt egress (playground
/// probe: hop=3, 44s, terminal 429; 15 fast pooled
/// hops then exhausted in ~3s and omp retried ~8x);
/// 180s with the 60-hop default bounds the wait in
/// this request, never
/// silent direct egress.
pub(crate) const WARP_HOP_DEADLINE_SECONDS: u64 = 180;

/// Per-request global warp reactive-hop budget (W3
/// HOLD fix): ONE budget shared by every retry layer of
/// a top-level request — same-model retry, combo
/// failover, fusion panel/judge legs, custom connection
/// walk, media queue — so rotations + burnt egresses
/// never exceed `maxHops` (automatic default 60,
/// 1..=60, opencode-infinite attempt headroom) or
/// the 180s deadline from the first claim,
/// no matter how layers nest. Inactive when
/// warp/reactive is off (normal retry/failover
/// semantics preserved). Claims are atomic: parallel
/// fusion legs cannot over-claim.
#[derive(Clone)]
pub(crate) struct WarpHopBudget {
    remaining: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// First-claim instant; deadline runs from there,
    /// not from request start (initial build/provider
    /// time before the first 429 is not rotation).
    started: std::sync::Arc<std::sync::Mutex<Option<std::time::Instant>>>,
    deadline: std::time::Duration,
    active: bool,
}

impl WarpHopBudget {
    pub(crate) fn for_request(state: &std::sync::Arc<AppState>, _disable_fallback: bool) -> Self {
        // Disable-fallback is cross-provider/model only
        // (Jayden correction, same as intra-provider
        // keys/OAuth walk): Warp egress rotation retries
        // the SAME model on the SAME provider, so it
        // always runs while Warp is enabled. Gating it
        // here left device Zen 429 reactive=false
        // budget_active=false rotations=0 while Kilo
        // (unburnt egress) worked.
        let config = crate::fresh_stored(state).warp;
        Self::from_config(&config)
    }

    pub(crate) fn from_config(config: &router_core::config_store::WarpConfig) -> Self {
        let active = config.enabled && config.reactive();
        let hops = if active {
            usize::try_from(config.max_hops).unwrap_or(0)
        } else {
            0
        };
        Self {
            remaining: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(hops)),
            started: std::sync::Arc::new(std::sync::Mutex::new(None)),
            deadline: std::time::Duration::from_secs(WARP_HOP_DEADLINE_SECONDS),
            active,
        }
    }

    #[cfg(test)]
    pub(crate) fn inactive() -> Self {
        Self {
            remaining: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            started: std::sync::Arc::new(std::sync::Mutex::new(None)),
            deadline: std::time::Duration::from_secs(WARP_HOP_DEADLINE_SECONDS),
            active: false,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_hops(hops: usize) -> Self {
        Self::with_hops_deadline(
            hops,
            std::time::Duration::from_secs(WARP_HOP_DEADLINE_SECONDS),
        )
    }

    #[cfg(test)]
    pub(crate) fn with_hops_deadline(hops: usize, deadline: std::time::Duration) -> Self {
        Self {
            remaining: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(hops)),
            started: std::sync::Arc::new(std::sync::Mutex::new(None)),
            deadline,
            active: true,
        }
    }

    /// Claim one reactive rotation; false when
    /// inactive, hops exhausted, or the 180s deadline
    /// from the first claim has elapsed. The first
    /// claim starts the clock.
    pub(crate) fn claim(&self) -> bool {
        if !self.active || self.expired() {
            return false;
        }
        let claimed = self
            .remaining
            .try_update(
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
                |left| left.checked_sub(1),
            )
            .is_ok();
        if claimed {
            // Poison recovery: a panic holding `started`
            // must not disable the deadline clock.
            self.started
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_or_insert_with(std::time::Instant::now);
        }
        claimed
    }

    fn expired(&self) -> bool {
        self.started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some_and(|at| at.elapsed() >= self.deadline)
    }

    /// Time left for rotation under the deadline
    /// (`None` before the first claim / inactive).
    pub(crate) fn remaining_time(&self) -> Option<std::time::Duration> {
        if !self.active {
            return None;
        }
        let started = self
            .started
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        started.map(|at| self.deadline.saturating_sub(at.elapsed()))
    }

    pub(crate) fn active(&self) -> bool {
        self.active
    }

    pub(crate) fn remaining(&self) -> usize {
        self.remaining.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Whether a failed rotation may rebuild/resample
/// again inside the same claimed hop: bounded by the
/// request deadline when one is running, else a fixed
/// attempt cap (manual/ensure paths).
fn rotation_retry_left(budget: &WarpHopBudget, attempts: usize) -> bool {
    match budget.remaining_time() {
        Some(left) => !left.is_zero() && attempts < 60,
        // No running deadline = no claimed hop (inactive
        // budget): never resample rotations unbounded.
        None => false,
    }
}

/// SOCKS/ProxyConnect tunnel failure (dead Warp session,
/// stale SOCKS address): retryable rotation trigger,
/// never a client-facing 502 while budget remains.
/// Exact device shape: `client error (ProxyConnect):
/// SOCKS error handshake Host unreachable`.
pub(crate) fn is_socks_failure(message: &str) -> bool {
    let text = message.to_ascii_lowercase();
    // `proxy connect` is the spaced transport_label the
    // custom/Kiro lanes render (TokenHarbor
    // device: `upstream request failed (proxy connect)`);
    // `proxyconnect` is the raw wreq chain shape (Zen/Kilo).
    text.contains("proxyconnect")
        || text.contains("proxy connect")
        || text.contains("socks")
        || text.contains("host unreachable")
}

/// Whether a Warp-selected lane's transport error earns
/// an in-request egress rotation (rebuild/resample, no
/// burn — the egress never reached the provider): only
/// SOCKS/ProxyConnect tunnel failures, only when the
/// lane actually dialed through Warp and reactive hops
/// are on. Shared by every selected lane outside
/// Zen/Kilo (custom/builtin API-key, Kiro),
/// whose errors arrive as `Err`, not buffered replies.
pub(crate) fn warp_socks_hop_worthy(reactive: bool, warp_present: bool, message: &str) -> bool {
    reactive && warp_present && is_socks_failure(message)
}

/// Warp tunnel failure on a Warp-selected lane: the
/// egress is dead, every remaining key/account/host
/// shares it — walks short-circuit on the first one
/// instead of dialing each candidate through the
/// dead tunnel before the hop layer rotates.
pub(crate) fn warp_tunnel_failure(warp_present: bool, message: &str) -> bool {
    warp_present && is_socks_failure(message)
}

/// Lanes that always dial direct and are never
/// Warp-selectable: Qoder, `WorkBuddy`
/// and `MiniMax` Code. A saved `warp.lanes` entry
/// naming one is ignored everywhere — no gate
/// resolution (fail-closed 502 on a direct lane), no
/// Warp log marker.
pub(crate) fn warp_direct_lane(source: &str) -> bool {
    matches!(source, "qoder" | "qoder-cn" | "qoder-team")
        || crate::buddy::is_provider(source)
        || source.starts_with("minimax-code")
}

/// Request-log leg for one failed hop attempt: the
/// hop layer rotates and retries, so the failed dial
/// rides the final outcome as a leg instead of
/// vanishing from Request Logs.
pub(crate) fn failed_error_leg(
    model_id: &str,
    source: &str,
    error: &ForwardError,
    warp_routed: bool,
) -> crate::ActivityLeg {
    crate::ActivityLeg {
        model: model_id.to_string(),
        upstream: source.to_string(),
        connection_id: error.connection_id.clone(),
        status: "error".to_string(),
        status_code: Some(error.status),
        upstream_error: error.message.chars().take(512).collect(),
        provider_request_payload: error.provider_request_payload.clone(),
        provider_request_headers: error.provider_request_headers.clone(),
        warp_routed,
        egress: error.egress.clone(),
        ..Default::default()
    }
}

/// Same for a failed buffered hop reply (custom 429).
pub(crate) fn failed_reply_leg(reply: &UpstreamReply, warp_routed: bool) -> crate::ActivityLeg {
    crate::ActivityLeg {
        model: reply.model_id.clone(),
        upstream: reply.source.clone(),
        connection_id: reply.connection_id.clone(),
        status: "error".to_string(),
        status_code: Some(i64::from(reply.status)),
        upstream_error: String::from_utf8_lossy(&reply.body[..reply.body.len().min(512)])
            .into_owned(),
        response_headers: reply.headers.clone(),
        provider_request_payload: reply.provider_request_payload.clone(),
        provider_response_payload: String::from_utf8_lossy(
            &reply.body[..reply.body.len().min(1_100_000)],
        )
        .into_owned(),
        provider_request_headers: reply.provider_request_headers.clone(),
        warp_routed,
        egress: reply.egress.clone(),
        ..Default::default()
    }
}

/// Record one failed hop dial as legs (inner first).
pub(crate) fn record_failed_hop_error(
    legs: &mut Vec<crate::ActivityLeg>,
    model_id: &str,
    source: &str,
    error: &ForwardError,
) {
    legs.extend(error.extra_activity.iter().cloned());
    legs.push(failed_error_leg(model_id, source, error, true));
}

/// Record one failed hop reply as legs (inner first).
pub(crate) fn record_failed_hop_reply(legs: &mut Vec<crate::ActivityLeg>, reply: &UpstreamReply) {
    legs.extend(reply.extra_activity.iter().cloned());
    legs.push(failed_reply_leg(reply, true));
}

/// Final outcome with failed-hop legs prepended.
pub(crate) fn outcome_with_legs(
    mut outcome: Result<SendOutcome, Box<ForwardError>>,
    legs: Vec<crate::ActivityLeg>,
) -> Result<SendOutcome, Box<ForwardError>> {
    attach_failed_legs(&mut outcome, legs);
    outcome
}

/// Prepend failed-hop legs to the final outcome (its
/// own inner legs follow, chronological).
pub(crate) fn attach_failed_legs(
    outcome: &mut Result<SendOutcome, Box<ForwardError>>,
    legs: Vec<crate::ActivityLeg>,
) {
    if legs.is_empty() {
        return;
    }
    match outcome {
        Ok(SendOutcome::Buffered(reply)) => {
            let mut all = legs;
            all.append(&mut reply.extra_activity);
            reply.extra_activity = all;
        }
        Ok(SendOutcome::Live(live)) => {
            let mut all = legs;
            all.append(&mut live.extra_activity);
            live.extra_activity = all;
        }
        Err(error) => {
            let mut all = legs;
            all.extend(std::mem::take(&mut error.extra_activity).into_vec());
            error.extra_activity = all.into_boxed_slice();
        }
    }
}

/// Warp rotation hop: quota 429 burns the egress,
/// connect failure rotates away without burning.
/// The caller already claimed one global hop; a failed
/// rotation (duplicate/burnt fresh sample, connect
/// reset) claims another hop from the SAME global
/// budget and retries another fresh/pooled rotation
/// instead of failing closed with budget remaining.
/// Burn applies once (the quota egress); retries do
/// not burn untested egresses. Returns the new port.
pub(crate) async fn warp_rotate_reactive(
    state: &std::sync::Arc<AppState>,
    config: &router_core::config_store::WarpConfig,
    burn: bool,
    reason: &str,
    budget: &WarpHopBudget,
    lane: &str,
    reset_epoch: (Option<i64>, Option<u64>),
) -> Result<(u16, Option<u64>), Box<ForwardError>> {
    let (reset_unix, expected_epoch) = reset_epoch;
    let mut burn = burn;
    let mut attempts = 0usize;
    loop {
        match Box::pin(state.warp.rotate_lane_deadline_reset(
            config,
            burn,
            reason,
            lane,
            budget.remaining_time(),
            (reset_unix, expected_epoch),
        ))
        .await
        {
            Ok(port) => {
                // Atomic port+epoch for the next leg: if a
                // parallel leg rotated again, adopt its
                // snapshot whole, never a mixed pair.
                let snapshot = match state.warp.lane_snapshot(lane).await {
                    Some(snapshot) => Some(snapshot),
                    None => state.warp.active_snapshot().await,
                };
                return Ok(snapshot.map_or((port, None), |(port, epoch)| (port, Some(epoch))));
            }
            Err(error) if rotation_retry_left(budget, attempts) => {
                // A failed rotation (dead SOCKS tunnel,
                // Host unreachable, burnt/duplicate sample)
                // is part of THIS claimed hop, not a new
                // one: rebuild/resample another egress
                // inside the same client request and never
                // surface the SOCKS error while budget
                // remains. Claiming a hop per resample
                // exhausted the budget on dead samples and
                // returned 502 to the client.
                attempts += 1;
                tracing::warn!(%error, attempts,
                    "warp rotation failed; rebuilding egress within same hop");
                burn = false;
                let pace = if state.warp.is_scripted() {
                    std::time::Duration::ZERO
                } else {
                    budget
                        .remaining_time()
                        .unwrap_or(std::time::Duration::from_millis(1_500))
                        .min(std::time::Duration::from_millis(jittered_ms(1_500)))
                };
                tokio::time::sleep(pace).await;
            }
            Err(error) => {
                return Err(forward_error(
                    502,
                    format!("warp rotation failed (fail-closed): {error:#}"),
                ));
            }
        }
    }
}

/// Per-attempt send policy: live-commit permission plus
/// the global disable-fallback flag (one model/account/
/// host/endpoint, no Warp/Zen rotation — threaded into
/// every lane walk below).
#[derive(Clone)]
pub(crate) struct SendPolicy {
    pub(crate) live_stream: bool,
    pub(crate) disable_fallback: bool,
    /// Exact provider-request capture slot for this
    /// attempt (full in); fresh per attempt.
    pub(crate) capture: ProviderCapture,
}

impl SendPolicy {
    pub(crate) fn new(live_stream: bool, disable_fallback: bool) -> Self {
        Self {
            live_stream,
            disable_fallback,
            capture: crate::new_provider_capture(),
        }
    }
}

/// Whether an attempt on `source` dials the provider
/// through the Warp egress: the lane is enabled in
/// `warp.lanes` (fail-closed — supervisor failure is a
/// 502, never direct) and the lane actually uses the
/// Warp SOCKS port. Direct lanes (Qoder, buddy,
/// `MiniMax` Code — see `warp_direct_lane`) never
/// resolve the gate and dial direct; Ollama Local and
/// `OVHcloud` are named refusals, never a dial. All
/// read direct here so the request-log Warp marker
/// stays truthful.
pub(crate) fn warp_routed_for(state: &AppState, source: &str) -> bool {
    !warp_direct_lane(source)
        && source != "ollama-local"
        && source != "ovh"
        && crate::fresh_stored(state).warp.lane_enabled(source)
}

/// Stamp the Warp marker on one attempt outcome and
/// its inner legs (account/host dials of the same
/// attempt share its egress).
pub(crate) fn stamp_warp_routed(
    outcome: &mut Result<SendOutcome, Box<ForwardError>>,
    routed: bool,
    egress: &crate::EgressAttribution,
) {
    if !routed {
        return;
    }
    match outcome {
        Ok(SendOutcome::Buffered(reply)) => {
            reply.warp.mark_routed();
            if reply.egress.key.is_empty() {
                reply.egress = egress.clone();
            }
            for leg in &mut reply.extra_activity {
                leg.warp_routed = true;
                if leg.egress.key.is_empty() {
                    leg.egress = egress.clone();
                }
            }
        }
        Ok(SendOutcome::Live(live)) => {
            live.warp_routed = true;
            if live.egress.key.is_empty() {
                live.egress = egress.clone();
            }
            for leg in &mut live.extra_activity {
                leg.warp_routed = true;
                if leg.egress.key.is_empty() {
                    leg.egress = egress.clone();
                }
            }
        }
        Err(error) => {
            error.warp_routed = true;
            if error.egress.key.is_empty() {
                error.egress = egress.clone();
            }
            for leg in &mut error.extra_activity {
                leg.warp_routed = true;
                if leg.egress.key.is_empty() {
                    leg.egress = egress.clone();
                }
            }
        }
    }
}

/// Capture dispatch attribution before dialing.
pub(crate) async fn dispatch_egress(
    state: &AppState,
    source: &str,
    model_id: &str,
    routed: bool,
) -> crate::EgressAttribution {
    if !routed {
        return crate::EgressAttribution::default();
    }
    state
        .warp
        .egress_attribution(&format!("{source}:{model_id}"))
        .await
}

/// Buffered-reply variant (media lanes dial custom
/// directly, no `SendOutcome`).
pub(crate) fn stamp_warp_reply(
    outcome: &mut Result<UpstreamReply, Box<ForwardError>>,
    routed: bool,
    egress: &crate::EgressAttribution,
) {
    if !routed {
        return;
    }
    match outcome {
        Ok(reply) => {
            reply.warp.mark_routed();
            if reply.egress.key.is_empty() {
                reply.egress = egress.clone();
            }
            for leg in &mut reply.extra_activity {
                leg.warp_routed = true;
                if leg.egress.key.is_empty() {
                    leg.egress = egress.clone();
                }
            }
        }
        Err(error) => {
            error.warp_routed = true;
            if error.egress.key.is_empty() {
                error.egress = egress.clone();
            }
            for leg in &mut error.extra_activity {
                leg.warp_routed = true;
                if leg.egress.key.is_empty() {
                    leg.egress = egress.clone();
                }
            }
        }
    }
}

/// Stamp the exact provider request the lane dialed
/// (full in) onto the outcome; inner legs keep their
/// own capture when they recorded one.
pub(crate) fn stamp_provider_capture(
    outcome: &mut Result<SendOutcome, Box<ForwardError>>,
    capture: &ProviderCapture,
) {
    let Some(slot) = capture.lock().ok().map(|guard| guard.clone()) else {
        return;
    };
    match outcome {
        Ok(SendOutcome::Buffered(reply)) => {
            if let Some((payload, headers)) = slot.request {
                reply.provider_request_payload = payload;
                reply.provider_request_headers = headers;
            }
            if !slot.response.is_empty() {
                reply.provider_response_payload = slot.response;
            }
        }
        Ok(SendOutcome::Live(live)) => {
            if let Some((payload, headers)) = slot.request {
                live.provider_request_payload = payload;
                live.provider_request_headers = headers;
            }
            live.provider_capture = Some(capture.clone());
        }
        Err(error) => {
            if let Some((payload, headers)) = slot.request {
                error.provider_request_payload = payload;
                error.provider_request_headers = headers;
            }
            if !slot.response.is_empty() {
                error.provider_response_payload = slot.response;
            }
        }
    }
}

/// Buffered variant (media lanes).
pub(crate) fn stamp_provider_reply(
    outcome: &mut Result<UpstreamReply, Box<ForwardError>>,
    capture: &ProviderCapture,
) {
    let Some(slot) = capture.lock().ok().map(|guard| guard.clone()) else {
        return;
    };
    match outcome {
        Ok(reply) => {
            if let Some((payload, headers)) = slot.request {
                reply.provider_request_payload = payload;
                reply.provider_request_headers = headers;
            }
            if !slot.response.is_empty() {
                reply.provider_response_payload = slot.response;
            }
        }
        Err(error) => {
            if let Some((payload, headers)) = slot.request {
                error.provider_request_payload = payload;
                error.provider_request_headers = headers;
            }
            if !slot.response.is_empty() {
                error.provider_response_payload = slot.response;
            }
        }
    }
}

/// Pre-dial stage: pre-call operator hooks (per attempt,
/// after tokensavers + inbound guardrails, last before
/// dial; mutation NOT re-scanned, Go parity) and the
/// media-kind guard (embedding/tts/stt never chat-dial).
async fn pre_dial(
    model: &ModelDef,
    hook_run: &HookRun,
    mut parsed: router_translator::value::Value,
) -> Result<router_translator::value::Value, Box<ForwardError>> {
    if !hook_run.lists.pre.is_empty() {
        let mut ctx = hook_run.ctx.clone();
        ctx.model.clone_from(&model.id);
        let body = parsed.to_json_string().into_bytes();
        match hooks::run_stage(hooks::STAGE_PRE, &hook_run.lists.pre, &ctx, body).await {
            Ok(mutated) => {
                if let Ok(next) =
                    router_translator::value::Value::parse(&String::from_utf8_lossy(&mutated))
                {
                    parsed = next;
                }
            }
            Err(rejection) => return Err(hook_forward_error(rejection, model)),
        }
    }
    if matches!(model.kind.as_str(), "embedding" | "tts" | "stt") {
        let lane = match model.kind.as_str() {
            "tts" => "/v1/audio/speech",
            "stt" => "/v1/audio/transcriptions",
            _ => "/v1/embeddings",
        };
        return Err(forward_error_for(
            model,
            400,
            format!("{} is a {} model; use POST {lane}", model.id, model.kind),
        ));
    }
    Ok(parsed)
}

/// providerStrategies round-robin: rotate the candidate
/// start offset per request, sticky for `stickyRoundRobinLimit`
/// requests per slot. No strategy / disable-fallback =
/// stored priority order, counter untouched.
pub(crate) fn provider_strategy_rotate<T>(
    state: &AppState,
    keys: &[&str],
    items: &mut [T],
    disable_fallback: bool,
) {
    if disable_fallback || items.len() < 2 {
        return;
    }
    let raw = fresh_raw(state);
    let Some(entry) = raw
        .get("providerStrategies")
        .and_then(serde_json::Value::as_object)
        .and_then(|all| keys.iter().find_map(|key| all.get(*key)))
        .and_then(serde_json::Value::as_object)
    else {
        return;
    };
    if entry
        .get("fallbackStrategy")
        .and_then(serde_json::Value::as_str)
        != Some("round-robin")
    {
        return;
    }
    let sticky = entry
        .get("stickyRoundRobinLimit")
        .and_then(serde_json::Value::as_u64)
        .filter(|value| *value > 0)
        .unwrap_or(1);
    let counter_key = format!("provider:{}", keys.first().copied().unwrap_or_default());
    let rotation = state.combo_rotation.lock().map_or(0, |mut counters| {
        let counter = counters.entry(counter_key).or_insert(0);
        let current = *counter;
        *counter = counter.wrapping_add(1);
        current
    });
    let start = (rotation / usize::try_from(sticky).unwrap_or(1)) % items.len();
    items.rotate_left(start);
}

/// Account-walk ordering for `providerStrategies`: maps a
/// lane source to its strategy keys (Zen/Kilo synthetic
/// lanes key as opencode/kilocode in settings) and
/// rotates. disable-fallback pins stored order, counter
/// untouched (`provider_strategy_rotate`).
pub(crate) fn strategy_ordered<T>(
    state: &AppState,
    provider: &str,
    mut items: Vec<T>,
    disable_fallback: bool,
) -> Vec<T> {
    // Per-lane strategy key only: sibling lanes never
    // share a strategy (qoder-cn != qoder, the three
    // buddy lanes are isolated, MiniMax global != CN).
    // Zen/Kilo are synthetic spellings of the opencode/
    // kilocode lanes, so they key as those.
    let key = match provider {
        "zen" => "opencode",
        "kilo" => "kilocode",
        other => other,
    };
    provider_strategy_rotate(state, &[key], &mut items, disable_fallback);
    items
}

/// Pre-dial refusals: Zen/Kilo disabled connection
/// (catalog hides the lane, but combo/fusion/stale
/// members still resolve here; 503 classifies transient
/// so model failover advances), and removed-provider
/// (`CodeBuddy`, Antigravity) stale rows, which must
/// never dial nor fall into the custom lane.
fn pre_dial_refusal(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
) -> Option<Box<ForwardError>> {
    if matches!(
        model.source.as_str(),
        "codebuddy-cn" | "codebuddy-intl" | "antigravity-cli" | "antigravity" | "ag" | "agy"
    ) {
        return Some(forward_error_for(
            model,
            400,
            format!("unknown provider: {}", model.source),
        ));
    }
    if matches!(model.source.as_str(), "zen" | "kilo") {
        let lane = if model.source == "zen" {
            "opencode"
        } else {
            "kilocode"
        };
        if !crate::dashboard::stub::connection_flags(&fresh_raw(state), lane).0 {
            return Some(forward_error_for(
                model,
                503,
                format!("{} connection is disabled", model.source),
            ));
        }
    }
    None
}

/// One attempt against one model's lane (Zen executor with its
/// fingerprint rotation, or paced Kilo).
pub(crate) async fn send_once(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    model: &ModelDef,
    mut parsed: router_translator::value::Value,
    hook_run: &HookRun,
    budget: &WarpHopBudget,
    policy: SendPolicy,
) -> Result<SendOutcome, Box<ForwardError>> {
    let SendPolicy {
        live_stream,
        disable_fallback,
        capture,
    } = policy;
    // All chat lanes may commit live on a stream
    // request (normalized to chat SSE per lane).
    let stream_requested = parsed
        .get("stream")
        .and_then(router_translator::value::Value::as_bool)
        .unwrap_or(false);
    let live_stream = live_stream && stream_requested;
    if let Some(error) = pre_dial_refusal(state, model) {
        return Err(error);
    }
    parsed = pre_dial(model, hook_run, parsed).await?;
    // Warp marker for the request log: computed before
    // dispatch from the same config the lane gate reads.
    let warp_routed = warp_routed_for(state, &model.source);
    let egress = dispatch_egress(state, &model.source, &model.id, warp_routed).await;
    // Kiro Warp: inference-only opt-in,
    // fail-closed 502 when selected, never direct;
    // auth/sync/usage/project direct, 429 terminal.
    if is_oauth_lane(&model.source) {
        let mut outcome = send_oauth_lane(
            state,
            model,
            &parsed,
            budget,
            live_stream,
            disable_fallback,
            &capture,
        )
        .await;
        stamp_warp_routed(&mut outcome, warp_routed, &egress);
        stamp_provider_capture(&mut outcome, &capture);
        return outcome;
    }
    if model.source != "zen" && model.source != "kilo" {
        // Custom node (C2b): source is the node prefix.
        // Hooks above already ran; guardrails/tokensavers
        // ran before forward, ordering unchanged.
        let mut outcome = crate::forward::custom::send_custom(
            state,
            model,
            &parsed,
            budget,
            SendPolicy {
                live_stream,
                disable_fallback,
                capture: capture.clone(),
            },
        )
        .await;
        stamp_warp_routed(&mut outcome, warp_routed, &egress);
        stamp_provider_capture(&mut outcome, &capture);
        return outcome;
    }
    // Zen/Kilo are single synthetic lanes (one identity,
    // no account walk): providerStrategies has no
    // candidate list to rotate here; strategy_ordered
    // keys them opencode/kilocode if that ever changes.
    if model.source == "kilo" {
        // Stable per-conversation task id: caller's session header
        // when present, else the persisted Kilo identity task.
        let task_id = caller_task_id(caller_headers);
        let mut outcome = kilo_chat(
            state,
            model,
            parsed.clone(),
            &task_id,
            budget,
            SendPolicy {
                live_stream,
                disable_fallback,
                capture: capture.clone(),
            },
        )
        .await;
        stamp_warp_routed(&mut outcome, warp_routed, &egress);
        stamp_provider_capture(&mut outcome, &capture);
        return outcome;
    }

    let mut outcome =
        match prepare_zen_lane(state, caller_headers, budget, disable_fallback, &model.id).await {
            Ok(lane) => zen_send(state, model, &parsed, budget, lane, live_stream, &capture).await,
            Err(error) => Err(error),
        };
    let replay_task = caller_task_id(caller_headers);
    outcome = kilo_replay_if_enabled(
        state,
        (model, &parsed, budget, &replay_task),
        SendPolicy {
            live_stream,
            disable_fallback,
            capture: capture.clone(),
        },
        outcome,
    )
    .await;
    stamp_warp_routed(&mut outcome, warp_routed, &egress);
    stamp_provider_capture(&mut outcome, &capture);
    outcome
}

/// Bounded per-leg jitter: base + 0..=base/2 from
/// nanos + atomic sequence (parallel legs desync).
pub(crate) fn jittered_ms(base_ms: u64) -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::from(d.subsec_nanos()));
    let span = base_ms / 2 + 1;
    base_ms + (nanos ^ seq.wrapping_mul(0x9e37_79b9)) % span
}

/// Send-path pool checkout: new root mints until cap
/// (real pooling), bound root reuses its session.
fn pool_checkout_for_root(
    pool: &mut router_providers::zen_identity::IdentityPool,
    root: &str,
    now: i64,
) -> Option<(usize, String)> {
    let mut counter = i64::try_from(pool.entries.len()).unwrap_or(0) + 1;
    let index = pool.checkout_root_minting(root, now, &mut || {
        counter += 1;
        router_providers::zen_identity::Identity {
            session: router_providers::zen_identity::fresh_session_id(now, counter),
            ..Default::default()
        }
    })?;
    let session = pool.entries.get(index)?.identity.session.clone();
    (!session.is_empty()).then_some((index, session))
}

/// Checkin for every `zen_send` exit incl. live-commit
/// failure and hop errors: inflight never leaks.
fn pool_checkin_result(
    pool: &mut router_providers::zen_identity::IdentityPool,
    index: Option<usize>,
    result: &Result<SendOutcome, Box<ForwardError>>,
    now: i64,
) {
    if let Some(index) = index {
        let success = match result {
            Ok(SendOutcome::Buffered(reply)) => (200..300).contains(&reply.status),
            Ok(SendOutcome::Live(_)) => true,
            Err(_) => false,
        };
        pool.checkin(index, success, now);
    }
}

fn caller_task_id(headers: &CallerHeaders) -> String {
    ["x-session-id", "x-opencode-session", "x-kilocode-taskid"]
        .iter()
        .find_map(|name| {
            headers
                .get(*name)
                .and_then(|v| v.to_str().ok())
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// Kilo replay (pi-bansos mechanics): config
/// `warp.kiloReplay` + `warp.kiloReplayModel`,
/// automatic once a replay model is configured.
/// Zen Warp-terminal 429 replays once on Kilo;
/// never under disable-fallback.
fn kilo_replay_decision(
    disable_fallback: bool,
    terminal_429: bool,
    replay_model: &str,
    enabled: Option<bool>,
) -> bool {
    // Explicit kiloReplay=false always wins; absent is
    // automatic once a model is configured.
    enabled != Some(false) && !disable_fallback && terminal_429 && !replay_model.is_empty()
}

async fn kilo_replay_if_enabled(
    state: &std::sync::Arc<AppState>,
    model_parsed_budget: (
        &ModelDef,
        &router_translator::value::Value,
        &WarpHopBudget,
        &str,
    ),
    policy: SendPolicy,
    outcome: Result<SendOutcome, Box<ForwardError>>,
) -> Result<SendOutcome, Box<ForwardError>> {
    let (model, parsed, budget, task_id) = model_parsed_budget;
    let warp = crate::fresh_stored(state).warp;
    let replay_model = std::env::var("ROUTER_WARP_KILO_REPLAY_MODEL")
        .ok()
        .filter(|model| !model.is_empty())
        .unwrap_or(warp.kilo_replay_model);
    if !kilo_replay_decision(
        policy.disable_fallback,
        matches!(&outcome, Ok(SendOutcome::Buffered(reply)) if reply.status == 429),
        &replay_model,
        warp.kilo_replay,
    ) {
        return outcome;
    }
    let mut kilo_model = model.clone();
    kilo_model.source = "kilo".to_string();
    kilo_model.id = replay_model;
    tracing::warn!(model = %kilo_model.id, "zen terminal 429: kilo replay (automatic)");
    kilo_chat(state, &kilo_model, parsed.clone(), task_id, budget, policy).await
}

/// `OAuth` inference sources. Anything unlisted that is not
/// `zen`/`kilo` falls through to the custom-node lane, so every
/// `OAuth` provider with a catalog must be named here or its
/// models die as "custom provider X is not configured".
fn is_oauth_lane(source: &str) -> bool {
    matches!(
        source,
        "kiro"
            | "minimax-code"
            | "minimax-code-global"
            | "qoder"
            | "qoder-cn"
            | "qoder-team"
            | "workbuddy"
    )
}

/// One Kiro inference attempt on `port`
/// (live when streaming, else buffered).
async fn oauth_warp_attempt(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    parsed_json: &serde_json::Value,
    port: Option<u16>,
    live_stream: bool,
    disable_fallback: bool,
    capture: &ProviderCapture,
) -> Result<SendOutcome, Box<ForwardError>> {
    if live_stream {
        return crate::kiro::send_chat_live(
            state,
            model,
            parsed_json,
            port,
            disable_fallback,
            capture,
        )
        .await;
    }
    crate::kiro::send_chat(state, model, parsed_json, port, disable_fallback, capture)
        .await
        .map(|reply| SendOutcome::Buffered(Box::new(reply)))
}

/// Kiro inference lane (Warp opt-in,
/// terminal 429; live when streaming).
async fn send_oauth_lane(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    parsed: &router_translator::value::Value,
    budget: &WarpHopBudget,
    live_stream: bool,
    disable_fallback: bool,
    capture: &ProviderCapture,
) -> Result<SendOutcome, Box<ForwardError>> {
    // Qoder/buddy/MiniMax dial direct (not Warp-selectable):
    // never resolve the Warp gate for them — ensuring an
    // egress they discard could fail-closed 502 a direct
    // lane when a saved lane names them.
    let direct_lane = warp_direct_lane(&model.source);
    let warp = if direct_lane {
        None
    } else {
        warp_lane_port_budget(state, &model.source, budget, disable_fallback).await?
    };
    let reactive = warp.as_ref().is_some_and(|(_, config)| config.reactive());
    let snapshot = if warp.is_some() {
        match state.warp.lane_snapshot(&model.source).await {
            Some(snapshot) => Some(snapshot),
            None => state.warp.active_snapshot().await,
        }
    } else {
        None
    };
    let mut port = snapshot
        .map(|(port, _)| port)
        .or_else(|| warp.as_ref().map(|(port, _)| *port));
    let mut warp_epoch = snapshot.map(|(_, epoch)| epoch);
    let parsed_json: serde_json::Value =
        serde_json::from_str(&parsed.to_json_string()).unwrap_or(serde_json::Value::Null);
    if matches!(model.source.as_str(), "qoder" | "qoder-cn" | "qoder-team") {
        // Explicit branch: Qoder creds must never dial
        // the Kiro lane below. Buffered lane (live
        // commit is a named gap in qoder_chat).
        return crate::qoder_chat::send_chat(state, model, &parsed_json, disable_fallback, capture)
            .await
            .map(|reply| SendOutcome::Buffered(Box::new(reply)));
    }
    if crate::buddy::is_provider(&model.source) {
        // Explicit branch: buddy creds must never dial
        // the Kiro lane below. Buffered lane.
        return crate::buddy::chat::send_chat(
            state,
            model,
            &parsed_json,
            disable_fallback,
            capture,
        )
        .await
        .map(|reply| SendOutcome::Buffered(Box::new(reply)));
    }
    if model.source.starts_with("minimax-code") {
        return crate::checkin::minimax_send_chat(
            state,
            model,
            &parsed_json,
            disable_fallback,
            capture,
        )
        .await
        .map(|reply| SendOutcome::Buffered(Box::new(reply)));
    }
    // Kiro inference through Warp: a SOCKS
    // tunnel failure rotates egress and retries inside
    // this request (their 429 stays terminal account
    // quota, never rotated).
    let mut hop = 0usize;
    let mut hop_legs: Vec<crate::ActivityLeg> = Vec::new();
    loop {
        let outcome = oauth_warp_attempt(
            state,
            model,
            &parsed_json,
            port,
            live_stream,
            disable_fallback,
            capture,
        )
        .await;
        let Err(error) = &outcome else {
            return outcome_with_legs(outcome, hop_legs);
        };
        if !warp_socks_hop_worthy(reactive, warp.is_some(), &error.message) || !budget.claim() {
            return outcome_with_legs(outcome, hop_legs);
        }
        let (_, config) = warp.as_ref().expect("warp hop implies warp");
        let scope_lane = format!("{}:{}", model.source, model.id);
        let rotated = warp_rotate_reactive(
            state,
            config,
            false,
            "connect-retry",
            budget,
            &scope_lane,
            (None, warp_epoch),
        )
        .await;
        let Ok((new_port, epoch)) = rotated else {
            return outcome_with_legs(outcome, hop_legs);
        };
        // Failed dial stays in Request Logs as a leg of
        // the final outcome (inner legs first).
        let Err(error) = &outcome else {
            unreachable!("checked Err above")
        };
        record_failed_hop_error(&mut hop_legs, &model.id, &model.source, error);
        port = Some(new_port);
        warp_epoch = epoch;
        hop += 1;
        tracing::info!(hop, source = %model.source, "oauth socks failure: warp egress rotated");
    }
}

/// Zen send with warp reactive hops: rotate egress +
/// identity on quota 429 / connect 502 within the
/// global hop budget, else surface the outcome.
/// Live Zen commit: normalize incrementally (responses
/// decoder / tool filter), peek the first decisive frame
/// pre-commit inside the hop loop; an error frame /
/// peek failure rotates egress before the first client
/// byte instead of committing a 200 error frame.
async fn zen_live_commit(
    model: &ModelDef,
    parsed: &router_translator::value::Value,
    plan: &router_providers::zen_executor::AttemptPlan,
    outcome: &router_providers::zen_executor::ZenOutcome,
    raw: super::stream::ChunkStream,
    disable_fallback: bool,
    capture: &ProviderCapture,
) -> super::stream::PeekLive {
    let raw = super::stream::capture_stream(raw, capture.clone());
    let normalized = super::stream::transform_stream(
        raw,
        Box::new(crate::forward::reply::ZenStreamTransform::new(
            &model.id,
            plan.responses_wire,
            parsed,
        )),
    );
    let deadline = first_frame_deadline(tokio::time::Instant::now(), disable_fallback);
    super::stream::peek_live_classified(
        normalized,
        outcome.status,
        outcome.headers.clone(),
        &model.id,
        &model.source,
        "",
        deadline,
    )
    .await
}

/// Buffered Zen reply constructor (verbatim verdicts,
/// error frames) with hop legs attached.
fn zen_buffered(
    model: &ModelDef,
    plan: &router_providers::zen_executor::AttemptPlan,
    outcome: router_providers::zen_executor::ZenOutcome,
    hop_legs: Vec<crate::ActivityLeg>,
    warp_terminal: bool,
) -> SendOutcome {
    SendOutcome::Buffered(Box::new(UpstreamReply {
        status: outcome.status,
        content_type: outcome.headers.get("content-type").cloned(),
        headers: outcome.headers,
        body: outcome.body,
        model_id: model.id.clone(),
        source: model.source.clone(),
        connection_id: String::new(),
        responses_wire: plan.responses_wire,
        extra_activity: hop_legs,
        guardrail_stream_block: false,
        warp: crate::WarpMark::new(warp_terminal, false),
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: std::collections::BTreeMap::new(),
        provider_response_payload: String::new(),
    }))
}

/// Classify a Zen 429 for Warp hops: `Some(burn)` when
/// hop-worthy (quota burns the model-scoped egress,
/// session/transient hops clean), `None` to surface
/// (not 429, shape-invalid, `x-should-retry: false`).
fn zen_429_burn(
    outcome: &router_providers::zen_executor::ZenOutcome,
    plan: &router_providers::zen_executor::AttemptPlan,
) -> Option<bool> {
    let decision = router_providers::zen_executor::warp_zen_kilo_retry_decision(
        outcome.status,
        router_providers::zen_executor::gate_shape_ok(&plan.transformed, plan.responses_wire),
        &outcome.headers,
        &outcome.body,
    );
    match decision {
        router_providers::zen_executor::Warp429Decision::BurnHop => Some(true),
        router_providers::zen_executor::Warp429Decision::HopNoBurn(_) => Some(false),
        router_providers::zen_executor::Warp429Decision::Surface(_) => None,
    }
}

/// Exact per-IP reset from a burning 429, if upstream sent one.
fn exact_reset(
    burn: bool,
    headers: &std::collections::BTreeMap<String, String>,
    body: &[u8],
) -> Option<i64> {
    burn.then(|| {
        router_providers::zen_executor::warp_429_reset_unix(crate::warp::now_unix(), headers, body)
    })
    .flatten()
}

/// Name why rotation stopped: device logs must
/// distinguish classification surface, reactive off /
/// disable-fallback, and budget exhausted.
fn zen_429_surface_log(hop: usize, decision: Option<bool>, lane: &ZenLane, budget: &WarpHopBudget) {
    tracing::warn!(
        hop,
        decision = ?decision,
        reactive = lane.reactive(),
        disable_fallback = lane.disable_fallback,
        warp = lane.warp.is_some(),
        budget_active = budget.active(),
        budget_remaining = budget.remaining(),
        "zen 429 surfaced without warp hop"
    );
}

async fn zen_hop_leg(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    lane: &ZenLane,
    hop: usize,
    burn: bool,
    outcome: &router_providers::zen_executor::ZenOutcome,
) -> crate::ActivityLeg {
    crate::ActivityLeg {
        model: super::auth::published_model_id(model),
        upstream: model.source.clone(),
        connection_id: String::new(),
        input_tokens: 0,
        output_tokens: 0,
        cached_tokens: 0,
        cost: 0.0,
        duration_ms: 0,
        status: format!("warp-hop-{}", hop + 1),
        status_code: Some(i64::from(outcome.status)),
        context_window: None,
        max_output_tokens: None,
        upstream_error: format!(
            "hop {} {} reset={}",
            hop + 1,
            if burn { "burn" } else { "hop-no-burn" },
            exact_reset(burn, &outcome.headers, &outcome.body)
                .map_or_else(|| "nominal".to_string(), |at| at.to_string())
        ),
        response_headers: std::collections::BTreeMap::new(),
        attempt_index: i64::try_from(hop + 1).unwrap_or(0),
        started_at_ms: 0,
        provider_request_payload: String::new(),
        provider_response_payload: String::new(),
        provider_request_headers: std::collections::BTreeMap::new(),
        warp_routed: true,
        egress: state.warp.egress_attribution(&lane.scope_lane).await,
    }
}

async fn zen_send(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    parsed: &router_translator::value::Value,
    budget: &WarpHopBudget,
    lane: ZenLane,
    live_stream: bool,
    capture: &ProviderCapture,
) -> Result<SendOutcome, Box<ForwardError>> {
    let pool_index = lane.pool_index;
    let result = zen_send_inner(state, model, parsed, budget, lane, live_stream, capture).await;
    pool_checkin_result(
        &mut *state.zen_pool.lock().await,
        pool_index,
        &result,
        now_ms(),
    );
    result
}

/// One Zen warp hop: rotate egress, mint identity for
/// the new epoch. Err = rotation exhausted.
async fn zen_rotate_hop(
    state: &std::sync::Arc<AppState>,
    config: &router_core::config_store::WarpConfig,
    lane: &mut ZenLane,
    budget: &WarpHopBudget,
    burn: bool,
    reset_unix: Option<i64>,
) -> Result<(), Box<ForwardError>> {
    let (port, epoch) = warp_rotate_reactive(
        state,
        config,
        burn,
        if burn { "reactive" } else { "connect-retry" },
        budget,
        &lane.scope_lane.clone(),
        (reset_unix, lane.epoch),
    )
    .await?;
    lane.warp_port = Some(port);
    lane.epoch = epoch;
    let epoch = lane.epoch.unwrap_or_default();
    (lane.headers, lane.generation, lane.variant) =
        mint_hop_identity(state, &lane.headers, epoch).await?;
    Ok(())
}

enum ZenStreamStep {
    Continue,
    Return(Result<SendOutcome, Box<ForwardError>>),
    Verdict(router_providers::zen_executor::ZenOutcome),
}

/// Streaming pre-commit peek inside the Zen hop loop:
/// error frame / peek failure rotates before the first
/// client byte; good first frame commits with legs.
async fn zen_stream_step(
    ctx: (
        &std::sync::Arc<AppState>,
        &ModelDef,
        &router_translator::value::Value,
        &WarpHopBudget,
        &ProviderCapture,
    ),
    lane: &mut ZenLane,
    hop_state: (
        &mut usize,
        &mut Vec<crate::ActivityLeg>,
        &mut Option<router_providers::zen_executor::ZenOutcome>,
    ),
    attempt: (
        &router_providers::zen_executor::ZenOutcome,
        &router_providers::zen_executor::AttemptPlan,
        super::stream::ChunkStream,
    ),
) -> ZenStreamStep {
    let (state, model, parsed, budget, capture) = ctx;
    let (hop, hop_legs, last_verdict) = hop_state;
    let (outcome, plan, raw) = attempt;
    // Streaming pre-commit peek INSIDE the hop loop:
    // error frame / peek failure rotates before the
    // first client byte; a good first frame commits
    // with hop legs attached and records proven-200.
    match zen_live_commit(
        model,
        parsed,
        plan,
        outcome,
        raw,
        lane.disable_fallback,
        capture,
    )
    .await
    {
        super::stream::PeekLive::Outcome(mut committed) => {
            match &mut committed {
                SendOutcome::Buffered(reply) => {
                    let mut legs = std::mem::take(hop_legs);
                    legs.append(&mut reply.extra_activity);
                    reply.extra_activity = legs;
                }
                SendOutcome::Live(live) => {
                    let mut legs = std::mem::take(hop_legs);
                    legs.append(&mut live.extra_activity);
                    live.extra_activity = legs;
                }
            }
            if lane.warp.is_some() {
                state.warp.record_proven(&lane.scope_lane).await;
            }
            ZenStreamStep::Return(Ok(committed))
        }
        super::stream::PeekLive::ErrorFrame(body) => {
            let frame_outcome = router_providers::zen_executor::ZenOutcome {
                status: outcome.status,
                headers: outcome.headers.clone(),
                body,
                rotations: outcome.rotations,
            };
            if lane.reactive()
                && let Some((_, config)) = lane.warp.as_ref()
                && budget.claim()
            {
                hop_legs.push(zen_hop_leg(state, model, lane, *hop, false, &frame_outcome).await);
                let config = config.clone();
                if zen_rotate_hop(state, &config, lane, budget, false, None)
                    .await
                    .is_ok()
                {
                    *hop += 1;
                    return ZenStreamStep::Continue;
                }
                // Rotation exhausted: error frame
                // verbatim, not synthetic 502.
                return ZenStreamStep::Return(Ok(zen_buffered(
                    model,
                    plan,
                    frame_outcome,
                    std::mem::take(hop_legs),
                    true,
                )));
            }
            ZenStreamStep::Return(Ok(zen_buffered(
                model,
                plan,
                frame_outcome,
                std::mem::take(hop_legs),
                false,
            )))
        }
        super::stream::PeekLive::Failed(message) => {
            if lane.reactive()
                && let Some((_, config)) = lane.warp.as_ref()
                && budget.claim()
            {
                hop_legs.push(zen_hop_leg(state, model, lane, *hop, false, outcome).await);
                let config = config.clone();
                if zen_rotate_hop(state, &config, lane, budget, false, None)
                    .await
                    .is_ok()
                {
                    *hop += 1;
                    return ZenStreamStep::Continue;
                }
            }
            if let Some(verdict) = last_verdict.take() {
                return ZenStreamStep::Verdict(verdict);
            }
            ZenStreamStep::Return(Err(forward_error(
                502,
                format!("upstream request failed: {message}"),
            )))
        }
    }
}

async fn zen_send_inner(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    parsed: &router_translator::value::Value,
    budget: &WarpHopBudget,
    mut lane: ZenLane,
    live_stream: bool,
    capture: &ProviderCapture,
) -> Result<SendOutcome, Box<ForwardError>> {
    let mut hop = 0usize;
    let mut hop_legs: Vec<crate::ActivityLeg> = Vec::new();
    let mut connect_error = String::new();
    // Last real upstream verdict: rotation exhaustion
    // after it surfaces it verbatim, never synthetic 502.
    let mut last_verdict: Option<router_providers::zen_executor::ZenOutcome> = None;
    let (outcome, plan, captured) = loop {
        let (outcome, plan, hop_connect_error, mut captured) =
            zen_hop_attempt(state, model, parsed, &lane, live_stream, capture).await?;
        if let Some(error) = hop_connect_error {
            connect_error = error;
        }
        if live_stream
            && (200..300).contains(&outcome.status)
            && let Some(raw) = captured.take()
        {
            match zen_stream_step(
                (state, model, parsed, budget, capture),
                &mut lane,
                (&mut hop, &mut hop_legs, &mut last_verdict),
                (&outcome, &plan, raw),
            )
            .await
            {
                ZenStreamStep::Continue => continue,
                ZenStreamStep::Return(result) => return result,
                ZenStreamStep::Verdict(verdict) => break (verdict, plan, None),
            }
        }
        // Hop on quota 429 / 403 / 5xx / connect in
        // budget; each hop mints identity for the new
        // epoch. Keep rotating inside this client
        // request until success or budget/deadline —
        // the client never resends to trigger rotation.
        let connect_502 = outcome.status == 502 && outcome.body.is_empty();
        let decision = zen_429_burn(&outcome, &plan);
        let hop_worthy = (decision.is_some() && lane.reactive())
            || connect_502
            || is_socks_failure(&connect_error);
        if hop_worthy
            && let Some((_, config)) = lane.warp.as_ref()
            && budget.claim()
        {
            let burn = decision == Some(true);
            if !connect_502 {
                last_verdict = Some(router_providers::zen_executor::ZenOutcome {
                    status: outcome.status,
                    headers: outcome.headers.clone(),
                    body: outcome.body.clone(),
                    rotations: outcome.rotations,
                });
            }
            hop_legs.push(zen_hop_leg(state, model, &lane, hop, burn, &outcome).await);
            let config = config.clone();
            let reset = exact_reset(burn, &outcome.headers, &outcome.body);
            if zen_rotate_hop(state, &config, &mut lane, budget, burn, reset)
                .await
                .is_err()
            {
                // Rotation exhausted: last upstream
                // verdict verbatim (429/403/5xx as
                // received), never synthetic 502. Only a
                // pure connect failure with no verdict
                // keeps the synthetic 502 in zen_finish.
                if connect_502 && let Some(verdict) = last_verdict.take() {
                    break (verdict, plan, None);
                }
                break (outcome, plan, captured);
            }
            hop += 1;
            tracing::info!(
                hop,
                epoch = lane.epoch.unwrap_or_default(),
                status = outcome.status,
                "zen hop: warp egress + identity rotated"
            );
            continue;
        }
        if outcome.status == 429 {
            zen_429_surface_log(hop, decision, &lane, budget);
        }
        break (outcome, plan, captured);
    };
    zen_finish(
        (state, model, parsed, budget),
        (&lane, live_stream, capture),
        outcome,
        plan,
        captured,
        (&connect_error, hop),
        hop_legs,
    )
    .await
}

async fn zen_finish(
    model_parsed_budget: (
        &std::sync::Arc<AppState>,
        &ModelDef,
        &router_translator::value::Value,
        &WarpHopBudget,
    ),
    lane_live_capture: (&ZenLane, bool, &ProviderCapture),
    outcome: router_providers::zen_executor::ZenOutcome,
    plan: router_providers::zen_executor::AttemptPlan,
    captured: Option<super::stream::ChunkStream>,
    connect_error_hop: (&str, usize),
    hop_legs: Vec<crate::ActivityLeg>,
) -> Result<SendOutcome, Box<ForwardError>> {
    let (state, model, parsed, budget) = model_parsed_budget;
    let (lane, live_stream, capture) = lane_live_capture;
    let (connect_error, hop) = connect_error_hop;
    let connect_502 = outcome.status == 502 && outcome.body.is_empty();
    if connect_502 && !connect_error.is_empty() {
        // No upstream verdict exists and rotation budget
        // is truly exhausted: synthetic 502, named.
        let mut error = forward_error(502, format!("upstream request failed: {connect_error}"));
        error.extra_activity = hop_legs.into_boxed_slice();
        return Err(error);
    }
    tracing::info!(
        model = %model.id,
        status = outcome.status,
        rotations = outcome.rotations,
        hop,
        "zen attempt finished"
    );
    if live_stream
        && (200..300).contains(&outcome.status)
        && let Some(raw) = captured
    {
        // Fallback path (peek normally runs in-loop).
        return match zen_live_commit(
            model,
            parsed,
            &plan,
            &outcome,
            raw,
            lane.disable_fallback,
            capture,
        )
        .await
        {
            super::stream::PeekLive::Outcome(mut committed) => {
                match &mut committed {
                    SendOutcome::Buffered(reply) => reply.extra_activity = hop_legs,
                    SendOutcome::Live(live) => live.extra_activity = hop_legs,
                }
                if lane.warp.is_some() {
                    state.warp.record_proven(&lane.scope_lane).await;
                }
                Ok(committed)
            }
            super::stream::PeekLive::ErrorFrame(body) => Ok(zen_buffered(
                model,
                &plan,
                router_providers::zen_executor::ZenOutcome {
                    status: outcome.status,
                    headers: outcome.headers.clone(),
                    body,
                    rotations: outcome.rotations,
                },
                hop_legs,
                false,
            )),
            super::stream::PeekLive::Failed(message) => Err(forward_error(
                502,
                format!("upstream request failed: {message}"),
            )),
        };
    }
    if (200..300).contains(&outcome.status) && lane.warp.is_some() {
        state.warp.record_proven(&lane.scope_lane).await;
    }
    let warp_terminal =
        lane.reactive() && budget.active() && zen_429_burn(&outcome, &plan).is_some();
    Ok(zen_buffered(model, &plan, outcome, hop_legs, warp_terminal))
}

/// One Zen hop attempt outcome: executor outcome, the
/// plan it ran, and the connect error when the first
/// send failed (synthetic 502 outcome then).
type ZenHopOutcome = (
    router_providers::zen_executor::ZenOutcome,
    router_providers::zen_executor::AttemptPlan,
    Option<String>,
    Option<super::stream::ChunkStream>,
);

type ZenSendFuture = std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Result<(u16, BTreeMap<String, String>, Vec<u8>), String>>
            + Send,
    >,
>;

fn zen_send_closure(
    warp_port: Option<u16>,
    disable_fallback: bool,
    captured: std::sync::Arc<Mutex<Option<super::stream::ChunkStream>>>,
    live_stream: bool,
    capture: ProviderCapture,
    variant_cell: std::sync::Arc<Mutex<i64>>,
) -> impl FnMut(String, BTreeMap<String, String>, Vec<u8>) -> ZenSendFuture {
    move |url: String, headers: BTreeMap<String, String>, payload: Vec<u8>| {
        capture_provider_request_url(&capture, &url, &payload, headers.clone());
        let captured = captured.clone();
        // TLS fingerprint variant rides the identity
        // rotation: executor rotations update the cell
        // before redialing, so the ClientHello changes
        // with the session/UA instead of staying baseline.
        let variant = variant_cell.lock().map_or(0, |v| *v);
        Box::pin(async move {
            if let Ok(mut slot) = captured.lock() {
                *slot = None;
            }
            // Fresh client (fresh TCP+TLS) per dial: a
            // pooled dead connection must not fail every
            // rotation. Direct-lane pre-response connect
            // failures retry the identical request;
            // Warp lanes rotate egress in the hop loop
            // instead of redialing the same egress.
            let retries = if warp_port.is_none() {
                super::stream::connect_retries(disable_fallback)
            } else {
                0
            };
            let mut attempt = 0usize;
            let response = loop {
                let client =
                    router_providers::fingerprint::bun_client_proxy_variant(warp_port, variant)
                        .map_err(|e| error_chain(&e))?;
                let mut request = client
                    .post(&url)
                    .headers(to_header_map(&headers))
                    .body(payload.clone());
                if !live_stream {
                    // Buffered bound only: a live stream
                    // past 120s is legitimate generation,
                    // governed by producer idle/total.
                    request = request.timeout(std::time::Duration::from_secs(120));
                }
                match request.send().await {
                    Ok(response) => break response,
                    Err(e) if is_connect_failure(&e) && attempt < retries => {
                        tracing::warn!(
                            attempt,
                            error = %error_chain(&e),
                            "zen connect failed; redialing fresh"
                        );
                        tokio::time::sleep(connect_retry_delay(attempt)).await;
                        attempt += 1;
                    }
                    Err(e) => return Err(error_chain(&e)),
                }
            };
            let status = response.status().as_u16();
            let resp_headers: BTreeMap<String, String> = response
                .headers()
                .iter()
                .filter_map(|(k, v)| {
                    v.to_str()
                        .ok()
                        .map(|v| (k.as_str().to_lowercase(), v.to_string()))
                })
                .collect();
            if live_stream && (200..300).contains(&status) {
                if let Ok(mut slot) = captured.lock() {
                    *slot = Some(wreq_chunk_stream(response));
                }
                return Ok((status, resp_headers, Vec::new()));
            }
            // Live error bodies keep a read bound (the
            // request total timeout is off for streams).
            let body = if live_stream {
                tokio::time::timeout(std::time::Duration::from_secs(30), response.bytes())
                    .await
                    .map_err(|_| "upstream error body read timeout".to_string())?
                    .map_err(|e| error_chain(&e))?
            } else {
                response.bytes().await.map_err(|e| error_chain(&e))?
            };
            Ok((status, resp_headers, body.to_vec()))
        })
    }
}

async fn zen_hop_attempt(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    parsed: &router_translator::value::Value,
    lane: &ZenLane,
    live_stream: bool,
    capture: &ProviderCapture,
) -> Result<ZenHopOutcome, Box<ForwardError>> {
    // Plan rebuilt per hop: prompt_cache_key tracks
    // the hop's fresh session identity.
    let session = lane
        .headers
        .get("x-opencode-session")
        .cloned()
        .unwrap_or_default();
    let plan = attempt_plan(
        parsed,
        &model.id,
        &model.wire_api,
        model.max_tokens,
        model.reasoning,
        &session,
    );
    let url = if plan.responses_wire {
        endpoint(&zen_base_url(), "responses")
    } else {
        endpoint(&zen_base_url(), "chat/completions")
    };
    // Live capture: a 2xx response body streams
    // (executor rotation judges only 429 status/body,
    // which stays buffered); the slot clears per send
    // so a rotation never leaks a stale stream.
    let captured: std::sync::Arc<Mutex<Option<super::stream::ChunkStream>>> =
        std::sync::Arc::new(Mutex::new(None));
    let variant_cell = std::sync::Arc::new(Mutex::new(lane.variant));
    let send = zen_send_closure(
        lane.warp_port,
        lane.disable_fallback,
        captured.clone(),
        live_stream,
        capture.clone(),
        variant_cell.clone(),
    );
    let rotate_state = state.clone();
    let generation_cell = std::sync::Arc::new(Mutex::new(lane.generation));
    let rotate = move |prev: BTreeMap<String, Vec<String>>| {
        let state = rotate_state.clone();
        let generation_cell = generation_cell.clone();
        let variant_cell = variant_cell.clone();
        async move {
            let expected = generation_cell.lock().map_or(0, |g| *g);
            let mut store = state.store.lock().await;
            let (headers, variant, current) = store.rotate_cas(&prev, expected, now_ms())?;
            if let Ok(mut guard) = generation_cell.lock() {
                *guard = current;
            }
            if let Ok(mut guard) = variant_cell.lock() {
                *guard = variant;
            }
            Ok(headers)
        }
    };
    let mut connect_error = None;
    let outcome = match execute_zen(
        crate::ZenAttempt {
            url: &url,
            plan: &plan,
            wire_api: &model.wire_api,
            headers: lane.headers.clone(),
            free_auth: lane.free_auth,
            rotation_disabled: lane.rotation_disabled,
        },
        rotate,
        send,
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(e) => {
            // First-send connect/SOCKS failure: same
            // hop treatment as a mid-rotation 502.
            connect_error = Some(e);
            router_providers::zen_executor::ZenOutcome {
                status: 502,
                headers: std::collections::BTreeMap::new(),
                body: Vec::new(),
                rotations: 0,
            }
        }
    };
    let captured = captured.lock().ok().and_then(|mut slot| slot.take());
    Ok((outcome, plan, connect_error, captured))
}

/// Prepared Zen lane: warp egress (when enabled), the
/// identity headers bound to its epoch, and the lane
/// flags the hop loop judges.
struct ZenLane {
    warp: Option<(u16, router_core::config_store::WarpConfig)>,
    warp_port: Option<u16>,
    /// Egress epoch paired atomically with `warp_port`
    /// (burn guard + identity bind).
    epoch: Option<u64>,
    headers: BTreeMap<String, String>,
    generation: u64,
    /// TLS fingerprint variant for the current identity
    /// rotation count; applied on every dial.
    variant: i64,
    /// Model-scoped burnt lane (`zen:<model>`).
    scope_lane: String,
    free_auth: bool,
    rotation_disabled: bool,
    disable_fallback: bool,
    pool_index: Option<usize>,
}

impl ZenLane {
    /// Warp reactive hops armed for this request.
    fn reactive(&self) -> bool {
        // Same-model egress rotation: never gated by
        // disable-fallback (cross-provider only).
        self.warp
            .as_ref()
            .is_some_and(|(_, config)| config.reactive())
    }
}

async fn prepare_zen_lane(
    state: &std::sync::Arc<AppState>,
    caller_headers: &CallerHeaders,
    budget: &WarpHopBudget,
    disable_fallback: bool,
    model_id: &str,
) -> Result<ZenLane, Box<ForwardError>> {
    // Burnt scope is per model: one model's quota 429
    // must not burn the egress for every Zen model.
    let scope_lane = format!("zen:{model_id}");
    let caller: BTreeMap<String, Vec<String>> = caller_headers
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|v| (k.as_str().to_string(), vec![v.to_string()]))
        })
        .collect();
    // Warp lane first: identity binds to the CURRENT
    // egress epoch, so a proactive/manual rotation since
    // the last request mints a fresh Zen session before
    // this request dials (quota keys on session identity
    // as well as egress IP; reusing one session across
    // egresses kept 429ing on every fresh IP). A
    // caller-supplied session is burned on epoch change
    // too — preserving it defeated manual rotation for
    // real OpenCode clients; same-epoch requests keep
    // caller continuity. Reactive hops mint fresh.
    let warp =
        warp_lane_port_budget_scoped(state, "zen", &scope_lane, budget, disable_fallback).await?;
    let reactive = warp.as_ref().is_some_and(|(_, config)| config.reactive());
    // Atomic port+epoch: a parallel rotation between
    // ensure and epoch read must not pair this port
    // with the newer egress's epoch.
    let snapshot = if warp.is_some() {
        match state.warp.lane_snapshot(&scope_lane).await {
            Some(snapshot) => Some(snapshot),
            None => state.warp.active_snapshot().await,
        }
    } else {
        None
    };
    let warp_port = snapshot
        .map(|(port, _)| port)
        .or_else(|| warp.as_ref().map(|(port, _)| *port));
    let caller_session = caller_headers
        .get("x-opencode-session")
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    let epoch = snapshot.map(|(_, epoch)| epoch);
    // Identity snapshot under the lock; execution runs
    // outside it (parallel panel legs), rotation re-locks
    // and CASes on this generation.
    let (headers, generation, variant) = {
        let mut store = state.store.lock().await;
        // Disable-fallback: Zen identity rotation off —
        // no egress-epoch mint, and the burned-identity
        // settle inside opencode_headers must not mint
        // either (rotation_env forced off under the lock
        // for this snapshot only, restored before unlock).
        let saved_rotation_env =
            disable_fallback.then(|| std::mem::replace(&mut store.rotation_env, "off".to_string()));
        if !disable_fallback
            && let Some(epoch) = epoch
            && store.bind_egress_epoch(epoch, now_ms(), caller_session.as_deref())
        {
            tracing::info!(epoch, "zen identity minted for warp egress epoch");
        }
        let shaped = store.opencode_headers(Some(&caller), false, now_ms());
        if let Some(saved) = saved_rotation_env {
            store.rotation_env = saved;
        }
        (shaped, store.generation, store.fingerprint_variant())
    };
    let mut headers: BTreeMap<String, String> = headers
        .into_iter()
        .map(|(k, v)| (k.to_lowercase(), v))
        .collect();
    headers.insert("content-type".to_string(), "application/json".to_string());
    headers.insert("accept".to_string(), "*/*".to_string());
    headers.insert("accept-encoding".to_string(), "gzip, deflate".to_string());
    let free_auth = headers.get("authorization").map(String::as_str) == Some("Bearer public");
    // Warp reactive lane: a 429 is IP-quota shaped and
    // identity is already fresh per egress epoch, so
    // executor identity rotations on the SAME egress
    // only burn upstream calls/time (3 per hop, probe
    // a5f83cd: 8 hops exhausted in 50.6s). Surface the
    // 429 at once and hop egress instead.
    // Identity pool (env-gated, default off): bind this
    // conversation root to a pooled session so parallel
    // conversations do not disturb each other. Quota
    // keys on egress; pool is affinity, not escape.
    let mut pool_index = None;
    if !disable_fallback
        && router_core::config::env::value("ROUTER_ZEN_IDENTITY_POOL").as_deref() == Some("1")
    {
        let root = caller_task_id(caller_headers);
        if !root.is_empty() {
            let mut pool = state.zen_pool.lock().await;
            if let Some((index, session)) = pool_checkout_for_root(&mut pool, &root, now_ms()) {
                headers.insert("x-opencode-session".to_string(), session);
                pool_index = Some(index);
            }
        }
    }
    let rotation_disabled = disable_fallback
        || reactive
        || zen_rotation_disabled(
            &router_core::config::env::value("ROUTER_ZEN_ROTATION").unwrap_or_default(),
        );
    Ok(ZenLane {
        warp,
        warp_port,
        epoch,
        headers,
        generation,
        variant,
        scope_lane,
        free_auth,
        rotation_disabled,
        disable_fallback,
        pool_index,
    })
}

/// Mint the fresh Zen identity for a warp hop's new
/// egress epoch, preserving non-identity headers.
/// Returns (headers, identity generation). Identity
/// values are never logged.
async fn mint_hop_identity(
    state: &std::sync::Arc<AppState>,
    headers: &BTreeMap<String, String>,
    epoch: u64,
) -> Result<(BTreeMap<String, String>, u64, i64), Box<ForwardError>> {
    let prev: BTreeMap<String, Vec<String>> = headers
        .iter()
        .map(|(k, v)| (k.clone(), vec![v.clone()]))
        .collect();
    let mut store = state.store.lock().await;
    let (rotated, variant, generation) = store
        .rotate_for_egress(&prev, epoch, now_ms())
        .map_err(|e| forward_error(500, e))?;
    let mut headers: BTreeMap<String, String> = rotated
        .into_iter()
        .filter_map(|(k, vs)| vs.into_iter().next().map(|v| (k, v)))
        .collect();
    for (name, value) in [
        ("content-type", "application/json"),
        ("accept", "*/*"),
        ("accept-encoding", "gzip, deflate"),
    ] {
        headers
            .entry(name.to_string())
            .or_insert_with(|| value.to_string());
    }
    Ok((headers, generation, variant))
}

/// Request-log leg for one Kilo warp hop (parity with
/// Zen hop legs; Kilo legs were absent from logs).
async fn kilo_hop_leg(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    scope_lane: &str,
    hop: usize,
    burn: bool,
    status: u16,
) -> crate::ActivityLeg {
    crate::ActivityLeg {
        model: super::auth::published_model_id(model),
        upstream: model.source.clone(),
        status: format!("warp-hop-{}", hop + 1),
        status_code: Some(i64::from(status)),
        upstream_error: format!(
            "hop {} {}",
            hop + 1,
            if burn { "burn" } else { "hop-no-burn" }
        ),
        attempt_index: i64::try_from(hop + 1).unwrap_or(0),
        warp_routed: true,
        egress: state.warp.egress_attribution(scope_lane).await,
        ..Default::default()
    }
}

/// Last Kilo upstream verdict as a buffered outcome
/// (rotation exhaustion surfaces it verbatim).
type KiloVerdict = (u16, Option<String>, BTreeMap<String, String>, Vec<u8>);

fn kilo_verdict_outcome(
    model: &ModelDef,
    verdict: KiloVerdict,
    hop_legs: Vec<crate::ActivityLeg>,
) -> SendOutcome {
    let (status, content_type, headers, body) = verdict;
    SendOutcome::Buffered(Box::new(UpstreamReply {
        status,
        content_type,
        headers,
        body,
        model_id: model.id.clone(),
        source: model.source.clone(),
        connection_id: String::new(),
        responses_wire: false,
        extra_activity: hop_legs,
        guardrail_stream_block: false,
        warp: crate::WarpMark::new(true, false),
        egress: crate::EgressAttribution::default(),
        provider_request_payload: String::new(),
        provider_request_headers: std::collections::BTreeMap::new(),
        provider_response_payload: String::new(),
    }))
}

fn kilo_mint_identity(headers: &mut BTreeMap<String, String>) {
    headers.insert("x-kilocode-taskid".to_string(), kilo::fresh_task_id());
    headers.insert("x-kilocode-machineid".to_string(), kilo::fresh_machine_id());
}

pub(crate) async fn kilo_chat(
    state: &std::sync::Arc<AppState>,
    model: &ModelDef,
    parsed: router_translator::value::Value,
    caller_task_id: &str,
    budget: &WarpHopBudget,
    policy: SendPolicy,
) -> Result<SendOutcome, Box<ForwardError>> {
    let SendPolicy {
        live_stream,
        disable_fallback,
        capture,
    } = policy;
    {
        let mut pacer = state.kilo_pacer.lock().await;
        let wait = pacer.wait_ms(model, now_ms());
        if wait > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(
                u64::try_from(wait).unwrap_or(0),
            ))
            .await;
        }
        pacer.mark_start(model, now_ms());
    }
    let mut body = parsed.with(
        "model",
        router_translator::value::Value::from(model.id.as_str()),
    );
    strip_reasoning_details_history(&mut body);
    clamp_max_tokens(&mut body, model.max_tokens, model.reasoning);
    let payload = router_translator::ordered::marshal(&body);
    let identity = kilo::Identity::load_or_create(&state.data_dir);
    let task_id = if caller_task_id.is_empty() {
        identity.task_id.as_str()
    } else {
        caller_task_id
    };
    let mut headers = state
        .kilo_config
        .headers_with_identity(task_id, &identity.machine_id);
    headers.insert("content-type".to_string(), "application/json".to_string());
    headers.insert(
        "accept".to_string(),
        if live_stream {
            "text/event-stream".to_string()
        } else {
            "*/*".to_string()
        },
    );
    // Operator header overrides apply to the Kilo lane only.
    // The Zen lane must NOT apply them: its exact Bun
    // identity/fingerprint is the lane's whole mechanism.
    for (name, value) in crate::dashboard::stub::override_headers(&fresh_raw(state), "kilocode") {
        if let Some(value) = value.as_str() {
            headers.insert(name.to_ascii_lowercase(), value.to_string());
        }
    }
    capture_provider_request_url(&capture, &kilo_chat_url(), &payload, headers.clone());
    // Warp lane (W2) with reactive 429 egress hops.
    // Burnt scope is per model, like Zen.
    let scope_lane = format!("kilo:{}", model.id);
    let warp =
        warp_lane_port_budget_scoped(state, "kilo", &scope_lane, budget, disable_fallback).await?;
    let reactive = warp.as_ref().is_some_and(|(_, config)| config.reactive());
    if reactive && let Some(retry_after) = state.warp.lane_parked(&scope_lane).await {
        tracing::warn!(lane = %scope_lane, retry_after, "kilo lane parked: burnt pool, no redial");
        return Ok(SendOutcome::Buffered(Box::new(UpstreamReply {
            status: 429,
            content_type: Some("application/json".to_string()),
            headers: BTreeMap::from([("retry-after".to_string(), retry_after.to_string())]),
            body: format!(
                "{{\"error\":{{\"message\":\"kilo model lane parked: warp egress pool burnt for this model, retry after {retry_after}s\",\"code\":\"lane_parked\"}}}}"
            )
            .into_bytes(),
            model_id: model.id.clone(),
            source: model.source.clone(),
            connection_id: String::new(),
            responses_wire: false,
            extra_activity: Vec::new(),
            guardrail_stream_block: false,
            warp: crate::WarpMark::new(true, false),
            egress: crate::EgressAttribution::default(),
            provider_request_payload: String::new(),
            provider_request_headers: std::collections::BTreeMap::new(),
            provider_response_payload: String::new(),
        })));
    }
    let snapshot = if warp.is_some() {
        match state.warp.lane_snapshot(&scope_lane).await {
            Some(snapshot) => Some(snapshot),
            None => state.warp.active_snapshot().await,
        }
    } else {
        None
    };
    let mut warp_port = snapshot
        .map(|(port, _)| port)
        .or_else(|| warp.as_ref().map(|(port, _)| *port));
    let mut warp_epoch = snapshot.map(|(_, epoch)| epoch);
    let mut hop = 0usize;
    let mut connect_retries = 0usize;
    let mut hop_legs: Vec<crate::ActivityLeg> = Vec::new();
    // Last real upstream verdict for verbatim surfacing
    // when rotation exhausts after it.
    let mut last_verdict: Option<KiloVerdict> = None;
    loop {
        let mut builder =
            wreq::Client::builder().connect_timeout(std::time::Duration::from_secs(10));
        if let Some(port) = warp_port {
            match wreq::Proxy::all(format!("socks5h://127.0.0.1:{port}")) {
                Ok(proxy) => builder = builder.proxy(proxy),
                Err(e) => {
                    return Err(forward_error(502, format!("upstream request failed: {e}")));
                }
            }
        }
        let client = match builder.build() {
            Ok(client) => client,
            Err(e) => {
                return Err(forward_error(502, format!("upstream request failed: {e}")));
            }
        };
        let dial_started = tokio::time::Instant::now();
        let mut request = client
            .post(kilo_chat_url())
            .headers(to_header_map(&headers))
            .body(payload.clone());
        if !live_stream {
            request = request.timeout(std::time::Duration::from_secs(120));
        }
        let sent = request.send().await;
        match sent {
            Ok(upstream) => {
                let status = upstream.status().as_u16();
                let content_type = upstream
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                let resp_headers: BTreeMap<String, String> = upstream
                    .headers()
                    .iter()
                    .filter_map(|(k, v)| {
                        v.to_str()
                            .ok()
                            .map(|v| (k.as_str().to_lowercase(), v.to_string()))
                    })
                    .collect();
                if live_stream && (200..300).contains(&status) {
                    // Pre-commit peek: error frame /
                    // transport failure / first-frame
                    // deadline fail over uncommitted;
                    // non-SSE bodies buffer whole
                    // (envelope/raise parity).
                    let deadline = first_frame_deadline(dial_started, disable_fallback);
                    match peek_first_frame(
                        wreq_chunk_stream(upstream),
                        content_type.as_deref(),
                        deadline,
                    )
                    .await
                    {
                        Peek::Live { prefix, body } => {
                            if warp.is_some() {
                                state.warp.record_proven(&scope_lane).await;
                            }
                            return Ok(SendOutcome::Live(Box::new(LiveReply {
                                status,
                                content_type,
                                headers: resp_headers,
                                prefix,
                                prefix_out: Vec::new(),
                                prefix_pipelined: false,
                                model_id: model.id.clone(),
                                source: model.source.clone(),
                                connection_id: String::new(),
                                body,
                                extra_activity: hop_legs,
                                warp_routed: false,
                                egress: crate::EgressAttribution::default(),
                                provider_request_payload: String::new(),
                                provider_request_headers: std::collections::BTreeMap::new(),
                                provider_capture: None,
                            })));
                        }
                        Peek::Buffered(body) => {
                            if warp.is_some() {
                                state.warp.record_proven(&scope_lane).await;
                            }
                            return Ok(SendOutcome::Buffered(Box::new(UpstreamReply {
                                status,
                                content_type,
                                headers: resp_headers,
                                body,
                                model_id: model.id.clone(),
                                source: model.source.clone(),
                                connection_id: String::new(),
                                responses_wire: false,
                                extra_activity: hop_legs,
                                guardrail_stream_block: false,
                                warp: crate::WarpMark::new(false, false),
                                egress: crate::EgressAttribution::default(),
                                provider_request_payload: String::new(),
                                provider_request_headers: std::collections::BTreeMap::new(),
                                provider_response_payload: String::new(),
                            })));
                        }
                        Peek::ErrorFrame(body) => {
                            // 200 error frame: rotate before
                            // first client byte, never commit.
                            if reactive
                                && let Some((_, config)) = warp.as_ref()
                                && budget.claim()
                            {
                                hop_legs.push(
                                    kilo_hop_leg(state, model, &scope_lane, hop, false, status)
                                        .await,
                                );
                                match warp_rotate_reactive(
                                    state,
                                    config,
                                    false,
                                    "connect-retry",
                                    budget,
                                    &scope_lane,
                                    (None, warp_epoch),
                                )
                                .await
                                {
                                    Ok((port, epoch)) => {
                                        warp_port = Some(port);
                                        warp_epoch = epoch;
                                        hop += 1;
                                        kilo_mint_identity(&mut headers);
                                        tracing::info!(
                                            hop,
                                            "kilo error frame: warp egress rotated"
                                        );
                                        continue;
                                    }
                                    Err(_) => {
                                        return Ok(kilo_verdict_outcome(
                                            model,
                                            (status, content_type, resp_headers, body),
                                            hop_legs,
                                        ));
                                    }
                                }
                            }
                            return Ok(SendOutcome::Buffered(Box::new(UpstreamReply {
                                status,
                                content_type,
                                headers: resp_headers,
                                body,
                                model_id: model.id.clone(),
                                source: model.source.clone(),
                                connection_id: String::new(),
                                responses_wire: false,
                                extra_activity: hop_legs,
                                guardrail_stream_block: false,
                                warp: crate::WarpMark::new(false, false),
                                egress: crate::EgressAttribution::default(),
                                provider_request_payload: String::new(),
                                provider_request_headers: std::collections::BTreeMap::new(),
                                provider_response_payload: String::new(),
                            })));
                        }
                        Peek::Failed(message) => {
                            if let Some((_, config)) = warp.as_ref()
                                && budget.claim()
                            {
                                hop_legs.push(
                                    kilo_hop_leg(state, model, &scope_lane, hop, false, status)
                                        .await,
                                );
                                if let Ok((port, epoch)) = warp_rotate_reactive(
                                    state,
                                    config,
                                    false,
                                    "connect-retry",
                                    budget,
                                    &scope_lane,
                                    (None, warp_epoch),
                                )
                                .await
                                {
                                    warp_port = Some(port);
                                    warp_epoch = epoch;
                                    hop += 1;
                                    kilo_mint_identity(&mut headers);
                                    tracing::info!(
                                        hop,
                                        "kilo first-frame failure: warp egress rotated"
                                    );
                                    continue;
                                }
                                if let Some(verdict) = last_verdict.take() {
                                    return Ok(kilo_verdict_outcome(model, verdict, hop_legs));
                                }
                                let mut error = forward_error(502, message);
                                error.extra_activity = hop_legs.into_boxed_slice();
                                return Err(error);
                            }
                            if let Some(verdict) = last_verdict.take() {
                                return Ok(kilo_verdict_outcome(model, verdict, hop_legs));
                            }
                            let mut error = forward_error(502, message);
                            error.extra_activity = hop_legs.into_boxed_slice();
                            return Err(error);
                        }
                    }
                }
                let body_read: Result<bytes::Bytes, String> = if live_stream {
                    // Live error bodies keep a read bound
                    // (request total timeout is off).
                    match tokio::time::timeout(std::time::Duration::from_secs(30), upstream.bytes())
                        .await
                    {
                        Ok(result) => result.map_err(|e| error_chain(&e)),
                        Err(_) => Err("upstream error body read timeout".to_string()),
                    }
                } else {
                    upstream.bytes().await.map_err(|e| error_chain(&e))
                };
                match body_read {
                    Ok(bytes) => {
                        let mut warp_429_terminal = false;
                        // Classify before burning, like Zen:
                        // quota burns, session/transient hops
                        // clean, no-retry surfaces.
                        let decision = Some(
                            router_providers::zen_executor::warp_zen_kilo_retry_decision(
                                status,
                                true,
                                &resp_headers,
                                &bytes,
                            ),
                        );
                        let hop_worthy = matches!(
                            decision,
                            Some(
                                router_providers::zen_executor::Warp429Decision::BurnHop
                                    | router_providers::zen_executor::Warp429Decision::HopNoBurn(_)
                            )
                        );
                        if hop_worthy && reactive && budget.claim() {
                            let (_, config) = warp.as_ref().expect("warp hop implies warp");
                            let burn = matches!(
                                decision,
                                Some(router_providers::zen_executor::Warp429Decision::BurnHop)
                            );
                            last_verdict = Some((
                                status,
                                content_type.clone(),
                                resp_headers.clone(),
                                bytes.to_vec(),
                            ));
                            hop_legs.push(
                                kilo_hop_leg(state, model, &scope_lane, hop, burn, status).await,
                            );
                            match warp_rotate_reactive(
                                state,
                                config,
                                burn,
                                if burn { "reactive" } else { "connect-retry" },
                                budget,
                                &scope_lane,
                                (exact_reset(burn, &resp_headers, &bytes), warp_epoch),
                            )
                            .await
                            {
                                Ok((port, epoch)) => {
                                    warp_port = Some(port);
                                    warp_epoch = epoch;
                                }
                                Err(_) => warp_429_terminal = true,
                            }
                            if warp_429_terminal {
                                return Ok(SendOutcome::Buffered(Box::new(UpstreamReply {
                                    status,
                                    content_type,
                                    headers: resp_headers,
                                    body: bytes.to_vec(),
                                    model_id: model.id.clone(),
                                    source: model.source.clone(),
                                    connection_id: String::new(),
                                    responses_wire: false,
                                    extra_activity: hop_legs,
                                    guardrail_stream_block: false,
                                    warp: crate::WarpMark::new(warp_429_terminal, false),
                                    egress: crate::EgressAttribution::default(),
                                    provider_request_payload: String::new(),
                                    provider_request_headers: std::collections::BTreeMap::new(),
                                    provider_response_payload: String::new(),
                                })));
                            }
                            hop += 1;
                            kilo_mint_identity(&mut headers);
                            // Masked egress/epoch per hop:
                            // device proof the egress unit
                            // actually changed (30+ hops
                            // still 429 = same/burnt pool
                            // vs identity correlation).
                            let attribution = state.warp.egress_attribution(&scope_lane).await;
                            tracing::info!(
                                hop,
                                egress = %attribution.key,
                                epoch = attribution.epoch,
                                burn,
                                budget_remaining = budget.remaining(),
                                "kilo 429: warp egress rotated"
                            );
                            continue;
                        }
                        if hop_worthy && reactive && budget.active() {
                            warp_429_terminal = true;
                        }
                        if status == 429 {
                            let attribution = state.warp.egress_attribution(&scope_lane).await;
                            tracing::warn!(
                                model = %model.id,
                                hop,
                                egress = %attribution.key,
                                epoch = attribution.epoch,
                                reactive,
                                budget_active = budget.active(),
                                budget_remaining = budget.remaining(),
                                terminal = warp_429_terminal,
                                "kilo 429 surfaced"
                            );
                        }
                        tracing::debug!(model = %model.id, status, "kilo attempt finished");
                        if (200..300).contains(&status) && warp.is_some() {
                            state.warp.record_proven(&scope_lane).await;
                        }
                        return Ok(SendOutcome::Buffered(Box::new(UpstreamReply {
                            status,
                            content_type,
                            headers: resp_headers,
                            body: bytes.to_vec(),
                            model_id: model.id.clone(),
                            source: model.source.clone(),
                            connection_id: String::new(),
                            responses_wire: false,
                            extra_activity: hop_legs,
                            guardrail_stream_block: false,
                            warp: crate::WarpMark::new(warp_429_terminal, false),
                            egress: crate::EgressAttribution::default(),
                            provider_request_payload: String::new(),
                            provider_request_headers: std::collections::BTreeMap::new(),
                            provider_response_payload: String::new(),
                        })));
                    }
                    Err(e) => {
                        // Body/connect failure mid-response:
                        // fresh egress within budget; last
                        // verdict verbatim if rotation ends,
                        // synthetic 502 only with no verdict.
                        if let Some((_, config)) = warp.as_ref()
                            && budget.claim()
                        {
                            hop_legs.push(
                                kilo_hop_leg(state, model, &scope_lane, hop, false, status).await,
                            );
                            match warp_rotate_reactive(
                                state,
                                config,
                                false,
                                "connect-retry",
                                budget,
                                &scope_lane,
                                (None, warp_epoch),
                            )
                            .await
                            {
                                Ok((port, epoch)) => {
                                    warp_port = Some(port);
                                    warp_epoch = epoch;
                                    hop += 1;
                                    kilo_mint_identity(&mut headers);
                                    tracing::info!(
                                        hop,
                                        "kilo connect failure: warp egress rotated"
                                    );
                                    continue;
                                }
                                Err(_) => {
                                    if let Some(verdict) = last_verdict.take() {
                                        return Ok(kilo_verdict_outcome(model, verdict, hop_legs));
                                    }
                                }
                            }
                        } else if let Some(verdict) = last_verdict.take() {
                            return Ok(kilo_verdict_outcome(model, verdict, hop_legs));
                        }
                        let mut error = forward_error(502, format!("upstream request failed: {e}"));
                        error.extra_activity = hop_legs.into_boxed_slice();
                        return Err(error);
                    }
                }
            }
            Err(e) => {
                // Direct pre-response connect failure:
                // redial fresh (same model/endpoint)
                // before surfacing or failing over.
                if warp.is_none()
                    && is_connect_failure(&e)
                    && connect_retries < super::stream::connect_retries(disable_fallback)
                {
                    tracing::warn!(
                        attempt = connect_retries,
                        error = %error_chain(&e),
                        "kilo connect failed; redialing fresh"
                    );
                    tokio::time::sleep(connect_retry_delay(connect_retries)).await;
                    connect_retries += 1;
                    continue;
                }
                // Connect/SOCKS failure: retry on fresh
                // egress within the global hop budget
                // instead of surfacing 502 immediately.
                if let Some((_, config)) = warp.as_ref()
                    && budget.claim()
                {
                    hop_legs.push(kilo_hop_leg(state, model, &scope_lane, hop, false, 502).await);
                    match warp_rotate_reactive(
                        state,
                        config,
                        false,
                        "connect-retry",
                        budget,
                        &scope_lane,
                        (None, warp_epoch),
                    )
                    .await
                    {
                        Ok((port, epoch)) => {
                            warp_port = Some(port);
                            warp_epoch = epoch;
                            hop += 1;
                            kilo_mint_identity(&mut headers);
                            tracing::info!(hop, "kilo connect failure: warp egress rotated");
                            continue;
                        }
                        Err(_) => {
                            if let Some(verdict) = last_verdict.take() {
                                return Ok(kilo_verdict_outcome(model, verdict, hop_legs));
                            }
                        }
                    }
                } else if let Some(verdict) = last_verdict.take() {
                    return Ok(kilo_verdict_outcome(model, verdict, hop_legs));
                }
                let mut error =
                    forward_error(502, format!("upstream request failed: {}", error_chain(&e)));
                error.extra_activity = hop_legs.into_boxed_slice();
                return Err(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        WarpHopBudget, attach_failed_legs, failed_error_leg, is_socks_failure, jittered_ms,
        kilo_replay_decision, pool_checkin_result, pool_checkout_for_root, rotation_retry_left,
        warp_direct_lane, warp_socks_hop_worthy, warp_tunnel_failure,
    };

    #[test]
    fn hop_budget_survives_poisoned_started_lock() {
        // A panic while holding `started` must not disable
        // the deadline (remaining_time None = unbounded
        // resample rotations) for the rest of the request.
        let budget = WarpHopBudget::with_hops(2);
        let started = budget.started.clone();
        let joined = std::thread::spawn(move || {
            let _guard = started.lock().unwrap();
            panic!("poison");
        })
        .join();
        assert!(joined.is_err());
        assert!(budget.claim());
        assert!(
            budget.remaining_time().is_some(),
            "deadline clock recovered"
        );
        assert!(!rotation_retry_left(&WarpHopBudget::inactive(), 0));
    }

    #[test]
    fn socks_host_unreachable_is_retryable_rotation_trigger() {
        // Exact device error shape.
        assert!(is_socks_failure(
            "error sending request for url (https://api.kilo.ai/api/gateway/chat/completions): client error (ProxyConnect): SOCKS error handshake Host unreachable"
        ));
        assert!(is_socks_failure("SOCKS error handshake Host unreachable"));
        // Custom-lane label shape (TokenHarbor device):
        // transport_label renders `proxy connect`, spaced.
        assert!(is_socks_failure(
            "tokenharbor upstream request failed (proxy connect)"
        ));
        assert!(!is_socks_failure("upstream returned 400 bad request"));
    }

    #[test]
    fn warp_socks_hop_worthy_all_selected_lanes() {
        // Every Warp-selectable lane's exact error shape:
        // custom/builtin (tokenharbor, gemini, custom
        // prefix), Kiro.
        for message in [
            "tokenharbor upstream request failed (proxy connect)",
            "gemini upstream request failed (proxy connect)",
            "my-custom upstream request failed (proxy connect)",
            "kiro upstream request failed (proxy connect)",
        ] {
            assert!(warp_socks_hop_worthy(true, true, message), "{message}");
            // Direct dial or reactive off: never rotate.
            assert!(!warp_socks_hop_worthy(true, false, message), "{message}");
            assert!(!warp_socks_hop_worthy(false, true, message), "{message}");
        }
        // Non-tunnel failures keep their own handling.
        assert!(!warp_socks_hop_worthy(
            true,
            true,
            "tokenharbor upstream request failed (timeout)"
        ));
        assert!(!warp_socks_hop_worthy(
            true,
            true,
            "kiro upstream request failed (connect)"
        ));
    }

    #[test]
    fn warp_direct_lanes_never_routed() {
        // Direct-dial lanes: saved warp.lanes naming them
        // must not mark logs Warp-routed or resolve gate.
        for source in [
            "qoder",
            "qoder-cn",
            "qoder-team",
            "workbuddy",
            "minimax-code",
            "minimax-code-global",
        ] {
            assert!(warp_direct_lane(source), "{source}");
        }
        for source in ["kiro", "tokenharbor", "zen", "kilo"] {
            assert!(!warp_direct_lane(source), "{source}");
        }
    }

    #[test]
    fn warp_tunnel_failure_short_circuits_walk() {
        // First tunnel failure ends the key/account/host
        // walk whenever Warp was selected, reactive or
        // not: every candidate shares the dead egress.
        assert!(warp_tunnel_failure(
            true,
            "tokenharbor upstream request failed (proxy connect)"
        ));
        assert!(warp_tunnel_failure(
            true,
            "client error (ProxyConnect): SOCKS error handshake Host unreachable"
        ));
        assert!(!warp_tunnel_failure(
            false,
            "tokenharbor upstream request failed (proxy connect)"
        ));
        assert!(!warp_tunnel_failure(true, "upstream returned 429"));
    }

    #[test]
    fn failed_hop_legs_ride_final_outcome() {
        let mut error = super::forward_error(502, "proxy connect".to_string());
        error.connection_id = "conn-1".to_string();
        let leg = failed_error_leg("model-x", "kiro", &error, true);
        assert_eq!(leg.status, "error");
        assert_eq!(leg.connection_id, "conn-1");
        assert!(leg.warp_routed);
        assert!(leg.upstream_error.contains("proxy connect"));
        // Prior legs prepend, final outcome's own legs follow.
        let mut outcome: Result<super::SendOutcome, Box<super::ForwardError>> =
            Err(super::forward_error(502, "final".to_string()));
        attach_failed_legs(&mut outcome, vec![leg]);
        let Err(error) = outcome else { panic!("err") };
        assert_eq!(error.extra_activity.len(), 1);
        assert_eq!(error.extra_activity[0].connection_id, "conn-1");
    }

    #[test]
    fn failed_rotation_rebuilds_within_same_claimed_hop() {
        // One claimed hop, many rebuild attempts: resamples
        // must not consume the per-request hop budget.
        let budget = WarpHopBudget::with_hops(1);
        assert!(budget.claim());
        assert_eq!(budget.remaining(), 0);
        for attempts in 0..10 {
            assert!(rotation_retry_left(&budget, attempts), "{attempts}");
        }
        assert!(!rotation_retry_left(&budget, 60));
    }
    use crate::providers::builtin::warp_lane_refusal;

    #[test]
    fn kilo_replay_automatic_when_model_configured() {
        assert!(kilo_replay_decision(
            false,
            true,
            "prime-intellect/intellect-4:free",
            None
        ));
        assert!(kilo_replay_decision(false, true, "m", Some(true)));
        // Explicit false wins even with model configured.
        assert!(!kilo_replay_decision(false, true, "m", Some(false)));
        assert!(!kilo_replay_decision(true, true, "m", None));
        assert!(!kilo_replay_decision(false, false, "m", None));
        assert!(!kilo_replay_decision(false, true, "", None));
    }

    #[test]
    fn pool_send_path_mints_per_root_and_checkin_live_failure() {
        let mut pool = router_providers::zen_identity::IdentityPool::new(2);
        let (a, session_a) = pool_checkout_for_root(&mut pool, "root-1", 1_000).unwrap();
        let (b, session_b) = pool_checkout_for_root(&mut pool, "root-2", 1_001).unwrap();
        assert_ne!(a, b);
        assert_ne!(session_a, session_b);
        assert_eq!(pool.entries.len(), 2);
        // Live-commit failure: checkin decrements + cools.
        let failure: Result<super::SendOutcome, Box<crate::ForwardError>> =
            Err(crate::forward_error(502, "live commit failed".to_string()));
        pool_checkin_result(&mut pool, Some(a), &failure, 2_000);
        assert_eq!(pool.entries[a].inflight, 0);
        assert!(pool.entries[a].cooldown_until_ms > 2_000);
        assert_eq!(pool.entries[b].inflight, 1);
    }

    #[test]
    fn ollama_local_excluded_from_warp_lanes() {
        // Enabled in warp.lanes: named refusal, no dial.
        let refusal = warp_lane_refusal("ollama-local", true).expect("refusal");
        assert!(refusal.contains("loopback-only"), "{refusal}");
        // Not enabled: normal direct loopback dial.
        assert_eq!(warp_lane_refusal("ollama-local", false), None);
        // Other lanes keep warp eligibility.
        assert_eq!(warp_lane_refusal("zen", true), None);
        assert_eq!(warp_lane_refusal("ollama", true), None);
    }

    #[test]
    fn global_budget_claims_bounded_across_clones() {
        // Nested/parallel retry layers share clones: total
        // claims never exceed maxHops (budget shape).
        let budget = WarpHopBudget::with_hops(2);
        let layer_a = budget.clone();
        let layer_b = budget.clone();
        assert!(layer_a.claim());
        assert!(layer_b.claim());
        assert!(!layer_a.claim(), "third rotation must be refused");
        assert!(!layer_b.claim());
        assert_eq!(budget.remaining(), 0);
        assert!(budget.active());
    }

    #[test]
    fn deadline_bounds_rotate_until_200() {
        // Hops remain but the per-request deadline
        // from the first claim stops rotation: bounded
        // until-200, never a 2-minute hang.
        let budget = WarpHopBudget::with_hops_deadline(12, std::time::Duration::from_millis(30));
        assert!(budget.claim(), "first claim starts clock");
        assert!(budget.remaining_time().is_some());
        std::thread::sleep(std::time::Duration::from_millis(45));
        assert!(!budget.claim(), "deadline elapsed, hops left unused");
        assert_eq!(budget.remaining_time(), Some(std::time::Duration::ZERO));
        assert!(budget.remaining() > 0);
    }

    #[test]
    fn jitter_bounded_per_leg() {
        for base in [800_u64, 1_500, 4_000] {
            for _ in 0..64 {
                let value = jittered_ms(base);
                assert!((base..=base + base / 2).contains(&value));
            }
        }
    }

    #[test]
    fn budget_active_when_warp_enabled_reactive_stored_false() {
        // Device log state: reactive=false warp=true
        // budget_active=false rotations=0 — root was
        // disable-fallback gating the budget/reactive
        // (cross-provider only; egress rotation is
        // same-model). Warp enabled alone arms budget.
        let mut config = router_core::config_store::default_config().warp;
        config.enabled = true;
        config.rotation.reactive = false;
        config.rotation.proactive = false;
        assert!(config.reactive(), "enabled warp implies reactive");
        assert!(!config.proactive(), "proactive stays default-off");
        let budget = WarpHopBudget::from_config(&config);
        assert!(budget.active());
        assert!(budget.remaining() > 0);
        assert!(budget.claim());
    }

    #[test]
    fn zen_reactive_armed_despite_disable_fallback() {
        // Device sequence: restart -> Zen 429 log
        // reactive=false budget_active=false warp=true
        // rotations=0 -> Kilo switch stuck. Root:
        // disable-fallback (cross-provider only) gated
        // same-model Warp egress rotation. Kilo worked
        // only because its egress was unburnt.
        let mut config = router_core::config_store::default_config().warp;
        config.enabled = true;
        config.rotation.reactive = false;
        let lane = super::ZenLane {
            warp: Some((1080, config)),
            warp_port: Some(1080),
            epoch: None,
            headers: std::collections::BTreeMap::new(),
            generation: 0,
            variant: 0,
            scope_lane: "zen:test".to_string(),
            free_auth: false,
            rotation_disabled: false,
            disable_fallback: true,
            pool_index: None,
        };
        assert!(lane.reactive(), "egress rotation is same-model");
    }

    #[test]
    fn inactive_budget_never_claims() {
        let budget = WarpHopBudget::inactive();
        assert!(!budget.active(), "warp default off");
        assert!(!budget.claim());
    }
}
