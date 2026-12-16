//! One owned incoming MPEG-TS stream, shared by playback and capture.
//!
//! HLS is read sequentially using the recorder's existing bounded parser. Local
//! consumers see TS, never provider addresses or identity headers. The last
//! owner cancels ingestion and all local connections. Slow consumers fail with
//! a gap instead of blocking playback or silently losing recording bytes.
use crate::{
    playback::{PlaybackPolicy, PlaybackRelay},
    recording::{self, CaptureState, Failure, Sink},
};
use iptv_import::CancelToken;
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    net::{Ipv4Addr, TcpListener},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Notify, watch},
    task::AbortHandle,
};

const CHUNK: usize = 188 * 348;
const BUFFER: usize = 4 * 1024 * 1024;
const CLIENTS: usize = 12;
const PRE_ROLL: usize = 512 * 1024;
/// A player's live HLS starts this many segments before the newest, like
/// FFmpeg's own HLS reader, so one late segment does not interrupt it.
const LIVE_START_BACK: usize = 2;
/// A player connection waiting this long for new media gets a null TS packet,
/// so neither the local relay nor the player mistakes a provider's late
/// segment for a dead connection. The ingest owns stall detection.
const KEEPALIVE: Duration = if cfg!(test) {
    Duration::from_millis(200)
} else {
    Duration::from_secs(5)
};
/// The relay's and the player's read timeout: a wait at least this long is
/// one the keepalive saved from a reconnect, so the diagnostic log shows it.
const LONG_WAIT: Duration = KEEPALIVE.saturating_mul(3);
/// Idle downstream write deadline for a live player connection. Live players
/// can legitimately pause reading past 15 s while playing out a bursty startup
/// or multi-segment buffer; this remains bounded so dead consumers still
/// release their client slot.
const DOWNSTREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a new player GET waits for its first media chunk before answering
/// `503 Service Unavailable` instead of holding the socket without headers.
const FIRST_CHUNK_TIMEOUT: Duration = Duration::from_secs(10);
/// MPEG-TS stuffing (PID 0x1FFF), which every demuxer discards.
const NULL_PACKET: [u8; 188] = {
    let mut packet = [0xff; 188];
    packet[0] = 0x47;
    packet[1] = 0x1f;
    packet[2] = 0xff;
    packet[3] = 0x10;
    packet
};

