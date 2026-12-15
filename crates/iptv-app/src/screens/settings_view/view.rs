//! Pure view for the settings screen: pages on the left, rows on the right,
//! focused row description below, and editors over it (`editors`).

use nsh_core::Checked;
use nsh_core::prelude::*;

use super::{DIM_ALPHA, PANEL_ALPHA, WHITE, editors};
use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{LIST_ITEM, SANS, SECTION};
use crate::kit::i18n::{tr, trf};
use crate::kit::list_rows::{self, Mark, ROW, ROW_TWO};
use crate::kit::scale::Scale;
use crate::kit::settings_words as words;
use crate::kit::ui_kit::{self, HEADING_ROW};
use crate::stores::settings_screen::{
    EditorAction, PlaylistControl, SettingsRowKind, SettingsRowView, SettingsStore, VpnAction,
};
use crate::theme::{
    ERROR, ERROR_FOCUSED, LIST_TEXT, TEXT_DISABLED_ALPHA, VPN_CONNECTED, VPN_CONNECTED_FOCUSED,
};
use crate::tint;

const PANEL_W: f32 = 860.0;
const PAGES_W: f32 = 230.0;
/// Help keeps four lines at the same app/system text scale as its label.
const FOOTER_H: f32 = 72.0;

pub(super) fn secondary() -> Rgba {
    ui_kit::secondary()
}

/// The settings screen.
pub(crate) fn layer(
    store: SettingsStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + 'static,
) -> impl IntoElement {
    let size = Scale::new();
    view()
        .test_id("settings-layer")
        .accessibility_elements_hidden(covered)
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .child(when(
            move || store.is_open(),
            move || screen(store, kit, touch, size),
        ))
        .child(when(
            move || !store.is_open() && store.vpn_overlay().1.is_some(),
            move || vpn_blocked_banner(store, kit, touch, size),
        ))
}

fn vpn_blocked_banner(
    store: SettingsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
) -> impl IntoElement {
    let focused = move |idx: u8| kit.keys_shown() && store.vpn_overlay().1 == Some(idx);
    view()
        .test_id("vpn-blocked-banner")
        .absolute()
        .left(move || size.px(20.0))
        .right(move || size.px(20.0))
        .bottom(move || size.px(24.0))
        .items_center()
        .pointer_events(PointerEvents::BoxNone)
        .child(
            ui_kit::card_kit(kit, size, 860.0)
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(move || size.px(12.0))
                .border(px(1.5))
                .border_color(rgb(ERROR))
                .bg(move || rgb(kit.with_theme(|t| t.background.alt)))
                .child(
                    view()
                        .flex_1()
                        .min_w(move || size.px(220.0))
                        .gap(move || size.px(4.0))
                        .child(
                            ui_kit::body(size, move || tr("✕ Playback paused — VPN disconnected"))
                                .text_color(rgb(ERROR)),
                        )
                        .child(ui_kit::caption(size, move || {
                            tr("Traffic is paused to prevent leaks.")
                        })),
                )
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(move || size.px(10.0))
                        .child(ui_kit::button_kit(
                            kit,
                            touch,
                            size,
                            move || tr("Switch server"),
                            move || focused(0),
                            move || {
                                store.editor_action(EditorAction::Vpn(
                                    VpnAction::OpenBlockedSwitchServer,
                                ))
                            },
                        ))
                        .child(ui_kit::button_kit(
                            kit,
                            touch,
                            size,
                            move || tr("Retry"),
                            move || focused(1),
                            move || store.editor_action(EditorAction::Vpn(VpnAction::RetryNow)),
                        ))
                        .child(ui_kit::button_kit(
                            kit,
                            touch,
                            size,
                            move || tr("Turn off VPN"),
                            move || focused(2),
                            move || store.editor_action(EditorAction::Vpn(VpnAction::TurnOffVpn)),
                        ))
                        .child(ui_kit::button_kit(
                            kit,
                            touch,
                            size,
                            move || tr("VPN settings"),
                            move || focused(3),
                            move || {
                                store.editor_action(EditorAction::Vpn(VpnAction::OpenVpnSettings))
                            },
                        )),
                ),
        )
}

