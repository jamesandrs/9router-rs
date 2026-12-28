//! Warp supervisor (W2): active + pre-warmed spare MASQUE
//! sessions behind loopback `SOCKS5h` fronts, fail-closed
//! routing for allowlisted provider lanes, reactive 429
//! rotation (max hops) + proactive 20/20 rotation, burnt
//! ledger, registration cooldown, rich status (egress
//! IP/country/colo/transport/latency/counters, no secrets).
//!
//! Lean shape (better than the references): rotation is a
//! pointer swap to a sampled spare — no registration API
//! call on the hot path; pooled registrations only rotate
//! the H2 CONNECT-IP identity. Provider clients keep their
//! own TLS (Bun JA4 on Zen) below the SOCKS front.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use router_core::config_store::WarpConfig;
use serde::{Deserialize, Serialize};

use super::register;
use super::rotate::next_utc_midnight;
use super::socks::DnsCache;
use super::{Trace, bind_socks, connect_driver, serve_socks, trace};

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// One live egress generation: SOCKS front + sampled identity.
struct Generation {
    port: u16,
    transport: &'static str,
    endpoint: SocketAddr,
    handshake_ms: u128,
    trace: Trace,
    pool_index: usize,
    since_unix: i64,
    turns: u64,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Generation {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Persisted {
    pool_index: usize,
    rotations: u64,
    burnt: HashMap<String, i64>,
    last_egress: String,
    last_country: String,
    last_colo: String,
    last_transport: String,
    last_endpoint: String,
    last_handshake_ms: u128,
    last_rotation_unix: i64,
    requests: u64,
    reactive_rotations: u64,
    proactive_rotations: u64,
}

struct Inner {
    active: Option<Generation>,
    spares: VecDeque<Generation>,
    persisted: Persisted,
    last_used_unix: i64,
    building: bool,
}

/// Shared supervisor; one per process (`AppState`) plus
/// short-lived CLI instances for setup/status/rotate.
pub struct Supervisor {
    data_dir: PathBuf,
    cache: DnsCache,
    inner: tokio::sync::Mutex<Inner>,
    semaphore: Arc<tokio::sync::Semaphore>,
}

impl Supervisor {
    #[must_use]
    pub fn new(data_dir: &Path) -> Arc<Self> {
        let mut cache = HashMap::new();
        cache.insert("1.1.1.1".to_string(), IpAddr::from([1, 1, 1, 1]));
        Arc::new(Self {
            data_dir: data_dir.to_path_buf(),
            cache: Arc::new(Mutex::new(cache)),
            inner: tokio::sync::Mutex::new(Inner {
                active: None,
                spares: VecDeque::new(),
                persisted: load_persisted(data_dir),
                last_used_unix: 0,
                building: false,
            }),
            semaphore: Arc::new(tokio::sync::Semaphore::new(1024)),
        })
    }

    fn warp_dir(&self) -> PathBuf {
        self.data_dir.join("warp")
    }

    fn pool_path(&self, index: usize) -> PathBuf {
        self.warp_dir().join(format!("pool-{index}.json"))
    }

    fn cooldown_path(&self) -> PathBuf {
        self.warp_dir().join("cooldown.json")
    }

    fn persist(&self, persisted: &Persisted) {
        if let Ok(body) = serde_json::to_vec_pretty(persisted) {
            let _ = register::write_private(&self.warp_dir().join("state.json"), &body);
        }
    }

    /// Register/enroll pooled devices up to `pool_size`
    /// (setup). Returns how many pool slots exist.
    ///
    /// # Errors
    /// Registration/enrollment or IO failure (incl. cooldown).
    pub async fn setup(&self, config: &WarpConfig) -> anyhow::Result<usize> {
        std::fs::create_dir_all(self.warp_dir())?;
        let pool = usize::try_from(config.pool_size).unwrap_or(4).clamp(1, 16);
        for index in 0..pool {
            register::load_or_register_cooldown(
                &self.pool_path(index),
                Some(&self.cooldown_path()),
                config.registration_cooldown_minutes,
            )
            .await
            .with_context(|| format!("warp pool registration {index} failed"))?;
        }
        Ok(pool)
    }

    /// Build one generation from pool slot `index`: connect
    /// (endpoint failover), serve SOCKS, sample egress.
    async fn build(
        &self,
        config: &WarpConfig,
        index: usize,
        sample: bool,
    ) -> anyhow::Result<Generation> {
        let (credentials, _) = register::load_or_register_cooldown(
            &self.pool_path(index),
            Some(&self.cooldown_path()),
            config.registration_cooldown_minutes,
        )
        .await?;
        let tls = super::tls::prepare(&credentials)?;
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
        let (driver, transport, handshake_ms, endpoint) =
            connect_driver(&tls, &credentials, &candidates, &config.transport).await?;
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
                    bail!("warp egress sample: warp not on (fail-closed)");
                }
                Err(error) => {
                    task.abort();
                    return Err(error.context("warp egress sample failed (fail-closed)"));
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
            pool_index: index,
            since_unix: now_unix(),
            turns: 0,
            task,
        })
    }

