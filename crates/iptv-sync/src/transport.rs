//! Handing a library from the sharing device to the importing one over Iroh.
//!
//! [`ShareSession`] serves until one device has the library; [`import`] fetches
//! it. The other way round, [`ReceiveSession`] waits for a library and [`send`]
//! brings it. All endpoints use a fresh identity each time, so nothing about a
//! session identifies the device later.

use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use iroh::endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, presets};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayUrl};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::timeout;
use zeroize::Zeroizing;

use crate::DeviceSetup;
use crate::SyncError;
use crate::model::{SyncCounts, SyncScope, SyncState};
use crate::nearby::NearbyDevice;
use crate::protocol::{
    AuthProof, MAX_CONTROL_FRAME_BYTES, MAX_FRAME_BYTES, Refusal, SYNC_ALPN, WIRE_VERSION,
    WireMessage, decode_body, encode_frame,
};
use crate::ticket::{MAX_DIRECT_ADDRS, SyncTicket, TicketPurpose, sanitize_device_name};

/// How long to wait for a relay before showing the code without one.
const ONLINE_WAIT: Duration = Duration::from_secs(3);

/// How long a device that is not admitted yet gets for each step it owes.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// How long the sharing device's user has to answer a request.
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(90);

/// How long the importing device has to receive and store the library.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a last message gets to arrive before its connection closes.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

/// Devices served at once, so strangers cannot pile up connections.
const MAX_CONNECTIONS: usize = 8;

/// How many asks may end without the user's answer. Each shows the asking device
/// one number: with no limit, a device between two others could ask and leave
/// until it saw the one the importer already shows.
const MAX_ASKS_DROPPED: usize = 5;

/// How often a number may be tried before a new one takes its place.
const MAX_NUMBER_TRIES: usize = 5;

/// What a connection may have on its way before it is read.
const RECEIVE_WINDOW: u32 = 1 << 20;

/// Network mode for an Iroh endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportMode {
    /// Relays, DNS discovery and direct QUIC hole punching.
    Network,
    /// Hermetic: no relay or DNS. For tests.
    LoopbackOnly,
}

/// Cooperative cancellation shared by the transport and what follows it.
#[derive(Clone, Default)]
pub struct SyncCancel {
    flag: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl SyncCancel {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    #[must_use]
    pub fn is_canceled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }

    pub async fn cancelled(&self) {
        let notified = self.notify.notified();
        if self.is_canceled() {
            return;
        }
        notified.await;
    }
}

/// A nearby device asking for the library. Dropping `answer` declines.
#[derive(Debug)]
pub struct ImportRequest {
    pub device_name: String,
    /// The number the asking device shows too.
    pub code: String,
    pub answer: oneshot::Sender<bool>,
}

/// What the sharing device's user needs to see while a [`ShareSession`] runs.
/// It deals with one device at a time.
#[derive(Debug)]
pub enum ShareEvent {
    /// A nearby device asks.
    Request(ImportRequest),
    /// A device was admitted and is getting the library.
    Sending { device_name: String },
    /// That device is gone, was declined or failed: waiting for one again.
    Waiting,
}

/// The library reached another device, which stored it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shared {
    pub device_name: String,
    pub counts: SyncCounts,
}

/// The sharing device, reachable and waiting.
pub struct ShareSession {
    endpoint: Bound,
    offer: Offer,
}

/// What every connection to a [`ShareSession`] is checked against and given.
struct Offer {
    ticket: SyncTicket,
    state: SyncState,
    scope: SyncScope,
    device_name: String,
    events: mpsc::UnboundedSender<ShareEvent>,
    /// A device is waiting for the user's answer or getting the library.
    engaged: AtomicBool,
    /// Asks the user did not answer, see [`MAX_ASKS_DROPPED`].
    dropped_asks: AtomicUsize,
}

impl ShareSession {
    /// Opens the endpoint and makes its one-time [`SyncTicket`]. Only what `scope`
    /// includes of `state` ever leaves this device.
    pub async fn start(
        mode: TransportMode,
        state: SyncState,
        scope: SyncScope,
        device_name: &str,
        events: mpsc::UnboundedSender<ShareEvent>,
    ) -> Result<Self, SyncError> {
        let device_name = sanitize_device_name(device_name);
        let (endpoint, ticket) = listen(mode, TicketPurpose::Share, &device_name).await?;
        Ok(Self {
            endpoint,
            offer: Offer {
                ticket,
                state: state.filtered(scope),
                scope,
                device_name,
                events,
                engaged: AtomicBool::new(false),
                dropped_asks: AtomicUsize::new(0),
            },
        })
    }

    /// The code to show.
    #[must_use]
    pub fn ticket(&self) -> &SyncTicket {
        &self.offer.ticket
    }

    /// How to announce this device on the local network, and on which port.
    /// `None` without an IPv4 socket.
    #[must_use]
    pub fn announcement(&self) -> Option<(NearbyDevice, u16)> {
        announcement(&self.endpoint, &self.offer.ticket)
    }

