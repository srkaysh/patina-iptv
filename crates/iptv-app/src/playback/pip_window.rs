//! The desktops' picture-in-picture window (`pip.rs`,
//! `iptv_presentation::pip_window`): the window the viewer was in, made
//! small and floating. The main window ([`bind_main`]) and every player
//! window (`player_windows.rs`) do the same: no window of its own opens,
//! nothing is left behind, and the player and its stream stay the same.
//!
//! The window is titled as browsers title theirs, so the desktop's rules
//! for those apply (Hyprland's Omarchy defaults float, pin and place a
//! window titled so; GNOME and KDE users keep similar ones). It asks to
//! float above the others on every workspace (macOS's and Windows'
//! floating level; X11's keep-above, `iptv_player_mpv::compact_main_window`
//! and `mpv/gtk_pip.rs`; on Wayland only the compositor can), without a
//! frame, resizable, at [`WIDTH`] points in the stream's shape. The main
//! window's goes to the bottom right corner of its display where the
//! platform places windows (macOS, Windows), apart from player windows'
//! (they stay where they were); Hyprland gives each compact window a slot
//! of its own.
//!
//! Over the video, [`chrome`]: while the pointer moves over it, back to
//! the window ⇱, close ✕, play/pause, the previous and next channel, and
//! Listen to this while it is not heard. While other players play too
//! (player windows, #135), a badge in its bottom left corner always says
//! whether it is heard (its title cannot). Dragging it moves it (a window
//! drag region; elsewhere the compositor's own move, Super+drag); a double
//! click or Escape brings the window back as it was; its ✕, or the system
//! closing it (Super+W, Alt+F4), stops its playback: the main window comes
//! back on its guide, a player window closes.

use crate::kit::facts::TouchHook;
use crate::kit::i18n::tr;
use crate::stores::pip::PipStore;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use iptv_player_mpv::pip_window::{TITLE, WIDTH};
use iptv_presentation::pip_window::{self as pw, Hover};
use nsh_core::desktop::{
    WindowAttributes, WindowFrame, WindowFrameStyle, WindowLevel, WindowMode, WindowPlacement,
    Workspaces,
};
use nsh_core::element::desktop::{WindowRef, display};
use nsh_core::prelude::*;

use crate::kit::ui_kit::icons::{self, Icon};
use crate::tint;

const WHITE: u32 = 0xFFFFFF;
/// Its distance from the display's usable edges where it can be placed.
const MARGIN: f32 = 24.0;
/// The smallest a compact window gets (points).
const COMPACT_MIN: (f32, f32) = (240.0, 135.0);
/// The main window's title outside picture in picture (`main.rs`).
const MAIN_TITLE: &str = "Patina";

/// A window's attributes in its compact presentation, or back as it was
/// (`normal_min`: its smallest size then). Escape is a window-local key
/// binding that leaves compact, never the system's close.
pub(crate) fn window_attributes(
    compact: bool,
    normal_min: Option<nsh_core::Size<nsh_core::Points>>,
) -> WindowAttributes {
    let mut attributes = WindowAttributes::default();
    attributes.frame = Some(if compact {
        WindowFrameStyle::None
    } else {
        WindowFrameStyle::Default
    });
    attributes.level = Some(if compact {
        WindowLevel::Floating
    } else {
        WindowLevel::Normal
    });
    attributes.workspaces = Some(if compact {
        Workspaces::All
    } else {
        Workspaces::Current
    });
    attributes.taskbar = Some(!compact);
    // GTK's frameless window already hides these buttons. Changing their
    // policy swaps the title bar and destroys the player's GL context.
    if !crate::host::LINUX {
        attributes.minimizable = Some(!compact);
        attributes.maximizable = Some(!compact);
    }
    attributes.close_on_escape = Some(false);
    attributes.min_size = Some(if compact {
        Some(nsh_core::Size::new(px(COMPACT_MIN.0), px(COMPACT_MIN.1)))
    } else {
        normal_min
    });
    attributes
}

type CompactApplied = Rc<dyn Fn(Option<(f32, f32)>)>;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum CompactPlacement {
    #[default]
    Native,
    HyprlandLegacy,
    Hyprland,
}

