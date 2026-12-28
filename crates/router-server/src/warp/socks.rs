//! Minimal SOCKS5 loopback front (W2 supervisor).
//! Domain targets are handed to the caller, which resolves
//! them via `DoH` through the tunnel on demand (cached);
//! the host resolver is never consulted, so a resolution
//! failure fails closed instead of leaking DNS.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail, ensure};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

pub type DnsCache = Arc<Mutex<HashMap<String, IpAddr>>>;

/// One SOCKS5 CONNECT target as sent by the client.
pub enum Target {
    Ip(IpAddr),
    Domain(String),
}

/// Parse the greeting + CONNECT request (no reply yet, so
/// the caller can resolve/fail before answering success).
pub async fn read_request(tcp: &mut TcpStream) -> anyhow::Result<(Target, u16)> {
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
    let target = match head[3] {
        1 => {
            let mut octets = [0u8; 4];
            tcp.read_exact(&mut octets).await?;
            Target::Ip(Ipv4Addr::from(octets).into())
        }
        4 => {
            let mut octets = [0u8; 16];
            tcp.read_exact(&mut octets).await?;
            Target::Ip(Ipv6Addr::from(octets).into())
        }
        3 => {
            let mut len = [0u8; 1];
            tcp.read_exact(&mut len).await?;
            let mut name = vec![0u8; usize::from(len[0])];
            tcp.read_exact(&mut name).await?;
            Target::Domain(String::from_utf8(name).context("SOCKS domain not UTF-8")?)
        }
        other => bail!("unsupported SOCKS address type {other}"),
    };
    let mut port = [0u8; 2];
    tcp.read_exact(&mut port).await?;
    let port = u16::from_be_bytes(port);
    ensure!(port != 0, "SOCKS target port zero");
    Ok((target, port))
}

/// Answer CONNECT success; caller pumps the stream.
pub async fn reply_ok(tcp: &mut TcpStream) -> anyhow::Result<()> {
    tcp.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).await?;
    Ok(())
}

/// Answer CONNECT failure (host unreachable), fail-closed.
pub async fn reply_fail(tcp: &mut TcpStream) {
    let _ = tcp.write_all(&[5, 4, 0, 1, 0, 0, 0, 0, 0, 0]).await;
}
