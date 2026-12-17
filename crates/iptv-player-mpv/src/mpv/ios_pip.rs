//! Picture in picture on iPadOS: surface 0's player in the system's window
//! over other apps, through `AVPictureInPictureController` with an
//! `AVSampleBufferDisplayLayer` content source (iOS 15 and later).
//!
//! mpv draws through OpenGL ES ([`super::ios`]), and a background app may
//! not use the GPU, which the window keeps playing in. So while the window
//! opens or is open the player draws with mpv's software render API
//! instead: each frame goes into a `CVPixelBuffer` (IOSurface-backed BGRA,
//! the window's size), wrapped in a `CMSampleBuffer` shown at once, and
//! enqueued on the layer, which sits over the player's view (empty, so the
//! OpenGL ES picture shows through it otherwise). mpv has one render
//! context at a time: switching lets the video track go first (`vid=no`,
//! so that freeing the old context finds no video chain to take down,
//! which mpv would hold against the file as a failure at its end), frees
//! the old context, makes the new one and selects the track again, so the
//! stream plays on with no new connection and no new position. Should no
//! frame come within [`FIRST_FRAME`], the stream reopens as a fallback.
//! No OpenGL ES call is made while the app is in the background
//! ([`super::ios`]).
//!
//! The contract is Android's (`PipHost.kt`): prop `pip` `{enter}` (a new
//! count opens the window now; a count from before the first prop is no
//! request; a new `dismiss` count closes it), event `pip` `{supported, tv, active}` once the prop first
//! arrives and whenever the window opens or closes, and event `pipAction`
//! `{action: play|pause}` from the window's button. `supported` is
//! `AVPictureInPictureController.isPictureInPictureSupported()`. Leaving
//! the app does not open the window by itself: that needs the content
//! playing inline in the layer, which shows the OpenGL ES picture instead.
//!
//! The app keeps playing in the background while the window is open (the
//! `audio` background mode and the playback audio session make it
//! allowed); closing the window there stops the stream as the background
//! does, and the foreground asks for a fresh one, back on OpenGL ES.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::encode::{Encode, Encoding};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, AnyProtocol, Bool};
use objc2::{ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use serde_json::Value;

/// A step of picture in picture, logged and printed: the device console
/// (`devicectl --console`) shows the app's standard output, not its log.
macro_rules! say {
    ($($arg:tt)*) => {{
        let line = format!($($arg)*);
        log::warn!("{line}");
        println!("{line}");
    }};
}

use super::worker::Cmd;
use super::{Inner, ffi, find, param};
use crate::{PipAction, PipProps, PlayerEvent};

/// How long the window may take to become possible after it was asked for
/// (the switch of renderers, then mpv's first frame of the stream on the
/// new one: a live stream's next keyframe).
const POSSIBLE_WITHIN: Duration = Duration::from_secs(12);
/// How long the window may take to open after it was started.
const START_WITHIN: Duration = Duration::from_secs(4);
/// How long mpv may take to let the video track go before a switch of
/// render context goes ahead anyway.
const RELEASE_WITHIN: Duration = Duration::from_millis(1500);
/// How often a switch waiting for that looks again.
const RELEASE_POLL: Duration = Duration::from_millis(30);
/// How often a start waiting for the window to be possible looks again.
const START_POLL: Duration = Duration::from_millis(100);
/// How long the software renderer may wait for mpv's first frame after a
/// switch before the stream reopens.
const FIRST_FRAME: Duration = Duration::from_secs(5);
/// The playback range's length (seconds) the window is told.
const WINDOW_SECONDS: i32 = 8 * 60 * 60;
/// The picture's size before the window says its own: 16:9 at 960 wide.
const DEFAULT_SIZE: (i32, i32) = (960, 540);
/// The largest picture drawn for the window (its pixels, at most).
const MAX_SIZE: (i32, i32) = (1920, 1080);
/// `kCVPixelFormatType_32BGRA`.
const BGRA: i32 = 0x4247_5241;
/// mpv's software render target: B, G, R and a byte of garbage, the last
/// made opaque before the frame is shown.
const SW_FORMAT: &std::ffi::CStr = c"bgr0";
/// mpv's software render parameters (`render.h`).
const SW_SIZE: i32 = 17;
const SW_FORMAT_PARAM: i32 = 18;
const SW_STRIDE: i32 = 19;
const SW_POINTER: i32 = 20;
/// `AVQueuedSampleBufferRenderingStatusFailed`.
const LAYER_FAILED: isize = 2;
/// `UIApplicationStateBackground`.
const APP_BACKGROUND: isize = 2;

// CoreMedia, CoreVideo and CoreFoundation, as the iOS SDK declares them.

type CFTypeRef = *const c_void;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

// SAFETY: CoreMedia's `CMTime` (`{?=qiIq}`), laid out as `repr(C)`.
unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[
            Encoding::LongLong,
            Encoding::Int,
            Encoding::UInt,
            Encoding::LongLong,
        ],
    );
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CMTimeRange {
    start: CMTime,
    duration: CMTime,
}

// SAFETY: CoreMedia's `CMTimeRange`, two `CMTime`s.
unsafe impl Encode for CMTimeRange {
    const ENCODING: Encoding = Encoding::Struct("?", &[CMTime::ENCODING, CMTime::ENCODING]);
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CMVideoDimensions {
    width: i32,
    height: i32,
}

// SAFETY: CoreMedia's `CMVideoDimensions` (`{?=ii}`).
unsafe impl Encode for CMVideoDimensions {
    const ENCODING: Encoding = Encoding::Struct("?", &[Encoding::Int, Encoding::Int]);
}

#[repr(C)]
struct CMSampleTimingInfo {
    duration: CMTime,
    presentation: CMTime,
    decode: CMTime,
}

/// A `CMSampleBufferRef`, as `enqueueSampleBuffer:` takes it.
#[repr(transparent)]
struct SampleBuffer(CFTypeRef);

// SAFETY: a pointer to CoreMedia's opaque sample buffer.
unsafe impl Encode for SampleBuffer {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("opaqueCMSampleBuffer", &[]));
}

/// A `CMTimebaseRef`, as `setControlTimebase:` takes it.
#[repr(transparent)]
struct Timebase(CFTypeRef);

// SAFETY: a pointer to CoreMedia's opaque timebase.
unsafe impl Encode for Timebase {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("OpaqueCMTimebase", &[]));
}

/// A block AVKit passes in (Apple's block ABI: its invoke function after
/// the isa, the flags and a reserved word).
#[repr(transparent)]
struct Block(*mut c_void);

