//! A userspace IPv4 stack containing the entire synthetic network.
use super::{Ordering, State};
use smoltcp::{
    iface::{Config, Interface, SocketHandle, SocketSet},
    phy::{self, Device, DeviceCapabilities, Medium},
    socket::{tcp, udp},
    time::Instant,
    wire::{HardwareAddress, IpAddress, IpCidr},
};

#[derive(Default)]
struct Link {
    incoming: Option<Vec<u8>>,
    replies: Vec<Vec<u8>>,
}

struct Rx(Vec<u8>);
struct Tx<'a>(&'a mut Vec<Vec<u8>>);

impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}

impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut packet = vec![0; len];
        let result = f(&mut packet);
        self.0.push(packet);
        result
    }
}

impl Device for Link {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> {
        Some((Rx(self.incoming.take()?), Tx(&mut self.replies)))
    }
    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        Some(Tx(&mut self.replies))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = 1420;
        caps
    }
}

pub(super) struct Origin {
    link: Link,
    iface: Interface,
    sockets: SocketSet<'static>,
    dns: SocketHandle,
    http: Vec<(SocketHandle, Option<Response>)>,
    start: std::time::Instant,
}

impl Origin {
    pub(super) fn new() -> Self {
        let mut link = Link::default();
        let config = Config::new(HardwareAddress::Ip);
        let mut iface = Interface::new(config, &mut link, Instant::ZERO);
        iface.update_ip_addrs(|ips| {
            ips.push(IpCidr::new(IpAddress::v4(10, 73, 5, 1), 24))
                .unwrap();
        });
        let mut sockets = SocketSet::new(vec![]);
        let packet_buffer =
            || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY], vec![0; 512]);
        let mut dns = udp::Socket::new(packet_buffer(), packet_buffer());
        dns.bind(53).unwrap();
        let dns = sockets.add(dns);
        // A new request may arrive before the previous connection's FIN.
        let http = (0..8)
            .map(|_| {
                let mut socket = tcp::Socket::new(
                    tcp::SocketBuffer::new(vec![0; 8192]),
                    tcp::SocketBuffer::new(vec![0; 65536]),
                );
                socket.set_timeout(Some(smoltcp::time::Duration::from_secs(30)));
                socket.listen(8080).unwrap();
                (sockets.add(socket), None)
            })
            .collect();
        Self {
            link,
            iface,
            sockets,
            dns,
            http,
            start: std::time::Instant::now(),
        }
    }

    pub(super) fn receive(&mut self, packet: &[u8]) {
        self.link.incoming = Some(packet.to_vec());
    }

    pub(super) fn poll(&mut self, state: &State) -> impl Iterator<Item = Vec<u8>> {
        let now = Instant::from_micros(self.start.elapsed().as_micros() as i64);
        self.iface.poll(now, &mut self.link, &mut self.sockets);
        let dns = self.sockets.get_mut::<udp::Socket>(self.dns);
        if let Ok((data, meta)) = dns.recv()
            && let Some(reply) = answer(data)
            && dns.send_slice(&reply, meta).is_ok()
        {
            state.queries.fetch_add(1, Ordering::Relaxed);
        }
        for (handle, response) in &mut self.http {
            let socket = self.sockets.get_mut::<tcp::Socket>(*handle);
            if !socket.is_open() {
                *response = None;
                socket.listen(8080).unwrap();
            }
            if response.is_none() && socket.can_recv() {
                let mut header = [0; 8192];
                let Ok(n) = socket.peek_slice(&mut header) else {
                    continue;
                };
                if header[..n].windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                    *response = Response::parse(&header[..n]);
                    if response.is_none() {
                        socket.abort();
                        continue;
                    }
                    let _ = socket.recv_slice(&mut header);
                    state.requests.fetch_add(1, Ordering::Relaxed);
                } else if n == header.len() {
                    socket.abort();
                }
            }
            if let Some(body) = response {
                while socket.can_send() {
                    if socket.send(|buf| (body.fill(buf), ())).is_err() {
                        break;
                    }
                    if body.done() {
                        socket.close();
                        break;
                    }
                }
            } else if socket.state() == tcp::State::CloseWait {
                socket.close();
            }
        }
        self.iface.poll(now, &mut self.link, &mut self.sockets);
        self.link.replies.drain(..)
    }
}

