//! Blocking control channel, owned by the native network worker. Dropping
//! the writer stops the engine and every stream in its private runtime.
use iptv_core::vpn::VpnState;
use iptv_net::tunnel::{Handle, Route};
use std::{
    io::{self, Write},
    sync::OnceLock,
    thread,
};

/// The control channel's blocking end, and its async form for the monitor.
#[cfg(unix)]
pub(super) type Stream = std::os::unix::net::UnixStream;
#[cfg(unix)]
pub(super) type Async = tokio::net::UnixStream;
#[cfg(windows)]
pub(super) type Stream = std::net::TcpStream;
#[cfg(windows)]
pub(super) type Async = tokio::net::TcpStream;

pub(super) fn into_async(socket: Stream) -> io::Result<Async> {
    socket.set_nonblocking(true)?;
    Async::from_std(socket)
}

type Entry = extern "C" fn(Handle, Handle);

#[cfg(any(test, target_os = "linux"))]
const LINUX_ENGINE: &str = "libiptv_tunnel.so";
#[cfg(any(test, target_os = "macos"))]
const MACOS_ENGINE: &str = "libiptv_tunnel.dylib";
#[cfg(any(test, windows))]
const WINDOWS_ENGINE: &str = "iptv_tunnel.dll";

/// The engine beside the Linux executable.
#[cfg(any(test, target_os = "linux"))]
fn linux_path(exe: &std::path::Path) -> io::Result<std::path::PathBuf> {
    Ok(exe
        .parent()
        .ok_or(io::ErrorKind::NotFound)?
        .join(LINUX_ENGINE))
}

/// The engine in the app bundle's `Contents/Frameworks`, next to the other
/// bundled libraries. An executable outside `Contents/MacOS` has none.
#[cfg(any(test, target_os = "macos"))]
fn macos_path(exe: &std::path::Path) -> io::Result<std::path::PathBuf> {
    let macos = exe.parent().ok_or(io::ErrorKind::NotFound)?;
    if macos.file_name() != Some(std::ffi::OsStr::new("MacOS")) {
        return Err(io::ErrorKind::NotFound.into());
    }
    let contents = macos.parent().ok_or(io::ErrorKind::NotFound)?;
    Ok(contents.join("Frameworks").join(MACOS_ENGINE))
}

/// The engine beside the Windows executable, always a full path so the DLL
/// search order never applies.
#[cfg(any(test, windows))]
fn windows_path(exe: &std::path::Path) -> io::Result<std::path::PathBuf> {
    if !exe.is_absolute() {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(exe
        .parent()
        .ok_or(io::ErrorKind::NotFound)?
        .join(WINDOWS_ENGINE))
}

#[cfg(not(target_os = "android"))]
fn packaged_path() -> io::Result<std::path::PathBuf> {
    // Test builds take the engine from the fixture, never the build tree.
    #[cfg(test)]
    {
        Ok(std::path::PathBuf::from(
            std::env::var_os("PATINA_TEST_ENGINE").ok_or(io::ErrorKind::NotFound)?,
        ))
    }
    #[cfg(not(test))]
    {
        let exe = std::env::current_exe()?;
        #[cfg(target_os = "linux")]
        return linux_path(&exe);
        #[cfg(target_os = "macos")]
        return macos_path(&exe);
        #[cfg(windows)]
        return windows_path(&exe);
    }
}

#[cfg(not(windows))]
fn open(path: impl AsRef<std::ffi::OsStr>) -> io::Result<libloading::Library> {
    // SAFETY: load only the packaged sibling (the Android app linker
    // namespace, or the exact path from `packaged_path`). No search path or
    // filename is taken from the imported profile.
    unsafe { libloading::Library::new(path) }.map_err(io::Error::other)
}

#[cfg(windows)]
fn open(path: &std::path::Path) -> io::Result<libloading::Library> {
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library,
    };
    // SAFETY: the full path of the packaged sibling. Its own dependencies are
    // found beside it and in System32 only, never in the working directory or
    // on PATH. No path or filename is taken from the imported profile.
    unsafe {
        Library::load_with_flags(
            path,
            LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
        )
    }
    .map(Into::into)
    .map_err(io::Error::other)
}

