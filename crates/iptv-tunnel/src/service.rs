//! One protected outbound. The listener stays bound across session changes.
//! Every successful connection belongs to exactly one authenticated session.
use hickory_proto::{
    op::{Message, MessageType, OpCode, Query, ResponseCode},
    rr::{DNSClass, Name, RData, RecordType},
};
use iptv_core::vpn::VpnState;
use iptv_net::tunnel::{Policy, Route};
use iptv_net::{
    vpn_profile::{Auth, Profile, Proxy},
    wireguard,
};
use meow_common::{Metadata, Network, ProxyAdapter};
use meow_proxy::{WireGuardAdapter, WireGuardConfig};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::watch,
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};

const CONNECT: Duration = Duration::from_secs(7);
const HEARTBEAT: Duration = Duration::from_secs(10);
const MAX_STREAMS: usize = 64;
fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn unreachable() -> io::Error {
    io::ErrorKind::NetworkUnreachable.into()
}

pub struct Service {
    route: Route,
    status: watch::Receiver<VpnState>,
    task: JoinHandle<()>,
}

impl Service {
    /// Start on the network executor. Even the first connection must wait
    /// for an authenticated reply through the peer.
    pub async fn start(profile: wireguard::Profile) -> io::Result<Self> {
        Self::attach(Profile::WireGuard(profile), Route::bind().await?)
    }

    pub(crate) fn attach(profile: Profile, route: Route) -> io::Result<Self> {
        let outbound = Arc::new(match profile {
            Profile::WireGuard(wg) => Outbound::wireguard(wg)?,
            Profile::Proxy(proxy) => Outbound::proxy(proxy, None)?,
        });
        let (tx, status) = watch::channel(VpnState::Connecting);
        let task = tokio::spawn(supervise(route.clone(), outbound, tx));
        Ok(Self {
            route,
            status,
            task,
        })
    }
    pub fn route(&self) -> Route {
        self.route.clone()
    }
    pub fn subscribe(&self) -> watch::Receiver<VpnState> {
        self.status.clone()
    }
    pub fn state(&self) -> VpnState {
        if self.task.is_finished() {
            VpnState::Blocked
        } else {
            *self.status.borrow()
        }
    }
}
impl Drop for Service {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn supervise(route: Route, outbound: Arc<Outbound>, status: watch::Sender<VpnState>) {
    supervise_with_intervals(route, outbound, status, HEARTBEAT, Duration::from_secs(1)).await;
}

async fn supervise_with_intervals(
    route: Route,
    outbound: Arc<Outbound>,
    status: watch::Sender<VpnState>,
    heartbeat: Duration,
    min_backoff: Duration,
) {
    let mut streams = JoinSet::new();
    let mut backoff = Duration::ZERO;
    loop {
        // Refuse arrivals during backoff and authentication. Never queue a
        // request from a retired session for replay on the next connection.
        let delay = backoff;
        let connect = async {
            sleep(delay).await;
            outbound.health().await
        };
        tokio::pin!(connect);
        let healthy = loop {
            tokio::select! {
                result=&mut connect=>break result,
                accepted=route.accept()=>if accepted.is_err(){sleep(Duration::from_millis(100)).await;},
            }
        };
        if healthy {
            status.send_replace(VpnState::Connected);
            backoff = Duration::ZERO;
            let monitor = async {
                loop {
                    sleep(heartbeat).await;
                    if !outbound.health().await {
                        break;
                    }
                }
            };
            tokio::pin!(monitor);
            loop {
                tokio::select! {
                    ()=&mut monitor=>break,
                    _=streams.join_next(),if !streams.is_empty()=>{},
                    accepted=route.accept()=>{
                        let Ok(socket)=accepted else {break};
                        if streams.len()>=MAX_STREAMS {continue;}
                        let session=outbound.clone();
                        let route=route.clone();
                        streams.spawn(async move{let _=session.serve(route,socket).await;});
                    }
                }
            }
        }
        status.send_replace(VpnState::Blocked);
        streams.shutdown().await;
        outbound.adapter.reset_sessions();
        backoff = (backoff * 2).clamp(min_backoff, Duration::from_secs(30));
    }
}

struct Outbound {
    adapter: Box<dyn ProxyAdapter>,
    dns: Vec<IpAddr>,
    ipv6: bool,
    tcp_dns: bool,
}
impl Drop for Outbound {
    fn drop(&mut self) {
        self.adapter.reset_sessions();
    }
}

fn destination(address: SocketAddr, network: Network) -> Metadata {
    Metadata {
        network,
        dst_ip: Some(address.ip()),
        dst_port: address.port(),
        ..Default::default()
    }
}

impl Outbound {
    fn proxy(p: Proxy, pin: Option<[u8; 32]>) -> io::Result<Self> {
        use meow_proxy::{
            Hy2Adapter, Hy2Options, TransportChain, VlessAdapter, VmessAdapter,
            dialer::DirectDialer, vmess::Security,
        };
        use meow_transport::tls::{TlsConfig, TlsLayer};
        let server = p.endpoint.ip().to_string();
        let port = p.endpoint.port();
        let tcp_dns = matches!(p.auth, Auth::Socks5(_) | Auth::HttpConnect(_));
        let config = || {
            let mut config = TlsConfig::new(p.server_name.as_deref().ok_or_else(invalid)?);
            config.cert_pin = pin;
            Ok::<_, io::Error>(config)
        };
        let credentials = |login: iptv_net::vpn_profile::Login| {
            (login.username.to_string(), login.password.to_string())
        };
        let tls = || {
            let mut chain = TransportChain::empty();
            let config = config()?;
            chain.push(Box::new(TlsLayer::new(&config).map_err(|_| invalid())?));
            Ok::<_, io::Error>(chain)
        };
        let adapter: Box<dyn ProxyAdapter> = match p.auth {
            Auth::Shadowsocks { method, password } => Box::new(
                meow_proxy::ShadowsocksAdapter::new(
                    "patina",
                    &server,
                    port,
                    &password,
                    method,
                    true,
                    None,
                    None,
                    None,
                    Arc::new(DirectDialer),
                )
                .map_err(|_| invalid())?,
            ),
            Auth::Socks5(login) => Box::new(
                meow_proxy::Socks5Adapter::new(
                    "patina",
                    &server,
                    port,
                    login.map(credentials),
                    false,
                    false,
                    Arc::new(DirectDialer),
                )
                .with_tls_config(&config()?)
                .map_err(|_| invalid())?,
            ),
            Auth::HttpConnect(login) => Box::new(
                meow_proxy::HttpAdapter::new(
                    "patina",
                    &server,
                    port,
                    login.map(credentials),
                    false,
                    false,
                    vec![],
                    Arc::new(DirectDialer),
                )
                .with_tls_config(&config()?)
                .map_err(|_| invalid())?,
            ),
            Auth::Vless(uuid) => Box::new(VlessAdapter::new(
                "patina",
                &server,
                port,
                *uuid,
                None,
                true,
                tls()?,
                Arc::new(DirectDialer),
            )),
            Auth::Vmess(uuid) => Box::new(VmessAdapter::new(
                "patina",
                &server,
                port,
                *uuid,
                Security::Aes128Gcm,
                true,
                tls()?,
                Arc::new(DirectDialer),
            )),
            Auth::Hysteria2(password) => Box::new(
                Hy2Adapter::new(
                    Hy2Options {
                        name: "patina".into(),
                        server,
                        port,
                        password: password.to_string(),
                        sni: p.server_name,
                        skip_cert_verify: false,
                        udp: true,
                        up_bps: 0,
                        down_bps: 0,
                        obfs: None,
                        obfs_password: None,
                        ports: None,
                        hop_interval: None,
                        fingerprint: pin
                            .map(|bytes| bytes.iter().map(|b| format!("{b:02x}")).collect()),
                        fast_open: false,
                        windows: Default::default(),
                        quic_connections: Some(1),
                    },
                    None,
                )
                .map_err(|_| invalid())?,
            ),
        };
        Ok(Self {
            adapter,
            dns: vec![p.dns],
            ipv6: true,
            tcp_dns,
        })
    }

