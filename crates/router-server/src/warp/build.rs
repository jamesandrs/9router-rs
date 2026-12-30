//! Warp generation build: connect + egress sample with
//! endpoint/session retry. Split from `supervisor.rs`
//! (file-size bound); same `Supervisor` impl. A
//! threaded rotation deadline caps every leg
//! (registration, connect, trace) so builds share the
//! caller's single budget; `None` keeps the leg
//! budgets for initial/prewarm builds.

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::bail;
use router_core::config_store::WarpConfig;

use super::endpoints::{endpoint_candidates, h2_candidates};
use super::regions::{country_matches, region_matches};
use super::register;
use super::supervisor::{Generation, Supervisor, deadline_remaining, now_unix};
use super::{Trace, bind_socks, connect_driver, serve_socks, trace};

/// One connect+sample leg's inputs, including the
/// threaded rotation deadline (`None` for
/// initial/prewarm builds).
struct SampleLeg<'a> {
    tls: &'a super::tls::TlsMaterial,
    credentials: &'a register::Credentials,
    candidates: &'a [SocketAddr],
    attempt: usize,
    transport_pref: &'a str,
    deadline: Option<tokio::time::Instant>,
}

impl Supervisor {
    /// Pool credentials under the threaded deadline:
    /// registration shares the rotation budget instead
    /// of stacking its own API timeouts inside it.
    async fn credentials_deadline(
        &self,
        config: &WarpConfig,
        index: usize,
        deadline: Option<tokio::time::Instant>,
    ) -> anyhow::Result<register::Credentials> {
        if deadline_remaining(deadline).is_some_and(|remaining| remaining.is_zero()) {
            bail!("warp build deadline exhausted (fail-closed)");
        }
        let pool_path = self.pool_path(index);
        let cooldown_path = self.cooldown_path();
        let register = register::load_or_register_cooldown(
            &pool_path,
            Some(&cooldown_path),
            config.registration_cooldown_minutes,
        );
        let (credentials, _) = match deadline {
            Some(deadline) => {
                tokio::time::timeout_at(deadline, register)
                    .await
                    .map_err(|_| {
                        anyhow::anyhow!(
                            "warp build deadline exhausted during registration (fail-closed)"
                        )
                    })??
            }
            None => register.await?,
        };
        Ok(credentials)
    }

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
        deadline: Option<tokio::time::Instant>,
    ) -> anyhow::Result<Generation> {
        self.build_capped(config, index, sample, 4, deadline).await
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
    async fn sample_attempt(&self, sample: bool, leg: SampleLeg<'_>) -> anyhow::Result<Generation> {
        let SampleLeg {
            tls,
            credentials,
            candidates,
            attempt,
            transport_pref,
            deadline,
        } = leg;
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
            connect_driver(tls, credentials, &ordered, transport_pref, deadline)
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
            match trace(port, &self.cache, deadline).await {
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

    pub(super) async fn build_capped(
        &self,
        config: &WarpConfig,
        index: usize,
        sample: bool,
        region_cap: usize,
        deadline: Option<tokio::time::Instant>,
    ) -> anyhow::Result<Generation> {
        let credentials = self.credentials_deadline(config, index, deadline).await?;
        let tls = super::tls::prepare(&credentials)?;
        let candidates = endpoint_candidates(config, &credentials, index)?;
        // No wider scan: first sampled egress wins
        // (region/country are status honesty only,
        // anycast geography cannot be steered).
        let (region_attempts, attempts) = sample_budgets(config, sample, region_cap);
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
            if deadline_remaining(deadline).is_some_and(|remaining| remaining.is_zero()) {
                // Deadline spent: finish with the judged
                // fallback sample if one exists, else
                // the honest deadline error below.
                last_sample_error.get_or_insert_with(|| {
                    anyhow::anyhow!("warp build deadline exhausted (fail-closed)")
                });
                break;
            }
            let (transport_pref, usable) = attempt_leg(
                &mut sequencer,
                config,
                attempt,
                attempts,
                &candidates,
                &excluded,
                h2_cooling,
            );
            let Some(usable) = usable else {
                tracing::warn!(attempt, "warp endpoint candidates exhausted");
                break;
            };
            let generation = match self
                .sample_attempt(
                    sample,
                    SampleLeg {
                        tls: &tls,
                        credentials: &credentials,
                        candidates: &usable,
                        attempt,
                        transport_pref: &transport_pref,
                        deadline,
                    },
                )
                .await
            {
                Ok(mut generation) => {
                    generation.pool_index = index;
                    generation
                }
                Err(error) => {
                    sequencer.record_failure(&transport_pref, &error);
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
            let matched = scan_matched(config, &generation);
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
/// Per-attempt transport + usable candidates.
/// Exclusion is per-transport (H3 reset must not
/// poison the H2 pin); enrolled-only H3 exhaustion
/// in auto falls to the H2 pin on the same endpoint
/// instead of a dead build (UDP-blocked VM proof).
fn attempt_leg(
    sequencer: &mut AttemptSequencer,
    config: &WarpConfig,
    attempt: usize,
    attempts: usize,
    candidates: &[SocketAddr],
    excluded: &[SocketAddr],
    h2_cooling: bool,
) -> (String, Option<Vec<SocketAddr>>) {
    let transport_pref = sequencer.transport(&config.transport, attempt, attempts);
    let usable = if transport_pref == "h2" {
        candidates.to_vec()
    } else {
        usable_candidates(candidates, excluded)
    };
    if usable.is_empty() && config.transport == "auto" && !h2_cooling {
        ("h2".to_string(), Some(candidates.to_vec()))
    } else if usable.is_empty() {
        (transport_pref.to_string(), None)
    } else {
        (transport_pref.to_string(), Some(usable))
    }
}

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
            "warp build exhausted; best-effort egress");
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
    // Only cert/pin wording is pin scope: generic
    // tls/http2 errors (reset, GOAWAY) must not cool
    // the H2 pin endpoint for 30min.
    if text.contains("certificate") || text.contains("pinned") {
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
        .is_ok_and(|enrolled| super::h2_pin_failed(&enrolled, &credentials.endpoint_pub_key))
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
/// forced h2 always; auto modes only when UDP is
/// known blocked AND the H2 pin is not in cert
/// cooldown (latching onto a cooling pin made
/// rotation fail closed with H3 untried — Harry
/// attempt4 auto-h3 195.1 / pin 198.2 cooling).
/// Enrolled-only candidates exhaust H3 exclusion in
/// one attempt, so auto-h3 must reach the H2 pin
/// instead of rescanning timed-out endpoints.
pub(super) fn h2_short_circuit(transport: &str, udp_blocked: bool, pin_cooling: bool) -> bool {
    // `auto-h3` is the build sequencer's H3-diversity
    // leg: it must never short-circuit to H2, or one
    // latched UDP failure makes every diversity leg
    // dial the H2 pin and cert-fail at SIN (probe
    // 107/6). The sequencer schedules its own early /
    // final H2 leg; only plain `auto` (spike) and
    // forced `h2` short-circuit.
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

/// Sample budgets: exactly one sampled egress is
/// judged (no region/country wider scan — first
/// egress wins); extra attempts are connect/sample
/// failure retries only (H3 endpoint diversity,
/// H2 pin last). `region_cap` is legacy shape.
fn sample_budgets(config: &WarpConfig, sample: bool, _region_cap: usize) -> (usize, usize) {
    let _ = config;
    if sample { (1, 4) } else { (1, 1) }
}

#[cfg(test)]
mod tests {
    use super::super::endpoints::{endpoint_candidates, h2_candidates};
    use super::super::supervisor::Supervisor;
    use super::{
        AttemptSequencer, attempt_transport, error_endpoints, h2_short_circuit, sample_budgets,
        usable_candidates,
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
        // auto-h3 diversity leg never short-circuits
        // to H2 (probe 107/6 cert spam).
        assert!(!h2_short_circuit("auto-h3", true, false));
        assert!(!h2_short_circuit("auto-h3", true, true));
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
        assert_eq!(sample_budgets(&config, true, 1), (1, 4));
        // No wider scan even for initial builds.
        assert_eq!(sample_budgets(&config, true, 4), (1, 4));
    }

    #[tokio::test]
    async fn build_past_deadline_fails_before_registration() {
        // Deadline-through-build: an exhausted threaded
        // deadline fails before any registration API
        // call or dial, and creates no pool slot.
        let dir = std::env::temp_dir().join(format!("warp-build-deadline-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let supervisor = Supervisor::new(&dir);
        let config = router_core::config_store::normalize_warp(None);
        let past = tokio::time::Instant::now() - std::time::Duration::from_secs(1);
        let result = supervisor
            .build_capped(&config, 0, true, 1, Some(past))
            .await;
        let Err(error) = result else {
            panic!("past deadline must fail closed")
        };
        assert!(format!("{error:#}").contains("deadline"), "{error:#}");
        assert!(!dir.join("warp/pool-0.json").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn candidates_are_enrolled_only_no_anycast_scan() {
        let creds = credentials();
        let config = router_core::config_store::normalize_warp(None);
        let a = endpoint_candidates(&config, &creds, 0).expect("candidates");
        let b = endpoint_candidates(&config, &creds, 7).expect("candidates");
        assert_eq!(a, b, "slot never rotates endpoint scan");
        assert_eq!(
            a.iter().map(ToString::to_string).collect::<Vec<_>>(),
            vec![
                "162.159.198.2:443".to_string(),
                "[2606:4700:103::2]:443".to_string()
            ],
            "enrolled v4+v6 only, no appended anycast default"
        );
    }
}