    /// Serves until one device stored the library, `lifetime` ends or `cancel`
    /// is raised. A device that fails on the way can try again. One that is
    /// being dealt with when `lifetime` ends is served to the end.
    pub async fn serve(self, lifetime: Duration, cancel: SyncCancel) -> Result<Shared, SyncError> {
        let Self { endpoint, offer } = self;
        let shared = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(SyncError::Canceled),
            shared = accept(&endpoint, Arc::new(offer), lifetime) => shared,
        };
        close_in_background(endpoint);
        shared
    }

    /// Closes the endpoint without serving.
    pub async fn close(self) {
        self.endpoint.close().await;
    }
}

fn announcement(endpoint: &Endpoint, ticket: &SyncTicket) -> Option<(NearbyDevice, u16)> {
    let sockets = endpoint.bound_sockets();
    let port = sockets.iter().find(|addr| addr.is_ipv4())?.port();
    let device = NearbyDevice {
        purpose: ticket.purpose,
        endpoint_id: endpoint.id().to_string(),
        device_name: ticket.device_name.clone(),
        relay_url: ticket.relay_url.clone(),
        direct_addrs: Vec::new(),
    };
    Some((device, port))
}

async fn accept(
    endpoint: &Endpoint,
    offer: Arc<Offer>,
    lifetime: Duration,
) -> Result<Shared, SyncError> {
    let expiry = tokio::time::sleep(lifetime);
    tokio::pin!(expiry);
    let mut expired = false;
    // Dropped, and every connection with it, once one device is done.
    let mut connections = JoinSet::new();
    loop {
        if expired && !offer.engaged.load(Ordering::Acquire) {
            return Err(SyncError::Timeout);
        }
        tokio::select! {
            () = &mut expiry, if !expired => expired = true,
            incoming = endpoint.accept(), if !expired && connections.len() < MAX_CONNECTIONS => {
                let incoming = incoming.ok_or(SyncError::Canceled)?;
                let offer = Arc::clone(&offer);
                connections.spawn(async move {
                    let connection = timeout(HANDSHAKE_TIMEOUT, incoming)
                        .await
                        .map_err(|_| SyncError::Timeout)?
                        .map_err(|err| SyncError::Transport(format!("handshake failed: {err}")))?;
                    offer.serve(&connection).await
                });
            }
            Some(served) = connections.join_next() => match served {
                Ok(Ok(shared)) => return Ok(shared),
                Ok(Err(err)) => log::warn!("iptv sync: a device did not get the library: {err}"),
                Err(err) => log::warn!("iptv sync: serving a device stopped: {err}"),
            },
        }
    }
}

/// The one device a session deals with; releasing it goes back to waiting.
struct Engaged<'a>(&'a Offer);

impl Engaged<'_> {
    /// The device has the library: the session ends without waiting again.
    fn done(self) {
        std::mem::forget(self);
    }
}

impl Drop for Engaged<'_> {
    fn drop(&mut self) {
        let _ = self.0.events.send(ShareEvent::Waiting);
        self.0.engaged.store(false, Ordering::Release);
    }
}

