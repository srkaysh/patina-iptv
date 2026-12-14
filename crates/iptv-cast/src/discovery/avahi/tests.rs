//! A private message bus and generated services exercise Avahi's asynchronous API.
use super::*;
use dbus::{
    Message,
    channel::{Channel, Sender},
};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
};

struct Bus(Child);
impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn connection(address: &str) -> Connection {
    let mut channel = Channel::open_private(address).unwrap();
    channel.register().unwrap();
    channel.into()
}

fn private_bus() -> (Bus, String) {
    let mut bus = Bus(Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap());
    let mut address = String::new();
    BufReader::new(bus.0.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    (bus, address.trim().to_owned())
}

#[test]
fn an_unavailable_avahi_service_returns_an_error() {
    let (_bus, address) = private_bus();
    assert!(
        browse(
            &connection(&address),
            Instant::now() + Duration::from_secs(2)
        )
        .is_err()
    );
}

#[test]
fn public_discovery_keeps_early_avahi_signals_and_filters_unusable_services() {
    const CHILD: &str = "PATINA_CAST_DISCOVERY_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let receivers = runtime.block_on(crate::discovery::discover()).unwrap();
        assert_eq!(receivers.len(), 2);
        for (index, tv) in receivers.iter().enumerate() {
            assert_eq!(tv.name, "Test TV");
            assert_eq!(tv.id.as_deref(), Some("generated-tv"));
            assert_eq!(tv.address, ([127, 0, 0, index as u8 + 1], 8009).into());
        }
        return;
    }
    let (_bus, address) = private_bus();
    let server = connection(&address);
    server.request_name(AVAHI, false, true, false).unwrap();
    let worker = std::thread::spawn(move || {
        let mut resolved = 0;
        while resolved < 5 {
            let m = server
                .channel()
                .blocking_pop_message(Duration::from_secs(5))
                .unwrap()
                .expect("generated method call");
            if m.interface().as_deref() != Some(SERVER) {
                continue;
            }
            match m.member().as_deref() {
                Some("ServiceBrowserNew") => {
                    let path = Path::new("/browser").unwrap();
                    server
                        .send(Message::new_signal(&*path, BROWSER, "CacheExhausted").unwrap())
                        .unwrap();
                    server
                        .send(
                            Message::new_signal(&*path, BROWSER, "ItemNew")
                                .unwrap()
                                .append3(1_i32, 1_i32, "IPv6 only")
                                .append3(SERVICE, "local", 0_u32),
                        )
                        .unwrap();
                    for (name, link, event) in [
                        ("Test TV", 1, "ItemNew"),
                        ("Test TV", 2, "ItemNew"),
                        ("Test speaker", 1, "ItemNew"),
                        ("Bad address", 1, "ItemNew"),
                        ("Resolution failed", 1, "ItemNew"),
                        ("Removed", 1, "ItemNew"),
                        ("Removed", 1, "ItemRemove"),
                    ] {
                        let signal = Message::new_signal(&*path, BROWSER, event)
                            .unwrap()
                            .append3(link, IPV4, name)
                            .append3(SERVICE, "local", 0_u32);
                        server.send(signal).unwrap();
                    }
                    server
                        .send(Message::new_signal(&*path, BROWSER, "AllForNow").unwrap())
                        .unwrap();
                    server.send(m.method_return().append1(path)).unwrap();
                }
                Some("ServiceResolverNew") => {
                    let (link, _, name, _, _, aprotocol, _): (
                        i32,
                        i32,
                        String,
                        String,
                        String,
                        i32,
                        u32,
                    ) = m.read_all().unwrap();
                    assert_eq!(aprotocol, IPV4);
                    assert_ne!(name, "Removed");
                    let path = Path::new(format!("/resolve{resolved}")).unwrap();
                    resolved += 1;
                    if name == "Resolution failed" {
                        server
                            .send(Message::new_signal(&*path, RESOLVER, "Failure").unwrap())
                            .unwrap();
                        server.send(m.method_return().append1(path)).unwrap();
                        continue;
                    }
                    let cap = if name == "Test speaker" {
                        "ca=4"
                    } else {
                        "ca=5"
                    };
                    let txt = vec![
                        format!("fn={name}").into_bytes(),
                        cap.as_bytes().to_vec(),
                        b"id=generated-tv".to_vec(),
                    ];
                    let ip = if name == "Bad address" {
                        "invalid".into()
                    } else {
                        format!("127.0.0.{link}")
                    };
                    let found = Message::new_signal(&*path, RESOLVER, "Found")
                        .unwrap()
                        .append3(link, IPV4, name)
                        .append3(SERVICE, "local", "test.local")
                        .append3(IPV4, ip, 8009_u16)
                        .append2(txt, 0_u32);
                    server.send(found).unwrap();
                    server.send(m.method_return().append1(path)).unwrap();
                }
                other => panic!("unexpected Avahi request {other:?}"),
            }
        }
        server.channel().flush();
    });
    // libdbus reads the system bus address from the environment. Use a child so
    // every other test keeps its own process environment.
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            concat!(
                module_path!(),
                "::public_discovery_keeps_early_avahi_signals_and_filters_unusable_services"
            )
            .split_once("::")
            .unwrap()
            .1,
        ])
        .env(CHILD, "1")
        .env("DBUS_SYSTEM_BUS_ADDRESS", address)
        .output()
        .unwrap();
    worker.join().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "public discovery failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(feature = "airplay")]
