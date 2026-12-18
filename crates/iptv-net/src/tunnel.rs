//! Authenticated handoff between Patina HTTP clients and a private tunnel.
//! The original host stays on the request for TLS, Host and redirect policy.
//! Only the tunnel resolves it. No OS proxy list or bypass rules apply.
use crate::{FetchError, FetchErrorKind};
use reqwest::ClientBuilder;
use std::sync::Arc;

#[derive(Clone)]
pub struct Route(Arc<Endpoint>);

struct Endpoint {
    listener: tokio::net::TcpListener,
    tokens: [zeroize::Zeroizing<String>; 2],
}

impl PartialEq for Route {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for Route {}

struct NoDns;
impl reqwest::dns::Resolve for NoDns {
    fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async { Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied).into()) })
    }
}

impl Route {
    pub(crate) fn apply(
        &self,
        builder: ClientBuilder,
        public_only: bool,
    ) -> Result<ClientBuilder, FetchError> {
        let invalid = || FetchError::new(FetchErrorKind::InvalidRequest, "tunnel unavailable");
        let addr = self.0.listener.local_addr().map_err(|_| invalid())?;
        let proxy = reqwest::Proxy::all(format!("socks5h://{addr}"))
            .map_err(|_| invalid())?
            .basic_auth("p", &self.0.tokens[usize::from(public_only)]);
        Ok(builder
            .no_proxy()
            .proxy(proxy)
            .dns_resolver(Arc::new(NoDns)))
    }
}

#[cfg(feature = "vpn")]
pub mod gateway;

