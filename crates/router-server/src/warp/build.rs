//! Warp generation build: connect + egress sample with
//! endpoint/session retry. Split from `supervisor.rs`
//! (file-size bound); same `Supervisor` impl.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use anyhow::{Context, bail};
use router_core::config_store::WarpConfig;

use super::regions::{colo_country, country_matches, region_matches};
use super::register;
use super::supervisor::{Generation, Supervisor, now_unix};
use super::{Trace, bind_socks, connect_driver, serve_socks, trace};

impl Supervisor {
    /// Registered slots in keypool order (persisted
    /// bench stats, cooling slots skipped; partial
    /// pool usable, no API call); `[start]` alone when
    /// nothing is registered yet.
    pub(super) fn ordered_slots(
        &self,
        pool: usize,
        start: usize,
        persisted: &super::supervisor::Persisted,
    ) -> Vec<usize> {
        let existing = self.existing_slots(pool);
        if existing.is_empty() {
            return vec![start];
        }
        super::bench::keypool_order(&existing, persisted, &[], super::supervisor::now_unix())
    }

    /// Build one generation from pool slot `index`: connect
    /// (endpoint failover), serve SOCKS, sample egress.
    pub(super) async fn build(
        &self,
        config: &WarpConfig,
        index: usize,
        sample: bool,
    ) -> anyhow::Result<Generation> {
        self.build_capped(config, index, sample, 4).await
    }

    /// One connect+sample attempt on a fresh session,
    /// endpoint order rotated by `attempt`. Auto
    /// transport spends its retries on H3 endpoint
    /// diversity first (reset endpoints excluded by
    /// the caller) and drops to H2 CONNECT-IP only on
    /// the final attempt: device force-reset failed
    /// H3 data-path reset on 162.159.197.1, then the
    /// old sequencing switched straight to the H2 pin
    /// endpoint and gave up without trying another
    /// H3 endpoint. Forced h3/h2 never switches.
    /// Errors carry transport+endpoint diagnostics.
    async fn sample_attempt(
        &self,
        sample: bool,
        tls: &super::tls::TlsMaterial,
        credentials: &register::Credentials,
        candidates: &[SocketAddr],
        attempt: usize,
        transport_pref: &str,
    ) -> anyhow::Result<Generation> {
        let mut ordered = candidates.to_vec();
        if !ordered.is_empty() {
            let shift = attempt % ordered.len();
            ordered.rotate_left(shift);
        }
        // H2 CONNECT-IP pin is enrolled-endpoint only:
        // device probe PASS18 FAIL5, every anycast
        // candidate except credential 162.159.198.2
        // failed CERTIFICATE_VERIFY_FAILED (SPKI pin is
        // per-enrollment). H3 keeps full anycast
        // diversity; H2 never wanders the list.
        let ordered = if transport_pref == "h2" {
            h2_candidates(credentials, &ordered)
        } else {
            ordered
        };
        let (driver, transport, handshake_ms, endpoint) =
            connect_driver(tls, credentials, &ordered, transport_pref)
                .await
                .map_err(|error| {
                    error.context(format!(
                        "warp connect attempt {} transport={transport_pref} endpoint={}",
                        attempt + 1,
                        ordered
                            .first()
                            .map_or_else(String::new, ToString::to_string)
                    ))
                })?;
        let (listener, port) = bind_socks().await?;
        let task = tokio::spawn(serve_socks(
            listener,
            self.cache.clone(),
            Arc::new(driver),
            port,
            self.semaphore.clone(),
        ));
        let sampled = if sample {
            match trace(port, &self.cache).await {
                Ok(sampled) if sampled.warp_on => sampled,
                Ok(_) => {
                    task.abort();
                    bail!(
                        "warp egress sample: warp not on transport={transport} endpoint={endpoint} (fail-closed)"
                    );
                }
                Err(error) => {
                    task.abort();
                    return Err(error.context(format!(
                        "warp egress sample failed transport={transport} endpoint={endpoint} attempt={} (fail-closed)",
                        attempt + 1
                    )));
                }
            }
        } else {
            Trace::default()
        };
        Ok(Generation {
            port,
            transport,
            endpoint,
            handshake_ms,
            trace: sampled,
            pool_index: 0,
            since_unix: now_unix(),
            turns: 0,
            task,
        })
    }

