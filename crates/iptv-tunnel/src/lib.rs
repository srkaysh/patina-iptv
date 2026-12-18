//! Private native library. Never link the engine's BoringSSL into SQLCipher's
//! OpenSSL image. Only owned file descriptors cross the versioned C ABI.
#![cfg(any(
    target_os = "android",
    target_os = "linux",
    target_os = "macos",
    windows
))]

mod service;
pub use service::Service;

mod native {
    use super::Service;
    use iptv_core::vpn::VpnState;
    use iptv_net::tunnel::Handle;
    use iptv_net::{
        tunnel::Route,
        vpn_profile::{MAX_BYTES, Profile},
    };
    use std::io;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use zeroize::Zeroizing;

    /// The control channel: a Unix socket pair, or on Windows a verified
    /// loopback TCP pair, since Windows has no anonymous socket pair.
    #[cfg(unix)]
    type Control = tokio::net::UnixStream;
    #[cfg(windows)]
    type Control = tokio::net::TcpStream;

    fn control_stream(handle: Handle) -> io::Result<Control> {
        #[cfg(unix)]
        let socket = std::os::unix::net::UnixStream::from(handle);
        #[cfg(windows)]
        let socket = std::net::TcpStream::from(handle);
        socket.set_nonblocking(true)?;
        Control::from_std(socket)
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn patina_tunnel_v1(listener: Handle, control: Handle) {
        let _ = std::panic::catch_unwind(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(run(listener, control))
        });
    }

    async fn run(listener: Handle, control: Handle) -> io::Result<()> {
        let mut stream = control_stream(control)?;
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

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::{Read, Write};
        use std::time::Duration;

        /// Both ends of a control channel: the test's std stream and the
        /// engine's handle.
        #[cfg(unix)]
        fn pair() -> (std::os::unix::net::UnixStream, Handle) {
            let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
            (client, server.into())
        }
        #[cfg(windows)]
        fn pair() -> (std::net::TcpStream, Handle) {
            let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (server, _) = listener.accept().unwrap();
            (client, server.into())
        }

        #[tokio::test]
        async fn native_run_rejects_oversized_and_invalid_profiles() {
            // Length exceeding MAX_BYTES fails with InvalidData.
            let route = Route::bind().await.unwrap();
            let (listener, tokens) = route.handoff().unwrap();
            let (mut client, server) = pair();
            client.write_all(&*tokens).unwrap();
            client
                .write_all(&((MAX_BYTES as u16) + 1).to_be_bytes())
                .unwrap();
            let err = run(listener, server).await.unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);

            // Unparseable profile bytes fail with InvalidData.
            let route = Route::bind().await.unwrap();
            let (listener, tokens) = route.handoff().unwrap();
            let (mut client, server) = pair();
            let bad = b"not-a-valid-profile";
            client.write_all(&*tokens).unwrap();
            client.write_all(&(bad.len() as u16).to_be_bytes()).unwrap();
            client.write_all(bad).unwrap();
            let err = run(listener, server).await.unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }

        #[tokio::test]
        async fn patina_tunnel_v1_reports_connecting_and_exits_on_control_byte() {
            let route = Route::bind().await.unwrap();
            let (listener, tokens) = route.handoff().unwrap();
            let (mut client, server) = pair();
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();

            let profile = b"[Shadowsocks]\nEndpoint=192.0.2.1:443\nDNS=192.0.2.2\nMethod=aes-128-gcm\nPassword=generated-secret\n";
            client.write_all(&*tokens).unwrap();
            client
                .write_all(&(profile.len() as u16).to_be_bytes())
                .unwrap();
            client.write_all(profile).unwrap();

            let handle = std::thread::spawn(move || {
                patina_tunnel_v1(listener, server);
            });

            let mut code = [0u8; 1];
            client.read_exact(&mut code).unwrap();
            assert_eq!(code[0], 1, "initial state code must be Connecting (1)");

            // Writing any byte on the control socket cleanly shuts down the C ABI entry point.
            client.write_all(&[0u8]).unwrap();
            handle
                .join()
                .expect("patina_tunnel_v1 thread must exit cleanly");
        }
    }
}
