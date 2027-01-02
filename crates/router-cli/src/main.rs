//! `9router-rs` binary: serve the router, or check the install.

use std::fmt;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

mod connect;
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
#[command(name = "9router-rs", version = concat!(env!("CARGO_PKG_VERSION"), " (", env!("ROUTER_BUILD_SHA"), ")"), about = "9Router, rewritten in Rust")]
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
    /// Write/merge a client's config to point at this gateway
    /// (connect --<tool>, e.g. --claude-code --haiku <id>).
    Connect {
        /// Tool flag and options, e.g. `--claude-code --haiku <id>`.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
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

/// Console log bound: the daemon appends forever, so on
/// each background start a log past this size is trimmed
/// to its newest tail (the console view only ever tails
/// the last 512KiB). Foreground `serve` writes to the
/// terminal, not this file.
const LOG_MAX_BYTES: u64 = 8 * 1024 * 1024;
const LOG_KEEP_BYTES: u64 = 1024 * 1024;

fn trim_log_file(path: &std::path::Path) {
    use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
    let Ok(metadata) = std::fs::metadata(path) else {
        return;
    };
    if metadata.len() <= LOG_MAX_BYTES {
        return;
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
    else {
        return;
    };
    if file
        .seek(SeekFrom::Start(metadata.len() - LOG_KEEP_BYTES))
        .is_err()
    {
        return;
    }
    let mut tail = Vec::new();
    if file.read_to_end(&mut tail).is_err() {
        return;
    }
    // Start at a line boundary so the tail never opens
    // mid-line.
    if let Some(newline) = tail.iter().position(|byte| *byte == b'\n') {
        tail.drain(..=newline);
    }
    if file.seek(SeekFrom::Start(0)).is_ok() && file.write_all(&tail).is_ok() {
        let _ = file.set_len(u64::try_from(tail.len()).unwrap_or(0));
    }
}

/// Pid file holds `pid port` (older files: bare pid).
/// Pids `0`/`1`/self are never valid targets: `kill 0`
/// signals the whole process group and `1` is init, so
/// a planted/corrupt pid file must not reach `kill`.
fn parse_pid_file(raw: &str) -> Option<(u32, Option<u16>)> {
    let mut parts = raw.split_whitespace();
    let pid: u32 = parts.next()?.parse().ok()?;
    if pid <= 1 || pid == std::process::id() {
        return None;
    }
    let port = parts
        .next()
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p != 0);
    Some((pid, port))
}

fn read_pid(config: &Config) -> Option<(u32, Option<u16>)> {
    parse_pid_file(&std::fs::read_to_string(pid_file(config)).ok()?)
}

fn pid_alive(pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Pure cmdline identity: our binary name plus a
/// serve/start subcommand (what `start --bg` spawns).
fn cmdline_is_ours(args: &[String], exe_name: &str) -> bool {
    let Some(first) = args.first() else {
        return false;
    };
    let base = first.rsplit('/').next().unwrap_or(first);
    (base == exe_name || base == "9router-rs")
        && args[1..].iter().any(|arg| arg == "serve" || arg == "start")
}

fn health_body_ok(text: &str) -> bool {
    text.contains(" 200")
        && (text.contains("\"status\":\"ok\"") || text.contains("\"status\": \"ok\""))
}

/// `GET /health` on the pid file's port (loopback probe
/// unless a concrete bind ip is configured).
fn health_ok(config: &Config, port: Option<u16>) -> bool {
    use std::io::{Read as _, Write as _};
    let mut addr = config.bind;
    if let Some(port) = port {
        addr.set_port(port);
    }
    if addr.ip().is_unspecified() {
        addr.set_ip(std::net::IpAddr::from([127, 0, 0, 1]));
    }
    let Ok(mut stream) =
        std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(500))
    else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
    if stream
        .write_all(b"GET /health HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 2048];
    let read = stream.read(&mut buf).unwrap_or(0);
    health_body_ok(&String::from_utf8_lossy(&buf[..read]))
}

/// Identity check before any signal: a reused pid must
/// never receive our SIGTERM. `/proc` exe/cmdline is
/// definitive when readable (a mismatch means the pid
/// is someone else's, even if a router answers health
/// on the port); where `/proc` is unavailable the
/// health endpoint on the recorded port decides.
fn pid_is_ours(config: &Config, pid: u32, port: Option<u16>) -> bool {
    if pid <= 1 || pid == std::process::id() || !pid_alive(pid) {
        return false;
    }
    let exe_name = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "9router-rs".to_string());
    let mut exe_matches = false;
    if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
        let base = exe.file_name().map_or_else(String::new, |n| {
            n.to_string_lossy()
                .trim_end_matches(" (deleted)")
                .to_string()
        });
        if base != exe_name && base != "9router-rs" {
            return false;
        }
        exe_matches = true;
    }
    if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        let args: Vec<String> = cmdline
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect();
        if !args.is_empty() {
            // Also keeps a planted pid of our own
            // `doctor`/`stop` invocation from signaling.
            return cmdline_is_ours(&args, &exe_name);
        }
    }
    exe_matches || health_ok(config, port)
}

