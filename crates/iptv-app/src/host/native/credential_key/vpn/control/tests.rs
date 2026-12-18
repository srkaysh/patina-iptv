use super::*;
use iptv_net::{NetClient, NetConfig, playback::PlaybackRelay, recording};
use iptv_providers::HttpRequest;
use std::net::TcpListener;
use tokio::io::AsyncWriteExt;

// Use the same loopback hop as the native player. NetClient here
// would test the gateway twice and could mask a bypass in the relay.
async fn player_status(relay: &PlaybackRelay) -> u16 {
    let (host, path) = relay
        .url()
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let addr: std::net::SocketAddr = host.parse().unwrap();
    assert!(addr.ip().is_loopback());
    let mut socket = tokio::net::TcpStream::connect(addr).await.unwrap();
    socket
        .write_all(
            format!("GET /{path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
    let mut line = String::new();
    use tokio::io::AsyncBufReadExt;
    tokio::io::BufReader::new(socket)
        .read_line(&mut line)
        .await
        .unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

async fn blocked_media(server: &TcpListener, url: &str, stale: &PlaybackRelay, path: &Path) {
    let listener = tokio::net::TcpListener::from_std(server.try_clone().unwrap()).unwrap();
    // Permit private addresses so public-only validation cannot make
    // this pass when the provider connection bypasses the route.
    let policy = crate::host::transport::policy(false);
    let media = PlaybackRelay::start_media3(url, &[], policy.clone()).unwrap();
    let probes = async {
        let client = NetClient::new(NetConfig::default()).unwrap();
        assert!(client.fetch(HttpRequest::get(url)).await.is_err());
        assert_eq!(player_status(stale).await, 502);
        assert_eq!(player_status(&media).await, 502);
        assert_eq!(
            recording::capture(url, &[], policy, path, 1024 * 1024).await,
            Err(recording::Failure::Network)
        );
    };
    tokio::select! {
        result = listener.accept() => panic!("unexpected provider connection: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(5), probes) => result.unwrap(),
    }
    assert_eq!(
        server.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn route_loss_and_locked_restart() {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(dir) = std::env::var_os("PATINA_ROUTE_RESTART_DIR") {
        restart_protected(Path::new(&dir));
        return;
    }
    const CHILD: &str = "PATINA_ROUTE_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!(
                    "{}::route_loss_and_locked_restart",
                    module_path!().split_once("::").unwrap().1
                ),
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{result:?}"
        );
        return;
    }
    let parent = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir_in(parent.path()).unwrap();
    let control = Control::start(dir.path().to_owned());
    assert_eq!(control.state(), VpnState::MissingProfile);
    assert_eq!(control.set_enabled(true), VpnState::MissingProfile);
    fs::write(dir.path().join(FILE), b"unreadable").unwrap();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/canary", server.local_addr().unwrap());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = || NetClient::new(NetConfig::default()).unwrap();
    let get = |net: &NetClient| runtime.block_on(net.fetch(HttpRequest::get(&url)));
    let old = client();
    let stale =
        PlaybackRelay::start_with_policy(&url, &[], crate::host::transport::policy(false)).unwrap();
    server.set_nonblocking(true).unwrap();
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::from_std(server.try_clone().unwrap()).unwrap();
        // Observe the exact request and shutdown of its keep-alive
        // socket. A lost request must not strand a blocking accept.
        let mut media = [0x5a; 188 * 8];
        for packet in media.as_chunks_mut::<188>().0 {
            packet[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
        }
        let respond = async || {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                headers.push(socket.read_u8().await.unwrap());
                assert!(headers.len() < 8192);
            }
            assert!(headers.starts_with(b"GET /canary HTTP/1.1\r\n"));
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\n\r\n",
                        media.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            socket.write_all(&media).await.unwrap();
            socket
        };
        let serve = async {
            // Prove that the same relay can reach this provider before
            // activation, using its original request path.
            let _media = respond().await;
            let mut http = respond().await;
            assert_eq!(http.read(&mut [0; 1]).await.unwrap(), 0);
        };
        let enable = async {
            assert_eq!(player_status(&stale).await, 200);
            assert_eq!(old.fetch(HttpRequest::get(&url)).await.unwrap().body, media);
            assert!(control.set_enabled(true).enabled());
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(serve, enable);
        })
        .await
        .unwrap();
    });
    assert!(requested(dir.path()));
    assert!(get(&old).is_err());
    assert!(get(&client()).is_err());
    assert!(super::super::run(dir.path(), crate::host::vpn::Operation::Delete).is_err());
    let mut status = control.status.clone();
    runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(5),
            status.wait_for(|s| *s == VpnState::Blocked),
        )
        .await
        .unwrap()
        .unwrap();
    });
    runtime.block_on(blocked_media(
        &server,
        &url,
        &stale,
        &dir.path().join("enabled.ts"),
    ));
    drop(control);
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while status.changed().await.is_ok() {}
        })
        .await
        .unwrap();
    });
    // Restore installed a fresh root but has yet to move device-only files.
    let previous = iptv_runtime::storage::sibling(dir.path(), "restore-previous");
    fs::create_dir(&previous).unwrap();
    for name in [MARKER, FILE] {
        fs::rename(dir.path().join(name), previous.join(name)).unwrap();
    }
    let restored = Control::start(dir.path().to_owned());
    assert!(restored.state().enabled());
    assert!(get(&client()).is_err());
    runtime.block_on(blocked_media(
        &server,
        &url,
        &stale,
        &dir.path().join("restored.ts"),
    ));
    // A disable must not open a direct listener while startup would still
    // find the old marker and re-enable protection on the next run.
    assert_eq!(restored.set_enabled(false), VpnState::Blocked);
    assert!(requested(dir.path()));
    runtime.block_on(blocked_media(
        &server,
        &url,
        &stale,
        &dir.path().join("interrupted.ts"),
    ));
    iptv_runtime::storage::with_directory_replacement(dir.path(), || {
        for name in [MARKER, FILE] {
            fs::rename(previous.join(name), dir.path().join(name)).unwrap();
        }
        fs::remove_dir(previous).unwrap();
    });
    assert_eq!(restored.set_enabled(false), VpnState::Off);
    assert!(!requested(dir.path()));

    // A concurrent profile operation prevents activation. Persist the
    // intent even while the lock is busy so a restart stays protected.
    let lock = super::super::profile_lock(dir.path()).unwrap();
    assert_eq!(restored.set_enabled(true), VpnState::Blocked);
    assert!(requested(dir.path()));
    runtime.block_on(blocked_media(
        &server,
        &url,
        &stale,
        &dir.path().join("busy.ts"),
    ));
    drop(lock);
    assert_eq!(restored.set_enabled(false), VpnState::Off);
    assert!(!requested(dir.path()));
    verify_transfer_reservation();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(peer) = std::env::var_os("PATINA_TEST_PEER") {
        runtime.block_on(reconnect(restored, dir.path(), peer));
    }
}

