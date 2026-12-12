//! The guide's timeline under a finger or a mouse drag: the core's
//! [`Timeline`] model, shown by sliding the rows' programs, the ruler's
//! times and the now line with one animated offset, so a pan moves no cell
//! and rebuilds them only when its [`Band`] moves (`crate::guide::timeline`).
//!
//! A horizontal drag over the grid pans (NSH's pan activation decides the
//! axis on the platform's thread: past [`SLOP`] horizontally it is ours,
//! past it vertically first the channel list scrolls); released moving, it
//! flings on, one step per display frame. Taps stay taps. The view follows
//! the focus model's window while nothing pans (keys and Now), and a pan
//! that came to rest hands its window back to it. Its bounds are the
//! guide's view ([`view_range`]: as far back as retained listings go).
//!
//! Units: NSH's pan reports the finger's movement and speed in dp (the
//! Android view divides its pixels by the density, 1.5 on a 1920 × 1200
//! tablet), the same unit as the program area's laid-out width, so
//! `delta / ppm` follows the finger 1:1 and nothing is scaled twice.

use nsh_core::{input::VELOCITY_WINDOW, time::Instant};
use std::time::Duration;

use crate::kit::facts::TouchHook;
use crate::stores::guide::{GuideCommand, GuideStore};
use iptv_presentation::guide::timeline::{Band, MARGIN, SLOP, Threshold, Timeline};
use iptv_presentation::guide::{Focus, view_range};
use nsh_core::prelude::*;

/// One display frame, for the first step of a fling.
const FRAME_S: f32 = 1.0 / 60.0;

/// The panned view, shared by the grid's parts (`Copy`).
#[derive(Clone, Copy)]
pub(crate) struct Pan {
    store: GuideStore,
    touch: TouchHook,
    model: Stored<Timeline>,
    /// The program area's width (dp): [`VISIBLE`] minutes span it.
    width: Signal<f32>,
    span: Memo<i32>,
    /// The minutes the rows hold cells for, and the minute a cell's start
    /// is clamped to (the window at rest, so its title shows; the band's
    /// start while panning).
    band: Signal<Band>,
    clip: Signal<i32>,
    /// The cells' slide (dp): minus the view's offset into the band, and
    /// the last value set (a key that keeps the window sends nothing).
    offset: AnimatedValue,
    slid: Stored<f32>,
    /// The view is away from now: the Now button shows.
    away: Signal<bool>,
    /// Bumped by each fling: an older one's frames stop.
    fling: Stored<u32>,
    /// Horizontal displacement and timestamp of the last horizontal move.
    last_drag_move: Stored<(f32, Option<f64>)>,
    /// A wheel scroll is under way (`wheel.rs`).
    wheeling: Stored<bool>,
}

fn timeline_bounds(store: GuideStore, focus: &Focus) -> (i32, i32) {
    if store.facts().game_guide.is_some() {
        // The kept guide shows the chosen time even when there are no
        // schedule pages for it.
        (focus.window, focus.window.saturating_add(focus.visible))
    } else {
        untracked(|| view_range(&(store.hooks().list_view)(), focus.now))
    }
}

impl Pan {
    /// The guide store this pan belongs to.
    pub(super) fn store(&self) -> GuideStore {
        self.store
    }

    pub(crate) fn new(store: GuideStore, touch: TouchHook, width: Signal<f32>) -> Pan {
        let focus = store.focus_untracked();
        let bounds = untracked(|| timeline_bounds(store, &focus));
        let model = Timeline::new(focus.window, bounds);
        let band = Band::around(model.view());
        let pan = Pan {
            store,
            touch,
            model: stored(model),
            width,
            span: computed(move || store.focus().visible),
            band: signal(band),
            clip: signal(focus.window),
            offset: animated_value(0.0),
            slid: stored(0.0),
            away: signal(false),
            fling: stored(0),
            last_drag_move: stored((0.0, None)),
            wheeling: stored(false),
        };
        pan.follow_focus();
        effect(move || {
            width.get();
            pan.show();
        });
        pan
    }

    /// Dp per minute now.
    pub(crate) fn ppm(&self) -> f32 {
        self.width.get_untracked() / self.span.get_untracked() as f32
    }

    /// Dp per minute (reactive: the cells' geometry).
    pub(crate) fn scale(&self) -> f32 {
        self.width.get() / self.span.get() as f32
    }

