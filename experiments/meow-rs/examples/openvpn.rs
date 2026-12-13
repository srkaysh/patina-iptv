//! OpenVPN 3 Core with Meow's userspace TCP and UDP stack. Run via openvpn.sh.
#[path = "../src/fixture.rs"]
mod fixture;
use fixture::{Check, LIMIT, ORIGIN, SAMPLE};
use iptv_import::BodyStream;
use meow_wgstack::{
    ChannelDevice,
    outbound::{OutboundStack, TcpDialReply},
};
use openvpn_connect::{
    Client, Config, EventHandler, ExternalTun, ExternalTunConfig, ExternalTunInfo, ExternalTunIo,
    ExternalTunStartConfig,
};
use tokio::sync::{mpsc, oneshot};

use std::time::{Duration, Instant};

struct Handler {
    ready: std::sync::mpsc::SyncSender<ExternalTunIo>,
    packets: mpsc::Sender<Vec<u8>>,
    closed: mpsc::Sender<()>,
}

impl EventHandler for Handler {
    fn event(&self, e: openvpn_connect::Event) {
        eprintln!("OpenVPN {}", e.name);
    }
    fn external_tun(&self) -> Option<&dyn ExternalTun> {
        Some(self)
    }
}
impl ExternalTun for Handler {
    fn configure(&self, c: &ExternalTunConfig) -> bool {
        c.layer == 3
    }
    fn start(&self, c: &ExternalTunStartConfig, io: ExternalTunIo) {
        // The fixture has one fixed interface. Reject any other push.
        if !c.options.contains("ifconfig 10.73.5.2 255.255.255.0")
            || !c.options.contains("dhcp-option DNS 10.73.5.1")
        {
            return;
        }
        if io
            .pre_tun_config()
            .and_then(|_| io.pre_route_config())
            .and_then(|_| io.connected())
            .is_err()
        {
            return;
        }
        let _ = self.ready.try_send(io);
    }
    fn stop(&self) {
        let _ = self.closed.try_send(());
    }
    fn send(&self, packet: &[u8]) -> bool {
        // Never block Core's callback thread on a stalled stream.
        self.packets.try_send(packet.to_vec()).is_ok()
    }
    fn info(&self) -> ExternalTunInfo {
        ExternalTunInfo {
            name: "fixture".into(),
            vpn_ipv4: "10.73.5.2".into(),
            mtu: 1400,
            ..Default::default()
        }
    }
}
fn main() -> Check {
    let (ready, rx) = std::sync::mpsc::sync_channel(1);
    let (closed, stopped) = mpsc::channel(1);
    let (packets, incoming) = mpsc::channel(256);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "runtime")?;
    let port = std::env::args().nth(1).unwrap().parse::<u16>().unwrap();
    let protocol = match std::env::args().nth(2).as_deref() {
        None => "udp",
        Some("tcp") => "tcp-client",
        _ => return Err("unknown fixture transport"),
    };
    let mut profile = format!(
        "client\ndev tun\nproto {protocol}\nremote 127.0.0.1 {port}\nnobind\nremote-cert-tls server\nverify-x509-name server.test name\ndata-ciphers AES-256-GCM\n"
    );
    for (tag, file) in [
        ("ca", "ca.crt"),
        ("cert", "client.crt"),
        ("key", "client.key"),
    ] {
        profile.push_str(&format!(
            "<{tag}>\n{}</{tag}>\n",
            std::fs::read_to_string(file).unwrap()
        ));
    }
    let client = Client::new(Handler {
        ready,
        packets,
        closed,
    })
    .unwrap();
    let info = client
        .evaluate(&Config::new(profile))
        .unwrap_or_else(|_| panic!("profile evaluation"));
    assert_eq!(info.remote_host, "127.0.0.1");
    println!("parsed profile");
    let c = client.clone();
    let thread = std::thread::spawn(move || c.connect());
    let checks = rx
        .recv_timeout(Duration::from_secs(8))
        .map_err(|_| "OpenVPN session startup")
        .and_then(|io| rt.block_on(exercise(io, incoming, stopped)));
    client.stop();
    let result = thread
        .join()
        .map_err(|_| "connection thread")?
        .map_err(|_| "OpenVPN session")?;
    if !result.status.is_empty() {
        return Err("connection status");
    }
    println!("OpenVPN session stopped and joined");
    checks
}

fn stack() -> (OutboundStack, ChannelDevice) {
    use inner_stack::{
        iface::{Config, Interface},
        time::Instant,
        wire::{HardwareAddress, IpAddress, IpCidr},
    };
    use meow_wgstack::outbound::OutboundConfig;
    let mut dev = ChannelDevice::new_capped(1400, 8, 16384);
    let now = Instant::from_millis(0);
    let mut iface = Interface::new(Config::new(HardwareAddress::Ip), &mut dev, now);
    let src = IpAddress::v4(10, 73, 5, 2);
    iface.update_ip_addrs(|ips| ips.push(IpCidr::new(src, 24)).unwrap());
    let stack = OutboundStack::new(
        iface,
        OutboundConfig {
            label: "openvpn",
            name: "fixture".into(),
            tcp_socket_buf: 65536,
            inner_mtu: 1400,
            src_v4: Some(src),
            src_v6: None,
            max_tcp: Some(8),
            max_udp: Some(1),
            udp_max_payload_v4: None,
            udp_max_payload_v6: None,
            udp_close_reaps: true,
        },
    );
    (stack, dev)
}

