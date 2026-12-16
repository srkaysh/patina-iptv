//! Player panels over full-screen video for the remote (and keys), as
//! available through the info key and custom bindings: a top bar (the playing channel's
//! group; live state, sleep timer, date and time), the info card (`card`:
//! logo, number and name, badges, program, one time line, next
//! program), action cards and the legacy control strip. A channel change
//! shows a compact banner. The card's time line is the
//! only one: a replay's card shows its seek bar there. A pointer (desktop
//! mouse, tablet touch) and the default TV keys use the shared play bar
//! instead (`play_bar.rs`). State lives in `iptv_presentation::panels`; keys in `player_keys.rs`;
//! this draws them and schedules their idle deadline. Panels are views over
//! the video SurfaceView. [`status`] draws the waiting and error
//! states of `player.rs`.

use iptv_core::tracks::Kind as Track;
use iptv_presentation::capabilities::MultiviewOffer;
use iptv_presentation::panels::{Control, QUICK_ACTIONS, QuickAction, Shown};
use iptv_presentation::player_info::date_time;
use iptv_presentation::sound::delay_label;
use iptv_presentation::tracks::audio_layout_in;
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{OSD_BADGE, OSD_DETAIL, OSD_TEXT};
use crate::kit::i18n::{tr, trf};
use crate::kit::playback_words;
use crate::stores::panels::{PanelCommand, PanelsStore};
use crate::stores::player::PlayingKind;
use crate::theme::{FOCUS_ALPHA, RADIUS, RADIUS_LARGE, RESTING_ALPHA, TEXT_SECONDARY_ALPHA};
use crate::{ViewMode, tint};

mod card;
mod status;
mod words;

pub use status::status;

const WHITE: u32 = 0xFFFFFF;
/// Panel fill over video: the theme's panel color, mostly opaque.
const PANEL_ALPHA: u8 = 0xE0;

/// "Name · value", or the name alone.
fn with(name: &str, value: Option<String>) -> String {
    match value {
        Some(v) if !v.is_empty() => format!("{name} · {v}"),
        _ => name.to_owned(),
    }
}

/// The control strip's labels (ours), with the current value where the
/// reference shows one.
fn label(store: PanelsStore, control: Control) -> String {
    use Control::*;
    let hooks = store.hooks();
    match control {
        Search => tr("Search").to_owned(),
        ChannelList => tr("Channels").to_owned(),
        Recordings => tr("Recordings").to_owned(),
        Record => if (hooks.recording_active)() {
            tr("Stop recording")
        } else {
            tr("Record")
        }
        .to_owned(),
        Multiview if (hooks.multiview_detour)() => tr("Back to multiview").to_owned(),
        // Disabled with its reason (a TV at the account's limit, #279).
        Multiview => with(
            tr("Multiview"),
            match (hooks.multiview_offer)() {
                MultiviewOffer::Disabled(reason) => Some(playback_words::reason(reason).to_owned()),
                _ => None,
            },
        ),
        PictureInPicture => with(
            tr("Picture in picture"),
            (hooks.pip_disabled_reason)().map(|reason| playback_words::reason(reason).to_owned()),
        ),
        VideoTracks => {
            let f = (hooks.stream_format)();
            let playing = (f.height > 0).then(|| format!("{}p", f.height));
            with(tr("Video"), (hooks.track_summary)(Track::Video).or(playing))
        }
        AudioTracks => {
            let ch = (hooks.stream_format)().channels;
            let layout = (ch > 0).then(|| audio_layout_in(ch, crate::kit::i18n::language()));
            with(tr("Audio"), (hooks.track_summary)(Track::Audio).or(layout))
        }
        AudioOffset => with(
            tr("Audio delay"),
            Some(delay_label(
                crate::kit::i18n::language(),
                (hooks.audio_delay_ms)(),
            )),
        ),
        Captions => with(
            tr("Subtitles"),
            Some((hooks.track_summary)(Track::Text).unwrap_or_else(|| tr("Off").to_owned())),
        ),
        Scaling => with(tr("Picture size"), Some((hooks.picture_name)().into())),
        SleepTimer => with(
            tr("Sleep timer"),
            Some(
                (hooks.sleep_remaining_minutes)().map_or(tr("Off").to_owned(), |m| {
                    trf("{minutes} min", &[("minutes", m.into())])
                }),
            ),
        ),
        Favorite if (hooks.is_favorite)() => tr("★ Favorite").to_owned(),
        Favorite => tr("☆ Favorite").to_owned(),
    }
}

