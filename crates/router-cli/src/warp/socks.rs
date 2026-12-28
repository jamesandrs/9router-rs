//! Minimal SOCKS5 loopback front for the W0 spike.
//! Domain targets resolve only from the spike's `DoH` cache
//! (populated through the tunnel); unknown domains fail
//! closed instead of leaking to the host resolver. The W2
//! supervisor replaces the cache with `DoH`-through-session
//! resolution on demand.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail, ensure};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

pub type DnsCache = Arc<Mutex<HashMap<String, IpAddr>>>;

/// Parse one SOCKS5 CONNECT request; reply success and
/// return the resolved target. Caller pumps the stream.
pub async fn accept_connect(
    tcp: &mut TcpStream,
    cache: &DnsCache,
) -> anyhow::Result<(SocketAddr, Option<String>)> {
    let mut greeting = [0u8; 2];
    tcp.read_exact(&mut greeting).await?;
    ensure!(greeting[0] == 5, "not SOCKS5");
    let mut methods = vec![0u8; usize::from(greeting[1])];
    tcp.read_exact(&mut methods).await?;
    ensure!(methods.contains(&0), "SOCKS5 no-auth not offered");
    tcp.write_all(&[5, 0]).await?;

    let mut head = [0u8; 4];
    tcp.read_exact(&mut head).await?;
    ensure!(head[0] == 5 && head[1] == 1, "only SOCKS5 CONNECT");
    let mut host: Option<String> = None;
    let ip: IpAddr = match head[3] {
        1 => {
            let mut octets = [0u8; 4];
            tcp.read_exact(&mut octets).await?;
            Ipv4Addr::from(octets).into()
        }
        4 => {
            let mut octets = [0u8; 16];
            tcp.read_exact(&mut octets).await?;
            Ipv6Addr::from(octets).into()
        }
        3 => {
            let mut len = [0u8; 1];
            tcp.read_exact(&mut len).await?;
            let mut name = vec![0u8; usize::from(len[0])];
            tcp.read_exact(&mut name).await?;
            let name = String::from_utf8(name).context("SOCKS domain not UTF-8")?;
            host = Some(name.clone());
            let resolved = cache
                .lock()
                .map_err(|_| anyhow::anyhow!("DNS cache poisoned"))?
                .get(&name)
                .copied();
            let Some(ip) = resolved else {
                // Fail closed: no host-resolver fallback.
                tcp.write_all(&[5, 4, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                bail!("domain {name} not in DoH cache (fail-closed)");
            };
            ip
        }
        other => bail!("unsupported SOCKS address type {other}"),
    };
    let mut port = [0u8; 2];
    tcp.read_exact(&mut port).await?;
    let addr = SocketAddr::new(ip, u16::from_be_bytes(port));
    ensure!(addr.port() != 0, "SOCKS target port zero");
    tcp.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).await?;
    Ok((addr, host))
}