    fn wireguard(p: wireguard::Profile) -> io::Result<Self> {
        let mut routes = vec!["0.0.0.0/0".parse().map_err(|_| invalid())?];
        if p.ipv6.is_some() {
            routes.push("::/0".parse().map_err(|_| invalid())?);
        }
        let adapter = WireGuardAdapter::new(WireGuardConfig {
            name: "patina".into(),
            server: p.endpoint.ip().to_string(),
            port: p.endpoint.port(),
            private_key: *p.private_key,
            public_key: p.public_key,
            pre_shared_key: p.preshared_key.as_deref().copied(),
            ip: Some(p.ipv4),
            ipv6: p.ipv6,
            allowed_ips: routes,
            reserved: None,
            mtu: p.mtu,
            udp: true,
            remote_dns_resolve: false,
            persistent_keepalive: p.keepalive,
            dns: vec![],
        })
        .map_err(|_| invalid())?;
        Ok(Self {
            adapter: Box::new(adapter),
            dns: p.dns,
            ipv6: p.ipv6.is_some(),
            tcp_dns: false,
        })
    }

    async fn serve(&self, route: Route, mut socket: TcpStream) -> io::Result<()> {
        let connected = timeout(CONNECT, async {
            let policy = route.authenticate(&mut socket).await?;
            let target = self.target(&mut socket, policy).await?;
            self.adapter
                .dial_tcp(&destination(target, Network::Tcp))
                .await
                .map_err(|_| unreachable())
        })
        .await;
        let Ok(Ok(mut stream)) = connected else {
            return Err(unreachable());
        };
        socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        tokio::io::copy_bidirectional_with_sizes(&mut socket, &mut stream, 65536, 65536).await?;
        Ok(())
    }

    async fn target(&self, socket: &mut TcpStream, policy: Policy) -> io::Result<SocketAddr> {
        use iptv_net::tunnel::gateway::Target;
        let (target, port) = Target::read(socket).await?;
        let mut ips = match target {
            Target::Address(ip) => vec![ip],
            Target::Name(host) => {
                let mut name = Name::from_ascii(host).map_err(|_| invalid())?;
                name.set_fqdn(true);
                let (mut a, aaaa) = tokio::try_join!(
                    self.lookup(&name, RecordType::A),
                    self.lookup(&name, RecordType::AAAA)
                )?;
                a.extend(aaaa);
                a
            }
        };
        // Check both families before filtering for the configured interface.
        policy.pin(ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect())?;
        ips.retain(|ip| self.ipv6 || ip.is_ipv4());
        ips.first()
            .map(|ip| SocketAddr::new(*ip, port))
            .ok_or_else(unreachable)
    }

    async fn health(&self) -> bool {
        matches!(
            timeout(CONNECT, self.query(&Name::root(), RecordType::SOA)).await,
            Ok(Ok(_))
        )
    }