/// A window's compact presentation, applied once it is out of the
/// operating system's full screen: at once when it is not in it, else when
/// it has left it. macOS leaves full screen asynchronously, and a style or
/// frame set on the way is lost (AppKit restores the frame it had before).
#[derive(Clone)]
pub(crate) struct Compacting {
    pending: Rc<RefCell<Option<Pending>>>,
    restore_after_fullscreen: Rc<Cell<bool>>,
    main_placement: Option<Rc<Cell<CompactPlacement>>>,
    restore_generation: Rc<Cell<u64>>,
    on_applied: CompactApplied,
}

/// What waits for a window to leave the operating system's full screen.
enum Pending {
    /// Its compact presentation, at this frame.
    Enter(WindowAttributes, WindowFrame),
    /// Back as it was (left compact before that applied): its attributes,
    /// then its placement (full screen again, maximized or where it was).
    Leave(WindowAttributes, Option<WindowPlacement>),
}

impl Compacting {
    /// Tracks a window's compact presentation and notifies `on_applied` once
    /// each enter (`Some((width, height))`) or leave (`None`) has actually been
    /// applied to the native window.
    pub(crate) fn new(on_applied: impl Fn(Option<(f32, f32)>) + 'static) -> Self {
        Self {
            pending: Rc::new(RefCell::new(None)),
            restore_after_fullscreen: Rc::new(Cell::new(false)),
            main_placement: None,
            restore_generation: Rc::new(Cell::new(0)),
            on_applied: Rc::new(on_applied),
        }
    }

    /// Applies what waits once `window` reports leaving full screen.
    pub(crate) fn watch(&self, window: &WindowRef) {
        let compacting = self.clone();
        let target = window.clone();
        window.on_mode_change(move |mode, _| {
            if mode == WindowMode::FullScreen {
                return;
            }
            let waiting = compacting.pending.borrow_mut().take();
            match waiting {
                Some(Pending::Enter(attributes, frame)) => {
                    compacting.restore_after_fullscreen.set(false);
                    let size = frame.width.zip(frame.height).map(|(w, h)| (w.0, h.0));
                    target.set(attributes);
                    if compacting.placement() == CompactPlacement::Native {
                        target.set_bounds(frame);
                    }
                    (compacting.on_applied)(size);
                }
                Some(Pending::Leave(attributes, placement)) => {
                    compacting.leave(&target, attributes, placement);
                }
                None if compacting.restore_after_fullscreen.replace(false) => {
                    (compacting.on_applied)(None);
                }
                None => {}
            }
        });
    }

    /// `window` turns compact with `attributes` at `frame`.
    pub(crate) fn enter(
        &self,
        window: &WindowRef,
        attributes: WindowAttributes,
        frame: WindowFrame,
    ) {
        self.restore_after_fullscreen.set(false);
        self.restore_generation
            .set(self.restore_generation.get().wrapping_add(1));
        if let Some(placement) = &self.main_placement {
            placement.set(if !iptv_player_mpv::hyprland_places_compact_window() {
                CompactPlacement::Native
            } else if iptv_player_mpv::hyprland_supports_addressed_modes() {
                CompactPlacement::Hyprland
            } else {
                CompactPlacement::HyprlandLegacy
            });
        }
        if window
            .state()
            .is_some_and(|s| s.mode == WindowMode::FullScreen)
        {
            *self.pending.borrow_mut() = Some(Pending::Enter(attributes, frame));
            window.set_mode(WindowMode::Normal);
            return;
        }
        let size = frame.width.zip(frame.height).map(|(w, h)| (w.0, h.0));
        window.set(attributes);
        if self.placement() != CompactPlacement::Hyprland {
            window.set_mode(WindowMode::Normal);
        }
        if self.placement() == CompactPlacement::Native {
            window.set_bounds(frame);
        }
        (self.on_applied)(size);
    }

    /// `window` leaves compact, back with `attributes` at `placement`.
    /// While it is still leaving full screen for a compact presentation
    /// not applied yet, that waits too: a placement set on the way is lost.
    pub(crate) fn leave(
        &self,
        window: &WindowRef,
        attributes: WindowAttributes,
        placement: Option<WindowPlacement>,
    ) {
        let mut pending = self.pending.borrow_mut();
        if pending.is_some() {
            *pending = Some(Pending::Leave(attributes, placement));
            return;
        }
        drop(pending);
        if let Some(placement) = placement
            && placement.mode != WindowMode::Normal
            && (self.placement() != CompactPlacement::Hyprland
                || placement.mode == WindowMode::FullScreen)
            && self.restore_after_unpin(window, placement, &attributes)
        {
            return;
        }
        window.set(attributes);
        self.apply_placement(window, placement);
    }