    pub(crate) fn minutes(&self) -> i32 {
        self.span.get() + 2 * MARGIN
    }

    pub(crate) fn band(&self) -> Band {
        self.band.get()
    }

    pub(crate) fn clip(&self) -> i32 {
        self.clip.get()
    }

    pub(crate) fn offset(&self) -> AnimatedValue {
        self.offset
    }

    pub(crate) fn away(&self) -> bool {
        self.away.get()
    }

    /// The view follows the focus model's window and the schedule's
    /// bounds while nothing pans.
    fn follow_focus(self) {
        let store = self.store;
        let followed = stored((
            store.focus_untracked().window,
            untracked(|| store.navigation_revision()),
        ));
        effect(move || {
            (store.hooks().guide_data)();
            let focus = store.focus();
            let (window, span) = (focus.window, focus.visible);
            let bounds = timeline_bounds(store, &focus);
            let target = (window, store.navigation_revision());
            let changed = followed.with(|prior| std::mem::replace(prior, target) != target);
            let follow = self.wheeling.with(|wheeling| {
                if changed {
                    *wheeling = false;
                }
                !*wheeling
            });
            self.model.with(|m| {
                m.set_span(span);
                m.set_bounds(bounds);
                if follow {
                    m.follow(window);
                }
            });
            untracked(|| self.show());
        });
    }

    /// Puts the model's view on screen: the band (cells rebuilt only when
    /// it moves), the slide, the Now button.
    fn show(&self) {
        let (view, moving) = self.model.with(|m| (m.view(), m.moving()));
        let moving = moving || self.wheeling.with(|w| *w);
        let mut band = self.band.get_untracked();
        if band.follow(view) {
            self.band.set(band);
        }
        let clip = if moving {
            band.base
        } else {
            view.round() as i32
        };
        if self.clip.get_untracked() != clip {
            self.clip.set(clip);
        }
        let slide = -band.offset(view) * self.ppm();
        if self.slid.with(|s| std::mem::replace(s, slide)) != slide {
            self.offset.set(slide);
        }
        let now = self.store.focus_now_untracked();
        let away = self.model.with(|m| m.away_from_now(now));
        if self.away.get_untracked() != away {
            self.away.set(away);
        }
    }

    /// The pan came to rest: the focus model takes its window.
    fn settle(&self) {
        if self.model.with(|m| m.moving()) {
            return;
        }
        let window = self.model.with(|m| m.window());
        let view = (self.store.hooks().list_view)();
        // The pan moves the focus along its row: still the anchored
        // channel. `PanTo` moves the anchor first, so browse playback never
        // sees the new focus without it.
        self.store.command(GuideCommand::PanTo { window, view });
        self.show();
    }

    /// A pan starts from the focus: a live program anchors its channel
    /// for browse playback while the pan moves the focus along the row
    /// (`browse_playback::current`); a pan from where an earlier one left
    /// the focus keeps that anchor; any other focus has none.
    fn anchor(&self) {
        let store = self.store;
        let focus = store.focus_untracked();
        let hooks = self.store.hooks();
        let Some(channel) =
            (hooks.focused_channel_untracked)().and_then(|ch| (hooks.catalog)().channel_key(ch))
        else {
            return store.command(GuideCommand::SetPanAnchor(None));
        };
        let current_anchor = store.pan_anchor_untracked();
        let held = current_anchor
            .as_ref()
            .is_some_and(|a| a.holds(&channel, &focus));
        if held {
            return;
        }
        let next = focused(store)
            .2
            .then(|| iptv_presentation::browse_playback::PanAnchor::new(channel, &focus));
        if next.is_some() || current_anchor.is_some() {
            store.command(GuideCommand::SetPanAnchor(next));
        }
    }

    /// The platform found a horizontal drag: it pans from here.
    fn grabbed(&self) {
        self.touch.notify();
        self.anchor();
        (self.store.hooks().browse_dragged)();
        self.fling.with(|g| *g += 1);
        self.last_drag_move.with(|movement| *movement = (0.0, None));
        self.model.with(Timeline::grab);
        self.show();
    }