#[derive(Default)]
struct Buffer {
    #[cfg(test)]
    ingest_task: Option<tokio::task::Id>,
    chunks: VecDeque<(u64, Arc<[u8]>)>,
    /// Arrival timestamp per retained chunk sequence, so slow readers measure
    /// provider quiet time from the first subsequent chunk rather than a later
    /// overwrite of `last_media_at`.
    chunk_arrivals: BTreeMap<u64, tokio::time::Instant>,
    next: u64,
    bytes: usize,
    /// Every byte accepted from the provider, for the diagnostic log.
    received: u64,
    /// When the last whole media packets arrived from the provider.
    last_media_at: Option<tokio::time::Instant>,
    /// Current allowed inter-arrival gap (TS burst cadence or HLS playlist allowance).
    allowed_gap: Duration,
    /// Gap allowance when the last media arrived, before any later empty reloads.
    last_media_gap: Duration,
    /// Whether this receive attempt found an HLS segment to download.
    hls_segment_requested: bool,
    ended: Option<Failure>,
    readers: BTreeMap<u64, u64>,
    reader_id: u64,
    pre_roll: Vec<u8>,
    pre_roll_valid: bool,
    pre_roll_at: Option<tokio::time::Instant>,
    #[cfg(any(test, feature = "test-support"))]
    proactive_reconnects: Vec<tokio::time::Instant>,
}
struct Shared {
    buffer: Mutex<Buffer>,
    changed: Notify,
}
impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Buffer> {
        self.buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
struct Owner {
    url: String,
    shared: Arc<Shared>,
    lifetime: CancelToken,
    closed: watch::Receiver<bool>,
    ready: watch::Receiver<Option<Result<(), Failure>>>,
    validated: watch::Receiver<Checked>,
    server: AbortHandle,
}
impl Drop for Owner {
    fn drop(&mut self) {
        self.shared.lock().ended = Some(Failure::Network);
        self.shared.changed.notify_waiters();
        self.lifetime.cancel();
        self.server.abort();
    }
}
/// Clones retain the original incoming connection independently of any player.
#[derive(Clone)]
pub struct LiveInput(Arc<Owner>);
impl LiveInput {
    /// Returns only after its first segment (a TS stream's first packets)
    /// passed validation. Unsupported transports
    /// leave no live owner, allowing the caller's permitted independent path.
    /// Must run on the host's owned Tokio executor.
    pub async fn start(
        url: &str,
        headers: &[(String, String)],
        policy: PlaybackPolicy,
    ) -> Result<Self, Failure> {
        Self::start_with_cancel(url, headers, policy, CancelToken::new()).await
    }

    /// Cancellation is honored until the first media is accepted. Afterwards
    /// the input lifetime belongs to its owners, so a zap cannot stop capture.
    pub async fn start_with_cancel(
        url: &str,
        headers: &[(String, String)],
        policy: PlaybackPolicy,
        prepare_cancel: CancelToken,
    ) -> Result<Self, Failure> {
        let input = Self::begin_with_cancel(url, headers, policy, prepare_cancel)?;
        // Ingestion waits for a consumer once it has offered its first
        // packets; this one takes them until the first segment is decided.
        let validated = input.first_segment();
        let mut probe = LiveReader::new(input.0.shared.clone());
        let drain = async move {
            while probe.next().await.is_ok() {}
            std::future::pending::<()>().await;
        };
        let validated = tokio::select! {
            result = validated => result,
            () = drain => unreachable!("the drain never ends"),
        };
        match validated {
            Ok(()) => Ok(input),
            Err(failure) => {
                input.shutdown().await;
                Err(failure)
            }
        }
    }

    /// Begin an owned preparation without awaiting provider I/O, allowing the
    /// host to register its original account lease before yielding control.
    pub fn begin_with_cancel(
        url: &str,
        headers: &[(String, String)],
        policy: PlaybackPolicy,
        prepare_cancel: CancelToken,
    ) -> Result<Self, Failure> {
        let relay = PlaybackRelay::start_live_with_policy(url, headers, policy)
            .map_err(|_| Failure::Network)?;
        let client = recording::client()?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| Failure::Network)?;
        listener
            .set_nonblocking(true)
            .map_err(|_| Failure::Network)?;
        let mut random = [0u8; 24];
        getrandom::fill(&mut random).map_err(|_| Failure::Network)?;
        let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let path = format!("/{token}/live.ts");
        let local = listener.local_addr().map_err(|_| Failure::Network)?;
        let port = local.port();
        let url = format!("http://{local}{path}");
        let shared = Arc::new(Shared {
            buffer: Mutex::default(),
            changed: Notify::new(),
        });
        let (ready, started) = watch::channel(None);
        let (validated, checked) = watch::channel(None);
        let first = Arc::new(AtomicBool::new(false));
        let lifetime = CancelToken::new();
        let ending = lifetime.clone();
        let (closed_tx, closed) = watch::channel(false);
        let prepared = first.clone();
        let mut sink = Fanout {
            shared: shared.clone(),
            ready: Some(ready),
            validated: Some(validated),
            pending: Vec::new(),
            first,
            partial: false,
        };
        tokio::spawn(async move {
            #[cfg(test)]
            {
                sink.shared.lock().ingest_task = Some(tokio::task::id());
            }
            let mut state = CaptureState::default();
            let canceled_preparation = async {
                prepare_cancel.canceled().await;
                if prepared.load(Ordering::Acquire) {
                    std::future::pending::<()>().await;
                }
            };
            let started = Instant::now();
            let (outcome, why) = tokio::select! {
                biased;
                _ = ending.canceled() => (Err(Failure::Network), "its last owner let go"),
                _ = canceled_preparation => (Err(Failure::Network), "it was canceled while opening"),
                result = receive_with_retries(&client, &relay, &mut sink, &mut state, port) => {
                    let why = match result {
                        Ok(()) => "the provider ended the stream",
                        Err(Failure::Network) => "the provider stream failed",
                        Err(Failure::Unsupported) => "the stream is not MPEG-TS",
                        Err(Failure::Gap) => "the provider skipped segments",
                        Err(Failure::Limit | Failure::Storage) => "it reached a limit",
                    };
                    (result, why)
                }
            };
            log::info!(
                "iptv live input {port}: ended after {:.1} s and {} KiB: {why}",
                started.elapsed().as_secs_f64(),
                sink.shared.lock().received / 1024,
            );
            let failure = outcome.err().unwrap_or(Failure::Network);
            relay.shutdown().await;
            if let Some(ready) = sink.ready.take() {
                let _ = ready.send(Some(Err(failure)));
            }
            if let Some(validated) = sink.validated.take() {
                let _ = validated.send(Some((Err(failure), Instant::now())));
            }
            sink.shared.lock().ended = Some(failure);
            sink.shared.changed.notify_waiters();
            let _ = closed_tx.send(true);
        });
        let server_shared = Arc::downgrade(&shared);
        let server_cancel = lifetime.clone();
        let registration = crate::local_relay::Registration::new(&url);
        let server = tokio::spawn(async move {
            let _registration = registration;
            let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                server_cancel.cancel();
                return;
            };
            serve_connections(|| listener.accept(), path, server_shared, port).await;
        });
        let owner = Self(Arc::new(Owner {
            url,
            shared,
            lifetime,
            closed,
            ready: started,
            validated: checked,
            server: server.abort_handle(),
        }));
        Ok(owner)
    }
    /// The first media packets arrived: a player may open the input now.
    /// An HLS segment's packets are taken as they arrive, so its first
    /// segment may still fail validation: see [`LiveInput::first_segment`].
    pub async fn ready(&self) -> Result<(), Failure> {
        outcome(self.0.ready.clone()).await
    }
    /// The first HLS segment arrived whole and passed validation (a TS
    /// stream: its first packets). An `Unsupported` or `Limit` failure means
    /// this stream cannot be shared and its provider's own transport should
    /// play it. Holds no owner: the input may end while this waits.
    pub fn first_segment(&self) -> impl Future<Output = Result<(), Failure>> + Send + 'static {
        let mut checked = self.0.validated.clone();
        async move {
            loop {
                if let Some((result, _)) = *checked.borrow_and_update() {
                    return result;
                }
                checked.changed().await.map_err(|_| Failure::Network)?;
            }
        }
    }
    /// [`LiveInput::first_segment`]'s outcome, read without waiting. It is
    /// set before the input's consumers see it end, and holds no owner.
    pub fn validation(&self) -> Validation {
        Validation(self.0.validated.clone())
    }
    pub fn is_ready(&self) -> bool {
        *self.0.ready.borrow() == Some(Ok(()))
    }
    pub fn url(&self) -> &str {
        &self.0.url
    }
    pub fn is_running(&self) -> bool {
        self.0.shared.lock().ended.is_none()
    }
    /// Capture starts at the live edge with a bounded current PAT interval and retains
    /// the incoming owner itself. Slow readers report an explicit gap.
    pub fn subscribe(&self) -> LiveReader {
        let mut reader = LiveReader::new(self.0.shared.clone());
        reader.owner = Some(self.0.clone());
        reader
    }
    /// Retire an uncommitted input before opening its replacement.
    pub async fn shutdown(self) {
        self.0.lifetime.cancel();
        let mut closed = self.0.closed.clone();
        while !*closed.borrow_and_update() {
            if closed.changed().await.is_err() {
                break;
            }
        }
    }
    pub fn same_input(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    /// Virtual-clock timestamps of proactive in-place reconnects triggered by
    /// this input's rate monitors.
    #[cfg(any(test, feature = "test-support"))]
    pub fn proactive_reconnect_times(&self) -> Vec<tokio::time::Instant> {
        self.0.shared.lock().proactive_reconnects.clone()
    }
}

