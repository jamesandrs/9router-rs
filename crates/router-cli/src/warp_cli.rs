//! `warp` CLI: setup/enable/disable/set/status/rotate.
//! Options mirror config `warp{}` + settings API exactly.

use clap::{Args, Subcommand};
use router_core::Config;

use crate::out_line;

/// Warp rotation options (all fail-safe normalized on
/// load; unset flags keep stored values).
#[derive(Args, Default)]
pub(crate) struct WarpOptions {
    /// Proactive rotation on/off.
    #[arg(long)]
    proactive: Option<bool>,
    /// Reactive 429 rotation on/off.
    #[arg(long)]
    reactive: Option<bool>,
    /// Provider lanes, comma-separated slugs (zen,kilo,custom…).
    #[arg(long)]
    lanes: Option<String>,
    /// Automatic reactive hops per request (1..=15, default 15, 180s deadline).
    #[arg(long)]
    max_hops: Option<i64>,
    /// Proactive turns per egress.
    #[arg(long)]
    proactive_turns: Option<i64>,
    /// Proactive minutes per egress.
    #[arg(long)]
    proactive_minutes: Option<i64>,
    /// Minimum seconds between proactive rotations.
    #[arg(long)]
    min_rotate_seconds: Option<i64>,
    /// Pre-verified bench spares (0..=5, default 3).
    #[arg(long)]
    spare_count: Option<i64>,
    /// Pooled registrations (1..=16, default 8).
    #[arg(long)]
    pool_size: Option<i64>,
    /// Egress sampling attempts per rotation.
    #[arg(long)]
    sample_attempts: Option<i64>,
    /// Sample/verify spare egress before swap.
    #[arg(long)]
    sample_egress: Option<bool>,
    /// Burnt-egress ledger on/off.
    #[arg(long)]
    burnt_ledger: Option<bool>,
    /// Burnt-egress expiry minutes (5..=1440, default 60).
    #[arg(long)]
    burnt_minutes: Option<i64>,
    /// Registration 429 cooldown minutes.
    #[arg(long)]
    registration_cooldown_minutes: Option<i64>,
    /// Transport: auto, h3, or h2.
    #[arg(long)]
    transport: Option<String>,
    /// Endpoint override ip\[:port\] (empty clears).
    #[arg(long)]
    endpoint: Option<String>,
    /// Idle minutes before sessions drop (0 = keep warm).
    #[arg(long)]
    idle_minutes: Option<i64>,
    /// Max concurrent tunnel streams.
    #[arg(long)]
    max_concurrent: Option<i64>,
    /// Force fresh registration (/64 reset) on rotation.
    #[arg(long)]
    force_registration: Option<bool>,
}

