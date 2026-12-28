//! MASQUE L4 session: one QUIC/H3 connection (quinn+h3),
//! CONNECT streams to TCP targets. W0 spike drives one
//! stream at a time (sequential SOCKS); the W2 supervisor
//! needs concurrent streams + pre-warmed spare sessions.
//! Own port of the MIT usque-rs L4 shape (see NOTICE).

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use bytes::Buf as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use super::tls::TlsMaterial;

pub const L4_SNI: &str = "consumer-masque-proxy.cloudflareclient.com";

type SendRequest = h3::client::SendRequest<h3_quinn::OpenStreams, bytes::Bytes>;

pub struct Session {
    // Held for the session lifetime; dropping the endpoint
    // or connection would tear down every CONNECT stream.
    _endpoint: quinn::Endpoint,
    _connection: quinn::Connection,
    send_request: SendRequest,
    pub handshake: Duration,
}

impl Session {
    pub async fn connect(tls: &TlsMaterial, peer: SocketAddr) -> anyhow::Result<Self> {
        tokio::time::timeout(Duration::from_secs(15), Self::establish(tls, peer))
            .await
            .context("QUIC handshake timed out")?
    }

    async fn establish(tls: &TlsMaterial, peer: SocketAddr) -> anyhow::Result<Self> {
        let started = Instant::now();
        let bind: SocketAddr = if peer.is_ipv6() {
            "[::]:0".parse()?
        } else {
            "0.0.0.0:0".parse()?
        };
        let mut endpoint = quinn::Endpoint::client(bind)?;
        endpoint.set_default_client_config(tls.quic_client_config()?);
        let connection = endpoint
            .connect(peer, L4_SNI)
            .context("QUIC connect setup failed")?
            .await
            .context("QUIC handshake failed")?;
        let h3_connection = h3_quinn::Connection::new(connection.clone());
        let (mut driver, send_request) = h3::client::new(h3_connection)
            .await
            .context("HTTP/3 setup failed")?;
        tokio::spawn(async move {
            let _ = std::future::poll_fn(|cx| driver.poll_close(cx)).await;
        });
        Ok(Self {
            _endpoint: endpoint,
            _connection: connection,
            send_request,
            handshake: started.elapsed(),
        })
    }

    /// Pump one TCP connection through a CONNECT stream
    /// until either side closes. Concurrent: each pump clones the H3 request handle.
    ///
    /// Authority is always the resolved IP:port, never
    /// the hostname: Cloudflare MASQUE L4 resets CONNECT
    /// streams whose `:authority` is a DNS name (device
    /// evidence 2026-12-28: `DoH` CONNECT to 1.1.1.1 worked,
    /// trace/Zen hostname CONNECT reset by peer on every
    /// endpoint). DNS already resolved via `DoH` in the
    /// SOCKS front; TLS SNI stays end-to-end in the pump.
    pub async fn pump(
        &self,
        addr: SocketAddr,
        _host: Option<&str>,
        tcp: &mut TcpStream,
    ) -> anyhow::Result<()> {
        let authority = connect_authority(addr);
        let request = http::Request::connect(authority.clone())
            .version(http::Version::HTTP_3)
            .body(())
            .context("CONNECT request build failed")?;
        let mut stream = self
            .send_request
            .clone()
            .send_request(request)
            .await
            .with_context(|| format!("CONNECT submit failed authority={authority}"))?;
        let response = tokio::time::timeout(Duration::from_secs(15), stream.recv_response())
            .await
            .context("CONNECT timed out")?
            .with_context(|| format!("CONNECT response failed authority={authority}"))?;
        ensure!(
            response.status().is_success(),
            "CONNECT rejected with HTTP {} authority={authority}",
            response.status()
        );
        let (mut send, mut recv) = stream.split();
        let mut buf = vec![0u8; 16_384];
        let mut tcp_open = true;
        loop {
            tokio::select! {
                chunk = recv.recv_data() => {
                    match chunk.context("CONNECT recv failed")? {
                        Some(mut data) => {
                            let bytes = data.copy_to_bytes(data.remaining());
                            tcp.write_all(&bytes).await?;
                        }
                        None => break,
                    }
                }
                read = tcp.read(&mut buf), if tcp_open => {
                    match read? {
                        0 => {
                            tcp_open = false;
                            send.finish().await.context("CONNECT finish failed")?;
                        }
                        len => {
                            send.send_data(bytes::Bytes::copy_from_slice(&buf[..len]))
                                .await
                                .context("CONNECT send failed")?;
                        }
                    }
                }
            }
        }
        let _ = tcp.shutdown().await;
        Ok(())
    }
}

/// MASQUE L4 CONNECT authority: resolved IP:port only.
fn connect_authority(addr: SocketAddr) -> String {
    addr.to_string()
}

#[cfg(test)]
mod tests {
    use super::connect_authority;

    #[test]
    fn authority_is_ip_port_never_hostname() {
        assert_eq!(
            connect_authority("104.16.0.1:443".parse().unwrap()),
            "104.16.0.1:443"
        );
        assert_eq!(
            connect_authority("[2606:4700::1]:443".parse().unwrap()),
            "[2606:4700::1]:443"
        );
    }
}