    /// Anycast scan memory: order by probe cache —
    /// probed target-country colo first, then probed
    /// non-burnt APAC colo (non-SIN escape, e.g. KUL/
    /// CGK/BKK over SIN), probed non-burnt other,
    /// unknown, probed burnt colo last. Stable sort:
    /// slot rotation order breaks ties.
    fn order_by_probes(&self, config: &WarpConfig, candidates: &mut [SocketAddr]) {
        if config.endpoint.is_empty()
            && let Ok(probes) = self.probes.lock()
            && !probes.map.is_empty()
        {
            let score = |candidate: &SocketAddr| -> u8 {
                match probes.map.get(&candidate.to_string()) {
                    Some(colo)
                        if !config.country.is_empty()
                            && colo_country(colo).eq_ignore_ascii_case(&config.country) =>
                    {
                        0
                    }
                    Some(colo) if probes.burnt_colos.contains(colo) => 4,
                    Some(colo) if region_matches("apac", colo) => 1,
                    Some(_) => 2,
                    None => 3,
                }
            };
            candidates.sort_by_key(score);
        }
    }

    fn any_colo_burnt(&self) -> bool {
        self.probes
            .lock()
            .is_ok_and(|probes| !probes.burnt_colos.is_empty())
    }

    fn colo_burnt(&self, colo: &str) -> bool {
        self.probes
            .lock()
            .is_ok_and(|probes| probes.burnt_colos.contains(colo))
    }

