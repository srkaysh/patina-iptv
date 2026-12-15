//! Pure view for the full-screen player's channel list overlay / preview panel.
//!
//! State and actions live in [`crate::stores::channels_list::ChannelsListStore`].
//! The video stays the one persistent layer: preview mode only changes its
//! rectangle (`ChannelsListStore::preview_rect`).

use iptv_presentation::channel_list::ListPane;
use iptv_presentation::guide::timeline::Threshold;
use iptv_presentation::lists::ALL;
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{CONDENSED, HEADER_TIMES, MEDIUM, SANS, SECTION, TITLE};
use crate::kit::i18n::{tr, trf};
use crate::kit::layout::ListPanel;
use crate::kit::list_rows::{self, INSET, Mark, ROW, ROW_TWO};
use crate::kit::scale::Scale;
use crate::stores::channels_list::{ChannelsListStore, EntryTarget};
use crate::theme::BRIGHT_TEXT;
use crate::tint;

const PANEL_ALPHA: u8 = 0xE0;
const GROUP_MORE: f32 = 28.0;
const MORE: f32 = 32.0;

fn panel_now(store: ChannelsListStore) -> ListPanel {
    store.panel(
        crate::kit::viewport::size().width.0,
        crate::kit::scale::now(),
    )
}

fn over_video(store: ChannelsListStore) -> bool {
    let w = crate::kit::viewport::size();
    store.is_open()
        && store
            .preview_rect(w.width.0, crate::kit::scale::now)
            .is_none()
}

fn back_bg(kit: Kit) -> impl Fn() -> Rgba + Copy + 'static {
    move || tint(kit.with_theme(|t| t.background.panel), PANEL_ALPHA)
}

fn watch_drags<E: Interactive>(list: E, store: ChannelsListStore) -> E {
    let watch = stored(Threshold::default());
    list.on_touch(move |e: &nsh_core::TouchEvent| {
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
                store.on_drag();
            }
        }
    })
}

pub(crate) fn layer(store: ChannelsListStore, kit: Kit, touch: TouchHook) -> impl IntoElement {
    let open = move || store.is_open();
    let state = move || store.state();
    let overlay = move || over_video(store);
    let groups = move || state().is_some_and(|c| c.pane == ListPane::Groups);
    let row_focus = computed(move || state().map(|c| (c.row, c.pane == ListPane::Channels)));
    let entry_focus = computed(move || state().map(|c| (c.entry, c.pane == ListPane::Groups)));
    let rows = element_ref();
    let entries = element_ref();
    effect(move || {
        if let Some((i, _)) = row_focus.get() {
            rows.scroll_to_index(i as u32, percentage(0.5), px(0.0), false);
        }
    });
    effect(move || {
        if let Some((entry, _)) = entry_focus.get()
            && let Some(position) = store.visible_entries().position(entry)
        {
            entries.scroll_to_index(position as u32, percentage(0.5), px(0.0), false);
        }
    });
    let panel = move || {
        let alpha = if overlay() { PANEL_ALPHA } else { 0xFF };
        tint(kit.with_theme(|t| t.background.panel), alpha)
    };
    let size = Scale::new();
    let heading = move |s: Box<dyn Fn() -> String>| {
        list_rows::small(size, s, SECTION)
            .px(move || size.px(INSET))
            .py(px(10.0))
            .number_of_lines(1)
    };
    let groups_column = view()
        .test_id("channel-list-groups")
        .accessibility_elements_hidden(move || !groups())
        .w(move || {
            px(if groups() {
                panel_now(store).groups
            } else {
                0.0
            })
        })
        .opacity(move || if groups() { 1.0_f32 } else { 0.0 })
        .overflow_hidden()
        .pt_safe_area()
        .py(px(16.0))
        .bg(panel)
        .child(heading(Box::new(|| tr("Groups").to_owned())).px(move || size.px(INSET + 8.0)))
        .child(
            list(
                move || store.visible_entries().len(),
                move |at| {
                    each(
                        move || store.entry_row(at.index()).into_iter().collect::<Vec<_>>(),
                        |(target, _)| target.clone(),
                        move |rendered, _| {
                            entry_row(store, kit, touch, at, entry_focus, size, rendered)
                        },
                    )
                },
            )
            .estimated_item_size(list_rows::pitch(size, ROW))
            .element_ref(&entries)
            .flex_1(),
        );
    let channels_column = watch_drags(view(), store)
        .test_id("channel-list")
        .w(move || px(panel_now(store).list))
        .pt_safe_area()
        .px(px(12.0))
        .py(px(16.0))
        .bg(panel)
        .child(
            heading(Box::new(move || {
                if groups() || store.visible_entries().is_empty() {
                    store.list_name()
                } else {
                    format!("◂  {}", store.list_name())
                }
            }))
            .on_press(move || {
                touch.notify();
                store.open_groups_column();
            }),
        )
        .child(when(
            move || store.list_len() == 0,
            move || heading(Box::new(move || store.empty_text())),
        ))
        .child(
            list(
                move || store.list_len(),
                move |at| {
                    // A recycled position can outlive the press that started on it.
                    // Replace the interactive subtree only when its channel changes.
                    each(
                        move || {
                            store
                                .channel_target(at.index())
                                .into_iter()
                                .collect::<Vec<_>>()
                        },
                        |target| (target.key.clone(), target.identity.clone()),
                        move |rendered, _| {
                            let current = move || {
                                let shown = rendered.try_get()?;
                                let row = at.index();
                                (store.is_open_untracked() && store.channel_target(row)? == shown)
                                    .then_some(row)
                            };
                            channel_row(store, kit, touch, at, row_focus, size, current)
                        },
                    )
                },
            )
            .estimated_item_size(list_rows::pitch(size, ROW_TWO))
            .element_ref(&rows)
            .on_scroll_drag_start(move |_: &Point<Points>| store.on_drag())
            .flex_1(),
        );
    // Mounted while closed: no view in it may say `PointerEvents::Auto`
    // (NSH's pointer events inherit as CSS's, so one would take presses
    // through the closed layer's `None`); in the open layer's `BoxNone`
    // they take presses by default.
    view()
        .test_id("channel-list-layer")
        .absolute()
        .inset_0()
        .flex_row()
        .accessibility_elements_hidden(move || store.is_accessibility_hidden())
        .opacity(move || if open() { 1.0_f32 } else { 0.0 })
        .pointer_events(move || {
            if open() {
                PointerEvents::BoxNone
            } else {
                PointerEvents::None
            }
        })
        .child(groups_column)
        .child(channels_column)
        .child(
            view()
                .test_id("channel-list-beside")
                .flex_1()
                .on_press(move || {
                    touch.notify();
                    store.close();
                })
                .child(when(move || !overlay(), move || preview_info(store, size))),
        )
}

