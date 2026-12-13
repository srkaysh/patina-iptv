//! Blocking control channel, owned by the native network worker. Dropping
//! the writer stops the engine and every stream in its private runtime.
use iptv_core::vpn::VpnState;
use iptv_net::tunnel::Route;
use std::{
    io::{self, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    sync::OnceLock,
    thread,
};

type Entry = extern "C" fn(OwnedFd, OwnedFd);

fn entry() -> io::Result<Entry> {
    // Keep the library mapped for the lifetime of thread-local destructors.
    static ENTRY: OnceLock<Entry> = OnceLock::new();
    if let Some(entry) = ENTRY.get() {
        return Ok(*entry);
    }
    #[cfg(all(target_os = "linux", test))]
    let path = std::path::PathBuf::from(
        std::env::var_os("PATINA_TEST_ENGINE").ok_or(io::ErrorKind::NotFound)?,
    );
    #[cfg(all(target_os = "linux", not(test)))]
    let path = {
        let exe = std::env::current_exe()?;
        let dir = exe.parent().ok_or(io::ErrorKind::NotFound)?;
        dir.join("libiptv_tunnel.so")
    };
    #[cfg(target_os = "android")]
    let path = "libiptv_tunnel.so";
    // SAFETY: load only the packaged sibling (Android app linker namespace).
    // No search path or filename is taken from the imported profile.
    let library = unsafe { libloading::Library::new(path) }.map_err(io::Error::other)?;
    // SAFETY: the versioned symbol in iptv-tunnel consumes exactly these
    // two descriptors and returns no Rust values. Its image stays loaded.
    let run = *unsafe { library.get::<Entry>(b"patina_tunnel_v1\0") }.map_err(io::Error::other)?;
    std::mem::forget(library);
    Ok(*ENTRY.get_or_init(|| run))
}

// The dedicated route worker must retire the private runtime before
// acknowledging a policy change. Close the control stream before joining.
pub(super) struct Engine {
    pub socket: Option<UnixStream>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Drop for Engine {
    fn drop(&mut self) {
        drop(self.socket.take());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn start(route: &Route, profile: &[u8]) -> io::Result<Engine> {
    let run = entry()?;
    let (listener, tokens) = route.handoff()?;
    let (control, engine) = UnixStream::pair()?;
    let worker = thread::Builder::new()
        .name("patina-vpn".into())
        .spawn(move || run(listener, engine.into()))?;
    let mut handle = Engine {
        socket: Some(control),
        worker: Some(worker),
    };
    let control = handle.socket.as_mut().unwrap();
    let len = u16::try_from(profile.len()).map_err(io::Error::other)?;
    control.write_all(&*tokens)?;
    control.write_all(&len.to_be_bytes())?;
    control.write_all(profile)?;
    Ok(handle)
}

#[cfg(test)]
pub(super) fn next(control: &mut UnixStream) -> io::Result<VpnState> {
    let mut byte = [0];
    std::io::Read::read_exact(control, &mut byte)?;
    decode(byte[0])
}

pub(super) fn decode(code: u8) -> io::Result<VpnState> {
    match code {
        1 => Ok(VpnState::Connecting),
        2 => Ok(VpnState::Connected),
        3 => Ok(VpnState::Blocked),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}