/// How long a live input keeps retrying failed provider requests after
/// its last media, while its players play what they hold.
const RETRY_WINDOW: Duration = Duration::from_secs(30);
const RETRY_DELAY: Duration = Duration::from_secs(1);

/// Reads the provider, retrying after the first segment (or a progressive TS
/// stream's first packets) passed its checks: live HLS resumes at the segment
/// it needed next, and a progressive TS stream reopens at the live edge when
/// the provider ends the HTTP response, so players stay connected instead of
/// hitting a 503 and waiting for the stall watchdog. First-segment failures
/// and complete HLS playlists (`#EXT-X-ENDLIST`) still end the input at once.
trait LiveReceive {
    fn receive<'a>(
        &'a mut self,
        sink: &'a mut Fanout,
        state: &'a mut CaptureState,
    ) -> impl Future<Output = Result<(), Failure>> + Send + 'a;
    fn cancel_inflight(&mut self) -> impl Future<Output = ()> + Send + '_ {
        async {}
    }
}

struct RelayReceive<'r> {
    client: &'r reqwest::Client,
    relay: &'r PlaybackRelay,
}

impl LiveReceive for RelayReceive<'_> {
    fn receive<'a>(
        &'a mut self,
        sink: &'a mut Fanout,
        state: &'a mut CaptureState,
    ) -> impl Future<Output = Result<(), Failure>> + Send + 'a {
        recording::receive(self.client, self.relay, sink, state)
    }
    fn cancel_inflight(&mut self) -> impl Future<Output = ()> + Send + '_ {
        self.relay.cancel_inflight()
    }
}