impl Offer {
    fn engage(&self) -> Result<Engaged<'_>, SyncError> {
        if self.engaged.swap(true, Ordering::AcqRel) {
            return Err(SyncError::Refused(Refusal::Busy));
        }
        Ok(Engaged(self))
    }

    async fn serve(&self, connection: &Connection) -> Result<Shared, SyncError> {
        let (mut send, mut recv) = timeout(HANDSHAKE_TIMEOUT, connection.accept_bi())
            .await
            .map_err(|_| SyncError::Timeout)?
            .map_err(|err| SyncError::Transport(format!("could not accept a stream: {err}")))?;
        let served = self.hand_over(connection, &mut send, &mut recv).await;
        if let Err(SyncError::Refused(reason)) = &served {
            let _ = write_control(&mut send, &WireMessage::Refused(*reason)).await;
            flush(&mut send).await;
        }
        served
    }

    async fn hand_over(
        &self,
        connection: &Connection,
        send: &mut SendStream,
        recv: &mut RecvStream,
    ) -> Result<Shared, SyncError> {
        let WireMessage::Hello {
            version,
            device_name,
            auth,
        } = read_control(recv).await?
        else {
            return Err(SyncError::Protocol("expected Hello"));
        };
        if version != WIRE_VERSION {
            return Err(SyncError::Refused(Refusal::Incompatible));
        }
        let device_name = sanitize_device_name(&device_name);
        let admissible = match &auth {
            AuthProof::Token(token) => self.ticket.verify_token(token),
            AuthProof::Ask { .. } => true,
            AuthProof::Number { .. } => false,
        };
        if !admissible {
            return Err(SyncError::Refused(Refusal::Unauthorized));
        }
        let engaged = if let AuthProof::Ask { commitment } = &auth {
            let code = self.compare(connection, send, recv, commitment).await?;
            let engaged = self.engage()?;
            self.ask(connection, &device_name, code).await?;
            engaged
        } else {
            self.engage()?
        };

        let _ = self.events.send(ShareEvent::Sending {
            device_name: device_name.clone(),
        });
        let library = WireMessage::Library {
            device_name: self.device_name.clone(),
            scope: self.scope,
            state: self.state.clone(),
        };
        let received = timeout(TRANSFER_TIMEOUT, async {
            write_msg(send, &library).await?;
            read_msg(recv, MAX_CONTROL_FRAME_BYTES).await
        })
        .await
        .map_err(|_| SyncError::Timeout)??;
        match received {
            WireMessage::Received { saved: true } => {
                engaged.done();
                Ok(Shared {
                    device_name,
                    counts: SyncCounts::from(&self.state),
                })
            }
            WireMessage::Received { saved: false } => Err(SyncError::Protocol(
                "the device could not store the library",
            )),
            _ => Err(SyncError::Protocol("expected Received")),
        }
    }

    /// Agrees with a device that found this one nearby on the number to show.
    async fn compare(
        &self,
        connection: &Connection,
        send: &mut SendStream,
        recv: &mut RecvStream,
        commitment: &[u8; 32],
    ) -> Result<String, SyncError> {
        // Counted until the user answers: the device learns the number first.
        // One that is refused here saw none, and does not count.
        let counted = self
            .dropped_asks
            .try_update(Ordering::AcqRel, Ordering::Acquire, |asks| {
                (asks < MAX_ASKS_DROPPED).then_some(asks + 1)
            });
        if counted.is_err() {
            return Err(SyncError::Refused(Refusal::Busy));
        }
        let ours = random()?;
        write_control(send, &WireMessage::Challenge { nonce: ours }).await?;
        let WireMessage::Reveal { nonce: theirs } = read_control(recv).await? else {
            return Err(SyncError::Protocol("expected Reveal"));
        };
        if blake3::hash(&theirs) != *commitment {
            return Err(SyncError::Refused(Refusal::Unauthorized));
        }
        Ok(comparison_code(
            &self.ticket.endpoint_id,
            connection.remote_id().as_bytes(),
            &ours,
            &theirs,
        ))
    }

    /// Lets this device's user decide.
    async fn ask(
        &self,
        connection: &Connection,
        device_name: &str,
        code: String,
    ) -> Result<(), SyncError> {
        let (answer, answered) = oneshot::channel();
        let request = ImportRequest {
            device_name: device_name.to_owned(),
            code,
            answer,
        };
        let _ = self.events.send(ShareEvent::Request(request));
        tokio::select! {
            answer = answered => {
                if answer.is_ok() {
                    self.dropped_asks.fetch_sub(1, Ordering::AcqRel);
                }
                match answer {
                    Ok(true) => Ok(()),
                    _ => Err(SyncError::Refused(Refusal::Declined)),
                }
            }
            gone = connection.closed() => {
                Err(SyncError::Transport(format!("the device left: {gone}")))
            }
            () = tokio::time::sleep(APPROVAL_TIMEOUT) => Err(SyncError::Refused(Refusal::Declined)),
        }
    }
}

/// The six digits both screens show while the sharing user decides.
///
/// A device between the two would hold a different connection, with different
/// keys, to each. The importer commits to its nonce before it learns the
/// sharer's, so such a device cannot search for keys or nonces that make both
/// numbers match: each ask has one chance in a million, and the user answers all
/// but [`MAX_ASKS_DROPPED`].
fn comparison_code(
    sharer: &[u8; 32],
    importer: &[u8; 32],
    ours: &[u8; 32],
    theirs: &[u8; 32],
) -> String {
    let mut hasher = blake3::Hasher::new_derive_key("patina sync 2 comparison code");
    for part in [sharer, importer, ours, theirs] {
        hasher.update(part);
    }
    let mut head = [0; 8];
    hasher.finalize_xof().fill(&mut head);
    format!("{:06}", u64::from_be_bytes(head) % 1_000_000)
}

/// The device to import from.
#[derive(Clone, Debug)]
pub enum ImportSource {
    /// The code it shows.
    Ticket(SyncTicket),
    /// Picked from the nearby list; its user approves.
    Nearby(NearbyDevice),
}

impl ImportSource {
    /// The sharing device's name, as far as its code or announcement tells.
    #[must_use]
    pub fn device_name(&self) -> &str {
        match self {
            Self::Ticket(ticket) => &ticket.device_name,
            Self::Nearby(device) => &device.device_name,
        }
    }

    fn address(&self) -> Result<EndpointAddr, SyncError> {
        match self {
            Self::Ticket(ticket) => ticket_address(ticket, TicketPurpose::Share),
            Self::Nearby(device) => nearby_address(device, TicketPurpose::Share),
        }
    }
}

/// Where `ticket` leads, if it is for `purpose`.
fn ticket_address(ticket: &SyncTicket, purpose: TicketPurpose) -> Result<EndpointAddr, SyncError> {
    if ticket.purpose != purpose {
        return Err(SyncError::WrongDirection);
    }
    let id = EndpointId::from_bytes(&ticket.endpoint_id)
        .map_err(|_| SyncError::InvalidTicket("invalid device ID"))?;
    Ok(dial_address(
        id,
        ticket.relay_url.as_deref(),
        &ticket.direct_addrs,
    ))
}

fn nearby_address(
    device: &NearbyDevice,
    purpose: TicketPurpose,
) -> Result<EndpointAddr, SyncError> {
    if device.purpose != purpose {
        return Err(SyncError::WrongDirection);
    }
    let id = EndpointId::from_str(&device.endpoint_id)
        .map_err(|_| SyncError::InvalidTicket("invalid device ID"))?;
    Ok(dial_address(
        id,
        device.relay_url.as_deref(),
        &device.direct_addrs,
    ))
}

