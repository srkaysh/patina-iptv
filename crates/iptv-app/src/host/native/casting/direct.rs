//! Tries a provider URL, then Patina's streaming and relay transports.
#[cfg(target_os = "android")]
use std::net::SocketAddr;
use std::{
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use iptv_cast::{
    Cast, Connect, Connection, Media, Route,
    streaming::{Streaming, StreamingState},
};
use iptv_core::{cast::NetworkProtocol, playback::PlaySource};
use iptv_net::{live::LiveInput, playback::CastRelayFormat};

use super::{
    Admitted, Authorization, Command, Controls, Error, Prepared, Ready, Remote, RemoteState,
    Retire, Retirement, Task, initial_playback, map_error, obsolete, relay_listen_addr,
    stop_remote,
};

const PROVIDER_STARTUP: Duration = Duration::from_secs(8);

pub(super) fn provider_media(source: &PlaySource, format: CastRelayFormat) -> Option<Media> {
    let mime = if format == CastRelayFormat::Dash {
        format.content_type()
    } else {
        let path = source.url.split(['?', '#']).next()?;
        match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
            "m3u8" => "application/x-mpegURL",
            "mp4" => "video/mp4",
            "ts" => "video/mp2t",
            _ => return None,
        }
    };
    Media::live(&source.url).ok()?.with_content_type(mime).ok()
}

pub(super) struct Handoff {
    pub cast: Cast,
    pub route: Route,
    pub loopback: bool,
    pub source: PlaySource,
    pub format: CastRelayFormat,
    pub provider: Option<Media>,
    pub relay_port: Result<u16, Error>,
    pub last_peer: Arc<Mutex<Option<IpAddr>>>,
    pub guard: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    #[cfg(target_os = "android")]
    pub topology: String,
}

enum AttemptError {
    /// The receiver could not be reached or the handoff cannot proceed; trying
    /// another transport against the same receiver will not help.
    Abort(Error),
    /// This transport could not play the stream on the receiver; try the next.
    Fallback,
}

impl Prepared for Handoff {
    fn guard(&mut self, current: Box<dyn Fn() -> bool + Send + Sync>) {
        self.guard = Some(current);
    }

    fn load(&mut self) -> Task<'_, ()> {
        // Format probing reads the provider. Defer it until the player and
        // any previous cast have retired their input and handed over the claim.
        Box::pin(std::future::ready(Ok(())))
    }

    fn allow(mut self: Box<Self>, authorization: &Authorization) -> Task<'_, Admitted> {
        Box::pin(async move {
            #[cfg(any(
                target_os = "linux",
                target_os = "android",
                target_os = "macos",
                windows
            ))]
            if crate::host::credential_key::vpn::control::protected() {
                self.provider = None;
            }
            if authorization.permits_receiver_fetch()
                && let Some(media) = self.provider.take()
            {
                match self.use_provider(authorization, media).await {
                    Ok(admitted) => return Ok(admitted),
                    Err(AttemptError::Abort(error)) => return Err(error),
                    Err(AttemptError::Fallback) => {
                        log::debug!("Chromecast could not play the provider URL");
                    }
                }
            }
            if self.loopback || self.format == CastRelayFormat::Dash {
                return self.use_relay(authorization).await;
            }
            match self.open(authorization).await {
                Ok(admitted) => Ok(admitted),
                Err(AttemptError::Abort(error)) => Err(error),
                Err(AttemptError::Fallback) => self.use_relay(authorization).await,
            }
        })
    }
}