async fn receive_with_retries(
    client: &reqwest::Client,
    relay: &PlaybackRelay,
    sink: &mut Fanout,
    state: &mut CaptureState,
    port: u16,
) -> Result<(), Failure> {
    let mut upstream = RelayReceive { client, relay };
    receive_with_retries_using(sink, state, port, &mut upstream).await
}

#[derive(Clone, Copy)]
struct LateHlsRetry {
    playlist_deadline: tokio::time::Instant,
    failure_deadline: tokio::time::Instant,
}

impl LateHlsRetry {
    async fn expire(self, shared: &Shared, received: u64) {
        tokio::time::sleep_until(self.playlist_deadline).await;
        let downloading = {
            let buffer = shared.lock();
            buffer.received == received && buffer.hls_segment_requested
        };
        if downloading && self.playlist_deadline < self.failure_deadline {
            // The playlist published a segment in time. It now has its usual
            // fetch budget, subject to the consecutive failure deadline.
            tokio::time::sleep_until(self.failure_deadline).await;
        }
        if shared.lock().received > received {
            // The retry became a live read. Normal stream deadlines apply.
            std::future::pending().await
        }
    }
}

async fn receive_with_retries_using(
    sink: &mut Fanout,
    state: &mut CaptureState,
    port: u16,
    upstream: &mut impl LiveReceive,
) -> Result<(), Failure> {
    let mut received = 0;
    let mut failing_since = None;
    let mut late_retry: Option<LateHlsRetry> = None;
    let mut late_recovery = false;
    let mut out_of_window_reopen_used = false;
    let started_at = tokio::time::Instant::now();
    loop {
        let attempt_started = tokio::time::Instant::now();
        let recovery = late_retry.take().map(|retry| {
            sink.shared.lock().hls_segment_requested = false;
            (retry, sink.shared.clone())
        });
        let result = {
            let receive = upstream.receive(sink, state);
            if let Some((retry, shared)) = recovery {
                if attempt_started >= retry.playlist_deadline {
                    return Err(Failure::Network);
                }
                tokio::select! {
                    biased;
                    () = retry.expire(&shared, received) => return Err(Failure::Network),
                    result = receive => result,
                }
            } else {
                receive.await
            }
        };
        let (now, last_media_at, last_media_gap) = {
            let buffer = sink.shared.lock();
            (buffer.received, buffer.last_media_at, buffer.last_media_gap)
        };
        let made_progress = now > received;
        if made_progress {
            received = now;
            failing_since = None;
            late_recovery = false;
            out_of_window_reopen_used = false;
        }
        let failed_at = tokio::time::Instant::now();
        let quiet_for = failed_at - last_media_at.unwrap_or(started_at);
        let failing_since = *failing_since.get_or_insert(failed_at);
        let rate_aborted = state.take_rate_aborted();
        let within_window = quiet_for < RETRY_WINDOW;
        let failure_remaining = RETRY_WINDOW.saturating_sub(failed_at - failing_since);
        let out_of_window_reopen = !within_window
            && rate_aborted
            && !out_of_window_reopen_used
            && (!late_recovery || !failure_remaining.is_zero());
        if out_of_window_reopen && late_recovery {
            // An announced segment can still stall. Its proactive reopen
            // shares the same failure budget as the late retry that found it.
            let deadline = failed_at + failure_remaining;
            late_retry = Some(LateHlsRetry {
                playlist_deadline: deadline,
                failure_deadline: deadline,
            });
        } else if !within_window && !rate_aborted && state.is_live_hls() {
            // A late HLS reload can fail within the last media's publication
            // allowance. Keep that deadline and the consecutive failure budget.
            let remaining = last_media_gap.saturating_sub(quiet_for);
            if !remaining.is_zero() && !failure_remaining.is_zero() {
                late_recovery = true;
                late_retry = Some(LateHlsRetry {
                    playlist_deadline: failed_at + remaining.min(failure_remaining),
                    failure_deadline: failed_at + failure_remaining,
                });
            }
        }
        let retry = matches!(result, Err(Failure::Network | Failure::Gap))
            // A first segment that fails ends the input, so its strikes can
            // send the stream to the provider's own transport.
            && sink.validated.is_none()
            && !state.hls_ended()
            // Preserve one consumable proactive reopen after an allowed HLS
            // playlist wait (which can be close to RETRY_WINDOW); reset only
            // when whole media packets arrive so repeated prefix-then-trickle
            // attempts cannot retry forever.
            && (within_window || out_of_window_reopen || late_retry.is_some());
        if !retry {
            return result;
        }
        if out_of_window_reopen {
            out_of_window_reopen_used = true;
        }
        // Discard any torn trailing TS packet so the reopened response starts
        // cleanly on a 188-byte packet boundary.
        sink.pending.clear();
        if std::mem::take(&mut sink.partial) {
            // Its whole packets already went out; never send them twice.
            state.skip_segment();
        }
        // A progressive live TS server that ended a sustained response is
        // reopened at once so the player's buffer bridges without a gap;
        // a client-side rate abort cancels any in-flight relay request and
        // awaits local upstream teardown before opening its replacement;
        // rapid EOFs and failures without new media back off to avoid spinning.
        let immediate =
            !state.resumes_hls() && made_progress && attempt_started.elapsed() >= RETRY_DELAY;
        if rate_aborted {
            log::info!("iptv live input {port}: provider throughput stalled; reopening");
            #[cfg(any(test, feature = "test-support"))]
            sink.shared
                .lock()
                .proactive_reconnects
                .push(tokio::time::Instant::now());
            upstream.cancel_inflight().await;
        } else if result == Err(Failure::Gap) {
            log::info!("iptv live input {port}: the provider skipped segments; resuming");
        } else if immediate {
            log::info!("iptv live input {port}: the provider ended the response; reopening");
        } else {
            let retry_at = tokio::time::Instant::now() + RETRY_DELAY;
            if late_retry.is_some_and(|retry| retry.playlist_deadline <= retry_at) {
                return result;
            }
            log::info!("iptv live input {port}: a provider request failed; retrying");
            tokio::time::sleep_until(retry_at).await;
        }
    }
}

