//! GTK's side of the frame timing ([`super::frame_timing`]): one video
//! surface's draws, stage breakdown, non-blocking GPU sync observation, and
//! compositor presentation feedback.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::rc::Rc;
use std::time::Duration;

use nsh_platform_linux::gtk4::{self as gtk, gdk, glib, prelude::*};

use super::Inner;
use super::frame_timing::{
    self, DrawSample, FenceQueue, StageBreakdown, Surface, SyncPoll, now_us,
};

const MAX_PENDING: usize = 120;

const GL_SYNC_GPU_COMMANDS_COMPLETE: u32 = 0x9117;
const GL_SYNC_STATUS: u32 = 0x9114;
const GL_UNSIGNALED: i32 = 0x9118;
const GL_SIGNALED: i32 = 0x9119;

type GlFenceSync = unsafe extern "C" fn(u32, u32) -> *mut c_void;
type GlGetSynciv = unsafe extern "C" fn(*mut c_void, u32, i32, *mut i32, *mut i32);
type GlDeleteSync = unsafe extern "C" fn(*mut c_void);

#[derive(Clone, Copy)]
struct GlSyncFns {
    fence_sync: GlFenceSync,
    get_synciv: GlGetSynciv,
    delete_sync: GlDeleteSync,
}

impl GlSyncFns {
    fn load() -> Option<Self> {
        let resolve = |name: &std::ffi::CStr| {
            let ptr = super::gl::address(name);
            (!ptr.is_null()).then_some(ptr)
        };
        let fence_sync = resolve(c"glFenceSync")?;
        let get_synciv = resolve(c"glGetSynciv")?;
        let delete_sync = resolve(c"glDeleteSync")?;
        // SAFETY: OpenGL 3.2+ / OpenGL ES 3.0+ documented sync signatures.
        unsafe {
            Some(Self {
                fence_sync: std::mem::transmute::<*mut c_void, GlFenceSync>(fence_sync),
                get_synciv: std::mem::transmute::<*mut c_void, GlGetSynciv>(get_synciv),
                delete_sync: std::mem::transmute::<*mut c_void, GlDeleteSync>(delete_sync),
            })
        }
    }

    fn status(self, sync: *mut c_void) -> SyncPoll {
        let mut status = 0;
        let mut length = 0;
        // SAFETY: the GL context is current and `sync` is a live GLsync handle.
        unsafe { (self.get_synciv)(sync, GL_SYNC_STATUS, 1, &mut length, &mut status) };
        if length != 1 {
            return SyncPoll::Invalid;
        }
        match status {
            GL_SIGNALED => SyncPoll::Signaled,
            GL_UNSIGNALED => SyncPoll::Unsignaled,
            _ => SyncPoll::Invalid,
        }
    }

    fn delete(self, sync: *mut c_void) {
        // SAFETY: the GL context is current and `sync` is deleted once.
        unsafe { (self.delete_sync)(sync) };
    }
}

/// Non-blocking OpenGL sync fences tracking whether prior draws' GPU work has
/// completed by the time the next draw begins. GL calls happen only while the
/// area's GL context is current.
#[derive(Default)]
struct GpuFences {
    fns: Option<Option<GlSyncFns>>,
    queue: FenceQueue<*mut c_void>,
    retire: bool,
}

impl GpuFences {
    fn has_pending(&self) -> bool {
        !self.queue.is_empty()
    }

    /// Polls pending fences from earlier draws without blocking. Returns `None`
    /// when there were no earlier fences to query (e.g. baseline draw), when GL
    /// sync is unavailable, or when a status query failed.
    fn poll(&mut self) -> Option<u32> {
        if self.retire {
            self.clear_current();
        }
        if self.queue.is_empty() {
            return None;
        }
        let fns = (*self.fns.get_or_insert_with(GlSyncFns::load))?;
        let Some(pending) = self
            .queue
            .poll_and_prune(|&sync| fns.status(sync), |sync| fns.delete(sync))
        else {
            // Query failed: disable GPU sync sampling for this context rather
            // than reporting broken fences as busy.
            self.fns = Some(None);
            return None;
        };
        Some(pending)
    }

    /// Inserts a non-blocking GL fence at the end of a fresh draw. Disables
    /// future sync sampling for this context if `glFenceSync` fails.
    fn record_end(&mut self) {
        let Some(fns) = *self.fns.get_or_insert_with(GlSyncFns::load) else {
            return;
        };
        // SAFETY: the GL context is current; creates an unsignaled sync object
        // without flushing or blocking.
        let sync = unsafe { (fns.fence_sync)(GL_SYNC_GPU_COMMANDS_COMPLETE, 0) };
        if sync.is_null() {
            self.clear_current();
            self.fns = Some(None);
            return;
        }
        self.queue.push(sync, |old| fns.delete(old));
    }

    fn retire_later(&mut self) {
        self.retire = true;
    }