    pub(super) async fn build_capped(
        &self,
        config: &WarpConfig,
        index: usize,
        sample: bool,
        region_cap: usize,
    ) -> anyhow::Result<Generation> {
        let (credentials, _) = register::load_or_register_cooldown(
            &self.pool_path(index),
            Some(&self.cooldown_path()),
            config.registration_cooldown_minutes,
        )
        .await?;
        let tls = super::tls::prepare(&credentials)?;
        let mut candidates = endpoint_candidates(config, &credentials, index)?;
        self.order_by_probes(config, &mut candidates);
        // SIN-starve wider scan (see sample_budgets).
        let starved = sample && self.any_colo_burnt();
        let (region_attempts, attempts) = sample_budgets(config, sample, region_cap, starved);
        // H2 pin in cert cooldown (Harry: attempt4
        // auto-h3 195.1 fail-closed, pin 198.2 not
        // retried): H2 is not a fallback right now, so
        // don't waste an attempt on it — every attempt
        // is H3 endpoint diversity, budget +2 for the
        // 8443/v6 tail. Still fail-closed vs direct;
        // fallback is wider H3, never direct egress.
        let h2_cooling = h2_pin_cooling(config, &credentials);
        let attempts = if h2_cooling { attempts + 2 } else { attempts };
        let (mut excluded, mut last_mismatch) = (Vec::new(), String::new());
        let (mut last_sample_error, mut samples_seen) = (None, 0usize);
        let mut sequencer = AttemptSequencer {
            h2_unavailable: h2_cooling,
            ..AttemptSequencer::default()
        };
        let mut fallback: Option<Generation> = None;
        for attempt in 0..attempts {
            let transport_pref = sequencer.transport(&config.transport, attempt, attempts);
            // Exclusion is per-transport: an H3 reset on
            // the credential endpoint must not poison
            // the H2 pin (Harry attempts 3-6: credential
            // excluded, H2 never tried), and vice versa.
            let usable = if transport_pref == "h2" {
                candidates.clone()
            } else {
                usable_candidates(&candidates, &excluded)
            };
            if usable.is_empty() {
                // Every candidate reset/mismatched in
                // this build: never resurrect excluded
                // endpoints, exhaust honestly below.
                tracing::warn!(attempt, "warp endpoint candidates exhausted");
                break;
            }
            let generation = match self
                .sample_attempt(sample, &tls, &credentials, &usable, attempt, transport_pref)
                .await
            {
                Ok(mut generation) => {
                    generation.pool_index = index;
                    generation
                }
                Err(error) => {
                    sequencer.record_failure(transport_pref, &error);
                    // Exclude EVERY endpoint this attempt
                    // tried (scan window), not just the
                    // first: enrolled-first ordering else
                    // retries the same cert-failing pin
                    // endpoint every attempt.
                    for ep in error_endpoints(&error) {
                        if !excluded.contains(&ep) {
                            excluded.push(ep);
                        }
                    }
                    log_sample_failure(attempt, attempts, &config.transport, &error);
                    last_sample_error = Some(error);
                    continue;
                }
            };
            samples_seen += 1;
            let colo_burnt = self.colo_burnt(&generation.trace.colo);
            let matched = !colo_burnt && scan_matched(config, &generation);
            if !matched && samples_seen < region_attempts && attempt + 1 < attempts {
                // Exclude sampled endpoint; first sample
                // is the honest fallback (only SIN found).
                excluded.push(generation.endpoint);
                last_mismatch.clone_from(&generation.trace.colo);
                if fallback.is_none() {
                    fallback = Some(generation);
                }
                continue;
            }
            if matched || samples_seen >= region_attempts || attempt + 1 == attempts {
                if !matched
                    && !config.region_strict
                    && let Some(fallback) = fallback.take()
                    && colo_burnt
                {
                    tracing::warn!(
                        colo = %fallback.trace.colo,
                        "warp wider scan found only burnt colo; best-effort egress"
                    );
                    return Ok(fallback);
                }
                if !matched && config.region_strict {
                    bail!(
                        "warp region {} country {} strict: colo {} country {} mismatch after {samples_seen} samples (fail-closed)",
                        config.region,
                        config.country,
                        generation.trace.colo,
                        generation.trace.country
                    );
                }
                if !matched {
                    tracing::warn!(
                        preferred = %config.region,
                        country = %config.country,
                        colo = %generation.trace.colo,
                        egress_country = %generation.trace.country,
                        "warp region/country preference unmet; best-effort egress"
                    );
                }
                return Ok(generation);
            }
            last_mismatch.clone_from(&generation.trace.colo);
        }
        finish_exhausted(config, fallback, last_sample_error, &last_mismatch)
    }
}

/// One warn per build; retries debug (log spam).
fn log_sample_failure(attempt: usize, attempts: usize, transport: &str, error: &anyhow::Error) {
    if attempt == 0 {
        tracing::warn!(
            attempt = attempt + 1,
            attempts,
            transport,
            class = classify_warp_error(error),
            "warp sample attempt failed: {error:#}"
        );
    } else {
        tracing::debug!(
            attempt = attempt + 1,
            attempts,
            class = classify_warp_error(error),
            "warp sample attempt failed: {error:#}"
        );
    }
}

/// Build loop exhausted: honest fallback sample if
/// one was seen, else the last sample error, else
/// the region mismatch. Never a fabricated success.
fn finish_exhausted(
    config: &WarpConfig,
    fallback: Option<Generation>,
    last_sample_error: Option<anyhow::Error>,
    last_mismatch: &str,
) -> anyhow::Result<Generation> {
    if let Some(fallback) = fallback {
        tracing::warn!(colo = %fallback.trace.colo,
            "warp wider scan exhausted; best-effort egress");
        return Ok(fallback);
    }
    if let Some(error) = last_sample_error {
        return Err(error);
    }
    bail!(
        "warp region {} unmatched (last colo {last_mismatch})",
        config.region
    )
}