/// A first segment's validation result, and when it was decided.
type Checked = Option<(Result<(), Failure>, Instant)>;

/// A live input's first-segment validation, for reading after it ended.
#[derive(Clone)]
pub struct Validation(watch::Receiver<Checked>);
/// Where a [`Validation`] stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Validated {
    /// The first segment is still arriving.
    Pending,
    /// Decided at that instant.
    Settled(Result<(), Failure>, Instant),
    /// The input went away without deciding (its task was dropped).
    Abandoned,
}
impl Validation {
    pub fn state(&self) -> Validated {
        match *self.0.borrow() {
            Some((result, at)) => Validated::Settled(result, at),
            None if self.0.has_changed().is_err() => Validated::Abandoned,
            None => Validated::Pending,
        }
    }
}

/// A watched preparation step's result, once it has one.
async fn outcome(mut step: watch::Receiver<Option<Result<(), Failure>>>) -> Result<(), Failure> {
    loop {
        if let Some(result) = *step.borrow_and_update() {
            return result;
        }
        step.changed().await.map_err(|_| Failure::Network)?;
    }
}

struct Fanout {
    shared: Arc<Shared>,
    ready: Option<watch::Sender<Option<Result<(), Failure>>>>,
    validated: Option<watch::Sender<Checked>>,
    pending: Vec<u8>,
    first: Arc<AtomicBool>,
    /// Packets of an HLS segment that has not finished arriving were sent.
    partial: bool,
}
impl Sink for Fanout {
    fn accepts_master_playlist(&self) -> bool {
        false
    }
    fn buffers_segments(&self) -> bool {
        false
    }
    fn live_start_back(&self) -> usize {
        LIVE_START_BACK
    }
    fn checks_live_rate(&self) -> bool {
        true
    }
    fn hls_segment_requested(&mut self) {
        self.shared.lock().hls_segment_requested = true;
    }
    fn segment_complete(&mut self) {
        self.partial = false;
        if let Some(validated) = self.validated.take() {
            let _ = validated.send(Some((Ok(()), Instant::now())));
        }
    }
    fn set_allowed_gap(&mut self, gap: Duration) {
        self.shared.lock().allowed_gap = gap;
    }
    async fn write(&mut self, bytes: &[u8]) -> Result<(), Failure> {
        self.pending.extend_from_slice(bytes);
        let whole = self.pending.len() / 188 * 188;
        if !self.pending[..whole]
            .as_chunks::<188>()
            .0
            .iter()
            .all(|packet| packet[0] == 0x47)
        {
            return Err(Failure::Unsupported);
        }
        if whole == 0 {
            return Ok(());
        }
        self.partial = true;
        for chunk in self.pending[..whole].chunks(CHUNK) {
            // Any advancing consumer keeps ingestion moving. Bound read-ahead
            // by the furthest cursor, so a stalled reader cannot stop healthy
            // playback or capture; laggards fall behind the retained window.
            loop {
                let notified = self.shared.changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                let wait = {
                    let buffer = self.shared.lock();
                    match buffer.readers.values().max() {
                        Some(cursor) => {
                            buffer
                                .chunks
                                .iter()
                                .filter(|(sequence, _)| sequence >= cursor)
                                .map(|(_, bytes)| bytes.len())
                                .sum::<usize>()
                                >= BUFFER / 2
                        }
                        None => buffer.next > 0,
                    }
                };
                if !wait {
                    break;
                }
                notified.await;
            }
            let mut buffer = self.shared.lock();
            retain_preroll(&mut buffer, chunk);
            let sequence = buffer.next;
            buffer.next = buffer.next.checked_add(1).ok_or(Failure::Limit)?;
            buffer.bytes += chunk.len();
            buffer.received += chunk.len() as u64;
            let now = tokio::time::Instant::now();
            buffer.last_media_at = Some(now);
            buffer.last_media_gap = buffer.allowed_gap;
            buffer.chunk_arrivals.insert(sequence, now);
            buffer.chunks.push_back((sequence, Arc::from(chunk)));
            while buffer.bytes > BUFFER {
                let (evicted, removed) = buffer.chunks.pop_front().expect("nonempty buffer");
                buffer.chunk_arrivals.remove(&evicted);
                buffer.bytes -= removed.len();
            }
            drop(buffer);
            self.shared.changed.notify_waiters();
            self.first.store(true, Ordering::Release);
            if let Some(ready) = self.ready.take() {
                let _ = ready.send(Some(Ok(())));
            }
        }
        self.pending.drain(..whole);
        Ok(())
    }
}