fn entry_row(
    store: ChannelsListStore,
    kit: Kit,
    touch: TouchHook,
    at: Position,
    focus: Memo<Option<(usize, bool)>>,
    size: Scale,
    rendered: ReadSignal<(EntryTarget, String)>,
) -> impl IntoElement {
    let visible = move || rendered.try_get().map(|(target, _)| target.entry);
    let name = move || {
        rendered
            .try_get()
            .map_or_else(String::new, |(_, name)| name)
    };
    let selected = move || {
        let (shown, _) = rendered.try_get()?;
        (store.is_open_untracked() && store.entry_row(at.index())?.0 == shown)
            .then_some(shown.entry)
    };
    let entry = move || visible().unwrap_or(ALL);
    let current = move || visible() == Some(store.current_entry());
    let focused = move || {
        kit.keys_shown() && visible().is_some_and(|entry| focus.get() == Some((entry, true)))
    };
    let open_options = move || {
        touch.notify();
        if let Some(entry) = selected() {
            store.open_group_options(entry);
        }
    };
    let mark = move || Mark::of(focused(), current());
    list_rows::row(size, ROW, mark)
        .role(AccessibilityRole::Tab)
        .label(move || name().trim_start().to_owned())
        .accessibility_state(move || AccessibilityState {
            selected: current(),
            ..Default::default()
        })
        .mx(px(8.0))
        .on_press(move || {
            touch.notify();
            if let Some(entry) = selected() {
                store.tap_entry(entry);
            }
        })
        .on_long_press(open_options)
        .on_context_menu(move |_: &nsh_core::ContextMenuEvent| open_options())
        .child(
            list_rows::name(size, name)
                .text_color(move || mark().text())
                .mr(move || {
                    px(group_more_room(
                        store,
                        kit,
                        current() && !store.is_picking_multiview(),
                        entry(),
                    ))
                }),
        )
        .child(group_more(
            store,
            kit,
            open_options,
            size,
            entry,
            current,
            move || !store.is_picking_multiview(),
            move || name().trim_start().to_owned(),
        ))
}

#[allow(clippy::too_many_arguments)]
fn group_more(
    store: ChannelsListStore,
    kit: Kit,
    open_options: impl Fn() + Copy + 'static,
    size: Scale,
    entry: impl Fn() -> usize + Copy + 'static,
    current: impl Fn() -> bool + Copy + 'static,
    allowed: impl Fn() -> bool + Copy + 'static,
    name: impl Fn() -> String + 'static,
) -> impl IntoElement {
    let name = std::rc::Rc::new(name);
    when(
        move || current() && allowed() && !kit.keys_shown() && store.has_group_options(entry()),
        move || {
            view()
                .absolute()
                .top(px(0.0))
                .bottom(px(0.0))
                .right(move || size.px(4.0))
                .justify_center()
                .child(
                    crate::kit::ui_kit::round_more(
                        || GROUP_MORE,
                        back_bg(kit),
                        {
                            let name = name.clone();
                            move || {
                                let name = name();
                                trf("More options for {name}", &[("name", name.as_str().into())])
                            }
                        },
                        open_options,
                    )
                    .test_id("group-more"),
                )
        },
    )
}

