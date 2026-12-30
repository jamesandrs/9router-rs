//! `9router-rs` binary: serve the router, or check the install.

use std::fmt;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod warp_cli;
use router_core::Config;
use warp_cli::WarpCommand;

/// Marker error: the stdout reader closed the pipe
/// (`doctor | head`). Unix convention is a clean exit 0,
/// not the `println!` panic. Only the CLI output helpers
/// below mint it, so a broken pipe from serving/network
/// code still surfaces as a real error.
#[derive(Debug)]
struct BrokenPipeExit;

impl fmt::Display for BrokenPipeExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("broken pipe")
    }
}

impl std::error::Error for BrokenPipeExit {}

fn map_write_error(error: io::Error) -> anyhow::Error {
    if error.kind() == io::ErrorKind::BrokenPipe {
        BrokenPipeExit.into()
    } else {
        error.into()
    }
}

fn write_line<W: io::Write>(writer: &mut W, args: fmt::Arguments<'_>) -> anyhow::Result<()> {
    writeln!(writer, "{args}").map_err(map_write_error)
}

/// One line to locked stdout; `BrokenPipe` becomes
/// [`BrokenPipeExit`], other IO errors stay errors.
pub(crate) fn out_line(args: fmt::Arguments<'_>) -> anyhow::Result<()> {
    write_line(&mut io::stdout().lock(), args)
}

/// Prompt without newline, flushed, same pipe rules.
fn out_prompt(args: fmt::Arguments<'_>) -> anyhow::Result<()> {
    let mut stdout = io::stdout().lock();
    write!(stdout, "{args}").map_err(map_write_error)?;
    stdout.flush().map_err(map_write_error)
}

#[derive(Parser)]
#[command(name = "9router-rs", version, about = "9Router, rewritten in Rust")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the HTTP router in the foreground.
    Serve {
        /// Port to bind.
        #[arg(long, env = "ROUTER_PORT")]
        port: Option<u16>,
    },
    /// Start the HTTP router (`--bg` for background daemon).
    Start {
        /// Port to bind.
        #[arg(long, env = "ROUTER_PORT")]
        port: Option<u16>,
        /// Detach into the background (pid + log in the data dir).
        #[arg(long)]
        bg: bool,
    },
    /// Stop the background router started with `start --bg`.
    Stop,
    /// Show whether the background router is running.
    Status,
    /// Print resolved configuration and provider lanes, then exit.
    Doctor,
    /// Dashboard auth maintenance (local file access only).
    Auth {
        #[command(subcommand)]
        command: AuthCommand,
    },
    /// Warp /64 egress rotation for Zen/Kilo free lanes
    /// (opt-in, default off).
    Warp {
        #[command(subcommand)]
        command: WarpCommand,
    },
}

#[derive(Subcommand)]
enum AuthCommand {
    /// Clear the dashboard password, turn requireLogin off
    /// and revoke every session. Local only: there is no
    /// remote reset endpoint. Works while the server runs.
    ResetPassword {
        /// Skip the confirmation prompt.
        #[arg(long)]
        yes: bool,
    },
}

fn pid_file(config: &Config) -> PathBuf {
    config.data_dir.join("9router-rs.pid")
}

fn log_file(config: &Config) -> PathBuf {
    config.data_dir.join("9router-rs.log")
}

/// Pid file holds `pid port` (older files: bare pid).
fn read_pid(config: &Config) -> Option<(u32, Option<u16>)> {
    let raw = std::fs::read_to_string(pid_file(config)).ok()?;
    let mut parts = raw.split_whitespace();
    let pid = parts.next()?.parse().ok()?;
    let port = parts.next().and_then(|p| p.parse().ok());
    Some((pid, port))
}