    /// Ensure an active generation; returns its SOCKS port.
    /// Fail-closed: any build/sample failure is an error,
    /// never a direct-egress fallback. Proactive rotation
    /// is checked here (turns/age/burnt, min interval).
    ///
    /// # Errors
    /// Build/sample failure; fail-closed, no direct fallback.
    pub async fn ensure_active(self: &Arc<Self>, config: &WarpConfig) -> anyhow::Result<u16> {
        // Single-flight build OUTSIDE the lock: concurrent
        // first requests wait for the one builder instead of
        // racing duplicate sessions on one registration.
        for _ in 0..600 {
            let build_index = {
                let mut inner = self.inner.lock().await;
                inner.last_used_unix = now_unix();
                if config.idle_minutes > 0
                    && let Some(active) = &inner.active
                    && now_unix() - active.since_unix > config.idle_minutes * 60
                    && inner.persisted.requests > 0
                    && now_unix() - inner.last_used_unix > config.idle_minutes * 60
                {
                    inner.active = None;
                    inner.spares.clear();
                }
                if inner.active.is_some() {
                    if config.proactive() && Self::proactive_due(&inner, config) {
                        match self.rotate_locked(&mut inner, config, "proactive").await {
                            Ok(()) => {}
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    "warp proactive rotation failed; keeping egress"
                                );
                            }
                        }
                    }
                    inner.persisted.requests += 1;
                    let active = inner
                        .active
                        .as_mut()
                        .ok_or_else(|| anyhow::anyhow!("warp active missing (fail-closed)"))?;
                    active.turns += 1;
                    return Ok(active.port);
                }
                if inner.building {
                    None
                } else {
                    inner.building = true;
                    let pool = usize::try_from(config.pool_size).unwrap_or(4).clamp(1, 16);
                    Some(inner.persisted.pool_index % pool)
                }
            };
            let Some(build_index) = build_index else {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                continue;
            };
            let built = self
                .build(config, build_index, config.sample_egress())
                .await;
            let mut inner = self.inner.lock().await;
            inner.building = false;
            let generation = built?;
            if inner.active.is_none() {
                record_egress(&mut inner.persisted, &generation);
                self.persist(&inner.persisted);
                inner.active = Some(generation);
                self.prewarm(config);
            }
            inner.persisted.requests += 1;
            let active = inner
                .active
                .as_mut()
                .ok_or_else(|| anyhow::anyhow!("warp active missing (fail-closed)"))?;
            active.turns += 1;
            return Ok(active.port);
        }
        bail!("warp generation build timed out (fail-closed)")
    }

    fn proactive_due(inner: &Inner, config: &WarpConfig) -> bool {
        let Some(active) = &inner.active else {
            return false;
        };
        let now = now_unix();
        if config.burnt_ledger() && is_burnt(&inner.persisted, &active.trace.ip, now) {
            return true;
        }
        let threshold = active.turns >= u64::try_from(config.proactive_turns).unwrap_or(20)
            || now - active.since_unix >= config.proactive_minutes * 60;
        threshold && now - inner.persisted.last_rotation_unix >= config.min_rotate_seconds
    }

    /// Rotate now (reactive/manual): burn current egress
    /// when `burn`, swap to a sampled fresh spare, prewarm
    /// the next. Fail-closed when no fresh egress samples.
    ///
    /// # Errors
    /// No fresh egress could be sampled/built.
    pub async fn rotate(
        self: &Arc<Self>,
        config: &WarpConfig,
        burn: bool,
        reason: &str,
    ) -> anyhow::Result<u16> {
        let mut inner = self.inner.lock().await;
        if burn && config.burnt_ledger() {
            let ip = inner
                .active
                .as_ref()
                .map_or_else(String::new, |active| active.trace.ip.clone());
            if !ip.is_empty() {
                inner
                    .persisted
                    .burnt
                    .insert(ip, next_utc_midnight(now_unix()));
            }
        }
        self.rotate_locked(&mut inner, config, reason).await?;
        self.persist(&inner.persisted);
        inner
            .active
            .as_ref()
            .map(|active| active.port)
            .ok_or_else(|| anyhow::anyhow!("warp active missing after rotate"))
    }

    async fn rotate_locked(
        self: &Arc<Self>,
        inner: &mut Inner,
        config: &WarpConfig,
        reason: &str,
    ) -> anyhow::Result<()> {
        let pool = usize::try_from(config.pool_size).unwrap_or(4).clamp(1, 16);
        let attempts = usize::try_from(config.sample_attempts)
            .unwrap_or(4)
            .clamp(1, 16);
        let current_ip = inner
            .active
            .as_ref()
            .map_or_else(String::new, |active| active.trace.ip.clone());
        let mut last_error = None;
        for attempt in 0..attempts {
            // Prefer a pre-warmed spare; else build fresh
            // from the next pool slot (identity rotation).
            let candidate = if let Some(spare) = inner.spares.pop_front() {
                spare
            } else {
                inner.persisted.pool_index = (inner.persisted.pool_index + 1) % pool;
                match self
                    .build(config, inner.persisted.pool_index, config.sample_egress())
                    .await
                {
                    Ok(generation) => generation,
                    Err(error) => {
                        last_error = Some(error);
                        continue;
                    }
                }
            };
            let fresh = candidate.trace.ip != current_ip
                && !(config.burnt_ledger()
                    && is_burnt(&inner.persisted, &candidate.trace.ip, now_unix()));
            if config.sample_egress() && !fresh && attempt + 1 < attempts {
                tracing::info!(
                    egress = %candidate.trace.ip,
                    "warp spare duplicate/burnt; sampling another"
                );
                inner.persisted.pool_index = (candidate.pool_index + 1) % pool;
                continue;
            }
            inner.active = Some(candidate);
            inner.persisted.rotations += 1;
            match reason {
                "reactive" => inner.persisted.reactive_rotations += 1,
                "proactive" => inner.persisted.proactive_rotations += 1,
                _ => {}
            }
            inner.persisted.last_rotation_unix = now_unix();
            if let Some(active) = &inner.active {
                record_egress(&mut inner.persisted, active);
            }
            self.persist(&inner.persisted);
            self.prewarm(config);
            return Ok(());
        }
        Err(last_error
            .unwrap_or_else(|| anyhow::anyhow!("no fresh warp egress sampled (fail-closed)")))
    }

    /// Background-fill spares up to `spare_count`.
    fn prewarm(self: &Arc<Self>, config: &WarpConfig) {
        let wanted = usize::try_from(config.spare_count).unwrap_or(1).min(3);
        if wanted == 0 {
            return;
        }
        let supervisor = self.clone();
        let config = config.clone();
        tokio::spawn(async move {
            loop {
                let (have, building, next_index) = {
                    let mut inner = supervisor.inner.lock().await;
                    if inner.building || inner.spares.len() >= wanted {
                        return;
                    }
                    inner.building = true;
                    let pool = usize::try_from(config.pool_size).unwrap_or(4).clamp(1, 16);
                    (
                        inner.spares.len(),
                        true,
                        (inner.persisted.pool_index + 1 + inner.spares.len()) % pool,
                    )
                };
                let _ = (have, building);
                let built = supervisor
                    .build(&config, next_index, config.sample_egress())
                    .await;
                let mut inner = supervisor.inner.lock().await;
                inner.building = false;
                match built {
                    Ok(generation) => inner.spares.push_back(generation),
                    Err(error) => {
                        tracing::debug!(%error, "warp spare prewarm failed");
                        return;
                    }
                }
            }
        });
    }

    /// Rich status view (no secrets): config options, live
    /// egress IP/country/colo/transport/endpoint/latency,
    /// spares, counters, burnt count, cooldown.
    pub async fn status(&self, config: &WarpConfig) -> serde_json::Value {
        let inner = self.inner.lock().await;
        status_value(config, &inner, &self.cooldown_path(), &self.warp_dir())
    }

    /// Status from persisted state only (CLI/doctor when no
    /// supervisor is running in this process).
    #[must_use]
    pub fn persisted_status(data_dir: &Path, config: &WarpConfig) -> serde_json::Value {
        let inner = Inner {
            active: None,
            spares: VecDeque::new(),
            persisted: load_persisted(data_dir),
            last_used_unix: 0,
            building: false,
        };
        status_value(
            config,
            &inner,
            &data_dir.join("warp/cooldown.json"),
            &data_dir.join("warp"),
        )
    }
}