/// The panels as shown: hidden outside full screen and in multiview.
fn shown(store: PanelsStore) -> Shown {
    let hooks = store.hooks();
    if (hooks.mode)() == ViewMode::Fullscreen && !(hooks.multiview_open)() {
        store.shown()
    } else {
        Shown::Hidden
    }
}

/// `PointerEvents::None` while hidden: nothing in a hidden layer may say
/// `Auto` or `BoxNone` (NSH's pointer events inherit as CSS's, so either
/// would take presses through it).
fn events(hidden: bool, open: PointerEvents) -> PointerEvents {
    if hidden { PointerEvents::None } else { open }
}

pub fn layer(store: PanelsStore, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let hooks = store.hooks();
    let shown = computed(move || shown(store));
    let panel = move || kit.with_theme(|t| tint(t.background.panel, PANEL_ALPHA));
    let hidden = move || shown.get() == Shown::Hidden;
    let banner = move || shown.get() == Shown::Banner;
    let card = move || matches!(shown.get(), Shown::Info | Shown::Card);
    let cards = move || shown.get() == Shown::Card;
    let controls = move || shown.get() == Shown::Controls;
    let any_overlay = hooks.any_overlay_open.clone();
    let unverified_badge = hooks.unverified_badge.clone();
    let badge = computed(move || if banner() { None } else { unverified_badge() });
    let hide_top_bar = move || banner() || (hidden() && !badge.with(Option::is_some));
    let recorded_a = hooks.recorded_info.clone();
    let vod_a = hooks.playing_kind.clone();
    let recorded_b = hooks.recorded_info.clone();
    let vod_b = hooks.playing_kind.clone();
    let vod_title = hooks.vod_title.clone();
    let recorded_title = hooks.recorded_info.clone();
    let recorded_ch = hooks.recorded_info.clone();
    view()
        .absolute()
        .inset_0()
        .pt_safe_area()
        .px(px(32.0))
        .pb(px(24.0))
        .test_id("player-panels")
        .accessibility_elements_hidden(move || {
            (hidden() && badge.with(Option::is_none)) || any_overlay()
        })
        .opacity(move || {
            if hidden() && badge.with(Option::is_none) {
                0.0_f32
            } else {
                1.0
            }
        })
        .pointer_events(move || events(hidden(), PointerEvents::BoxNone))
        .child(
            top_bar(store, kit, panel, hidden, badge)
                .accessibility_elements_hidden(hide_top_bar)
                .opacity(move || if hide_top_bar() { 0.0_f32 } else { 1.0 }),
        )
        .child(view().flex_1().pointer_events(PointerEvents::None))
        .child(
            view()
                .gap(px(10.0))
                .pointer_events(move || events(hidden(), PointerEvents::BoxNone))
                .child(when(banner, move || card::banner(store, kit, panel)))
                .child(when(
                    move || card() && recorded_a().is_none() && vod_a() != PlayingKind::Vod,
                    move || card::info_card(store, kit, panel),
                ))
                .child(when(
                    move || card() && (recorded_b().is_some() || vod_b() == PlayingKind::Vod),
                    move || {
                        let vod_title = vod_title.clone();
                        let recorded_title = recorded_title.clone();
                        let recorded_ch = recorded_ch.clone();
                        let size = crate::kit::scale::Scale::new();
                        crate::kit::ui_kit::dialog_card_kit(kit, size, 620.0)
                            .child(crate::kit::ui_kit::title(size, move || {
                                if let Some(title) = vod_title() {
                                    return title;
                                }
                                recorded_title().map(|(title, _)| title).unwrap_or_default()
                            }))
                            .child(crate::kit::ui_kit::body(size, move || {
                                recorded_ch().map(|(_, ch)| ch).unwrap_or_default()
                            }))
                            .child(card::time_line(store, kit))
                    },
                ))
                .child(when(cards, move || quick_row(store, kit, touch, panel)))
                .child(
                    // Mounted while hidden: the strip keeps its scroll.
                    view()
                        .px(px(8.0))
                        .py(move || px(if controls() { 6.0 } else { 0.0 }))
                        .rounded(px(RADIUS_LARGE))
                        .bg(panel)
                        .test_id("player-controls")
                        .accessibility_elements_hidden(move || !controls())
                        .opacity(move || if controls() { 1.0_f32 } else { 0.0 })
                        .pointer_events(move || events(!controls(), PointerEvents::Auto))
                        .child(
                            strip(store, kit, touch, controls)
                                .h(move || px(if controls() { 44.0 } else { 0.0 })),
                        ),
                )
                .child(hint_line(store, kit, shown)),
        )
}

