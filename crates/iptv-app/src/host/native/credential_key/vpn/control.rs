//! One worker serializes policy writes, retiring sockets and opening the
//! next route. A missing key or engine must never start a direct listener.
use super::{FILE, Unavailable, engine, raw_profile, root_secret, sync};
use iptv_core::vpn::{VpnControl, VpnState};
use iptv_net::tunnel::{Route, gateway};
use iptv_runtime::network::{Client, Network, NetworkConfig};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock, mpsc},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::UnixStream,
    sync::{mpsc as queue, watch},
};

use iptv_runtime::storage::VPN_ENABLED as MARKER;
static CONTROL: OnceLock<Control> = OnceLock::new();

struct Request {
    enabled: Option<bool>,
    reply: mpsc::Sender<VpnState>,
}

struct Control {
    requests: queue::UnboundedSender<Request>,
    status: watch::Receiver<VpnState>,
}

struct Native(Arc<dyn Network>);

impl Network for Native {
    fn vpn(&self) -> Option<&dyn VpnControl> {
        CONTROL.get().map(|control| control as &dyn VpnControl)
    }
    fn client(&self, config: &NetworkConfig) -> Result<Client, iptv_import::FetchError> {
        self.0.client(config)
    }
}

pub(crate) fn attach(dir: &Path, ports: &mut iptv_runtime::Ports) {
    // A package without the engine must honor a policy saved by an earlier
    // package. Never silently downgrade an enabled device to direct access.
    if !cfg!(feature = "vpn") && option_env!("PATINA_VPN") != Some("1") && !requested(dir) {
        return;
    }
    CONTROL.get_or_init(|| Control::start(dir.to_owned()));
    ports.network = Arc::new(Native(ports.network.clone()));
}

impl VpnControl for Control {
    fn state(&self) -> VpnState {
        if self.requests.is_closed() {
            return VpnState::Blocked;
        }
        *self.status.borrow()
    }

    // Called only from a blocking worker. The acknowledgement comes after
    // the old worker has drained its streams and the marker is durable.
    fn set_enabled(&self, enabled: bool) -> VpnState {
        let (reply, rx) = mpsc::channel();
        if self
            .requests
            .send(Request {
                enabled: Some(enabled),
                reply,
            })
            .is_err()
        {
            return VpnState::Blocked;
        }
        rx.recv().unwrap_or(VpnState::Blocked)
    }
}

pub(super) fn refresh() {
    if let Some(control) = CONTROL.get() {
        let (reply, _) = mpsc::channel();
        if !control.state().enabled() {
            let _ = control.requests.send(Request {
                enabled: None,
                reply,
            });
        }
    }
}

impl Control {
    fn start(dir: PathBuf) -> Self {
        gateway::install(None);
        let (requests, rx) = queue::unbounded_channel();
        let (tx, status) = watch::channel(VpnState::Blocked);
        let (ready, wait) = mpsc::channel();
        let _ = std::thread::Builder::new()
            .name("patina-route".into())
            .spawn(move || {
                if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    runtime.block_on(worker(dir, rx, tx.clone(), ready));
                }
                gateway::install(None);
                drop(tx); // Signal shutdown only after the route has been retired.
            });
        let _ = wait.recv();
        Self { requests, status }
    }
}

pub(super) fn requested(dir: &Path) -> bool {
    let present = |path: &Path| !matches!(fs::symlink_metadata(path.join(MARKER)), Err(e) if e.kind() == io::ErrorKind::NotFound);
    present(dir) || present(&iptv_runtime::storage::sibling(dir, "restore-previous"))
}

fn persist(dir: &Path, enabled: bool) -> Result<(), Unavailable> {
    let _lock = super::profile_lock(dir)?;
    if enabled {
        if !dir.join(FILE).is_file() {
            return Err(Unavailable);
        }
        let marker = fs::File::create_new(dir.join(MARKER)).map_err(|_| Unavailable)?;
        marker.sync_all().map_err(|_| Unavailable)?;
    } else {
        fs::remove_file(dir.join(MARKER)).map_err(|_| Unavailable)?;
    }
    sync(dir)
}

fn offline(dir: &Path) -> VpnState {
    if dir.join(FILE).is_file() {
        VpnState::Off
    } else {
        VpnState::MissingProfile
    }
}