    fn dragged(&self, event: &ResponderEvent) {
        (self.store.hooks().browse_activity)();
        let (dx, dy, ppm) = (event.gesture.delta.x.0, event.gesture.delta.y.0, self.ppm());
        self.last_drag_move.with(|(last_x, at)| {
            if dx != *last_x {
                *last_x = dx;
                *at = Some(event.timestamp);
            }
        });
        if self.model.with(|m| m.drag(dx, dy, ppm)) {
            self.show();
        }
    }

    fn released(&self, event: &ResponderEvent) {
        (self.store.hooks().browse_activity)();
        // The responder retains its velocity on lift even after a pause
        // with no move events. Use it only while that movement is recent.
        let moving = self.last_drag_move.with(|(_, at)| {
            at.take().is_some_and(|time| {
                Duration::try_from_secs_f64((event.timestamp - time) / 1000.0)
                    .is_ok_and(|age| age < Duration::from_secs_f64(VELOCITY_WINDOW / 1000.0))
            })
        });
        let velocity = if moving { event.gesture.vx } else { 0.0 };
        let ppm = self.ppm();
        if !self.model.with(|m| m.release(velocity, ppm)) {
            self.settle();
            return;
        }
        // Ask for the days it lands in now (both edges of the screen it
        // stops at): they read while the fling runs, so its cells are
        // there when it arrives. The days it passes are asked for as the
        // rows show them.
        let rest = self.model.with(|m| m.rest()).round() as i32;
        for minute in [
            rest - MARGIN,
            rest + self.store.focus_untracked().visible + MARGIN,
        ] {
            (self.store.hooks().want_page)(minute);
        }
        let pan = *self;
        let generation = self.fling.with(|g| *g);
        spawn(async move {
            let mut last: Option<Instant> = None;
            loop {
                let at = next_frame().await;
                if pan.fling.with(|g| *g) != generation {
                    return;
                }
                let dt = last.map_or(FRAME_S, |l| (at - l).as_secs_f32().min(0.1));
                last = Some(at);
                let flinging = pan.model.with(|m| m.step(dt, pan.ppm()));
                pan.show();
                if !flinging {
                    pan.settle();
                    return;
                }
            }
        });
    }

    /// A wheel or touchpad scrolled `dx` dp sideways (positive: later).
    pub(super) fn wheeled(&self, dx: f32) {
        let ppm = self.ppm();
        if self.model.with(|m| m.dragging()) {
            return;
        }
        if !self.wheeling.with(|w| *w) {
            self.anchor();
        }
        (self.store.hooks().browse_dragged)();
        self.wheeling.with(|w| *w = true);
        self.fling.with(|g| *g += 1);
        if self.model.with(|m| m.wheel(dx, ppm)) {
            self.show();
        }
    }

    /// The wheel's scroll rested: as a pan does.
    pub(super) fn settle_wheel(&self) {
        if self.wheeling.with(|w| std::mem::replace(w, false)) {
            self.settle();
        }
    }

    fn canceled(&self) {
        self.last_drag_move.with(|movement| *movement = (0.0, None));
        self.model.with(Timeline::cancel);
        self.settle();
    }

    /// The Now button recenters the window on the focused channel's live
    /// program and keeps preview autoplay canceled.
    pub(crate) fn to_now(self) {
        self.touch.notify();
        self.fling.with(|g| *g += 1);
        self.model.with(Timeline::cancel);
        // A click acts on the list on screen, not on a step still owed.
        (self.store.hooks().forgo_preview)();
        self.store.command(GuideCommand::JumpToNow);
        // The live cell can restore a browse target lost during the pan.
        (self.store.hooks().browse_dragged)();
    }
}

/// The focused row, its program's start, and whether that airs now.
fn focused(store: GuideStore) -> (usize, i32, bool) {
    let view = (store.hooks().list_view)();
    let f = store.focus_untracked();
    let p = f.program(&view);
    (
        f.channel,
        p.start,
        p.airing(f.now) == iptv_core::guide::Airing::Live,
    )
}