    async fn query(&self, name: &Name, kind: RecordType) -> io::Result<Message> {
        let mut message = Message::query();
        message.metadata.recursion_desired = true;
        message.add_query(Query::query(name.clone(), kind));
        let payload = message.to_vec().map_err(|_| invalid())?;
        // Share five seconds across all configured resolvers, reserving
        // the rest of CONNECT for opening the selected upstream.
        let attempt = (Duration::from_secs(5) / self.dns.len() as u32).min(Duration::from_secs(3));
        for &ip in &self.dns {
            let server = SocketAddr::new(ip, 53);
            let exchange = async {
                // CONNECT has no datagram channel. SOCKS UDP ASSOCIATE
                // would leave the authenticated TLS stream.
                if !self.tcp_dns {
                    let udp = self
                        .adapter
                        .dial_udp(&destination(server, Network::Udp))
                        .await
                        .map_err(|_| unreachable())?;
                    udp.write_packet(&payload, &server)
                        .await
                        .map_err(|_| unreachable())?;
                    let mut bytes = [0; 4096];
                    let (n, from) = udp
                        .read_packet(&mut bytes)
                        .await
                        .map_err(|_| unreachable())?;
                    if from != server {
                        return Err(invalid());
                    }
                    let response = Message::from_vec(&bytes[..n]).map_err(|_| invalid())?;
                    if !response.metadata.truncation {
                        return validate(&message, response);
                    }
                }
                let mut tcp = self
                    .adapter
                    .dial_tcp(&destination(server, Network::Tcp))
                    .await
                    .map_err(|_| unreachable())?;
                tcp.write_u16(payload.len() as u16).await?;
                tcp.write_all(&payload).await?;
                let mut reply = vec![0; tcp.read_u16().await? as usize];
                tcp.read_exact(&mut reply).await?;
                let response = Message::from_vec(&reply).map_err(|_| invalid())?;
                validate(&message, response)
            };
            if let Ok(Ok(reply)) = timeout(attempt, exchange).await {
                return Ok(reply);
            }
        }
        Err(unreachable())
    }

