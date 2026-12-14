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
    // The oldest request the main thread has not heard of yet, the oldest
    // main-thread redraw schedule waiting to paint, and the longest main-loop
    // dispatch wait since the last report (slot 0: primary, slot 1: popup).
    queued_at: AtomicI64,
    scheduled_at: AtomicI64,
    max_main_wait: [AtomicI64; 2],
}

impl FrameRequest {
    pub(super) fn new() -> Self {
        let from_env = std::env::var("IPTV_RS_PLAYBACK_STATS").as_deref() == Ok("1");
        let request = Self {
            from_env,
            mode: AtomicU64::new(0),
            requested_at: AtomicI64::new(0),
            queued_at: AtomicI64::new(0),
            scheduled_at: AtomicI64::new(0),
            max_main_wait: [AtomicI64::new(0), AtomicI64::new(0)],
        };
        request.set_enabled(false);
        request
    }

    pub(super) fn set_enabled(&self, setting: bool) {
        let enabled =
            (setting || self.from_env) && log::log_enabled!(target: LOG_TARGET, log::Level::Info);
        self.switch(enabled);
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn force_enabled(&self, enabled: bool) {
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
        self.scheduled_at.store(0, Ordering::SeqCst);
        for wait in &self.max_main_wait {
            wait.store(0, Ordering::Relaxed);
        }
    }

    pub(super) fn mode(&self) -> u64 {
        self.mode.load(Ordering::Acquire)
    }

    pub(super) fn pending_since(&self) -> i64 {
        self.requested_at.load(Ordering::Relaxed)
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(super) fn scheduled_since(&self) -> i64 {
        self.scheduled_at.load(Ordering::Relaxed)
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

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(super) fn consume_scheduled(&self, scheduled_since: i64) {
        if scheduled_since > 0 {
            let _ = self.scheduled_at.compare_exchange(
                scheduled_since,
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
        if self.queued_at.load(Ordering::Relaxed) == 0 {
            return;
        }
        self.reached_main_at(now_us());
    }

    fn reached_main_at(&self, now: i64) {
        let queued = self.queued_at.swap(0, Ordering::AcqRel);
        if queued > 0 {
            let wait = (now - queued).max(1);
            for slot in &self.max_main_wait {
                slot.fetch_max(wait, Ordering::Relaxed);
            }
            // Record the redraw schedule only while a request is still pending;
            // an unrelated paint may already have consumed the frame.
            let pending = self.requested_at.load(Ordering::Acquire);
            if pending > 0 && pending <= now {
                let _ = self.scheduled_at.compare_exchange(
                    0,
                    now,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
            }
        }
    }

    /// The longest wait for the main thread since the last call.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(super) fn take_main_wait(&self) -> Option<i64> {
        self.take_main_wait_for(false)
    }

    /// The longest wait for the main thread since the last call for the
    /// primary (`popup == false`) or picture-in-picture (`popup == true`)
    /// surface, so two mapped surfaces sharing a player do not steal waits
    /// from each other.
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub(super) fn take_main_wait_for(&self, popup: bool) -> Option<i64> {
        let slot = &self.max_main_wait[usize::from(popup)];
        Some(slot.swap(0, Ordering::Relaxed)).filter(|wait| *wait > 0)
    }
}

/// Timing breakdown captured around one fresh draw on the UI thread.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DrawSample {
    pub requested_at: i64,
    pub scheduled_at: i64,
    pub mpv_render_us: Option<i64>,
    pub blit_us: Option<i64>,
}

/// Linux GTK per-stage timing breakdown, separating draw scheduling, mpv
/// render/blit work, post-draw GTK commit, presentation wait, and non-blocking
/// GPU fence backlog.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub(super) struct StageBreakdown {
    max_queue_to_draw_us: Option<i64>,
    max_mpv_render_us: Option<i64>,
    max_blit_us: Option<i64>,
    in_flight_paint: Option<(i64, i64)>,
    max_post_draw_us: Option<i64>,
    max_commit_to_present_us: Option<i64>,
    gpu_sync_observed: bool,
    gpu_busy_draws: u32,
    max_gpu_pending_fences: u32,
}

#[cfg(target_os = "linux")]
impl StageBreakdown {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn drew(
        &mut self,
        baseline_established: bool,
        start: i64,
        end: i64,
        frame_counter: Option<i64>,
        sample: &DrawSample,
    ) {
        if baseline_established
            && sample.scheduled_at > 0
            && sample.scheduled_at <= start
            && (sample.requested_at == 0 || sample.scheduled_at >= sample.requested_at)
        {
            self.max_queue_to_draw_us = self
                .max_queue_to_draw_us
                .max(Some(start - sample.scheduled_at));
        }
        if let Some(us) = sample.mpv_render_us.filter(|us| *us >= 0) {
            self.max_mpv_render_us = self.max_mpv_render_us.max(Some(us));
        }
        if let Some(us) = sample.blit_us.filter(|us| *us >= 0) {
            self.max_blit_us = self.max_blit_us.max(Some(us));
        }
        self.in_flight_paint = frame_counter.map(|counter| (counter, end));
    }

    /// Records the end of GTK's paint/commit phase for `frame_counter`.
    /// Returns the timestamp when it matched the in-flight fresh draw.
    pub(super) fn after_paint(&mut self, frame_counter: i64, now: i64) -> Option<i64> {
        let (in_flight, draw_end) = self.in_flight_paint?;
        if in_flight != frame_counter {
            return None;
        }
        self.in_flight_paint = None;
        if now >= draw_end {
            self.max_post_draw_us = self.max_post_draw_us.max(Some(now - draw_end));
        }
        Some(now)
    }

    pub(super) fn presented(&mut self, commit_at: Option<i64>, presented_at: i64) {
        if let Some(commit) = commit_at
            && commit > 0
            && presented_at >= commit
        {
            self.max_commit_to_present_us = self
                .max_commit_to_present_us
                .max(Some(presented_at - commit));
        }
    }

    pub(super) fn observed_gpu_pending(&mut self, pending_fences: u32) {
        self.gpu_sync_observed = true;
        if pending_fences > 0 {
            self.gpu_busy_draws = self.gpu_busy_draws.saturating_add(1);
            self.max_gpu_pending_fences = self.max_gpu_pending_fences.max(pending_fences);
        }
    }

    pub(super) fn write_to_record(&mut self, record: &mut Value, main_wait: Option<i64>) {
        record["max_request_to_ui_us"] = json!(main_wait);
        record["max_queue_to_draw_us"] = json!(self.max_queue_to_draw_us.take());
        record["max_mpv_render_us"] = json!(self.max_mpv_render_us.take());
        record["max_blit_us"] = json!(self.max_blit_us.take());
        record["max_post_draw_us"] = json!(self.max_post_draw_us.take());
        record["max_commit_to_present_us"] = json!(self.max_commit_to_present_us.take());
        record["gpu_busy_draws"] = json!(self.gpu_sync_observed.then_some(self.gpu_busy_draws));
        record["max_gpu_pending_fences"] = json!(
            self.gpu_sync_observed
                .then_some(self.max_gpu_pending_fences)
        );
        self.gpu_sync_observed = false;
        self.gpu_busy_draws = 0;
        self.max_gpu_pending_fences = 0;
    }
}

/// Bounded queue of non-blocking GPU sync handles (e.g. OpenGL `GLsync`).
#[cfg(target_os = "linux")]
pub(super) const MAX_PENDING_FENCES: usize = 8;

#[cfg(target_os = "linux")]
pub(super) struct FenceQueue<T> {
    pending: std::collections::VecDeque<T>,
}

#[cfg(target_os = "linux")]
impl<T> Default for FenceQueue<T> {
    fn default() -> Self {
        Self {
            pending: std::collections::VecDeque::new(),
        }
    }
}

/// Result of a non-blocking GPU sync status query.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SyncPoll {
    Signaled,
    Unsignaled,
    Invalid,
}

#[cfg(target_os = "linux")]
impl<T> FenceQueue<T> {
    pub(super) fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Deletes signaled fences without blocking and returns how many remain
    /// unsignaled on the GPU, or `None` if a status query failed (deleting all
    /// queued fences so broken queries are not reported as busy).
    pub(super) fn poll_and_prune(
        &mut self,
        poll: impl Fn(&T) -> SyncPoll,
        delete: impl Fn(T),
    ) -> Option<u32> {
        let mut remaining = std::collections::VecDeque::with_capacity(self.pending.len());
        while let Some(fence) = self.pending.pop_front() {
            match poll(&fence) {
                SyncPoll::Signaled => delete(fence),
                SyncPoll::Unsignaled => remaining.push_back(fence),
                SyncPoll::Invalid => {
                    delete(fence);
                    while let Some(other) = remaining.pop_front() {
                        delete(other);
                    }
                    while let Some(other) = self.pending.pop_front() {
                        delete(other);
                    }
                    return None;
                }
            }
        }
        self.pending = remaining;
        Some(u32::try_from(self.pending.len()).unwrap_or(u32::MAX))
    }

    /// Appends a new fence, evicting and deleting the oldest if at capacity.
    pub(super) fn push(&mut self, fence: T, delete: impl Fn(T)) {
        if self.pending.len() >= MAX_PENDING_FENCES
            && let Some(oldest) = self.pending.pop_front()
        {
            delete(oldest);
        }
        self.pending.push_back(fence);
    }

    pub(super) fn clear_with(&mut self, delete: impl Fn(T)) {
        while let Some(fence) = self.pending.pop_front() {
            delete(fence);
        }
    }

    pub(super) fn forget_all(&mut self) {
        self.pending.clear();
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

    #[cfg(target_os = "linux")]
    #[test]
    fn frame_request_separates_main_loop_dispatch_from_draw_scheduling() {
        let request = FrameRequest::new();
        request.switch(true);
        let mode = request.mode();
        request.note(mode, 1_000);
        assert_eq!(request.pending_since(), 1_000);
        assert_eq!(request.scheduled_since(), 0);

        request.reached_main_at(1_400);
        assert_eq!(request.scheduled_since(), 1_400);
        assert_eq!(request.take_main_wait(), Some(400));

        // A second wakeup before the surface draws keeps the oldest request
        // and oldest schedule, while tracking the longer main-loop dispatch.
        request.note(mode, 2_000);
        request.reached_main_at(2_900);
        assert_eq!(request.pending_since(), 1_000);
        assert_eq!(request.scheduled_since(), 1_400);
        assert_eq!(request.take_main_wait(), Some(900));

        request.consume(1_000);
        request.consume_scheduled(1_400);
        assert_eq!(request.pending_since(), 0);
        assert_eq!(request.scheduled_since(), 0);

        // Reset discards both pending request and pending schedule.
        request.note(mode, 3_000);
        request.reached_main_at(3_100);
        assert_eq!(request.scheduled_since(), 3_100);
        request.reset();
        assert_eq!(request.pending_since(), 0);
        assert_eq!(request.scheduled_since(), 0);
        assert_eq!(request.take_main_wait(), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unrelated_draw_before_reached_main_does_not_leave_stale_schedule() {
        let request = FrameRequest::new();
        request.switch(true);
        let mode = request.mode();

        request.note(mode, 10_000);
        // An unrelated paint consumes the frame before the queued idle runs.
        request.consume(10_000);
        assert_eq!(request.pending_since(), 0);

        request.reached_main_at(10_500);
        assert_eq!(request.take_main_wait(), Some(500));
        assert_eq!(
            request.scheduled_since(),
            0,
            "consumed frame must not leave a stale schedule timestamp"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stage_breakdown_separates_dispatch_schedule_render_commit_present_and_gpu_backlog() {
        let mut trace = Trace::default();
        let mut stages = StageBreakdown::default();
        trace.follow((1, Some(4)));

        // Baseline draw: queue-to-draw is excluded, per-draw timings count.
        let baseline = DrawSample {
            requested_at: 100,
            scheduled_at: 200,
            mpv_render_us: Some(900),
            blit_us: Some(300),
        };
        trace.drew(1_000, 2_500, baseline.requested_at, [682, 384]);
        stages.drew(false, 1_000, 2_500, Some(10), &baseline);
        assert_eq!(stages.after_paint(10, 3_500), Some(3_500));
        stages.observed_gpu_pending(0);

        // Steady draw: main loop 2 ms, GTK scheduling 13 ms, draw 3 ms
        // (2.1 ms mpv render + 0.7 ms blit), post-draw commit 3.5 ms,
        // commit-to-present 12.5 ms, 2 prior fences still pending on GPU.
        let sample = DrawSample {
            requested_at: 100_000,
            scheduled_at: 102_000,
            mpv_render_us: Some(2_100),
            blit_us: Some(700),
        };
        trace.drew(115_000, 118_000, sample.requested_at, [682, 384]);
        stages.drew(true, 115_000, 118_000, Some(11), &sample);
        let commit = stages.after_paint(11, 121_500);
        assert_eq!(commit, Some(121_500));
        trace.presented(115_000, 134_000, 16_667);
        stages.presented(commit, 134_000);
        stages.observed_gpu_pending(2);

        let mut record = report(&mut trace, 150_000, 0).expect("report after draws");
        stages.write_to_record(&mut record, Some(2_000));

        assert_eq!(record["max_request_to_ui_us"], 2_000);
        assert_eq!(record["max_queue_to_draw_us"], 13_000);
        assert_eq!(record["max_request_to_draw_us"], 15_000);
        assert_eq!(record["max_mpv_render_us"], 2_100);
        assert_eq!(record["max_blit_us"], 700);
        assert_eq!(record["max_post_draw_us"], 3_500);
        assert_eq!(record["max_commit_to_present_us"], 12_500);
        assert_eq!(record["gpu_busy_draws"], 1);
        assert_eq!(record["max_gpu_pending_fences"], 2);

        // Next stalled window with zero draws clears all stage maxima to null.
        let mut stalled = report(&mut trace, 1_150_000, 200_000).expect("stalled report");
        stages.write_to_record(&mut stalled, None);
        for field in [
            "max_request_to_ui_us",
            "max_queue_to_draw_us",
            "max_mpv_render_us",
            "max_blit_us",
            "max_post_draw_us",
            "max_commit_to_present_us",
            "gpu_busy_draws",
            "max_gpu_pending_fences",
        ] {
            assert!(
                stalled[field].is_null(),
                "stalled window should report null for {field}, got {}",
                stalled[field]
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stage_breakdown_guards_mismatched_counters_and_out_of_order_timestamps() {
        let mut stages = StageBreakdown::default();
        let bad_sample = DrawSample {
            requested_at: 5_000,
            scheduled_at: 4_000, // older than request: ignored
            mpv_render_us: Some(-10),
            blit_us: None,
        };
        stages.drew(true, 10_000, 12_000, Some(42), &bad_sample);

        // Mismatched frame counter does not consume in-flight frame 42.
        assert_eq!(stages.after_paint(99, 13_000), None);
        // Timestamp before draw_end matches and clears in-flight, without recording negative post_draw.
        assert_eq!(stages.after_paint(42, 11_000), Some(11_000));
        // Presentation earlier than commit is ignored.
        stages.presented(Some(11_000), 10_500);
        stages.presented(None, 20_000);

        let mut record = json!({});
        stages.write_to_record(&mut record, None);
        for field in [
            "max_queue_to_draw_us",
            "max_mpv_render_us",
            "max_blit_us",
            "max_post_draw_us",
            "max_commit_to_present_us",
        ] {
            assert!(record[field].is_null(), "expected null for {field}");
        }

        // Reset discards in-flight paint state.
        stages.drew(true, 20_000, 21_000, Some(43), &DrawSample::default());
        stages.reset();
        assert_eq!(stages.after_paint(43, 22_000), None);

        // A draw with no frame counter clears prior in-flight state.
        stages.drew(true, 30_000, 31_000, Some(44), &DrawSample::default());
        stages.drew(true, 35_000, 36_000, None, &DrawSample::default());
        assert_eq!(stages.after_paint(44, 37_000), None);

        // Zero-busy GL sync window reports explicit 0s (distinct from null).
        stages.observed_gpu_pending(0);
        let mut zero_busy = json!({});
        stages.write_to_record(&mut zero_busy, None);
        assert_eq!(zero_busy["gpu_busy_draws"], 0);
        assert_eq!(zero_busy["max_gpu_pending_fences"], 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn main_and_popup_surfaces_track_main_loop_wait_independently() {
        let request = FrameRequest::new();
        request.switch(true);
        let mode = request.mode();

        request.note(mode, 1_000);
        request.reached_main_at(1_600);
        // Opening PiP and draining its baseline does not clobber the main surface.
        assert_eq!(request.take_main_wait_for(true), Some(600));
        assert_eq!(request.take_main_wait_for(false), Some(600));
        assert_eq!(request.take_main_wait_for(false), None);
        assert_eq!(request.take_main_wait_for(true), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fence_queue_prunes_signaled_bounds_depth_handles_invalid_and_clears() {
        let mut queue = FenceQueue::default();
        assert!(queue.is_empty());
        let deleted = std::cell::RefCell::new(Vec::new());
        let delete = |id: u32| deleted.borrow_mut().push(id);

        for id in 1..=3 {
            queue.push(id, delete);
        }
        assert!(!queue.is_empty());
        let remaining = queue.poll_and_prune(
            |id| {
                if *id == 2 {
                    SyncPoll::Unsignaled
                } else {
                    SyncPoll::Signaled
                }
            },
            delete,
        );
        assert_eq!(remaining, Some(1));
        assert_eq!(*deleted.borrow(), vec![1, 3]);

        // Pushing past capacity evicts oldest fences and deletes them.
        deleted.borrow_mut().clear();
        for id in 10..(10 + MAX_PENDING_FENCES as u32 + 2) {
            queue.push(id, delete);
        }
        assert_eq!(deleted.borrow().len(), 3);
        assert_eq!(deleted.borrow()[0], 2);

        // An invalid status query deletes all queued fences and returns None.
        deleted.borrow_mut().clear();
        assert_eq!(queue.poll_and_prune(|_| SyncPoll::Invalid, delete), None);
        assert_eq!(deleted.borrow().len(), MAX_PENDING_FENCES);
        assert!(queue.is_empty());

        // Without any successful poll (e.g. baseline empty queue followed by
        // invalid query), StageBreakdown reports null rather than 0.
        let mut stages = StageBreakdown::default();
        let mut unmeasured = json!({});
        stages.write_to_record(&mut unmeasured, None);
        assert!(unmeasured["gpu_busy_draws"].is_null());
        assert!(unmeasured["max_gpu_pending_fences"].is_null());

        // clear_with deletes all remaining handles; forget_all drops without deleting.
        deleted.borrow_mut().clear();
        queue.push(50, delete);
        queue.push(51, delete);
        queue.clear_with(delete);
        assert_eq!(*deleted.borrow(), vec![50, 51]);
        assert!(queue.is_empty());

        deleted.borrow_mut().clear();
        queue.push(99, delete);
        queue.forget_all();
        assert!(deleted.borrow().is_empty());
        assert!(queue.is_empty());

        // Invalid after an earlier unsignaled fence deletes both remaining and queued fences.
        deleted.borrow_mut().clear();
        queue.push(101, delete);
        queue.push(102, delete);
        queue.push(103, delete);
        assert_eq!(
            queue.poll_and_prune(
                |id| if *id == 101 {
                    SyncPoll::Unsignaled
                } else {
                    SyncPoll::Invalid
                },
                delete,
            ),
            None
        );
        assert_eq!(*deleted.borrow(), vec![102, 101, 103]);
        assert!(queue.is_empty());
    }

    #[test]
    fn current_gpu_log_and_request_consumption_cover_edge_paths() {
        unsafe extern "system" fn null_renderer(_: u32) -> *const std::ffi::c_char {
            std::ptr::null()
        }
        unsafe extern "system" fn software_renderer(_: u32) -> *const std::ffi::c_char {
            c"Mesa llvmpipe (LLVM 19)".as_ptr()
        }

        assert_eq!(current_gpu(std::ptr::null()), "unknown");
        assert_eq!(
            current_gpu(null_renderer as *const std::ffi::c_void),
            "unknown"
        );
        assert_eq!(
            current_gpu(software_renderer as *const std::ffi::c_void),
            "software"
        );

        let request = FrameRequest::new();
        request.consume(0);
        request.consume_scheduled(0);
        request.set_enabled(true);
        request.note(request.mode(), 1_000);
        request.reached_main_at(1_500);
        let pending = request.pending_since();
        let scheduled = request.scheduled_since();
        assert_eq!(pending, 1_000);
        assert_eq!(scheduled, 1_500);
        request.consume(pending);
        request.consume_scheduled(scheduled);
        assert_eq!(request.pending_since(), 0);
        assert_eq!(request.scheduled_since(), 0);
        // Reaching main when nothing is queued is a no-op.
        request.reached_main_at(2_000);

        let mut trace = Trace::default();
        assert!(trace.follow((1, Some(1))));
        trace.drew(1_000, 1_200, 900, [1920, 1080]);
        trace.drew(17_667, 17_900, 17_000, [1920, 1080]);
        trace.presented(1_000, 10_000, 16_667);
        trace.presented(17_667, 26_667, 16_667);
        // Out-of-order / duplicate presentation timestamp still increments count.
        trace.presented(17_667, 26_667, 16_667);
        let record = report(&mut trace, 30_000, 29_000).expect("timing record");
        assert_eq!(record["presentation_gap_refreshes"]["1"], 1);
        assert_eq!(record["presentations_reported"], 3);
        log(&record);
    }
}