fn screen(store: SettingsStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let rows = computed(move || store.rows_view());
    let editing = computed(move || store.vpn_overlay().0.is_some());
    let shown = computed(move || store.shown_pages());
    effect(move || {
        shown.with(|_| ());
        untracked(|| store.refresh_screen());
    });
    view()
        .test_id("settings-screen")
        .absolute()
        .inset_0()
        .flex_row()
        .child(
            view()
                .flex_1()
                .accessibility_elements_hidden(move || editing.get())
                .bg(tint(0x000000, 0x90))
                .on_press(move || {
                    touch.notify();
                    store.close();
                }),
        )
        .child(
            view()
                .test_id("settings-content")
                .accessibility_elements_hidden(move || editing.get())
                .w(move || size.px(PANEL_W))
                .max_w(percentage(0.92))
                .pt_safe_area()
                .px(move || size.px(20.0))
                .py(move || size.px(16.0))
                .gap(move || size.px(10.0))
                .bg(move || rgb(kit.with_theme(|t| t.background.panel)))
                .child(header(store, kit, touch, size))
                .child(
                    view()
                        .flex_1()
                        .flex_row()
                        .gap(move || size.px(14.0))
                        .child(pages(store, kit, touch, size))
                        .child(rows_list(store, kit, touch, rows, size)),
                )
                .child(footer(store, size)),
        )
        .child(when(
            move || editing.get(),
            move || editors::layer(store, kit, touch),
        ))
}

fn header(store: SettingsStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(move || size.px(16.0))
        .child(ui_kit::title(size, move || tr("Settings")))
        .child(
            ui_kit::caption(size, move || store.hint(kit.keys_shown()))
                .flex_1()
                .number_of_lines(1),
        )
        .child(when(
            move || kit.back_controls(),
            move || {
                ui_kit::button_kit(
                    kit,
                    touch,
                    size,
                    move || tr("Close"),
                    || false,
                    move || store.close(),
                )
            },
        ))
}

fn pages(store: SettingsStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let list = element_ref();
    let state = computed(move || store.pages_view());
    let chosen = computed(move || state.with(|(_, idx, _)| *idx));
    effect(move || {
        if let Some(i) = chosen.get() {
            list.scroll_to_index(i as u32, percentage(0.5), px(0.0), false);
        }
    });
    let entry = move |at: Position| {
        let page = move || state.with(|(pages, _, _)| pages.get(at.index()).copied());
        let is_chosen = move || chosen.get() == Some(at.index());
        let focused = move || {
            kit.keys_shown() && is_chosen() && state.with(|(_, _, pane_focused)| *pane_focused)
        };
        let mark = move || Mark::of(focused(), is_chosen());
        list_rows::row(size, ROW, mark)
            .role(AccessibilityRole::Tab)
            .accessible(true)
            .label(move || page().map_or("", |p| words::page(p.key)))
            .accessibility_state(move || AccessibilityState {
                selected: is_chosen(),
                ..Default::default()
            })
            .on_press(move || {
                touch.notify();
                store.tap_page(at.index());
            })
            .child(
                list_rows::name(size, move || page().map_or("", |p| words::page(p.key)))
                    .text_color(move || match mark() {
                        Mark::Focused => Mark::Focused.text(),
                        Mark::Current => rgb(kit.with_theme(|t| t.accent.light)),
                        Mark::Plain if page().is_some_and(|p| p.lit) => rgb(LIST_TEXT),
                        Mark::Plain => tint(WHITE, DIM_ALPHA),
                    }),
            )
    };
    nsh_core::element::list(move || state.with(|(pages, _, _)| pages.len()), entry)
        .keys(move || state.with(|(pages, _, _)| pages.iter().map(|p| p.key).collect::<Vec<_>>()))
        .estimated_item_size(list_rows::pitch(size, ROW))
        .element_ref(&list)
        .w(move || size.px(PAGES_W))
        .max_w(percentage(0.42))
}