    async fn lookup(&self, name: &Name, kind: RecordType) -> io::Result<Vec<IpAddr>> {
        let reply = self.query(name, kind).await?;
        let mut owner = name;
        for _ in 0..=8 {
            let mut alias = None;
            let mut addresses = Vec::new();
            for record in reply.answers.iter().filter(|r| r.name == *owner) {
                if record.dns_class != DNSClass::IN {
                    return Err(invalid());
                }
                match &record.data {
                    RData::CNAME(target) if alias.is_none() => alias = Some(&target.0),
                    RData::CNAME(_) => return Err(invalid()),
                    data if data.record_type() == kind => {
                        addresses.push(data.ip_addr().ok_or_else(invalid)?)
                    }
                    _ => {}
                }
            }
            match alias {
                None => return Ok(addresses),
                Some(next) if addresses.is_empty() => owner = next,
                _ => return Err(invalid()),
            }
        }
        Err(invalid())
    }
}

fn validate(request: &Message, response: Message) -> io::Result<Message> {
    let meta = &response.metadata;
    if meta.id != request.metadata.id
        || meta.message_type != MessageType::Response
        || meta.op_code != OpCode::Query
        || meta.truncation
        || meta.response_code != ResponseCode::NoError
        || response.queries != request.queries
    {
        return Err(invalid());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_reply_identity_and_result() {
        let mut query = Message::query();
        query.add_query(Query::query(Name::root(), RecordType::SOA));
        let mut reply = query.clone();
        assert!(validate(&query, reply.clone()).is_err());
        reply.metadata.message_type = MessageType::Response;
        assert!(validate(&query, reply.clone()).is_ok());
        let mut wrong = reply.clone();
        wrong.metadata.id ^= 1;
        assert!(validate(&query, wrong).is_err());
        let mut wrong = reply.clone();
        wrong.queries.clear();
        assert!(validate(&query, wrong).is_err());
        reply.metadata.truncation = true;
        assert!(validate(&query, reply.clone()).is_err());
        reply.metadata.truncation = false;
        reply.metadata.response_code = ResponseCode::ServFail;
        assert!(validate(&query, reply).is_err());
    }

    #[tokio::test]
    async fn plaintext_peer_cannot_activate_tls_profiles() {
        let uuid = "UUID=01234567-89ab-4cde-abcd-0123456789ab";
        for (protocol, auth) in [
            ("VMess", uuid),
            ("VLESS", uuid),
            ("SOCKS5", "Username=generated\nPassword=generated-secret"),
            (
                "HTTP CONNECT",
                "Username=generated\nPassword=generated-secret",
            ),
        ] {
            let peer = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let raw = format!(
                "[{protocol}]\nEndpoint=192.0.2.1:443\nDNS=192.0.2.2\nServerName=edge.test\n{auth}"
            );
            let Profile::Proxy(mut profile) = Profile::parse(raw.as_bytes()).unwrap() else {
                panic!()
            };
            profile.endpoint = peer.local_addr().unwrap();
            let service =
                Service::attach(Profile::Proxy(profile), Route::bind().await.unwrap()).unwrap();
            let mut state = service.subscribe();
            let client = iptv_net::NetClient::new(iptv_net::NetConfig {
                tunnel: Some(service.route()),
                ..Default::default()
            })
            .unwrap();
            timeout(CONNECT, async {
                let (mut socket, _) = peer.accept().await.unwrap();
                // TLS handshake record. Keep the peer open until the client
                // has tried to use the pending route.
                assert_eq!(socket.read_u8().await.unwrap(), 0x16, "{protocol}");
                let request = || iptv_providers::HttpRequest::get("http://stream.test:8080/mock");
                assert!(client.fetch(request()).await.is_err());
                assert_eq!(service.state(), VpnState::Connecting);
                socket.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                drop(socket);
                let result = state
                    .wait_for(|s| *s != VpnState::Connecting)
                    .await
                    .unwrap();
                assert_eq!(*result, VpnState::Blocked, "{protocol}");
                drop(result);
                assert!(client.fetch(request()).await.is_err());
            })
            .await
            .unwrap();
        }
    }

    // experiments/meow-rs/proxies.py supplies the loopback inbounds.
    // Exercise construction unconditionally, including in offline unit CI.
    #[tokio::test]
    async fn proxy_profiles() {
        let fixture = std::env::var("PATINA_TEST_PROXY_PORTS").ok();
        let ports: Vec<u16> = fixture
            .as_deref()
            .unwrap_or("")
            .split_terminator(',')
            .map(|p| p.parse().unwrap())
            .collect();
        let uuid = "ServerName=edge.test\nUUID=01234567-89ab-4cde-abcd-0123456789ab";
        let login = "ServerName=edge.test\nUsername=generated\nPassword=generated-secret";
        let profiles = [
            ("VMess", uuid),
            ("VLESS", uuid),
            (
                "Hysteria2",
                "ServerName=edge.test\nPassword=generated-secret",
            ),
            ("SOCKS5", login),
            ("HTTP CONNECT", login),
            (
                "Shadowsocks",
                "Method=aes-128-gcm\nPassword=generated-secret",
            ),
            (
                "Shadowsocks",
                "Method=aes-256-gcm\nPassword=generated-secret",
            ),
            (
                "Shadowsocks",
                "Method=chacha20-ietf-poly1305\nPassword=generated-secret",
            ),
            (
                "Shadowsocks",
                "Method=2022-blake3-aes-128-gcm\nPassword=AQEBAQEBAQEBAQEBAQEBAQ==",
            ),
            (
                "Shadowsocks",
                "Method=2022-blake3-aes-256-gcm\nPassword=AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
            ),
            (
                "Shadowsocks",
                "Method=2022-blake3-chacha20-poly1305\nPassword=AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=",
            ),
        ];
        if fixture.is_some() {
            assert_eq!(ports.len(), profiles.len());
        }
        let mut running = Vec::new();
        for (i, (protocol, credential)) in profiles.iter().enumerate() {
            let port = ports.get(i).copied().unwrap_or(443);
            let raw =
                format!("[{protocol}]\nEndpoint=192.0.2.1:{port}\nDNS=192.0.2.2\n{credential}");
            let Profile::Proxy(mut p) = Profile::parse(raw.as_bytes()).unwrap() else {
                panic!()
            };
            p.endpoint.set_ip([127, 0, 0, 1].into());
            let pin = fixture.as_ref().map(|_| {
                let value = std::env::var("PATINA_TEST_PROXY_PIN").unwrap();
                std::array::from_fn(|j| u8::from_str_radix(&value[j * 2..j * 2 + 2], 16).unwrap())
            });
            let outbound = Outbound::proxy(p, pin).unwrap();
            if fixture.is_none() {
                continue;
            }
            let route = Route::bind().await.unwrap();
            let (tx, mut status) = watch::channel(VpnState::Connecting);
            let client = iptv_net::NetClient::new(iptv_net::NetConfig {
                tunnel: Some(route.clone()),
                ..Default::default()
            })
            .unwrap();
            let task = tokio::spawn(supervise(route, Arc::new(outbound), tx));
            let state = timeout(CONNECT, status.wait_for(|s| *s != VpnState::Connecting))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(*state, VpnState::Connected, "{protocol} DNS");
            drop(state);
            let request = iptv_providers::HttpRequest::get("http://stream.test:8080/mock");
            let response = timeout(CONNECT, client.fetch(request))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(response.body, b"patina");
            // Each response closes its connection. Force a new resolution on
            // the second visit and on the cross-origin redirect.
            let public = async |host: &str, path: &str| {
                let mut request =
                    iptv_providers::HttpRequest::get(format!("http://{host}.test:8080/{path}"));
                request.public_only = true;
                timeout(CONNECT, client.fetch(request)).await.unwrap()
            };
            for host in ["public", "six"] {
                assert_eq!(public(host, "mock").await.unwrap().body, b"patina");
            }
            for host in ["stream", "mixed", "dual", "empty"] {
                assert!(public(host, "mock").await.is_err(), "{protocol} {host}");
            }
            let rebind = format!("rebind{i}");
            assert_eq!(public(&rebind, "mock").await.unwrap().body, b"patina");
            assert!(public(&rebind, "mock").await.is_err());
            assert!(public("public", "jump").await.is_err());
            running.push((protocol, port, status, client, task));
            println!("{protocol} authenticated DNS and HTTP passed");
        }
        if running.is_empty() {
            return;
        }
        // Suspend all inbounds together. The fixture acknowledges the OS
        // process state before we observe each real heartbeat and reconnect.
        let mut control = TcpStream::connect(("127.0.0.1", 18082)).await.unwrap();
        for (command, expected) in [(b'-', VpnState::Blocked), (b'+', VpnState::Connected)] {
            control.write_u8(command).await.unwrap();
            assert_eq!(
                timeout(CONNECT, control.read_u8()).await.unwrap().unwrap(),
                command
            );
            timeout(Duration::from_secs(45), async {
                for (protocol, port, status, client, _) in &mut running {
                    status.wait_for(|state| *state == expected).await.unwrap();
                    let request = iptv_providers::HttpRequest::get("http://stream.test:8080/mock");
                    let result = timeout(CONNECT, client.fetch(request)).await.unwrap();
                    if expected == VpnState::Blocked {
                        assert!(result.is_err(), "{protocol} port {port} bypassed outage");
                    } else {
                        assert_eq!(result.unwrap().body, b"patina", "{protocol} port {port}");
                    }
                    println!("{protocol} port {port} {expected:?} passed");
                }
            })
            .await
            .unwrap();
        }
        for (_, _, _, _, task) in running {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        }
    }

    mod fake_adapter {
        use super::*;
        use hickory_proto::rr::{
            Record,
            rdata::{A, AAAA, CNAME, SOA, TXT},
        };
        use meow_common::{
            AdapterType, MeowError, ProxyConn, ProxyHealth, ProxyPacketConn, Result as MeowResult,
        };
        use std::{
            future::Future,
            net::{Ipv4Addr, Ipv6Addr},
            pin::Pin,
            sync::{
                Mutex,
                atomic::{AtomicBool, AtomicUsize, Ordering},
            },
            task::{Context, Poll},
        };
        use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};

        pub(super) struct DuplexConn(pub(super) DuplexStream);

        impl AsyncRead for DuplexConn {
            fn poll_read(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_read(cx, buf)
            }
        }

        impl AsyncWrite for DuplexConn {
            fn poll_write(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<io::Result<usize>> {
                Pin::new(&mut self.0).poll_write(cx, buf)
            }
            fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_flush(cx)
            }
            fn poll_shutdown(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<io::Result<()>> {
                Pin::new(&mut self.0).poll_shutdown(cx)
            }
        }

        impl ProxyConn for DuplexConn {}

        #[derive(Clone)]
        pub(super) enum UdpBehavior {
            Dns,
            Truncated,
            WrongSender,
            Malformed,
            Fail,
        }

        pub(super) struct FakeState {
            pub(super) healthy: AtomicBool,
            pub(super) session_reset: watch::Sender<()>,
            pub(super) tcp_dials: AtomicUsize,
            pub(super) fail_upstream_tcp: AtomicBool,
            pub(super) udp_by_server: Mutex<std::collections::HashMap<IpAddr, UdpBehavior>>,
            pub(super) records: Mutex<std::collections::HashMap<(String, RecordType), Vec<Record>>>,
        }

        impl FakeState {
            pub(super) fn new() -> Arc<Self> {
                Arc::new(Self {
                    healthy: AtomicBool::new(true),
                    session_reset: watch::Sender::new(()),
                    tcp_dials: AtomicUsize::new(0),
                    fail_upstream_tcp: AtomicBool::new(false),
                    udp_by_server: Mutex::new(std::collections::HashMap::new()),
                    records: Mutex::new(std::collections::HashMap::new()),
                })
            }

            pub(super) fn set_records(&self, host: &str, kind: RecordType, recs: Vec<Record>) {
                self.records
                    .lock()
                    .unwrap()
                    .insert((host.to_owned(), kind), recs);
            }

            fn build_dns_reply(&self, req_bytes: &[u8], truncated: bool) -> Option<Vec<u8>> {
                let req = Message::from_vec(req_bytes).ok()?;
                let query = req.queries.first()?;
                if query.query_type == RecordType::SOA && !self.healthy.load(Ordering::SeqCst) {
                    return None;
                }
                let mut resp = Message::response(req.metadata.id, OpCode::Query);
                resp.add_query(query.clone());
                resp.metadata.truncation = truncated;
                if query.query_type == RecordType::SOA {
                    resp.add_answer(Record::from_rdata(
                        Name::root(),
                        60,
                        RData::SOA(SOA::new(
                            Name::from_ascii("ns.test.").unwrap(),
                            Name::from_ascii("admin.test.").unwrap(),
                            1,
                            60,
                            60,
                            60,
                            60,
                        )),
                    ));
                } else {
                    let key = (query.name.to_ascii(), query.query_type);
                    if let Some(recs) = self.records.lock().unwrap().get(&key) {
                        for r in recs {
                            resp.add_answer(r.clone());
                        }
                    }
                }
                resp.to_vec().ok()
            }
        }

        pub(super) fn a_record(owner: &str, ip: Ipv4Addr) -> Record {
            Record::from_rdata(Name::from_ascii(owner).unwrap(), 60, RData::A(A(ip)))
        }

        pub(super) fn aaaa_record(owner: &str, ip: Ipv6Addr) -> Record {
            Record::from_rdata(Name::from_ascii(owner).unwrap(), 60, RData::AAAA(AAAA(ip)))
        }

        pub(super) fn cname_record(owner: &str, target: &str) -> Record {
            Record::from_rdata(
                Name::from_ascii(owner).unwrap(),
                60,
                RData::CNAME(CNAME(Name::from_ascii(target).unwrap())),
            )
        }

        pub(super) fn txt_record(owner: &str, text: &str) -> Record {
            Record::from_rdata(
                Name::from_ascii(owner).unwrap(),
                60,
                RData::TXT(TXT::try_new([text.as_bytes()].into_iter()).unwrap()),
            )
        }

        struct FakeUdp {
            state: Arc<FakeState>,
            server: SocketAddr,
            reply: Mutex<Option<(Vec<u8>, SocketAddr)>>,
        }

        impl ProxyPacketConn for FakeUdp {
            fn read_packet<'life0, 'life1, 'async_trait>(
                &'life0 self,
                buf: &'life1 mut [u8],
            ) -> Pin<Box<dyn Future<Output = MeowResult<(usize, SocketAddr)>> + Send + 'async_trait>>
            where
                'life0: 'async_trait,
                'life1: 'async_trait,
                Self: 'async_trait,
            {
                let item = self.reply.lock().unwrap().take();
                Box::pin(async move {
                    let (bytes, from) =
                        item.ok_or_else(|| MeowError::Other("no udp reply".into()))?;
                    let n = bytes.len().min(buf.len());
                    buf[..n].copy_from_slice(&bytes[..n]);
                    Ok((n, from))
                })
            }

            fn write_packet<'life0, 'life1, 'life2, 'async_trait>(
                &'life0 self,
                buf: &'life1 [u8],
                addr: &'life2 SocketAddr,
            ) -> Pin<Box<dyn Future<Output = MeowResult<usize>> + Send + 'async_trait>>
            where
                'life0: 'async_trait,
                'life1: 'async_trait,
                'life2: 'async_trait,
                Self: 'async_trait,
            {
                let behavior = self
                    .state
                    .udp_by_server
                    .lock()
                    .unwrap()
                    .get(&self.server.ip())
                    .cloned()
                    .unwrap_or(UdpBehavior::Dns);
                let len = buf.len();
                let target = *addr;
                let outcome = match behavior {
                    UdpBehavior::Fail => Err(MeowError::Other("udp write failed".into())),
                    UdpBehavior::Malformed => {
                        *self.reply.lock().unwrap() = Some((vec![0xff, 0x00], target));
                        Ok(len)
                    }
                    UdpBehavior::WrongSender => {
                        if let Some(reply) = self.state.build_dns_reply(buf, false) {
                            let wrong =
                                SocketAddr::new(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 99)), 53);
                            *self.reply.lock().unwrap() = Some((reply, wrong));
                        }
                        Ok(len)
                    }
                    UdpBehavior::Truncated => {
                        if let Some(reply) = self.state.build_dns_reply(buf, true) {
                            *self.reply.lock().unwrap() = Some((reply, target));
                        }
                        Ok(len)
                    }
                    UdpBehavior::Dns => {
                        if let Some(reply) = self.state.build_dns_reply(buf, false) {
                            *self.reply.lock().unwrap() = Some((reply, target));
                        }
                        Ok(len)
                    }
                };
                Box::pin(async move { outcome })
            }

            fn local_addr(&self) -> MeowResult<SocketAddr> {
                Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            }

            fn close(&self) -> MeowResult<()> {
                Ok(())
            }
        }