/// Candidates minus this build's excluded (reset /
/// mismatched) endpoints. Empty means exhausted —
/// excluded endpoints are never resurrected inside
/// one build (the old fallback returned the full
/// list, retrying the endpoint that just reset).
fn usable_candidates(candidates: &[SocketAddr], excluded: &[SocketAddr]) -> Vec<SocketAddr> {
    candidates
        .iter()
        .copied()
        .filter(|c| !excluded.contains(c))
        .collect()
}

/// Per-build transport sequencing state: H3
/// failure count + whether the early H2 attempt
/// already ran (see `attempt_transport`).
#[derive(Default)]
struct AttemptSequencer {
    h3_failures: usize,
    early_h2_tried: bool,
    h2_failed: bool,
    /// H2 pin endpoint in cert-failure cooldown:
    /// auto never schedules H2 (it would only return
    /// the cooldown error and burn the attempt).
    h2_unavailable: bool,
}

impl AttemptSequencer {
    fn transport<'a>(
        &mut self,
        config_transport: &'a str,
        attempt: usize,
        attempts: usize,
    ) -> &'a str {
        if config_transport == "auto" && self.h2_unavailable {
            return "auto-h3";
        }
        let transport = attempt_transport(
            config_transport,
            attempt,
            attempts,
            self.h3_failures,
            self.early_h2_tried || self.h2_failed,
        );
        if transport == "h2" && attempt + 1 < attempts {
            self.early_h2_tried = true;
        }
        transport
    }

    fn record_failure(&mut self, transport_pref: &str, error: &anyhow::Error) {
        // A cert/pin failure is per-endpoint scope, not
        // UDP/data-path failure: counting it forced the
        // early H2 pin attempt, which cert-fails at SIN
        // and burned the build (Harry 2026-12-30). H3
        // endpoint diversity continues instead.
        if transport_pref == "auto-h3" && classify_warp_error(error) != "tls-pin" {
            self.h3_failures += 1;
        }
        if transport_pref == "h2" {
            // Pin endpoint failed (e.g. cert verify):
            // never burn remaining attempts repeating it.
            self.h2_failed = true;
        }
    }
}

/// Transport for one sample attempt. Forced h3/h2
/// pass through. Auto: `auto-h3` (H3 diversity, no
/// H2 drop; UDP-blocked memory still applies), H2
/// CONNECT-IP pin endpoint as final fallback — and
/// one early H2 attempt after two H3 failures
/// (Harry device 2026-12-30: repeated quinn EIO /
/// trace reset burned all 6 attempts on H3 before
/// H2 was tried). H3 diversity resumes after the
/// early H2 attempt if it also fails.
fn attempt_transport(
    config_transport: &str,
    attempt: usize,
    attempts: usize,
    h3_failures: usize,
    early_h2_tried: bool,
) -> &str {
    if config_transport != "auto" {
        return config_transport;
    }
    if attempts > 1 && attempt + 1 == attempts && !early_h2_tried {
        return "h2";
    }
    if h3_failures >= 2 && !early_h2_tried {
        return "h2";
    }
    "auto-h3"
}

/// Snap warp audit: classify TLS pin vs address vs
/// IO failures so sequencing/logs name the axis —
/// cert-verify is per-endpoint pin scope, IO/reset
/// is data-path, address is family/route.
pub(super) fn classify_warp_error(error: &anyhow::Error) -> &'static str {
    let text = format!("{error:#}").to_ascii_lowercase();
    if text.contains("certificate")
        || text.contains("pinned")
        || text.contains("tls")
        || text.contains("http2")
    {
        "tls-pin"
    } else if text.contains("unreachable") || text.contains("no route") || text.contains("address")
    {
        "address"
    } else {
        "io-reset"
    }
}

fn h2_pin_cooling(config: &WarpConfig, credentials: &register::Credentials) -> bool {
    config.transport == "auto" && pin_cooling(credentials)
}

/// H2 pin endpoint in cert-failure cooldown: not a
/// fallback right now; auto keeps scanning H3
/// diversity instead of short-circuiting onto the
/// cooling pin and failing closed with H3 untried
/// (Harry: attempt4 auto-h3 195.1, pin 198.2 cooling).
pub(super) fn pin_cooling(credentials: &register::Credentials) -> bool {
    credentials
        .endpoint()
        .is_ok_and(|enrolled| super::h2_pin_failed(&enrolled))
}