#[test]
fn airplay_avahi_browse_resolves_ipv4_and_ipv6_services() {
    let (_bus, address) = private_bus();
    let server = connection(&address);
    server.request_name(AVAHI, false, true, false).unwrap();
    let worker = std::thread::spawn(move || {
        let mut resolved = 0;
        while resolved < 2 {
            let m = server
                .channel()
                .blocking_pop_message(Duration::from_secs(5))
                .unwrap()
                .expect("generated method call");
            if m.interface().as_deref() != Some(SERVER) {
                continue;
            }
            match m.member().as_deref() {
                Some("ServiceBrowserNew") => {
                    let path = Path::new("/airplay_browser").unwrap();
                    for protocol in [IPV4, IPV6] {
                        let signal = Message::new_signal(&*path, BROWSER, "ItemNew")
                            .unwrap()
                            .append3(2_i32, protocol, "Generated AirPlay")
                            .append3(AIRPLAY_SERVICE, "local", 0_u32);
                        server.send(signal).unwrap();
                    }
                    server
                        .send(Message::new_signal(&*path, BROWSER, "AllForNow").unwrap())
                        .unwrap();
                    server.send(m.method_return().append1(path)).unwrap();
                }
                Some("ServiceResolverNew") => {
                    let (link, protocol, name): (i32, i32, String) = m.read3().unwrap();
                    let path = Path::new(format!("/airplay_resolve{resolved}")).unwrap();
                    resolved += 1;
                    let ip = if protocol == IPV6 {
                        "fe80::10"
                    } else {
                        "192.0.2.10"
                    };
                    let txt = vec![
                        b"deviceid=02:AA:BB:CC:DD:EE".to_vec(),
                        b"flags=0x4".to_vec(),
                    ];
                    let found = Message::new_signal(&*path, RESOLVER, "Found")
                        .unwrap()
                        .append3(link, protocol, name)
                        .append3(AIRPLAY_SERVICE, "local", "airplay.local")
                        .append3(protocol, ip, 7000_u16)
                        .append2(txt, 0_u32);
                    server.send(found).unwrap();
                    server.send(m.method_return().append1(path)).unwrap();
                }
                other => panic!("unexpected Avahi request {other:?}"),
            }
        }
        server.channel().flush();
    });

    let records = browse_records(
        &connection(&address),
        AIRPLAY_SERVICE,
        PROTO_UNSPEC,
        Instant::now() + Duration::from_secs(2),
    )
    .unwrap();
    worker.join().unwrap();
    assert_eq!(records.len(), 2);
    assert!(
        records
            .iter()
            .any(|r| r.address == "192.0.2.10".parse::<IpAddr>().unwrap())
    );
    assert!(
        records
            .iter()
            .any(|r| r.address == "fe80::10".parse::<IpAddr>().unwrap())
    );
}