/// The pan's touch handling on `area` (the grid around the channel list).
pub(crate) fn panning<E: Interactive>(area: E, pan: Pan) -> E {
    let claim = TouchClaim::on_pan(PanActivation::horizontal(px(SLOP), px(SLOP)));
    let watch = stored(Threshold::default());
    area.on_touch(move |e: &nsh_core::TouchEvent| {
        for p in e.points.iter().filter(|p| p.changed) {
            let (id, x, y) = (p.id, p.page.x.0, p.page.y.0);
            let drag = match e.phase {
                nsh_core::TouchPhase::Start => {
                    watch.with(|w| w.down(id, x, y));
                    false
                }
                nsh_core::TouchPhase::Move => watch.with(|w| w.moved(id, x, y)),
                nsh_core::TouchPhase::Cancel => watch.with(|w| w.canceled(id, x, y)),
                nsh_core::TouchPhase::End => {
                    watch.with(|w| w.up(id));
                    false
                }
            };
            if drag {
                (pan.store.hooks().browse_dragged)();
            }
        }
    })
    .claim_touches(claim)
    .on_responder_grant(move |_: &ResponderEvent| pan.grabbed())
    .on_responder_move(move |e: &ResponderEvent| pan.dragged(e))
    .on_responder_release(move |e: &ResponderEvent| pan.released(e))
    .on_responder_terminate(move |_: &ResponderEvent| pan.canceled())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::guide::{FocusStep, GuideHooks};
    use iptv_core::guide::SyntheticSchedule;
    use iptv_presentation::browse::{Columns, Outcome, RailItem};
    use iptv_presentation::guide::Move;
    use iptv_presentation::lists::{ALL, ChannelList, ListView, VisibleEntries};
    use std::rc::Rc;

    fn synthetic_pan(guide_data: Rc<dyn Fn() -> u64>) -> Pan {
        let list = Rc::new(ChannelList::build(ALL, &SyntheticSchedule, &[], &[]));
        let store = GuideStore::new(
            list.clone(),
            GuideHooks {
                guide_data,
                list_view: Rc::new(move || ListView::new(Rc::new(SyntheticSchedule), list.clone())),
                ..Default::default()
            },
        );
        Pan::new(store, TouchHook::new(|| {}), signal(600.0))
    }

    #[component]
    fn TouchFixture() -> impl IntoElement {
        let pan = synthetic_pan(Rc::new(|| 0));
        let original = pan.store().focus_untracked().window;
        view()
            .child(panning(
                view().w(px(600.0)).h(px(100.0)).test_id("timeline"),
                pan,
            ))
            .child(text(move || {
                if pan.store().focus().window > original {
                    "Later window committed"
                } else {
                    "Original window committed"
                }
            }))
            .child(text("Now").on_press(move || pan.to_now()))
    }

    #[test]
    fn a_held_drag_releases_at_rest_and_a_moving_drag_flings() {
        let root = nsh_core::element::Root::of::<TouchFixture>();
        let mut config = nsh_engine::EngineConfig::new(root);
        config.clock = crate::host::manual_test_clock();
        let mut app = crate::test_support::headless::Headless::start_controlled(config).unwrap();
        app.wait_for("id:timeline").unwrap();
        let delta = Point::new(px(-200.0), px(0.0));

        app.drag_and_hold("id:timeline", delta).unwrap();
        assert!(app.screen().shows("Original window committed"));
        app.drop_held().unwrap();
        assert!(app.screen().shows("Later window committed"));

        app.press("text:Now").unwrap();
        app.drag("id:timeline", delta).unwrap();
        assert!(app.screen().shows("Original window committed"));
        app.run_for(std::time::Duration::from_secs(3)).unwrap();
        assert!(app.screen().shows("Later window committed"));
    }

    #[component]
    fn WheelFixture() -> impl IntoElement {
        let revision = signal(0);
        let verified = signal("");
        let pan = synthetic_pan(Rc::new(move || revision.get()));
        let store = pan.store();
        let wheel_window = stored(0);
        let window = move || pan.model.with(|model| model.window());
        view()
            .child(text(move || format!("Guide revision {}", revision.get())))
            .child(text(move || {
                if pan.away() {
                    "View earlier than Now"
                } else {
                    "View at Now"
                }
            }))
            .child(text(move || verified.get()))
            .child(text("Wheel earlier").on_press(move || {
                verified.set("");
                pan.wheeled(-600.0);
                wheel_window.with(|saved| *saved = window());
            }))
            .child(text("Finish scrolling").on_press(move || pan.settle_wheel()))
            .child(text("Wheel later").on_press(move || {
                let earlier = window();
                pan.wheeled(300.0);
                let later = window();
                wheel_window.with(|saved| *saved = later);
                verified.set(if later > earlier {
                    "Wheel moved later"
                } else {
                    "Wheel did not move later"
                });
            }))
            .child(text("Publish the held page").on_press(move || revision.set(1)))
            .child(text("Publish the held description").on_press(move || revision.set(2)))
            .child(text("Verify wheel").on_press(move || {
                verified.set(if window() == wheel_window.with(|saved| *saved) {
                    "Wheel kept its window"
                } else {
                    "Wheel lost its window"
                });
            }))
            .child(text("Now").on_press(move || pan.to_now()))
            .child(text("Shift Left").on_press(move || {
                super::super::keys::apply(store, iptv_nav::Action::HourBack);
            }))
            .child(text("Down").on_press(move || {
                let before = store.focus_untracked();
                let cols = Columns {
                    entries: VisibleEntries::all(0),
                    rail: &[RailItem::Tv],
                    back_to_now: true,
                };
                let view = (store.hooks().list_view)();
                assert_eq!(
                    store.step_focus(&cols, &view, FocusStep::Navigate(Move::Down)),
                    Outcome::Moved
                );
                let after = store.focus_untracked();
                assert_ne!(before.channel, after.channel);
                assert_eq!(before.window, after.window);
            }))
            .child(text("Verify navigation").on_press(move || {
                let expected = store.focus_untracked().window;
                let follows = window() == expected;
                pan.settle_wheel();
                verified.set(if follows && store.focus_untracked().window == expected {
                    "Navigation kept its window"
                } else {
                    "Navigation lost its window"
                });
            }))
    }

    #[test]
    fn a_guide_page_preserves_wheeling_until_the_viewer_navigates() {
        let root = nsh_core::element::Root::of::<WheelFixture>();
        let mut app =
            crate::test_support::headless::Headless::start(nsh_engine::EngineConfig::new(root))
                .unwrap();
        app.wait_for("text:Wheel earlier").unwrap();
        app.press("text:Wheel earlier").unwrap();
        app.wait_for("text:View earlier than Now").unwrap();
        app.press("text:Publish the held page").unwrap();
        app.wait_for("text:Guide revision 1").unwrap();
        app.press("text:Verify wheel").unwrap();
        app.wait_for("text:Wheel kept its window").unwrap();

        app.press("text:Now").unwrap();
        app.wait_for("text:View at Now").unwrap();
        app.press("text:Verify navigation").unwrap();
        app.wait_for("text:Navigation kept its window").unwrap();

        app.press("text:Wheel earlier").unwrap();
        app.wait_for("text:View earlier than Now").unwrap();
        app.press("text:Shift Left").unwrap();
        app.press("text:Verify navigation").unwrap();
        app.wait_for("text:Navigation kept its window").unwrap();
    }

    #[test]
    fn down_follows_the_new_row_before_the_wheel_settles() {
        let root = nsh_core::element::Root::of::<WheelFixture>();
        let mut app =
            crate::test_support::headless::Headless::start(nsh_engine::EngineConfig::new(root))
                .unwrap();
        app.wait_for("text:Wheel earlier").unwrap();
        app.press("text:Wheel earlier").unwrap();
        app.wait_for("text:View earlier than Now").unwrap();
        app.press("text:Down").unwrap();
        app.wait_for("text:View at Now").unwrap();
        app.press("text:Verify navigation").unwrap();
        app.wait_for("text:Navigation kept its window").unwrap();
    }

    #[test]
    fn a_program_description_preserves_the_return_wheel() {
        let root = nsh_core::element::Root::of::<WheelFixture>();
        let mut app =
            crate::test_support::headless::Headless::start(nsh_engine::EngineConfig::new(root))
                .unwrap();
        app.wait_for("text:Wheel earlier").unwrap();
        app.press("text:Wheel earlier").unwrap();
        app.wait_for("text:View earlier than Now").unwrap();
        app.press("text:Finish scrolling").unwrap();
        app.press("text:Wheel later").unwrap();
        app.wait_for("text:Wheel moved later").unwrap();
        app.press("text:Publish the held description").unwrap();
        app.wait_for("text:Guide revision 2").unwrap();
        app.press("text:Verify wheel").unwrap();
        app.wait_for("text:Wheel kept its window").unwrap();
    }
}