    fn apply_placement(&self, window: &WindowRef, placement: Option<WindowPlacement>) {
        self.restore_after_fullscreen
            .set(placement.is_some_and(|p| p.mode == WindowMode::FullScreen));
        if let Some(placement) = placement {
            match (self.placement(), placement.mode) {
                (CompactPlacement::Native, _) => window.set_placement(placement),
                (_, WindowMode::FullScreen)
                | (CompactPlacement::HyprlandLegacy, WindowMode::Maximized) => {
                    window.set_mode(placement.mode);
                }
                _ => {}
            }
        }
        (self.on_applied)(None);
    }

    fn placement(&self) -> CompactPlacement {
        self.main_placement
            .as_deref()
            .map(Cell::get)
            .unwrap_or_default()
    }

    fn restore_after_unpin(
        &self,
        window: &WindowRef,
        placement: WindowPlacement,
        attributes: &WindowAttributes,
    ) -> bool {
        let Some(title) = attributes.title.as_ref() else {
            return false;
        };
        // An idle auxiliary window can share the main title. Use an
        // invisible separator while the window is still frameless.
        let restoring_title = format!("{title}\u{2063}");
        // Hyprland can refuse fullscreen while the compact window is pinned.
        // Restore the saved mode once the compositor has processed the unpin.
        let (complete, restored) = futures_channel::oneshot::channel();
        if !iptv_player_mpv::restore_hyprland_compact_window(
            restoring_title.clone(),
            move |restored| {
                let _ = complete.send(restored);
            },
        ) {
            return false;
        }
        let mut transition = WindowAttributes::default();
        transition.title = Some(restoring_title);
        window.set(transition);
        let attributes = attributes.clone();
        let compacting = self.clone();
        let generation = self.restore_generation.get();
        let window = window.clone();
        drop(spawn(async move {
            let confirmed = matches!(restored.await, Ok(true));
            if compacting.restore_generation.get() == generation {
                window.set(attributes);
                if !confirmed {
                    log::debug!("iptv pip: compositor could not confirm the window restore");
                }
                compacting.apply_placement(&window, Some(placement));
            }
        }));
        true
    }
}

/// The main window turns into the compact window while its player is in
/// picture in picture, and back where and as it was (maximized or full
/// screen too) when it leaves.
pub fn bind_main(store: PipStore) {
    if !crate::host::DESKTOP {
        return;
    }
    let saved = Cell::new(None);
    let was = Cell::new(false);
    let compacting = Compacting {
        main_placement: Some(Rc::new(Cell::default())),
        ..Compacting::new(iptv_player_mpv::compact_main_window)
    };
    crate::wiring::navigation::with_window(|window| compacting.watch(window));
    effect(move || {
        let compact = store.in_window();
        if was.replace(compact) == compact {
            return;
        }
        untracked(|| {
            let size = size_for(store.video_size());
            crate::wiring::navigation::with_window(|window| {
                let mut attributes = window_attributes(compact, None);
                attributes.title = Some(if compact { TITLE } else { MAIN_TITLE }.to_owned());
                if compact {
                    let state = window.state();
                    saved.set(state.as_ref().map(|s| s.placement));
                    let at = corner(state.as_ref(), size);
                    compacting.enter(
                        window,
                        attributes,
                        WindowFrame {
                            x: at.map(|(x, _)| px(x)),
                            y: at.map(|(_, y)| px(y)),
                            width: Some(px(size.0)),
                            height: Some(px(size.1)),
                            ..Default::default()
                        },
                    );
                } else {
                    compacting.leave(window, attributes, saved.take());
                }
                window.focus();
            });
        });
    });
}

/// Where a compact main window of `size` goes: the bottom right corner of
/// its display, where the platform reports displays.
fn corner(state: Option<&nsh_core::desktop::WindowState>, size: (f32, f32)) -> Option<(f32, f32)> {
    let state = state?;
    let area = display(state.display?)?.visible_bounds;
    let x = area.origin.x.0 + area.size.width.0 - size.0 - MARGIN;
    let y = area.origin.y.0 + area.size.height.0 - size.1 - MARGIN;
    Some((x.max(area.origin.x.0), y.max(area.origin.y.0)))
}