fn dial_address(id: EndpointId, relay: Option<&str>, addrs: &[SocketAddr]) -> EndpointAddr {
    let mut address = EndpointAddr::new(id);
    if let Some(relay) = relay.and_then(|url| RelayUrl::from_str(url).ok()) {
        address = address.with_relay_url(relay);
    }
    for addr in addrs {
        address = address.with_ip_addr(*addr);
    }
    address
}

/// A library that arrived. The sharing device waits for
/// [`finish`](Self::finish) to learn whether it was stored.
pub struct Import {
    pub setup: Option<DeviceSetup>,
    pub device_name: String,
    pub scope: SyncScope,
    pub state: SyncState,
    endpoint: Bound,
    send: SendStream,
}

/// A library as it came off the wire, and where to confirm it.
struct Received {
    setup: Option<DeviceSetup>,
    device_name: String,
    scope: SyncScope,
    state: SyncState,
    send: SendStream,
}

impl Received {
    fn into_import(self, endpoint: Bound) -> Import {
        Import {
            setup: self.setup,
            device_name: sanitize_device_name(&self.device_name),
            scope: self.scope,
            // The sharer already limits it; never store more than it declared.
            state: self.state.filtered(self.scope),
            endpoint,
            send: self.send,
        }
    }
}

impl Import {
    /// Stops a pending setup decision if the sender cancels or times out.
    pub async fn sender_gone(&self) {
        let _ = self.send.stopped().await;
    }

    /// Reject a reviewed setup without reporting a storage error.
    pub async fn decline(mut self) {
        let _ = write_msg(&mut self.send, &WireMessage::Refused(Refusal::Declined)).await;
        flush(&mut self.send).await;
        self.endpoint.close().await;
    }

    /// Tells the sharing device whether the library was stored, and closes.
    pub async fn finish(mut self, saved: bool) {
        let _ = write_msg(&mut self.send, &WireMessage::Received { saved }).await;
        flush(&mut self.send).await;
        self.endpoint.close().await;
    }
}

/// Fetches the library `source` shares. `on_code` gets the number to show while
/// the other device's user decides; `connect_timeout` bounds reaching it.
pub async fn import(
    mode: TransportMode,
    source: &ImportSource,
    device_name: &str,
    connect_timeout: Duration,
    cancel: SyncCancel,
    on_code: impl FnOnce(String) + Send,
) -> Result<Import, SyncError> {
    let address = source.address()?;
    let endpoint = bind(mode, false).await?;
    let fetched = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(SyncError::Canceled),
        fetched = fetch(&endpoint, address, source, device_name, connect_timeout, on_code) => fetched,
    };
    match fetched {
        Ok(library) => Ok(library.into_import(endpoint)),
        Err(err) => {
            close_in_background(endpoint);
            Err(err)
        }
    }
}

/// Closing waits until the other side confirms, or for seconds when it is gone
/// already. Nobody should wait that long for an outcome that is known.
fn close_in_background(endpoint: Bound) {
    drop(tokio::spawn(async move { endpoint.close().await }));
}

async fn fetch(
    endpoint: &Endpoint,
    address: EndpointAddr,
    source: &ImportSource,
    device_name: &str,
    connect_timeout: Duration,
    on_code: impl FnOnce(String) + Send,
) -> Result<Received, SyncError> {
    let nonce: [u8; 32] = random()?;
    let auth = match source {
        ImportSource::Ticket(ticket) => AuthProof::Token(ticket.token),
        ImportSource::Nearby(_) => AuthProof::Ask {
            commitment: *blake3::hash(&nonce).as_bytes(),
        },
    };
    let asks = matches!(auth, AuthProof::Ask { .. });
    let hello = WireMessage::Hello {
        version: WIRE_VERSION,
        device_name: sanitize_device_name(device_name),
        auth,
    };
    let (connection, mut send, mut recv) =
        timeout(connect_timeout, dial(endpoint, address, &hello))
            .await
            .map_err(|_| SyncError::Timeout)??;

    // Without the comparison, a listed device gets nothing accepted, either.
    let compared = if asks {
        Some(read_control(&mut recv).await?)
    } else {
        None
    };
    let patience = match compared {
        None => TRANSFER_TIMEOUT,
        Some(WireMessage::Challenge { nonce: theirs }) => {
            write_control(&mut send, &WireMessage::Reveal { nonce }).await?;
            on_code(comparison_code(
                connection.remote_id().as_bytes(),
                endpoint.id().as_bytes(),
                &theirs,
                &nonce,
            ));
            // The sharer gives up first, so its answer arrives.
            APPROVAL_TIMEOUT + TRANSFER_TIMEOUT
        }
        Some(WireMessage::Refused(Refusal::Incompatible)) => return Err(SyncError::Incompatible),
        Some(WireMessage::Refused(reason)) => return Err(SyncError::Refused(reason)),
        Some(_) => return Err(SyncError::Protocol("expected Challenge")),
    };
    let reply = timeout(patience, read_msg(&mut recv, MAX_FRAME_BYTES))
        .await
        .map_err(|_| SyncError::Timeout)??;
    match reply {
        WireMessage::Library {
            device_name,
            scope,
            state,
        } => Ok(Received {
            setup: None,
            device_name,
            scope,
            state,
            send,
        }),
        WireMessage::Refused(Refusal::Incompatible) => Err(SyncError::Incompatible),
        WireMessage::Refused(reason) => Err(SyncError::Refused(reason)),
        _ => Err(SyncError::Protocol("expected a library")),
    }
}