async fn exercise(
    io: ExternalTunIo,
    incoming: mpsc::Receiver<Vec<u8>>,
    mut stopped: mpsc::Receiver<()>,
) -> Check {
    let (mut stack, dev) = stack();
    let (tx, rx) = oneshot::channel();
    stack.udp_bind(
        std::sync::Arc::new(vec!["10.73.5.1/32".parse().unwrap()]),
        true,
        false,
        tx,
    );
    let dns = rx
        .await
        .map_err(|_| "UDP bind reply")?
        .map_err(|_| "UDP bind")?;
    let (dials, requests) = mpsc::channel::<TcpDialReply>(1);
    let route = iptv_net::tunnel::Route::bind().await.map_err(|_| "bind")?;
    let root = "http://stream.test:8080";
    let client = fixture::probe_client(Some(&route))?;
    let dial = async || {
        let (tx, rx) = oneshot::channel();
        dials.send(tx).await.map_err(|_| "stack closed")?;
        rx.await
            .map_err(|_| "dial cancelled")?
            .map_err(|_| "TCP dial")
    };
    let checks = async {
        let mut restricted = iptv_providers::HttpRequest::get(format!("{root}/bytes/{SAMPLE}"));
        restricted.public_only = true;
        if client.fetch(restricted).await.is_ok() {
            return Err("private DNS accepted");
        }

        let response = client
            .fetch(iptv_providers::HttpRequest::get(format!(
                "{root}/bytes/{SAMPLE}"
            )))
            .await
            .map_err(|_| "download")?;
        if response.status != 200
            || response.body.len() != SAMPLE
            || response.body.iter().any(|b| *b != 0x5a)
        {
            return Err("incorrect download");
        }
        println!("tunneled DNS and 4 MiB HTTP body verified");
        fixture::media(&fixture::probe_client(None)?, root, Some(&route)).await?;
        println!("OpenVPN playback, Cast and recording verified");
        let mut stream = client
            .fetch_stream(iptv_providers::HttpRequest::get(format!(
                "{root}/bytes/134217728"
            )))
            .await
            .map_err(|_| "loss setup")?;
        let first = stream
            .body
            .next_chunk()
            .await
            .map_err(|_| "loss setup read")?
            .ok_or("empty body")?;
        if stream.status != 200 || first.is_empty() || first.iter().any(|&b| b != 0x5a) {
            return Err("bad initial chunk");
        }
        let start = Instant::now();
        dns.write_packet(b"fixture-interrupt", &(ORIGIN, 53).into())
            .await
            .map_err(|_| "interruption trigger")?;
        while let Ok(chunk) = stream.body.next_chunk().await {
            if chunk.is_none() {
                return Err("truncated transfer succeeded");
            }
        }
        println!("active stream failed after {:?}", start.elapsed());
        let deadline = Duration::from_secs(2);
        let (dns_result, tcp_result) = tokio::join!(
            tokio::time::timeout(deadline, fixture::verify_dns(dns.as_ref())),
            tokio::time::timeout(deadline, async {
                let (tx, rx) = oneshot::channel();
                dials.send(tx).await.ok()?;
                rx.await.ok()?.ok()
            })
        );
        if matches!(dns_result, Ok(Ok(_))) || matches!(tcp_result, Ok(Some(_))) {
            return Err("fresh request after loss");
        }
        println!(
            "after loss: DNS timed out={}, TCP timed out={}",
            dns_result.is_err(),
            tcp_result.is_err()
        );
        Ok(())
    };
    // Retire the per-session listener and streams when Core reports the tunnel gone.
    // Silent UDP loss instead exercises the HTTP read deadline.
    let transport = async {
        tokio::select! {
            _ = stopped.recv() => Ok(()),
            result = pump(io, stack, dev, incoming, requests) => result,
            result = fixture::serve(&route,dial,async || fixture::verify_dns(dns.as_ref()).await) => result,
        }
    };
    let run = async {
        tokio::pin!(checks);
        tokio::select! {
            result = &mut checks => result,
            result = transport => { result?; checks.await }
        }
    };
    tokio::select! {
        result = run => result,
        _ = tokio::time::sleep(LIMIT) => Err("OpenVPN exercise deadline"),
    }
}

async fn pump(
    io: ExternalTunIo,
    mut stack: OutboundStack,
    mut dev: ChannelDevice,
    mut incoming: mpsc::Receiver<Vec<u8>>,
    mut requests: mpsc::Receiver<TcpDialReply>,
) -> Check {
    let start = Instant::now();
    let wake = stack.wake();
    loop {
        let now = inner_stack::time::Instant::from_micros(start.elapsed().as_micros() as i64);
        let mut bytes = 0;
        stack.service_sockets(&mut dev, LIMIT, &mut bytes, &mut |_| {});
        stack.poll_stack(&mut dev, now, &mut |_| {});
        stack.service_sockets(&mut dev, LIMIT, &mut bytes, &mut |_| {});
        while let Some(packet) = dev.tx_queue.pop_front() {
            io.receive(&packet).map_err(|_| "session closed")?;
            dev.return_tx_buf(packet);
        }
        let delay = stack.poll_delay(now).unwrap_or(LIMIT);
        tokio::select! {
            packet = incoming.recv() => dev.push_rx(packet.ok_or("ingress closed")?.into()),
            dial = requests.recv() => stack.dial_tcp((ORIGIN, 8080).into(), "fixture".into(), dial.ok_or("dial queue closed")?),
            _ = wake.notified() => {},
            _ = tokio::time::sleep(delay) => {},
        }
    }
}