fn rows_list(
    store: SettingsStore,
    kit: Kit,
    touch: TouchHook,
    rows: Memo<Vec<SettingsRowView>>,
    size: Scale,
) -> impl IntoElement {
    let list = element_ref();
    let focused_row = computed(move || store.focused_row());
    let focused_control = computed(move || focused_row.get().and_then(|(_, control)| control));
    let focused_index = computed(move || {
        focused_row
            .get()
            .and_then(|(id, _)| rows.with(|r| r.iter().position(|row| row.id == Some(id))))
    });
    effect(move || {
        if let Some(i) = focused_index.get()
            && kit.keys_shown()
        {
            list.scroll_to_index(i as u32, percentage(0.5), px(0.0), false);
        }
    });
    let page = computed(move || {
        let first = rows.with(|items| items.first().and_then(|row| row.id));
        (store.current_page_key(), first)
    });
    effect(move || {
        page.get();
        list.scroll_to_index(0, percentage(0.0), px(0.0), false);
    });
    nsh_core::element::list(
        move || rows.with(Vec::len),
        move |at| {
            // Keep a press through metadata updates, but retire the whole
            // interactive row if the slot starts showing a different playlist.
            each(
                move || {
                    rows.with(|rows| {
                        rows.get(at.index())
                            .cloned()
                            .into_iter()
                            .collect::<Vec<_>>()
                    })
                },
                playlist_key,
                move |rendered, _| {
                    let current = move || {
                        let row = rendered.try_get()?;
                        rows.with(|rows| {
                            let now = rows.get(at.index())?;
                            (now.id == row.id && playlist_key(now) == playlist_key(&row))
                                .then_some(row)
                        })
                    };
                    row_view(
                        store,
                        kit,
                        touch,
                        rendered,
                        current,
                        at,
                        focused_index,
                        focused_control,
                        size,
                    )
                },
            )
        },
    )
    .estimated_item_size(list_rows::pitch(size, ROW))
    .element_ref(&list)
    .flex_1()
}