/// The importing device, showing a code and a number for the one that has the
/// library.
pub struct ReceiveSession {
    endpoint: Bound,
    reception: Reception,
}

/// What every connection to a [`ReceiveSession`] is checked against.
struct Reception {
    ticket: SyncTicket,
    number: String,
    /// Named while its library is on the way; `None` when it failed.
    events: mpsc::UnboundedSender<Option<String>>,
    /// Devices that tried the number, right or wrong.
    tries: AtomicUsize,
    /// A device's library is on the way, or here.
    admitted: AtomicBool,
}

impl ReceiveSession {
    pub async fn start(
        mode: TransportMode,
        device_name: &str,
        events: mpsc::UnboundedSender<Option<String>>,
    ) -> Result<Self, SyncError> {
        let device_name = sanitize_device_name(device_name);
        let (endpoint, ticket) = listen(mode, TicketPurpose::Receive, &device_name).await?;
        let number = format!("{:06}", u64::from_be_bytes(random()?) % 1_000_000);
        Ok(Self {
            endpoint,
            reception: Reception {
                ticket,
                number,
                events,
                tries: AtomicUsize::new(0),
                admitted: AtomicBool::new(false),
            },
        })
    }

    /// The code to show.
    #[must_use]
    pub fn ticket(&self) -> &SyncTicket {
        &self.reception.ticket
    }

    /// The six digits to show for a device that finds this one nearby.
    #[must_use]
    pub fn number(&self) -> &str {
        &self.reception.number
    }

    /// As [`ShareSession::announcement`].
    #[must_use]
    pub fn announcement(&self) -> Option<(NearbyDevice, u16)> {
        announcement(&self.endpoint, &self.reception.ticket)
    }

    /// Waits for a library. Ends with [`SyncError::Timeout`] when the code ran out
    /// and with [`SyncError::NumberSpent`] when its number was tried too often.
    /// Neither cuts off a library that is on its way.
    pub async fn serve(self, lifetime: Duration, cancel: SyncCancel) -> Result<Import, SyncError> {
        let Self {
            endpoint,
            reception,
        } = self;
        let received = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(SyncError::Canceled),
            received = receive(&endpoint, Arc::new(reception), lifetime) => received,
        };
        match received {
            Ok(library) => Ok(library.into_import(endpoint)),
            Err(err) => {
                close_in_background(endpoint);
                Err(err)
            }
        }
    }

    /// Closes the endpoint without serving.
    pub async fn close(self) {
        self.endpoint.close().await;
    }
}

async fn receive(
    endpoint: &Endpoint,
    reception: Arc<Reception>,
    lifetime: Duration,
) -> Result<Received, SyncError> {
    let expiry = tokio::time::sleep(lifetime);
    tokio::pin!(expiry);
    let mut expired = false;
    // Dropped, and every connection with it, once a library is here.
    let mut connections = JoinSet::new();
    loop {
        let spent = reception.tries.load(Ordering::Acquire) >= MAX_NUMBER_TRIES;
        if !reception.admitted.load(Ordering::Acquire) {
            if expired {
                return Err(SyncError::Timeout);
            }
            if spent && connections.is_empty() {
                return Err(SyncError::NumberSpent);
            }
        }
        let open = !expired && !spent && connections.len() < MAX_CONNECTIONS;
        tokio::select! {
            () = &mut expiry, if !expired => expired = true,
            incoming = endpoint.accept(), if open => {
                let incoming = incoming.ok_or(SyncError::Canceled)?;
                let reception = Arc::clone(&reception);
                connections.spawn(async move {
                    let connection = timeout(HANDSHAKE_TIMEOUT, incoming)
                        .await
                        .map_err(|_| SyncError::Timeout)?
                        .map_err(|err| SyncError::Transport(format!("handshake failed: {err}")))?;
                    reception.serve(&connection).await
                });
            }
            Some(received) = connections.join_next() => match received {
                Ok(Ok(library)) => return Ok(library),
                Ok(Err(err)) => log::warn!("iptv sync: no library from a device: {err}"),
                Err(err) => log::warn!("iptv sync: receiving stopped: {err}"),
            },
        }
    }
}

impl Reception {
    async fn serve(&self, connection: &Connection) -> Result<Received, SyncError> {
        let (mut send, mut recv) = timeout(HANDSHAKE_TIMEOUT, connection.accept_bi())
            .await
            .map_err(|_| SyncError::Timeout)?
            .map_err(|err| SyncError::Transport(format!("could not accept a stream: {err}")))?;
        let device_name = match self.admit(connection, &mut send, &mut recv).await {
            Ok(device_name) => device_name,
            Err(err) => {
                if let SyncError::Refused(reason) = &err {
                    let _ = write_control(&mut send, &WireMessage::Refused(*reason)).await;
                    flush(&mut send).await;
                }
                return Err(err);
            }
        };
        let _ = self.events.send(Some(device_name));
        match self.take_library(&mut send, &mut recv).await {
            Ok((device_name, scope, state, setup)) => Ok(Received {
                setup,
                device_name,
                scope,
                state,
                send,
            }),
            Err(err) => {
                let _ = self.events.send(None);
                self.admitted.store(false, Ordering::Release);
                Err(err)
            }
        }
    }

