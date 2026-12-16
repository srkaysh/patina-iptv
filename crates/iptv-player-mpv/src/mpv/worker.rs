//! The thread that talks to mpv. GTK's main thread renders mpv's video, and
//! mpv's render API forbids blocking mpv calls on the render thread (the
//! core may wait for a frame while the call waits for the core: the UI
//! froze up to a second when zapping). So every command, property and event
//! goes through this thread; the main thread only queues [`Cmd`]s and reads
//! [`Note`]s.
//!
//! Live streams play on across a connection the server closes ([`Bridge`]):
//! providers cut live HLS (a playlist reload refused once the redirect's
//! token expired) and MPEG-TS (the connection closed) every minute or so.
//! Once a live entry plays, the same address is appended as a spare entry;
//! mpv's `prefetch-playlist` opens it as soon as the current one has been
//! read to its end, while the buffered rest still plays, and goes on to it
//! without a gap. ffmpeg's `reconnect_streamed`/`reconnect_at_eof` are not
//! used for this: they re-request every HLS playlist and segment served
//! without a length, so live HLS falls behind and stalls.

use std::ffi::{CStr, CString, c_int};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::ffi;
use super::handle::Mpv;
use super::stats::{EntryContext, PlaybackEvent, PlaybackStats, SeekStatus};

/// mpv's warning level: what the failure clues read.
const LOG_WARN: c_int = 30;

/// A live entry that played shorter than this before it ended is not
/// bridged: its end goes to the app, whose retries back off.
const MIN_BRIDGED: Duration = Duration::from_secs(5);

/// ffmpeg's options for opening a spare entry ([`Bridge::restarted`]).
const SPARE_OPTIONS: &str = "live_start_index=-2";

