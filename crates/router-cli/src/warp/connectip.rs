//! CONNECT-IP over HTTP/2 fallback (UDP-blocked path).
//!
//! L4 CONNECT is HTTP/3-only at Cloudflare; when UDP/443
//! is blocked (sandbox, carrier), the lean fallback is
//! CONNECT-IP capsules over H2 with a userspace smoltcp
//! stack. Sequential one-stream spike driver; W2 owns
//! concurrency. Own port of the MIT usque-rs shape.

use std::collections::VecDeque;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};

use anyhow::{Context, ensure};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::socket::tcp::{Socket as TcpSocket, SocketBuffer, State as TcpState};
use smoltcp::time::Instant as SmolInstant;
use smoltcp::wire::{HardwareAddress, IpAddress, IpCidr};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;

use super::register::Credentials;
use super::tls::TlsMaterial;

pub const IP_SNI: &str = "consumer-masque.cloudflareclient.com";
pub const DEFAULT_H2_ENDPOINT: &str = "162.159.198.2:443";
const MTU: usize = 1280;

struct Link<'a> {
    outbound: &'a mut VecDeque<Vec<u8>>,
    inbound: Option<&'a [u8]>,
}

struct Receive<'a>(&'a [u8]);
struct Send<'a>(&'a mut VecDeque<Vec<u8>>);

impl RxToken for Receive<'_> {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(self.0)
    }
}

impl TxToken for Send<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut packet = vec![0u8; len];
        let result = f(&mut packet);
        if self.0.len() < 64 {
            self.0.push_back(packet);
        }
        result
    }
}

impl Device for Link<'_> {
    type RxToken<'a>
        = Receive<'a>
    where
        Self: 'a;
    type TxToken<'a>
        = Send<'a>
    where
        Self: 'a;

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = MTU;
        caps
    }

    fn receive(&mut self, _now: SmolInstant) -> Option<(Receive<'_>, Send<'_>)> {
        Some((Receive(self.inbound.take()?), Send(self.outbound)))
    }

    fn transmit(&mut self, _now: SmolInstant) -> Option<Send<'_>> {
        (self.outbound.len() < 64).then_some(Send(self.outbound))
    }
}

/// Capsule encode: DATAGRAM type 0, length, raw IP packet.
fn capsule_encode(packet: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(packet.len() + 4);
    out.push(0);
    encode_varint(&mut out, packet.len() as u64);
    out.extend_from_slice(packet);
    out
}

fn encode_varint(out: &mut Vec<u8>, value: u64) {
    if value < 64 {
        out.push(u8::try_from(value).unwrap_or(0));
    } else if value < 16_384 {
        out.extend_from_slice(&(u16::try_from(value).unwrap_or(0) | 0x4000).to_be_bytes());
    } else {
        out.extend_from_slice(&(u32::try_from(value).unwrap_or(0) | 0x8000_0000).to_be_bytes());
    }
}

fn decode_varint(data: &[u8]) -> Option<(u64, usize)> {
    let first = *data.first()?;
    let (len, mask) = match first >> 6 {
        0 => (1, 0x3f),
        1 => (2, 0x3fff),
        2 => (4, 0x3fff_ffff),
        _ => (8, u64::MAX >> 2),
    };
    if data.len() < len {
        return None;
    }
    let mut value = u64::from(first & 0x3f);
    for byte in &data[1..len] {
        value = (value << 8) | u64::from(*byte);
    }
    Some((value & mask, len))
}

#[derive(Default)]
struct CapsuleDecoder {
    data: Vec<u8>,
    skip: usize,
}

impl CapsuleDecoder {
    fn feed(&mut self, chunk: &[u8]) {
        self.data.extend_from_slice(chunk);
    }

    fn next_packet(&mut self) -> anyhow::Result<Option<Vec<u8>>> {
        loop {
            let skipped = self.skip.min(self.data.len());
            self.data.drain(..skipped);
            self.skip -= skipped;
            let Some((kind, kind_len)) = decode_varint(&self.data) else {
                return Ok(None);
            };
            let Some((len, len_len)) = decode_varint(&self.data[kind_len..]) else {
                return Ok(None);
            };
            let header = kind_len + len_len;
            ensure!(len <= 65_535, "oversized capsule {kind} len {len}");
            let len = usize::try_from(len).unwrap_or(usize::MAX);
            if kind != 0 {
                self.data.drain(..header);
                self.skip = len;
            } else if self.data.len() < header + len {
                return Ok(None);
            } else {
                self.data.drain(..header);
                return Ok(Some(self.data.drain(..len).collect()));
            }
        }
    }
}