// Retain exact TS bytes beginning at the latest PAT packet. This bounded
// pre-roll preserves the latest PAT section's continuation and following media
// in their original order; a multi-section PAT may complete only after capture
// continues live. A new PAT atomically replaces the old interval, so changing
// program versions/PIDs never injects obsolete cached PMT/media packets.
fn retain_preroll(buffer: &mut Buffer, bytes: &[u8]) {
    for packet in bytes.as_chunks::<188>().0 {
        let pid = (u16::from(packet[1] & 0x1f) << 8) | u16::from(packet[2]);
        if pid == 0 && packet[1] & 0xc0 == 0x40 && packet[3] & 0x10 != 0 {
            buffer.pre_roll.clear();
            buffer.pre_roll_valid = true;
            buffer.pre_roll_at = Some(tokio::time::Instant::now());
        }
        if buffer.pre_roll_valid {
            if buffer.pre_roll.len() + 188 > PRE_ROLL {
                buffer.pre_roll.clear();
                buffer.pre_roll_valid = false;
            } else {
                buffer.pre_roll.extend_from_slice(packet);
            }
        }
    }
}

/// A direct capture reader holds no player, surface or UI state.
pub struct LiveReader {
    shared: Arc<Shared>,
    cursor: u64,
    id: u64,
    prelude: Option<Arc<[u8]>>,
    owner: Option<Arc<Owner>>,
}
impl Drop for LiveReader {
    fn drop(&mut self) {
        self.shared.lock().readers.remove(&self.id);
        self.shared.changed.notify_waiters();
    }
}
impl LiveReader {
    fn new(shared: Arc<Shared>) -> Self {
        let (cursor, id, prelude) = {
            let mut b = shared.lock();
            let cursor = b.next;
            b.reader_id += 1;
            let id = b.reader_id;
            b.readers.insert(id, cursor);
            let prelude = (!b.pre_roll.is_empty()
                && b.pre_roll_at
                    .is_some_and(|at| at.elapsed() <= Duration::from_secs(2)))
            .then(|| Arc::from(b.pre_roll.as_slice()));
            (cursor, id, prelude)
        };
        shared.changed.notify_waiters();
        Self {
            shared,
            cursor,
            id,
            prelude,
            owner: None,
        }
    }
    pub async fn next(&mut self) -> Result<Arc<[u8]>, Failure> {
        self.next_with_arrival().await.map(|(bytes, _)| bytes)
    }