// Only serve stream.test A/AAAA and the service heartbeat. Copy the transaction
// ID and question, then point the answer name back at the query.
fn answer(query: &[u8]) -> Option<Vec<u8>> {
    const QUESTION: &[u8] = b"\x06stream\x04test\0\0\x01\0\x01";
    let question = query.get(12..)?;
    if query.get(4..6)? == [0, 1]
        && (question == b"\0\0\x06\0\x01" || question == b"\x06stream\x04test\0\0\x1c\0\x01")
    {
        let mut nodata = query.to_vec();
        nodata[2..4].copy_from_slice(&[0x81, 0x80]);
        return Some(nodata);
    }
    if query.get(2)? & 0xf8 != 0
        || query.get(4..6)? != [0, 1]
        || !query.get(12..)?.starts_with(QUESTION)
    {
        return None;
    }
    let mut reply = query[..2].to_vec();
    reply.extend_from_slice(&[0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
    reply.extend_from_slice(QUESTION);
    reply.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 0, 0, 4, 10, 73, 5, 1]);
    Some(reply)
}

struct Response {
    prefix: Vec<u8>,
    sent: usize,
    remaining: usize,
}

impl Response {
    fn parse(request: &[u8]) -> Option<Self> {
        let (prefix, remaining) = crate::fixture::reply(request)?;
        Some(Self {
            prefix,
            sent: 0,
            remaining,
        })
    }