/// Carry every tried endpoint in the error so the
/// build loop excludes the whole scan window next
/// attempt instead of retrying enrolled-first
/// failures.
pub(super) fn with_tried_endpoints(error: anyhow::Error, ordered: &[SocketAddr]) -> anyhow::Error {
    let tried = ordered
        .iter()
        .map(|endpoint| format!("endpoint={endpoint}"))
        .collect::<Vec<_>>()
        .join(" ");
    error.context(format!("warp h3 scan tried {tried}"))
}

/// Whether connect may short-circuit straight to H2:
/// forced h2 always; `auto` only when UDP is known
/// blocked AND the H2 pin is not in cert cooldown.
/// `auto-h3` never short-circuits — it is the H3
/// diversity fallback, and latching it onto a cooling
/// pin made rotation fail closed with H3 untried
/// (Harry attempt4 auto-h3 195.1 / pin 198.2 cooling).
pub(super) fn h2_short_circuit(transport: &str, udp_blocked: bool, pin_cooling: bool) -> bool {
    transport == "h2" || (transport == "auto" && udp_blocked && !pin_cooling)
}

fn error_endpoints(error: &anyhow::Error) -> Vec<SocketAddr> {
    let mut out: Vec<SocketAddr> = Vec::new();
    for part in format!("{error:#}").split("endpoint=").skip(1) {
        if let Some(addr) = part
            .split_whitespace()
            .next()
            .and_then(|s| s.trim_end_matches([':', ',']).parse::<SocketAddr>().ok())
            && !out.contains(&addr)
        {
            out.push(addr);
        }
    }
    out
}

fn scan_matched(config: &WarpConfig, generation: &Generation) -> bool {
    region_matches(&config.region, &generation.trace.colo)
        && country_matches(
            &config.country,
            &generation.trace.country,
            &generation.trace.colo,
        )
}

/// Known Cloudflare MASQUE anycast endpoints; order
/// rotates by pool slot so generations spread across
/// endpoints (colo/egress diversity, failover depth).
const ANYCAST_ENDPOINTS: [[u8; 4]; 9] = [
    [162, 159, 192, 1],
    [162, 159, 193, 1],
    [162, 159, 195, 1],
    [162, 159, 197, 1],
    [162, 159, 198, 1],
    [162, 159, 198, 2],
    [162, 159, 199, 1],
    [188, 114, 96, 1],
    [188, 114, 97, 1],
];

