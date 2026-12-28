//! Warp generation build: connect + egress sample with
//! endpoint/session retry. Split from `supervisor.rs`
//! (file-size bound); same `Supervisor` impl.

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::bail;
use router_core::config_store::WarpConfig;

use super::regions::region_matches;
use super::register;
use super::supervisor::{Generation, Supervisor, endpoint_candidates, now_unix};
use super::{Trace, bind_socks, connect_driver, serve_socks, trace};

impl Supervisor {
    /// Registered slots in rotation order from `start`
    /// (partial-pool usable, no API call); `[start]`
    /// alone when nothing is registered yet.
    pub(super) fn ordered_slots(&self, pool: usize, start: usize) -> Vec<usize> {
        let existing = self.existing_slots(pool);
        if existing.is_empty() {
            return vec![start];
        }
        let first = existing.iter().position(|slot| *slot >= start).unwrap_or(0);
        (0..existing.len())
            .map(|offset| existing[(first + offset) % existing.len()])
            .collect()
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
    /// transport retries drop to H2 CONNECT-IP; forced
    /// h3/h2 never silently switches. Errors carry
    /// transport+endpoint diagnostics (H3 reset hunt).
    async fn sample_attempt(
        &self,
        config: &WarpConfig,
        sample: bool,
        tls: &super::tls::TlsMaterial,
        credentials: &register::Credentials,
        candidates: &[SocketAddr],
        attempt: usize,
    ) -> anyhow::Result<Generation> {
        let mut ordered = candidates.to_vec();
        if !ordered.is_empty() {
            let shift = attempt % ordered.len();
            ordered.rotate_left(shift);
        }
        let transport_pref = if attempt > 0 && config.transport == "auto" {
            "h2"
        } else {
            &config.transport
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
        let candidates = endpoint_candidates(config, &credentials, index)?;
        // Region preference: bounded resampling for a colo
        // in the preferred region (endpoint order rotates
        // per attempt). Strict mismatch fails closed;
        // non-strict accepts best effort, status honest.
        let region_attempts = if sample && config.region != "any" {
            // Cap region resampling at 4: anycast colo
            // rarely changes per reconnect, more samples
            // only add latency (rotation sampling is the
            // separate, larger budget in rotate_locked).
            usize::try_from(config.sample_attempts)
                .unwrap_or(8)
                .clamp(1, region_cap.max(1))
        } else {
            1
        };
        // Egress-sample failures (e.g. H3 CONNECT reset by
        // peer on device) retry on a fresh session with
        // the next endpoint before failing closed; in
        // auto transport the retry drops to H2 CONNECT-IP
        // (status transport stays honest). Forced h3/h2
        // never silently switches transport.
        let attempts = if sample {
            // Initial build (cap 4) retries 3; rotation
            // candidates (cap 1-2) retry 2 — trace budget
            // is 10s, retries must not multiply to minutes.
            region_attempts.max(if region_cap >= 4 { 3 } else { 2 })
        } else {
            region_attempts
        };
        let mut last_mismatch = String::new();
        let mut last_sample_error = None;
        let mut samples_seen = 0usize;
        for attempt in 0..attempts {
            let generation = match self
                .sample_attempt(config, sample, &tls, &credentials, &candidates, attempt)
                .await
            {
                Ok(mut generation) => {
                    generation.pool_index = index;
                    generation
                }
                Err(error) => {
                    tracing::warn!(
                        attempt = attempt + 1,
                        attempts,
                        transport = %config.transport,
                        "warp sample attempt failed: {error:#}"
                    );
                    last_sample_error = Some(error);
                    continue;
                }
            };
            samples_seen += 1;
            let matched = region_matches(&config.region, &generation.trace.colo);
            if matched || samples_seen >= region_attempts || attempt + 1 == attempts {
                if !matched && config.region_strict {
                    bail!(
                        "warp region {} strict: colo {} not in region after {samples_seen} samples (fail-closed)",
                        config.region,
                        generation.trace.colo
                    );
                }
                if !matched {
                    tracing::warn!(
                        preferred = %config.region,
                        colo = %generation.trace.colo,
                        "warp region preference unmet; best-effort egress"
                    );
                }
                return Ok(generation);
            }
            last_mismatch.clone_from(&generation.trace.colo);
        }
        if let Some(error) = last_sample_error {
            return Err(error);
        }
        bail!(
            "warp region {} unmatched (last colo {last_mismatch})",
            config.region
        )
    }
}