// The process-local test key must stay in the isolated child above.
fn verify_transfer_reservation() {
    use super::super::{LOCK, profile_lock, reserve, run};
    use crate::host::vpn::{Operation, Status};
    use zeroize::Zeroizing;

    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let raw = || {
        Zeroizing::new(
        b"[Shadowsocks]\nEndpoint=192.0.2.1:443\nMethod=aes-256-gcm\nPassword=synthetic\nDNS=192.0.2.2\n".to_vec()
    )
    };
    assert!(reserve(dir, raw()).is_err());
    crate::host::credential_key::install_test_key([7; 32]);
    let busy = profile_lock(dir).unwrap();
    assert!(reserve(dir, raw()).is_err());
    drop(busy);
    let pending = reserve(dir, raw()).unwrap();
    assert!(profile_lock(dir).is_err());
    assert!(run(dir, Operation::Import(raw())).is_err());
    drop(pending);
    assert!(!dir.join(FILE).exists());

    let pending = reserve(dir, raw()).unwrap();
    fs::write(dir.join(MARKER), b"").unwrap();
    assert!(run(dir, Operation::Reserved(pending)).is_err());
    assert!(!dir.join(FILE).exists());
    fs::remove_file(dir.join(MARKER)).unwrap();

    let pending = reserve(dir, raw()).unwrap();
    fs::rename(dir.join(LOCK), dir.join("previous-lock")).unwrap();
    drop(profile_lock(dir).unwrap());
    assert!(run(dir, Operation::Reserved(pending)).is_err());
    assert!(!dir.join(FILE).exists());

    let pending = reserve(dir, raw()).unwrap();
    assert_eq!(run(dir, Operation::Reserved(pending)), Ok(Status::Saved));
    assert_eq!(run(dir, Operation::Inspect), Ok(Status::Saved));
    assert!(reserve(dir, raw()).is_err());
    assert!(!requested(dir));
}