impl Handoff {
    async fn use_provider(
        &self,
        authorization: &Authorization,
        media: Media,
    ) -> Result<Admitted, AttemptError> {
        let connection = self
            .connect(authorization)
            .await
            .map_err(|error| match error {
                // The receiver answered but rejected the Default Media Receiver;
                // Cast Streaming launches its own receiver app, so keep trying.
                Error::Refused => AttemptError::Fallback,
                _ => AttemptError::Abort(error),
            })?;
        #[cfg(target_os = "android")]
        let service = {
            let (local, _) = connection
                .control_addrs()
                .ok_or(AttemptError::Abort(Error::Unavailable))?;
            authorization
                .while_current(super::android::PlaybackLease::start(
                    local.ip(),
                    &self.topology,
                ))
                .await
                .map_err(AttemptError::Abort)?
        };
        #[cfg(target_os = "android")]
        let mut service_state = service.state();
        let session = authorization
            .while_current(async {
                if self.guard.as_ref().is_some_and(|current| !current()) {
                    return Err(Error::Denied);
                }
                connection.load(media).map_err(|error| map_error(&error))
            })
            .await
            .map_err(|error| match error {
                Error::Denied | Error::Cancelled | Error::Unavailable => AttemptError::Abort(error),
                _ => AttemptError::Fallback,
            })?;
        let mut updates = session.subscribe();
        let ready = async {
            tokio::select! {
                biased;
                () = obsolete(self.guard.as_deref()) => Err(Error::Denied),
                result = tokio::time::timeout(PROVIDER_STARTUP, initial_playback(&mut updates)) => {
                    result.map_err(|_| Error::Unavailable)?
                }
            }
        };
        #[cfg(not(target_os = "android"))]
        let settle = ready;
        #[cfg(target_os = "android")]
        let settle = async {
            tokio::select! {
                biased;
                _ = super::android::stopped(&mut service_state) => Err(Error::Cancelled),
                result = ready => result,
            }
        };
        match authorization.while_current(settle).await {
            Ok(paused) => Ok(super::Playing::admit(
                session,
                None,
                paused,
                #[cfg(target_os = "android")]
                service,
            )),
            Err(error) => {
                // With no relay to revoke, confirm the receiver stopped before
                // a fallback opens another connection to the provider.
                if stop_remote(session, Retire::End).await.is_err() {
                    return Err(AttemptError::Abort(Error::ProviderStopUnconfirmed));
                }
                if matches!(error, Error::Denied | Error::Cancelled) {
                    Err(AttemptError::Abort(error))
                } else {
                    Err(AttemptError::Fallback)
                }
            }
        }
    }

    async fn open(&self, authorization: &Authorization) -> Result<Admitted, AttemptError> {
        let current = self.guard.as_deref();
        let remote = authorization
            .while_current(async {
                #[cfg(target_os = "android")]
                super::android::require_topology(&self.topology)?;
                #[cfg(target_os = "android")]
                let _multicast = super::android::Multicast::acquire()?;
                tokio::select! {
                    biased;
                    () = obsolete(current) => Err(Error::Denied),
                    result = self.cast.streaming_address(&self.route) => {
                        result.map_err(|error| map_error(&error))
                    }
                }
            })
            .await
            .map_err(|error| match error {
                Error::Unsupported => AttemptError::Fallback,
                _ => AttemptError::Abort(error),
            })?;
        #[cfg(target_os = "android")]
        let mut service = authorization
            .while_current(async {
                super::android::require_topology(&self.topology)?;
                let addr = local_address(remote)?;
                super::android::PlaybackLease::start(addr, &self.topology).await
            })
            .await
            .map_err(AttemptError::Abort)?;
        #[cfg(target_os = "android")]
        let mut service_state = service.state();
        let mut flow = authorization
            .while_current(async {
                if current.is_some_and(|current| !current()) {
                    return Err(Error::Denied);
                }
                let input = LiveInput::begin_with_cancel(
                    &self.source.url,
                    &self.source.headers,
                    super::super::transport::policy_for(
                        self.source.public_only,
                        self.source.allow_https_downgrade,
                    ),
                    iptv_import::CancelToken::new(),
                )
                .map_err(|_| Error::Unavailable)?;
                let chunks =
                    futures_util::stream::unfold(input.subscribe(), |mut reader| async move {
                        reader.next().await.ok().map(|chunk| (chunk, reader))
                    });
                Ok(Flow {
                    stream: Streaming::start(remote, chunks),
                    input: Some(input),
                })
            })
            .await
            .map_err(|error| match error {
                Error::Denied | Error::Cancelled => AttemptError::Abort(error),
                _ => AttemptError::Fallback,
            })?;
        let ready = async {
            tokio::select! {
                biased;
                () = obsolete(current) => Err(Error::Denied),
                started = flow.stream.ready() => {
                    if started { Ok(()) } else { Err(Error::Unavailable) }
                }
            }
        };
        #[cfg(not(target_os = "android"))]
        let settle = ready;
        #[cfg(target_os = "android")]
        let settle = async {
            tokio::select! {
                biased;
                _ = super::android::stopped(&mut service_state) => Err(Error::Cancelled),
                result = ready => result,
            }
        };
        if let Err(error) = authorization.while_current(settle).await {
            flow.stop().await;
            return if matches!(error, Error::Denied | Error::Cancelled) {
                Err(AttemptError::Abort(error))
            } else {
                Err(AttemptError::Fallback)
            };
        }

        #[cfg(target_os = "android")]
        let streaming = flow.stream.subscribe();
        let remote = Arc::new(Playing {
            flow: tokio::sync::Mutex::new(flow),
            #[cfg(target_os = "android")]
            service: Mutex::new(None),
            #[cfg(target_os = "android")]
            viewer_stopped: Arc::clone(&service.viewer_stopped),
        });
        #[cfg(target_os = "android")]
        if let Ok(mut slot) = remote.service.lock() {
            service.activate_direct(&remote, streaming);
            *slot = Some(service);
        }
        Ok(Admitted {
            remote,
            paused: false,
        })
    }

