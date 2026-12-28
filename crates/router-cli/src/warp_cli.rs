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
    /// Max reactive hops per request (1..=8, default 4).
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
    /// Pre-warmed spare sessions (0..=5, default 2).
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
    /// Preferred egress region: any, auto (nearest,
    /// APAC priority), apac, asia, europe, america,
    /// north-america, south-america, oceania, africa,
    /// middle-east.
    #[arg(long)]
    region: Option<String>,
    /// Strict region (fail closed on colo mismatch).
    #[arg(long)]
    region_strict: Option<bool>,
    /// Country rotation loop, comma ISO codes
    /// (ID,SG,MY loops; empty clears).
    #[arg(long)]
    countries: Option<String>,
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
    let mut root: serde_json::Value = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    let warp = root
        .as_object_mut()
        .expect("object")
        .entry("warp")
        .or_insert_with(|| serde_json::json!({}));
    if !warp.is_object() {
        *warp = serde_json::json!({});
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
    set("region", options.region.as_ref().map(|v| v.clone().into()));
    set("regionStrict", options.region_strict.map(Into::into));
    set(
        "countries",
        options.countries.as_ref().map(|countries| {
            serde_json::Value::Array(
                countries
                    .split(',')
                    .map(|code| code.trim().to_uppercase().into())
                    .filter(|code: &serde_json::Value| code.as_str().is_some_and(|s| !s.is_empty()))
                    .collect(),
            )
        }),
    );
    set("idleMinutes", options.idle_minutes.map(Into::into));
    set("maxConcurrent", options.max_concurrent.map(Into::into));
    set(
        "forceRegistration",
        options.force_registration.map(Into::into),
    );
    std::fs::create_dir_all(&config.data_dir)?;
    let body = serde_json::to_vec_pretty(&root)?;
    let tmp = config.data_dir.join("config.json.tmp");
    std::fs::write(&tmp, &body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, &path)?;
    // Re-load normalized (fail-safe clamps applied).
    Ok(Config::from_env()?.stored.warp)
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