/// Why a spawned daemon never became ready.
#[derive(Debug)]
enum ReadyError {
    Exited(std::process::ExitStatus),
    Timeout,
}

/// Wait until `probe` (health) answers while the child is
/// alive. Timeout/exit are errors: `start --bg` must never
/// claim started for a daemon that is not answering yet
/// (device 2027-01-01: claim printed, browser refused).
fn await_health(
    child: &mut std::process::Child,
    mut probe: impl FnMut() -> bool,
    timeout: std::time::Duration,
    poll: std::time::Duration,
) -> Result<(), ReadyError> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(ReadyError::Exited(status));
        }
        if probe() {
            // Health answered; confirm it is our child, not
            // an older server it is about to lose bind to.
            std::thread::sleep(poll);
            if let Ok(Some(status)) = child.try_wait() {
                return Err(ReadyError::Exited(status));
            }
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(ReadyError::Timeout);
        }
        std::thread::sleep(poll);
    }
}

/// Newest `lines` of the daemon log for failure reports,
/// bounded so a huge log never floods the terminal.
fn log_tail(path: &std::path::Path, lines: usize) -> String {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map_or(0, |meta| meta.len());
    let start = len.saturating_sub(16 * 1024);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut body = String::new();
    if file.read_to_string(&mut body).is_err() {
        return String::new();
    }
    let kept: Vec<&str> = body.lines().rev().take(lines).collect();
    kept.into_iter().rev().collect::<Vec<_>>().join("\n")
}

fn start_bg(config: &Config) -> anyhow::Result<()> {
    // Fail fast on the bind matrix; the child `serve`
    // re-evaluates it from the stores (no stale verdict
    // rides the env handoff).
    router_server::auth::bind_verdict(&config.data_dir, config.bind.ip())
        .map_err(anyhow::Error::msg)?;
    if let Some((pid, port)) = read_pid(config)
        && pid_is_ours(config, pid, port)
    {
        out_line(format_args!("9router-rs already running (pid {pid})"))?;
        return Ok(());
    }
    std::fs::create_dir_all(&config.data_dir)?;
    trim_log_file(&log_file(config));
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
    // Claim started only once /health answers from our
    // child. Slow-device boot (catalog/activity load) can
    // take tens of seconds; the old 5s TCP probe broke out
    // at the deadline and claimed success anyway, sending
    // the browser to a port nothing bound yet.
    let ready = await_health(
        &mut child,
        || health_ok(config, Some(config.bind.port())),
        std::time::Duration::from_secs(60),
        std::time::Duration::from_millis(200),
    );
    if let Err(error) = ready {
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(pid_file(config));
        let tail = log_tail(&log_file(config), 20);
        match error {
            ReadyError::Exited(status) => anyhow::bail!(
                "9router-rs exited before becoming ready ({status}); is {} already in use? log {}:\n{tail}",
                config.bind,
                log_file(config).display()
            ),
            ReadyError::Timeout => anyhow::bail!(
                "9router-rs did not answer /health within 60s (pid {pid} killed); log {}:\n{tail}",
                log_file(config).display()
            ),
        }
    }
    out_line(format_args!(
        "9router-rs {} started in background (pid {pid}, http://{}, log {})",
        env!("ROUTER_BUILD_SHA"),
        config.bind,
        log_file(config).display()
    ))?;
    Ok(())
}