// SAFETY: an Objective-C block pointer.
unsafe impl Encode for Block {
    const ENCODING: Encoding = Encoding::Block;
}

#[repr(C)]
struct BlockLayout {
    isa: *const c_void,
    flags: i32,
    reserved: i32,
    invoke: *const c_void,
}

impl Block {
    /// Calls a `void (^)(BOOL)` block.
    fn call_bool(&self, value: bool) {
        if self.0.is_null() {
            return;
        }
        // SAFETY: AVKit's completion handler of this signature, alive for the
        // call (the caller holds it), invoked through its own function.
        unsafe {
            let layout = &*(self.0 as *const BlockLayout);
            let invoke: unsafe extern "C" fn(*mut c_void, Bool) =
                std::mem::transmute(layout.invoke);
            invoke(self.0, Bool::new(value));
        }
    }

    /// Calls a `void (^)(void)` block.
    fn call(&self) {
        if self.0.is_null() {
            return;
        }
        // SAFETY: as in `call_bool`, for a block without arguments.
        unsafe {
            let layout = &*(self.0 as *const BlockLayout);
            let invoke: unsafe extern "C" fn(*mut c_void) = std::mem::transmute(layout.invoke);
            invoke(self.0);
        }
    }
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    static kCMTimeInvalid: CMTime;
    static kCMSampleAttachmentKey_DisplayImmediately: CFTypeRef;
    fn CMClockGetHostTimeClock() -> CFTypeRef;
    fn CMClockGetTime(clock: CFTypeRef) -> CMTime;
    fn CMTimebaseCreateWithSourceClock(
        allocator: CFTypeRef,
        source: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn CMTimebaseSetTime(timebase: CFTypeRef, time: CMTime) -> i32;
    fn CMTimebaseSetRate(timebase: CFTypeRef, rate: f64) -> i32;
    fn CMVideoFormatDescriptionCreateForImageBuffer(
        allocator: CFTypeRef,
        image: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn CMSampleBufferCreateReadyWithImageBuffer(
        allocator: CFTypeRef,
        image: CFTypeRef,
        format: CFTypeRef,
        timing: *const CMSampleTimingInfo,
        out: *mut CFTypeRef,
    ) -> i32;
    fn CMSampleBufferGetSampleAttachmentsArray(buffer: CFTypeRef, create: u8) -> CFTypeRef;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: CFTypeRef;
    static kCVPixelBufferWidthKey: CFTypeRef;
    static kCVPixelBufferHeightKey: CFTypeRef;
    static kCVPixelBufferIOSurfacePropertiesKey: CFTypeRef;
    fn CVPixelBufferPoolCreate(
        allocator: CFTypeRef,
        pool_attributes: CFTypeRef,
        buffer_attributes: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn CVPixelBufferPoolCreatePixelBuffer(
        allocator: CFTypeRef,
        pool: CFTypeRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn CVPixelBufferLockBaseAddress(buffer: CFTypeRef, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: CFTypeRef, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(buffer: CFTypeRef) -> *mut c_void;
    fn CVPixelBufferGetBytesPerRow(buffer: CFTypeRef) -> usize;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFArrayGetCount(array: CFTypeRef) -> isize;
    fn CFArrayGetValueAtIndex(array: CFTypeRef, index: isize) -> CFTypeRef;
    fn CFDictionarySetValue(dictionary: CFTypeRef, key: CFTypeRef, value: CFTypeRef);
}

/// The player's picture-in-picture state (surface 0's player; the others
/// never get a `pip` prop).
#[derive(Default)]
pub(super) struct Pip {
    /// The AVKit objects, made on the first request.
    host: RefCell<Option<Host>>,
    /// The first `pip` prop arrived (and `pip` was reported).
    seen: Cell<bool>,
    /// The last `enter` count seen.
    asked: Cell<u64>,
    /// The last `dismiss` count seen.
    dismissed: Cell<u64>,
    /// Asked for, not started or failed yet: since when.
    starting: Cell<Option<Instant>>,
    /// What `isPictureInPicturePossible` said last (logged on a change).
    possible: Cell<Option<bool>>,
    /// Frames enqueued on the layer since the window was asked for.
    shown: Cell<u64>,
    /// Software frames asked for since then (diagnostics).
    frames_asked: Cell<u64>,
    /// `startPictureInPicture` was called for this request, when.
    start_sent: Cell<Option<Instant>>,
    /// The window's button brings the app back as the window closes.
    restoring: Cell<bool>,
    /// The window is open.
    active: Cell<bool>,
    /// mpv draws through its software render API ([`switch`]).
    software: Cell<bool>,
    /// A switch waits for mpv to let the video track go: to software
    /// rendering or back.
    switching: Cell<Option<bool>>,
    /// Since when the software renderer waits for mpv's first frame.
    awaiting_frame: Cell<Option<Instant>>,
    /// The window's picture size in pixels, once it said.
    window: Cell<Option<(i32, i32)>>,
    /// The viewer paused (the window's play/pause shows it).
    paused: Cell<bool>,
}

impl Pip {
    /// mpv draws for the window now, not through OpenGL ES.
    pub(super) fn software(&self) -> bool {
        self.software.get()
    }

    /// The app may keep playing in the background: the window is open or
    /// about to open.
    pub(super) fn keeps_playing(&self) -> bool {
        self.active.get() || self.starting.get().is_some()
    }

    /// Back in the foreground with the window closed: OpenGL ES again.
    pub(super) fn idle_in_software(&self) -> bool {
        self.software.get() && !self.keeps_playing()
    }
}

/// The AVKit side: the layer frames go to, its controller and their
/// delegate.
struct Host {
    layer: Retained<AnyObject>,
    controller: Retained<AnyObject>,
    delegate: Retained<PipDelegate>,
    /// Pixel buffers of one size, reused.
    pool: Cell<Option<(CFTypeRef, i32, i32)>>,
}

impl Drop for Host {
    fn drop(&mut self) {
        if let Some((pool, _, _)) = self.pool.take() {
            // SAFETY: the pool this host created, released once.
            unsafe { CFRelease(pool) };
        }
        // SAFETY: AVKit and QuartzCore's own methods on live objects.
        unsafe {
            let _: () = msg_send![&*self.controller, setDelegate: std::ptr::null::<AnyObject>()];
            let _: () = msg_send![&*self.layer, removeFromSuperlayer];
        }
    }
}

/// Whether this iPad can open the window: iOS 15's sample buffer content
/// source exists and AVKit says the device supports it.
fn supported() -> bool {
    if AnyClass::get(c"AVPictureInPictureControllerContentSource").is_none() {
        return false;
    }
    let Some(class) = AnyClass::get(c"AVPictureInPictureController") else {
        return false;
    };
    // SAFETY: AVKit's documented class method.
    let ok: Bool = unsafe { msg_send![class, isPictureInPictureSupported] };
    ok.as_bool()
}

/// The playback audio session active, as AVKit wants it for the window.
fn activate_audio_session() {
    let Some(class) = AnyClass::get(c"AVAudioSession") else {
        return;
    };
    // SAFETY: AVAudioSession's documented class method and setter; a null
    // error out-param is allowed.
    let ok: Bool = unsafe {
        let session: *mut AnyObject = msg_send![class, sharedInstance];
        if session.is_null() {
            return;
        }
        msg_send![session, setActive: Bool::YES, error: std::ptr::null_mut::<*mut AnyObject>()]
    };
    if !ok.as_bool() {
        say!("iptv mpv: the audio session could not be made active");
    }
}

/// Whether the app is in the background now (on the main thread).
pub(super) fn in_background() -> bool {
    let Some(class) = AnyClass::get(c"UIApplication") else {
        return false;
    };
    // SAFETY: UIKit's shared application, read on the main thread.
    unsafe {
        let app: *mut AnyObject = msg_send![class, sharedApplication];
        if app.is_null() {
            return false;
        }
        let state: isize = msg_send![app, applicationState];
        state == APP_BACKGROUND
    }
}

/// Player `p`'s `pip` prop: `{auto, enter, window}`, or null for every
/// player but surface 0's.
pub(super) fn set_prop(p: &Inner, value: Option<&Value>) {
    let Some(value) = value.filter(|v| v.is_object()) else {
        return;
    };
    let enter = value[PipProps::ENTER].as_u64().unwrap_or(0);
    let dismiss = value[PipProps::DISMISS].as_u64().unwrap_or(0);
    let pip = &p.video.pip;
    if enter != pip.asked.get() || !pip.seen.get() {
        say!(
            "iptv mpv {}: picture in picture prop enter {enter} (seen {}, asked {})",
            p.id,
            pip.seen.get(),
            pip.asked.get()
        );
    }
    if !pip.seen.replace(true) {
        // A count from before this player is no request.
        pip.asked.set(enter);
        pip.dismissed.set(dismiss);
        // Made now, so the button's request can start the window at once.
        if supported() && pip.host.borrow().is_none() {
            let host = Host::new(p);
            say!(
                "iptv mpv {}: picture in picture controller {}",
                p.id,
                if host.is_some() { "made" } else { "not made" }
            );
            *pip.host.borrow_mut() = host;
        }
        report(p);
        return;
    }
    if enter > pip.asked.get() {
        pip.asked.set(enter);
        start(p);
    }
    if dismiss > pip.dismissed.replace(dismiss) && pip.active.get() {
        // The app has a screen to show that the window cannot: closing it
        // reports `active: false` ([`stopped`]).
        if let Some(host) = pip.host.borrow().as_ref() {
            // SAFETY: AVKit's method on a live controller, on the main thread.
            unsafe {
                let _: () = msg_send![&*host.controller, stopPictureInPicture];
            }
        }
    }
}

/// Player `p`'s `paused` prop: the window's play/pause button shows it.
pub(super) fn paused(p: &Inner, paused: bool) {
    let pip = &p.video.pip;
    pip.paused.set(paused);
    if let Some(host) = pip.host.borrow().as_ref() {
        host.delegate.ivars().paused.set(paused);
        // SAFETY: AVKit's method on a live controller.
        unsafe {
            let _: () = msg_send![&*host.controller, invalidatePlaybackState];
        }
    }
}

/// The `pip` event: `supported`, never a TV, and whether the window is open.
fn report(p: &Inner) {
    let active = p.video.pip.active.get();
    let supported = supported();
    say!(
        "iptv mpv {}: picture in picture supported {supported}, active {active}",
        p.id
    );
    p.emit(vec![
        PlayerEvent::Pip {
            supported,
            tv: false,
            active,
        }
        .wire(),
    ]);
}

/// The app asked for the window: mpv draws for it, and it opens once
/// AVKit says it can.
fn start(p: &Inner) {
    let pip = &p.video.pip;
    if pip.active.get() || pip.starting.get().is_some() {
        return;
    }
    if !supported() {
        say!("iptv mpv {}: picture in picture not supported here", p.id);
        return;
    }
    if pip.host.borrow().is_none() {
        let Some(host) = Host::new(p) else {
            say!("iptv mpv {}: no picture-in-picture controller", p.id);
            return;
        };
        *pip.host.borrow_mut() = Some(host);
    }
    say!(
        "iptv mpv {}: picture in picture asked for (software {}, video {:?})",
        p.id,
        pip.software.get(),
        p.state.borrow().video_id
    );
    activate_audio_session();
    pip.possible.set(None);
    pip.shown.set(0);
    pip.frames_asked.set(0);
    pip.starting.set(Some(Instant::now()));
    pip.start_sent.set(None);
    switch(p, true);
    p.video.redraw();
    try_start(p);
    poll_start(p.id);
}

/// Opens the window now if AVKit says it can; whether it was started.
fn try_start(p: &Inner) -> bool {
    let pip = &p.video.pip;
    if pip.start_sent.get().is_some() {
        return true;
    }
    let host = pip.host.borrow();
    let Some(host) = host.as_ref() else {
        return false;
    };
    // SAFETY: AVKit's methods on a live controller, on the main thread.
    let possible: Bool = unsafe { msg_send![&*host.controller, isPictureInPicturePossible] };
    if pip.possible.replace(Some(possible.as_bool())) != Some(possible.as_bool()) {
        say!(
            "iptv mpv {}: picture in picture possible {} (frames shown {})",
            p.id,
            possible.as_bool(),
            pip.shown.get()
        );
    }
    // AVKit says possible before the layer has a picture, then fails to
    // start (PGPegasusErrorDomain -1003): wait for the first frame shown.
    if !possible.as_bool() || pip.shown.get() == 0 || !pip.software.get() {
        return false;
    }
    host.log_layer(p.id, "before start");
    say!(
        "iptv mpv {}: picture in picture: startPictureInPicture",
        p.id
    );
    pip.start_sent.set(Some(Instant::now()));
    // SAFETY: as above.
    unsafe {
        let _: () = msg_send![&*host.controller, startPictureInPicture];
    }
    true
}

/// Whether AVKit has the window open.
fn controller_active(p: &Inner) -> bool {
    let host = p.video.pip.host.borrow();
    host.as_ref().is_some_and(|host| {
        // SAFETY: AVKit's method on a live controller.
        let active: Bool = unsafe { msg_send![&*host.controller, isPictureInPictureActive] };
        active.as_bool()
    })
}

/// Until the window opens: starts it once AVKit says it can, and gives up
/// when it does not become possible, or does not open once started, within
/// [`START_WITHIN`] (AVKit may ignore a start without saying so).
fn poll_start(id: u64) {
    let when = DispatchTime::NOW.time(START_POLL.as_nanos() as i64);
    let scheduled = DispatchQueue::main().after(when, move || {
        let Some(p) = find(id) else { return };
        let pip = &p.video.pip;
        let Some(asked) = pip.starting.get() else {
            return;
        };
        let (since, sent, within) = match pip.start_sent.get() {
            Some(sent) => (sent, true, START_WITHIN),
            None => (asked, try_start(&p), POSSIBLE_WITHIN),
        };
        if since.elapsed() <= within || (sent && pip.start_sent.get() != Some(since)) {
            poll_start(id);
        } else if controller_active(&p) {
            started(&p);
        } else {
            say!("iptv mpv {id}: picture in picture did not open");
            failed(&p);
        }
    });
    if let Err(e) = scheduled {
        say!("iptv mpv {id}: no picture-in-picture timer ({e:?})");
    }
}

/// The window did not open: back to OpenGL ES (in the foreground).
fn failed(p: &Inner) {
    let pip = &p.video.pip;
    if let Some(host) = pip.host.borrow().as_ref() {
        host.log_layer(p.id, "on failure");
    }
    say!(
        "iptv mpv {}: picture in picture gave up (frames asked {}, shown {})",
        p.id,
        pip.frames_asked.get(),
        pip.shown.get()
    );
    pip.restoring.set(false);
    pip.starting.set(None);
    pip.start_sent.set(None);
    pip.active.set(false);
    flush(p);
    if in_background() {
        // The viewer left before it opened: the stream stops as the
        // background stops it.
        p.suspend();
    } else {
        switch(p, false);
    }
    report(p);
}

/// Empties the layer, so the OpenGL ES picture shows through it again.
fn flush(p: &Inner) {
    if let Some(host) = p.video.pip.host.borrow().as_ref() {
        // SAFETY: AVFoundation's method on a live layer.
        unsafe {
            let _: () = msg_send![&*host.layer, flushAndRemoveImage];
        }
    }
}

/// Switches mpv to the software renderer (`software`) or back to OpenGL
/// ES, keeping the stream. With a video track playing, mpv lets it go
/// first (`vid=no`), then [`finish_switch`] changes the render context and
/// selects the track again. OpenGL ES only in the foreground.
fn switch(p: &Inner, software: bool) {
    let pip = &p.video.pip;
    let pending = pip.switching.get();
    if pending == Some(software) || (pending.is_none() && pip.software.get() == software) {
        return;
    }
    pip.switching.set(Some(software));
    if pending.is_some() {
        // Already waiting for the track to go: the new direction applies.
        return;
    }
    let (plays, selected) = {
        let st = p.state.borrow();
        (st.url.is_some(), st.video_selected && st.video_id.is_some())
    };
    say!(
        "iptv mpv {}: switching to {} rendering (playing {plays}, video selected {selected})",
        p.id,
        if software { "software" } else { "OpenGL ES" }
    );
    if plays && selected {
        p.send(Cmd::Set("vid", "no".to_owned()));
        wait_for_release(p.id, Instant::now());
    } else {
        finish_switch(p);
    }
}

/// Looks again until mpv let the video track go (or [`RELEASE_WITHIN`]
/// passed), then [`finish_switch`].
fn wait_for_release(id: u64, since: Instant) {
    let when = DispatchTime::NOW.time(RELEASE_POLL.as_nanos() as i64);
    let scheduled = DispatchQueue::main().after(when, move || {
        let Some(p) = find(id) else { return };
        if p.video.pip.switching.get().is_none() {
            return;
        }
        let released = !p.state.borrow().video_selected;
        if released || since.elapsed() > RELEASE_WITHIN {
            say!(
                "iptv mpv {id}: video track released {released} after {} ms",
                since.elapsed().as_millis()
            );
            if !released {
                say!("iptv mpv {id}: the video track stayed while switching renderers");
            }
            finish_switch(&p);
        } else {
            wait_for_release(id, since);
        }
    });
    if let Err(e) = scheduled {
        say!("iptv mpv {id}: no renderer switch timer ({e:?})");
        if let Some(p) = find(id) {
            finish_switch(&p);
        }
    }
}

/// The render context changes as [`switch`] asked, and the video track is
/// selected again.
fn finish_switch(p: &Inner) {
    let pip = &p.video.pip;
    let Some(software) = pip.switching.take() else {
        return;
    };
    say!(
        "iptv mpv {}: finishing the switch to {} (now {})",
        p.id,
        if software { "software" } else { "OpenGL ES" },
        if pip.software.get() {
            "software"
        } else {
            "OpenGL ES"
        }
    );
    let video = p.state.borrow().video_id;
    let made = if pip.software.get() == software {
        // Asked back before the switch happened: only the track returns.
        !p.render.get().is_null()
    } else {
        let render = p.render.replace(std::ptr::null_mut());
        if !render.is_null() {
            if !pip.software.get() {
                p.video.make_current();
            }
            // SAFETY: ours, freed once (its GL context current for OpenGL ES).
            unsafe {
                ffi::mpv_render_context_set_update_callback(render, None, std::ptr::null_mut());
                ffi::mpv_render_context_free(render);
            }
        }
        if software {
            // The held picture lives in the OpenGL ES context; the view
            // shows black under the window rather than a frozen frame.
            p.held.borrow_mut().clear();
            p.gl.set(None);
            p.video.draw_now();
        } else {
            flush(p);
        }
        pip.software.set(software);
        let made = if software {
            create_software(p)
        } else {
            p.video.make_current();
            let made = p.create_render();
            p.video.layout();
            made
        };
        say!(
            "iptv mpv {}: {} rendering ({})",
            p.id,
            if software { "software" } else { "OpenGL ES" },
            if made { "ready" } else { "failed" }
        );
        pip.awaiting_frame.set(software.then(Instant::now));
        if software {
            check_first_frame(p.id);
        }
        made
    };
    if made
        && p.state.borrow().url.is_some()
        && let Some(id) = video
    {
        p.send(Cmd::Set("vid", id.to_string()));
    }
}

/// The app is active again: back to OpenGL ES if the window closed while
/// it was in the background.
pub(super) fn became_active(p: &Inner) {
    if p.video.pip.idle_in_software() {
        switch(p, false);
    }
}

/// mpv's software render context, with the same frame callback.
fn create_software(p: &Inner) -> bool {
    let Some(mpv) = &p.mpv else { return false };
    let mut params = [
        param(ffi::MPV_RENDER_PARAM_API_TYPE, c"sw".as_ptr().cast_mut()),
        param(
            ffi::MPV_RENDER_PARAM_INVALID,
            std::ptr::null_mut::<c_void>(),
        ),
    ];
    let mut render = std::ptr::null_mut();
    // SAFETY: a live handle and a terminated parameter array.
    let r = unsafe { ffi::mpv_render_context_create(&mut render, mpv.0, params.as_mut_ptr()) };
    if r < 0 || render.is_null() {
        say!("iptv mpv {}: no software render context ({r})", p.id);
        return false;
    }
    let data = std::sync::Arc::as_ptr(&p.waker) as *mut c_void;
    // SAFETY: the waker outlives the render context.
    unsafe { ffi::mpv_render_context_set_update_callback(render, Some(super::on_frame), data) };
    p.render.set(render);
    if p.state.borrow().deferred {
        p.open(false);
    }
    true
}

/// A frame for the window: mpv's picture, drawn by the software renderer
/// into a pixel buffer and enqueued on the layer. Nothing new while the
/// stream has no picture (the layer keeps the last one).
pub(super) fn frame(p: &Inner) {
    let pip = &p.video.pip;
    let render = p.render.get();
    if render.is_null() || !pip.software.get() {
        return;
    }
    // SAFETY: a live render context, on the thread that renders.
    let update = unsafe { ffi::mpv_render_context_update(render) };
    // The window closed (in the background): nothing to show it in.
    if !pip.keeps_playing() {
        return;
    }
    let calls = pip.frames_asked.get() + 1;
    pip.frames_asked.set(calls);
    let (shutter, playing, video) = {
        let st = p.state.borrow();
        (st.shutter, st.playing, (st.width, st.height))
    };
    if shutter || !playing {
        if calls <= 3 || calls.is_multiple_of(50) {
            say!(
                "iptv mpv {}: picture in picture frame {calls} skipped (shutter {shutter}, playing {playing})",
                p.id
            );
        }
        return;
    }
    let new_frame = update & ffi::MPV_RENDER_UPDATE_FRAME != 0;
    let guard = pip.host.borrow();
    let Some(host) = guard.as_ref() else { return };
    let (width, height) = picture_size(pip.window.get(), video);
    let Some(buffer) = host.buffer(width, height) else {
        say!("iptv mpv {}: no pixel buffer for {width}x{height}", p.id);
        return;
    };
    // SAFETY: a pool buffer of `width`×`height` BGRA, locked for writing
    // here and unlocked before it is shown.
    let rendered = unsafe {
        CVPixelBufferLockBaseAddress(buffer, 0);
        let base = CVPixelBufferGetBaseAddress(buffer).cast::<u8>();
        let mut stride = CVPixelBufferGetBytesPerRow(buffer);
        let ok = !base.is_null() && {
            let mut size = [width, height];
            let mut block: i32 = 0;
            let mut params = [
                param(SW_SIZE, size.as_mut_ptr()),
                param(SW_FORMAT_PARAM, SW_FORMAT.as_ptr().cast_mut()),
                param(SW_STRIDE, &mut stride),
                param(SW_POINTER, base),
                param(ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, &mut block),
                param(
                    ffi::MPV_RENDER_PARAM_INVALID,
                    std::ptr::null_mut::<c_void>(),
                ),
            ];
            ffi::mpv_render_context_render(render, params.as_mut_ptr()) >= 0
        };
        if ok {
            opaque(base, width as usize, height as usize, stride);
        }
        CVPixelBufferUnlockBaseAddress(buffer, 0);
        ok
    };
    if calls <= 3 || calls.is_multiple_of(100) {
        say!(
            "iptv mpv {}: picture in picture frame {calls}: {width}x{height}, rendered {rendered}, new {new_frame}",
            p.id
        );
    }
    if rendered {
        if new_frame {
            pip.awaiting_frame.set(None);
        }
        if host.show(buffer) {
            let shown = pip.shown.get() + 1;
            pip.shown.set(shown);
            if shown == 1 {
                say!(
                    "iptv mpv {}: picture in picture: first frame on the layer",
                    p.id
                );
                host.log_layer(p.id, "first frame");
                // Possible may have come before it: start now.
                drop(guard);
                try_start(p);
                reopen_if_stuck(p);
                return;
            }
        }
    } else {
        // SAFETY: the buffer the pool gave, released once.
        unsafe { CFRelease(buffer) };
    }
    drop(guard);
    reopen_if_stuck(p);
}

/// mpv's padding bytes made opaque: the layer composites BGRA's alpha.
///
/// # Safety
/// `base` points to `height` rows of `stride` bytes, each holding `width`
/// pixels of four bytes.
unsafe fn opaque(base: *mut u8, width: usize, height: usize, stride: usize) {
    for y in 0..height {
        // SAFETY: row `y` lies within the buffer (the caller's contract).
        let row = unsafe { std::slice::from_raw_parts_mut(base.add(y * stride), width * 4) };
        for pixel in row.as_chunks_mut::<4>().0 {
            pixel[3] = 0xff;
        }
    }
}

/// Looks once [`FIRST_FRAME`] after a switch to the software renderer
/// whether mpv's video came back ([`reopen_if_stuck`]).
fn check_first_frame(id: u64) {
    let after = FIRST_FRAME + START_POLL;
    let when = DispatchTime::NOW.time(after.as_nanos() as i64);
    let scheduled = DispatchQueue::main().after(when, move || {
        if let Some(p) = find(id) {
            reopen_if_stuck(&p);
        }
    });
    if let Err(e) = scheduled {
        say!("iptv mpv {id}: no first-frame timer ({e:?})");
    }
}

/// The software renderer had no frame from mpv for [`FIRST_FRAME`] after a
/// switch while the stream plays: its video did not come back on the new
/// render context, so the stream opens again (keeping its last picture on
/// the layer). Paused, mpv may well have no new frame to give.
fn reopen_if_stuck(p: &Inner) {
    let pip = &p.video.pip;
    let Some(since) = pip.awaiting_frame.get() else {
        return;
    };
    if !pip.software.get() || pip.paused.get() {
        pip.awaiting_frame.set(None);
        return;
    }
    let plays = {
        let st = p.state.borrow();
        st.url.is_some() && st.playing && !st.shutter && !st.suspended
    };
    if since.elapsed() < FIRST_FRAME || !plays {
        return;
    }
    pip.awaiting_frame.set(None);
    say!(
        "iptv mpv {}: no frame after switching renderers; reopening",
        p.id
    );
    p.open(true);
}

/// The size the window's picture is drawn at: the window's (or
/// [`DEFAULT_SIZE`]), within [`MAX_SIZE`], with the video's shape; even.
fn picture_size(window: Option<(i32, i32)>, video: (i64, i64)) -> (i32, i32) {
    let (mut w, mut h) = window
        .filter(|(w, h)| *w > 0 && *h > 0)
        .unwrap_or(DEFAULT_SIZE);
    w = w.min(MAX_SIZE.0);
    h = h.min(MAX_SIZE.1);
    let (vw, vh) = video;
    if vw > 0 && vh > 0 {
        let aspect = vw as f64 / vh as f64;
        if (w as f64) / (h as f64) > aspect {
            w = (h as f64 * aspect).round() as i32;
        } else {
            h = (w as f64 / aspect).round() as i32;
        }
    }
    ((w.max(2) + 1) & !1, (h.max(2) + 1) & !1)
}

impl Host {
    /// The layer over `p`'s view, its controller and their delegate.
    fn new(p: &Inner) -> Option<Host> {
        let mtm = MainThreadMarker::new()?;
        let layer_class = AnyClass::get(c"AVSampleBufferDisplayLayer")?;
        let source_class = AnyClass::get(c"AVPictureInPictureControllerContentSource")?;
        let controller_class = AnyClass::get(c"AVPictureInPictureController")?;
        let delegate = PipDelegate::new(mtm, p.id);
        delegate.ivars().paused.set(p.video.pip.paused.get());
        // SAFETY: AVFoundation's, AVKit's and QuartzCore's documented
        // initializers and setters on objects made here; the view is the
        // player's live UIView.
        unsafe {
            let layer: Retained<AnyObject> = msg_send![layer_class, new];
            let gravity = NSString::from_str("AVLayerVideoGravityResizeAspect");
            let _: () = msg_send![&*layer, setVideoGravity: &*gravity];
            // A clock for the layer: the host's, running. The frames carry
            // its time and show at once.
            let mut timebase = std::ptr::null();
            let clock = CMClockGetHostTimeClock();
            if CMTimebaseCreateWithSourceClock(std::ptr::null(), clock, &mut timebase) == 0
                && !timebase.is_null()
            {
                CMTimebaseSetTime(timebase, CMClockGetTime(clock));
                CMTimebaseSetRate(timebase, 1.0);
                let _: () = msg_send![&*layer, setControlTimebase: Timebase(timebase)];
                CFRelease(timebase);
            } else {
                say!(
                    "iptv mpv {}: no timebase for the picture-in-picture layer",
                    p.id
                );
            }
            let view = p.video.view_layer();
            let bounds: CGRect = msg_send![&*view, bounds];
            let _: () = msg_send![&*layer, setFrame: bounds];
            let _: () = msg_send![&*view, addSublayer: &*layer];
            let source: Option<Retained<AnyObject>> = msg_send![
                msg_send![source_class, alloc],
                initWithSampleBufferDisplayLayer: &*layer,
                playbackDelegate: &*delegate
            ];
            let source = source?;
            let controller: Option<Retained<AnyObject>> =
                msg_send![msg_send![controller_class, alloc], initWithContentSource: &*source];
            let controller = controller?;
            let _: () = msg_send![&*controller, setDelegate: &*delegate];
            // Live television: no skipping, no scrubbing.
            let _: () = msg_send![&*controller, setRequiresLinearPlayback: Bool::YES];
            Some(Host {
                layer,
                controller,
                delegate,
                pool: Cell::new(None),
            })
        }
    }

    /// A `width`×`height` BGRA pixel buffer from the pool (made again for a
    /// new size); the caller releases it.
    fn buffer(&self, width: i32, height: i32) -> Option<CFTypeRef> {
        let pool = match self.pool.get() {
            Some((pool, w, h)) if (w, h) == (width, height) => pool,
            old => {
                if let Some((pool, _, _)) = old {
                    // SAFETY: the old pool, released once.
                    unsafe { CFRelease(pool) };
                }
                self.pool.set(None);
                let pool = make_pool(width, height)?;
                self.pool.set(Some((pool, width, height)));
                pool
            }
        };
        let mut buffer = std::ptr::null();
        // SAFETY: a live pool and an out-pointer.
        let r = unsafe { CVPixelBufferPoolCreatePixelBuffer(std::ptr::null(), pool, &mut buffer) };
        (r == 0 && !buffer.is_null()).then_some(buffer)
    }

    /// Shows `buffer` (released here) at once on the layer; whether it was
    /// enqueued.
    fn show(&self, buffer: CFTypeRef) -> bool {
        // SAFETY: CoreMedia's documented calls on a live pixel buffer; every
        // object created here is released once; the layer is live.
        unsafe {
            let mut format = std::ptr::null();
            if CMVideoFormatDescriptionCreateForImageBuffer(std::ptr::null(), buffer, &mut format)
                != 0
                || format.is_null()
            {
                CFRelease(buffer);
                return false;
            }
            let now = CMClockGetTime(CMClockGetHostTimeClock());
            let timing = CMSampleTimingInfo {
                duration: kCMTimeInvalid,
                presentation: now,
                decode: kCMTimeInvalid,
            };
            let mut sample = std::ptr::null();
            let made = CMSampleBufferCreateReadyWithImageBuffer(
                std::ptr::null(),
                buffer,
                format,
                &timing,
                &mut sample,
            );
            CFRelease(format);
            CFRelease(buffer);
            if made != 0 || sample.is_null() {
                say!("iptv mpv: no sample buffer ({made})");
                return false;
            }
            let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, 1);
            if !attachments.is_null() && CFArrayGetCount(attachments) > 0 {
                let first = CFArrayGetValueAtIndex(attachments, 0);
                CFDictionarySetValue(
                    first,
                    kCMSampleAttachmentKey_DisplayImmediately,
                    kCFBooleanTrue,
                );
            }
            let status: isize = msg_send![&*self.layer, status];
            if status == LAYER_FAILED {
                say!("iptv mpv: the picture-in-picture layer failed; flushed");
                let _: () = msg_send![&*self.layer, flush];
            }
            let _: () = msg_send![&*self.layer, enqueueSampleBuffer: SampleBuffer(sample)];
            CFRelease(sample);
            true
        }
    }

    /// The layer's state, logged: its status and error, frame, visibility
    /// and whether it is in a layer tree.
    fn log_layer(&self, id: u64, when: &str) {
        // SAFETY: QuartzCore's and AVFoundation's getters on a live layer.
        unsafe {
            let status: isize = msg_send![&*self.layer, status];
            let error: Option<Retained<AnyObject>> = msg_send![&*self.layer, error];
            let reason = error
                .map(|e| {
                    let d: Option<Retained<NSString>> = msg_send![&*e, localizedDescription];
                    d.map(|d| d.to_string()).unwrap_or_default()
                })
                .unwrap_or_default();
            let frame: CGRect = msg_send![&*self.layer, frame];
            let hidden: Bool = msg_send![&*self.layer, isHidden];
            let opacity: f32 = msg_send![&*self.layer, opacity];
            let superlayer: *mut AnyObject = msg_send![&*self.layer, superlayer];
            let ready: Bool = msg_send![&*self.layer, isReadyForMoreMediaData];
            say!(
                "iptv mpv {id}: picture-in-picture layer {when}: status {status} {reason:?}, frame {}x{} at {},{}, hidden {}, opacity {opacity}, in a layer {}, ready {}",
                frame.size.width,
                frame.size.height,
                frame.origin.x,
                frame.origin.y,
                hidden.as_bool(),
                !superlayer.is_null(),
                ready.as_bool()
            );
        }
    }

    /// The layer follows the view's bounds.
    fn layout(&self, bounds: CGRect) {
        // SAFETY: QuartzCore's setter on a live layer, without animation.
        unsafe {
            let Some(transaction) = AnyClass::get(c"CATransaction") else {
                return;
            };
            let _: () = msg_send![transaction, begin];
            let _: () = msg_send![transaction, setDisableActions: Bool::YES];
            let _: () = msg_send![&*self.layer, setFrame: bounds];
            let _: () = msg_send![transaction, commit];
        }
    }
}

/// The layer follows the view's new `bounds`.
pub(super) fn layout(pip: &Pip, bounds: CGRect) {
    if let Some(host) = pip.host.borrow().as_ref() {
        host.layout(bounds);
    }
}

/// An IOSurface-backed BGRA pixel buffer pool of one size.
fn make_pool(width: i32, height: i32) -> Option<CFTypeRef> {
    let dictionary = AnyClass::get(c"NSMutableDictionary")?;
    let number = AnyClass::get(c"NSNumber")?;
    let empty = AnyClass::get(c"NSDictionary")?;
    // SAFETY: Foundation's documented methods; the CoreVideo keys are
    // CFStrings (toll-free bridged to NSString); the pool is released by
    // its owner.
    unsafe {
        let attributes: Retained<AnyObject> = msg_send![dictionary, dictionary];
        let set = |key: CFTypeRef, value: &AnyObject| {
            let _: () =
                msg_send![&*attributes, setObject: value, forKey: &*key.cast::<AnyObject>()];
        };
        let int = |v: i32| -> Retained<AnyObject> { msg_send![number, numberWithInt: v] };
        set(kCVPixelBufferPixelFormatTypeKey, &int(BGRA));
        set(kCVPixelBufferWidthKey, &int(width));
        set(kCVPixelBufferHeightKey, &int(height));
        let surface: Retained<AnyObject> = msg_send![empty, dictionary];
        set(kCVPixelBufferIOSurfacePropertiesKey, &surface);
        let mut pool = std::ptr::null();
        let r = CVPixelBufferPoolCreate(
            std::ptr::null(),
            std::ptr::null(),
            Retained::as_ptr(&attributes).cast(),
            &mut pool,
        );
        if r != 0 || pool.is_null() {
            say!("iptv mpv: no pixel buffer pool for {width}x{height} ({r})");
            return None;
        }
        Some(pool)
    }
}

/// The window opened.
fn started(p: &Inner) {
    let pip = &p.video.pip;
    pip.starting.set(None);
    pip.start_sent.set(None);
    pip.active.set(true);
    report(p);
}

/// The window closed: in the foreground, back to OpenGL ES; in the
/// background, the stream stops as the background stops it.
fn stopped(p: &Inner) {
    let pip = &p.video.pip;
    pip.active.set(false);
    pip.starting.set(None);
    pip.start_sent.set(None);
    pip.window.set(None);
    let restoring = pip.restoring.replace(false);
    flush(p);
    if restoring && in_background() {
        // The app is coming back: OpenGL ES again once it is active
        // ([`became_active`]).
        say!("iptv mpv {}: picture in picture restores the app", p.id);
    } else if in_background() {
        say!(
            "iptv mpv {}: picture in picture closed in the background",
            p.id
        );
        p.suspend();
    } else {
        switch(p, false);
    }
    report(p);
}

/// The playback range the window is told: the last [`WINDOW_SECONDS`] of
/// the layer's clock (the host's), the picture always at its end. An
/// unbounded range (AVKit's live content) drew a square, stop-like control
/// in the middle of the window; a finite one draws pause and play, and
/// linear playback (`requiresLinearPlayback`) keeps it from seeking.
fn playback_range() -> CMTimeRange {
    // SAFETY: CoreMedia's host clock.
    let now = unsafe { CMClockGetTime(CMClockGetHostTimeClock()) };
    let timescale = if now.timescale > 0 {
        now.timescale
    } else {
        1_000_000_000
    };
    let window = i64::from(WINDOW_SECONDS) * i64::from(timescale);
    // A moment past now, so the picture is never at the range's end
    // (which reads as finished).
    let ahead = i64::from(timescale);
    CMTimeRange {
        start: CMTime {
            value: now.value - window,
            ..now
        },
        duration: CMTime {
            value: window + ahead,
            timescale,
            flags: now.flags,
            epoch: 0,
        },
    }
}

/// What the delegate holds: its player's id and whether playback is paused.
struct DelegateIvars {
    player: u64,
    paused: Cell<bool>,
    /// Diagnostics: the time range was asked for; what paused said last.
    asked_range: Cell<bool>,
    said_paused: Cell<Option<bool>>,
}

define_class!(
    /// The controller's delegate and the content source's playback
    /// delegate: tells the player what the window does.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "IptvMpvPictureInPicture"]
    #[ivars = DelegateIvars]
    struct PipDelegate;

    // SAFETY: this NSObject subclass inherits the NSObject protocol implementation.
    unsafe impl NSObjectProtocol for PipDelegate {}

    impl PipDelegate {
        #[unsafe(method(pictureInPictureControllerWillStartPictureInPicture:))]
        fn will_start(&self, _controller: &AnyObject) {
            say!("iptv mpv {}: picture in picture will start", self.ivars().player);
        }

        #[unsafe(method(pictureInPictureControllerDidStartPictureInPicture:))]
        fn did_start(&self, _controller: &AnyObject) {
            say!("iptv mpv {}: picture in picture started", self.ivars().player);
            if let Some(p) = find(self.ivars().player) {
                started(&p);
            }
        }

        #[unsafe(method(pictureInPictureController:failedToStartPictureInPictureWithError:))]
        fn failed_to_start(&self, _controller: &AnyObject, error: &AnyObject) {
            // SAFETY: NSError's description, an NSString.
            let reason: Option<Retained<NSString>> = unsafe { msg_send![error, localizedDescription] };
            // SAFETY: NSError's code, an NSInteger.
            let code: isize = unsafe { msg_send![error, code] };
            say!(
                "iptv mpv {}: picture in picture failed to start: {} ({code})",
                self.ivars().player,
                reason.map(|r| r.to_string()).unwrap_or_default()
            );
            if let Some(p) = find(self.ivars().player) {
                failed(&p);
            }
        }

        #[unsafe(method(pictureInPictureControllerDidStopPictureInPicture:))]
        fn did_stop(&self, _controller: &AnyObject) {
            say!("iptv mpv {}: picture in picture stopped", self.ivars().player);
            if let Some(p) = find(self.ivars().player) {
                stopped(&p);
            }
        }

        #[unsafe(method(pictureInPictureController:restoreUserInterfaceForPictureInPictureStopWithCompletionHandler:))]
        fn restore(&self, _controller: &AnyObject, done: Block) {
            // The app's own screen is there as it was: nothing to restore.
            if let Some(p) = find(self.ivars().player) {
                p.video.pip.restoring.set(true);
            }
            done.call_bool(true);
        }

        #[unsafe(method(pictureInPictureController:setPlaying:))]
        fn set_playing(&self, _controller: &AnyObject, playing: Bool) {
            let action = if playing.as_bool() {
                PipAction::Play
            } else {
                PipAction::Pause
            };
            say!(
                "iptv mpv {}: picture in picture's button: {}",
                self.ivars().player,
                if playing.as_bool() { "play" } else { "pause" }
            );
            if let Some(p) = find(self.ivars().player) {
                p.emit(vec![PlayerEvent::PipAction(action).wire()]);
            }
        }

        #[unsafe(method(pictureInPictureControllerTimeRangeForPlayback:))]
        fn time_range(&self, _controller: &AnyObject) -> CMTimeRange {
            if !self.ivars().asked_range.replace(true) {
                say!(
                    "iptv mpv {}: picture in picture asks the time range: the last {} s, at its end",
                    self.ivars().player,
                    WINDOW_SECONDS
                );
            }
            playback_range()
        }

        #[unsafe(method(pictureInPictureControllerIsPlaybackPaused:))]
        fn is_paused(&self, _controller: &AnyObject) -> Bool {
            // The player's own state: paused only when the viewer paused.
            let paused = find(self.ivars().player)
                .map_or_else(|| self.ivars().paused.get(), |p| p.state.borrow().paused);
            if self.ivars().said_paused.replace(Some(paused)) != Some(paused) {
                say!("iptv mpv {}: picture in picture asks if paused: {paused}", self.ivars().player);
            }
            Bool::new(paused)
        }

        #[unsafe(method(pictureInPictureController:didTransitionToRenderSize:))]
        fn render_size(&self, _controller: &AnyObject, size: CMVideoDimensions) {
            if let Some(p) = find(self.ivars().player) {
                p.video.pip.window.set(Some((size.width, size.height)));
            }
        }

        #[unsafe(method(pictureInPictureController:skipByInterval:completionHandler:))]
        fn skip(&self, _controller: &AnyObject, _interval: CMTime, done: Block) {
            // Linear playback: the window offers no skipping.
            done.call();
        }

        #[unsafe(method(pictureInPictureControllerShouldProhibitBackgroundAudioPlayback:))]
        fn prohibit_background_audio(&self, _controller: &AnyObject) -> Bool {
            Bool::NO
        }
    }
);

impl PipDelegate {
    fn new(mtm: MainThreadMarker, player: u64) -> Retained<PipDelegate> {
        conform();
        let this = PipDelegate::alloc(mtm).set_ivars(DelegateIvars {
            player,
            paused: Cell::new(false),
            asked_range: Cell::new(false),
            said_paused: Cell::new(None),
        });
        // SAFETY: NSObject's initializer.
        unsafe { msg_send![super(this), init] }
    }
}

/// The delegate class declares AVKit's two protocols (AVKit may check).
fn conform() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let class = PipDelegate::class();
        for name in [
            c"AVPictureInPictureControllerDelegate",
            c"AVPictureInPictureSampleBufferPlaybackDelegate",
        ] {
            if let Some(protocol) = AnyProtocol::get(name) {
                // SAFETY: a registered class and a runtime protocol.
                unsafe {
                    objc2::ffi::class_addProtocol(std::ptr::from_ref(class).cast_mut(), protocol);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::picture_size;

    #[test]
    fn the_picture_takes_the_windows_size_and_the_videos_shape() {
        assert_eq!(picture_size(None, (0, 0)), (960, 540));
        assert_eq!(picture_size(None, (1920, 1080)), (960, 540));
        assert_eq!(picture_size(None, (720, 576)), (676, 540));
        assert_eq!(picture_size(Some((640, 360)), (1280, 720)), (640, 360));
        assert_eq!(picture_size(Some((4000, 3000)), (1280, 720)), (1920, 1080));
        assert_eq!(picture_size(Some((0, 0)), (1280, 720)), (960, 540));
    }
}