    async fn next_with_arrival(
        &mut self,
    ) -> Result<(Arc<[u8]>, Option<tokio::time::Instant>), Failure> {
        if let Some(bytes) = self.prelude.take() {
            return Ok((bytes, None));
        }
        loop {
            let notified = self.shared.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut buffer = self.shared.lock();
                let first = buffer
                    .chunks
                    .front()
                    .map_or(buffer.next, |(sequence, _)| *sequence);
                if self.cursor < first {
                    return Err(Failure::Gap);
                }
                if let Some((sequence, bytes)) = buffer.chunks.get((self.cursor - first) as usize) {
                    let arrived_at = buffer.chunk_arrivals.get(sequence).copied();
                    let bytes = bytes.clone();
                    self.cursor += 1;
                    if let Some(cursor) = buffer.readers.get_mut(&self.id) {
                        *cursor = self.cursor;
                    }
                    drop(buffer);
                    self.shared.changed.notify_waiters();
                    return Ok((bytes, arrived_at));
                }
                if let Some(failure) = buffer.ended {
                    return Err(failure);
                }
            }
            notified.await;
        }
    }
}

async fn serve_connections<F, A>(mut accept: F, path: String, shared: Weak<Shared>, port: u16)
where
    F: FnMut() -> A,
    A: std::future::Future<Output = io::Result<(tokio::net::TcpStream, std::net::SocketAddr)>>,
{
    let mut clients = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            Some(_) = clients.join_next(), if !clients.is_empty() => {},
            connection = accept(), if clients.len() < CLIENTS => {
                match connection {
                    Ok((socket, _)) => {
                        let shared = shared.clone();
                        let path = path.clone();
                        clients.spawn(async move { let _ = serve(socket, &path, shared, port).await; });
                    }
                    // Resource pressure must not retire a still-owned capability
                    // or its clients. Back off rather than spin on accept errors.
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        }
    }
}