    // Stream the large fixture directly into smoltcp's bounded send buffer.
    fn fill(&mut self, buf: &mut [u8]) -> usize {
        let n = buf.len().min(self.prefix.len() - self.sent);
        buf[..n].copy_from_slice(&self.prefix[self.sent..self.sent + n]);
        self.sent += n;
        let padding = self.remaining.min(buf.len() - n);
        buf[n..n + padding].fill(0x5a);
        self.remaining -= padding;
        n + padding
    }
    fn done(&self) -> bool {
        self.sent == self.prefix.len() && self.remaining == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer::Peer;
    use base64::prelude::*;
    use boringtun::noise::{Tunn, TunnResult};
    use boringtun::x25519::{PublicKey, StaticSecret};
    use std::net::{Ipv4Addr, UdpSocket};
    use std::time::Duration;

    const QUERY: &[u8] = b"\x12\x34\x01\0\0\x01\0\0\0\0\0\0\x06stream\x04test\0\0\x01\0\x01";

    #[test]
    fn only_answers_synthetic_questions() {
        for n in 0..QUERY.len() {
            assert!(answer(&QUERY[..n]).is_none());
        }
        let mut other = QUERY.to_vec();
        other[13] = b'x';
        assert!(answer(&other).is_none());
        let mut wrong_type = QUERY.to_vec();
        wrong_type[QUERY.len() - 3] = 15;
        assert!(answer(&wrong_type).is_none());
    }

    #[test]
    fn only_checksum_valid_canary_syn_counts() {
        let mut link = Link::default();
        let mut iface = Interface::new(Config::new(HardwareAddress::Ip), &mut link, Instant::ZERO);
        iface.update_ip_addrs(|ips| {
            ips.push(IpCidr::new(IpAddress::v4(10, 73, 5, 2), 32))
                .unwrap();
        });
        let mut sockets = SocketSet::new(vec![]);
        for (port, host) in [
            (10000, Ipv4Addr::LOCALHOST),
            (10001, Ipv4Addr::new(10, 73, 5, 1)),
        ] {
            let mut tcp = tcp::Socket::new(
                tcp::SocketBuffer::new(vec![0; 128]),
                tcp::SocketBuffer::new(vec![0; 128]),
            );
            tcp.connect(iface.context(), (host, 12345), port).unwrap();
            sockets.add(tcp);
        }
        iface.poll(Instant::ZERO, &mut link, &mut sockets);
        assert_eq!(link.replies.len(), 2);
        let check = crate::peer::canary_syn;
        assert_eq!(check(&link.replies[0]), Some(12345));
        assert_eq!(check(&link.replies[1]), None);
        let mut corrupt = link.replies.remove(0);
        assert_eq!(check(&corrupt[..30]), None);
        corrupt[23] ^= 1;
        assert_eq!(check(&corrupt), None);
    }

    #[test]
    fn real_wireguard_roundtrip_to_isolated_dns() {
        let mut peer = Peer::start().unwrap();
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        socket.connect((Ipv4Addr::LOCALHOST, peer.port())).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        // Garbage sent before the handshake must not reach the mock services.
        socket.send(QUERY).unwrap();
        let decode =
            |key: &str| -> [u8; 32] { BASE64_STANDARD.decode(key).unwrap().try_into().unwrap() };
        let mut client = Tunn::new(
            StaticSecret::from(decode(peer.private_key())),
            PublicKey::from(decode(peer.public_key())),
            None,
            None,
            0,
            None,
        );
        let mut link = Link::default();
        let mut iface = Interface::new(Config::new(HardwareAddress::Ip), &mut link, Instant::ZERO);
        iface.update_ip_addrs(|ips| {
            ips.push(IpCidr::new(IpAddress::v4(10, 73, 5, 2), 24))
                .unwrap();
        });
        let buffer = || udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY], vec![0; 512]);
        let mut dns = udp::Socket::new(buffer(), buffer());
        dns.bind(12345).unwrap();
        dns.send_slice(QUERY, (IpAddress::v4(10, 73, 5, 1), 53))
            .unwrap();
        let mut sockets = SocketSet::new(vec![]);
        let handle = sockets.add(dns);
        iface.poll(Instant::ZERO, &mut link, &mut sockets);
        let mut scratch = [0; 2048];
        let mut received = [0; 2048];
        let TunnResult::WriteToNetwork(handshake) =
            client.encapsulate(&link.replies[0], &mut scratch)
        else {
            panic!("missing handshake")
        };
        socket.send(handshake).unwrap();
        // Respond to handshake, flush the queued question, decrypt the answer.
        for _ in 0..3 {
            let n = socket.recv(&mut received).unwrap();
            let mut input = &received[..n];
            loop {
                match client.decapsulate(None, input, &mut scratch) {
                    TunnResult::WriteToNetwork(packet) => {
                        socket.send(packet).unwrap();
                        input = &[];
                    }
                    TunnResult::WriteToTunnelV4(packet, _) => {
                        link.incoming = Some(packet.to_vec());
                        break;
                    }
                    TunnResult::Done => break,
                    _ => panic!("unexpected WireGuard reply"),
                }
            }
            if link.incoming.is_some() {
                break;
            }
        }
        iface.poll(Instant::ZERO, &mut link, &mut sockets);
        let (reply, _) = sockets.get_mut::<udp::Socket>(handle).recv().unwrap();
        assert_eq!(reply, answer(QUERY).unwrap());
        peer.stop().unwrap();
        assert_eq!(peer.dns_queries(), 1);
        assert_eq!(peer.requests(), 0);
    }

    #[test]
    fn http_fixtures_stream_across_partial_writes() {
        let get = |path: &str| Response::parse(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes());
        assert!(get("/bytes/134217729").is_none());
        assert!(get("/bytes/-1").is_none());
        assert!(get("/elsewhere").is_none());
        let largest = get("/bytes/134217728").unwrap();
        assert!(largest.prefix.len() < 256);
        assert_eq!(largest.remaining, 128 << 20);
        let body = |path: &str| {
            let mut response = get(path).unwrap();
            let mut wire = vec![];
            let mut chunk = [0; 7];
            while !response.done() {
                let n = response.fill(&mut chunk);
                assert!(n > 0);
                wire.extend_from_slice(&chunk[..n]);
            }
            let end = wire.windows(4).position(|b| b == b"\r\n\r\n").unwrap() + 4;
            let data = wire.split_off(end);
            assert!(
                String::from_utf8(wire)
                    .unwrap()
                    .contains(&format!("Content-Length: {}\r\n", data.len()))
            );
            data
        };
        assert_eq!(body("/bytes/65537"), vec![0x5a; 65537]);
        assert!(body("/bytes/0").is_empty());
        assert_eq!(body("/stream.m3u8"), crate::fixture::PLAYLIST);
        let ts = body("/segment.ts");
        assert_eq!(ts.len(), 8 * 188);
        assert!(ts.as_chunks::<188>().0.iter().all(|packet| packet[..4] == [0x47, 0x1f, 0xff, 0x10] && packet[4..] == [0x5a;184]));
    }
}
