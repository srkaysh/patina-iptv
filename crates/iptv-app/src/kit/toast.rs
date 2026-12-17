//! The app's persistent announcement and transient toast line.

use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_core::prelude::*;

use crate::{
    kit::scale::Scale,
    kit::ui_kit,
    theme::{LIST_TEXT, RADIUS},
    tint,
};

const NOTICE_FOR: Duration = Duration::from_millis(2_500);
const ACTION_FOR: Duration = Duration::from_secs(6);

type Message = Rc<dyn Fn() -> String>;

struct Action {
    label: String,
    sports_watch: bool,
    run: Box<dyn FnOnce()>,
}

thread_local! {
    /// Each window's notice line, by its player surface (0 is the main
    /// window's), made with the window under its owner.
    static NOTICES: std::cell::RefCell<Vec<Option<Notice>>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// The window the viewer used last (a key in it, or it took the focus):
    /// where a notice without a window of its own shows.
    static ACTIVE: Cell<usize> = const { Cell::new(0) };
}

fn register(surface: usize, notice: Option<Notice>) {
    NOTICES.with(|n| {
        let mut n = n.borrow_mut();
        if n.len() <= surface {
            n.resize(surface + 1, None);
        }
        n[surface] = notice;
    });
}

fn notice_of(surface: usize) -> Option<Notice> {
    NOTICES.with(|n| n.borrow().get(surface).copied().flatten())
}

/// The viewer is using the window on `surface` (a key in it, or it took the
/// focus): notices show there from now on.
pub(crate) fn set_active(surface: usize) {
    ACTIVE.with(|a| a.set(surface));
}

/// The window notices show in now (its player surface).
pub(crate) fn active() -> usize {
    ACTIVE.with(Cell::get)
}

/// A window's notice line: its text, how many notices it has shown, and the
/// layer's owner, which its timers run under.
#[derive(Clone, Copy)]
pub(crate) struct Notice {
    text: Signal<Option<Message>>,
    shown: Signal<u64>,
    focused: Signal<bool>,
    action: Stored<Option<Action>>,
    owner: Owner,
}

impl Notice {
    fn message(self) -> Option<String> {
        self.text.get().map(|message| message())
    }

    /// Made with the layer, under its owner.
    pub(crate) fn new() -> Self {
        Self {
            text: nsh_core::element::signal_with(None, nsh_core::element::SignalEquals::Never),
            shown: signal(0),
            focused: signal(false),
            action: stored(None),
            owner: Owner::current(),
        }
    }
}

/// Gives the main window a notice line, under the current owner, without
/// drawing one.
#[cfg(test)]
pub(crate) fn provide_for_test() {
    register(0, Some(Notice::new()));
}

/// What the main window's notice line says now.
#[cfg(test)]
pub(crate) fn shown_for_test() -> Option<String> {
    untracked(|| notice_of(0)?.message())
}

/// Where a notice line sits in its window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Placement {
    /// Bottom-center, clearing the bottom and horizontal safe areas.
    Bottom,
    /// Bottom-center, lifted above a bottom bar whose height (including its
    /// own margin and bottom safe area) is the given value in points.
    BottomAbove(f32),
    /// Bottom-center in the space beside a panel at the end of the row.
    BottomBeside(f32),
    /// Top-center, clearing the top and horizontal safe areas.
    Top,
}

/// The main window's notice line.
pub(crate) fn layer(
    placement: impl Fn() -> Placement + Copy + 'static,
    action_allowed: impl Fn(bool) -> bool + Copy + 'static,
) -> impl IntoElement {
    let state = Notice::new();
    register(0, Some(state));
    set_active(0);
    line_at(
        "app-notice",
        move || state.message(),
        placement,
        Some((state, action_allowed)),
    )
}

/// A player window's own notice line (the window on `surface`): what is
/// said about it, or done in it, shows there rather than in the main
/// window (#459).
pub(crate) fn window_layer(
    surface: usize,
    placement: impl Fn() -> Placement + Copy + 'static,
    action_allowed: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let state = Notice::new();
    register(surface, Some(state));
    cleanup(move || {
        register(surface, None);
        if ACTIVE.with(Cell::get) == surface {
            set_active(0);
        }
    });
    line_at(
        "window-notice",
        move || state.message(),
        placement,
        Some((state, move |_| action_allowed())),
    )
}

pub(crate) fn line(
    id: &'static str,
    text: impl Fn() -> Option<String> + Copy + 'static,
) -> impl IntoElement {
    line_at::<fn(bool) -> bool>(id, text, || Placement::Bottom, None)
}