fn is_burnt(persisted: &Persisted, ip: &str, now: i64) -> bool {
    !ip.is_empty() && persisted.burnt.get(ip).is_some_and(|expiry| *expiry > now)
}

fn record_egress(persisted: &mut Persisted, generation: &Generation) {
    persisted.pool_index = generation.pool_index;
    persisted.last_egress.clone_from(&generation.trace.ip);
    persisted.last_country.clone_from(&generation.trace.country);
    persisted.last_colo.clone_from(&generation.trace.colo);
    persisted.last_transport = generation.transport.to_string();
    persisted.last_endpoint = generation.endpoint.to_string();
    persisted.last_handshake_ms = generation.handshake_ms;
}

fn load_persisted(data_dir: &Path) -> Persisted {
    std::fs::read(data_dir.join("warp/state.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn status_value(
    config: &WarpConfig,
    inner: &Inner,
    cooldown_path: &Path,
    warp_dir: &Path,
) -> serde_json::Value {
    let persisted = &inner.persisted;
    let now = now_unix();
    let burnt_live = persisted
        .burnt
        .values()
        .filter(|expiry| **expiry > now)
        .count();
    let pool_ready = (0..16)
        .filter(|index| warp_dir.join(format!("pool-{index}.json")).exists())
        .count();
    let active = inner.active.as_ref().map(|generation| {
        serde_json::json!({
            "egressIp": generation.trace.ip,
            "country": generation.trace.country,
            "colo": generation.trace.colo,
            "region": region(&generation.trace),
            "warpOn": generation.trace.warp_on,
            "transport": generation.transport,
            "endpoint": generation.endpoint.to_string(),
            "handshakeMs": generation.handshake_ms,
            "poolIndex": generation.pool_index,
            "sinceUnix": generation.since_unix,
            "ageSeconds": now - generation.since_unix,
            "turns": generation.turns,
            "socksPort": generation.port,
        })
    });
    serde_json::json!({
        "enabled": config.enabled,
        "running": inner.active.is_some(),
        "options": {
            "proactive": config.proactive(),
            "reactive": config.reactive(),
            "lanes": config.lanes,
            "maxHops": config.max_hops,
            "proactiveTurns": config.proactive_turns,
            "proactiveMinutes": config.proactive_minutes,
            "minRotateSeconds": config.min_rotate_seconds,
            "spareCount": config.spare_count,
            "poolSize": config.pool_size,
            "sampleAttempts": config.sample_attempts,
            "sampleEgress": config.sample_egress(),
            "burntLedger": config.burnt_ledger(),
            "registrationCooldownMinutes": config.registration_cooldown_minutes,
            "transport": config.transport,
            "endpoint": config.endpoint,
            "idleMinutes": config.idle_minutes,
            "maxConcurrent": config.max_concurrent,
        },
        "active": active,
        "sparesReady": inner.spares.len(),
        "poolReady": pool_ready,
        "lastEgress": {
            "ip": persisted.last_egress,
            "country": persisted.last_country,
            "colo": persisted.last_colo,
            "transport": persisted.last_transport,
            "endpoint": persisted.last_endpoint,
            "handshakeMs": persisted.last_handshake_ms,
        },
        "counters": {
            "requests": persisted.requests,
            "rotations": persisted.rotations,
            "reactiveRotations": persisted.reactive_rotations,
            "proactiveRotations": persisted.proactive_rotations,
            "burntEgresses": burnt_live,
        },
        "lastRotationUnix": persisted.last_rotation_unix,
        "registrationCooldownUntilUnix": register::cooldown_until(cooldown_path),
    })
}

fn region(trace: &Trace) -> String {
    match (trace.country.is_empty(), trace.colo.is_empty()) {
        (false, false) => format!("{} ({})", trace.country, trace.colo),
        (false, true) => trace.country.clone(),
        (true, false) => trace.colo.clone(),
        (true, true) => String::new(),
    }
}

/// One-line human status for CLI/doctor.
#[must_use]
pub fn status_line(status: &serde_json::Value) -> String {
    let active = &status["active"];
    let (ip, region, transport) = if active.is_object() {
        (
            active["egressIp"].as_str().unwrap_or(""),
            active["region"].as_str().unwrap_or(""),
            active["transport"].as_str().unwrap_or(""),
        )
    } else {
        (
            status["lastEgress"]["ip"].as_str().unwrap_or(""),
            status["lastEgress"]["country"].as_str().unwrap_or(""),
            status["lastEgress"]["transport"].as_str().unwrap_or(""),
        )
    };
    format!(
        "warp:     {} running={} egress={} region={} transport={} spares={} pool={} rotations={} burnt={}",
        if status["enabled"].as_bool() == Some(true) {
            "enabled"
        } else {
            "off"
        },
        status["running"].as_bool() == Some(true),
        if ip.is_empty() { "-" } else { ip },
        if region.is_empty() { "-" } else { region },
        if transport.is_empty() { "-" } else { transport },
        status["sparesReady"],
        status["poolReady"],
        status["counters"]["rotations"],
        status["counters"]["burntEgresses"],
    )
}

#[cfg(test)]
mod tests {
    use super::{Persisted, is_burnt, status_line};
    use router_core::config_store::normalize_warp;

    #[test]
    fn status_shape_no_secrets() {
        let config = normalize_warp(None);
        let status = super::Supervisor::persisted_status(
            std::path::Path::new("/nonexistent-warp-test"),
            &config,
        );
        assert_eq!(status["enabled"], false);
        assert_eq!(status["options"]["maxHops"], 2);
        assert_eq!(status["options"]["transport"], "auto");
        let line = status_line(&status);
        assert!(line.contains("warp:"), "{line}");
        let text = status.to_string();
        assert!(!text.contains("token"), "{text}");
        assert!(!text.contains("private"), "{text}");
    }

    #[test]
    fn burnt_ledger_expiry() {
        let mut persisted = Persisted::default();
        persisted.burnt.insert("104.28.1.1".to_string(), 2_000);
        assert!(is_burnt(&persisted, "104.28.1.1", 1_999));
        assert!(!is_burnt(&persisted, "104.28.1.1", 2_000));
        assert!(!is_burnt(&persisted, "", 1_000));
    }
}
