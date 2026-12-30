//! Warp MASQUE endpoint candidates: the enrolled
//! credential endpoint only (references reconnect
//! the enrolled endpoint; no anycast wider scan).
//! Split from `build.rs` (file-size bound).

use std::net::{IpAddr, SocketAddr};

use anyhow::Context;
use router_core::config_store::WarpConfig;

use super::register;

pub(super) fn endpoint_candidates(
    config: &WarpConfig,
    credentials: &register::Credentials,
    _index: usize,
) -> anyhow::Result<Vec<SocketAddr>> {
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
        return Ok(vec![parsed]);
    }
    Ok(credentials.endpoint_candidates())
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
