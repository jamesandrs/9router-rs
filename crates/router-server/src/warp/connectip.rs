//! CONNECT-IP over HTTP/2 fallback (UDP-blocked path).
//!
//! L4 CONNECT is HTTP/3-only at Cloudflare; when UDP/443
//! is blocked (sandbox, carrier), the lean fallback is
//! CONNECT-IP capsules over H2 with a userspace smoltcp
//! stack. W2 actor: concurrent streams over one
//! interface (see `IpSession`). Own port of the MIT usque-rs shape.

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

/// Concurrent CONNECT-IP handle (W2): one actor task owns
/// the smoltcp interface; every pump is an independent
/// CONNECT-IP stream + netstack socket, so parallel lanes
/// never queue behind each other (the W0 spike was
/// sequential). Cloneable; dropping all handles ends it.
#[derive(Clone)]
pub struct IpSession {
    commands: tokio::sync::mpsc::Sender<Command>,
    pub handshake: Duration,
}

enum Command {
    Open {
        addr: SocketAddr,
        reply: tokio::sync::oneshot::Sender<anyhow::Result<Conn>>,
    },
}

struct Conn {
    to_net: tokio::sync::mpsc::Sender<Vec<u8>>,
    from_net: tokio::sync::mpsc::Receiver<Vec<u8>>,
}

struct StreamState {
    send: h2::SendStream<bytes::Bytes>,
    decoder: CapsuleDecoder,
    pending: Vec<u8>,
    client_open: bool,
    to_client: tokio::sync::mpsc::Sender<Vec<u8>>,
    local_port: u16,
}

struct Actor {
    send: h2::client::SendRequest<bytes::Bytes>,
    iface: Interface,
    sockets: SocketSet<'static>,
    outbound: VecDeque<Vec<u8>>,
    origin: Instant,
    streams: std::collections::HashMap<SocketHandle, StreamState>,
    /// Capsule chunks from per-stream body tasks.
    inbound: tokio::sync::mpsc::Sender<(SocketHandle, Option<Vec<u8>>)>,
    /// Client bytes from pump tasks (None = client closed).
    client: tokio::sync::mpsc::Sender<(SocketHandle, Option<Vec<u8>>)>,
}

impl IpSession {
    pub async fn connect(
        tls: &TlsMaterial,
        credentials: &Credentials,
        endpoint: SocketAddr,
    ) -> anyhow::Result<Self> {
        let started = Instant::now();
        let stream = tokio::time::timeout(Duration::from_secs(5), tls.connect_h2(endpoint, IP_SNI))
            .await
            .context("CONNECT-IP TLS handshake timed out")??;
        let (requester, connection) = tokio::time::timeout(
            Duration::from_secs(8),
            h2::client::Builder::new()
                .enable_push(false)
                .initial_connection_window_size(4 << 20)
                .initial_window_size(256 << 10)
                .handshake(stream),
        )
        .await
        .context("CONNECT-IP H2 handshake timed out")??;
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
        let handshake = started.elapsed();
        let (commands, command_rx) = tokio::sync::mpsc::channel(64);
        let (inbound, inbound_rx) = tokio::sync::mpsc::channel(256);
        let (client, client_rx) = tokio::sync::mpsc::channel(256);
        let actor = Actor {
            send: requester,
            iface,
            sockets: SocketSet::new(Vec::new()),
            outbound,
            origin: Instant::now(),
            streams: std::collections::HashMap::new(),
            inbound,
            client,
        };
        tokio::spawn(actor.run(command_rx, inbound_rx, client_rx));
        Ok(Self {
            commands,
            handshake,
        })
    }