/// The compact controls over a window's video, which stays mounted while
/// they come and go.
pub(crate) fn chrome(store: PipStore, touch: TouchHook) -> impl IntoElement {
    // Escape in the main window while it is compact brings it back (a
    // player window binds its own, `player_windows.rs`). The key is this
    // binding's: no Back goes on to the window it restores
    // (`pip_control.rs` checks the video is still full screen).
    if store.is_main_window() {
        on_key("escape", move |_| {
            store.exit_back_to_app();
        });
    }
    let hover = signal(Hover::default());
    let shown = signal(false);
    let drags = signal(true);
    let last = Cell::new(None::<(f32, f32)>);
    view()
        .absolute()
        .inset_0()
        .on_mouse_enter(move |_: &MouseEvent| pointer_moved(store, hover, shown))
        .on_mouse_move(move |e: &MouseEvent| {
            let at = (e.page_position.x.0, e.page_position.y.0);
            // A redraw under a resting pointer reports it again.
            let moved = last
                .replace(Some(at))
                .is_none_or(|(x, y)| (x - at.0).abs() + (y - at.1).abs() >= 2.0);
            if moved {
                pointer_moved(store, hover, shown);
            }
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            hover.update(Hover::left);
            shown.set(false);
        })
        .child(
            view()
                .test_id("pip-video")
                .absolute()
                .inset_0()
                .label(move || tr("Video"))
                .window_drag(move || drags.get())
                .on_press(move |e: &PressEvent| clicked(store, touch, hover, drags, e.clicks)),
        )
        .child(sound_badge(store))
        .child(when(move || shown.get(), move || controls(store, touch)))
}

/// Whether this window is heard, while there is a choice: a speaker, or
/// a muted one. It takes no presses.
fn sound_badge(store: PipStore) -> impl IntoElement {
    let badge = move |id: &'static str, name: fn() -> &'static str, icon: Icon| {
        view()
            .test_id(id)
            .label(name)
            .absolute()
            .left(px(8.0))
            .bottom(px(8.0))
            .w(px(24.0))
            .h(px(24.0))
            .rounded(px(12.0))
            .items_center()
            .justify_center()
            .bg(tint(0x000000, 0x99))
            .pointer_events(PointerEvents::None)
            .child(svg(icons::src(icon)).size(px(14.0)).text_color(rgb(WHITE)))
    };
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::None)
        .child(when(
            move || store.listen_choice() && store.listen_sounding(),
            move || badge("pip-heard", || tr("Sound on"), Icon::Volume),
        ))
        .child(when(
            move || store.listen_choice() && !store.listen_sounding(),
            move || badge("pip-muted", || tr("Muted"), Icon::Muted),
        ))
}

/// The pointer moved over the window: the controls show, and hide after
/// a while without movement.
fn pointer_moved(store: PipStore, hover: Signal<Hover>, shown: Signal<bool>) {
    let now = store.now_ms();
    let mut next = hover.get_untracked();
    next.moved(now);
    hover.set(next);
    shown.set(true);
    // When they hide unless it moves again (`Hover::hide_at_ms`).
    let _task = set_timeout(Duration::from_millis(pw::HIDE_AFTER_MS), move || {
        let now = store.now_ms();
        if untracked(|| hover.try_get()).is_some_and(|h| !h.shows(now)) {
            shown.try_set(false);
        }
    });
}

/// A click on the video: the second of a double click goes back to the
/// app; after the first, presses are clicks (not drags) for a moment.
fn clicked(
    store: PipStore,
    touch: TouchHook,
    hover: Signal<Hover>,
    drags: Signal<bool>,
    clicks: u32,
) {
    touch.notify();
    let now = store.now_ms();
    let mut next = hover.get_untracked();
    let double = next.click(now);
    hover.set(next);
    if double || clicks >= 2 {
        store.exit_back_to_app();
        return;
    }
    drags.set(false);
    // Once it can no longer become a double click
    // (`Hover::drags_again_at_ms`).
    let _task = set_timeout(Duration::from_millis(pw::DOUBLE_CLICK_MS + 1), move || {
        let now = store.now_ms();
        if untracked(|| hover.try_get()).is_some_and(|h| h.drags(now)) {
            drags.try_set(true);
        }
    });
}