fn playlist_key(row: &SettingsRowView) -> Option<(i64, String)> {
    match &row.kind {
        SettingsRowKind::Playlist {
            id, incarnation, ..
        } => Some((*id, incarnation.clone()?)),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn row_view(
    store: SettingsStore,
    kit: Kit,
    touch: TouchHook,
    rendered: ReadSignal<SettingsRowView>,
    current: impl Fn() -> Option<SettingsRowView> + Copy + 'static,
    at: Position,
    focused_index: Memo<Option<usize>>,
    focused_control: Memo<Option<PlaylistControl>>,
    size: Scale,
) -> impl IntoElement {
    let row = move || rendered.try_get();
    let heading = move || row().is_some_and(|r| r.kind == SettingsRowKind::Heading);
    let lit = move || row().is_some_and(|r| r.lit);
    let focused = move || kit.keys_shown() && focused_index.get() == Some(at.index());
    let playlist = move || match row().map(|r| r.kind) {
        Some(SettingsRowKind::Playlist { id, enabled, .. }) => Some((id, enabled)),
        _ => None,
    };
    let mark = move || {
        Mark::of(
            focused()
                && matches!(
                    focused_control.get(),
                    None | Some(PlaylistControl::Visibility)
                ),
            false,
        )
    };
    let open_actions = move || {
        touch.notify();
        if let Some(row) = current() {
            store.hold_row(&row);
        }
    };
    let title = move || row().map_or_else(String::new, |r| r.title);
    let note = move || row().map_or_else(String::new, |r| r.note);
    let value = move || row().map_or_else(String::new, |r| r.value);
    let swatch = move || row().and_then(|r| r.swatch);
    let pitch = move || match row() {
        Some(r) if r.kind == SettingsRowKind::Heading => HEADING_ROW,
        Some(r) if r.note.is_empty() => ROW,
        None => ROW,
        _ => ROW_TWO,
    };
    let content = list_rows::row_with(size, pitch, mark)
        .flex_1()
        .role(move || match row().map(|r| r.kind) {
            Some(SettingsRowKind::Heading) => AccessibilityRole::Header,
            Some(SettingsRowKind::Playlist { .. }) => AccessibilityRole::Checkbox,
            Some(SettingsRowKind::Switch { .. }) => AccessibilityRole::Switch,
            _ => AccessibilityRole::Button,
        })
        .accessible(true)
        .label(move || {
            [title(), value(), note()]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
        })
        .accessibility_state(move || {
            let checked = |on: bool| Some(if on { Checked::True } else { Checked::False });
            match row() {
                None => AccessibilityState::default(),
                Some(r) => match r.kind {
                    SettingsRowKind::Heading => AccessibilityState::default(),
                    SettingsRowKind::Playlist { enabled, .. } => AccessibilityState {
                        checked: checked(enabled),
                        ..Default::default()
                    },
                    SettingsRowKind::Switch { on } => AccessibilityState {
                        disabled: !r.lit,
                        checked: checked(on),
                        ..Default::default()
                    },
                    SettingsRowKind::Button => AccessibilityState {
                        disabled: !r.lit,
                        ..Default::default()
                    },
                },
            }
        })
        .flex_row()
        .items_center()
        .justify_start()
        .gap(move || size.px(12.0))
        .on_press(move || {
            touch.notify();
            if let Some(row) = current() {
                store.press_row(&row, None);
            }
        })
        .on_long_press(open_actions)
        .on_context_menu(move |_: &nsh_core::ContextMenuEvent| open_actions())
        .child(ui_kit::playlist_checkbox_kit(
            kit,
            size,
            move || playlist().is_some(),
            move || playlist().is_some_and(|(_, enabled)| enabled),
            mark,
        ))
        .child(
            view()
                .flex_1()
                .child(
                    list_rows::name(size, title)
                        .pt(move || size.px(if heading() { 8.0 } else { 0.0 }))
                        .text_size(move || {
                            size.text_px(if heading() { SECTION } else { LIST_ITEM })
                        })
                        .text_color(move || match (heading(), mark(), lit()) {
                            (true, _, _) => secondary(),
                            (false, Mark::Focused, true) => Mark::Focused.text(),
                            (false, Mark::Focused, false) => Mark::Focused.disabled(),
                            (false, _, true) => rgb(LIST_TEXT),
                            (false, _, false) => tint(WHITE, DIM_ALPHA),
                        }),
                )
                .child(when(
                    move || !note().is_empty(),
                    move || ui_kit::detail(size, note).text_color(move || mark().secondary()),
                )),
        )
        .child(
            view()
                .w(move || size.px(16.0))
                .h(move || size.px(16.0))
                .rounded(px(3.0))
                .border(px(1.0))
                .border_color(move || mark().text())
                .bg(move || swatch().map_or(tint(WHITE, 0), rgb))
                .opacity(move || if swatch().is_some() { 1.0_f32 } else { 0.0 }),
        )
        .child(list_rows::second(size, value, SANS).text_color(move || {
            let v = value();
            if v.starts_with('✓') {
                return match mark() {
                    Mark::Focused => rgb(VPN_CONNECTED_FOCUSED),
                    _ => rgb(VPN_CONNECTED),
                };
            }
            if v.starts_with('✕') {
                return match mark() {
                    Mark::Focused => rgb(ERROR_FOCUSED),
                    _ => rgb(ERROR),
                };
            }
            match (mark(), lit()) {
                (Mark::Focused, true) => Mark::Focused.text(),
                (_, true) => rgb(kit.with_theme(|t| t.accent.light)),
                (Mark::Focused, false) => Mark::Focused.disabled(),
                (_, false) => tint(WHITE, TEXT_DISABLED_ALPHA),
            }
        }));
    view().flex_row().items_center().child(content).child(when(
        move || playlist().is_some(),
        move || {
            let side = move || size.whole(32.0);
            let inset = move || px((ui_kit::TOUCH - side()) / 2.0);
            let button = move |control, icon, label: fn(&str) -> String| {
                let focused = move || focused() && focused_control.get() == Some(control);
                ui_kit::round_button(
                    side,
                    move || {
                        if focused() {
                            Mark::Focused.bg()
                        } else {
                            tint(kit.with_theme(|t| t.background.panel), PANEL_ALPHA)
                        }
                    },
                    move || {
                        if focused() {
                            Mark::Focused.text()
                        } else {
                            rgb(WHITE)
                        }
                    },
                    icon,
                    move || label(&title()),
                    move || {
                        touch.notify();
                        if let Some(row) = current() {
                            store.press_row(&row, Some(control));
                        }
                    },
                )
                .accessibility_state(move || AccessibilityState {
                    selected: focused(),
                    ..Default::default()
                })
                .mx(inset)
            };
            view()
                .flex_row()
                .items_center()
                .child(button(
                    PlaylistControl::More,
                    ui_kit::icons::Icon::More,
                    |name| trf("More options for {name}", &[("name", name.into())]),
                ))
                .child(
                    button(
                        PlaylistControl::Delete,
                        ui_kit::icons::Icon::Trash,
                        |name| trf("Delete “{name}”", &[("name", name.into())]),
                    )
                    .test_id("settings-delete-playlist"),
                )
        },
    ))
}

fn footer(store: SettingsStore, size: Scale) -> impl IntoElement {
    ui_kit::body(size, move || store.footer_text())
        .test_id("settings-help")
        .h(move || px(size.of(FOOTER_H) * store.text_factor().max(1.0)))
        .flex_shrink_0()
        .px(move || size.px(4.0))
        .number_of_lines(4)
}