fn stop(config: &Config) -> anyhow::Result<()> {
    let Ok(raw) = std::fs::read_to_string(pid_file(config)) else {
        out_line(format_args!("9router-rs is not running (no pid file)"))?;
        return Ok(());
    };
    let Some((pid, port)) = parse_pid_file(&raw) else {
        anyhow::bail!(
            "refusing to signal: pid file {} is invalid ({:?}); remove it manually if no router is running",
            pid_file(config).display(),
            raw.trim()
        );
    };
    if !pid_alive(pid) {
        out_line(format_args!("9router-rs is not running (stale pid {pid})"))?;
        let _ = std::fs::remove_file(pid_file(config));
        return Ok(());
    }
    // Reused/foreign pid: never signal it. The pid file
    // is stale either way, so clear it and report.
    if !pid_is_ours(config, pid, port) {
        let _ = std::fs::remove_file(pid_file(config));
        anyhow::bail!(
            "refusing to signal pid {pid}: not a 9router-rs process (stale/reused pid file removed)"
        );
    }
    // Bounded graceful-then-force: SIGTERM, 3s grace
    // (actix shutdown_timeout is 2s), identity
    // re-verified, then SIGKILL + 3s. A wedged worker
    // (Warp build/lock) ignored TERM on device and
    // stop bailed to a manual kill -9; stop itself
    // must finish the job, never signaling a reused
    // pid (identity is re-checked before KILL).
    let outcome = stop_escalate(
        || pid_is_ours(config, pid, port),
        |signal| {
            let status = std::process::Command::new("kill")
                .args([signal, &pid.to_string()])
                .status()?;
            anyhow::ensure!(status.success(), "failed to signal pid {pid}");
            Ok(())
        },
        std::time::Duration::from_secs(3),
        std::time::Duration::from_secs(3),
        std::time::Duration::from_millis(100),
    )?;
    match outcome {
        StopOutcome::Graceful => {
            out_line(format_args!("9router-rs stopped (pid {pid})"))?;
        }
        StopOutcome::Forced => {
            out_line(format_args!(
                "9router-rs stopped (pid {pid}, forced after SIGTERM timeout)"
            ))?;
        }
    }
    let _ = std::fs::remove_file(pid_file(config));
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum StopOutcome {
    Graceful,
    Forced,
}

/// SIGTERM, bounded wait, identity re-check, SIGKILL,
/// bounded wait. `ours` is the full identity check
/// (alive + exe/cmdline), so a pid reused during the
/// grace wait is never `KILL`ed. Still ours after `KILL`
/// is the only failure left to surface.
fn stop_escalate(
    mut ours: impl FnMut() -> bool,
    mut signal: impl FnMut(&str) -> anyhow::Result<()>,
    term_wait: std::time::Duration,
    kill_wait: std::time::Duration,
    poll: std::time::Duration,
) -> anyhow::Result<StopOutcome> {
    signal("-TERM")?;
    let polls = |wait: std::time::Duration| {
        u32::try_from(wait.as_millis() / poll.as_millis().max(1)).unwrap_or(u32::MAX)
    };
    for _ in 0..polls(term_wait) {
        if !ours() {
            return Ok(StopOutcome::Graceful);
        }
        std::thread::sleep(poll);
    }
    if !ours() {
        return Ok(StopOutcome::Graceful);
    }
    signal("-KILL")?;
    for _ in 0..polls(kill_wait) {
        if !ours() {
            return Ok(StopOutcome::Forced);
        }
        std::thread::sleep(poll);
    }
    anyhow::ensure!(!ours(), "pid still running after SIGKILL");
    Ok(StopOutcome::Forced)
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
fn print_doctor_sections(config: &Config, content: Option<&Vec<u8>>) -> anyhow::Result<()> {
    let stored = &config.stored;
    // R7 RTK section: catalog counts, disabled names,
    // warnings, stats marker, R8 state (counts only).
    let raw_map: serde_json::Map<String, serde_json::Value> = content
        .map(Vec::as_slice)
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
        router_server::hooks::doctor_line_from_content(content.map(Vec::as_slice))
    ))?;
    out_line(format_args!(
        "{}",
        router_core::config_store::vault_doctor_line(&stored.vault)
    ))?;
    Ok(())
}