fn entry() -> io::Result<Entry> {
    // Keep the library mapped for the lifetime of thread-local destructors.
    static ENTRY: OnceLock<Entry> = OnceLock::new();
    if let Some(entry) = ENTRY.get() {
        return Ok(*entry);
    }
    #[cfg(target_os = "android")]
    let library = open("libiptv_tunnel.so")?;
    #[cfg(not(target_os = "android"))]
    let library = open(&packaged_path()?)?;
    // SAFETY: the versioned symbol in iptv-tunnel consumes exactly these
    // two handles and returns no Rust values. Its image stays loaded.
    let run = *unsafe { library.get::<Entry>(b"patina_tunnel_v1\0") }.map_err(io::Error::other)?;
    std::mem::forget(library);
    Ok(*ENTRY.get_or_init(|| run))
}

/// Both ends of a control channel: ours, and the engine's handle.
#[cfg(unix)]
fn pair() -> io::Result<(Stream, Handle)> {
    let (control, engine) = Stream::pair()?;
    Ok((control, engine.into()))
}

/// Windows has no anonymous socket pair. Connect over loopback and accept
/// only the connection that came from our own socket, so another local
/// process that reaches the listener first is dropped.
#[cfg(windows)]
fn pair() -> io::Result<(Stream, Handle)> {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let control = Stream::connect(listener.local_addr()?)?;
    let ours = control.local_addr()?;
    loop {
        let (engine, peer) = listener.accept()?;
        if peer == ours {
            return Ok((control, engine.into()));
        }
    }
}

// The dedicated route worker must retire the private runtime before
// acknowledging a policy change. Close the control stream before joining.
pub(super) struct Engine {
    pub socket: Option<Stream>,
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
    let (control, engine) = pair()?;
    let worker = thread::Builder::new()
        .name("patina-vpn".into())
        .spawn(move || run(listener, engine))?;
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
pub(super) fn next(control: &mut Stream) -> io::Result<VpnState> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn linux_engine_sits_beside_the_executable() {
        assert_eq!(
            linux_path(Path::new("/opt/patina/patina")).unwrap(),
            Path::new("/opt/patina/libiptv_tunnel.so")
        );
    }

    #[test]
    fn macos_engine_is_in_the_bundle_frameworks() {
        assert_eq!(
            macos_path(Path::new("/Applications/Patina.app/Contents/MacOS/Patina")).unwrap(),
            Path::new("/Applications/Patina.app/Contents/Frameworks/libiptv_tunnel.dylib")
        );
        // A bare executable has no bundle, so nothing is loaded from beside it.
        for exe in [
            "/usr/local/bin/patina",
            "/tmp/target/debug/patina",
            "/patina",
        ] {
            assert_eq!(
                macos_path(Path::new(exe)).unwrap_err().kind(),
                io::ErrorKind::NotFound,
                "{exe}"
            );
        }
    }

    #[test]
    fn windows_engine_is_a_full_path_beside_the_executable() {
        let exe = if cfg!(windows) {
            r"C:\Program Files\Patina\Patina.exe"
        } else {
            "/p/Patina.exe"
        };
        let path = windows_path(Path::new(exe)).unwrap();
        assert_eq!(path.file_name().unwrap(), "iptv_tunnel.dll");
        assert_eq!(path.parent(), Path::new(exe).parent());
        assert_eq!(
            windows_path(Path::new("Patina.exe")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn control_pair_connects_only_our_own_ends() {
        use std::io::Read;
        let (mut control, engine) = pair().unwrap();
        let mut engine = Stream::from(engine);
        control.write_all(b"ping").unwrap();
        let mut bytes = [0; 4];
        engine.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"ping");
        engine.write_all(&[2]).unwrap();
        assert_eq!(next(&mut control).unwrap(), VpnState::Connected);
    }
}