/// The playing channel's group at the left; live state, sleep timer, date
/// and time at the right.
fn top_bar(
    store: PanelsStore,
    kit: Kit,
    panel: impl Fn() -> Rgba + Copy + 'static,
    badge_only: impl Fn() -> bool + Copy + 'static,
    badge: Memo<Option<String>>,
) -> View {
    view()
        .test_id("player-top-bar")
        .mt(px(16.0))
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(14.0))
        .px(move || px(if badge_only() { 0.0 } else { 20.0 }))
        .py(move || px(if badge_only() { 0.0 } else { 10.0 }))
        .rounded(px(RADIUS_LARGE))
        .bg(move || if badge_only() { tint(0, 0) } else { panel() })
        .child(
            top_bar_details(store, kit)
                .accessibility_elements_hidden(badge_only)
                .opacity(move || if badge_only() { 0.0_f32 } else { 1.0 }),
        )
        .child(when(
            move || badge.with(Option::is_some),
            move || {
                text(move || badge.get().unwrap_or_default())
                    .test_id("game-unverified-tag")
                    .flex_shrink_0()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(RADIUS))
                    .bg(panel)
                    .text_size(move || crate::kit::scale::tv_hint_size(px(OSD_DETAIL)))
                    .text_color(rgb(WHITE))
            },
        ))
}

