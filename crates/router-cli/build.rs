fn main() {
    // Build identity: device probe once ran an old binary
    // believing it was the new artifact (static 0.1.0
    // version, old stop error). Embed the source commit
    // so --version/doctor/start prove which build runs.
    let sha = std::env::var("ROUTER_BUILD_SHA")
        .or_else(|_| std::env::var("GITHUB_SHA"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::process::Command::new("git")
                .args(["rev-parse", "--short=12", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=ROUTER_BUILD_SHA={sha}");
    println!("cargo:rerun-if-env-changed=ROUTER_BUILD_SHA");
    println!("cargo:rerun-if-env-changed=GITHUB_SHA");
    println!("cargo:rerun-if-changed=../../.git/HEAD");
}