// Opt-in network namespace fixture. It keeps the experimental peer and
// its dependencies out of Patina and runs the packaged library interface.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn reconnect(control: Control, dir: &Path, peer: std::ffi::OsString) {
    use crate::host::vpn::{Operation, Status};
    use std::process::{Command, Stdio};
    use tokio::net::UnixStream;
    use zeroize::Zeroizing;

    let (local, remote) = std::os::unix::net::UnixStream::pair().unwrap();
    let mut child = Command::new(peer)
        .arg("--app-peer")
        .stdin(Stdio::from(std::os::fd::OwnedFd::from(remote)))
        .spawn()
        .unwrap();
    local.set_nonblocking(true).unwrap();
    let mut fixture = UnixStream::from_std(local).unwrap();
    let profile = tokio::time::timeout(Duration::from_secs(5), async {
        let len = usize::from(fixture.read_u16().await.unwrap());
        assert!(len <= iptv_net::vpn_profile::MAX_BYTES);
        let mut raw = Zeroizing::new(vec![0; len]);
        fixture.read_exact(&mut raw).await.unwrap();
        raw
    })
    .await
    .unwrap();
    crate::host::credential_key::install_test_key([7; 32]);
    let run = |operation| super::super::run(dir, operation).unwrap();
    assert_eq!(run(Operation::Delete), Status::Empty);
    assert_eq!(run(Operation::Import(profile)), Status::Saved);
    let lock = super::super::profile_lock(dir).unwrap();
    assert_eq!(control.set_enabled(true), VpnState::Blocked);
    drop(lock);
    let mut status = control.status.clone();
    wait(&mut status, VpnState::Connected).await;
    let client = NetClient::new(NetConfig::default()).unwrap();
    let fetch = async || {
        client
            .fetch(HttpRequest::get("http://stream.test:8080/bytes/4096"))
            .await
    };
    assert_eq!(fetch().await.unwrap().body, vec![0x5a; 4096]);
    let source = "http://stream.test:8080/stream.m3u8";
    let policy = crate::host::transport::policy(false);
    let relay = PlaybackRelay::start_media3(source, &[], policy.clone()).unwrap();
    assert_eq!(player_status(&relay).await, 200);
    let nested = PlaybackRelay::start_media3(relay.url(), &[], policy.clone()).unwrap();
    assert_eq!(player_status(&nested).await, 200);
    fixture.write_u8(1).await.unwrap();
    wait(&mut status, VpnState::Blocked).await;
    assert!(fetch().await.is_err());
    assert_eq!(player_status(&relay).await, 502);
    fixture.write_u8(2).await.unwrap();
    wait(&mut status, VpnState::Connected).await;
    assert_eq!(fetch().await.unwrap().body, vec![0x5a; 4096]);
    assert_eq!(player_status(&relay).await, 200);
    assert_eq!(player_status(&nested).await, 200);
    let file = dir.join("recovered.ts");
    // A live recording treats ENDLIST as early EOF, even when the last
    // segment arrived intact. Check all eight packets independently.
    assert_eq!(
        recording::capture(source, &[], policy, &file, 1024 * 1024).await,
        Err(recording::Failure::Network)
    );
    let bytes = fs::read(file).unwrap();
    assert_eq!(bytes.len(), 8 * 188);
    for packet in bytes.as_chunks::<188>().0 {
        assert_eq!(packet[..4], [0x47, 0x1f, 0xff, 0x10]);
        assert_eq!(packet[4..], [0x5a; 184]);
    }
    // The harness owns both synthetic interfaces. The app keeps the same
    // endpoint, client and relay across loss of the original interface.
    if let Some(handoff) = std::env::var_os("PATINA_TEST_HANDOFF") {
        let change = |step: &str| {
            assert!(
                Command::new("bash")
                    .arg(&handoff)
                    .arg(step)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        change("disconnect");
        wait(&mut status, VpnState::Blocked).await;
        assert!(fetch().await.is_err());
        assert_eq!(player_status(&relay).await, 502);
        change("reconnect");
        wait(&mut status, VpnState::Connected).await;
        assert_eq!(fetch().await.unwrap().body, vec![0x5a; 4096]);
        assert_eq!(player_status(&relay).await, 200);
    }

    // Shut down without disabling. Restart in a new process, leaving only
    // the encrypted profile, requested policy and synthetic peer in place.
    drop(control);
    tokio::time::timeout(Duration::from_secs(5), async {
        while status.changed().await.is_ok() {}
    })
    .await
    .unwrap();
    assert!(requested(dir));
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!(
                "{}::route_loss_and_locked_restart",
                module_path!().split_once("::").unwrap().1
            ),
        ])
        .env("PATINA_ROUTE_RESTART_DIR", dir)
        .output()
        .unwrap();
    assert!(
        result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{result:?}"
    );
    assert!(requested(dir));
    let restored = Control::start(dir.to_owned());
    assert!(restored.state().enabled());
    assert_eq!(restored.set_enabled(false), VpnState::Off);
    fixture.write_u8(0).await.unwrap();
    assert!(child.wait().unwrap().success());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn wait(rx: &mut watch::Receiver<VpnState>, state: VpnState) {
    tokio::time::timeout(Duration::from_secs(30), rx.wait_for(|s| *s == state))
        .await
        .unwrap()
        .unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn restart_protected(dir: &Path) {
    assert!(requested(dir));
    crate::host::credential_key::install_test_key([7; 32]);
    let control = Control::start(dir.to_owned());
    assert!(control.state().enabled());
    let mut status = control.status.clone();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let client = NetClient::new(NetConfig::default()).unwrap();
            // A startup request may race authentication. Either fail closed
            // or deliver the authenticated peer's exact payload.
            let fetch = async || {
                client
                    .fetch(HttpRequest::get("http://stream.test:8080/bytes/4096"))
                    .await
            };
            if let Ok(reply) = fetch().await {
                assert_eq!(reply.body, vec![0x5a; 4096]);
            }
            wait(&mut status, VpnState::Connected).await;
            assert_eq!(fetch().await.unwrap().body, vec![0x5a; 4096]);
            let policy = crate::host::transport::policy(false);
            let media =
                PlaybackRelay::start_media3("http://stream.test:8080/stream.m3u8", &[], policy)
                    .unwrap();
            assert_eq!(player_status(&media).await, 200);
        });
}
