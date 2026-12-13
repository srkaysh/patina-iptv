//! Private native library. Never link the engine's BoringSSL into SQLCipher's
//! OpenSSL image. Only owned file descriptors cross the versioned C ABI.
#![cfg(any(target_os = "android", target_os = "linux"))]

mod service;
pub use service::Service;

mod native {
    use super::Service;
    use iptv_core::vpn::VpnState;
    use iptv_net::{
        tunnel::Route,
        vpn_profile::{MAX_BYTES, Profile},
    };
    use std::{io, os::fd::OwnedFd};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixStream,
    };
    use zeroize::Zeroizing;

    #[unsafe(no_mangle)]
    pub extern "C" fn patina_tunnel_v1(listener: OwnedFd, control: OwnedFd) {
        let _ = std::panic::catch_unwind(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(run(listener, control))
        });
    }

    async fn run(listener: OwnedFd, control: OwnedFd) -> io::Result<()> {
        let socket = std::os::unix::net::UnixStream::from(control);
        socket.set_nonblocking(true)?;
        let mut stream = UnixStream::from_std(socket)?;
        let mut tokens = Zeroizing::new([0; 64]);
        stream.read_exact(&mut *tokens).await?;
        let route = Route::receive(listener, &tokens)?;
        let len = usize::from(stream.read_u16().await?);
        if len > MAX_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut raw = Zeroizing::new(vec![0; len]);
        stream.read_exact(&mut raw).await?;
        let profile = Profile::parse(&raw).map_err(|_| io::ErrorKind::InvalidData)?;
        drop(raw);
        let service = Service::attach(profile, route)?;
        let mut status = service.subscribe();
        loop {
            let code = match *status.borrow_and_update() {
                VpnState::Connecting => 1,
                VpnState::Connected => 2,
                _ => 3,
            };
            stream.write_u8(code).await?;
            tokio::select! {
                _ = stream.read_u8() => return Ok(()),
                result = status.changed() => result.map_err(io::Error::other)?,
            }
        }
    }
}
