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

use iptv_runtime::storage::{VPN_ENABLED as MARKER, with_directory_replacement};
static CONTROL: OnceLock<Control> = OnceLock::new();

// Publish intent on the UI thread before cancelling Cast and device sync.
// Keep admission closed until the worker has acknowledged the switch.
pub(crate) struct Activation(&'static Control);
pub(crate) fn activating() -> Option<Activation> {
    let control = CONTROL.get()?;
    control
        .activating
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    Some(Activation(control))
}
impl Drop for Activation {
    fn drop(&mut self) {
        self.0
            .activating
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

struct Request {
    enabled: Option<bool>,
    reconnect: bool,
    reply: mpsc::Sender<VpnState>,
}

struct Control {
    activating: std::sync::atomic::AtomicUsize,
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
    let test_vpn = cfg!(feature = "test-support") && std::env::var_os("PATINA_TEST_VPN").is_some();
    if !cfg!(feature = "vpn")
        && !test_vpn
        && option_env!("PATINA_VPN") != Some("1")
        && !requested(dir)
    {
        return;
    }
    CONTROL.get_or_init(|| Control::start(dir.to_owned()));
    ports.network = Arc::new(Native(ports.network.clone()));
}

impl VpnControl for Control {
    fn state(&self) -> VpnState {
        if self.requests.is_closed()
            || self.activating.load(std::sync::atomic::Ordering::SeqCst) > 0
        {
            return VpnState::Blocked;
        }
        *self.status.borrow()
    }

    // Called only from a blocking worker. Drain the old streams before
    // replying. A pending storage write is acknowledged as Blocked.
    fn set_enabled(&self, enabled: bool) -> VpnState {
        let (reply, rx) = mpsc::channel();
        if self
            .requests
            .send(Request {
                enabled: Some(enabled),
                reconnect: false,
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
                reconnect: false,
                reply,
            });
        }
    }
}

/// Restart the tunnel engine on the updated profile without ever admitting
/// direct traffic. No-op when VPN is currently off.
pub(super) fn reconnect() {
    if let Some(control) = CONTROL.get() {
        let (reply, rx) = mpsc::channel();
        if control.state().enabled()
            && control
                .requests
                .send(Request {
                    enabled: None,
                    reconnect: true,
                    reply,
                })
                .is_ok()
        {
            let _ = rx.recv();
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
                // A failed worker must not leave Settings showing Connected.
                tx.send_replace(VpnState::Blocked);
            });
        let _ = wait.recv();
        Self {
            requests,
            status,
            activating: Default::default(),
        }
    }
}

fn requested(dir: &Path) -> bool {
    // Restore moves the marker from the previous directory into the new
    // root. Reading the two locations across that move could miss both.
    with_directory_replacement(dir, || requested_locked(dir))
}

pub(super) fn requested_locked(dir: &Path) -> bool {
    let present = |path: &Path| !matches!(fs::symlink_metadata(path.join(MARKER)), Err(e) if e.kind() == io::ErrorKind::NotFound);
    present(dir) || present(&iptv_runtime::storage::sibling(dir, "restore-previous"))
}

fn persist(dir: &Path, enabled: bool) -> Result<(), Unavailable> {
    with_directory_replacement(dir, || persist_locked(dir, enabled))
}

fn persist_locked(dir: &Path, enabled: bool) -> Result<(), Unavailable> {
    if enabled {
        // Record intent before checking the profile lock. A concurrent
        // import or deletion must not reset policy on process restart.
        // A previous attempt may have created the marker but failed to
        // sync it. Retrying must neither truncate nor follow a symlink.
        use std::os::unix::fs::OpenOptionsExt;
        let marker = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(MARKER))
            .map_err(|_| Unavailable)?;
        marker.sync_all().map_err(|_| Unavailable)?;
        sync(dir)?;
        let _lock = super::profile_lock(dir)?;
        return dir.join(FILE).is_file().then_some(()).ok_or(Unavailable);
    }
    let _lock = super::profile_lock(dir)?;
    if let Err(error) = fs::remove_file(dir.join(MARKER))
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(Unavailable);
    }
    sync(dir)?;
    // An interrupted restore can still own the marker. Do not admit direct
    // traffic until the same check used at startup sees no requested policy.
    if requested_locked(dir) {
        return Err(Unavailable);
    }
    Ok(())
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
    let mut pending = false;
    let mut reconnecting = false;
    loop {
        let _sync_guard = if enabled {
            if !reconnecting || pending {
                status.send_replace(VpnState::Blocked);
            }
            Some(iptv_sync::transport::suspend_direct().await)
        } else {
            None
        };
        reconnecting = false;
        let Ok(route) = Route::bind().await else {
            return;
        };
        gateway::install(Some(route.clone()));
        let state = if pending {
            VpnState::Blocked
        } else if enabled {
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
                if request.reconnect && enabled {
                    if !pending {
                        status.send_replace(VpnState::Connecting);
                    }
                    gateway::install(None);
                    change = Some(request);
                    break;
                }
                if request.enabled == Some(!enabled) && (enabled || offline(&dir) == VpnState::Off)
                {
                    if !enabled {
                        status.send_replace(VpnState::Blocked);
                    }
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
                _ = protect(&dir, &route, &status, pending) => return,
            }
        } else if route.direct_until(commands).await.is_err() {
            return;
        }
        let Some(request) = change else { return };
        if request.reconnect {
            reconnecting = true;
            reply = Some(request.reply);
            continue;
        }
        // Once direct streams have been retired, only an explicit and
        // durable disable may admit direct traffic again.
        pending = persist(&dir, !enabled).is_err();
        enabled = pending || !enabled;
        reply = Some(request.reply);
    }
}

async fn protect(
    dir: &Path,
    route: &Route,
    status: &watch::Sender<VpnState>,
    pending: bool,
) -> io::Result<()> {
    if pending {
        // Keep writes on this worker so a cancelled retry cannot recreate
        // the marker after a later disable has been acknowledged.
        loop {
            refuse_for(route, Duration::from_secs(1)).await?;
            if persist(dir, true).is_ok() {
                break;
            }
        }
    }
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
        refuse_for(route, Duration::from_secs(10)).await?;
    }
}

async fn refuse_for(route: &Route, delay: Duration) -> io::Result<()> {
    let delay = tokio::time::sleep(delay);
    tokio::pin!(delay);
    loop {
        tokio::select! {
            () = &mut delay => return Ok(()),
            accepted = route.accept() => drop(accepted?),
        }
    }
}

async fn monitor(mut handle: engine::Engine, status: &watch::Sender<VpnState>) -> io::Result<()> {
    let socket = handle.socket.take().unwrap();
    socket.set_nonblocking(true)?;
    let mut stream = UnixStream::from_std(socket)?;
    loop {
        let state = engine::decode(stream.read_u8().await?)?;
        // Reopening the library is not proof of recovery. Keep the outage
        // visible until an authenticated response arrives.
        if state != VpnState::Connecting || *status.borrow() != VpnState::Blocked {
            status.send_replace(state);
        }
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
mod tests;