async fn worker(
    dir: PathBuf,
    mut rx: queue::UnboundedReceiver<Request>,
    status: watch::Sender<VpnState>,
    ready: mpsc::Sender<VpnState>,
) {
    let mut reply = Some(ready);
    let mut enabled = requested(&dir);
    loop {
        let Ok(route) = Route::bind().await else {
            return;
        };
        gateway::install(Some(route.clone()));
        let state = if enabled {
            VpnState::Connecting
        } else {
            offline(&dir)
        };
        status.send_replace(state);
        if let Some(tx) = reply.take() {
            let _ = tx.send(state);
        }
        let mut change = None;
        let commands = async {
            while let Some(request) = rx.recv().await {
                if request.enabled == Some(!enabled) && (enabled || offline(&dir) == VpnState::Off)
                {
                    gateway::install(None);
                    change = Some(request);
                    break;
                }
                if !enabled {
                    status.send_replace(offline(&dir));
                }
                let _ = request.reply.send(*status.borrow());
            }
        };
        if enabled {
            tokio::select! {
                () = commands => {},
                () = protect(&dir, &route, &status) => return,
            }
        } else if route.direct_until(commands).await.is_err() {
            return;
        }
        let Some(request) = change else { return };
        // Failure to persist either transition leaves this process blocked
        // whenever an enable marker might exist.
        enabled = match persist(&dir, !enabled) {
            Ok(()) => !enabled,
            Err(_) => requested(&dir),
        };
        reply = Some(request.reply);
    }
}

async fn protect(dir: &Path, route: &Route, status: &watch::Sender<VpnState>) {
    loop {
        let path = dir.to_owned();
        let profile =
            tokio::task::spawn_blocking(move || raw_profile(&path, &root_secret()?)).await;
        if let Ok(Ok(raw)) = profile {
            let control = engine::start(route, &raw);
            drop(raw);
            if let Ok(control) = control {
                let _ = monitor(control, status).await;
            }
        }
        status.send_replace(VpnState::Blocked);
        let delay = tokio::time::sleep(Duration::from_secs(10));
        tokio::pin!(delay);
        loop {
            tokio::select! {
                () = &mut delay => break,
                accepted = route.accept() => if accepted.is_err() {return},
            }
        }
    }
}

async fn monitor(
    socket: std::os::unix::net::UnixStream,
    status: &watch::Sender<VpnState>,
) -> io::Result<()> {
    socket.set_nonblocking(true)?;
    let mut stream = UnixStream::from_std(socket)?;
    loop {
        status.send_replace(engine::decode(stream.read_u8().await?)?);
    }
}

pub(crate) fn protected() -> bool {
    CONTROL
        .get()
        .is_some_and(|control| control.state().enabled())
}

pub(crate) fn changes() -> Option<watch::Receiver<VpnState>> {
    CONTROL.get().map(|control| control.status.clone())
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use iptv_net::{NetClient, NetConfig};
    use iptv_providers::HttpRequest;
    use std::net::TcpListener;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn route_loss_and_locked_restart() {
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
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
                "{result:?}"
            );
            return;
        }
        let dir = tempfile::tempdir().unwrap();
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
        server.set_nonblocking(true).unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::from_std(server.try_clone().unwrap()).unwrap();
            // Observe the exact request and shutdown of its keep-alive
            // socket. A lost request must not strand a blocking accept.
            let serve = async {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut headers = Vec::new();
                while !headers.ends_with(b"\r\n\r\n") {
                    headers.push(socket.read_u8().await.unwrap());
                    assert!(headers.len() < 8192);
                }
                assert!(headers.starts_with(b"GET /canary HTTP/1.1\r\n"));
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                    .await
                    .unwrap();
                assert_eq!(socket.read(&mut [0; 1]).await.unwrap(), 0);
            };
            let enable = async {
                assert_eq!(old.fetch(HttpRequest::get(&url)).await.unwrap().body, b"ok");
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
        drop(control);
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                while status.changed().await.is_ok() {}
            })
            .await
            .unwrap();
        });
        let restored = Control::start(dir.path().to_owned());
        assert!(restored.state().enabled());
        assert!(get(&client()).is_err());
        assert_eq!(
            server.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(restored.set_enabled(false), VpnState::Off);
        assert!(!requested(dir.path()));
    }
}