fn pid_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn start_bg(config: &Config) -> anyhow::Result<()> {
    // Fail fast on the bind matrix; the child `serve`
    // re-evaluates it from the stores (no stale verdict
    // rides the env handoff).
    router_server::auth::bind_verdict(&config.data_dir, config.bind.ip())
        .map_err(anyhow::Error::msg)?;
    if let Some((pid, _)) = read_pid(config)
        && pid_alive(pid)
    {
        out_line(format_args!("9router-rs already running (pid {pid})"))?;
        return Ok(());
    }
    std::fs::create_dir_all(&config.data_dir)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file(config))?;
    let exe = std::env::current_exe()?;
    // Own session via setsid(1) when available so the daemon survives
    // the terminal closing; plain detached spawn otherwise.
    let mut cmd = if std::process::Command::new("setsid")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
    {
        let mut c = std::process::Command::new("setsid");
        c.arg(&exe);
        c
    } else {
        std::process::Command::new(&exe)
    };
    cmd.arg("serve")
        .arg("--port")
        .arg(config.bind.port().to_string())
        .env("ROUTER_DATA_DIR", &config.data_dir)
        .stdin(std::process::Stdio::null());
    // Only pin the host in the child when it is not the default,
    // so the dashboard bind flag reflects a real pin, not the
    // daemon handoff. A file-set bind is re-read by the child.
    if !config.bind.ip().is_loopback() || config.bind_flag {
        cmd.env("ROUTER_HOST", config.bind.ip().to_string());
    }
    cmd.stdout(log.try_clone()?).stderr(log);
    let mut child = cmd.spawn()?;
    let pid = child.id();
    std::fs::write(pid_file(config), format!("{pid} {}", config.bind.port()))?;
    // Verify the child actually came up: a stale server still holding
    // the port makes it die on bind instantly, and reporting success
    // then sends every probe to the old process.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait()? {
            let _ = std::fs::remove_file(pid_file(config));
            anyhow::bail!(
                "9router-rs exited immediately ({status}); is {} already in use? log: {}",
                config.bind,
                log_file(config).display()
            );
        }
        if std::net::TcpStream::connect_timeout(&config.bind, std::time::Duration::from_millis(200))
            .is_ok()
        {
            // Port answers; make sure it is our child answering, not
            // an older server it is about to lose the bind race to.
            std::thread::sleep(std::time::Duration::from_millis(300));
            if child.try_wait()?.is_none() {
                break;
            }
            continue;
        }
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    out_line(format_args!(
        "9router-rs started in background (pid {pid}, http://{}, log {})",
        config.bind,
        log_file(config).display()
    ))?;
    Ok(())
}

fn stop(config: &Config) -> anyhow::Result<()> {
    let Some((pid, _)) = read_pid(config) else {
        out_line(format_args!("9router-rs is not running (no pid file)"))?;
        return Ok(());
    };
    if pid_alive(pid) {
        let status = std::process::Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()?;
        anyhow::ensure!(status.success(), "failed to signal pid {pid}");
        // Report stopped only once it is actually gone; a wedged
        // process keeping the port is the failure this must surface.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while pid_alive(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        anyhow::ensure!(
            !pid_alive(pid),
            "pid {pid} still running after SIGTERM; kill it manually"
        );
        out_line(format_args!("9router-rs stopped (pid {pid})"))?;
    } else {
        out_line(format_args!("9router-rs is not running (stale pid {pid})"))?;
    }
    let _ = std::fs::remove_file(pid_file(config));
    Ok(())
}

fn print_warp_doctor(config: &Config) -> anyhow::Result<()> {
    out_line(format_args!("{}", config.stored.warp.doctor_line()))?;
    out_line(format_args!(
        "{}",
        router_server::warp::supervisor::status_line(
            &router_server::warp::supervisor::Supervisor::persisted_status(
                &config.data_dir,
                &config.stored.warp,
            )
        )
    ))
}

/// Stored config summary for `doctor`: file state, warnings and
/// the normalized fields that take effect (never the Kilo key).
fn print_stored_config(config: &Config) -> anyhow::Result<()> {
    use router_core::config_store;
    let file = config_store::config_file(&config.data_dir);
    let present = file.exists();
    out_line(format_args!(
        "config:   {} ({})",
        file.display(),
        if config.config_invalid {
            "invalid, defaults in effect"
        } else if present {
            "loaded"
        } else {
            "absent, defaults"
        }
    ))?;
    let content = std::fs::read(&file).ok();
    for warning in
        config_store::load_config_warnings(&file.display().to_string(), content.as_deref())
    {
        out_line(format_args!("warning:  {warning}"))?;
    }
    let stored = &config.stored;
    out_line(format_args!(
        "stored:   port {} bind {} retry {}/{}s body {} security {}/{}",
        stored.port,
        stored.bind,
        stored.retry.max_retries,
        stored.retry.max_timeout_seconds,
        stored.max_body_bytes,
        stored.security.mode,
        stored.security.dlp
    ))?;
    for combo in &stored.combos {
        out_line(format_args!(
            "combo:    {} -> {}",
            config_store::combo_id(&combo.name),
            combo.models.join(", ")
        ))?;
    }
    let plugins = [
        ("rtk", &stored.plugins.rtk),
        ("caveman", &stored.plugins.caveman),
        ("ponytail", &stored.plugins.ponytail),
        ("adhd", &stored.plugins.adhd),
    ];
    let enabled: Vec<String> = plugins
        .iter()
        .filter(|(_, plugin)| plugin.enabled)
        .map(|(name, plugin)| format!("{name}/{}", plugin.level))
        .collect();
    out_line(format_args!(
        "plugins:  {}",
        if enabled.is_empty() {
            "all off".to_string()
        } else {
            enabled.join(", ")
        }
    ))?;
    // R7 RTK section: catalog counts, disabled names,
    // warnings, stats marker, R8 state (counts only).
    let raw_map: serde_json::Map<String, serde_json::Value> = content
        .as_deref()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    let rtk_custom = router_server::tokensaver::rtk::custom::load(&config.data_dir, &raw_map);
    out_line(format_args!(
        "{}",
        router_server::tokensaver::rtk::config::doctor_line_custom(
            &raw_map,
            stored.plugins.rtk.enabled,
            Some(&rtk_custom),
        )
    ))?;
    out_line(format_args!(
        "{}",
        router_server::hooks::doctor_line_from_content(content.as_deref())
    ))?;
    out_line(format_args!(
        "{}",
        router_core::config_store::vault_doctor_line(&stored.vault)
    ))?;
    print_warp_doctor(config)?;
    for error in &stored.vault.errors {
        out_line(format_args!("warning:  {error}"))?;
    }
    out_line(format_args!(
        "kilo:     key {} models {}",
        if stored.kilo_api_key.is_empty() {
            "unset"
        } else {
            "set"
        },
        if stored.kilo_models.is_empty() {
            "-".to_string()
        } else {
            stored.kilo_models.join(", ")
        }
    ))?;
    Ok(())
}