    /// Checks that the device knows this one's code or number; its name.
    async fn admit(
        &self,
        connection: &Connection,
        send: &mut SendStream,
        recv: &mut RecvStream,
    ) -> Result<String, SyncError> {
        let WireMessage::Hello {
            version,
            device_name,
            auth,
        } = read_control(recv).await?
        else {
            return Err(SyncError::Protocol("expected Hello"));
        };
        if version != WIRE_VERSION {
            return Err(SyncError::Refused(Refusal::Incompatible));
        }
        let unauthorized = SyncError::Refused(Refusal::Unauthorized);
        match &auth {
            AuthProof::Token(token) if self.ticket.verify_token(token) => {}
            AuthProof::Number { message } => {
                // Counted first: the answer lets the device check one guess.
                if self.tries.fetch_add(1, Ordering::AcqRel) >= MAX_NUMBER_TRIES {
                    return Err(unauthorized);
                }
                let (pairing, ours) = Pairing::receiver(
                    &self.number,
                    connection.remote_id().as_bytes(),
                    &self.ticket.endpoint_id,
                );
                let proofs = pairing.finish(message)?;
                let paired = WireMessage::Paired {
                    message: ours,
                    proof: *proofs.receiver.as_bytes(),
                };
                write_control(send, &paired).await?;
                let WireMessage::Proof(proof) = read_control(recv).await? else {
                    return Err(SyncError::Protocol("expected Proof"));
                };
                // Compares in constant time.
                if proofs.sharer != proof {
                    return Err(unauthorized);
                }
            }
            _ => return Err(unauthorized),
        }
        if self.admitted.swap(true, Ordering::AcqRel) {
            return Err(SyncError::Refused(Refusal::Busy));
        }
        Ok(sanitize_device_name(&device_name))
    }

    async fn take_library(
        &self,
        send: &mut SendStream,
        recv: &mut RecvStream,
    ) -> Result<(String, SyncScope, SyncState, Option<DeviceSetup>), SyncError> {
        let ready = WireMessage::Ready {
            device_name: self.ticket.device_name.clone(),
        };
        let library = timeout(TRANSFER_TIMEOUT, async {
            write_msg(send, &ready).await?;
            read_msg(recv, MAX_FRAME_BYTES).await
        })
        .await
        .map_err(|_| SyncError::Timeout)??;
        match library {
            WireMessage::Library {
                device_name,
                scope,
                state,
            } => Ok((device_name, scope, state, None)),
            WireMessage::Setup {
                device_name,
                scope,
                state,
                setup,
            } => Ok((device_name, scope, state, Some(setup))),
            _ => Err(SyncError::Protocol("expected a library")),
        }
    }
}

/// One side of SPAKE2 over the number, bound to both devices' keys: a device
/// between the two holds other keys and gets nowhere with their messages.
struct Pairing(Spake2<Ed25519Group>);

/// What each side sends to prove it knows the number.
struct PairingProofs {
    sharer: blake3::Hash,
    receiver: blake3::Hash,
}

impl Pairing {
    fn sharer(number: &str, sharer: &[u8; 32], receiver: &[u8; 32]) -> (Self, Vec<u8>) {
        let (state, message) = Spake2::start_a(
            &Password::new(number),
            &Identity::new(sharer),
            &Identity::new(receiver),
        );
        (Self(state), message)
    }

    fn receiver(number: &str, sharer: &[u8; 32], receiver: &[u8; 32]) -> (Self, Vec<u8>) {
        let (state, message) = Spake2::start_b(
            &Password::new(number),
            &Identity::new(sharer),
            &Identity::new(receiver),
        );
        (Self(state), message)
    }

    fn finish(self, theirs: &[u8]) -> Result<PairingProofs, SyncError> {
        let key = self
            .0
            .finish(theirs)
            .map_err(|_| SyncError::Protocol("unusable pairing message"))?;
        let key = Zeroizing::new(key);
        let proof = |context| blake3::Hash::from_bytes(blake3::derive_key(context, &key));
        Ok(PairingProofs {
            sharer: proof("patina sync 2 pairing, sharer"),
            receiver: proof("patina sync 2 pairing, receiver"),
        })
    }
}

/// The device to send this library to.
#[derive(Clone)]
pub enum SendTarget {
    /// The code it shows.
    Ticket(SyncTicket),
    /// Picked from the nearby list, with the number it shows.
    Nearby {
        device: NearbyDevice,
        number: String,
    },
}

/// Explicit extras for a transfer initiated by the sender.
pub struct Transfer {
    pub state: SyncState,
    pub setup: Option<DeviceSetup>,
}

impl From<SyncState> for Transfer {
    fn from(state: SyncState) -> Self {
        Self { state, setup: None }
    }
}