    async fn connect(&self, authorization: &Authorization) -> Result<Connection, Error> {
        authorization
            .while_current(async {
                #[cfg(target_os = "android")]
                super::android::require_topology(&self.topology)?;
                #[cfg(target_os = "android")]
                let _multicast = super::android::Multicast::acquire()?;
                let result = tokio::select! {
                    biased;
                    () = obsolete(self.guard.as_deref()) => return Err(Error::Denied),
                    result = self.cast.connect(&self.route) => result.map_err(|error| map_error(&error))?,
                };
                match result {
                    Connect::Ready(connection) => Ok(connection),
                    _ => Err(Error::Unsupported),
                }
            })
            .await
    }

    async fn use_relay(self, authorization: &Authorization) -> Result<Admitted, Error> {
        log::debug!("Trying the Chromecast HTTP relay");
        let relay_port = self.relay_port?;
        let connection = self.connect(authorization).await?;
        let (local, remote) = connection.control_addrs().ok_or(Error::Unavailable)?;
        if let Ok(mut peer) = self.last_peer.lock() {
            *peer = Some(remote.ip());
        }
        let listen = match relay_listen_addr(local, relay_port) {
            Ok(listen) => listen,
            Err(error) => {
                connection.close().await;
                return Err(error);
            }
        };
        let mut fallback = Box::new(super::Handoff::new(Ready {
            connection,
            source: self.source,
            listen,
            remote,
            protocol: NetworkProtocol::GoogleCast,
            format: self.format,
            #[cfg(target_os = "android")]
            topology: self.topology,
        }));
        if let Some(guard) = self.guard {
            fallback.guard(guard);
        }
        // Runtime's guard also checks the playback grant. Let load join its
        // cleanup if the guard changes while the relay is being prepared.
        fallback.load().await?;
        fallback.allow(authorization).await
    }
}

#[cfg(target_os = "android")]
fn local_address(receiver: SocketAddr) -> Result<IpAddr, Error> {
    use std::net::{Ipv4Addr, Ipv6Addr, UdpSocket};
    let local = if receiver.is_ipv4() {
        SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))
    } else {
        SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0))
    };
    let socket = UdpSocket::bind(local).map_err(|_| Error::Unavailable)?;
    socket.connect(receiver).map_err(|_| Error::Unavailable)?;
    socket
        .local_addr()
        .map(|address| address.ip())
        .map_err(|_| Error::Unavailable)
}

struct Flow {
    stream: Streaming,
    input: Option<LiveInput>,
}

impl Flow {
    async fn stop(&mut self) -> bool {
        let shutdown = async {
            if let Some(input) = self.input.as_ref() {
                // Preserve our owner while shutdown is pending so a second waiter
                // still joins its retirement if this future is canceled.
                input.clone().shutdown().await;
                self.input = None;
            }
        };
        let (stopped, ()) = tokio::join!(self.stream.stop(), shutdown);
        stopped
    }
}

pub(super) struct Playing {
    flow: tokio::sync::Mutex<Flow>,
    #[cfg(target_os = "android")]
    service: std::sync::Mutex<Option<super::android::PlaybackLease>>,
    #[cfg(target_os = "android")]
    viewer_stopped: Arc<std::sync::atomic::AtomicBool>,
}

impl Remote for Playing {
    #[cfg(target_os = "android")]
    fn viewer_stopped(&self) -> bool {
        self.viewer_stopped
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn controls(&self) -> Option<Controls> {
        Some(Controls::NONE)
    }

    fn command(&self, command: Command) -> Task<'_, ()> {
        match command {
            Command::Stop => self.stop_checked(),
            _ => Box::pin(std::future::ready(Err(Error::Unsupported))),
        }
    }

    fn state(&self) -> Task<'_, RemoteState> {
        Box::pin(async {
            match self.flow.lock().await.stream.state() {
                StreamingState::Starting => Ok(RemoteState::Loading),
                StreamingState::Playing => Ok(RemoteState::Playing),
                StreamingState::Ended => Ok(RemoteState::Ended),
                StreamingState::Failed => Err(Error::Unavailable),
            }
        })
    }

    fn retire(&self) -> Retirement<'_> {
        Box::pin(async {
            let _ = self.stop_checked().await;
        })
    }

    fn stop_checked(&self) -> Task<'_, ()> {
        Box::pin(async {
            let stopped = self.flow.lock().await.stop().await;
            #[cfg(target_os = "android")]
            if let Ok(mut slot) = self.service.lock() {
                slot.take();
            }
            if stopped {
                Ok(())
            } else {
                Err(Error::StopUnconfirmed)
            }
        })
    }
}