async fn serve(
    mut socket: impl AsyncRead + AsyncWrite + Unpin,
    path: &str,
    shared: Weak<Shared>,
    port: u16,
) -> io::Result<()> {
    let mut request = Vec::new();
    tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let byte = socket.read_u8().await?;
            request.push(byte);
            if request.ends_with(b"\r\n\r\n") {
                break;
            }
            if request.len() > 4096 {
                return Err(io::Error::other("Request too long"));
            }
        }
        Ok(())
    })
    .await
    .map_err(io::Error::other)??;
    let request = std::str::from_utf8(&request).map_err(io::Error::other)?;
    let mut first = request
        .lines()
        .next()
        .unwrap_or_default()
        .split_whitespace();
    let method = first.next().unwrap_or_default();
    if !matches!(method, "GET" | "HEAD") || first.next() != Some(path) {
        socket
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    }
    // A 200 promises media. An input that has ended (its provider closed
    // the stream, or a finite playlist reached its end) has none for a new
    // connection, not even its retained pre-roll. Answered with an empty
    // 200, a player's next open (mpv's live spare, a reconnect) cannot
    // recognize the empty body and reports an unsupported format, which is
    // never retried (#137). So answer only once there are bytes, or say
    // the input is gone: a player retries that, with a fresh input.
    let Some(shared) = shared.upgrade() else {
        return unavailable(&mut socket).await;
    };
    let mut reader = LiveReader::new(shared);
    let ended = reader.shared.lock().ended.is_some();
    let first = if ended {
        return unavailable(&mut socket).await;
    } else if method == "HEAD" {
        None
    } else {
        // Wait at least FIRST_CHUNK_TIMEOUT, or through the input's currently
        // allowed inter-arrival gap (e.g. a healthy bursty TS or HLS playlist
        // gap), capped at RETRY_WINDOW so a silent input still returns 503.
        let deadline = {
            let now = tokio::time::Instant::now();
            let buffer = reader.shared.lock();
            let base = now + FIRST_CHUNK_TIMEOUT;
            let cadence_deadline = buffer
                .last_media_at
                .map(|last| last + buffer.allowed_gap.min(RETRY_WINDOW))
                .unwrap_or(base);
            base.max(cadence_deadline).min(now + RETRY_WINDOW)
        };
        match tokio::time::timeout_at(deadline, reader.next()).await {
            Ok(Ok(bytes)) => Some(bytes),
            Ok(Err(_)) | Err(_) => return unavailable(&mut socket).await,
        }
    };
    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n").await?;
    let Some(mut bytes) = first else {
        return Ok(());
    };
    let started = tokio::time::Instant::now();
    let mut sent = 0u64;
    let why = 'serve: loop {
        match write_with_idle_timeout(&mut socket, &bytes, DOWNSTREAM_WRITE_TIMEOUT).await {
            Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                break "the player stopped reading for 60 s";
            }
            Err(_) => break "the player closed its connection",
            Ok(()) => sent += bytes.len() as u64,
        }
        let mut reader_wait = Duration::ZERO;
        let mut keepalive_write_wait = Duration::ZERO;
        let last_media_before = reader.shared.lock().last_media_at;
        let (next_bytes, arrived_at) = loop {
            // `next_with_arrival` keeps no state across a cancelled wait.
            let read_started = tokio::time::Instant::now();
            match tokio::time::timeout(KEEPALIVE, reader.next_with_arrival()).await {
                Ok(Ok(item)) => {
                    reader_wait += read_started.elapsed();
                    break item;
                }
                Ok(Err(Failure::Gap)) => break 'serve "the player fell behind the live buffer",
                Ok(Err(_)) => break 'serve "the input ended",
                Err(_) => {
                    reader_wait += read_started.elapsed();
                    let write_started = tokio::time::Instant::now();
                    match write_with_idle_timeout(
                        &mut socket,
                        &NULL_PACKET,
                        DOWNSTREAM_WRITE_TIMEOUT,
                    )
                    .await
                    {
                        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                            break 'serve "the player stopped reading for 60 s";
                        }
                        Err(_) => break 'serve "the player closed its connection",
                        Ok(()) => keepalive_write_wait += write_started.elapsed(),
                    }
                }
            }
        };
        bytes = next_bytes;
        if reader_wait >= KEEPALIVE {
            let provider_quiet = last_media_before
                .zip(arrived_at)
                .map(|(before, after)| after.saturating_duration_since(before));
            // A wait this long ended the player's connection before the
            // keepalive existed; shorter ones are routine between segments.
            let level = if reader_wait >= LONG_WAIT {
                log::Level::Info
            } else {
                log::Level::Debug
            };
            match provider_quiet {
                Some(quiet) if keepalive_write_wait >= Duration::from_millis(50) => log::log!(
                    level,
                    "iptv live input {port}: new media arrived after {:.1} s reader wait (provider quiet {:.1} s, downstream write wait {:.1} s); the player stayed connected",
                    reader_wait.as_secs_f64(),
                    quiet.as_secs_f64(),
                    keepalive_write_wait.as_secs_f64(),
                ),
                Some(quiet) => log::log!(
                    level,
                    "iptv live input {port}: new media arrived after {:.1} s reader wait (provider quiet {:.1} s); the player stayed connected",
                    reader_wait.as_secs_f64(),
                    quiet.as_secs_f64(),
                ),
                None => log::log!(
                    level,
                    "iptv live input {port}: new media arrived after {:.1} s; the player stayed connected",
                    reader_wait.as_secs_f64(),
                ),
            }
        }
    };
    log::info!(
        "iptv live input {port}: a player connection ended after {:.1} s and {} KiB: {why}",
        started.elapsed().as_secs_f64(),
        sent / 1024,
    );
    Err(io::Error::other(why))
}

async fn write_with_idle_timeout(
    socket: &mut (impl AsyncWrite + Unpin),
    mut bytes: &[u8],
    timeout: Duration,
) -> io::Result<()> {
    while !bytes.is_empty() {
        match tokio::time::timeout(timeout, socket.write(bytes)).await {
            Ok(Ok(0)) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Ok(Ok(written)) => bytes = &bytes[written..],
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err(io::Error::from(io::ErrorKind::TimedOut)),
        }
    }
    Ok(())
}

/// The input has ended: a transient refusal (a player reconnects, which
/// starts a fresh input), never an empty stream.
async fn unavailable(socket: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
    socket
        .write_all(
            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        )
        .await
}

#[cfg(test)]
mod soak_tests;
#[cfg(test)]
mod tests;