/// `auth reset-password`: local file access only, confirm
/// unless `--yes`, works while the server runs.
fn reset_password(yes: bool) -> anyhow::Result<()> {
    let config = Config::from_env()?;
    if !yes {
        out_prompt(format_args!(
            "Clear the dashboard password in {}, turn requireLogin off and revoke all sessions? [y/N] ",
            config.data_dir.display()
        ))?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            out_line(format_args!("aborted"))?;
            return Ok(());
        }
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let summary = router_server::auth::cli_reset_password(&config.data_dir, now_ms)
        .map_err(anyhow::Error::msg)?;
    out_line(format_args!("{summary}"))?;
    Ok(())
}

/// `doctor`: resolved config, lanes and fingerprint check.
fn doctor() -> anyhow::Result<()> {
    let config = Config::from_env()?;
    out_line(format_args!("9router-rs {}", env!("CARGO_PKG_VERSION")))?;
    out_line(format_args!("bind:     {}", config.bind))?;
    out_line(format_args!(
        "{}",
        router_server::auth::bind_doctor_line(&config.data_dir, config.bind)
    ))?;
    out_line(format_args!(
        "{}",
        router_server::auth::doctor_line(
            &config.data_dir,
            &config.vault,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
        )
    ))?;
    out_line(format_args!("data dir: {}", config.data_dir.display()))?;
    out_line(format_args!(
        "{}",
        router_core::config::env::doctor_line(&config.data_dir)
    ))?;
    out_line(format_args!(
        "{}",
        router_server::activity::doctor_line(&config.data_dir)
    ))?;
    out_line(format_args!(
        "{}",
        router_server::sync::catalog::doctor_line(&config.data_dir)
    ))?;
    out_line(format_args!(
        "{}",
        router_server::sync::models::doctor_line(
            &config.data_dir,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
        )
    ))?;
    out_line(format_args!(
        "{}",
        router_server::keys::doctor_line(&config.data_dir)
    ))?;
    out_line(format_args!(
        "{}",
        router_server::guardrails::doctor_line(&config.data_dir)
    ))?;
    out_line(format_args!(
        "{}",
        router_server::providers::doctor_line(&config.data_dir)
    ))?;
    print_stored_config(&config)?;
    for provider in router_providers::descriptors() {
        out_line(format_args!(
            "provider: {} ({}) -> {}",
            provider.id.as_str(),
            provider.name,
            provider.base_url
        ))?;
    }
    // Building the client validates the Bun fingerprint config
    // against BoringSSL without touching the network.
    router_providers::fingerprint::bun_client()?;
    out_line(format_args!(
        "fingerprint client: ok (Bun ClientHello, JA4 t13d1713h1)"
    ))?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) if error.downcast_ref::<BrokenPipeExit>().is_some() => ExitCode::SUCCESS,
        Err(error) => {
            // Same shape the `Termination` impl for
            // `Result<_, anyhow::Error>` printed, but a
            // closed stderr must not panic either.
            let _ = writeln!(io::stderr().lock(), "Error: {error:?}");
            ExitCode::FAILURE
        }
    }
}