fn line_at<A: Fn(bool) -> bool + Copy + 'static>(
    id: &'static str,
    text: impl Fn() -> Option<String> + Copy + 'static,
    placement: impl Fn() -> Placement + Copy + 'static,
    notice: Option<(Notice, A)>,
) -> impl IntoElement {
    let size = Scale::new();
    when(
        move || text().is_some(),
        move || {
            let placement = computed(placement);
            let has_action = move || {
                notice.is_some_and(|(n, allowed)| {
                    n.shown.get();
                    n.action
                        .with(|action| action.as_ref().is_some_and(|a| allowed(a.sports_watch)))
                })
            };
            view()
                .test_id(id)
                .role(AccessibilityRole::Alert)
                .absolute()
                .w_full()
                .left(px(0.0))
                .px_safe_area()
                .top(move || match placement.get() {
                    Placement::Top => Length::from(px(safe_area().top.0 + size.of(28.0))),
                    _ => Length::Auto,
                })
                .bottom(move || match placement.get() {
                    Placement::Top => Length::Auto,
                    Placement::Bottom | Placement::BottomBeside(_) => {
                        Length::from(px(safe_area().bottom.0 + size.of(28.0)))
                    }
                    Placement::BottomAbove(height) => Length::from(px(height + size.of(12.0))),
                })
                .items_center()
                .pointer_events(move || {
                    if has_action() {
                        PointerEvents::BoxNone
                    } else {
                        PointerEvents::None
                    }
                })
                .child(
                    view()
                        .w_full()
                        .ps(move || size.px(16.0))
                        .pe(move || {
                            let panel = match placement.get() {
                                Placement::BottomBeside(width) => width,
                                _ => 0.0,
                            };
                            px(size.of(16.0) + panel)
                        })
                        .items_center()
                        .pointer_events(move || {
                            if has_action() {
                                PointerEvents::BoxNone
                            } else {
                                PointerEvents::None
                            }
                        })
                        .child(when(
                            move || !has_action(),
                            move || {
                                ui_kit::body(size, move || text().unwrap_or_default())
                                    .test_id("toast-bubble")
                                    .max_w(percentage(1.0))
                                    .px(move || size.px(18.0))
                                    .py(move || size.px(12.0))
                                    .rounded(px(RADIUS))
                                    .text_color(rgb(LIST_TEXT))
                                    .bg(tint(0x000000, 0xC0))
                            },
                        ))
                        .child(notice.map(|(notice, allowed)| {
                            when(has_action, move || action_bubble(notice, size, allowed))
                        })),
                )
        },
    )
}

fn action_bubble(
    notice: Notice,
    size: Scale,
    allowed: impl Fn(bool) -> bool + Copy + 'static,
) -> impl IntoElement {
    each(
        move || {
            let shown = notice.shown.get();
            notice.action.with(|action| {
                action
                    .as_ref()
                    .map(|_| shown)
                    .into_iter()
                    .collect::<Vec<_>>()
            })
        },
        |shown| *shown,
        move |shown, _| {
            let shown = shown.get_untracked();
            let (label, sports_watch) = notice.action.with(|action| {
                action
                    .as_ref()
                    .map(|a| (a.label.clone(), a.sports_watch))
                    .unwrap_or_default()
            });
            view()
                .test_id("toast-bubble")
                .max_w(percentage(1.0))
                .min_h(px(ui_kit::TOUCH))
                .pl(move || size.px(14.0))
                .pr(move || size.px(4.0))
                .py(move || size.px(4.0))
                .flex_row()
                .items_center()
                .gap(move || size.px(12.0))
                .rounded(px(RADIUS))
                .bg(tint(0x000000, 0xE8))
                .pointer_events(PointerEvents::BoxNone)
                .child(
                    ui_kit::body(size, move || notice.message().unwrap_or_default())
                        .flex_shrink(1.0)
                        .py(move || size.px(8.0))
                        .text_color(rgb(LIST_TEXT)),
                )
                .child(
                    view()
                        .test_id("toast-action")
                        .pointer_events(PointerEvents::Auto)
                        .accessible(true)
                        .role(AccessibilityRole::Button)
                        .label(label.clone())
                        .focusable(sports_watch)
                        .accessibility_state(move || AccessibilityState {
                            selected: notice.focused.get(),
                            ..Default::default()
                        })
                        .min_w(px(ui_kit::TOUCH))
                        .min_h(px(ui_kit::TOUCH))
                        .px(move || size.px(10.0))
                        .rounded(px(RADIUS))
                        .bg(move || {
                            if notice.focused.get() {
                                rgb(crate::theme::FOCUSED_CELL)
                            } else {
                                tint(0xFFFFFF, crate::theme::RESTING_ALPHA)
                            }
                        })
                        .items_center()
                        .justify_center()
                        .cursor(Cursor::Pointer)
                        .hover(|s| s.bg(tint(0xFFFFFF, crate::theme::RESTING_ALPHA * 2)))
                        .on_press(move || {
                            if notice.shown.get_untracked() == shown && allowed(sports_watch) {
                                perform(notice);
                            }
                        })
                        .child(
                            ui_kit::body(size, label)
                                .font_weight(crate::kit::fonts::MEDIUM)
                                .text_color(move || {
                                    rgb(if notice.focused.get() {
                                        crate::theme::FOCUSED_TEXT
                                    } else {
                                        crate::theme::FOCUSED_CELL
                                    })
                                }),
                        ),
                )
        },
    )
}