    /// Pump one TCP connection through a fresh CONNECT-IP
    /// stream; concurrent with every other pump.
    pub async fn pump(
        &self,
        addr: SocketAddr,
        _host: Option<&str>,
        tcp: &mut TcpStream,
    ) -> anyhow::Result<()> {
        let (reply, reply_rx) = tokio::sync::oneshot::channel();
        tokio::time::timeout(
            Duration::from_secs(20),
            self.commands.send(Command::Open { addr, reply }),
        )
        .await
        .map_err(|_| anyhow::anyhow!("CONNECT-IP session open timed out"))?
        .map_err(|_| anyhow::anyhow!("CONNECT-IP session closed"))?;
        let mut conn = tokio::time::timeout(Duration::from_secs(20), reply_rx)
            .await
            .map_err(|_| anyhow::anyhow!("CONNECT-IP session open timed out"))?
            .map_err(|_| anyhow::anyhow!("CONNECT-IP session closed"))??;
        let mut buf = vec![0u8; 16_384];
        let mut tcp_open = true;
        loop {
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(180)) => break,
                chunk = conn.from_net.recv() => {
                    match chunk {
                        Some(bytes) if !bytes.is_empty() => {
                            tcp.write_all(&bytes).await?;
                        }
                        _ => break,
                    }
                }
                read = tcp.read(&mut buf), if tcp_open => {
                    match read {
                        Ok(0) | Err(_) => {
                            tcp_open = false;
                            let _ = conn.to_net.send(Vec::new()).await;
                        }
                        Ok(len) => {
                            let sent = tokio::time::timeout(
                                Duration::from_secs(30),
                                conn.to_net.send(buf[..len].to_vec()),
                            )
                            .await;
                            if !matches!(sent, Ok(Ok(()))) {
                                break;
                            }
                        }
                    }
                }
            }
        }
        let _ = tcp.shutdown().await;
        Ok(())
    }
}