fn group_more_room(store: ChannelsListStore, kit: Kit, shown: bool, entry: usize) -> f32 {
    if shown && !kit.keys_shown() && store.has_group_options(entry) {
        GROUP_MORE + 4.0
    } else {
        0.0
    }
}

fn channel_row(
    store: ChannelsListStore,
    kit: Kit,
    touch: TouchHook,
    at: Position,
    focus: Memo<Option<(usize, bool)>>,
    size: Scale,
    current: impl Fn() -> Option<usize> + Copy + 'static,
) -> impl IntoElement {
    let open_menu = move || {
        touch.notify();
        if let Some(row) = current() {
            store.open_channel_menu_for_row(row);
        }
    };
    let entry = computed(move || store.channel_row(at.index()));
    let focus = move || focus.get().filter(|f| f.0 == at.index());
    let focused = move || kit.keys_shown() && focus().is_some_and(|f| f.1);
    let resting = move || focus().is_some_and(|f| !f.1);
    let is_selected = move || focus().is_some();
    let mark = move || Mark::of(focused(), resting());
    list_rows::row(size, ROW_TWO, mark)
        .role(AccessibilityRole::Row)
        .accessibility_state(move || AccessibilityState {
            selected: is_selected(),
            ..Default::default()
        })
        .on_press(move || {
            touch.notify();
            if let Some(row) = current() {
                store.tap_row(row);
            }
        })
        .on_long_press(open_menu)
        .on_context_menu(move |_: &nsh_core::ContextMenuEvent| open_menu())
        .flex_row()
        .items_center()
        .child(when(
            move || store.is_open() && store.show_channel_logos(),
            move || {
                image(crate::kit::content_image::source(move || {
                    store.channel_logo(at.index())
                }))
                .test_id("player-channel-logo")
                .accessibility_elements_hidden(true)
                .w(move || size.px(40.0))
                .h(move || size.px(36.0))
                .mr(move || size.px(8.0))
                .flex_shrink_0()
                .object_fit(ResizeMode::Contain)
            },
        ))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .mr(move || px(more_room(store, kit)))
                .child(
                    list_rows::name(size, move || {
                        entry.with(|e| e.as_ref().map_or_else(String::new, |e| e.heading.clone()))
                    })
                    .text_color(move || mark().text()),
                )
                .child(
                    list_rows::second(
                        size,
                        move || {
                            entry
                                .with(|e| e.as_ref().map_or_else(String::new, |e| e.detail.clone()))
                        },
                        CONDENSED,
                    )
                    .text_color(move || mark().secondary()),
                ),
        )
        .child(when(
            move || more_shown(store, kit) && entry.with(Option::is_some),
            move || {
                view()
                    .absolute()
                    .top(px(0.0))
                    .bottom(px(0.0))
                    .right(move || size.px(INSET))
                    .justify_center()
                    .child(
                        crate::kit::ui_kit::round_more(
                            || MORE,
                            back_bg(kit),
                            move || {
                                let channel = entry.with(|e| {
                                    e.as_ref()
                                        .map_or_else(String::new, |e| e.channel_name.clone())
                                });
                                trf(
                                    "More options for {channel}",
                                    &[("channel", channel.as_str().into())],
                                )
                            },
                            open_menu,
                        )
                        .test_id("channel-list-more"),
                    )
            },
        ))
}

fn more_shown(store: ChannelsListStore, kit: Kit) -> bool {
    store.is_open() && !kit.keys_shown() && !store.is_picking_multiview()
}

fn more_room(store: ChannelsListStore, kit: Kit) -> f32 {
    if more_shown(store, kit) {
        MORE + 8.0
    } else {
        0.0
    }
}

fn preview_info(store: ChannelsListStore, size: Scale) -> impl IntoElement {
    let info = computed(move || store.preview_info());
    let top = move || {
        let w = crate::kit::viewport::size();
        store
            .preview_rect(w.width.0, crate::kit::scale::now)
            .map_or(0.0, |r| r.1 + r.3 + 20.0)
    };
    view()
        .pt(move || px(top()))
        .px(px(40.0))
        .gap(px(6.0))
        .pointer_events(PointerEvents::None)
        .child(list_rows::small(
            size,
            move || {
                info.with(|i| {
                    i.as_ref()
                        .map_or_else(String::new, |i| i.channel_line.clone())
                })
            },
            HEADER_TIMES,
        ))
        .child(
            text(move || info.with(|i| i.as_ref().map_or_else(String::new, |i| i.title.clone())))
                .font_family(SANS)
                .font_weight(MEDIUM)
                .text_size(move || size.text_px(TITLE))
                .text_color(rgb(BRIGHT_TEXT)),
        )
        .child(
            text(move || info.with(|i| i.as_ref().map_or_else(String::new, |i| i.times.clone())))
                .font_family(SANS)
                .text_size(move || size.text_px(HEADER_TIMES))
                .text_color(rgb(BRIGHT_TEXT)),
        )
}