pub struct IpSession {
    send: h2::client::SendRequest<bytes::Bytes>,
    iface: Interface,
    sockets: SocketSet<'static>,
    outbound: VecDeque<Vec<u8>>,
    origin: Instant,
    pub handshake: Duration,
}

impl IpSession {
    pub async fn connect(
        tls: &TlsMaterial,
        credentials: &Credentials,
        endpoint: SocketAddr,
    ) -> anyhow::Result<Self> {
        let started = Instant::now();
        let stream = tokio::time::timeout(Duration::from_secs(8), tls.connect_h2(endpoint, IP_SNI))
            .await
            .context("CONNECT-IP TLS handshake timed out")??;
        let (requester, connection) = h2::client::Builder::new()
            .enable_push(false)
            .initial_connection_window_size(4 << 20)
            .initial_window_size(256 << 10)
            .handshake(stream)
            .await?;
        tokio::spawn(async move {
            let _ = connection.await;
        });

        let addr4: Ipv4Addr = credentials
            .interface_v4
            .parse()
            .context("invalid interface_v4")?;
        let addr6: Ipv6Addr = credentials
            .interface_v6
            .parse()
            .context("invalid interface_v6")?;
        let mut seed = [0u8; 8];
        btls::rand::rand_bytes(&mut seed)?;
        let mut config = Config::new(HardwareAddress::Ip);
        config.random_seed = u64::from_be_bytes(seed);
        let mut outbound = VecDeque::new();
        let mut iface = Interface::new(
            config,
            &mut Link {
                outbound: &mut outbound,
                inbound: None,
            },
            SmolInstant::from_millis(0),
        );
        iface.update_ip_addrs(|addresses| {
            let _ = addresses.push(IpCidr::new(IpAddress::Ipv4(addr4), 32));
            let _ = addresses.push(IpCidr::new(IpAddress::Ipv6(addr6), 128));
        });
        let _ = iface.routes_mut().add_default_ipv4_route(addr4);
        let _ = iface.routes_mut().add_default_ipv6_route(addr6);
        Ok(Self {
            send: requester,
            iface,
            sockets: SocketSet::new(Vec::new()),
            outbound,
            origin: Instant::now(),
            handshake: started.elapsed(),
        })
    }

    fn now(&self) -> SmolInstant {
        SmolInstant::from_micros(
            i64::try_from(self.origin.elapsed().as_micros()).unwrap_or(i64::MAX),
        )
    }

    fn poll_iface(&mut self) {
        let now = self.now();
        let mut link = Link {
            outbound: &mut self.outbound,
            inbound: None,
        };
        self.iface.poll_egress(now, &mut link, &mut self.sockets);
    }

    fn inject(&mut self, packet: &[u8]) {
        let now = self.now();
        let mut link = Link {
            outbound: &mut self.outbound,
            inbound: Some(packet),
        };
        self.iface
            .poll_ingress_single(now, &mut link, &mut self.sockets);
    }

    async fn open_stream(
        &mut self,
    ) -> anyhow::Result<(h2::RecvStream, h2::SendStream<bytes::Bytes>)> {
        let request = http::Request::connect("cloudflareaccess.com:443")
            .version(http::Version::HTTP_2)
            .header("cf-connect-proto", "cf-connect-ip")
            .header("pq-enabled", "false")
            .header("user-agent", "")
            .body(())
            .context("CONNECT-IP request build failed")?;
        let requester = self.send.clone();
        let mut ready = requester.ready().await?;
        let (response, stream) = ready.send_request(request, false)?;
        let response = tokio::time::timeout(Duration::from_secs(15), response)
            .await
            .context("CONNECT-IP timed out")??;
        ensure!(
            response.status().is_success(),
            "CONNECT-IP rejected with HTTP {} headers {:?}",
            response.status(),
            response.headers()
        );
        eprintln!("warp spike: connect-ip accepted HTTP {}", response.status());
        Ok((response.into_body(), stream))
    }

