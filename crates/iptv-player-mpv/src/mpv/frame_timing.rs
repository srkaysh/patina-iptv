//! Opt-in draw and presentation measurements shared by the native video
//! surfaces. A platform supplies its surface details and any presentation
//! feedback ([`super::gtk_diagnostics`], [`super::win_diagnostics`]).

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use serde_json::{Value, json};

use super::Inner;

const LOG_TARGET: &str = "iptv_player_mpv::frame_timing";

/// Microseconds on a monotonic clock, always positive: zero means "none"
/// in the atomics below. Linux uses the clock of GTK's presentation times.
#[cfg(target_os = "linux")]
pub(super) fn now_us() -> i64 {
    nsh_platform_linux::gtk4::glib::monotonic_time()
}

#[cfg(not(target_os = "linux"))]
pub(super) fn now_us() -> i64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let elapsed = START.get_or_init(std::time::Instant::now).elapsed();
    i64::try_from(elapsed.as_micros()).unwrap_or(i64::MAX - 1) + 1
}

/// mpv calls from its render thread. Keep the oldest request until the
/// surface draws.
pub(super) struct FrameRequest {
    from_env: bool,
    // Bit 0 is the setting. The remaining bits identify each enable/disable cycle.
    mode: AtomicU64,
    requested_at: AtomicI64,
    // The oldest request the main thread has not heard of yet, and the
    // longest such wait since the last report.
    queued_at: AtomicI64,
    max_main_wait: AtomicI64,
}

impl FrameRequest {
    pub(super) fn new() -> Self {
        let from_env = std::env::var("IPTV_RS_PLAYBACK_STATS").as_deref() == Ok("1");
        let request = Self {
            from_env,
            mode: AtomicU64::new(0),
            requested_at: AtomicI64::new(0),
            queued_at: AtomicI64::new(0),
            max_main_wait: AtomicI64::new(0),
        };
        request.set_enabled(false);
        request
    }

    pub(super) fn set_enabled(&self, setting: bool) {
        let enabled =
            (setting || self.from_env) && log::log_enabled!(target: LOG_TARGET, log::Level::Info);
        self.switch(enabled);
    }

    fn switch(&self, enabled: bool) {
        let mode = self.mode.load(Ordering::Relaxed);
        if (mode & 1 != 0) != enabled {
            self.mode.store(mode.wrapping_add(1), Ordering::SeqCst);
            self.clear();
        }
    }

    /// Discard timing across a pause or rebuffer, including transitions
    /// shorter than a paint or the report interval.
    pub(super) fn reset(&self) {
        self.mode.fetch_add(2, Ordering::SeqCst);
        self.clear();
    }

    /// Runs after the mode changed: a request noted across the change is
    /// either cleared here or taken back by [`Self::note`].
    fn clear(&self) {
        self.requested_at.store(0, Ordering::SeqCst);
        self.queued_at.store(0, Ordering::SeqCst);
        self.max_main_wait.store(0, Ordering::Relaxed);
    }

    pub(super) fn mode(&self) -> u64 {
        self.mode.load(Ordering::Acquire)
    }

    pub(super) fn pending_since(&self) -> i64 {
        self.requested_at.load(Ordering::Relaxed)
    }