/// Bounded async log writer (Harry: log spam must not
/// stall requests): formatted lines queue to one writer
/// thread over a 1024-line channel; a full queue drops
/// the line (counted) instead of blocking the caller.
struct LogWriter {
    tx: std::sync::mpsc::SyncSender<Vec<u8>>,
    dropped: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl io::Write for LogWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.tx.try_send(data.to_vec()).is_err() {
            self.dropped
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for LogWriter {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

#[derive(Clone)]
struct LogMakeWriter {
    tx: std::sync::mpsc::SyncSender<Vec<u8>>,
    dropped: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogMakeWriter {
    type Writer = LogWriter;
    fn make_writer(&'a self) -> Self::Writer {
        LogWriter {
            tx: self.tx.clone(),
            dropped: self.dropped.clone(),
        }
    }
}

/// Log filter: env or `info`, with `quinn_udp`
/// pinned to error unless the operator named it.
/// Harry device 2026-12-30: every Warp H3 attempt
/// spammed INFO "sendmsg failed (os error 5); halting
/// segmentation offload" + WARN per endpoint; the
/// sample-failure warn already carries the outcome.
fn log_filter(env: Option<String>) -> String {
    let base = env.filter(|value| !value.trim().is_empty());
    match base {
        Some(value) if value.contains("quinn_udp") => value,
        Some(value) => format!("{value},quinn_udp=error"),
        None => "info,quinn_udp=error".into(),
    }
}

fn init_logging() -> std::thread::JoinHandle<()> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(1024);
    let handle = std::thread::spawn(move || {
        while let Ok(line) = rx.recv() {
            // Lock per line: holding stderr across recv
            // deadlocks direct stderr writers (env notice).
            let _ = io::stderr().lock().write_all(&line);
        }
    });
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_new(log_filter(std::env::var("RUST_LOG").ok()))
                .unwrap_or_else(|_| "info,quinn_udp=error".into()),
        )
        .with_writer(LogMakeWriter {
            tx,
            dropped: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
        .init();
    handle
}

fn run() -> anyhow::Result<()> {
    let _log_thread = init_logging();

    match Cli::parse().command {
        Command::Serve { port } => {
            let mut config = Config::from_env_launch()?;
            if let Some(port) = port {
                config.bind.set_port(port);
                config.port_flag = true;
            }
            router_server::serve(&config)?;
        }
        Command::Start { port, bg } => {
            let mut config = Config::from_env_launch()?;
            if let Some(port) = port {
                config.bind.set_port(port);
                config.port_flag = true;
            }
            if bg {
                start_bg(&config)?;
            } else {
                router_server::serve(&config)?;
            }
        }
        Command::Stop => stop(&Config::from_env()?)?,
        Command::Status => {
            let config = Config::from_env()?;
            match read_pid(&config) {
                Some((pid, port)) if pid_alive(pid) => {
                    let mut bind = config.bind;
                    if let Some(port) = port {
                        bind.set_port(port);
                    }
                    out_line(format_args!(
                        "9router-rs running (pid {pid}, http://{bind})"
                    ))?;
                }
                _ => out_line(format_args!("9router-rs not running"))?,
            }
        }
        Command::Doctor => doctor()?,
        Command::Auth {
            command: AuthCommand::ResetPassword { yes },
        } => reset_password(yes)?,
        Command::Warp { command } => warp_cli::run(&command)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingWriter(io::ErrorKind);

    impl io::Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(self.0))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn broken_pipe_maps_to_clean_exit_marker() {
        let error = write_line(
            &mut FailingWriter(io::ErrorKind::BrokenPipe),
            format_args!("doctor line"),
        )
        .unwrap_err();
        assert!(error.downcast_ref::<BrokenPipeExit>().is_some());
    }

    #[test]
    fn other_io_errors_stay_errors() {
        let error = write_line(
            &mut FailingWriter(io::ErrorKind::StorageFull),
            format_args!("doctor line"),
        )
        .unwrap_err();
        assert!(error.downcast_ref::<BrokenPipeExit>().is_none());
        assert_eq!(
            error.downcast_ref::<io::Error>().map(io::Error::kind),
            Some(io::ErrorKind::StorageFull)
        );
    }

    #[test]
    fn log_filter_suppresses_quinn_udp_spam() {
        assert_eq!(log_filter(None), "info,quinn_udp=error");
        assert_eq!(log_filter(Some("debug".into())), "debug,quinn_udp=error");
        // Operator naming the target wins.
        assert_eq!(
            log_filter(Some("info,quinn_udp=trace".into())),
            "info,quinn_udp=trace"
        );
    }

    #[test]
    fn write_line_appends_newline() {
        let mut buf = Vec::new();
        write_line(&mut buf, format_args!("9router-rs {}", "0.1.0")).unwrap();
        assert_eq!(buf, b"9router-rs 0.1.0\n");
    }
}