#[cfg(feature = "airplay")]
#[test]
fn airplay_avahi_keeps_late_items_after_all_for_now_and_resolves_cross_family_addresses() {
    let (_bus, address) = private_bus();
    let server = connection(&address);
    server.request_name(AVAHI, false, true, false).unwrap();
    let worker = std::thread::spawn(move || {
        let mut resolved = 0;
        while resolved < 4 {
            let Some(m) = server
                .channel()
                .blocking_pop_message(Duration::from_secs(5))
                .unwrap()
            else {
                break;
            };
            if m.interface().as_deref() != Some(SERVER) {
                continue;
            }
            match m.member().as_deref() {
                Some("ServiceBrowserNew") => {
                    let path = Path::new("/airplay_late_browser").unwrap();
                    server
                        .send(
                            Message::new_signal(&*path, BROWSER, "ItemNew")
                                .unwrap()
                                .append3(2_i32, IPV4, "Cached Receiver")
                                .append3(AIRPLAY_SERVICE, "local", 0_u32),
                        )
                        .unwrap();
                    server
                        .send(Message::new_signal(&*path, BROWSER, "AllForNow").unwrap())
                        .unwrap();
                    // Queue the late item after AllForNow before releasing the
                    // browser reply so scheduling cannot consume the grace period.
                    server
                        .send(
                            Message::new_signal(&*path, BROWSER, "ItemNew")
                                .unwrap()
                                .append3(2_i32, IPV6, "Late TV")
                                .append3(AIRPLAY_SERVICE, "local", 0_u32),
                        )
                        .unwrap();
                    server.send(m.method_return().append1(path)).unwrap();
                    server.channel().flush();
                }
                Some("ServiceResolverNew") => {
                    let (link, protocol, name, _, _, aprotocol, _): (
                        i32,
                        i32,
                        String,
                        String,
                        String,
                        i32,
                        u32,
                    ) = m.read_all().unwrap();
                    assert!(aprotocol == IPV4 || aprotocol == IPV6);
                    let path = Path::new(format!("/airplay_late_resolve{resolved}")).unwrap();
                    resolved += 1;
                    if aprotocol == IPV6 {
                        server
                            .send(Message::new_signal(&*path, RESOLVER, "Failure").unwrap())
                            .unwrap();
                        server.send(m.method_return().append1(path)).unwrap();
                        continue;
                    }
                    let ip = if name == "Late TV" {
                        "192.0.2.20"
                    } else {
                        "192.0.2.10"
                    };
                    let found = Message::new_signal(&*path, RESOLVER, "Found")
                        .unwrap()
                        .append3(link, protocol, name)
                        .append3(AIRPLAY_SERVICE, "local", "late-tv.local")
                        .append3(IPV4, ip, 7000_u16)
                        .append2(vec![b"deviceid=02:11:22:33:44:55".to_vec()], 0_u32);
                    server.send(found).unwrap();
                    server.send(m.method_return().append1(path)).unwrap();
                }
                other => panic!("unexpected Avahi request {other:?}"),
            }
        }
        server.channel().flush();
    });

    let records = browse_records(
        &connection(&address),
        AIRPLAY_SERVICE,
        PROTO_UNSPEC,
        Instant::now() + Duration::from_secs(2),
    )
    .unwrap();
    worker.join().unwrap();
    assert_eq!(records.len(), 2);
    assert!(
        records
            .iter()
            .any(|r| r.name == "Late TV" && r.address == "192.0.2.20".parse::<IpAddr>().unwrap())
    );
}