    pub(super) fn consume(&self, pending_since: i64) {
        if pending_since > 0 {
            let _ = self.requested_at.compare_exchange(
                pending_since,
                0,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
    }

    /// mpv has an update (its render thread).
    pub(super) fn notify(&self) {
        let mode = self.mode();
        if mode & 1 != 0 {
            self.note(mode, now_us());
        }
    }

    /// Notes a request made at `now` in the cycle `mode`.
    fn note(&self, mode: u64, now: i64) {
        for at in [&self.requested_at, &self.queued_at] {
            let noted = at.compare_exchange(0, now, Ordering::SeqCst, Ordering::SeqCst);
            if noted.is_ok() && self.mode.load(Ordering::SeqCst) != mode {
                let _ = at.compare_exchange(now, 0, Ordering::SeqCst, Ordering::SeqCst);
            }
        }
    }

    /// The main thread heard of the update and asks its surface to draw.
    pub(super) fn reached_main(&self) {
        let queued = self.queued_at.swap(0, Ordering::Relaxed);
        if queued > 0 {
            self.max_main_wait
                .fetch_max((now_us() - queued).max(1), Ordering::Relaxed);
        }
    }

    /// The longest wait for the main thread since the last call.
    #[cfg_attr(not(windows), allow(dead_code))] // only Windows reports it
    pub(super) fn take_main_wait(&self) -> Option<i64> {
        Some(self.max_main_wait.swap(0, Ordering::Relaxed)).filter(|wait| *wait > 0)
    }
}

impl Inner {
    /// The diagnostics cycle and the entry whose cadence counts now: none
    /// while diagnostics are off or the stream is not simply playing.
    pub(super) fn timed_entry(&self) -> (u64, Option<i64>) {
        let mode = self.waker.frame_request.mode();
        if mode & 1 == 0 {
            return (mode, None);
        }
        let state = self.state.borrow();
        let steady = self.current(&state)
            && state.playing
            && !state.paused
            && !state.buffering
            && state.seek_id == state.diagnostics_seek_ack;
        (mode, state.entry.filter(|_| steady))
    }
}

/// What a platform knows about the surface when it reports.
#[derive(Default)]
pub(super) struct Surface {
    pub popup: bool,
    pub gpu: Option<&'static str>,
    pub scale: Option<f64>,
    pub refresh_millihz: Option<i64>,
}

/// Presentation feedback since the last report.
#[derive(Default)]
struct Presentations {
    count: u32,
    last: i64,
    last_interval_us: i64,
    /// How many refreshes each picture lasted, where the compositor
    /// reported a stable refresh interval and two presentation times.
    gap_refreshes: std::collections::BTreeMap<i64, u32>,
    max_from_draw_us: Option<i64>,
    max_gap_us: Option<i64>,
}

/// The fresh draws of one surface since its last report.
#[derive(Default)]
pub(super) struct Trace {
    mode: u64,
    entry: Option<i64>,
    window_start: i64,
    last_draw: Option<i64>,
    fresh: u32,
    framebuffer: [i32; 2],
    max_draw_gap_us: Option<i64>,
    max_wait_us: Option<i64>,
    max_draw_us: Option<i64>,
    presentations: Presentations,
}

impl Trace {
    /// Follows the player to `entry` ([`Inner::timed_entry`]). True when the
    /// timing baseline started again.
    pub(super) fn follow(&mut self, (mode, entry): (u64, Option<i64>)) -> bool {
        let changed = self.mode != mode || self.entry != entry;
        if changed {
            *self = Self {
                mode,
                entry,
                ..Self::default()
            };
        }
        changed
    }

    /// Starts the baseline again on the same entry (the surface was hidden).
    pub(super) fn restart(&mut self) {
        *self = Self {
            mode: self.mode,
            entry: self.entry,
            ..Self::default()
        };
    }

    pub(super) fn active(&self) -> bool {
        self.entry.is_some()
    }

    pub(super) fn has_drawn(&self) -> bool {
        self.last_draw.is_some()
    }

    /// Only fresh frames of the active entry count. Retained pictures and
    /// paints of the shutter do not say anything about playback cadence.
    pub(super) fn drew(&mut self, start: i64, end: i64, requested_at: i64, framebuffer: [i32; 2]) {
        if let Some(previous) = self.last_draw.replace(start) {
            self.max_draw_gap_us = self.max_draw_gap_us.max(Some(start - previous));
            if requested_at > 0 && requested_at <= start {
                self.max_wait_us = self.max_wait_us.max(Some(start - requested_at));
            }
        }
        self.max_draw_us = self.max_draw_us.max(Some(end - start));
        self.fresh += 1;
        self.framebuffer = framebuffer;
        if self.window_start == 0 {
            self.window_start = start;
        }
    }

    /// The gap between feedback samples no longer measures one picture.
    pub(super) fn break_cadence(&mut self) {
        self.presentations.last_interval_us = 0;
    }

    /// The frame drawn at `start` was shown at `presented`.
    #[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
    pub(super) fn presented(&mut self, start: i64, presented: i64, interval_us: i64) {
        if presented <= 0 || presented < start {
            self.break_cadence();
            return;
        }
        let seen = &mut self.presentations;
        if presented > seen.last {
            if seen.last > 0 {
                let gap = presented - seen.last;
                seen.max_gap_us = seen.max_gap_us.max(Some(gap));
                // Skip the transition between outputs or refresh rates.
                if interval_us > 0 && interval_us == seen.last_interval_us {
                    let refreshes = gap.saturating_add(interval_us / 2) / interval_us;
                    if refreshes > 0 {
                        *seen.gap_refreshes.entry(refreshes).or_default() += 1;
                    }
                }
            }
            seen.last = presented;
            seen.last_interval_us = interval_us;
        }
        seen.count += 1;
        seen.max_from_draw_us = seen.max_from_draw_us.max(Some(presented - start));
    }

    /// The record since the last one, or none before the first fresh draw.
    /// `pending_at`: the oldest request not drawn yet
    /// ([`FrameRequest::pending_since`]).
    pub(super) fn report(
        &mut self,
        now: i64,
        player: u64,
        pending_at: i64,
        surface: &Surface,
    ) -> Option<Value> {
        let (entry, last_draw) = (self.entry?, self.last_draw?);
        let record = json!({
            "player": player,
            "entry": entry,
            "popup": surface.popup,
            "window_us": now - self.window_start,
            "fresh_draws": self.fresh,
            "max_request_to_draw_us": self.max_wait_us,
            "max_draw_us": self.max_draw_us,
            "last_fresh_draw_age_us": now - last_draw,
            "pending_request_age_us": (pending_at > 0 && pending_at <= now).then_some(now - pending_at),
            "max_fresh_draw_gap_us": self.max_draw_gap_us,
            "presentations_reported": self.presentations.count,
            "max_draw_to_present_us": self.presentations.max_from_draw_us,
            "max_presentation_gap_us": self.presentations.max_gap_us,
            "presentation_gap_refreshes": (!self.presentations.gap_refreshes.is_empty())
                .then_some(&self.presentations.gap_refreshes),
            "render_gpu": surface.gpu,
            "surface_scale": surface.scale,
            "refresh_millihz": surface.refresh_millihz,
            "framebuffer_px": self.framebuffer,
        });
        self.window_start = now;
        self.fresh = 0;
        self.max_wait_us = None;
        self.max_draw_us = None;
        self.max_draw_gap_us = None;
        self.presentations = Presentations {
            last: self.presentations.last,
            last_interval_us: self.presentations.last_interval_us,
            ..Presentations::default()
        };
        Some(record)
    }
}

pub(super) fn log(record: &Value) {
    log::info!(target: LOG_TARGET, "{record}");
}

/// A fixed label for a GL renderer rather than a free-form driver string.
pub(super) fn gpu_label(renderer: &str) -> &'static str {
    let renderer = renderer.to_ascii_lowercase();
    for (needle, gpu) in [
        ("llvmpipe", "software"),
        ("softpipe", "software"),
        ("swiftshader", "software"),
        ("microsoft basic render", "software"),
        ("nvidia", "nvidia"),
        ("nouveau", "nvidia"),
        ("intel", "intel"),
        ("radeon", "amd"),
        ("amd", "amd"),
        ("apple", "apple"),
    ] {
        if renderer.contains(needle) {
            return gpu;
        }
    }
    "unknown"
}

/// The label of the GL context current on this thread; `address` is the
/// platform's `glGetString`.
pub(super) fn current_gpu(address: *const std::ffi::c_void) -> &'static str {
    if address.is_null() {
        return "unknown";
    }
    // SAFETY: the caller's GL context is current. The resolved address has the
    // GL signature and its non-null result is NUL-terminated.
    unsafe {
        let get: unsafe extern "system" fn(u32) -> *const std::ffi::c_char =
            std::mem::transmute(address);
        let name = get(0x1F01); // GL_RENDERER
        if name.is_null() {
            return "unknown";
        }
        gpu_label(&std::ffi::CStr::from_ptr(name).to_string_lossy())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(trace: &mut Trace, now: i64, pending_at: i64) -> Option<Value> {
        trace.report(now, 4, pending_at, &Surface::default())
    }

    #[test]
    fn a_report_covers_the_draws_since_the_last_one() {
        let mut trace = Trace::default();
        assert!(trace.follow((1, Some(7))));
        assert_eq!(report(&mut trace, 500, 0), None, "nothing drawn yet");
        // The first draw is the baseline: its request predates the window.
        trace.drew(1_000, 1_200, 10, [1920, 1080]);
        trace.drew(17_000, 17_900, 15_000, [1920, 1080]);
        trace.drew(50_000, 50_100, 49_000, [1920, 1080]);
        let first = report(&mut trace, 60_000, 0).unwrap();
        assert_eq!((&first["player"], &first["entry"]), (&json!(4), &json!(7)));
        assert_eq!(first["fresh_draws"], 3);
        assert_eq!(first["window_us"], 59_000);
        assert_eq!(first["max_request_to_draw_us"], 2_000);
        assert_eq!(first["max_draw_us"], 900);
        assert_eq!(first["max_fresh_draw_gap_us"], 33_000);
        assert_eq!(first["framebuffer_px"], json!([1920, 1080]));

        // A stall still reports, with how long the surface has waited.
        let stalled = report(&mut trace, 1_060_000, 70_000).unwrap();
        assert_eq!(stalled["fresh_draws"], 0);
        assert_eq!(stalled["window_us"], 1_000_000);
        assert_eq!(stalled["last_fresh_draw_age_us"], 1_010_000);
        assert_eq!(stalled["pending_request_age_us"], 990_000);
        assert!(stalled["max_draw_us"].is_null());
        assert!(stalled["max_fresh_draw_gap_us"].is_null());
    }

    #[test]
    fn an_interruption_starts_a_new_baseline() {
        let mut trace = Trace::default();
        trace.follow((1, Some(7)));
        trace.drew(1_000, 1_100, 900, [10, 10]);
        assert!(!trace.follow((1, Some(7))));
        assert!(trace.has_drawn());
        for next in [(3, Some(7)), (3, Some(8)), (3, None)] {
            assert!(trace.follow(next));
            assert!(!trace.has_drawn());
            assert_eq!(report(&mut trace, 2_000, 0), None);
            trace.drew(1_500, 1_600, 1_400, [10, 10]);
        }
        assert!(!trace.active());
        trace.follow((3, Some(8)));
        trace.drew(5_000_000, 5_000_100, 0, [10, 10]);
        trace.restart();
        assert!(trace.active() && !trace.has_drawn());
    }

    #[test]
    fn presentation_gaps_continue_across_reports() {
        let mut trace = Trace::default();
        trace.follow((1, Some(7)));
        trace.drew(1_000, 1_100, 0, [10, 10]);
        let none = report(&mut trace, 2_000, 0).unwrap();
        assert_eq!(none["presentations_reported"], 0);
        assert!(none["max_draw_to_present_us"].is_null());
        trace.presented(1_000, 900, 16_667); // before its draw: not this frame's
        trace.presented(1_000, 9_000, 16_667);
        let first = report(&mut trace, 10_000, 0).unwrap();
        assert_eq!(first["presentations_reported"], 1);
        assert_eq!(first["max_draw_to_present_us"], 8_000);
        assert!(first["max_presentation_gap_us"].is_null());
        trace.presented(20_000, 26_000, 16_667);
        let second = report(&mut trace, 30_000, 0).unwrap();
        assert_eq!(second["max_presentation_gap_us"], 17_000);
        assert_eq!(second["presentation_gap_refreshes"], json!({"1": 1}));
    }

    #[test]
    fn missing_feedback_does_not_create_a_long_hold() {
        let mut trace = Trace::default();
        trace.follow((1, Some(7)));
        trace.drew(1_000, 1_100, 0, [10, 10]);
        for time in [10_000, 0, 76_668, 110_002] {
            trace.presented(1_000, time, 16_667);
        }
        let first = report(&mut trace, 115_000, 0).unwrap();
        assert_eq!(first["presentation_gap_refreshes"], json!({"2": 1}));
    }

    #[test]
    fn presentation_intervals_distinguish_even_and_uneven_25_fps() {
        let mut trace = Trace::default();
        trace.follow((1, Some(7)));
        trace.drew(1_000, 1_100, 0, [10, 10]);
        for time in [10_000, 43_333, 93_333, 126_666, 176_666, 210_000] {
            trace.presented(1_000, time, 16_667);
        }
        let first = report(&mut trace, 215_000, 0).unwrap();
        assert_eq!(first["presentation_gap_refreshes"], json!({"2": 3, "3": 2}));

        for time in [250_000, 290_000, 330_000, 370_000, 410_000] {
            trace.presented(1_000, time, 20_000);
        }
        let second = report(&mut trace, 415_000, 0).unwrap();
        assert_eq!(second["presentation_gap_refreshes"], json!({"2": 4}));
        trace.presented(1_000, 450_000, 0);
        assert!(report(&mut trace, 455_000, 0).unwrap()["presentation_gap_refreshes"].is_null());
    }

    #[test]
    fn a_request_keeps_its_oldest_time_until_it_is_drawn() {
        let request = FrameRequest::new();
        request.switch(false);
        request.notify();
        assert_eq!(request.pending_since(), 0, "off: nothing is timed");
        request.switch(true);
        request.notify();
        let first = request.pending_since();
        assert!(first > 0);
        request.reached_main();
        assert!(request.take_main_wait().is_some());
        assert_eq!(request.take_main_wait(), None);
        std::thread::sleep(std::time::Duration::from_millis(1));
        request.notify();
        assert_eq!(request.pending_since(), first);
        request.consume(first);
        assert_eq!(request.pending_since(), 0);
        request.notify();
        let mode = request.mode();
        request.reset();
        assert_eq!(request.pending_since(), 0);
        assert_ne!(request.mode(), mode);
        assert_eq!(request.mode() & 1, 1, "still on");
        // mpv's thread read the mode and the time just before the reset.
        request.note(mode, now_us());
        assert_eq!(request.pending_since(), 0);
        request.reached_main();
        assert_eq!(request.take_main_wait(), None);
    }

    #[test]
    fn renderer_names_become_fixed_labels() {
        for (name, label) in [
            ("ANGLE (NVIDIA, Synthetic GPU Direct3D11 vs_5_0)", "nvidia"),
            ("ANGLE (Intel, Synthetic Graphics Direct3D11)", "intel"),
            (
                "ANGLE (Microsoft, Microsoft Basic Render Driver)",
                "software",
            ),
            ("llvmpipe (LLVM 1, 256 bits)", "software"),
            ("something else", "unknown"),
        ] {
            assert_eq!(gpu_label(name), label);
        }
    }
}