/// Brings what `scope` includes of this device's library to `target`.
pub async fn send(
    mode: TransportMode,
    target: &SendTarget,
    transfer: impl Into<Transfer>,
    scope: SyncScope,
    device_name: &str,
    connect_timeout: Duration,
    cancel: SyncCancel,
) -> Result<Shared, SyncError> {
    let Transfer { state, setup } = transfer.into();
    let address = match target {
        SendTarget::Ticket(ticket) => ticket_address(ticket, TicketPurpose::Receive)?,
        SendTarget::Nearby { device, .. } => nearby_address(device, TicketPurpose::Receive)?,
    };
    let endpoint = bind(mode, false).await?;
    let device_name = sanitize_device_name(device_name);
    let sent = async {
        let admitted = introduce(&endpoint, address, target, &device_name);
        let (stream, receiver) = timeout(connect_timeout, admitted)
            .await
            .map_err(|_| SyncError::Timeout)??;
        let state = state.filtered(scope);
        let counts = SyncCounts::from(&state);
        let library = match setup {
            Some(setup) => WireMessage::Setup {
                device_name,
                scope,
                state,
                setup,
            },
            None => WireMessage::Library {
                device_name,
                scope,
                state,
            },
        };
        bring(stream, &library).await?;
        Ok(Shared {
            device_name: receiver,
            counts,
        })
    };
    let sent = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(SyncError::Canceled),
        sent = sent => sent,
    };
    close_in_background(endpoint);
    sent
}

/// A connection, held because dropping it would close it, and its stream.
type Stream = (Connection, SendStream, RecvStream);

/// Connects and gets admitted; the other device's name.
async fn introduce(
    endpoint: &Endpoint,
    address: EndpointAddr,
    target: &SendTarget,
    device_name: &str,
) -> Result<(Stream, String), SyncError> {
    let (auth, pairing) = match target {
        SendTarget::Ticket(ticket) => (AuthProof::Token(ticket.token), None),
        SendTarget::Nearby { number, .. } => {
            let (pairing, message) =
                Pairing::sharer(number, endpoint.id().as_bytes(), address.id.as_bytes());
            (AuthProof::Number { message }, Some(pairing))
        }
    };
    let hello = WireMessage::Hello {
        version: WIRE_VERSION,
        device_name: device_name.to_owned(),
        auth,
    };
    let (connection, mut send, mut recv) = dial(endpoint, address, &hello).await?;
    let mut reply = read_control(&mut recv).await?;
    if let Some(pairing) = pairing {
        match reply {
            WireMessage::Paired { message, proof } => {
                let proofs = pairing.finish(&message)?;
                // Nothing goes to a device that does not know its own number.
                if proofs.receiver != proof {
                    return Err(SyncError::WrongNumber);
                }
                let proof = WireMessage::Proof(*proofs.sharer.as_bytes());
                write_msg(&mut send, &proof).await?;
                reply = read_control(&mut recv).await?;
            }
            WireMessage::Refused(Refusal::Unauthorized) => return Err(SyncError::WrongNumber),
            WireMessage::Refused(_) => {}
            _ => return Err(SyncError::Protocol("expected Paired")),
        }
    }
    match reply {
        WireMessage::Ready { device_name } => {
            Ok(((connection, send, recv), sanitize_device_name(&device_name)))
        }
        WireMessage::Refused(reason) => Err(SyncError::Refused(reason)),
        _ => Err(SyncError::Protocol("expected Ready")),
    }
}

async fn bring(stream: Stream, library: &WireMessage) -> Result<(), SyncError> {
    let (_connection, mut send, mut recv) = stream;
    let received = timeout(TRANSFER_TIMEOUT, async {
        write_msg(&mut send, library).await?;
        read_msg(&mut recv, MAX_CONTROL_FRAME_BYTES).await
    })
    .await
    .map_err(|_| SyncError::Timeout)??;
    match received {
        WireMessage::Refused(Refusal::Declined) => Err(SyncError::Refused(Refusal::Declined)),
        WireMessage::Received { saved: true } => Ok(()),
        WireMessage::Received { saved: false } => Err(SyncError::Protocol(
            "the device could not store the library",
        )),
        _ => Err(SyncError::Protocol("expected Received")),
    }
}

/// Connects and says hello.
async fn dial(
    endpoint: &Endpoint,
    address: EndpointAddr,
    hello: &WireMessage,
) -> Result<Stream, SyncError> {
    let connection = endpoint
        .connect(address, SYNC_ALPN)
        .await
        .map_err(|err| SyncError::Transport(format!("could not connect: {err}")))?;
    let (mut send, recv) = connection
        .open_bi()
        .await
        .map_err(|err| SyncError::Transport(format!("could not open a stream: {err}")))?;
    write_msg(&mut send, hello).await?;
    Ok((connection, send, recv))
}

/// Opens an endpoint others can reach and the one-time code that leads to it.
async fn listen(
    mode: TransportMode,
    purpose: TicketPurpose,
    device_name: &str,
) -> Result<(Bound, SyncTicket), SyncError> {
    let endpoint = bind(mode, true).await?;
    if mode == TransportMode::Network {
        let _ = timeout(ONLINE_WAIT, endpoint.online()).await;
    }
    let addr = endpoint.addr();
    let ticket = SyncTicket {
        purpose,
        endpoint_id: *addr.id.as_bytes(),
        relay_url: addr.relay_urls().next().map(ToString::to_string),
        direct_addrs: useful_addresses(addr.ip_addrs().copied()),
        token: random()?,
        device_name: device_name.to_owned(),
    };
    Ok((endpoint, ticket))
}