fn print_kilo_doctor(stored: &router_core::config_store::StoredConfig) -> anyhow::Result<()> {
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

fn print_stored_config(config: &Config) -> anyhow::Result<Vec<String>> {
    use router_core::config_store;
    let mut problems: Vec<String> = Vec::new();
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
    if config.config_invalid {
        problems.push(format!(
            "config {} is invalid; defaults in effect",
            file.display()
        ));
    }
    let content = match std::fs::read(&file) {
        Ok(bytes) => Some(bytes),
        Err(_) if present => {
            problems.push(format!(
                "config {} exists but cannot be read",
                file.display()
            ));
            None
        }
        Err(_) => None,
    };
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
        ("mrClean", &stored.plugins.mr_clean),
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
    print_doctor_sections(config, content.as_ref())?;
    print_warp_doctor(config)?;
    if stored.vault.malformed.is_some() {
        problems.push("vault master key is malformed".to_string());
    }
    if stored.vault.enabled && stored.vault.plaintext > 0 {
        out_line(format_args!(
            "vault:    {} plaintext slot(s) not migrated (doctor is read-only; serve/start seals)",
            stored.vault.plaintext
        ))?;
    }
    for error in &stored.vault.errors {
        out_line(format_args!("warning:  {error}"))?;
        problems.push(error.clone());
    }
    print_kilo_doctor(stored)?;
    Ok(problems)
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
/// Read-only: config loads without `.env` creation or
/// vault migration, and any ERROR line / invalid config /
/// unopenable sealed slot exits nonzero after printing
/// the full report (corruption is never masked as ok).
fn doctor() -> anyhow::Result<()> {
    let config = Config::from_env_readonly()?;
    let mut lines: Vec<String> = vec![
        format!(
            "9router-rs {} ({})",
            env!("CARGO_PKG_VERSION"),
            env!("ROUTER_BUILD_SHA")
        ),
        format!("bind:     {}", config.bind),
        router_server::auth::bind_doctor_line(&config.data_dir, config.bind),
        router_server::auth::doctor_line(
            &config.data_dir,
            &config.vault,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
        ),
        format!("data dir: {}", config.data_dir.display()),
        router_core::config::env::doctor_line(&config.data_dir),
        router_server::activity::doctor_line(&config.data_dir),
        router_server::sync::catalog::doctor_line(&config.data_dir),
        router_server::sync::models::doctor_line(
            &config.data_dir,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
        ),
        router_server::keys::doctor_line(&config.data_dir),
        router_server::guardrails::doctor_line(&config.data_dir),
        router_server::providers::doctor_line(&config.data_dir),
    ];
    let mut problems: Vec<String> = lines
        .iter()
        .filter(|line| line.contains("ERROR"))
        .cloned()
        .collect();
    for line in &lines {
        out_line(format_args!("{line}"))?;
    }
    lines.clear();
    problems.extend(print_stored_config(&config)?);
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
    if problems.is_empty() {
        Ok(())
    } else {
        anyhow::bail!(
            "doctor found {} problem(s): {}",
            problems.len(),
            problems.join("; ")
        )
    }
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
                Some((pid, port)) if pid_is_ours(&config, pid, port) => {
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
        Command::Connect { args } => connect::run(&connect::parse(&args)?)?,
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
    fn pid_file_rejects_group_init_and_self() {
        assert_eq!(parse_pid_file("0"), None);
        assert_eq!(parse_pid_file("1 20128"), None);
        assert_eq!(parse_pid_file(&std::process::id().to_string()), None);
        assert_eq!(parse_pid_file("junk"), None);
        assert_eq!(parse_pid_file("4242 20128"), Some((4242, Some(20128))));
        assert_eq!(parse_pid_file("4242"), Some((4242, None)));
        assert_eq!(parse_pid_file("4242 0"), Some((4242, None)));
        assert!(!pid_alive(0));
        assert!(!pid_alive(1));
    }

    #[test]
    fn pid_identity_requires_serve_cmdline() {
        let ours = vec!["/x/9router-rs".into(), "serve".into(), "--port".into()];
        assert!(cmdline_is_ours(&ours, "9router-rs"));
        let doctor = vec!["/x/9router-rs".into(), "doctor".into()];
        assert!(!cmdline_is_ours(&doctor, "9router-rs"));
        let foreign = vec!["/usr/bin/sleep".into(), "serve".into()];
        assert!(!cmdline_is_ours(&foreign, "9router-rs"));
        assert!(health_body_ok("HTTP/1.1 200 OK\r\n\r\n{\"status\":\"ok\"}"));
        assert!(!health_body_ok("HTTP/1.1 404 Not Found\r\n\r\n{}"));
    }

    #[test]
    fn trim_log_file_bounds_daemon_log() {
        let dir = std::env::temp_dir().join(format!("9router-log-trim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("9router-rs.log");
        let line = "x".repeat(1023) + "\n";
        std::fs::write(&path, line.repeat(9000)).unwrap();
        trim_log_file(&path);
        let kept = std::fs::read(&path).unwrap();
        assert!(
            u64::try_from(kept.len()).unwrap() <= LOG_KEEP_BYTES,
            "{}",
            kept.len()
        );
        assert!(kept.starts_with(b"x"), "tail starts at a line boundary");
        // Under the cap: untouched.
        std::fs::write(&path, b"small\n").unwrap();
        trim_log_file(&path);
        assert_eq!(std::fs::read(&path).unwrap(), b"small\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn await_health_never_claims_ready_on_timeout_or_exit() {
        // Child alive but health never answers: timeout is
        // an error, never a started claim (device 2027-01-01:
        // bg claimed started, browser got connection refused).
        let mut sleeper = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let result = await_health(
            &mut sleeper,
            || false,
            std::time::Duration::from_millis(300),
            std::time::Duration::from_millis(50),
        );
        assert!(matches!(result, Err(ReadyError::Timeout)), "{result:?}");
        let _ = sleeper.kill();
        let _ = sleeper.wait();
        // Child exits before health: exited error.
        let mut dead = std::process::Command::new("true").spawn().unwrap();
        let result = await_health(
            &mut dead,
            || false,
            std::time::Duration::from_secs(5),
            std::time::Duration::from_millis(10),
        );
        assert!(matches!(result, Err(ReadyError::Exited(_))), "{result:?}");
        // Health answers while child alive: ready.
        let mut sleeper = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let mut probes = 0;
        let result = await_health(
            &mut sleeper,
            || {
                probes += 1;
                probes >= 3
            },
            std::time::Duration::from_secs(5),
            std::time::Duration::from_millis(10),
        );
        assert!(result.is_ok(), "{result:?}");
        let _ = sleeper.kill();
        let _ = sleeper.wait();
    }

    #[test]
    fn log_tail_bounds_and_keeps_newest_lines() {
        let dir = std::env::temp_dir().join(format!("9router-log-tail-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("9router-rs.log");
        let body: String = (0..100).fold(String::new(), |mut acc, i| {
            use std::fmt::Write as _;
            let _ = writeln!(acc, "line {i}");
            acc
        });
        std::fs::write(&path, body).unwrap();
        let tail = log_tail(&path, 5);
        assert!(tail.contains("line 99"), "{tail}");
        assert!(!tail.contains("line 90\n"), "{tail}");
        assert_eq!(log_tail(&dir.join("absent.log"), 5), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_escalates_to_sigkill_when_sigterm_ignored() {
        // Device: SIGTERM, pid still running, manual
        // kill -9 needed. Stop itself must escalate,
        // bounded, re-verifying identity before KILL.
        let mut signals: Vec<String> = Vec::new();
        let mut alive_checks = 0;
        let outcome = stop_escalate(
            || {
                alive_checks += 1;
                // Ours through the TERM wait and the
                // pre-KILL identity re-check, gone after.
                alive_checks <= 4
            },
            |signal| {
                signals.push(signal.to_string());
                Ok(())
            },
            std::time::Duration::from_millis(30),
            std::time::Duration::from_millis(30),
            std::time::Duration::from_millis(10),
        )
        .expect("escalate");
        assert_eq!(signals, ["-TERM".to_string(), "-KILL".to_string()]);
        assert_eq!(outcome, StopOutcome::Forced);
        // Graceful: dies on TERM, no KILL.
        let mut signals: Vec<String> = Vec::new();
        let outcome = stop_escalate(
            || false,
            |signal| {
                signals.push(signal.to_string());
                Ok(())
            },
            std::time::Duration::from_millis(30),
            std::time::Duration::from_millis(30),
            std::time::Duration::from_millis(10),
        )
        .expect("graceful");
        assert_eq!(signals, ["-TERM".to_string()]);
        assert_eq!(outcome, StopOutcome::Graceful);
        // Identity lost during TERM wait (pid reused):
        // never KILL a foreign process.
        let mut signals: Vec<String> = Vec::new();
        let mut checks = 0;
        let outcome = stop_escalate(
            || {
                checks += 1;
                checks <= 2
            },
            |signal| {
                signals.push(signal.to_string());
                Ok(())
            },
            std::time::Duration::from_millis(30),
            std::time::Duration::from_millis(30),
            std::time::Duration::from_millis(10),
        )
        .expect("reused");
        assert_eq!(signals, ["-TERM".to_string()]);
        assert_eq!(outcome, StopOutcome::Graceful);
    }

    #[test]
    fn write_line_appends_newline() {
        let mut buf = Vec::new();
        write_line(&mut buf, format_args!("9router-rs {}", "0.1.0")).unwrap();
        assert_eq!(buf, b"9router-rs 0.1.0\n");
    }
}
