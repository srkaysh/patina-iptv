//! GTK's side of the frame timing ([`super::frame_timing`]): one video
//! surface's draws, with the compositor's presentation feedback.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Duration;

use nsh_platform_linux::gtk4::{self as gtk, gdk, glib, prelude::*};

use super::Inner;
use super::frame_timing::{self, Surface, now_us};

const MAX_PENDING: usize = 120;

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
            trace.draw(&inner, area);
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
    area.connect_unmap(move |_| {
        if let Some(source) = timer.borrow_mut().take() {
            source.remove();
        }
        *trace.borrow_mut() = Trace::default();
    });
}

#[derive(Default)]
struct Trace {
    timing: frame_timing::Trace,
    renderer: Option<&'static str>,
    /// Draws whose presentation GTK has not reported yet.
    pending: VecDeque<(gdk::FrameTimings, i64, u64)>,
    draw_id: u64,
    last_feedback: u64,
}

impl Trace {
    fn follow(&mut self, player: &Inner) -> bool {
        if self.timing.follow(player.timed_entry()) {
            self.pending.clear();
        }
        self.timing.active()
    }

    fn draw(&mut self, player: &Inner, area: &gtk::GLArea) {
        let integer_scale = area.scale_factor();
        let width = area.width() * integer_scale;
        let height = area.height() * integer_scale;
        if !self.follow(player) {
            player.draw(width, height);
            return;
        }
        let start = now_us();
        let mut requested_at = 0;
        if !player.draw_observed(width, height, Some(&mut requested_at)) {
            return;
        }
        self.timing
            .drew(start, now_us(), requested_at, [width, height]);
        self.renderer
            .get_or_insert_with(|| frame_timing::current_gpu(super::gl::address(c"glGetString")));
        self.draw_id += 1;
        if let Some(timing) = area.frame_clock().and_then(|clock| clock.current_timings())
            && self
                .pending
                .back()
                .is_none_or(|(previous, ..)| previous.frame_counter() != timing.frame_counter())
        {
            if self.pending.len() == MAX_PENDING {
                self.collect();
            }
            if self.pending.len() == MAX_PENDING {
                self.pending.pop_front();
            }
            self.pending.push_back((timing, start, self.draw_id));
        }
    }

    /// Takes the presentation times GTK has by now.
    fn collect(&mut self) {
        let timing = &mut self.timing;
        self.pending.retain(|(feedback, start, draw)| {
            let complete = feedback.is_complete();
            if complete {
                // Missing, evicted or late feedback breaks continuity.
                if *draw != self.last_feedback + 1 {
                    timing.break_cadence();
                }
                self.last_feedback = *draw;
                timing.presented(
                    *start,
                    feedback.presentation_time(),
                    feedback.refresh_interval(),
                );
            }
            !complete
        });
    }

    fn report(&mut self, player: &Inner, area: &gtk::GLArea, popup: bool) -> bool {
        if !self.follow(player) {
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
            self.pending.clear();
            return false;
        }
        if !self.timing.has_drawn() {
            return false;
        }
        self.collect();
        let refresh_millihz = surface
            .as_ref()
            .and_then(|surface| {
                surface
                    .display()
                    .monitor_at_surface(surface)
                    .map(|monitor| i64::from(monitor.refresh_rate()))
            })
            .filter(|rate| *rate > 0);
        let record = self.timing.report(
            now_us(),
            player.id,
            player.waker.frame_request.pending_since(),
            &Surface {
                popup,
                gpu: self.renderer,
                scale: surface.as_ref().map(gdk::Surface::scale),
                refresh_millihz,
            },
        );
        if let Some(record) = &record {
            frame_timing::log(record);
        }
        record.is_some()
    }
}