#[derive(Subcommand)]
pub(crate) enum WarpCommand {
    /// Register/enroll pooled Warp devices + sample egress.
    Setup {
        #[command(flatten)]
        options: Box<WarpOptions>,
    },
    /// Enable warp rotation for allowlisted lanes.
    Enable {
        #[command(flatten)]
        options: Box<WarpOptions>,
    },
    /// Disable warp rotation (config kept).
    Disable,
    /// Update warp options without toggling enable.
    Set {
        #[command(flatten)]
        options: Box<WarpOptions>,
    },
    /// Show warp status: egress IP/region/transport/counters.
    Status {
        /// Machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rotate the Warp egress now and show fresh status.
    Rotate {
        /// Force a fresh registration (/64 reset) for
        /// this rotation only (not persisted).
        #[arg(long)]
        fresh: bool,
    },
    /// W0 MASQUE L4 spike: register + prove egress
    /// rotation. Dev only; routes no production traffic.
    #[command(hide = true)]
    Spike,
}

/// Persist warp options into `<data_dir>/config.json`
/// (other keys preserved, mode 0600, atomic rename).
fn write_warp_config(
    config: &Config,
    enabled: Option<bool>,
    options: &WarpOptions,
) -> anyhow::Result<router_core::config_store::WarpConfig> {
    let path = config.data_dir.join("config.json");
    // Refuse malformed config instead of replacing it
    // with `{}`: a warp toggle must never destroy the
    // operator's (recoverable) config file. Absent file
    // is the only fresh-start case.
    let mut root: serde_json::Value = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
            anyhow::anyhow!(
                "refusing to update warp: {} is not valid JSON ({error}); fix or move it first, nothing was written",
                path.display()
            )
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(error) => {
            return Err(anyhow::anyhow!(
                "refusing to update warp: cannot read {} ({error}); nothing was written",
                path.display()
            ));
        }
    };
    let Some(root_map) = root.as_object_mut() else {
        anyhow::bail!(
            "refusing to update warp: {} is not a JSON object; fix or move it first, nothing was written",
            path.display()
        );
    };
    // Loader folds field names: heal a folded `Warp`
    // twin to canonical instead of shadowing it.
    let folded: Vec<String> = root_map
        .keys()
        .filter(|key| key.as_str() != "warp" && key.eq_ignore_ascii_case("warp"))
        .cloned()
        .collect();
    for key in folded {
        if let Some(value) = root_map.shift_remove(&key) {
            root_map.insert("warp".into(), value);
        }
    }
    let warp = root_map
        .entry("warp")
        .or_insert_with(|| serde_json::json!({}));
    if !warp.is_object() {
        anyhow::bail!(
            "refusing to update warp: {} warp section is not a JSON object; fix or move it first, nothing was written",
            path.display()
        );
    }
    let warp = warp.as_object_mut().expect("object");
    if let Some(enabled) = enabled {
        warp.insert("enabled".into(), enabled.into());
    }
    let mut set = |key: &str, value: Option<serde_json::Value>| {
        if let Some(value) = value {
            warp.insert(key.into(), value);
        }
    };
    set("proactive", options.proactive.map(Into::into));
    set("reactive", options.reactive.map(Into::into));
    set(
        "lanes",
        options.lanes.as_ref().map(|lanes| {
            serde_json::Value::Array(
                lanes
                    .split(',')
                    .map(|lane| lane.trim().to_string().into())
                    .collect(),
            )
        }),
    );
    set("maxHops", options.max_hops.map(Into::into));
    set("proactiveTurns", options.proactive_turns.map(Into::into));
    set(
        "proactiveMinutes",
        options.proactive_minutes.map(Into::into),
    );
    set(
        "minRotateSeconds",
        options.min_rotate_seconds.map(Into::into),
    );
    set("spareCount", options.spare_count.map(Into::into));
    set("poolSize", options.pool_size.map(Into::into));
    set("sampleAttempts", options.sample_attempts.map(Into::into));
    set("sampleEgress", options.sample_egress.map(Into::into));
    set("burntLedger", options.burnt_ledger.map(Into::into));
    set("burntMinutes", options.burnt_minutes.map(Into::into));
    set(
        "registrationCooldownMinutes",
        options.registration_cooldown_minutes.map(Into::into),
    );
    set(
        "transport",
        options.transport.as_ref().map(|v| v.clone().into()),
    );
    set(
        "endpoint",
        options.endpoint.as_ref().map(|v| v.clone().into()),
    );
    set("idleMinutes", options.idle_minutes.map(Into::into));
    set("maxConcurrent", options.max_concurrent.map(Into::into));
    set(
        "forceRegistration",
        options.force_registration.map(Into::into),
    );
    let body = serde_json::to_vec_pretty(&root)?;
    // O_EXCL unique temp + rename, 0600 at creation:
    // no predictable temp symlink is ever followed.
    router_core::config_store::write_atomic_0600(&path, &body)?;
    // Re-load normalized from the file just written
    // (fail-safe clamps applied; no env/vault side
    // effects from a config toggle).
    Ok(router_core::config_store::load_file(&path).0.warp)
}

fn warp_runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?)
}

