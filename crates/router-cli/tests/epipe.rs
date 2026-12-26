//! Regression: `doctor | head -1` panicked with
//! "failed printing to stdout: Broken pipe" (SIGABRT on
//! device). A closed stdout pipe is a clean exit 0.

#![cfg(unix)]

use std::os::fd::OwnedFd;
use std::process::{Command, Stdio};

#[test]
fn doctor_with_closed_stdout_pipe_exits_clean() {
    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    let data_dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("9router-rs-epipe-{}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_9router-rs"))
        .arg("doctor")
        .env("ROUTER_DATA_DIR", &data_dir)
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .stderr(Stdio::piped())
        .output()
        .expect("spawn doctor");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "doctor on broken pipe: status {:?}, stderr: {stderr}",
        output.status
    );
    assert!(
        !stderr.contains("panicked") && !stderr.contains("Broken pipe"),
        "no panic text expected, stderr: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[test]
fn status_with_closed_stdout_pipe_exits_clean() {
    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    let data_dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("9router-rs-epipe-{}", std::process::id()));
    let output = Command::new(env!("CARGO_BIN_EXE_9router-rs"))
        .arg("status")
        .env("ROUTER_DATA_DIR", &data_dir)
        .stdout(Stdio::from(OwnedFd::from(writer)))
        .stderr(Stdio::piped())
        .output()
        .expect("spawn status");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "status on broken pipe: status {:?}, stderr: {stderr}",
        output.status
    );
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
    let _ = std::fs::remove_dir_all(&data_dir);
}