/// Identity of one accepted load. Clones identify the same operation; a new
/// allocation cannot collide with a still-retained command or reply.
#[derive(Clone, Debug)]
pub struct LoadId(Arc<()>);
impl LoadId {
    pub(super) fn new() -> Self {
        Self(Arc::new(()))
    }
}
impl PartialEq for LoadId {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for LoadId {}

/// What the main thread asks of mpv.
pub enum Cmd {
    /// Disable automatic handoff for a test of the app's own retry path.
    /// Queue before the first load; other players retain their usual bridge.
    #[cfg(all(test, target_os = "linux"))]
    DisableBridge,
    /// Ends the thread as a bug in it would (a test of the app noticing).
    #[cfg(all(test, target_os = "linux"))]
    Panic,
    /// A response-only command, after consuming every native event and wakeup.
    #[cfg(all(test, target_os = "linux"))]
    QuietReply(Arc<AtomicBool>),
    /// Test observation of this worker's actual guarded downstream relay.
    #[cfg(all(test, target_os = "linux"))]
    WriteTimeouts(Sender<usize>),
    /// Override `demuxer-max-bytes` / `demuxer-max-back-bytes` applied on each
    /// load, for tests that exercise stalled-writer backpressure.
    #[cfg(all(test, target_os = "linux"))]
    OverrideDemuxerCache {
        max_bytes: &'static str,
        max_back_bytes: &'static str,
    },
    /// A bounded synthetic pending command; never changes production ordering.
    #[cfg(all(test, target_os = "linux"))]
    Hold {
        entered: Sender<()>,
        release: Receiver<()>,
    },
    /// `loadfile <url> replace`, from the default tracks (video and audio
    /// automatic, no subtitles) with `options` set first
    /// ([`super::map::load_options`]); answered by [`Note::Loading`]. A
    /// `live` stream is bridged across connections the server closes.
    Load {
        load: LoadId,
        public_only: bool,
        allow_https_downgrade: bool,
        url: String,
        live: bool,
        options: Vec<(&'static str, String)>,
    },
    Stop,
    PlaybackDiagnostics(bool),
    Set(&'static str, String),
    /// The HTTP options for the next load.
    Http {
        source: Option<String>,
        user_agent: String,
        fields: Vec<String>,
    },
    /// Answered by [`Note::Position`] when mpv knows it.
    Position,
    /// Sample decoded timestamps only for opted-in desktop playback.
    #[cfg(not(target_os = "ios"))]
    Cadence(i64),
    Seek {
        id: u64,
        ms: u64,
    },
    Timeline {
        token: u64,
        seek_id: u64,
    },
    /// Answered by [`Note::Fps`] and [`Note::Channels`], as far as known
    /// (an unchanged value is not observed again for the next file).
    Format,
}

/// What mpv said, as owned values (in mpv's order).
pub enum Note {
    /// The playlist entry one accepted load made (`None`: refused).
    Loading {
        load: LoadId,
        entry: Option<i64>,
    },
    /// Refused before Loading: completes one accepted command exactly once.
    LoadRejected {
        load: LoadId,
        code: &'static str,
    },
    /// The hook failed after Loading already completed the command. The handle
    /// has lost its guard, so this fails only its still-current load/entry.
    GuardFailed {
        load: Option<LoadId>,
        entry: Option<i64>,
    },
    TransportError(&'static str),
    Started(i64),
    Ended {
        entry: i64,
        reason: c_int,
        error: c_int,
    },
    /// The current live entry was read to its end (the server closed it)
    /// and mpv plays on with this spare entry of the same address, already
    /// open: not an end.
    Bridged(i64),
    /// Playback (re)started; with the audio output in use.
    Restarted {
        audio_out: Option<String>,
    },
    Buffering(bool),
    Width(i64),
    Height(i64),
    Aspect(f64),
    /// A warning or error (read for failure clues, never kept or logged),
    /// or an output format line (logged).
    Log {
        warn: bool,
        text: String,
    },
    /// `time-pos` in seconds.
    Position(f64),
    #[cfg(not(target_os = "ios"))]
    Cadence(i64, Option<f64>),
    Timeline {
        token: u64,
        seek_id: u64,
        seconds: f64,
        duration: Option<f64>,
        seekable: bool,
    },
    /// `track-list` changed: mpv's JSON of it.
    Tracks(String),
    /// `container-fps`.
    Fps(f64),
    /// `audio-params/channel-count`.
    Channels(i64),
}

pub struct Worker {
    mpv: Arc<Mpv>,
    queue: Arc<Mutex<Vec<Cmd>>>,
    quit: Arc<AtomicBool>,
    /// The `on_load` hook guards loads: added once per handle, and given
    /// up for good when a refused address could not be replaced
    /// ([`Bridge::guarded`]); a replacement thread inherits it.
    guarded: Arc<AtomicBool>,
    player: u64,
    thread: Option<JoinHandle<()>>,
    #[cfg(all(test, target_os = "linux"))]
    drop_entered: Option<Sender<()>>,
    /// Disconnected once the thread has ended, whatever ended it: a panic
    /// or mpv shutting down. `notify` runs once more after that.
    pub notes: Receiver<Note>,
}

impl Worker {
    /// Starts the thread; `notify` runs (on it) after notes were sent, and
    /// when it ends.
    pub fn spawn(mpv: Arc<Mpv>, player: u64, notify: impl Fn() + Send + 'static) -> Worker {
        // SAFETY: a live initialized handle and static NUL-terminated hook name.
        let guarded = unsafe { ffi::mpv_hook_add(mpv.0, 0, c"on_load".as_ptr(), 0) } >= 0;
        Self::start(mpv, Arc::new(AtomicBool::new(guarded)), player, notify)
    }

    /// A new thread for this worker's handle, after its own ended. The
    /// handle keeps its hook and properties; commands queued for the old
    /// thread are gone.
    pub fn replacement(&self, notify: impl Fn() + Send + 'static) -> Worker {
        Self::start(self.mpv.clone(), self.guarded.clone(), self.player, notify)
    }

    fn start(
        mpv: Arc<Mpv>,
        guarded: Arc<AtomicBool>,
        player: u64,
        notify: impl Fn() + Send + 'static,
    ) -> Worker {
        let (tx, notes) = channel();
        let queue = Arc::new(Mutex::new(Vec::new()));
        let quit = Arc::new(AtomicBool::new(false));
        let policy = super::POLICY.get();
        let thread = {
            let (mpv, queue, quit, guarded) =
                (mpv.clone(), queue.clone(), quit.clone(), guarded.clone());
            std::thread::Builder::new()
                .name("iptv-mpv".into())
                .spawn(move || {
                    /// Tells the main loop once the thread ends, after
                    /// `tx` is gone, so its drain sees the disconnection.
                    struct Ended<F: Fn()>(F);
                    impl<F: Fn()> Drop for Ended<F> {
                        fn drop(&mut self) {
                            (self.0)();
                        }
                    }
                    let ended = Ended(notify);
                    // Dropped before `ended` (reverse order), also when
                    // `run` unwinds.
                    let tx = tx;
                    let mut bridge = Bridge::new();
                    bridge.policy = policy;
                    bridge.player = player;
                    bridge.guarded = guarded.load(Ordering::Acquire);
                    run(&mpv, &queue, &quit, &tx, &ended.0, &mut bridge, &guarded);
                })
                .map_err(|e| log::error!("iptv mpv: no control thread ({e})"))
                .ok()
        };
        Worker {
            mpv,
            queue,
            quit,
            guarded,
            player,
            thread,
            #[cfg(all(test, target_os = "linux"))]
            drop_entered: None,
            notes,
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn observe_drop(&mut self, entered: Sender<()>) {
        self.drop_entered = Some(entered);
    }

    pub fn send(&self, cmd: Cmd) {
        if let Ok(mut q) = self.queue.lock() {
            q.push(cmd);
        }
        self.mpv.wakeup();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Release);
        #[cfg(all(test, target_os = "linux"))]
        if let Some(entered) = self.drop_entered.take() {
            let _ = entered.send(());
        }
        self.mpv.wakeup();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(
    mpv: &Mpv,
    queue: &Mutex<Vec<Cmd>>,
    quit: &AtomicBool,
    tx: &Sender<Note>,
    notify: &impl Fn(),
    bridge: &mut Bridge,
    guarded: &AtomicBool,
) {
    let mut stats = PlaybackStats::new(bridge.player);
    loop {
        if quit.load(Ordering::Acquire) {
            return;
        }
        let cmds = queue.lock().map(|mut q| std::mem::take(&mut *q));
        let mut sent = false;
        #[cfg(all(test, target_os = "linux"))]
        let mut quiet_reply = None;
        for cmd in cmds.unwrap_or_default() {
            #[cfg(all(test, target_os = "linux"))]
            if let Cmd::QuietReply(marker) = &cmd {
                quiet_reply = Some(marker.clone());
            }
            for note in execute(mpv, cmd, bridge, &stats) {
                sent |= tx.send(note).is_ok();
            }
        }
        // Waits for an event or a wake-up (`send`, `drop`), then takes
        // whatever else is queued.
        let measure = bridge.guarded && stats.enabled(bridge.playback_diagnostics);
        let mut timeout = if sent {
            0.0
        } else if measure {
            stats.timeout()
        } else {
            -1.0
        };
        loop {
            // SAFETY: a live handle; the event is valid until the next wait,
            // and only this thread waits.
            let ev = unsafe { &*ffi::mpv_wait_event(mpv.0, timeout) };
            timeout = 0.0;
            match ev.event_id {
                ffi::MPV_EVENT_NONE => break,
                ffi::MPV_EVENT_SHUTDOWN => return,
                ffi::MPV_EVENT_HOOK if !ev.data.is_null() => {
                    let path = mpv.get(c"stream-open-filename").unwrap_or_default();
                    let allowed = bridge
                        .transport
                        .as_ref()
                        .is_some_and(|relay| relay.owns_url(&path));
                    // Worker-only unit fixtures synthesize tones without IO.
                    let allowed = allowed || (cfg!(test) && path.starts_with("av://lavfi:"));
                    let retired = !allowed && bridge.retired(&path);
                    let spare_prefetch =
                        allowed && bridge.spare.is_some() && bridge.started == bridge.current;
                    let hook_entry = if !allowed {
                        None
                    } else if spare_prefetch {
                        bridge.spare
                    } else {
                        bridge.current
                    };
                    stats.record_event(
                        bridge.playback_diagnostics,
                        None,
                        bridge.entry_context(hook_entry),
                        PlaybackEvent::OnLoadHook {
                            allowed,
                            retired,
                            spare_prefetch,
                            started_entry: bridge.started,
                        },
                    );
                    if !allowed {
                        let denied = mpv.try_set(
                            "stream-open-filename",
                            "iptv-blocked://unsupported-reference",
                        );
                        if !denied {
                            // Never continue an original path after failed
                            // substitution. Keep the hook blocked until handle
                            // teardown and refuse subsequent source loads.
                            bridge.guarded = false;
                            guarded.store(false, Ordering::Release);
                            sent |= tx
                                .send(Note::GuardFailed {
                                    load: bridge.load_request.clone(),
                                    entry: bridge.current,
                                })
                                .is_ok();
                            bridge.retire_transport();
                            continue;
                        }
                        if !retired {
                            sent |= tx
                                .send(Note::TransportError(
                                    "ERROR_CODE_PARSING_CONTAINER_UNSUPPORTED",
                                ))
                                .is_ok();
                        }
                    }
                    // SAFETY: MPV_EVENT_HOOK carries this struct until next wait;
                    // continuing it exactly once releases the blocked load.
                    unsafe {
                        let hook = &*(ev.data as *const ffi::mpv_event_hook);
                        ffi::mpv_hook_continue(mpv.0, hook.id);
                    }
                }
                _ => {
                    if ev.event_id == ffi::MPV_EVENT_END_FILE
                        && let Some(code) = bridge
                            .transport
                            .as_ref()
                            .and_then(|transport| transport.take_error_code())
                    {
                        sent |= tx.send(Note::TransportError(code)).is_ok();
                    }
                    if let Some(note) = bridge.event(mpv, ev, &stats).or_else(|| convert(mpv, ev)) {
                        stats.note(&note);
                        sent |= tx.send(note).is_ok();
                    }
                }
            }
        }
        if sent {
            #[cfg(all(test, target_os = "linux"))]
            if let Some(marker) = &quiet_reply {
                marker.store(true, Ordering::Relaxed);
            }
            notify();
            #[cfg(all(test, target_os = "linux"))]
            if let Some(marker) = quiet_reply {
                marker.store(false, Ordering::Relaxed);
            }
        }
        if measure && bridge.guarded {
            stats.sample(mpv);
        }
    }
}

/// Runs `cmd`; what it answers.
fn execute(mpv: &Mpv, cmd: Cmd, bridge: &mut Bridge, stats: &PlaybackStats) -> Vec<Note> {
    match cmd {
        Cmd::PlaybackDiagnostics(enabled) => {
            bridge.playback_diagnostics = enabled;
            Vec::new()
        }
        #[cfg(all(test, target_os = "linux"))]
        Cmd::DisableBridge => {
            bridge.enabled = false;
            Vec::new()
        }
        #[cfg(all(test, target_os = "linux"))]
        Cmd::Panic => std::panic::resume_unwind(Box::new("synthetic control thread failure")),
        #[cfg(all(test, target_os = "linux"))]
        Cmd::QuietReply(_) => {
            // Only used with an idle fixture. Consume even a pending command
            // wakeup, so no unrelated native event can publish this reply.
            loop {
                // SAFETY: only the control thread waits on this live handle.
                if unsafe { (*ffi::mpv_wait_event(mpv.0, 0.0)).event_id } == ffi::MPV_EVENT_NONE {
                    break;
                }
            }
            vec![Note::Width(12_345)]
        }
        #[cfg(all(test, target_os = "linux"))]
        Cmd::WriteTimeouts(reply) => {
            let _ = reply.send(
                bridge
                    .transport
                    .as_ref()
                    .map_or(0, |relay| relay.write_timeouts()),
            );
            Vec::new()
        }
        #[cfg(all(test, target_os = "linux"))]
        Cmd::OverrideDemuxerCache {
            max_bytes,
            max_back_bytes,
        } => {
            bridge.demuxer_cache_override = Some((max_bytes, max_back_bytes));
            Vec::new()
        }
        #[cfg(all(test, target_os = "linux"))]
        Cmd::Hold { entered, release } => {
            entered.send(()).unwrap();
            // The test parent supervises the entire drop handshake.
            release.recv().expect("synthetic control release");
            Vec::new()
        }
        Cmd::Load {
            load,
            url,
            live,
            options,
            public_only,
            allow_https_downgrade,
        } => {
            if !bridge.guarded {
                return vec![Note::LoadRejected {
                    load,
                    code: "ERROR_CODE_PARSING_CONTAINER_UNSUPPORTED",
                }];
            }
            // Track choices are options: they would carry over to this file.
            mpv.set("vid", "auto");
            mpv.set("aid", "auto");
            mpv.set("sid", "no");
            // Also clears the bridge's spare options.
            for (name, value) in &options {
                mpv.set(name, value);
            }
            #[cfg(all(test, target_os = "linux"))]
            if let Some((max_bytes, max_back_bytes)) = bridge.demuxer_cache_override {
                mpv.set("demuxer-max-bytes", max_bytes);
                mpv.set("demuxer-max-back-bytes", max_back_bytes);
            }
            bridge.retire_transport();
            let url = if url
                .get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
                || url
                    .get(..8)
                    .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
            {
                let has_guard = mpv.get(c"protocol-list").is_some_and(|protocols| {
                    protocols
                        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                        .any(|protocol| protocol == "patina-relay-guard-v1")
                });
                #[cfg(all(test, target_os = "linux"))]
                let has_guard = has_guard && bridge.guard_fault != Some(GuardFault::Marker);
                if !has_guard {
                    mpv.command(&["stop"]);
                    return vec![Note::LoadRejected {
                        load,
                        code: "ERROR_CODE_PARSING_CONTAINER_UNSUPPORTED",
                    }];
                }
                let mut policy = (bridge.policy)(public_only);
                policy.allow_https_downgrade = allow_https_downgrade;
                let relay = if live {
                    iptv_net::playback::PlaybackRelay::start_live_with_policy(
                        &url,
                        &bridge.headers,
                        policy,
                    )
                } else {
                    iptv_net::playback::PlaybackRelay::start_with_policy(
                        &url,
                        &bridge.headers,
                        policy,
                    )
                };
                let Ok(transport) = relay else {
                    mpv.command(&["stop"]);
                    return vec![Note::Loading { load, entry: None }];
                };
                let lavf = options
                    .iter()
                    .find(|(name, _)| *name == "demuxer-lavf-o")
                    .map(|(_, value)| value.as_str())
                    .unwrap_or_default();
                let configured = native_guard(mpv, transport.prefix(), lavf);
                #[cfg(all(test, target_os = "linux"))]
                let configured = configured && bridge.guard_fault != Some(GuardFault::Options);
                if !configured {
                    mpv.command(&["stop"]);
                    return vec![Note::LoadRejected {
                        load,
                        code: "ERROR_CODE_PARSING_CONTAINER_UNSUPPORTED",
                    }];
                }
                let local = transport.url().to_owned();
                bridge.transport = Some(transport);
                local
            } else {
                mpv.set("stream-lavf-o", "");
                url
            };
            let ok = mpv.command(&["loadfile", &url, "replace"]);
            // The new entry is the playlist's last (`replace` may keep the
            // stopping one until it ends).
            let id = ok.then(|| last_entry(mpv)).flatten();
            bridge.load_request = Some(load.clone());
            bridge.load(url, live, id);
            stats.record_event(
                bridge.playback_diagnostics,
                None,
                bridge.entry_context(id),
                PlaybackEvent::Load {
                    accepted: id.is_some(),
                },
            );
            vec![Note::Loading { load, entry: id }]
        }
        Cmd::Stop => {
            stats.record_event(
                bridge.playback_diagnostics,
                None,
                bridge.entry_context(bridge.started.or(bridge.current)),
                PlaybackEvent::Stop,
            );
            mpv.command(&["stop"]);
            bridge.retire_transport();
            bridge.load(String::new(), false, None);
            Vec::new()
        }
        Cmd::Set(name, value) => {
            mpv.set(name, &value);
            Vec::new()
        }
        Cmd::Http {
            source,
            user_agent,
            fields,
        } => {
            mpv.set("user-agent", &user_agent);
            mpv.command(&["change-list", "http-header-fields", "clr", ""]);
            if bridge
                .transport
                .as_ref()
                .is_some_and(|transport| Some(transport.source_url()) != source.as_deref())
            {
                bridge.retire_transport();
            }
            bridge.headers = fields
                .iter()
                .filter_map(|field| {
                    field
                        .split_once(':')
                        .map(|(name, value)| (name.to_owned(), value.trim().to_owned()))
                })
                .collect();
            bridge.headers.push(("User-Agent".into(), user_agent));
            if let Some(transport) = &bridge.transport {
                let _ = transport.update_headers(&bridge.headers);
            }
            Vec::new()
        }
        #[cfg(not(target_os = "ios"))]
        Cmd::Cadence(token) => vec![Note::Cadence(token, mpv.get_f64(c"estimated-vf-fps"))],
        Cmd::Position => mpv
            .get_f64(c"time-pos")
            .map(Note::Position)
            .into_iter()
            .collect(),
        Cmd::Seek { id, ms } => {
            if bridge.seek(mpv, id, ms, stats) {
                Vec::new()
            } else {
                vec![Note::TransportError("ERROR_CODE_IO_UNSPECIFIED")]
            }
        }
        Cmd::Timeline { token, seek_id } => {
            // A seek's command acknowledgement precedes decoder completion.
            // Do not tag an old position with the newly accepted seek id.
            if bridge.pending_seek.is_some()
                || mpv
                    .get(c"seeking")
                    .is_some_and(|v| v == "yes" || v == "true")
            {
                return Vec::new();
            }
            mpv.get_f64(c"time-pos")
                .map(|seconds| Note::Timeline {
                    token,
                    seek_id,
                    seconds,
                    duration: mpv
                        .get_f64(c"duration")
                        .filter(|value| value.is_finite() && *value > 0.0),
                    seekable: mpv
                        .get(c"seekable")
                        .is_some_and(|value| value == "yes" || value == "true"),
                })
                .into_iter()
                .collect()
        }
        Cmd::Format => {
            let fps = mpv.get_f64(c"container-fps").map(Note::Fps);
            let channels = mpv
                .get_i64(c"audio-params/channel-count")
                .map(Note::Channels);
            // Same-size replacements do not necessarily produce new
            // property-change events. Republish both dimensions on restart.
            let width = mpv.get_i64(c"width").map(Note::Width);
            let height = mpv.get_i64(c"height").map(Note::Height);
            fps.into_iter()
                .chain(channels)
                .chain(width)
                .chain(height)
                .collect()
        }
    }
}

/// Every native IO open inherits this handle's exact relay capability, including
/// redirects and the spare entry opened by libavformat's prefetch path.
fn native_guard(mpv: &Mpv, prefix: &str, lavf: &str) -> bool {
    let capability = format!("patina_http_prefix={prefix}");
    let demuxer = if lavf.is_empty() {
        capability.clone()
    } else {
        format!("{lavf},{capability}")
    };
    mpv.try_set("demuxer-lavf-propagate-opts", "yes")
        && mpv.try_set("stream-lavf-o", &capability)
        && mpv.try_set("demuxer-lavf-o", &demuxer)
}

/// The id of the playlist's last entry.
fn last_entry(mpv: &Mpv) -> Option<i64> {
    let n = mpv.get_i64(c"playlist-count")?;
    let name = CString::new(format!("playlist/{}/id", n - 1)).ok()?;
    mpv.get_i64(&name)
}

/// Removes the playlist entry `id`, if it is still there.
fn remove_entry(mpv: &Mpv, id: i64) {
    let n = mpv.get_i64(c"playlist-count").unwrap_or(0);
    let index = (0..n).find(|i| {
        CString::new(format!("playlist/{i}/id"))
            .ok()
            .and_then(|name| mpv.get_i64(&name))
            == Some(id)
    });
    if let Some(i) = index {
        mpv.command(&["playlist-remove", &i.to_string()]);
    }
}

/// Test faults can only remove native authority, never grant it.
#[cfg(all(test, target_os = "linux"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GuardFault {
    Marker,
    Options,
}

/// The spare entry of a live stream (see the module's docs). Off with
/// `IPTV_RS_LIVE_BRIDGE=0`: every closed connection is then an end the app
/// reconnects.
struct Bridge {
    #[cfg(all(test, target_os = "linux"))]
    guard_fault: Option<GuardFault>,
    #[cfg(all(test, target_os = "linux"))]
    demuxer_cache_override: Option<(&'static str, &'static str)>,
    policy: super::Policy,
    guarded: bool,
    playback_diagnostics: bool,
    player: u64,
    enabled: bool,
    headers: Vec<(String, String)>,
    transport: Option<iptv_net::playback::PlaybackRelay>,
    retired_prefixes: std::collections::VecDeque<String>,
    /// The request that produced current/spare, retained after Loading.
    load_request: Option<LoadId>,
    /// The live stream's address (`None`: nothing live is bridged).
    url: Option<String>,
    /// Whether the current load is a live stream, regardless of bridge eligibility.
    live: bool,
    /// The entry that plays it, and its spare.
    current: Option<i64>,
    spare: Option<i64>,
    /// The entry mpv started last.
    started: Option<i64>,
    /// The entry that has already completed its initial playback restart.
    restarted_entry: Option<i64>,
    /// When the current entry started playing.
    since: Option<Instant>,
    /// Only acknowledge positions after SEEK -> PLAYBACK_RESTART. Coalesce
    /// further requests until completion so an old restart cannot ack a new id.
    pending_seek: Option<(u64, bool)>,
    queued_seek: Option<(u64, u64)>,
}

impl Bridge {
    fn retire_transport(&mut self) {
        if let Some(relay) = self.transport.take() {
            if self.retired_prefixes.len() == 8 {
                self.retired_prefixes.pop_front();
            }
            self.retired_prefixes.push_back(relay.prefix().to_owned());
        }
    }
    fn retired(&self, url: &str) -> bool {
        self.retired_prefixes
            .iter()
            .any(|prefix| url.starts_with(prefix))
    }

    fn new() -> Bridge {
        let off = std::env::var("IPTV_RS_LIVE_BRIDGE").is_ok_and(|v| v.trim() == "0");
        if off {
            log::info!("iptv mpv: live bridging off");
        }
        Bridge {
            #[cfg(all(test, target_os = "linux"))]
            guard_fault: None,
            #[cfg(all(test, target_os = "linux"))]
            demuxer_cache_override: None,
            policy: super::default_policy,
            guarded: true,
            playback_diagnostics: false,
            player: 0,
            enabled: !off,
            headers: Vec::new(),
            transport: None,
            retired_prefixes: std::collections::VecDeque::new(),
            load_request: None,
            url: None,
            live: false,
            current: None,
            spare: None,
            started: None,
            restarted_entry: None,
            since: None,
            pending_seek: None,
            queued_seek: None,
        }
    }

    fn entry_context(&self, entry: Option<i64>) -> EntryContext {
        EntryContext {
            entry,
            current_entry: self.current,
            spare_entry: self.spare,
            live: self.live,
        }
    }

    fn seek(&mut self, mpv: &Mpv, id: u64, ms: u64, stats: &PlaybackStats) -> bool {
        let active_entry = self.started.or(self.current);
        if self.pending_seek.is_some() {
            self.queued_seek = Some((id, ms));
            stats.record_event(
                self.playback_diagnostics,
                self.guarded.then_some(mpv),
                self.entry_context(active_entry),
                PlaybackEvent::SeekCmd {
                    status: SeekStatus::Queued,
                    seek_id: id,
                    target_ms: ms,
                },
            );
            return true;
        }
        if !mpv.command(&[
            "seek",
            &format!("{:.3}", ms as f64 / 1000.0),
            "absolute+exact",
        ]) {
            stats.record_event(
                self.playback_diagnostics,
                self.guarded.then_some(mpv),
                self.entry_context(active_entry),
                PlaybackEvent::SeekCmd {
                    status: SeekStatus::Failed,
                    seek_id: id,
                    target_ms: ms,
                },
            );
            return false;
        }
        self.pending_seek = Some((id, false));
        stats.record_event(
            self.playback_diagnostics,
            self.guarded.then_some(mpv),
            self.entry_context(active_entry),
            PlaybackEvent::SeekCmd {
                status: SeekStatus::Sent,
                seek_id: id,
                target_ms: ms,
            },
        );
        true
    }

    /// A load replaced the playlist (or a stop cleared it).
    fn load(&mut self, url: String, live: bool, entry: Option<i64>) {
        self.live = live && entry.is_some();
        self.url = (live && self.enabled && entry.is_some()).then_some(url);
        self.current = entry;
        self.spare = None;
        self.restarted_entry = None;
        self.since = None;
        self.pending_seek = None;
        self.queued_seek = None;
    }

    /// Bridging takes these events first; `Some` replaces their note.
    fn event(&mut self, mpv: &Mpv, ev: &ffi::mpv_event, stats: &PlaybackStats) -> Option<Note> {
        match ev.event_id {
            ffi::MPV_EVENT_START_FILE => {
                // SAFETY: the data type mpv documents for the event.
                // SAFETY: mpv supplies the documented event payload until the next wait_event call.
                let s = unsafe { &*(ev.data as *const ffi::mpv_event_start_file) };
                self.started = Some(s.playlist_entry_id);
                stats.record_event(
                    self.playback_diagnostics,
                    None,
                    self.entry_context(Some(s.playlist_entry_id)),
                    PlaybackEvent::StartFile,
                );
                None
            }
            ffi::MPV_EVENT_SEEK => {
                if let Some((_, started)) = self.pending_seek.as_mut() {
                    *started = true;
                }
                let pending_seek_id = self.pending_seek.map(|(id, _)| id);
                stats.record_event(
                    self.playback_diagnostics,
                    self.guarded.then_some(mpv),
                    self.entry_context(self.started.or(self.current)),
                    PlaybackEvent::Seek { pending_seek_id },
                );
                None
            }
            ffi::MPV_EVENT_PLAYBACK_RESTART => {
                let completed_seek_id = self
                    .pending_seek
                    .and_then(|(id, started)| started.then_some(id));
                let pending_seek_id = self.pending_seek.map(|(id, _)| id);
                let spontaneous = completed_seek_id.is_none()
                    && pending_seek_id.is_none()
                    && self.started.is_some()
                    && self.restarted_entry == self.started;
                if self.started.is_some() {
                    self.restarted_entry = self.started;
                }
                stats.record_event(
                    self.playback_diagnostics,
                    self.guarded.then_some(mpv),
                    self.entry_context(self.started.or(self.current)),
                    PlaybackEvent::PlaybackRestart {
                        completed_seek_id,
                        pending_seek_id,
                        spontaneous,
                    },
                );
                if completed_seek_id.is_some() {
                    self.pending_seek = None;
                    if let Some((id, ms)) = self.queued_seek.take()
                        && !self.seek(mpv, id, ms, stats)
                    {
                        return Some(Note::TransportError("ERROR_CODE_IO_UNSPECIFIED"));
                    }
                }
                self.restarted(mpv, stats);
                None
            }
            ffi::MPV_EVENT_END_FILE => {
                // SAFETY: as above.
                // SAFETY: mpv supplies the documented event payload until the next wait_event call.
                let e = unsafe { &*(ev.data as *const ffi::mpv_event_end_file) };
                self.ended(mpv, e.playlist_entry_id, e.reason, e.error, stats)
            }
            _ => None,
        }
    }

    /// The current live entry plays: it gets a spare.
    fn restarted(&mut self, mpv: &Mpv, stats: &PlaybackStats) {
        let Some(url) = &self.url else { return };
        if self.current.is_none() || self.started != self.current {
            return;
        }
        self.since.get_or_insert_with(Instant::now);
        if self.spare.is_some() {
            return;
        }
        // The spare of a live HLS stream starts at the newest segment: what
        // the current entry has buffered reaches about there (ffmpeg's
        // default, three segments back, would replay those seconds). A
        // prefetch opens with the global options, not the entry's own: set
        // them now that the current entry is open ([`Cmd::Load`] clears them).
        let guarded = self
            .transport
            .as_ref()
            .is_none_or(|relay| native_guard(mpv, relay.prefix(), SPARE_OPTIONS));
        if !guarded {
            stats.record_event(
                self.playback_diagnostics,
                None,
                self.entry_context(self.current),
                PlaybackEvent::SpareAppended {
                    ok: false,
                    guarded: false,
                },
            );
            return;
        }
        if self.transport.is_none() {
            mpv.set("demuxer-lavf-o", SPARE_OPTIONS);
        }
        if mpv.command(&["loadfile", url, "append"]) {
            self.spare = last_entry(mpv);
        }
        stats.record_event(
            self.playback_diagnostics,
            None,
            self.entry_context(self.current),
            PlaybackEvent::SpareAppended {
                ok: self.spare.is_some(),
                guarded: true,
            },
        );
    }

    /// The current entry ended: read to its end after it played a while,
    /// it hands over to its spare; any other end drops the spare (mpv
    /// stops instead of going on to it) and is reported as before.
    fn ended(
        &mut self,
        mpv: &Mpv,
        entry: i64,
        reason: c_int,
        error: c_int,
        stats: &PlaybackStats,
    ) -> Option<Note> {
        let elapsed_ms = |played: Option<Duration>| {
            played.map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        };
        if self.current != Some(entry) {
            stats.record_event(
                self.playback_diagnostics,
                self.guarded.then_some(mpv),
                self.entry_context(Some(entry)),
                PlaybackEvent::EndFile {
                    reason,
                    error,
                    bridged: false,
                    played_ms: None,
                },
            );
            return None;
        }
        let Some(spare) = self.spare.take() else {
            if stats.events_enabled(self.playback_diagnostics) {
                let played_ms = elapsed_ms(self.since.map(|t| t.elapsed()));
                stats.record_event(
                    self.playback_diagnostics,
                    self.guarded.then_some(mpv),
                    self.entry_context(Some(entry)),
                    PlaybackEvent::EndFile {
                        reason,
                        error,
                        bridged: false,
                        played_ms,
                    },
                );
            }
            return None;
        };
        let played = self.since.take().map(|t| t.elapsed());
        let played_ms = elapsed_ms(played);
        if reason == ffi::MPV_END_FILE_REASON_EOF && played.is_some_and(|p| p >= MIN_BRIDGED) {
            self.current = Some(spare);
            let ctx = self.entry_context(Some(entry));
            stats.record_event(
                self.playback_diagnostics,
                None,
                ctx,
                PlaybackEvent::SpareHandoff {
                    from_entry: entry,
                    to_entry: spare,
                    played_ms,
                },
            );
            stats.record_event(
                self.playback_diagnostics,
                self.guarded.then_some(mpv),
                ctx,
                PlaybackEvent::EndFile {
                    reason,
                    error,
                    bridged: true,
                    played_ms,
                },
            );
            return Some(Note::Bridged(spare));
        }
        remove_entry(mpv, spare);
        let ctx = self.entry_context(Some(entry));
        stats.record_event(
            self.playback_diagnostics,
            None,
            ctx,
            PlaybackEvent::SpareDropped {
                from_entry: entry,
                dropped_spare: spare,
                reason,
                played_ms,
            },
        );
        stats.record_event(
            self.playback_diagnostics,
            self.guarded.then_some(mpv),
            ctx,
            PlaybackEvent::EndFile {
                reason,
                error,
                bridged: false,
                played_ms,
            },
        );
        None
    }
}

fn convert(mpv: &Mpv, ev: &ffi::mpv_event) -> Option<Note> {
    // SAFETY (each cast): the data type mpv documents for the event id.
    match ev.event_id {
        ffi::MPV_EVENT_LOG_MESSAGE => {
            // SAFETY: mpv supplies the documented event payload until the next wait_event call.
            let m = unsafe { &*(ev.data as *const ffi::mpv_event_log_message) };
            if m.text.is_null() {
                return None;
            }
            // SAFETY: mpv supplies a nul-terminated string; null was rejected above.
            let text = unsafe { CStr::from_ptr(m.text) }.to_string_lossy();
            let warn = m.log_level <= LOG_WARN;
            let format = text.starts_with("AO:") || text.starts_with("VO:");
            (warn || format).then(|| Note::Log {
                warn,
                text: text.into_owned(),
            })
        }
        ffi::MPV_EVENT_START_FILE => {
            // SAFETY: mpv supplies the documented event payload until the next wait_event call.
            let s = unsafe { &*(ev.data as *const ffi::mpv_event_start_file) };
            Some(Note::Started(s.playlist_entry_id))
        }
        ffi::MPV_EVENT_END_FILE => {
            // SAFETY: mpv supplies the documented event payload until the next wait_event call.
            let e = unsafe { &*(ev.data as *const ffi::mpv_event_end_file) };
            Some(Note::Ended {
                entry: e.playlist_entry_id,
                reason: e.reason,
                error: e.error,
            })
        }
        ffi::MPV_EVENT_PLAYBACK_RESTART => Some(Note::Restarted {
            audio_out: mpv.get(c"current-ao"),
        }),
        ffi::MPV_EVENT_PROPERTY_CHANGE if ev.reply_userdata == 5 => {
            mpv.get(c"track-list").map(Note::Tracks)
        }
        ffi::MPV_EVENT_PROPERTY_CHANGE => {
            // SAFETY: mpv supplies the documented event payload until the next wait_event call.
            let p = unsafe { &*(ev.data as *const ffi::mpv_event_property) };
            if p.data.is_null() {
                return None; // unavailable (no file, no video)
            }
            match (ev.reply_userdata, p.format) {
                (1, ffi::MPV_FORMAT_FLAG) => {
                    // SAFETY: the matched mpv format identifies this value type; null was rejected above.
                    Some(Note::Buffering(unsafe { *(p.data as *const c_int) } != 0))
                }
                // SAFETY: the matched mpv format identifies this value type; null was rejected above.
                (2, ffi::MPV_FORMAT_INT64) => Some(Note::Width(unsafe { *(p.data as *const i64) })),
                (3, ffi::MPV_FORMAT_INT64) => {
                    // SAFETY: the matched mpv format identifies this value type; null was rejected above.
                    Some(Note::Height(unsafe { *(p.data as *const i64) }))
                }
                (4, ffi::MPV_FORMAT_DOUBLE) => {
                    // SAFETY: the matched mpv format identifies this value type; null was rejected above.
                    Some(Note::Aspect(unsafe { *(p.data as *const f64) }))
                }
                // SAFETY: the matched mpv format identifies this value type; null was rejected above.
                (6, ffi::MPV_FORMAT_DOUBLE) => Some(Note::Fps(unsafe { *(p.data as *const f64) })),
                (7, ffi::MPV_FORMAT_INT64) => {
                    // SAFETY: the matched mpv format identifies this value type; null was rejected above.
                    Some(Note::Channels(unsafe { *(p.data as *const i64) }))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::c_void;
    use std::sync::mpsc::RecvTimeoutError;

    use super::*;

    /// An instance that plays no sound.
    fn mpv() -> Arc<Mpv> {
        let mpv = Mpv::new().expect("libmpv");
        mpv.set("ao", "null");
        Arc::new(mpv)
    }

    /// A tone of `secs` seconds, made by mpv itself (no network, no video:
    /// the worker needs no render context for it).
    fn tone(secs: f32) -> String {
        format!("av://lavfi:sine=frequency=440:sample_rate=48000:duration={secs}")
    }

    /// How long a test waits for mpv at most: long, for a machine under
    /// heavy load (nothing waits for it unless something is wrong).
    const PATIENCE: Duration = Duration::from_secs(60);

    /// Waits until `done`, at most [`PATIENCE`].
    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn load(url: String, live: bool) -> Cmd {
        Cmd::Load {
            load: LoadId::new(),
            public_only: true,
            allow_https_downgrade: false,
            url,
            live,
            options: super::super::map::load_options(live, false),
        }
    }

    /// The notes until one matches `until` (at most [`PATIENCE`]), that
    /// one last.
    fn notes_until(worker: &Worker, until: impl Fn(&Note) -> bool) -> Vec<Note> {
        let deadline = Instant::now() + PATIENCE;
        let mut notes = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match worker.notes.recv_timeout(left) {
                Ok(note) => {
                    let done = until(&note);
                    notes.push(note);
                    if done {
                        return notes;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    let kinds: Vec<&'static str> = notes.iter().map(note_kind).collect();
                    panic!("timed out; {} notes: {kinds:?}", notes.len());
                }
                Err(e) => panic!("{e}"),
            }
        }
    }

    fn note_kind(note: &Note) -> &'static str {
        match note {
            Note::Loading { .. } => "Loading",
            Note::LoadRejected { .. } => "LoadRejected",
            Note::GuardFailed { .. } => "GuardFailed",
            Note::TransportError(_) => "TransportError",
            Note::Started(_) => "Started",
            Note::Ended { .. } => "Ended",
            Note::Bridged(_) => "Bridged",
            Note::Restarted { .. } => "Restarted",
            Note::Buffering(_) => "Buffering",
            Note::Width(_) => "Width",
            Note::Height(_) => "Height",
            Note::Aspect(_) => "Aspect",
            Note::Log { .. } => "Log",
            Note::Position(_) => "Position",
            #[cfg(not(target_os = "ios"))]
            Note::Cadence(_, _) => "Cadence",
            Note::Timeline { .. } => "Timeline",
            Note::Tracks(_) => "Tracks",
            Note::Fps(_) => "Fps",
            Note::Channels(_) => "Channels",
        }
    }

    /// The entry the load made. (Notes of mpv's own may come first: the
    /// observed properties' first values, log lines.)
    fn loaded(notes: &[Note]) -> Option<i64> {
        notes.iter().find_map(|n| match n {
            Note::Loading { entry, .. } => Some(*entry),
            _ => None,
        })?
    }

    fn ended(n: &Note) -> bool {
        matches!(n, Note::Ended { .. })
    }

    #[test]
    fn native_reference_load_is_blocked_before_network_io() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mpv = mpv();
        let worker = Worker::spawn(mpv.clone(), 0, || {});
        // A decoder-selected playlist entry bypasses Cmd::Load, just as this
        // direct command does. The on_load hook must refuse it before open.
        assert!(mpv.command(&[
            "loadfile",
            &format!("http://{}/private", listener.local_addr().unwrap()),
            "replace"
        ]));
        let notes = notes_until(&worker, ended);
        assert!(notes.iter().any(|note| matches!(
            note,
            Note::TransportError("ERROR_CODE_PARSING_CONTAINER_UNSUPPORTED")
        )));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn unquoted_hls_key_cannot_reach_a_second_loopback_server() {
        use std::io::{Read, Write};
        let origin = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_address = origin.local_addr().unwrap();
        // Keep this unique source origin reserved through the counter assertion.
        let _origin_lifetime = origin.try_clone().unwrap();
        let source_url = format!("http://{origin_address}/list.m3u8");
        let keys_before = iptv_net::playback::PlaybackRelay::key_requests_for(&source_url);
        origin.set_nonblocking(true).unwrap();
        let forbidden = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        forbidden.set_nonblocking(true).unwrap();
        let playlist = format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n\
             #EXT-X-KEY:METHOD=AES-128,URI=http://{blocked}/synthetic.key\n\
             #EXTINF:1,\nhttp://{origin_address}/segment.ts\n#EXT-X-ENDLIST\n",
            blocked = forbidden.local_addr().unwrap()
        );
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = stop.clone();
        let seen = Arc::new(AtomicBool::new(false));
        let seen_server = seen.clone();
        let server = std::thread::spawn(move || {
            while !stop_server.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = origin.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                // Winsock inherits the listener's nonblocking mode. The
                // fixture uses bounded blocking I/O, including write_all.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = [0; 4096];
                let read = stream.read(&mut request).unwrap_or(0);
                seen_server.store(true, Ordering::Release);
                // Keep the segment on the trusted origin: otherwise FFmpeg
                // may refuse that independent request before asking for the
                // key, depending on its native fetch order. Only the key is
                // forbidden in this test. Decryption cannot start without it.
                let ciphertext = [0; 256];
                let (body, mime) = if request[..read].starts_with(b"GET /segment.ts ") {
                    (&ciphertext[..], "video/mp2t")
                } else {
                    (playlist.as_bytes(), "application/vnd.apple.mpegurl")
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        fn actual_policy(public_only: bool) -> iptv_net::playback::PlaybackPolicy {
            iptv_net::playback::PlaybackPolicy {
                public_only,
                ..Default::default()
            }
        }
        let previous = super::super::POLICY.replace(actual_policy);
        let mpv = mpv();
        // Exercise FFmpeg's nested HLS loads, not mpv's plain-playlist fallback.
        mpv.set("demuxer", "lavf");
        mpv.set("demuxer-lavf-format", "hls");
        let worker = Worker::spawn(mpv.clone(), 0, || {});
        super::super::POLICY.set(previous);
        worker.send(Cmd::Load {
            load: LoadId::new(),
            public_only: false,
            allow_https_downgrade: false,
            url: format!("http://{origin_address}/list.m3u8"),
            live: false,
            options: super::super::map::load_options(false, false),
        });
        let mut notes = notes_until(&worker, ended);
        wait_until("player to finish refusing the playlist", || {
            mpv.get(c"idle-active").as_deref() == Some("yes")
        });
        notes.extend(worker.notes.try_iter());
        stop.store(true, Ordering::Release);
        server.join().unwrap();
        assert!(
            seen.load(Ordering::Acquire),
            "the player fetched the synthetic playlist"
        );
        assert!(
            iptv_net::playback::PlaybackRelay::key_requests_for(&source_url) > keys_before,
            "the player requested the encryption key through the relay; transport errors: {:?}",
            notes
                .iter()
                .filter_map(|note| match note {
                    Note::TransportError(code) => Some(code),
                    _ => None,
                })
                .collect::<Vec<_>>()
        );
        assert!(
            !notes
                .iter()
                .any(|note| matches!(note, Note::Restarted { .. }))
        );
        assert!(
            notes
                .iter()
                .any(|note| matches!(note, Note::TransportError("ERROR_CODE_IO_UNSPECIFIED"))),
            "the nested key reached the relay and was refused by its address policy"
        );
        assert_eq!(
            forbidden.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert!(notes.iter().any(|note| matches!(
            note,
            Note::Ended {
                reason: ffi::MPV_END_FILE_REASON_ERROR,
                ..
            }
        )));
    }

    #[test]
    fn two_live_relays_prefetch_with_independent_native_capabilities() {
        use std::io::{Read, Write};
        use std::sync::atomic::AtomicUsize;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let requests = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
        let server_stop = stopped.clone();
        let seen = requests.clone();
        let server = std::thread::spawn(move || {
            // Eight seconds of generated mono PCM; the input reaches EOF while
            // its audio still plays, allowing mpv to prefetch the spare entry.
            let samples = vec![0_u8; 8 * 8000 * 2];
            let mut wav = b"RIFF".to_vec();
            wav.extend_from_slice(&(36_u32 + samples.len() as u32).to_le_bytes());
            wav.extend_from_slice(b"WAVEfmt ");
            wav.extend_from_slice(&16_u32.to_le_bytes());
            wav.extend_from_slice(&1_u16.to_le_bytes());
            wav.extend_from_slice(&1_u16.to_le_bytes());
            wav.extend_from_slice(&8000_u32.to_le_bytes());
            wav.extend_from_slice(&16000_u32.to_le_bytes());
            wav.extend_from_slice(&2_u16.to_le_bytes());
            wav.extend_from_slice(&16_u16.to_le_bytes());
            wav.extend_from_slice(b"data");
            wav.extend_from_slice(&(samples.len() as u32).to_le_bytes());
            wav.extend_from_slice(&samples);
            while !server_stop.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                let mut request = [0; 4096];
                let length = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..length]);
                let index = usize::from(request.contains("/beta.wav"));
                seen[index].fetch_add(1, Ordering::AcqRel);
                let headers = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    wav.len()
                );
                let _ = stream
                    .write_all(headers.as_bytes())
                    .and_then(|()| stream.write_all(&wav));
            }
        });
        struct Origin(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);
        impl Drop for Origin {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
                self.1.take().unwrap().join().unwrap();
            }
        }
        let _origin = Origin(stopped, Some(server));
        fn policy(public_only: bool) -> iptv_net::playback::PlaybackPolicy {
            iptv_net::playback::PlaybackPolicy {
                public_only,
                ..Default::default()
            }
        }
        let previous = super::super::POLICY.replace(policy);
        let first = Worker::spawn(mpv(), 0, || {});
        let second = Worker::spawn(mpv(), 0, || {});
        super::super::POLICY.set(previous);
        for (worker, name) in [(&first, "alpha"), (&second, "beta")] {
            worker.send(Cmd::Load {
                load: LoadId::new(),
                public_only: false,
                allow_https_downgrade: false,
                url: format!("http://{address}/{name}.wav"),
                live: true,
                options: super::super::map::load_options(true, false),
            });
            let notes = notes_until(worker, |note| matches!(note, Note::Restarted { .. }));
            assert!(
                !notes
                    .iter()
                    .any(|note| matches!(note, Note::TransportError(_)))
            );
        }
        wait_until("both guarded live streams to prefetch", || {
            requests
                .iter()
                .all(|count| count.load(Ordering::Acquire) >= 2)
        });
        first.send(Cmd::Stop);
        second.send(Cmd::Stop);
    }

    #[test]
    fn changing_source_retires_transport_before_new_identity_is_applied() {
        let mut bridge = Bridge::new();
        bridge.transport = Some(
            iptv_net::playback::PlaybackRelay::start_with_policy(
                "http://localhost:1/old",
                &[],
                crate::mpv::default_policy(false),
            )
            .unwrap(),
        );
        let retired = bridge.transport.as_ref().unwrap().url().to_owned();
        let mpv = mpv();
        let stats = PlaybackStats::new(0);
        execute(
            &mpv,
            Cmd::Http {
                source: Some("http://localhost:2/new".into()),
                user_agent: "SyntheticAgent".into(),
                fields: vec!["Authorization: synthetic-new-identity".into()],
            },
            &mut bridge,
            &stats,
        );
        assert!(bridge.transport.is_none());
        assert!(
            bridge.retired(&retired),
            "a pending hook from the retired source is denied silently"
        );
        assert!(
            bridge
                .headers
                .iter()
                .any(|(name, value)| name == "Authorization" && value == "synthetic-new-identity")
        );
    }

    /// A file's life as notes, in mpv's order: the entry the load made,
    /// its start, the playback start with the audio output, its end; the
    /// main loop is woken for them.
    #[test]
    fn a_load_reports_its_entry_start_and_end() {
        let mpv = mpv();
        let (woke_tx, woke) = channel();
        let worker = Worker::spawn(mpv.clone(), 0, move || {
            let _ = woke_tx.send(());
        });
        worker.send(Cmd::Http {
            source: None,
            user_agent: "SyntheticAgent/3.0".into(),
            fields: vec!["X-One: 1".into(), "X-Two: 2".into()],
        });
        // Paused from the start: it cannot end before it was asked about.
        let Cmd::Load { url, options, .. } = load(tone(1.0), false) else {
            unreachable!()
        };
        let mut options = options;
        options.push(("pause", "yes".into()));
        worker.send(Cmd::Load {
            load: LoadId::new(),
            public_only: true,
            allow_https_downgrade: false,
            url,
            live: false,
            options,
        });
        let notes = notes_until(&worker, |n| matches!(n, Note::Restarted { .. }));
        let Some(entry) = loaded(&notes) else {
            panic!("the load's entry");
        };
        assert!(
            notes
                .iter()
                .any(|n| matches!(n, Note::Started(e) if *e == entry))
        );
        let Some(Note::Restarted { audio_out }) = notes.last() else {
            unreachable!()
        };
        assert_eq!(audio_out.as_deref(), Some("null"));
        assert!(woke.recv_timeout(PATIENCE).is_ok());
        assert_eq!(
            mpv.get(c"user-agent").as_deref(),
            Some("SyntheticAgent/3.0")
        );
        assert_eq!(mpv.get(c"http-header-fields").as_deref(), Some(""));

        // What plays, while it plays.
        worker.send(Cmd::Position);
        let notes = notes_until(&worker, |n| matches!(n, Note::Position(_)));
        assert!(matches!(notes.last(), Some(Note::Position(s)) if *s >= 0.0));
        worker.send(Cmd::Format);
        let notes = notes_until(&worker, |n| matches!(n, Note::Channels(_)));
        assert!(matches!(notes.last(), Some(Note::Channels(1))));

        // Played to its end.
        worker.send(Cmd::Set("pause", "no".into()));
        let notes = notes_until(&worker, ended);
        let Some(Note::Ended {
            entry: e,
            reason,
            error,
        }) = notes.last()
        else {
            unreachable!()
        };
        assert_eq!(
            (*e, *reason, *error),
            (entry, ffi::MPV_END_FILE_REASON_EOF, 0)
        );
        // Nothing playing: nothing to report.
        worker.send(Cmd::Position);
        worker.send(Cmd::Format);
        worker.send(Cmd::Set("volume", "30".into()));
        wait_until("the volume", || mpv.get_f64(c"volume") == Some(30.0));
        assert!(
            worker
                .notes
                .try_iter()
                .all(|n| !matches!(n, Note::Position(_) | Note::Fps(_))),
            "nothing playing, nothing to report"
        );
    }

    /// A refused load answers no entry; a stop ends what plays.
    #[test]
    fn a_refused_load_and_a_stop() {
        let mpv = mpv();
        let worker = Worker::spawn(mpv.clone(), 0, || {});
        worker.send(load("synthetic\0url".into(), false));
        let notes = notes_until(&worker, |n| matches!(n, Note::Loading { .. }));
        assert!(matches!(
            notes.last(),
            Some(Note::Loading { entry: None, .. })
        ));

        worker.send(load(tone(30.0), true));
        notes_until(&worker, |n| matches!(n, Note::Restarted { .. }));
        // The live entry got its spare.
        assert_eq!(mpv.get_i64(c"playlist-count"), Some(2));
        worker.send(Cmd::Stop);
        let notes = notes_until(&worker, ended);
        let Some(Note::Ended { reason, .. }) = notes.last() else {
            unreachable!()
        };
        assert_ne!(*reason, ffi::MPV_END_FILE_REASON_EOF);
    }

    /// A live entry that ended before it played [`MIN_BRIDGED`] is an end;
    /// its spare goes, so mpv stops instead of playing it.
    #[test]
    fn a_short_live_entry_ends_and_drops_its_spare() {
        let mpv = mpv();
        let worker = Worker::spawn(mpv.clone(), 0, || {});
        worker.send(load(tone(0.4), true));
        let notes = notes_until(&worker, ended);
        let Some(entry) = loaded(&notes) else {
            panic!("the load's entry");
        };
        assert!(
            matches!(notes.last(), Some(Note::Ended { entry: e, reason: 0, .. }) if *e == entry)
        );
        assert!(!notes.iter().any(|n| matches!(n, Note::Bridged(_))));
        // The worker removed the spare (the ended entry stays listed).
        wait_until("the spare to go", || {
            mpv.get_i64(c"playlist-count") == Some(1)
        });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn each_native_guard_refusal_completes_its_request_before_network_io() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        fn fixture_policy(public_only: bool) -> iptv_net::playback::PlaybackPolicy {
            iptv_net::playback::PlaybackPolicy {
                public_only,
                allow_private_fixture: true,
                ..Default::default()
            }
        }
        for fault in [None, Some(GuardFault::Marker), Some(GuardFault::Options)] {
            let mpv = mpv();
            let mut bridge = Bridge::new();
            bridge.policy = fixture_policy;
            bridge.guarded = fault.is_some();
            bridge.guard_fault = fault;
            let request = LoadId::new();
            let stats = PlaybackStats::new(0);
            let notes = execute(
                &mpv,
                Cmd::Load {
                    load: request.clone(),
                    public_only: false,
                    allow_https_downgrade: false,
                    url: format!("http://{}/synthetic", listener.local_addr().unwrap()),
                    live: false,
                    options: super::super::map::load_options(false, false),
                },
                &mut bridge,
                &stats,
            );
            assert_eq!(notes.len(), 1, "one completion per refused command");
            assert!(matches!(&notes[0], Note::LoadRejected { load, code }
                if load == &request && *code == super::super::map::CONTAINER_UNSUPPORTED));
            assert_eq!(mpv.get_i64(c"playlist-count"), Some(0));
            assert!(bridge.transport.is_none());
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn response_only_commands_notify_without_another_native_event() {
        let mpv = mpv();
        let (woke_tx, woke) = channel();
        let replied = Arc::new(AtomicBool::new(false));
        let observed = replied.clone();
        let worker = Worker::spawn(mpv, 0, move || {
            // Only the worker iteration that sent the quiet reply arms this.
            if observed.load(Ordering::Relaxed) {
                let _ = woke_tx.send(());
            }
        });
        worker.send(Cmd::QuietReply(replied));
        woke.recv_timeout(Duration::from_secs(10))
            .expect("response-only command must notify after producing its reply");
        // Read only after the callback. Polling the notes directly would hide
        // the missing UI notification this test targets.
        let notes: Vec<_> = worker.notes.try_iter().collect();
        assert!(
            notes.iter().any(|note| matches!(note, Note::Width(12_345))),
            "the notification must accompany the quiet reply"
        );
        assert!(
            !matches!(
                worker.notes.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Disconnected)
            ),
            "the worker stayed alive after its response"
        );
    }

    /// mpv shutting down ends the thread.
    #[test]
    fn the_thread_ends_with_mpv() {
        let mpv = mpv();
        let worker = Worker::spawn(mpv.clone(), 0, || {});
        assert!(mpv.command(&["quit"]));
        let thread = worker.thread.as_ref().unwrap();
        wait_until("the thread to end", || thread.is_finished());
    }

    /// Off (`IPTV_RS_LIVE_BRIDGE=0`), or with a refused load, nothing is
    /// bridged; only the current entry's end with a spare is the bridge's.
    #[test]
    fn the_bridge_keeps_to_its_entry() {
        let mpv = mpv();
        let stats = PlaybackStats::new(0);
        let mut bridge = Bridge::new();
        bridge.enabled = false;
        bridge.load("http://stream.example.test/live.ts".into(), true, Some(1));
        assert_eq!(bridge.url, None);
        bridge.enabled = true;
        bridge.load("http://stream.example.test/live.ts".into(), true, None);
        assert_eq!(bridge.url, None, "refused");
        bridge.load("http://stream.example.test/live.ts".into(), true, Some(1));
        assert!(bridge.url.is_some());
        // Not the current entry, or no spare: not the bridge's.
        assert!(
            bridge
                .ended(&mpv, 2, ffi::MPV_END_FILE_REASON_EOF, 0, &stats)
                .is_none()
        );
        assert!(
            bridge
                .ended(&mpv, 1, ffi::MPV_END_FILE_REASON_EOF, 0, &stats)
                .is_none()
        );
        // Restarts of another entry make no spare.
        bridge.started = Some(3);
        bridge.restarted(&mpv, &stats);
        assert_eq!((bridge.spare, bridge.since), (None, None));
        // A restart of the current entry that has its spare (a rebuffer):
        // timed from then, no second spare.
        bridge.started = Some(1);
        bridge.spare = Some(9);
        bridge.restarted(&mpv, &stats);
        assert!(bridge.since.is_some());
        assert_eq!(mpv.get_i64(c"playlist-count"), Some(0));
        // A spare and long enough: the bridge.
        bridge.since = Instant::now().checked_sub(MIN_BRIDGED);
        assert!(matches!(
            bridge.ended(&mpv, 1, ffi::MPV_END_FILE_REASON_EOF, 0, &stats),
            Some(Note::Bridged(9))
        ));
        assert_eq!(bridge.current, Some(9));
        // An error end drops the spare (not listed: nothing to remove).
        bridge.spare = Some(10);
        bridge.since = Instant::now().checked_sub(MIN_BRIDGED);
        assert!(
            bridge
                .ended(&mpv, 9, ffi::MPV_END_FILE_REASON_ERROR, -13, &stats)
                .is_none()
        );
        assert_eq!(bridge.spare, None);
    }

    fn event(id: c_int, reply: u64, data: *mut c_void) -> ffi::mpv_event {
        ffi::mpv_event {
            event_id: id,
            error: 0,
            reply_userdata: reply,
            data,
        }
    }

    fn property(mpv: &Mpv, reply: u64, format: c_int, data: *mut c_void) -> Option<Note> {
        let mut p = ffi::mpv_event_property {
            name: c"synthetic".as_ptr(),
            format,
            data,
        };
        convert(
            mpv,
            &event(
                ffi::MPV_EVENT_PROPERTY_CHANGE,
                reply,
                (&mut p as *mut ffi::mpv_event_property).cast(),
            ),
        )
    }

    /// mpv's events as notes: observed properties by their ids, warnings
    /// and output formats from the log, nothing else.
    #[test]
    fn events_become_notes() {
        let mpv = mpv();
        let (mut flag, mut int, mut double): (c_int, i64, f64) = (1, 640, 1.5);
        let flag_p = (&mut flag as *mut c_int).cast();
        let int_p = (&mut int as *mut i64).cast();
        let double_p = (&mut double as *mut f64).cast();
        use ffi::{MPV_FORMAT_DOUBLE as D, MPV_FORMAT_FLAG as F, MPV_FORMAT_INT64 as I};
        assert!(matches!(
            property(&mpv, 1, F, flag_p),
            Some(Note::Buffering(true))
        ));
        assert!(matches!(
            property(&mpv, 2, I, int_p),
            Some(Note::Width(640))
        ));
        assert!(matches!(
            property(&mpv, 3, I, int_p),
            Some(Note::Height(640))
        ));
        assert!(matches!(property(&mpv, 4, D, double_p), Some(Note::Aspect(a)) if a == 1.5));
        assert!(matches!(property(&mpv, 6, D, double_p), Some(Note::Fps(f)) if f == 1.5));
        assert!(matches!(
            property(&mpv, 7, I, int_p),
            Some(Note::Channels(640))
        ));
        assert!(
            matches!(property(&mpv, 5, 0, std::ptr::null_mut()), Some(Note::Tracks(t)) if t == "[]")
        );
        // Unavailable, or not what was observed.
        assert!(property(&mpv, 2, I, std::ptr::null_mut()).is_none());
        assert!(property(&mpv, 2, D, double_p).is_none());
        assert!(property(&mpv, 8, I, int_p).is_none());

        let log = |level: c_int, text: Option<&CStr>| {
            let mut m = ffi::mpv_event_log_message {
                prefix: c"cplayer".as_ptr(),
                level: c"info".as_ptr(),
                text: text.map_or(std::ptr::null(), CStr::as_ptr),
                log_level: level,
            };
            convert(
                &mpv,
                &event(
                    ffi::MPV_EVENT_LOG_MESSAGE,
                    0,
                    (&mut m as *mut ffi::mpv_event_log_message).cast(),
                ),
            )
        };
        assert!(log(40, None).is_none());
        assert!(log(40, Some(c"Playing: synthetic\n")).is_none());
        assert!(matches!(
            log(40, Some(c"AO: [null] 48000Hz\n")),
            Some(Note::Log { warn: false, text }) if text.starts_with("AO:")
        ));
        assert!(matches!(
            log(20, Some(c"HTTP error 404\n")),
            Some(Note::Log { warn: true, .. })
        ));
        assert!(convert(&mpv, &event(99, 0, std::ptr::null_mut())).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn playback_diagnostics_trace_discontinuity_seek_and_spare_lifecycle() {
        const CHILD: &str = "IPTV_PLAYBACK_TRACE_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "mpv::worker::tests::playback_diagnostics_trace_discontinuity_seek_and_spare_lifecycle",
                ])
                .env(CHILD, "1")
                .env_remove("IPTV_RS_PLAYBACK_STATS")
                .env_remove("IPTV_RS_LIVE_BRIDGE")
                .spawn()
                .expect("spawn child test");
            let deadline = Instant::now() + PATIENCE * 2;
            loop {
                if let Some(status) = child.try_wait().expect("poll child test") {
                    assert!(
                        status.success(),
                        "playback diagnostics child test failed: {status}"
                    );
                    return;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("playback diagnostics child test exceeded deadline");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        use serde_json::Value;
        use std::io::{Read, Write};

        struct CaptureLog(Mutex<Vec<(String, Value)>>);
        impl log::Log for CaptureLog {
            fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
                matches!(
                    metadata.target(),
                    "iptv_player_mpv::playback_stats" | "iptv_player_mpv::playback_events"
                )
            }
            fn log(&self, record: &log::Record<'_>) {
                if self.enabled(record.metadata()) {
                    let parsed: Value = serde_json::from_str(&record.args().to_string())
                        .expect("diagnostic record must be valid JSON");
                    self.0
                        .lock()
                        .unwrap()
                        .push((record.target().to_owned(), parsed));
                }
            }
            fn flush(&self) {}
        }
        static LOG: CaptureLog = CaptureLog(Mutex::new(Vec::new()));
        log::set_logger(&LOG).unwrap();
        log::set_max_level(log::LevelFilter::Info);

        let take_records = || std::mem::take(&mut *LOG.0.lock().unwrap());

        // 1. Diagnostics off: zero records emitted across load, seek, and stop.
        {
            let mpv = mpv();
            let worker = Worker::spawn(mpv, 1, || {});
            worker.send(load(tone(5.0), false));
            notes_until(&worker, |n| matches!(n, Note::Restarted { .. }));
            worker.send(Cmd::Seek { id: 1, ms: 1000 });
            notes_until(&worker, |n| matches!(n, Note::Restarted { .. }));
            worker.send(Cmd::Stop);
            notes_until(&worker, ended);
            assert!(
                take_records().is_empty(),
                "no diagnostic records may be emitted when diagnostics are disabled"
            );
        }

        // 2. Explicit seek lifecycle on a non-live stream with diagnostics enabled.
        {
            let mpv = mpv();
            let worker = Worker::spawn(mpv, 2, || {});
            worker.send(Cmd::PlaybackDiagnostics(true));
            worker.send(load(tone(8.0), false));
            let notes = notes_until(&worker, |n| matches!(n, Note::Restarted { .. }));
            let entry = loaded(&notes).expect("entry id");
            worker.send(Cmd::Seek { id: 7, ms: 2500 });
            notes_until(&worker, |n| matches!(n, Note::Restarted { .. }));
            worker.send(Cmd::Stop);
            notes_until(&worker, ended);

            let records = take_records();
            let events: Vec<&Value> = records
                .iter()
                .filter(|(t, _)| t == "iptv_player_mpv::playback_events")
                .map(|(_, v)| v)
                .collect();
            assert!(
                events.iter().any(|e| {
                    e["event"] == "load" && e["accepted"] == true && e["entry"] == entry
                })
            );
            assert!(
                events
                    .iter()
                    .any(|e| e["event"] == "start_file" && e["entry"] == entry)
            );
            assert!(events.iter().any(|e| {
                e["event"] == "seek_cmd"
                    && e["status"] == "sent"
                    && e["seek_id"] == 7
                    && e["target_ms"] == 2500
                    && e["entry"] == entry
            }));
            assert!(events.iter().any(|e| {
                e["event"] == "seek" && e["pending_seek_id"] == 7 && e["entry"] == entry
            }));
            assert!(events.iter().any(|e| {
                e["event"] == "playback_restart"
                    && e["completed_seek_id"] == 7
                    && e["spontaneous"] == false
                    && e["entry"] == entry
            }));
            assert!(
                events
                    .iter()
                    .any(|e| e["event"] == "stop" && e["entry"] == entry)
            );
            assert!(events.iter().any(|e| {
                e["event"] == "end_file" && e["reason_name"] == "stop" && e["entry"] == entry
            }));
        }

        // 2b. Bridge handoff, queued/failed seek, and IPTV_RS_LIVE_BRIDGE=0 live identity.
        {
            let mpv = mpv();
            let stats = PlaybackStats::new(22);
            let mut bridge = Bridge::new();
            bridge.playback_diagnostics = true;
            bridge.enabled = false;
            bridge.load("http://stream.example.test/live.ts".into(), true, Some(10));
            assert!(bridge.entry_context(Some(10)).live);
            bridge.enabled = true;
            bridge.load("http://stream.example.test/live.ts".into(), true, Some(11));
            bridge.spare = Some(12);
            bridge.since = Instant::now().checked_sub(MIN_BRIDGED);
            assert!(matches!(
                bridge.ended(&mpv, 11, ffi::MPV_END_FILE_REASON_EOF, 0, &stats),
                Some(Note::Bridged(12))
            ));
            // Idle handle: seek fails, and a pending seek queues a second one.
            assert!(!bridge.seek(&mpv, 1, 500, &stats));
            bridge.pending_seek = Some((2, false));
            assert!(bridge.seek(&mpv, 3, 1500, &stats));
            let records = take_records();
            let events: Vec<&Value> = records
                .iter()
                .filter(|(t, _)| t == "iptv_player_mpv::playback_events")
                .map(|(_, v)| v)
                .collect();
            assert!(events.iter().any(|e| {
                e["event"] == "spare_handoff" && e["from_entry"] == 11 && e["to_entry"] == 12
            }));
            assert!(
                events.iter().any(|e| {
                    e["event"] == "end_file" && e["bridged"] == true && e["entry"] == 11
                })
            );
            assert!(events.iter().any(|e| {
                e["event"] == "seek_cmd" && e["status"] == "failed" && e["seek_id"] == 1
            }));
            assert!(events.iter().any(|e| {
                e["event"] == "seek_cmd" && e["status"] == "queued" && e["seek_id"] == 3
            }));
        }

        // 3. Synthetic live MPEG-TS with a 20s backward PTS discontinuity (no seek sent).
        let dir = tempfile::tempdir().unwrap();
        let seg1 = dir.path().join("seg1.ts");
        let seg2 = dir.path().join("seg2.ts");
        let run_ffmpeg = |offset: &str, out: &std::path::Path| -> Option<()> {
            let status = std::process::Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=blue:s=160x90:r=30:d=1.5",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=f=440:r=48000:d=1.5",
                    "-c:v",
                    "mpeg2video",
                    "-c:a",
                    "aac",
                    "-output_ts_offset",
                    offset,
                    "-f",
                    "mpegts",
                ])
                .arg(out)
                .status()
                .ok()?;
            status.success().then_some(())
        };
        if run_ffmpeg("100", &seg1).is_none() || run_ffmpeg("80", &seg2).is_none() {
            assert!(
                std::env::var("IPTV_REQUIRE_PLAYER_TESTS").as_deref() != Ok("1"),
                "ffmpeg required for synthetic PTS discontinuity test"
            );
            return;
        }
        let mut combined = std::fs::read(&seg1).unwrap();
        combined.extend_from_slice(&std::fs::read(&seg2).unwrap());
        let payload = Arc::new(combined);

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop_server = Arc::new(AtomicBool::new(false));
        let stop_flag = stop_server.clone();
        let server = std::thread::spawn(move || {
            let mut served = 0usize;
            while !stop_flag.load(Ordering::Acquire) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                let mut req = [0_u8; 2048];
                let _ = stream.read(&mut req);
                served += 1;
                if served == 1 {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream
                        .write_all(header.as_bytes())
                        .and_then(|()| stream.write_all(&payload));
                } else {
                    // Bound responses so a slow CI runner cannot spin in a spare handoff loop.
                    let _ = stream.write_all(
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });

        struct ServerGuard(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);
        impl Drop for ServerGuard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
                if let Some(handle) = self.1.take() {
                    let _ = handle.join();
                }
            }
        }
        let _server_guard = ServerGuard(stop_server, Some(server));

        fn local_policy(public_only: bool) -> iptv_net::playback::PlaybackPolicy {
            iptv_net::playback::PlaybackPolicy {
                public_only,
                ..Default::default()
            }
        }
        let previous = super::super::POLICY.replace(local_policy);
        let mpv = mpv();
        mpv.set("vo", "null");
        let worker = Worker::spawn(mpv, 3, || {});
        super::super::POLICY.set(previous);

        let secret_token = "synthetic-secret-token-do-not-log";
        worker.send(Cmd::PlaybackDiagnostics(true));
        worker.send(Cmd::Load {
            load: LoadId::new(),
            public_only: false,
            allow_https_downgrade: false,
            url: format!("http://{address}/live.ts?token={secret_token}"),
            live: true,
            options: super::super::map::load_options(true, false),
        });
        // Total duration is 3.0s (< MIN_BRIDGED = 5s) so the live entry drops
        // its spare and ends cleanly rather than looping on spare handoffs.
        // Fail fast if the runtime lacks patina-relay-guard-v1 instead of
        // waiting out the full timeout.
        let notes = notes_until(&worker, |n| {
            matches!(
                n,
                Note::Ended { .. }
                    | Note::Bridged(_)
                    | Note::LoadRejected { .. }
                    | Note::Loading { entry: None, .. }
            )
        });
        assert!(
            !notes.iter().any(|n| matches!(n, Note::LoadRejected { .. })),
            "HTTP live load was rejected (ensure pinned libmpv with patina-relay-guard-v1 is on LD_LIBRARY_PATH): {:?}",
            notes.iter().map(note_kind).collect::<Vec<_>>()
        );
        let entry = loaded(&notes).expect("live entry id");
        let bridged = notes.iter().any(|n| matches!(n, Note::Bridged(_)));
        if bridged {
            worker.send(Cmd::Stop);
            notes_until(&worker, ended);
        } else {
            assert!(
                notes.iter().any(ended),
                "expected live entry EOF: {:?}",
                notes.iter().map(note_kind).collect::<Vec<_>>()
            );
        }

        drop(_server_guard);

        let records = take_records();
        for (_, rec) in &records {
            let serialized = rec.to_string();
            assert!(
                !serialized.contains(secret_token) && !serialized.contains("127.0.0.1"),
                "diagnostic record must never leak URLs or tokens: {serialized}"
            );
        }

        let events: Vec<&Value> = records
            .iter()
            .filter(|(t, _)| t == "iptv_player_mpv::playback_events")
            .map(|(_, v)| v)
            .collect();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e["event"].as_str(), Some("seek_cmd" | "seek"))),
            "no seek may be recorded for a live PTS discontinuity"
        );
        assert!(
            events.iter().any(|e| {
                e["event"] == "on_load_hook"
                    && e["allowed"] == true
                    && e["spare_prefetch"] == false
                    && e["entry"] == entry
            }),
            "initial live on_load_hook must be recorded: {events:?}"
        );
        assert!(
            events.iter().any(|e| {
                e["event"] == "spare_appended"
                    && e["ok"] == true
                    && e["entry"] == entry
                    && e["spare_entry"].as_i64().is_some()
            }),
            "live entry must record spare_appended: {events:?}"
        );
        assert!(
            events.iter().any(|e| {
                e["event"] == "playback_restart"
                    && e["spontaneous"] == true
                    && e["completed_seek_id"].is_null()
                    && e["entry"] == entry
            }),
            "backward PTS discontinuity must record a spontaneous playback_restart on the same entry: {events:?}"
        );
        if bridged {
            assert!(
                events
                    .iter()
                    .any(|e| e["event"] == "spare_handoff" && e["from_entry"] == entry),
                "bridged live EOF must record spare_handoff: {events:?}"
            );
        } else {
            assert!(
                events.iter().any(|e| {
                    e["event"] == "spare_dropped"
                        && e["from_entry"] == entry
                        && e["reason_name"] == "eof"
                }),
                "short live EOF must record spare_dropped: {events:?}"
            );
        }
        assert!(
            events.iter().any(|e| {
                e["event"] == "end_file"
                    && e["reason_name"] == "eof"
                    && e["bridged"] == bridged
                    && e["entry"] == entry
            }),
            "live EOF must be recorded: {events:?}"
        );
        let stats_samples: Vec<&Value> = records
            .iter()
            .filter(|(t, _)| t == "iptv_player_mpv::playback_stats")
            .map(|(_, v)| v)
            .collect();
        assert!(
            stats_samples.iter().any(|s| {
                s["entry"] == entry
                    && s["time_pos"].as_f64().is_some()
                    && s["audio_pts"].as_f64().is_some()
            }),
            "periodic playback_stats must include time_pos and audio_pts: {stats_samples:?}"
        );
    }
}