    fn clear_current(&mut self) {
        if let Some(Some(fns)) = self.fns {
            self.queue.clear_with(|sync| fns.delete(sync));
        } else {
            self.queue.forget_all();
        }
        self.retire = false;
    }

    fn forget_context(&mut self) {
        self.queue.forget_all();
        self.fns = None;
        self.retire = false;
    }
}

#[derive(Default)]
struct ClockHook {
    clock: glib::WeakRef<gdk::FrameClock>,
    handler: Option<glib::SignalHandlerId>,
}

impl ClockHook {
    fn ensure(&mut self, clock: &gdk::FrameClock, trace: &Rc<RefCell<Trace>>) {
        if self.handler.is_some()
            && self
                .clock
                .upgrade()
                .is_some_and(|existing| existing == *clock)
        {
            return;
        }
        self.disconnect();
        let weak_trace = Rc::downgrade(trace);
        let id = clock.connect_after_paint(move |clock| {
            if let Some(trace) = weak_trace.upgrade()
                && let Ok(mut trace) = trace.try_borrow_mut()
            {
                trace.after_paint(clock.frame_counter());
            }
        });
        self.clock.set(Some(clock));
        self.handler = Some(id);
    }

    fn disconnect(&mut self) {
        if let Some(id) = self.handler.take() {
            if let Some(clock) = self.clock.upgrade() {
                clock.disconnect(id);
            }
            self.clock.set(None);
        }
    }
}

impl Drop for ClockHook {
    fn drop(&mut self) {
        self.disconnect();
    }
}

struct PendingFrame {
    timings: gdk::FrameTimings,
    draw_start: i64,
    draw_id: u64,
    after_paint_at: Option<i64>,
}

fn cleanup_gl_fences(area: &gtk::GLArea, fences: &mut GpuFences, forget: bool) {
    if fences.has_pending()
        && area.is_realized()
        && area.context().is_some()
        && area.error().is_none()
    {
        let previous = gdk::GLContext::current();
        area.make_current();
        if area.error().is_none() && gdk::GLContext::current() == area.context() {
            fences.clear_current();
        } else {
            fences.forget_context();
        }
        match previous {
            Some(ctx) if Some(&ctx) != area.context().as_ref() => ctx.make_current(),
            None => gdk::GLContext::clear_current(),
            Some(_) => {}
        }
    }
    if forget {
        fences.forget_context();
    }
}

pub(super) fn connect(
    area: &gtk::GLArea,
    popup: bool,
    player: impl Fn() -> Option<Rc<Inner>> + 'static,
) {
    let trace = Rc::new(RefCell::new(Trace::default()));
    let timer = Rc::new(RefCell::new(None::<glib::SourceId>));
    let player = Rc::new(player);
    let draw = trace.clone();
    let active_timer = timer.clone();
    area.connect_render(move |area, _| {
        if let Some(inner) = player() {
            let mut trace = draw.borrow_mut();
            trace.draw(&inner, area, popup, &draw);
            if trace.timing.has_drawn() && active_timer.borrow().is_none() {
                let area = area.downgrade();
                let draw = Rc::downgrade(&draw);
                let timer = Rc::downgrade(&active_timer);
                let player = player.clone();
                *active_timer.borrow_mut() =
                    Some(glib::timeout_add_local(Duration::from_secs(1), move || {
                        if let (Some(area), Some(draw), Some(player)) =
                            (area.upgrade(), draw.upgrade(), player())
                            && draw.borrow_mut().report(&player, &area, popup)
                        {
                            return glib::ControlFlow::Continue;
                        }
                        if let Some(timer) = timer.upgrade() {
                            timer.borrow_mut().take();
                        }
                        glib::ControlFlow::Break
                    }));
            }
        }
        glib::Propagation::Stop
    });
    let unmap_trace = trace.clone();
    let unmap_timer = timer.clone();
    area.connect_unmap(move |area| {
        if let Some(source) = unmap_timer.borrow_mut().take() {
            source.remove();
        }
        let mut trace = unmap_trace.borrow_mut();
        cleanup_gl_fences(area, &mut trace.fences, false);
        *trace = Trace::default();
    });
    area.connect_unrealize(move |area| {
        if let Some(source) = timer.borrow_mut().take() {
            source.remove();
        }
        let mut trace = trace.borrow_mut();
        cleanup_gl_fences(area, &mut trace.fences, true);
        *trace = Trace::default();
    });
}

#[derive(Default)]
struct Trace {
    timing: frame_timing::Trace,
    stages: StageBreakdown,
    renderer: Option<&'static str>,
    fences: GpuFences,
    clock_hook: ClockHook,
    /// Draws whose presentation GTK has not reported yet.
    pending: VecDeque<PendingFrame>,
    draw_id: u64,
    last_feedback: u64,
}

impl Trace {
    fn follow(&mut self, player: &Inner) -> bool {
        if self.timing.follow(player.timed_entry()) {
            self.pending.clear();
            self.stages.reset();
            self.fences.retire_later();
        }
        self.timing.active()
    }