#[cfg(feature = "vpn")]
mod handoff {
    use super::*;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use std::{io, net::Ipv4Addr};
    use subtle::ConstantTimeEq;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };
    use zeroize::Zeroizing;

    /// The OS handle that carries the reserved port into the engine.
    #[cfg(unix)]
    pub type Handle = std::os::fd::OwnedFd;
    #[cfg(windows)]
    pub type Handle = std::os::windows::io::OwnedSocket;

    /// Policy derived from the authenticated client, independent of the URL.
    pub struct Policy(bool);

    impl Policy {
        /// Validate the complete answer set before choosing a numeric destination.
        pub fn pin(
            &self,
            addresses: Vec<std::net::SocketAddr>,
        ) -> io::Result<std::net::SocketAddr> {
            let first = if self.0 {
                crate::public_resolver::checked(addresses)?.next()
            } else {
                addresses.into_iter().next()
            };
            first.ok_or_else(|| io::ErrorKind::NotFound.into())
        }
    }

    impl Route {
        /// Clients keep the listener bound for as long as they can dial it.
        pub async fn bind() -> io::Result<Self> {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
            let mut tokens = [Zeroizing::new(String::new()), Zeroizing::new(String::new())];
            for token in &mut tokens {
                let mut secret = Zeroizing::new([0; 24]);
                getrandom::fill(&mut *secret).map_err(io::Error::other)?;
                **token = URL_SAFE_NO_PAD.encode(secret.as_slice());
            }
            Ok(Self(Arc::new(Endpoint { listener, tokens })))
        }

        /// Duplicate the reserved port for the isolated native engine.
        pub fn handoff(&self) -> io::Result<(Handle, Zeroizing<[u8; 64]>)> {
            let mut bytes = Zeroizing::new([0; 64]);
            for (chunk, token) in bytes.as_chunks_mut::<32>().0.iter_mut().zip(&self.0.tokens) {
                chunk.copy_from_slice(token.as_bytes());
            }
            #[cfg(unix)]
            let listener = std::os::fd::AsFd::as_fd(&self.0.listener).try_clone_to_owned()?;
            // In-process duplicate of the socket (WSADuplicateSocket).
            #[cfg(windows)]
            let listener =
                std::os::windows::io::AsSocket::as_socket(&self.0.listener).try_clone_to_owned()?;
            Ok((listener, bytes))
        }

        pub fn receive(handle: Handle, bytes: &[u8; 64]) -> io::Result<Self> {
            let listener = std::net::TcpListener::from(handle);
            listener.set_nonblocking(true)?;
            let listener = TcpListener::from_std(listener)?;
            let token = |part: &[u8]| {
                std::str::from_utf8(part)
                    .map(|s| Zeroizing::new(s.to_owned()))
                    .map_err(io::Error::other)
            };
            let tokens = [token(&bytes[..32])?, token(&bytes[32..])?];
            Ok(Self(Arc::new(Endpoint { listener, tokens })))
        }

        pub async fn accept(&self) -> io::Result<TcpStream> {
            self.0.listener.accept().await.map(|(stream, _)| stream)
        }

        /// Only accept the password-only SOCKS5 greeting used by our clients.
        /// The caller bounds handshake time, reads CONNECT, resolves through
        /// the tunnel and applies the returned public-only policy before dial.
        pub async fn authenticate(&self, stream: &mut TcpStream) -> io::Result<Policy> {
            let mut header = [0; 3];
            stream.read_exact(&mut header).await?;
            if header != [5, 1, 2] {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            stream.write_all(&[5, 2]).await?;
            let mut auth = Zeroizing::new([0; 36]);
            stream.read_exact(&mut *auth).await?;
            if auth[..4] != [1, 1, b'p', 32] {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let matches = self
                .0
                .tokens
                .each_ref()
                .map(|token| bool::from(token.as_bytes().ct_eq(&auth[4..])));
            if !matches[0] && !matches[1] {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            stream.write_all(&[1, 0]).await?;
            Ok(Policy(matches[1]))
        }
    }
}

#[cfg(feature = "vpn")]
pub use handoff::{Handle, Policy};

#[cfg(all(test, feature = "vpn"))]
mod tests {
    use super::*;
    use crate::{NetClient, NetConfig};
    use iptv_providers::HttpRequest;
    use std::{
        net::{Ipv4Addr, SocketAddr},
        time::Duration,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
    };

    #[tokio::test]
    async fn rejects_unsigned_and_wrong_password_clients() {
        let route = Route::bind().await.unwrap();
        for greeting in [[5, 1, 0], [5, 1, 2]] {
            let mut stream = TcpStream::connect(route.0.listener.local_addr().unwrap())
                .await
                .unwrap();
            let mut incoming = route.accept().await.unwrap();
            stream.write_all(&greeting).await.unwrap();
            let mut frame = [0; 36];
            frame[..4].copy_from_slice(&[1, 1, b'p', 32]);
            // A NUL cannot occur in either Base64 token.
            stream.write_all(&frame).await.unwrap();
            assert_eq!(
                route
                    .authenticate(&mut incoming)
                    .await
                    .err()
                    .unwrap()
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
        }
    }

    #[tokio::test]
    async fn trusted_and_public_requests_are_distinct_and_never_retry_direct() {
        let route = Route::bind().await.unwrap();
        let canary = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        canary.set_nonblocking(true).unwrap();
        let private = canary.local_addr().unwrap();
        let public: SocketAddr = "8.8.8.8:80".parse().unwrap();
        let config = NetConfig {
            tunnel: Some(route.clone()),
            connect_timeout: Duration::from_secs(2),
            ..Default::default()
        };
        assert!(
            NetClient::new(NetConfig {
                proxy: Some("http://127.0.0.1:1".into()),
                ..config.clone()
            })
            .is_err()
        );
        let client = NetClient::new(config).unwrap();
        for restricted in [true, false] {
            let url = if restricted {
                "http://stream.test/".to_string()
            } else {
                format!("http://{private}/")
            };
            let mut request = HttpRequest::get(url);
            request.public_only = restricted;
            let handoff = async {
                let mut stream = route.accept().await.unwrap();
                let policy = route.authenticate(&mut stream).await.unwrap();
                assert!(policy.pin(vec![]).is_err());
                assert_eq!(policy.pin(vec![public]).unwrap(), public);
                assert_eq!(policy.pin(vec![public, private]).is_err(), restricted);
                assert_eq!(policy.pin(vec![private]).is_err(), restricted);
                let mut header = [0; 4];
                stream.read_exact(&mut header).await.unwrap();
                assert_eq!(header, [5, 1, 0, if restricted { 3 } else { 1 }]);
                // Reject this CONNECT even on the trusted path.
                stream
                    .write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0])
                    .await
                    .unwrap();
            };
            let (answer, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(client.fetch(request), handoff)
            })
            .await
            .unwrap();
            assert!(answer.is_err());
            assert!(
                matches!(canary.accept(),Err(err) if err.kind()==std::io::ErrorKind::WouldBlock)
            );
        }
    }

    #[tokio::test]
    async fn redirect_keeps_tls_hostname_and_requires_public_answers() {
        let route = Route::bind().await.unwrap();
        let cert =
            rcgen::generate_simple_self_signed(vec!["origin.test".into(), "media.test".into()])
                .unwrap();
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(cert.key_pair.serialize_der().into());
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], key)
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        let client = NetClient::new(NetConfig {
            tunnel: Some(route.clone()),
            extra_roots_der: vec![cert.cert.der().to_vec()],
            ..Default::default()
        })
        .unwrap();
        let request = HttpRequest::get("https://origin.test/")
            .with_header("Authorization", "Bearer synthetic");
        let serve = async {
            for (name, redirected) in [("origin.test", false), ("media.test", true)] {
                let mut socket = route.accept().await.unwrap();
                let policy = route.authenticate(&mut socket).await.unwrap();
                assert_eq!(
                    policy.pin(vec!["10.0.0.1:443".parse().unwrap()]).is_err(),
                    redirected
                );
                let mut header = [0; 5];
                socket.read_exact(&mut header).await.unwrap();
                assert_eq!(header, [5, 1, 0, 3, name.len() as u8]);
                let mut host = vec![0; name.len()];
                socket.read_exact(&mut host).await.unwrap();
                assert_eq!(host, name.as_bytes());
                assert_eq!(socket.read_u16().await.unwrap(), 443);
                socket
                    .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
                    .await
                    .unwrap();
                let mut tls = acceptor.accept(socket).await.unwrap();
                assert_eq!(tls.get_ref().1.server_name(), Some(name));
                let mut buf = Vec::new();
                while !buf.ends_with(b"\r\n\r\n") {
                    assert!(buf.len() < 8192);
                    buf.push(tls.read_u8().await.unwrap());
                }
                let text = String::from_utf8(buf).unwrap().to_ascii_lowercase();
                assert!(text.contains(&format!("\r\nhost: {name}\r\n")));
                assert!(!text.contains("proxy-authorization"));
                assert_eq!(text.contains("bearer synthetic"), !redirected);
                let response = if redirected {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                } else {
                    "HTTP/1.1 302 Found\r\nLocation: https://media.test/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                tls.write_all(response.as_bytes()).await.unwrap();
                tls.shutdown().await.unwrap();
            }
        };
        let (answer, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(client.fetch(request), serve)
        })
        .await
        .unwrap();
        assert_eq!(answer.unwrap().body, b"ok");
    }
}