/// Back to the window at the top left, close at the top right, the previous
/// channel, play/pause and the next channel in the middle, Listen to this at
/// the bottom right.
fn controls(store: PipStore, touch: TouchHook) -> impl IntoElement {
    let paused = move || store.paused();
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .bg(tint(0x000000, 0x40))
        .child(
            button(
                "pip-back",
                || tr("Back to the app"),
                || Icon::BackToApp,
                32.0,
                move || {
                    touch.notify();
                    store.exit_back_to_app();
                },
            )
            .absolute()
            .top(px(8.0))
            .left(px(8.0)),
        )
        .child(
            button(
                "pip-close",
                || tr("Close"),
                || Icon::Close,
                32.0,
                move || {
                    touch.notify();
                    store.exit_close();
                },
            )
            .absolute()
            .top(px(8.0))
            .right(px(8.0)),
        )
        .child(when(
            move || store.listen_choice() && !store.listen_heard(),
            move || {
                button(
                    "pip-listen",
                    || tr("Listen to this"),
                    || Icon::Volume,
                    32.0,
                    move || store.listen_select(),
                )
                .absolute()
                .bottom(px(8.0))
                .right(px(8.0))
            },
        ))
        .child(
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .flex_row()
                .gap(px(16.0))
                .pointer_events(PointerEvents::BoxNone)
                .child(when(
                    move || store.zappable(),
                    move || {
                        button(
                            "pip-previous",
                            || tr("Previous channel"),
                            || Icon::ChannelPrevious,
                            32.0,
                            move || {
                                touch.notify();
                                store.zap(-1);
                            },
                        )
                    },
                ))
                .child(button(
                    "pip-play",
                    move || {
                        if paused() { tr("Play") } else { tr("Pause") }
                    },
                    move || if paused() { Icon::Play } else { Icon::Pause },
                    48.0,
                    move || {
                        touch.notify();
                        store.toggle_paused();
                    },
                ))
                .child(when(
                    move || store.zappable(),
                    move || {
                        button(
                            "pip-next",
                            || tr("Next channel"),
                            || Icon::ChannelNext,
                            32.0,
                            move || {
                                touch.notify();
                                store.zap(1);
                            },
                        )
                    },
                )),
        )
}

fn button(
    id: &'static str,
    name: impl Fn() -> &'static str + 'static,
    icon: impl Fn() -> Icon + 'static,
    size: f32,
    act: impl Fn() + 'static,
) -> View {
    view()
        .role(AccessibilityRole::Button)
        .test_id(id)
        .w(px(size))
        .h(px(size))
        .rounded(px(size / 2.0))
        .items_center()
        .justify_center()
        .bg(tint(0x000000, 0x99))
        .hover(|s| s.bg(tint(0x303030, 0xE0)))
        .label(name)
        .on_press(move || {
            log::info!("iptv pip window: {id}");
            act();
        })
        .child(
            svg(move || icons::src(icon()))
                .size(px(size * 0.55))
                .text_color(rgb(WHITE)),
        )
}

/// The window's size when it opens (points): [`WIDTH`] wide, the stream's
/// shape (16:9 until it is known, kept between 4:3 and 21:9), rounded to
/// whole points.
pub fn size_for(video: Option<(u32, u32)>) -> (f32, f32) {
    let aspect = video
        .filter(|(w, h)| *w > 0 && *h > 0)
        .map_or(16.0 / 9.0, |(w, h)| w as f32 / h as f32)
        .clamp(4.0 / 3.0, 21.0 / 9.0);
    (WIDTH, (WIDTH / aspect).round())
}

#[cfg(test)]
mod tests {
    use super::size_for;

    #[test]
    fn it_opens_600_wide_in_the_shape_of_the_stream() {
        assert_eq!(size_for(None), (600.0, 338.0), "16:9 until known");
        assert_eq!(size_for(Some((1920, 1080))), (600.0, 338.0));
        assert_eq!(
            size_for(Some((720, 576))),
            (600.0, 450.0),
            "5:4 → 4:3 at most"
        );
        assert_eq!(size_for(Some((640, 480))), (600.0, 450.0));
        assert_eq!(
            size_for(Some((3840, 1080))),
            (600.0, 257.0),
            "21:9 at least"
        );
        assert_eq!(size_for(Some((0, 0))), (600.0, 338.0), "no size yet");
    }
}