fn top_bar_details(store: PanelsStore, kit: Kit) -> View {
    let hooks = store.hooks();
    let is_paused = hooks.is_paused.clone();
    let live = move || !is_paused();
    let guide_data_group = hooks.guide_data.clone();
    let playing_channel = hooks.playing_channel.clone();
    let vod_active = hooks.playing_kind.clone();
    let recorded_info = hooks.recorded_info.clone();
    let playing_kind = hooks.playing_kind.clone();
    let live_label = live.clone();
    let live_color = live.clone();
    let live_bg = live;
    let sleep_remaining = hooks.sleep_remaining_minutes.clone();
    let guide_data_clock = hooks.guide_data.clone();
    let catalog = hooks.catalog.clone();
    let focus_now = hooks.focus_now.clone();
    view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap(px(14.0))
        .child(
            text(move || {
                guide_data_group();
                playing_channel().map_or(String::new(), |ch| card::group_of(store, ch))
            })
            .flex_1()
            .number_of_lines(1)
            .text_size(px(OSD_TEXT))
            .text_color(rgb(WHITE)),
        )
        .child(
            text(move || {
                if vod_active() == PlayingKind::Vod {
                    if live_label() {
                        tr("Video")
                    } else {
                        tr("Paused")
                    }
                } else if recorded_info().is_some() {
                    if live_label() {
                        tr("Recorded")
                    } else {
                        tr("PAUSED")
                    }
                } else {
                    match (playing_kind(), live_label()) {
                        (PlayingKind::CatchUp, true) => tr("CATCH-UP"),
                        (_, true) => tr("LIVE"),
                        (_, false) => tr("PAUSED"),
                    }
                }
            })
            .px(px(8.0))
            .py(px(2.0))
            .rounded(px(4.0))
            .text_size(px(OSD_BADGE))
            .font_weight(FontWeight::BOLD)
            .text_color(move || {
                if live_color() {
                    rgb(crate::theme::FOCUSED_TEXT)
                } else {
                    rgb(WHITE)
                }
            })
            .bg(move || {
                if live_bg() {
                    kit.with_theme(|t| rgb(t.accent.light))
                } else {
                    tint(WHITE, RESTING_ALPHA * 3)
                }
            }),
        )
        .child(
            // Sleep timer: minutes left as of the last redraw.
            text(move || {
                sleep_remaining().map_or(String::new(), |m| {
                    trf("Sleep {minutes} min", &[("minutes", m.into())])
                })
            })
            .text_size(px(OSD_DETAIL))
            .text_color(tint(WHITE, TEXT_SECONDARY_ALPHA)),
        )
        .child(
            text(move || {
                guide_data_clock();
                let s = catalog();
                let unix = iptv_core::guide::unix_of(&*s, focus_now());
                date_time(
                    unix,
                    crate::kit::clock::offset_minutes(unix),
                    crate::kit::i18n::clock_style(),
                )
            })
            .text_size(px(OSD_TEXT))
            .text_color(rgb(WHITE)),
        )
}

/// A pill button; `focused` draws the key focus, `dim` a disabled one.
fn pill(
    kit: Kit,
    touch: TouchHook,
    label: impl Fn() -> String + 'static,
    focused: impl Fn() -> bool + Clone + 'static,
    dim: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> Text {
    let focused_bg = focused.clone();
    text(label)
        .px(px(14.0))
        .py(px(8.0))
        .rounded(px(RADIUS))
        .text_size(px(OSD_DETAIL))
        .text_color(move || tint(WHITE, if dim() { 0x60 } else { 0xFF }))
        .border(px(2.0))
        .border_color(move || {
            kit.with_theme(|t| tint(t.accent.light, if focused() { 255 } else { 0 }))
        })
        .bg(move || {
            if focused_bg() {
                kit.with_theme(|t| tint(t.accent.main, FOCUS_ALPHA))
            } else {
                tint(WHITE, RESTING_ALPHA)
            }
        })
        .on_press(move || {
            touch.notify();
            press();
        })
}

/// The action cards under the info card (a pointer has the play bar,
/// `play_bar.rs`): none focused until Left or Right.
fn quick_row(
    store: PanelsStore,
    kit: Kit,
    touch: TouchHook,
    panel: impl Fn() -> Rgba + Copy + 'static,
) -> impl IntoElement {
    view()
        .test_id("player-actions")
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(10.0))
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(RADIUS_LARGE))
        .bg(panel)
        .children(QUICK_ACTIONS.iter().enumerate().map(move |(i, action)| {
            let action = *action;
            // Multiview only where the strip offers it (`offered`).
            let offered = move || store.panels_snapshot().offers_quick(action);
            when(offered, move || quick_card(store, kit, touch, i, action))
        }))
        .self_start()
}