/// Inner TCP source port of a raw IPv4/IPv6 packet.
fn packet_src_port(packet: &[u8]) -> Option<u16> {
    let offset = match packet.first()? >> 4 {
        4 => usize::from(packet.first()? & 0x0f) * 4,
        6 => 40,
        _ => return None,
    };
    let bytes = packet.get(offset..offset + 2)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

impl Actor {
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
        // ready() unbounded wedged the whole actor (every
        // stream) behind one stalled H2 connection.
        let mut ready = tokio::time::timeout(Duration::from_secs(8), requester.ready())
            .await
            .context("CONNECT-IP ready timed out")??;
        let (response, stream) = ready.send_request(request, false)?;
        let response = tokio::time::timeout(Duration::from_secs(8), response)
            .await
            .context("CONNECT-IP timed out")??;
        ensure!(
            response.status().is_success(),
            "CONNECT-IP rejected with HTTP {}",
            response.status()
        );
        Ok((response.into_body(), stream))
    }

    fn open_socket(&mut self, addr: SocketAddr) -> anyhow::Result<(SocketHandle, u16)> {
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
        Ok((self.sockets.add(socket), local_port))
    }

    async fn open(&mut self, addr: SocketAddr) -> anyhow::Result<Conn> {
        let (mut body, stream) = self.open_stream().await?;
        let (handle, local_port) = self.open_socket(addr)?;
        let (to_client, from_net) = tokio::sync::mpsc::channel(64);
        let inbound = self.inbound.clone();
        tokio::spawn(async move {
            while let Some(Ok(data)) = body.data().await {
                let len = data.len();
                let _ = body.flow_control().release_capacity(len);
                if inbound.send((handle, Some(data.to_vec()))).await.is_err() {
                    return;
                }
            }
            let _ = inbound.send((handle, None)).await;
        });
        let (to_net, mut from_client) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        let client = self.client.clone();
        tokio::spawn(async move {
            while let Some(chunk) = from_client.recv().await {
                let done = chunk.is_empty();
                if client
                    .send((handle, if done { None } else { Some(chunk) }))
                    .await
                    .is_err()
                    || done
                {
                    return;
                }
            }
            let _ = client.send((handle, None)).await;
        });
        self.streams.insert(
            handle,
            StreamState {
                send: stream,
                decoder: CapsuleDecoder::default(),
                pending: Vec::new(),
                client_open: true,
                to_client,
                local_port,
            },
        );
        Ok(Conn { to_net, from_net })
    }

    /// One actor tick: egress packets to capsules, pending
    /// client bytes into sockets, socket bytes to clients,
    /// reap closed streams. Returns live stream count.
    fn tick(&mut self) -> usize {
        self.poll_iface();
        // Outbound IP packets go on their own socket's
        // CONNECT-IP stream, matched by inner TCP source
        // port (the netstack local port chosen at open).
        while let Some(packet) = self.outbound.pop_front() {
            if packet.len() > MTU {
                continue;
            }
            let src_port = packet_src_port(&packet);
            let key = self
                .streams
                .iter()
                .find(|(_, state)| Some(state.local_port) == src_port)
                .map(|(handle, _)| *handle)
                .or_else(|| self.streams.keys().next().copied());
            let state = key.and_then(|handle| self.streams.get_mut(&handle));
            if let Some(state) = state {
                let _ = state
                    .send
                    .send_data(bytes::Bytes::from(capsule_encode(&packet)), false);
            }
        }
        let mut done = Vec::new();
        for (handle, state) in &mut self.streams {
            if !state.pending.is_empty() {
                let socket = self.sockets.get_mut::<TcpSocket>(*handle);
                if socket.can_send()
                    && let Ok(sent) = socket.send_slice(&state.pending)
                {
                    state.pending.drain(..sent);
                }
            }
            let socket = self.sockets.get_mut::<TcpSocket>(*handle);
            if socket.can_recv() {
                let mut buf = vec![0u8; 16_384];
                if let Ok(len) = socket.recv_slice(&mut buf)
                    && len > 0
                {
                    let _ = state.to_client.try_send(buf[..len].to_vec());
                }
            }
            if matches!(socket.state(), TcpState::Closed | TcpState::TimeWait) {
                done.push(*handle);
            } else if !state.client_open && state.pending.is_empty() {
                socket.close();
            }
        }
        for handle in done {
            if let Some(mut state) = self.streams.remove(&handle) {
                let _ = state.to_client.try_send(Vec::new());
                let _ = state.send.send_data(bytes::Bytes::new(), true);
            }
            self.sockets.remove(handle);
        }
        self.streams.len()
    }

    async fn run(
        mut self,
        mut commands: tokio::sync::mpsc::Receiver<Command>,
        mut inbound: tokio::sync::mpsc::Receiver<(SocketHandle, Option<Vec<u8>>)>,
        mut client: tokio::sync::mpsc::Receiver<(SocketHandle, Option<Vec<u8>>)>,
    ) {
        loop {
            let live = self.tick();
            tokio::select! {
                command = commands.recv() => {
                    match command {
                        Some(Command::Open { addr, reply }) => {
                            let result = self.open(addr).await;
                            let _ = reply.send(result);
                        }
                        None if live == 0 => return,
                        None => {}
                    }
                }
                chunk = inbound.recv() => {
                    if let Some((handle, data)) = chunk {
                        match data {
                            Some(bytes) => {
                                let packets = match self.streams.get_mut(&handle) {
                                    Some(state) => {
                                        state.decoder.feed(&bytes);
                                        let mut packets = Vec::new();
                                        while let Ok(Some(packet)) =
                                            state.decoder.next_packet()
                                        {
                                            packets.push(packet);
                                        }
                                        packets
                                    }
                                    None => Vec::new(),
                                };
                                for packet in &packets {
                                    self.inject(packet);
                                }
                            }
                            None => {
                                if let Some(state) = self.streams.get_mut(&handle) {
                                    state.client_open = false;
                                }
                            }
                        }
                    }
                }
                chunk = client.recv() => {
                    if let Some((handle, data)) = chunk
                        && let Some(state) = self.streams.get_mut(&handle)
                    {
                        match data {
                            Some(bytes) => state.pending.extend_from_slice(&bytes),
                            None => state.client_open = false,
                        }
                    }
                }
                () = tokio::time::sleep(Duration::from_millis(2)), if live > 0 => {}
            }
        }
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