    fn draw(
        &mut self,
        player: &Inner,
        area: &gtk::GLArea,
        popup: bool,
        trace_rc: &Rc<RefCell<Trace>>,
    ) {
        let integer_scale = area.scale_factor();
        let width = area.width() * integer_scale;
        let height = area.height() * integer_scale;
        if !self.follow(player) {
            if self.fences.has_pending() {
                self.fences.clear_current();
            }
            self.clock_hook.disconnect();
            player.draw(width, height);
            return;
        }
        let was_drawn = self.timing.has_drawn();
        if !was_drawn && self.fences.has_pending() {
            self.fences.clear_current();
        }
        let gpu_pending = self.fences.poll();
        let start = now_us();
        let mut sample = DrawSample::default();
        if !player.draw_timed(width, height, Some(&mut sample)) {
            return;
        }
        let end = now_us();
        if !was_drawn {
            // The baseline: waits while tuning or hidden are not this window's.
            player.waker.frame_request.take_main_wait_for(popup);
        }
        self.timing
            .drew(start, end, sample.requested_at, [width, height]);
        if let Some(pending_fences) = gpu_pending {
            self.stages.observed_gpu_pending(pending_fences);
        }
        self.fences.record_end();
        self.renderer
            .get_or_insert_with(|| frame_timing::current_gpu(super::gl::address(c"glGetString")));
        self.draw_id += 1;
        let timings = area.frame_clock().and_then(|clock| {
            self.clock_hook.ensure(&clock, trace_rc);
            clock.current_timings()
        });
        let frame_counter = timings.as_ref().map(gdk::FrameTimings::frame_counter);
        self.stages
            .drew(was_drawn, start, end, frame_counter, &sample);
        if let Some(timings) = timings
            && self
                .pending
                .back()
                .is_none_or(|previous| previous.timings.frame_counter() != timings.frame_counter())
        {
            if self.pending.len() == MAX_PENDING {
                self.collect();
            }
            if self.pending.len() == MAX_PENDING {
                self.pending.pop_front();
            }
            self.pending.push_back(PendingFrame {
                timings,
                draw_start: start,
                draw_id: self.draw_id,
                after_paint_at: None,
            });
        }
    }

    fn after_paint(&mut self, frame_counter: i64) {
        let Some(commit_at) = self.stages.after_paint(frame_counter, now_us()) else {
            return;
        };
        if let Some(frame) = self
            .pending
            .iter_mut()
            .rev()
            .find(|frame| frame.timings.frame_counter() == frame_counter)
        {
            frame.after_paint_at = Some(commit_at);
        }
    }

    /// Takes the presentation times GTK has by now.
    fn collect(&mut self) {
        let timing = &mut self.timing;
        let stages = &mut self.stages;
        self.pending.retain(|frame| {
            let complete = frame.timings.is_complete();
            if complete {
                // Missing, evicted or late feedback breaks continuity.
                if frame.draw_id != self.last_feedback + 1 {
                    timing.break_cadence();
                }
                self.last_feedback = frame.draw_id;
                let presented = frame.timings.presentation_time();
                timing.presented(
                    frame.draw_start,
                    presented,
                    frame.timings.refresh_interval(),
                );
                stages.presented(frame.after_paint_at, presented);
            }
            !complete
        });
    }

    fn report(&mut self, player: &Inner, area: &gtk::GLArea, popup: bool) -> bool {
        if !self.follow(player) {
            self.clock_hook.disconnect();
            self.fences.retire_later();
            return false;
        }
        let surface = area.native().and_then(|native| native.surface());
        let suspended = surface
            .as_ref()
            .and_then(|surface| surface.dynamic_cast_ref::<gdk::Toplevel>())
            .is_some_and(|window| {
                window
                    .state()
                    .intersects(gdk::ToplevelState::MINIMIZED | gdk::ToplevelState::SUSPENDED)
            });
        if !area.is_mapped() || area.width() <= 0 || area.height() <= 0 || suspended {
            self.timing.restart();
            self.stages.reset();
            self.pending.clear();
            self.clock_hook.disconnect();
            self.fences.retire_later();
            return false;
        }
        if !self.timing.has_drawn() {
            return false;
        }
        self.collect();
        let main_wait = player.waker.frame_request.take_main_wait_for(popup);
        let refresh_millihz = surface
            .as_ref()
            .and_then(|surface| {
                surface
                    .display()
                    .monitor_at_surface(surface)
                    .map(|monitor| i64::from(monitor.refresh_rate()))
            })
            .filter(|rate| *rate > 0);
        let Some(mut record) = self.timing.report(
            now_us(),
            player.id,
            player.waker.frame_request.pending_since(),
            &Surface {
                popup,
                gpu: self.renderer,
                scale: surface.as_ref().map(gdk::Surface::scale),
                refresh_millihz,
            },
        ) else {
            return false;
        };
        self.stages.write_to_record(&mut record, main_wait);
        frame_timing::log(&record);
        true
    }
}