/// Action card `i` of [`QUICK_ACTIONS`].
fn quick_card(
    store: PanelsStore,
    kit: Kit,
    touch: TouchHook,
    i: usize,
    action: QuickAction,
) -> impl IntoElement {
    let hooks = store.hooks();
    let keys_shown = hooks.keys_shown.clone();
    let focused = move || keys_shown() && store.is_quick_focused(i);
    let multiview_detour = hooks.multiview_detour.clone();
    let is_favorite = hooks.is_favorite.clone();
    let multiview_available = hooks.multiview_available.clone();
    let press_quick = hooks.press_quick.clone();
    let multiview_offer = hooks.multiview_offer.clone();
    pill(
        kit,
        touch,
        move || words::quick_label(action, is_favorite(), multiview_detour()).to_owned(),
        focused,
        move || action == QuickAction::Multiview && !multiview_available(),
        move || {
            store.command(PanelCommand::FocusQuick(i));
            press_quick(action);
        },
    )
    // Why a dimmed Multiview cannot open, said on focus (#279).
    .optional_accessibility_description(move || {
        (action == QuickAction::Multiview)
            .then(|| match multiview_offer() {
                MultiviewOffer::Disabled(why) => Some(playback_words::reason(why)),
                _ => None,
            })
            .flatten()
            .map(SharedString::from)
    })
}

/// What the keys do now, under the panels (keys only).
fn hint_line(store: PanelsStore, kit: Kit, shown: Memo<Shown>) -> impl IntoElement {
    let hooks = store.hooks();
    let keys_shown = hooks.keys_shown.clone();
    let playing_kind = hooks.playing_kind.clone();
    let seek_keys_choice = hooks.seek_keys_choice.clone();
    let words = move || {
        if !keys_shown() {
            return "";
        }
        let focused = store.panels_snapshot().quick.is_some();
        // Catch-up only, unlike the seek keys (`player_keys::remap`), which
        // seek in every replay: kept as found, see the pilot report.
        let replay = playing_kind() == PlayingKind::CatchUp;
        let seek = replay.then(|| seek_keys_choice());
        words::hint(crate::kit::input::PROFILE, shown.get(), focused, seek)
    };
    let words_hidden = words.clone();
    let words_opacity = words.clone();
    text(words)
        .px(px(8.0))
        .rounded(px(RADIUS))
        .bg(move || kit.with_theme(|t| tint(t.background.panel, PANEL_ALPHA)))
        .text_size(px(OSD_DETAIL))
        .text_color(tint(WHITE, TEXT_SECONDARY_ALPHA))
        .accessibility_elements_hidden(move || words_hidden().is_empty())
        .opacity(move || {
            if words_opacity().is_empty() {
                0.0_f32
            } else {
                1.0
            }
        })
        .pointer_events(PointerEvents::None)
}

/// The control strip: a horizontal list of the controls offered here
/// that keeps the focused control on screen.
fn strip(
    store: PanelsStore,
    kit: Kit,
    touch: TouchHook,
    open: impl Fn() -> bool + Copy + 'static,
) -> List {
    let list = element_ref();
    let focus = computed(move || {
        let p = store.panels_snapshot();
        p.controls().position(|c| c == p.focused()).unwrap_or(0)
    });
    effect(move || {
        let at = focus.get();
        if open() {
            list.scroll_to_index(at as u32, percentage(0.5), px(0.0), true);
        }
    });
    let count = computed(move || store.panels_snapshot().controls().count());
    nsh_core::element::list(count, move |at| {
        let hooks = store.hooks();
        let keys_shown = hooks.keys_shown.clone();
        let control_enabled = hooks.control_enabled.clone();
        let press_control = hooks.press_control.clone();
        // A recycled cell takes another row: read its index each time.
        let control = computed(move || {
            let index = at.index();
            store.panels_snapshot().controls().nth(index)
        });
        let focused = move || {
            keys_shown()
                && store
                    .focused_strip_control()
                    .is_some_and(|focused| control.get() == Some(focused))
        };
        pill(
            kit,
            touch,
            move || control.get().map(|c| label(store, c)).unwrap_or_default(),
            focused,
            move || !control.get().is_some_and(|c| control_enabled(c)),
            move || {
                let Some(control) = control.get_untracked() else {
                    return;
                };
                store.command(PanelCommand::FocusControl(control));
                press_control(control);
            },
        )
        .mr(px(10.0))
    })
    .horizontal()
    .estimated_item_size(px(170.0))
    .element_ref(&list)
}