    fn open_socket(&mut self, addr: SocketAddr) -> anyhow::Result<SocketHandle> {
        let mut socket = TcpSocket::new(
            SocketBuffer::new(vec![0; 128 * 1024]),
            SocketBuffer::new(vec![0; 64 * 1024]),
        );
        socket.set_nagle_enabled(false);
        let mut port_bytes = [0u8; 2];
        btls::rand::rand_bytes(&mut port_bytes)?;
        let local_port = 0xc000 | (u16::from_be_bytes(port_bytes) & 0x3fff);
        socket
            .connect(self.iface.context(), addr, local_port)
            .map_err(|error| anyhow::anyhow!("netstack connect failed: {error:?}"))?;
        Ok(self.sockets.add(socket))
    }

    /// Pump one TCP connection through `CONNECT-IP` capsules.
    pub async fn pump(
        &mut self,
        addr: SocketAddr,
        _host: Option<&str>,
        tcp: &mut TcpStream,
    ) -> anyhow::Result<()> {
        let (mut body, mut stream) = self.open_stream().await?;
        let handle = self.open_socket(addr)?;
        let mut decoder = CapsuleDecoder::default();
        let mut tcp_buf = vec![0u8; 16_384];
        let mut pending: Vec<u8> = Vec::new();
        let mut tcp_open = true;
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            ensure!(Instant::now() < deadline, "CONNECT-IP pump timed out");
            self.poll_iface();
            // Outbound IP packets -> capsules.
            while let Some(packet) = self.outbound.pop_front() {
                if packet.len() <= MTU {
                    stream.send_data(bytes::Bytes::from(capsule_encode(&packet)), false)?;
                }
            }
            // Local TCP pending -> netstack TCP.
            if !pending.is_empty() {
                let socket = self.sockets.get_mut::<TcpSocket>(handle);
                if socket.can_send() {
                    let sent = socket
                        .send_slice(&pending)
                        .map_err(|error| anyhow::anyhow!("netstack send: {error:?}"))?;
                    pending.drain(..sent);
                }
            }
            // Netstack TCP -> local TCP.
            {
                let socket = self.sockets.get_mut::<TcpSocket>(handle);
                if socket.can_recv() {
                    let mut buf = vec![0u8; 16_384];
                    let len = socket
                        .recv_slice(&mut buf)
                        .map_err(|error| anyhow::anyhow!("netstack recv: {error:?}"))?;
                    if len > 0 {
                        tcp.write_all(&buf[..len]).await?;
                    }
                }
                if matches!(socket.state(), TcpState::Closed | TcpState::TimeWait) {
                    break;
                }
                if !tcp_open && pending.is_empty() {
                    socket.close();
                }
            }
            tokio::select! {
                chunk = body.data() => {
                    match chunk {
                        Some(Ok(data)) => {
                            let len = data.len();
                            decoder.feed(&data);
                            while let Some(packet) = decoder.next_packet()? {
                                self.inject(&packet);
                            }
                            body.flow_control().release_capacity(len)?;
                        }
                        Some(Err(error)) => return Err(error.into()),
                        None => break,
                    }
                }
                read = tcp.read(&mut tcp_buf), if tcp_open && pending.len() < 262_144 => {
                    match read? {
                        0 => {
                            tcp_open = false;
                        }
                        len => pending.extend_from_slice(&tcp_buf[..len]),
                    }
                }
                () = tokio::time::sleep(Duration::from_millis(5)) => {}
            }
        }
        self.sockets.remove(handle);
        let _ = stream.send_data(bytes::Bytes::new(), true);
        let _ = tcp.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{CapsuleDecoder, capsule_encode};

    #[test]
    fn capsule_round_trip_fragmented() {
        let packet = vec![0x60u8; 100];
        let wire = capsule_encode(&packet);
        let mut decoder = CapsuleDecoder::default();
        decoder.feed(&wire[..3]);
        assert!(decoder.next_packet().unwrap().is_none());
        decoder.feed(&wire[3..]);
        assert_eq!(decoder.next_packet().unwrap().unwrap(), packet);
    }
}