// Admission and shutdown share a single barrier. A queued writer prevents
// fresh endpoints from starting, including stale tasks after a slow export.
static DIRECT: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());
pub(crate) type Admission = tokio::sync::RwLockReadGuard<'static, ()>;

pub(crate) fn admit() -> Result<Admission, SyncError> {
    DIRECT.try_read().map_err(|_| SyncError::Canceled)
}

/// Keep this guard until direct networking is explicitly allowed again.
pub async fn suspend_direct() -> tokio::sync::RwLockWriteGuard<'static, ()> {
    DIRECT.write().await
}

struct Bound {
    endpoint: Endpoint,
    _admission: Admission,
}

impl std::ops::Deref for Bound {
    type Target = Endpoint;
    fn deref(&self) -> &Endpoint {
        &self.endpoint
    }
}

async fn bind(mode: TransportMode, accepting: bool) -> Result<Bound, SyncError> {
    let admission = admit()?;
    let mut builder = match mode {
        TransportMode::Network => Endpoint::builder(presets::N0),
        TransportMode::LoopbackOnly => Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .bind_addr(std::net::SocketAddrV4::new(
                std::net::Ipv4Addr::LOCALHOST,
                0,
            ))
            .map_err(|err| SyncError::Transport(format!("could not bind loopback address: {err}")))?
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled),
    };
    // One stream is all there is. The rest would only let a stranger fill this
    // device's memory with data nobody reads.
    builder = builder.transport_config(
        QuicTransportConfig::builder()
            .max_concurrent_bidi_streams(1u8.into())
            .max_concurrent_uni_streams(0u8.into())
            .receive_window(RECEIVE_WINDOW.into())
            .datagram_receive_buffer_size(None)
            .build(),
    );
    if accepting {
        builder = builder.alpns(vec![SYNC_ALPN.to_vec()]);
    }
    let endpoint = builder
        .bind()
        .await
        .map_err(|err| SyncError::Transport(format!("could not open an endpoint: {err}")))?;
    Ok(Bound {
        endpoint,
        _admission: admission,
    })
}

/// The addresses worth a place in the code: a device on the same network needs
/// one of the private IPv4 ones, the rest only save the relay a step.
fn useful_addresses(addrs: impl Iterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    fn rank(addr: &SocketAddr) -> Option<u8> {
        match addr.ip() {
            IpAddr::V4(ip) if ip.is_unspecified() || ip.is_link_local() => None,
            IpAddr::V4(ip) if ip.is_private() => Some(0),
            IpAddr::V4(_) => Some(1),
            IpAddr::V6(ip) if ip.is_unspecified() || ip.is_unicast_link_local() => None,
            IpAddr::V6(_) => Some(2),
        }
    }
    let mut ranked: Vec<_> = addrs
        .filter_map(|addr| rank(&addr).map(|rank| (rank, addr)))
        .collect();
    ranked.sort_unstable();
    ranked.dedup();
    let ipv6 = ranked.iter().filter(|(rank, _)| *rank == 2).count();
    // IPv6 addresses cost three times the room and come in many: two do.
    ranked.truncate((ranked.len() - ipv6 + ipv6.min(2)).min(MAX_DIRECT_ADDRS));
    ranked.into_iter().map(|(_, addr)| addr).collect()
}

fn random<const N: usize>() -> Result<[u8; N], SyncError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)
        .map_err(|_| SyncError::Transport("random generator unavailable".to_owned()))?;
    Ok(bytes)
}

async fn write_msg(send: &mut SendStream, msg: &WireMessage) -> Result<(), SyncError> {
    let frame = encode_frame(msg)?;
    send.write_all(frame.as_slice())
        .await
        .map_err(|err| SyncError::Transport(format!("failed sending: {err}")))
}

/// Sends a small message. A device that refuses to take it is not waited for.
async fn write_control(send: &mut SendStream, msg: &WireMessage) -> Result<(), SyncError> {
    timeout(HANDSHAKE_TIMEOUT, write_msg(send, msg))
        .await
        .map_err(|_| SyncError::Timeout)?
}

/// Ends the stream and waits, briefly, until the other side has it all.
async fn flush(send: &mut SendStream) {
    let _ = send.finish();
    let _ = timeout(FLUSH_TIMEOUT, send.stopped()).await;
}

/// Reads a message a device that is not admitted yet owes right away.
async fn read_control(recv: &mut RecvStream) -> Result<WireMessage, SyncError> {
    timeout(HANDSHAKE_TIMEOUT, read_msg(recv, MAX_CONTROL_FRAME_BYTES))
        .await
        .map_err(|_| SyncError::Timeout)?
}

async fn read_msg(recv: &mut RecvStream, max_bytes: usize) -> Result<WireMessage, SyncError> {
    let mut len = [0u8; 4];
    recv.read_exact(&mut len)
        .await
        .map_err(|err| SyncError::Transport(format!("failed receiving: {err}")))?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max_bytes {
        return Err(SyncError::Protocol(
            "incoming sync message exceeds size limit",
        ));
    }
    let mut body = Zeroizing::new(vec![0u8; len]);
    recv.read_exact(body.as_mut_slice())
        .await
        .map_err(|err| SyncError::Transport(format!("failed receiving: {err}")))?;
    decode_body(body.as_slice())
}

#[cfg(test)]
mod tests;
