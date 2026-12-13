//! A single native app process owns the routing decision. JNI players,
//! scheduled jobs and update checks construct clients outside the UI runtime.
//! Each client holds its original listener even after the route is retired.
use super::Route;
use crate::{FetchError, FetchErrorKind};
use std::{
    io,
    net::{IpAddr, ToSocketAddrs},
    sync::{OnceLock, RwLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::JoinSet,
};

static CURRENT: OnceLock<RwLock<Option<Route>>> = OnceLock::new();

/// Installing None closes admission. Only a host that never registered
/// a gateway uses the ordinary platform network.
pub fn install(route: Option<Route>) {
    *CURRENT
        .get_or_init(|| RwLock::new(None))
        .write()
        .unwrap_or_else(|e| e.into_inner()) = route;
}

pub(crate) fn select(explicit: Option<Route>) -> Result<Option<Route>, FetchError> {
    let Some(current) = CURRENT.get() else {
        return Ok(explicit);
    };
    let current = current.read().map_err(|_| blocked())?;
    let route = current.as_ref().ok_or_else(blocked)?;
    if explicit.as_ref().is_some_and(|other| other != route) {
        return Err(blocked());
    }
    Ok(Some(route.clone()))
}

/// A client or playback session opened before a switch cannot start
/// fresh work against its old listener or fall back to host DNS.
pub(crate) fn ensure_current(route: &Option<Route>) -> Result<(), FetchError> {
    if let Some(slot) = CURRENT.get() {
        let current = slot.read().map_err(|_| blocked())?;
        if current.is_none() || *current != *route {
            return Err(blocked());
        }
    }
    Ok(())
}

fn blocked() -> FetchError {
    FetchError::new(FetchErrorKind::InvalidRequest, "network route unavailable")
}

pub enum Target {
    Address(IpAddr),
    Name(String),
}

impl Target {
    pub async fn read(socket: &mut TcpStream) -> io::Result<(Self, u16)> {
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        let mut header = [0; 4];
        socket.read_exact(&mut header).await?;
        if header[..3] != [5, 1, 0] {
            return Err(invalid());
        }
        let target = match header[3] {
            1 => Self::Address(IpAddr::from(socket.read_u32().await?.to_be_bytes())),
            4 => Self::Address(IpAddr::from(socket.read_u128().await?.to_be_bytes())),
            3 => {
                let n = socket.read_u8().await? as usize;
                let mut bytes = vec![0; n];
                socket.read_exact(&mut bytes).await?;
                if bytes.is_empty()
                    || !bytes
                        .iter()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_'))
                {
                    return Err(invalid());
                }
                Self::Name(String::from_utf8(bytes).map_err(|_| invalid())?)
            }
            _ => return Err(invalid()),
        };
        let port = socket.read_u16().await?;
        if port == 0 {
            return Err(invalid());
        }
        Ok((target, port))
    }
}

impl Route {
    /// Run only while explicitly off. The owner must await shutdown before
    /// enabling protection. No connection survives a change of route.
    pub async fn direct_until(&self, stop: impl Future<Output = ()>) -> io::Result<()> {
        let mut jobs = JoinSet::new();
        // A blocking system resolver outlives cancellation of its async caller.
        // Hold a permit inside each lookup, including queued and timed-out work.
        const LIMIT: u32 = 128;
        let lookups = std::sync::Arc::new(tokio::sync::Semaphore::new(LIMIT as usize));
        tokio::pin!(stop);
        let result = loop {
            tokio::select! {
                biased;
                () = &mut stop => break Ok(()),
                _ = jobs.join_next(), if !jobs.is_empty() => {},
                socket = self.accept() => {
                    let socket = match socket { Ok(s) => s, Err(e) => break Err(e) };
                    if jobs.len() >= LIMIT as usize { continue }
                    let route = self.clone();
                    let pool = lookups.clone();
                    jobs.spawn(async move { route.direct(socket, pool).await });
                }
            }
        };
        jobs.shutdown().await;
        let _drained = lookups
            .acquire_many(LIMIT)
            .await
            .expect("private semaphore");
        result
    }

    async fn direct(
        &self,
        mut socket: TcpStream,
        pool: std::sync::Arc<tokio::sync::Semaphore>,
    ) -> io::Result<()> {
        let mut remote = tokio::time::timeout(Duration::from_secs(15), async {
            let policy = self.authenticate(&mut socket).await?;
            let (target, port) = Target::read(&mut socket).await?;
            let addresses = match target {
                Target::Address(ip) => vec![(ip, port).into()],
                Target::Name(host) => {
                    #[cfg(feature = "test-support")]
                    if host
                        .trim_end_matches('.')
                        .to_ascii_lowercase()
                        .ends_with(".test")
                    {
                        return Err(io::ErrorKind::NotFound.into());
                    }
                    let permit = pool.acquire_owned().await.expect("private semaphore");
                    tokio::task::spawn_blocking(move || {
                        let _permit = permit;
                        (host, port)
                            .to_socket_addrs()
                            .map(|addresses| addresses.collect::<Vec<_>>())
                    })
                    .await
                    .map_err(io::Error::other)??
                }
            };
            policy.pin(addresses.clone())?;
            TcpStream::connect(addresses.as_slice()).await
        })
        .await??;
        socket.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        tokio::io::copy_bidirectional_with_sizes(&mut socket, &mut remote, 65536, 65536).await?;
        Ok(())
    }
}