        pub(super) struct FakeAdapter {
            pub(super) state: Arc<FakeState>,
            health: ProxyHealth,
        }

        impl FakeAdapter {
            pub(super) fn new(state: Arc<FakeState>) -> Self {
                Self {
                    state,
                    health: ProxyHealth::new(),
                }
            }
        }

        impl ProxyAdapter for FakeAdapter {
            fn name(&self) -> &str {
                "fake"
            }
            fn adapter_type(&self) -> AdapterType {
                AdapterType::Direct
            }
            fn addr(&self) -> &str {
                "127.0.0.1:0"
            }
            fn support_udp(&self) -> bool {
                true
            }
            fn dial_tcp<'life0, 'life1, 'async_trait>(
                &'life0 self,
                metadata: &'life1 Metadata,
            ) -> Pin<Box<dyn Future<Output = MeowResult<Box<dyn ProxyConn>>> + Send + 'async_trait>>
            where
                'life0: 'async_trait,
                'life1: 'async_trait,
                Self: 'async_trait,
            {
                let state = self.state.clone();
                let dst_port = metadata.dst_port;
                state.tcp_dials.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if dst_port == 53 {
                        let (client, mut server) = tokio::io::duplex(4096);
                        tokio::spawn(async move {
                            let Ok(len) = server.read_u16().await else {
                                return;
                            };
                            let mut req = vec![0u8; len as usize];
                            if server.read_exact(&mut req).await.is_err() {
                                return;
                            }
                            if let Some(resp) = state.build_dns_reply(&req, false) {
                                let _ = server.write_u16(resp.len() as u16).await;
                                let _ = server.write_all(&resp).await;
                            }
                        });
                        return Ok(Box::new(DuplexConn(client)) as Box<dyn ProxyConn>);
                    }
                    if state.fail_upstream_tcp.load(Ordering::SeqCst) {
                        return Err(MeowError::Other("upstream tcp refused".into()));
                    }
                    let (client, mut server) = tokio::io::duplex(4096);
                    tokio::spawn(async move {
                        let mut buf = [0u8; 1024];
                        let _ = server.read(&mut buf).await;
                        let _ = server
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\npatina",
                            )
                            .await;
                    });
                    Ok(Box::new(DuplexConn(client)) as Box<dyn ProxyConn>)
                })
            }

            fn dial_udp<'life0, 'life1, 'async_trait>(
                &'life0 self,
                metadata: &'life1 Metadata,
            ) -> Pin<
                Box<
                    dyn Future<Output = MeowResult<Box<dyn ProxyPacketConn>>> + Send + 'async_trait,
                >,
            >
            where
                'life0: 'async_trait,
                'life1: 'async_trait,
                Self: 'async_trait,
            {
                let state = self.state.clone();
                let ip = metadata.dst_ip.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
                let server = SocketAddr::new(ip, metadata.dst_port);
                Box::pin(async move {
                    Ok(Box::new(FakeUdp {
                        state,
                        server,
                        reply: Mutex::new(None),
                    }) as Box<dyn ProxyPacketConn>)
                })
            }

            fn reset_sessions(&self) {
                self.state.session_reset.send_replace(());
            }

            fn health(&self) -> &ProxyHealth {
                &self.health
            }
        }
    }

    #[tokio::test]
    async fn wireguard_construction_service_start_and_proxy_validation() {
        use std::net::{Ipv4Addr, Ipv6Addr};
        use zeroize::Zeroizing;

        let make_wg = |ipv6: Option<Ipv6Addr>| wireguard::Profile {
            private_key: Zeroizing::new([7u8; 32]),
            public_key: [9u8; 32],
            preshared_key: Some(Zeroizing::new([3u8; 32])),
            endpoint: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10)), 51820),
            ipv4: Ipv4Addr::new(10, 64, 0, 2),
            ipv6,
            dns: vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 53))],
            mtu: 1280,
            keepalive: 25,
        };

        let v4_only = Outbound::wireguard(make_wg(None)).unwrap();
        assert!(!v4_only.ipv6);
        assert!(!v4_only.tcp_dns);

        let dual = Outbound::wireguard(make_wg(Some("fd00::2".parse().unwrap()))).unwrap();
        assert!(dual.ipv6);
        assert!(!dual.tcp_dns);

        let mut service = Service::start(make_wg(None)).await.unwrap();
        assert_eq!(service.state(), VpnState::Connecting);
        service.task.abort();
        let _ = (&mut service.task).await;
        assert_eq!(service.state(), VpnState::Blocked);

        // Hysteria2 accepts a certificate pin fingerprint.
        let hy2_raw = b"[Hysteria2]\nEndpoint=192.0.2.1:443\nDNS=192.0.2.2\nServerName=edge.test\nPassword=generated-secret\n";
        let Profile::Proxy(hy2) = Profile::parse(hy2_raw).unwrap() else {
            panic!("expected proxy profile");
        };
        assert!(Outbound::proxy(hy2, Some([0xab; 32])).is_ok());

        // TLS-requiring proxies without ServerName fail with InvalidData.
        for raw in [
            b"[SOCKS5]\nEndpoint=192.0.2.1:443\nDNS=192.0.2.2\nServerName=edge.test\n".as_slice(),
            b"[HTTP CONNECT]\nEndpoint=192.0.2.1:443\nDNS=192.0.2.2\nServerName=edge.test\n",
            b"[VLESS]\nEndpoint=192.0.2.1:443\nDNS=192.0.2.2\nServerName=edge.test\nUUID=01234567-89ab-4cde-abcd-0123456789ab\n",
            b"[VMess]\nEndpoint=192.0.2.1:443\nDNS=192.0.2.2\nServerName=edge.test\nUUID=01234567-89ab-4cde-abcd-0123456789ab\n",
        ] {
            let Profile::Proxy(mut p) = Profile::parse(raw).unwrap() else {
                panic!("expected proxy profile");
            };
            p.server_name = None;
            assert_eq!(
                Outbound::proxy(p, None).err().map(|e| e.kind()),
                Some(io::ErrorKind::InvalidData)
            );
        }
    }

    #[tokio::test]
    async fn dns_query_covers_udp_failover_truncation_tcp_fallback_and_tcp_only() {
        use fake_adapter::{FakeAdapter, FakeState, UdpBehavior, a_record};
        use std::net::Ipv4Addr;

        let dns1 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
        let dns2 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 2));
        let dns3 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 3));
        let dns4 = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 4));
        let state = FakeState::new();
        state.set_records(
            "stream.test.",
            RecordType::A,
            vec![a_record("stream.test.", Ipv4Addr::new(93, 184, 216, 34))],
        );
        {
            let mut map = state.udp_by_server.lock().unwrap();
            map.insert(dns1, UdpBehavior::Fail);
            map.insert(dns2, UdpBehavior::WrongSender);
            map.insert(dns3, UdpBehavior::Malformed);
            map.insert(dns4, UdpBehavior::Truncated);
        }
        let outbound = Outbound {
            adapter: Box::new(FakeAdapter::new(state.clone())),
            dns: vec![dns1, dns2, dns3, dns4],
            ipv6: true,
            tcp_dns: false,
        };
        let name = Name::from_ascii("stream.test.").unwrap();
        let reply = outbound.query(&name, RecordType::A).await.unwrap();
        assert_eq!(reply.answers.len(), 1);
        assert!(
            state.tcp_dials.load(std::sync::atomic::Ordering::SeqCst) >= 1,
            "truncated UDP reply must fall back to TCP DNS"
        );

        // tcp_dns skips UDP entirely and uses TCP directly.
        let tcp_outbound = Outbound {
            adapter: Box::new(FakeAdapter::new(state.clone())),
            dns: vec![dns1],
            ipv6: true,
            tcp_dns: true,
        };
        assert_eq!(
            tcp_outbound
                .query(&name, RecordType::A)
                .await
                .unwrap()
                .answers
                .len(),
            1
        );

        // When all resolvers fail, query returns NetworkUnreachable.
        let broken = Outbound {
            adapter: Box::new(FakeAdapter::new(state)),
            dns: vec![dns1, dns2, dns3],
            ipv6: true,
            tcp_dns: false,
        };
        assert_eq!(
            broken.query(&name, RecordType::A).await.unwrap_err().kind(),
            io::ErrorKind::NetworkUnreachable
        );
    }

    #[tokio::test]
    async fn dns_lookup_follows_cnames_and_rejects_malformed_answers() {
        use fake_adapter::{
            FakeAdapter, FakeState, a_record, aaaa_record, cname_record, txt_record,
        };
        use std::net::{Ipv4Addr, Ipv6Addr};

        let dns = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10));
        let state = FakeState::new();
        let outbound = Outbound {
            adapter: Box::new(FakeAdapter::new(state.clone())),
            dns: vec![dns],
            ipv6: true,
            tcp_dns: false,
        };

        // CNAME chain with an ignored TXT record at the leaf resolves to A.
        state.set_records(
            "alias.test.",
            RecordType::A,
            vec![
                cname_record("alias.test.", "target.test."),
                txt_record("target.test.", "ignored"),
                a_record("target.test.", Ipv4Addr::new(93, 184, 216, 34)),
            ],
        );
        let addrs = outbound
            .lookup(&Name::from_ascii("alias.test.").unwrap(), RecordType::A)
            .await
            .unwrap();
        assert_eq!(addrs, vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))]);

        // AAAA lookup resolves IPv6.
        let v6: Ipv6Addr = "2001:db8::42".parse().unwrap();
        state.set_records(
            "v6.test.",
            RecordType::AAAA,
            vec![aaaa_record("v6.test.", v6)],
        );
        assert_eq!(
            outbound
                .lookup(&Name::from_ascii("v6.test.").unwrap(), RecordType::AAAA)
                .await
                .unwrap(),
            vec![IpAddr::V6(v6)]
        );

        // Non-IN class record is rejected.
        let mut chaos = a_record("chaos.test.", Ipv4Addr::new(93, 184, 216, 34));
        chaos.dns_class = DNSClass::CH;
        state.set_records("chaos.test.", RecordType::A, vec![chaos]);
        assert_eq!(
            outbound
                .lookup(&Name::from_ascii("chaos.test.").unwrap(), RecordType::A)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        // Duplicate CNAME for the same owner is rejected.
        state.set_records(
            "dup.test.",
            RecordType::A,
            vec![
                cname_record("dup.test.", "a.test."),
                cname_record("dup.test.", "b.test."),
            ],
        );
        assert_eq!(
            outbound
                .lookup(&Name::from_ascii("dup.test.").unwrap(), RecordType::A)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        // Mixed CNAME and A for the same owner is rejected.
        state.set_records(
            "mix.test.",
            RecordType::A,
            vec![
                cname_record("mix.test.", "a.test."),
                a_record("mix.test.", Ipv4Addr::new(93, 184, 216, 34)),
            ],
        );
        assert_eq!(
            outbound
                .lookup(&Name::from_ascii("mix.test.").unwrap(), RecordType::A)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );

        // CNAME chain deeper than 8 hops is rejected.
        let mut loop_recs = Vec::new();
        for i in 0..10 {
            loop_recs.push(cname_record(
                &format!("h{i}.test."),
                &format!("h{}.test.", i + 1),
            ));
        }
        state.set_records("h0.test.", RecordType::A, loop_recs);
        assert_eq!(
            outbound
                .lookup(&Name::from_ascii("h0.test.").unwrap(), RecordType::A)
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[tokio::test]
    async fn supervise_serves_name_and_ip_requests_handles_outage_and_reconnects() {
        use fake_adapter::{FakeAdapter, FakeState, a_record, aaaa_record};
        use std::net::{Ipv4Addr, Ipv6Addr};
        use std::sync::atomic::Ordering;

        let dns = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 10));
        let state = FakeState::new();
        state.set_records(
            "public.test.",
            RecordType::A,
            vec![a_record("public.test.", Ipv4Addr::new(93, 184, 216, 34))],
        );
        state.set_records(
            "v6only.test.",
            RecordType::AAAA,
            vec![aaaa_record(
                "v6only.test.",
                "2606:2800:220:1:248:1893:25c8:1946"
                    .parse::<Ipv6Addr>()
                    .unwrap(),
            )],
        );
        state.set_records(
            "private.test.",
            RecordType::A,
            vec![a_record("private.test.", Ipv4Addr::new(10, 0, 0, 5))],
        );

        let route = Route::bind().await.unwrap();
        let outbound = Arc::new(Outbound {
            adapter: Box::new(FakeAdapter::new(state.clone())),
            dns: vec![dns],
            ipv6: false,
            tcp_dns: false,
        });
        let (tx, mut status) = watch::channel(VpnState::Connecting);
        let task = tokio::spawn(supervise_with_intervals(
            route.clone(),
            outbound,
            tx,
            Duration::from_millis(15),
            Duration::from_millis(15),
        ));

        let cur = timeout(CONNECT, status.wait_for(|s| *s == VpnState::Connected))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*cur, VpnState::Connected);
        drop(cur);

        let client = iptv_net::NetClient::new(iptv_net::NetConfig {
            tunnel: Some(route),
            ..Default::default()
        })
        .unwrap();

        // 1. Hostname resolution + HTTP relay through serve().
        let mut req = iptv_providers::HttpRequest::get("http://public.test:8080/mock");
        req.public_only = true;
        let resp = client.fetch(req).await.unwrap();
        assert_eq!(resp.body, b"patina");

        // 2. Literal IP target (Target::Address).
        let ip_resp = client
            .fetch(iptv_providers::HttpRequest::get(
                "http://93.184.216.34:8080/mock",
            ))
            .await
            .unwrap();
        assert_eq!(ip_resp.body, b"patina");

        // 3. IPv6-only target is filtered out when ipv6 == false -> unreachable.
        assert!(
            client
                .fetch(iptv_providers::HttpRequest::get(
                    "http://v6only.test:8080/mock"
                ))
                .await
                .is_err()
        );

        // 4. Private IP rejected when public_only == true.
        let mut priv_req = iptv_providers::HttpRequest::get("http://private.test:8080/mock");
        priv_req.public_only = true;
        assert!(client.fetch(priv_req).await.is_err());

        // 5. Upstream dial_tcp failure propagates as request error.
        state.fail_upstream_tcp.store(true, Ordering::SeqCst);
        assert!(
            client
                .fetch(iptv_providers::HttpRequest::get(
                    "http://public.test:8080/mock"
                ))
                .await
                .is_err()
        );
        state.fail_upstream_tcp.store(false, Ordering::SeqCst);

        // 6. Trigger a heartbeat outage and wait for recovery.
        // Blocked is published before the supervisor drains streams and resets sessions.
        let mut reset = state.session_reset.subscribe();
        state.healthy.store(false, Ordering::SeqCst);
        let blocked = timeout(CONNECT, status.wait_for(|s| *s == VpnState::Blocked))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*blocked, VpnState::Blocked);
        drop(blocked);
        timeout(CONNECT, reset.changed())
            .await
            .expect("outage must call reset_sessions")
            .unwrap();

        state.healthy.store(true, Ordering::SeqCst);
        let reconnected = timeout(CONNECT, status.wait_for(|s| *s == VpnState::Connected))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*reconnected, VpnState::Connected);
        drop(reconnected);

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }
}