/// Shows `text` briefly at the bottom of the window the viewer is using.
pub(crate) fn notify(text: &str) {
    notify_on(ACTIVE.with(Cell::get), text);
}

/// Shows `text` briefly at the bottom of the window on `surface` (else the
/// main window's, once that window is gone).
pub(crate) fn notify_on(surface: usize, text: &str) {
    let text = text.to_owned();
    show(surface, Rc::new(move || text.clone()), None);
}

/// A handle that can retire this particular notice even if another has replaced it.
pub(crate) struct Dismissal {
    notice: Notice,
    shown: u64,
}

impl Dismissal {
    pub(crate) fn dismiss(self) {
        let Self { notice, shown } = self;
        if notice.owner.is_live() && notice.shown.get_untracked() == shown {
            batch(|| {
                notice.action.replace(None);
                notice.focused.set(false);
                notice.text.set(None);
            });
        }
    }
}

/// Shows a timed notice with a one-shot action in the initiating window.
pub(crate) fn notify_action_on(
    surface: usize,
    text: &str,
    label: &str,
    run: impl FnOnce() + 'static,
) -> Option<Dismissal> {
    let text = text.to_owned();
    notify_action_message(surface, move || text.clone(), label, run)
}

/// Keep the action and its timer while the visible label changes.
pub(crate) fn notify_action_message(
    surface: usize,
    text: impl Fn() -> String + 'static,
    label: &str,
    run: impl FnOnce() + 'static,
) -> Option<Dismissal> {
    show(
        surface,
        Rc::new(text),
        Some(Action {
            label: label.to_owned(),
            sports_watch: false,
            run: Box::new(run),
        }),
    )
}

/// The kickoff notice can be selected from the Sports hub with the remote.
pub(crate) fn notify_sports_watch(
    text: impl Fn() -> String + 'static,
    run: impl FnOnce() + 'static,
) -> Option<Dismissal> {
    show(
        0,
        Rc::new(text),
        Some(Action {
            label: crate::kit::i18n::tr("Watch").to_owned(),
            sports_watch: true,
            run: Box::new(run),
        }),
    )
}

pub(crate) fn sports_key(action: iptv_nav::Action) -> bool {
    use iptv_nav::Action;
    let Some(notice) = notice_of(0).filter(|notice| notice.owner.is_live()) else {
        return false;
    };
    if !notice
        .action
        .with(|action| action.as_ref().is_some_and(|a| a.sports_watch))
    {
        return false;
    }
    match action {
        Action::MoveDown => {
            notice.focused.set(true);
            true
        }
        Action::Select if notice.focused.get_untracked() => {
            perform(notice);
            true
        }
        Action::MoveUp | Action::Back if notice.focused.get_untracked() => {
            notice.focused.set(false);
            true
        }
        Action::MoveLeft | Action::MoveRight => {
            notice.focused.set(false);
            false
        }
        _ => false,
    }
}

fn perform(notice: Notice) {
    let action = batch(|| {
        let action = notice.action.replace(None);
        notice.focused.set(false);
        notice.text.set(None);
        action
    });
    if let Some(action) = action {
        (action.run)();
    }
}

fn show(surface: usize, text: Message, action: Option<Action>) -> Option<Dismissal> {
    announce_for_accessibility(untracked(|| text()));
    let notice = notice_of(surface).or_else(|| notice_of(0))?;
    // A layer already gone (its window closed) shows nothing more.
    let duration = if action.is_some() {
        ACTION_FOR
    } else {
        NOTICE_FOR
    };
    let shown = batch(|| {
        if !notice.text.try_set(Some(text)) {
            return None;
        }
        notice.action.replace(action);
        notice.focused.set(false);
        // An older toast with the same message must expire on its own timer.
        notice.shown.update(|n| *n = n.wrapping_add(1));
        Some(notice.shown.get_untracked())
    });
    let shown = shown?;
    // Under the layer's owner, not whatever runs now (a row that closes, a
    // task): NSH cancels the timer with its owner, so it neither stops early
    // nor writes the line after the layer is gone. Its handle is not needed.
    notice.owner.run(|| {
        drop(set_timeout(duration, move || {
            Dismissal { notice, shown }.dismiss()
        }));
    });
    Some(Dismissal { notice, shown })
}