fn endpoint_candidates(
    config: &WarpConfig,
    credentials: &register::Credentials,
    index: usize,
) -> anyhow::Result<Vec<SocketAddr>> {
    let mut candidates = Vec::new();
    if !config.endpoint.is_empty() {
        let parsed: SocketAddr = config
            .endpoint
            .parse()
            .or_else(|_| {
                config
                    .endpoint
                    .parse::<IpAddr>()
                    .map(|ip| SocketAddr::new(ip, 443))
            })
            .context("invalid warp endpoint override")?;
        candidates.push(parsed);
    }
    for candidate in credentials.endpoint_candidates() {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    for offset in 0..ANYCAST_ENDPOINTS.len() {
        let ip = ANYCAST_ENDPOINTS[(index + offset) % ANYCAST_ENDPOINTS.len()];
        let candidate = SocketAddr::from((ip, 443));
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    // Alternate-port scan tail: MASQUE on 8443 for a
    // few anycast IPs, reached only when every 443
    // candidate fails (connect failover order).
    for ip in ANYCAST_ENDPOINTS.iter().take(3) {
        let candidate = SocketAddr::from((*ip, 8443));
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    for v6 in ["2606:4700:103::1", "2606:4700:103::2"] {
        if let Ok(ip) = v6.parse::<IpAddr>() {
            let candidate = SocketAddr::new(ip, 443);
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
    }
    // Rotate the WHOLE list by slot: credentials endpoint
    // first meant every generation hit the same MASQUE
    // server (device SIN egress pair never changed).
    // Explicit user override stays first.
    if config.endpoint.is_empty() && !candidates.is_empty() {
        let shift = index % candidates.len();
        candidates.rotate_left(shift);
    }
    Ok(candidates)
}

/// H2 candidates: the enrolled credential endpoint
/// alone (SPKI pin scope, device PASS18 FAIL5), and
/// only when still usable (not sample-excluded).
pub(super) fn h2_candidates(
    credentials: &register::Credentials,
    candidates: &[SocketAddr],
) -> Vec<SocketAddr> {
    match credentials.endpoint() {
        Ok(enrolled) if candidates.contains(&enrolled) => vec![enrolled],
        _ => Vec::new(),
    }
}

/// Bounded resampling budgets: region/country
/// preference samples (cap: anycast colo rarely
/// changes per reconnect) and sample-failure retries
/// (initial build 5, rotation candidates 4: H3
/// endpoint diversity with reset exclusion, H2 pin
/// last; extra attempts are consumed only on sample
/// failure — a matched sample returns at once, a
/// mismatched one stops at `region_attempts`).
/// Trace budget is 10s per attempt, bounded total.
fn sample_budgets(
    config: &WarpConfig,
    sample: bool,
    region_cap: usize,
    starved: bool,
) -> (usize, usize) {
    let region_attempts = if sample && (config.region != "any" || !config.country.is_empty()) {
        usize::try_from(config.sample_attempts)
            .unwrap_or(8)
            .clamp(1, region_cap.max(1))
    } else {
        1
    };
    // Burnt-colo starvation widens the scan to 6
    // samples (bounded; trace budget per sample).
    let region_attempts = if starved {
        region_attempts.max(3)
    } else {
        region_attempts
    };
    let attempts = if sample {
        region_attempts.max(if region_cap >= 4 { 5 } else { 4 })
    } else {
        region_attempts
    };
    (region_attempts, attempts)
}

#[cfg(test)]
mod tests {
    use super::{
        AttemptSequencer, attempt_transport, endpoint_candidates, error_endpoints, h2_candidates,
        h2_short_circuit, sample_budgets, usable_candidates,
    };
    use crate::warp::register::Credentials;
    use std::net::SocketAddr;

    fn credentials() -> Credentials {
        Credentials {
            device_id: String::new(),
            access_token: String::new(),
            private_key: String::new(),
            endpoint_pub_key: String::new(),
            endpoint_v4: "162.159.198.2".into(),
            endpoint_v6: "2606:4700:103::2".into(),
            interface_v4: String::new(),
            interface_v6: String::new(),
        }
    }

    #[test]
    fn h2_restricted_to_credential_endpoint() {
        let creds = credentials();
        let diverse: Vec<SocketAddr> = [
            "162.159.192.1:443",
            "162.159.198.2:443",
            "[2606:4700:103::2]:443",
            "188.114.97.1:443",
        ]
        .iter()
        .map(|s| s.parse().expect("addr"))
        .collect();
        assert_eq!(
            h2_candidates(&creds, &diverse),
            vec!["162.159.198.2:443".parse::<SocketAddr>().expect("addr")]
        );
        // Excluded enrolled endpoint: no H2 fallback
        // wandering to pin-failing anycast.
        assert_eq!(h2_candidates(&creds, &diverse[..1]), Vec::new());
    }

    #[test]
    fn auto_retries_h3_diversity_before_h2() {
        // Device force-reset: H3 reset on attempt 1
        // must retry another H3 endpoint, not drop
        // straight to the H2 pin endpoint.
        let sequence: Vec<&str> = (0..4)
            .map(|a| attempt_transport("auto", a, 4, 0, false))
            .collect();
        assert_eq!(sequence, ["auto-h3", "auto-h3", "auto-h3", "h2"]);
        assert_eq!(attempt_transport("auto", 0, 1, 0, false), "auto-h3");
        // Two H3 failures: one early H2, then H3
        // diversity resumes, H2 again final.
        assert_eq!(attempt_transport("auto", 2, 6, 2, false), "h2");
        assert_eq!(attempt_transport("auto", 3, 6, 2, true), "auto-h3");
        assert_eq!(attempt_transport("auto", 5, 6, 4, true), "auto-h3");
        // Forced transports never switch.
        assert_eq!(attempt_transport("h3", 3, 4, 9, false), "h3");
        assert_eq!(attempt_transport("h2", 0, 4, 0, false), "h2");
    }

    #[test]
    fn tls_pin_failure_does_not_force_early_h2() {
        let mut seq = AttemptSequencer::default();
        let cert = anyhow::anyhow!("endpoint certificate does not match the pinned key");
        seq.record_failure("auto-h3", &cert);
        seq.record_failure("auto-h3", &cert);
        assert_eq!(seq.transport("auto", 2, 6), "auto-h3");
        let reset = anyhow::anyhow!("connection reset");
        seq.record_failure("auto-h3", &reset);
        seq.record_failure("auto-h3", &reset);
        assert_eq!(seq.transport("auto", 3, 6), "h2");
    }

    #[test]
    fn h2_cooldown_falls_back_to_h3_diversity() {
        // Harry: H3 failing + H2 pin 198.2 in cert
        // cooldown -> rotation fail-closed. Auto must
        // spend every attempt on H3, never schedule
        // the cooling pin, never short-circuit auto-h3.
        let mut seq = AttemptSequencer {
            h2_unavailable: true,
            ..AttemptSequencer::default()
        };
        let reset = anyhow::anyhow!("connection reset");
        for attempt in 0..6 {
            assert_eq!(seq.transport("auto", attempt, 6), "auto-h3");
            seq.record_failure("auto-h3", &reset);
        }
        assert!(h2_short_circuit("h2", false, true));
        assert!(h2_short_circuit("auto", true, false));
        assert!(!h2_short_circuit("auto", true, true));
        assert!(!h2_short_circuit("auto-h3", true, false));
        assert!(!h2_short_circuit("h3", true, false));
        // Every tried endpoint is excluded next attempt.
        let err = anyhow::anyhow!(
            "warp connect attempt 4 transport=auto-h3 endpoint=162.159.195.1:443: \
             endpoint=162.159.198.2:443 cert failed endpoint=162.159.195.1:443 reset"
        );
        assert_eq!(
            error_endpoints(&err),
            vec![
                "162.159.195.1:443".parse::<SocketAddr>().expect("addr"),
                "162.159.198.2:443".parse::<SocketAddr>().expect("addr"),
            ]
        );
    }

    #[test]
    fn excluded_endpoints_never_resurrect() {
        let all: Vec<SocketAddr> = ["162.159.197.1:443", "162.159.198.1:443"]
            .iter()
            .map(|s| s.parse().expect("addr"))
            .collect();
        assert_eq!(usable_candidates(&all, &all[..1]), all[1..]);
        assert_eq!(usable_candidates(&all, &all), Vec::new());
    }

    #[test]
    fn sample_failure_budget_covers_diversity() {
        let config = router_core::config_store::normalize_warp(None);
        // Rotation build (region_cap 1): 4 attempts.
        assert_eq!(sample_budgets(&config, true, 1, false).1, 4);
        // Initial build (region_cap 4): 5 attempts.
        assert_eq!(sample_budgets(&config, true, 4, false).1, 5);
    }

    #[test]
    fn h3_candidates_keep_anycast_diversity() {
        let creds = credentials();
        let config = router_core::config_store::normalize_warp(None);
        let a = endpoint_candidates(&config, &creds, 0).expect("candidates");
        let b = endpoint_candidates(&config, &creds, 1).expect("candidates");
        assert!(a.len() >= 10, "diverse list: {}", a.len());
        assert_ne!(a.first(), b.first(), "slot rotation spreads endpoints");
    }
}