/// `warp`: setup/enable/disable/set/status/rotate (W2).
/// Status/rotate sample live egress through a supervisor
/// in this process; a running server picks config up on
/// its next request (stored config is read per lane).
pub(crate) fn run(command: &WarpCommand) -> anyhow::Result<()> {
    let config = Config::from_env()?;
    match command {
        WarpCommand::Status { json } => {
            let status = router_server::warp::supervisor::Supervisor::persisted_status(
                &config.data_dir,
                &config.stored.warp,
            );
            if *json {
                out_line(format_args!("{}", serde_json::to_string_pretty(&status)?))?;
            } else {
                out_line(format_args!("{}", config.stored.warp.doctor_line()))?;
                out_line(format_args!(
                    "{}",
                    router_server::warp::supervisor::status_line(&status)
                ))?;
            }
            Ok(())
        }
        WarpCommand::Setup { options } => {
            let warp_config = write_warp_config(&config, None, options)?;
            let supervisor = router_server::warp::supervisor::Supervisor::new(&config.data_dir);
            let runtime = warp_runtime()?;
            let pool = runtime.block_on(supervisor.setup(&warp_config))?;
            // Prove egress now (fail-closed sample).
            let mut probe = warp_config.clone();
            probe.enabled = true;
            runtime.block_on(supervisor.ensure_active(&probe))?;
            let status = runtime.block_on(supervisor.status(&warp_config));
            out_line(format_args!("warp setup: pool {pool} registered"))?;
            out_line(format_args!(
                "{}",
                router_server::warp::supervisor::status_line(&status)
            ))?;
            Ok(())
        }
        WarpCommand::Enable { options } => {
            let warp_config = write_warp_config(&config, Some(true), options)?;
            let supervisor = router_server::warp::supervisor::Supervisor::new(&config.data_dir);
            let runtime = warp_runtime()?;
            runtime.block_on(supervisor.setup(&warp_config))?;
            runtime.block_on(supervisor.ensure_active(&warp_config))?;
            let status = runtime.block_on(supervisor.status(&warp_config));
            out_line(format_args!("{}", warp_config.doctor_line()))?;
            out_line(format_args!(
                "{}",
                router_server::warp::supervisor::status_line(&status)
            ))?;
            Ok(())
        }
        WarpCommand::Disable => {
            let warp_config = write_warp_config(&config, Some(false), &WarpOptions::default())?;
            out_line(format_args!("{}", warp_config.doctor_line()))?;
            Ok(())
        }
        WarpCommand::Set { options } => {
            let warp_config = write_warp_config(&config, None, options)?;
            out_line(format_args!("{}", warp_config.doctor_line()))?;
            Ok(())
        }
        WarpCommand::Rotate { fresh } => {
            let mut warp_config = config.stored.warp.clone();
            if *fresh {
                warp_config.force_registration = true;
            }
            if !warp_config.enabled {
                anyhow::bail!("warp is disabled; run `warp enable` first");
            }
            let supervisor = router_server::warp::supervisor::Supervisor::new(&config.data_dir);
            let runtime = warp_runtime()?;
            runtime.block_on(supervisor.ensure_active(&warp_config))?;
            runtime.block_on(supervisor.rotate(&warp_config, false, "manual"))?;
            let status = runtime.block_on(supervisor.status(&warp_config));
            out_line(format_args!(
                "{}",
                router_server::warp::supervisor::status_line(&status)
            ))?;
            Ok(())
        }
        WarpCommand::Spike => {
            let runtime = warp_runtime()?;
            runtime.block_on(router_server::warp::spike(&config.data_dir))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_in(dir: &std::path::Path) -> Config {
        Config {
            data_dir: dir.to_path_buf(),
            ..Config::default()
        }
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("9router-warp-cli-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn warp_set_refuses_malformed_config_without_destroying_it() {
        for (tag, body) in [
            ("syntax", "{not json"),
            ("array", "[1,2]"),
            ("warp-section", r#"{"warp":"on","theme":"dark"}"#),
        ] {
            let dir = temp_dir(tag);
            let path = dir.join("config.json");
            std::fs::write(&path, body).expect("seed");
            let error = write_warp_config(&config_in(&dir), Some(false), &WarpOptions::default())
                .expect_err("malformed must refuse");
            assert!(
                error.to_string().contains("refusing to update warp"),
                "{error}"
            );
            assert_eq!(std::fs::read_to_string(&path).expect("kept"), body);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn warp_set_preserves_other_keys_and_heals_folded_warp() {
        let dir = temp_dir("preserve");
        let path = dir.join("config.json");
        std::fs::write(&path, r#"{"theme":"dark","Warp":{"enabled":true}}"#).expect("seed");
        write_warp_config(&config_in(&dir), Some(false), &WarpOptions::default()).expect("write");
        let root: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
        assert_eq!(root["theme"], "dark");
        assert_eq!(root["warp"]["enabled"], false);
        assert!(root.get("Warp").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
