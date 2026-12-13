//! Loopback WireGuard peer with synthetic DNS and HTTP inside the tunnel.
//! The only OS socket is the encrypted transport. No packet is forwarded.

mod origin;

use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::prelude::*;
use boringtun::noise::{Tunn, TunnResult};
use boringtun::x25519::{PublicKey, StaticSecret};

#[derive(Default)]
struct State {
    stopped: AtomicBool,
    offline: AtomicBool,
    queries: AtomicUsize,
    requests: AtomicUsize,
    canary: AtomicU16,
}

pub struct Peer {
    port: u16,
    client_private: String,
    server_public: String,
    state: Arc<State>,
    worker: Option<JoinHandle<io::Result<()>>>,
}

impl Peer {
    pub fn start() -> Result<Self, &'static str> {
        Self::bind(Ipv4Addr::LOCALHOST)
    }
    pub fn bind(address: Ipv4Addr) -> Result<Self, &'static str> {
        fn secret() -> Result<StaticSecret, &'static str> {
            let mut bytes = [0; 32];
            getrandom::fill(&mut bytes).map_err(|_| "key generation failed")?;
            Ok(StaticSecret::from(bytes))
        }
        let client = secret()?;
        let server = secret()?;
        let client_private = BASE64_STANDARD.encode(client.to_bytes());
        let server_public = BASE64_STANDARD.encode(PublicKey::from(&server).as_bytes());
        let tunnel = Tunn::new(server, PublicKey::from(&client), None, None, 1, None);
        let socket = UdpSocket::bind((address, 0)).map_err(|_| "peer bind failed")?;
        let port = socket
            .local_addr()
            .map_err(|_| "peer address unavailable")?
            .port();
        // Wake for TCP retransmits and shutdown even when the client goes silent.
        socket
            .set_read_timeout(Some(Duration::from_millis(10)))
            .and_then(|_| socket.set_write_timeout(Some(Duration::from_secs(1))))
            .map_err(|_| "peer timeouts unavailable")?;
        let state = Arc::new(State::default());
        let worker_state = state.clone();
        let worker = thread::Builder::new()
            .name("synthetic-peer".into())
            .spawn(move || serve(socket, tunnel, &worker_state))
            .map_err(|_| "peer thread failed")?;
        Ok(Self {
            port,
            client_private,
            server_public,
            state,
            worker: Some(worker),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }
    /// The client's private key. Neither key is persisted or logged.
    pub fn private_key(&self) -> &str {
        &self.client_private
    }
    pub fn public_key(&self) -> &str {
        &self.server_public
    }
    pub fn dns_queries(&self) -> usize {
        self.state.queries.load(Ordering::Relaxed)
    }
    pub fn requests(&self) -> usize {
        self.state.requests.load(Ordering::Relaxed)
    }

    /// Evidence that the numeric listener attempted its connection inside WireGuard.
    pub fn saw_canary_syn(&self, port: u16) -> bool {
        port != 0 && self.state.canary.load(Ordering::Relaxed) == port
    }

    pub fn offline(&self, value: bool) {
        self.state.offline.store(value, Ordering::Release);
    }
    pub fn stop(&mut self) -> Result<(), &'static str> {
        self.state.stopped.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| "peer panicked")?
                .map_err(|_| "peer transport failed")?;
        }
        Ok(())
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn canary_syn(packet: &[u8]) -> Option<u16> {
    use smoltcp::phy::ChecksumCapabilities;
    use smoltcp::wire::{IpProtocol, Ipv4Packet, Ipv4Repr, TcpControl, TcpPacket, TcpRepr};
    let caps = ChecksumCapabilities::default();
    let ip = Ipv4Packet::new_checked(packet).ok()?;
    if ip.dst_addr() != Ipv4Addr::LOCALHOST || ip.next_header() != IpProtocol::Tcp {
        return None;
    }
    let header = Ipv4Repr::parse(&ip, &caps).ok()?;
    let tcp = TcpRepr::parse(
        &TcpPacket::new_checked(ip.payload()).ok()?,
        &header.src_addr.into(),
        &header.dst_addr.into(),
        &caps,
    )
    .ok()?;
    (tcp.control == TcpControl::Syn && tcp.ack_number.is_none()).then_some(tcp.dst_port)
}

fn serve(socket: UdpSocket, mut tunnel: Tunn, state: &State) -> io::Result<()> {
    let local = socket.local_addr()?.ip();
    let mut origin = origin::Origin::new();
    let mut client = None;
    let mut datagram = [0; 2048];
    let mut scratch = [0; 2048];
    let mut last_tick = Instant::now();
    while !state.stopped.load(Ordering::Acquire) {
        match socket.recv_from(&mut datagram) {
            Ok((size, from)) if from.ip() == local && size != 0 => {
                if state.offline.load(Ordering::Acquire) {
                    continue;
                }
                let mut input = &datagram[..size];
                loop {
                    match tunnel.decapsulate(Some(from.ip()), input, &mut scratch) {
                        TunnResult::WriteToNetwork(reply) => {
                            socket.send_to(reply, from)?;
                            // WireGuard may have queued packets pending the handshake.
                            input = &[];
                        }
                        TunnResult::WriteToTunnelV4(packet, source)
                            if source == Ipv4Addr::new(10, 73, 5, 2) =>
                        {
                            client = Some(from);
                            if let Some(port) = canary_syn(packet) {
                                state.canary.store(port, Ordering::Relaxed);
                            }
                            origin.receive(packet);
                            break;
                        }
                        _ => break,
                    }
                }
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
        let Some(remote) = client else { continue };
        if last_tick.elapsed() >= Duration::from_millis(100) {
            if let TunnResult::WriteToNetwork(packet) = tunnel.update_timers(&mut scratch) {
                socket.send_to(packet, remote)?;
            }
            last_tick = Instant::now();
        }
        for reply in origin.poll(state) {
            if let TunnResult::WriteToNetwork(packet) = tunnel.encapsulate(&reply, &mut scratch) {
                socket.send_to(packet, remote)?;
            }
        }
    }
    Ok(())
}
