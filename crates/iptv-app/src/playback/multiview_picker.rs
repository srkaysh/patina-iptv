//! Search and groups in one channel picker over the multiview session.
//! The portable picker owns selection, filtering and remote focus; the
//! guide's list and the persistent player surfaces stay in place.

use std::rc::Rc;

use iptv_core::guide::Schedule;
use iptv_presentation::channel_picker::{ChannelPicker, Pane};
use iptv_presentation::lists::{ListId, VisibleEntries};
use nsh_base::input;
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::CONDENSED;
use crate::kit::i18n::{tr, trf};
use crate::kit::list_rows::{self, Mark, ROW, ROW_TWO};
use crate::kit::listing_labels::{
    browser_entry_name, entry_name, playlist_arrow, playlist_expanded,
};
use crate::kit::scale::Scale;
use crate::kit::ui_kit;
use crate::stores::multiview::{MultiviewStore, PickerCommand};
use crate::wiring::schedule_clock::clock;

fn catalog(store: MultiviewStore) -> Rc<dyn Schedule> {
    store
        .picker_catalog()
        .unwrap_or_else(|| (store.hooks().default_schedule)())
}

fn visible_entries(store: MultiviewStore) -> VisibleEntries {
    let catalog = catalog(store);
    (store.hooks().picker_visible_entries)(&*catalog)
}

fn state<T>(store: MultiviewStore, f: impl FnOnce(&ChannelPicker) -> T) -> Option<T> {
    store.picker_state().as_ref().map(f)
}

fn focused(store: MultiviewStore, pane: Pane) -> bool {
    state(store, |p| p.pane == pane).unwrap_or(false)
}

pub fn layer(
    store: MultiviewStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    when(
        move || store.picker_is_open(),
        move || screen(store, kit, touch, covered),
    )
}

fn screen(
    store: MultiviewStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let hooks = store.hooks();
    let size = Scale::new();
    let rows = element_ref();
    let groups = element_ref();
    let row = computed(move || state(store, ChannelPicker::row).flatten());
    let data_version_entry = hooks.data_version.clone();
    let entry = computed(move || {
        data_version_entry();
        state(store, |p| p.entry(&*catalog(store))).unwrap_or(0)
    });
    // A touch scroll does not move selection. Changing the group or query must
    // reveal it again even when the selected channel still occupies the same
    // row (or a query keeps the exact same results).
    let data_version_scroll = hooks.data_version.clone();
    let scroll_target = computed(move || {
        data_version_scroll();
        let catalog = catalog(store);
        state(store, |p| {
            let row = p.row()?;
            Some((
                ListId::of(p.entry(&*catalog), &*catalog),
                p.channels().get(row)?.key.clone(),
                p.query().to_owned(),
                row,
            ))
        })
        .flatten()
    });
    effect(move || {
        if let Some((_, _, _, row)) = scroll_target.get() {
            rows.scroll_to_index(row as u32, percentage(0.5), px(0.0), false);
        }
    });
    effect(move || {
        if let Some(position) = visible_entries(store).position(entry.get()) {
            groups.scroll_to_index(position as u32, percentage(0.5), px(0.0), false);
        }
    });
    let keys_shown_caption = hooks.keys_shown.clone();
    let data_version_heading = hooks.data_version.clone();
    let empty_favorites = hooks.picker_empty_favorites_text.clone();
    ui_kit::screen_kit(kit, size)
        .accessibility_elements_hidden(covered)
        .test_id("multiview-picker")
        .child(header(store, kit, touch, size))
        .child(ui_kit::caption(size, move || {
            if keys_shown_caption() {
                tr("▲▼ move   ◀▶ groups / channels   OK choose   Back clear search or close")
            } else {
                tr("Choose a group or search its channels, then tap a channel")
            }
        }))
        .child(
            view()
                .flex_row()
                .flex_1()
                .gap(move || size.px(20.0))
                .child(
                    view()
                        .w(move || size.px(240.0))
                        .gap(move || size.px(8.0))
                        .child(ui_kit::heading(size, move || tr("Groups")))
                        .child(
                            list(
                                move || visible_entries(store).len(),
                                move |at| group_row(store, touch, at, size, entry),
                            )
                            .element_ref(&groups)
                            .estimated_item_size(list_rows::pitch(size, ROW))
                            .flex_1(),
                        ),
                )
                .child(
                    view()
                        .flex_1()
                        .gap(move || size.px(8.0))
                        .child(ui_kit::heading(size, move || {
                            data_version_heading();
                            let catalog = catalog(store);
                            state(store, |p| {
                                let name = entry_name(p.entry(&*catalog), &*catalog);
                                trf(
                                    "{name} · {count, plural, one {# channel} other {# channels}}",
                                    &[("name", (&name).into()), ("count", p.channels().len().into())],
                                )
                            })
                            .unwrap_or_default()
                        }))
                        .child(when(
                            move || state(store, |p| p.channels().is_empty()).unwrap_or(false),
                            move || {
                                let empty_favorites = empty_favorites.clone();
                                ui_kit::body(size, move || {
                                    let catalog = catalog(store);
                                    let favorites = state(store, |p| {
                                        ListId::of(p.entry(&*catalog), &*catalog)
                                            == ListId::Favorites
                                    })
                                    .unwrap_or(false);
                                    if !state(store, |p| p.query().trim().is_empty())
                                        .unwrap_or(true)
                                    {
                                        tr("No matching channels. Clear the search or choose another group.")
                                            .to_owned()
                                    } else if let Some(text) =
                                        favorites.then(|| empty_favorites()).flatten()
                                    {
                                        text
                                    } else {
                                        tr("No channels in this group. Choose another group.")
                                            .to_owned()
                                    }
                                })
                            },
                        ))
                        .child(
                            list(
                                move || state(store, |p| p.channels().len()).unwrap_or(0),
                                move |at| channel_row(store, touch, at, size, row, entry),
                            )
                            .test_id("multiview-picker-channels")
                            .element_ref(&rows)
                            .estimated_item_size(list_rows::pitch(size, ROW_TWO))
                            .flex_1(),
                        ),
                ),
        )
}

fn header(store: MultiviewStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let hooks = store.hooks();
    let field = element_ref();
    let editing =
        computed(move || state(store, |p| p.keyboard && p.pane == Pane::Search).unwrap_or(false));
    crate::kit::input::bind_field_focus(field, move || editing.get());
    crate::kit::keyboard::on_dismissed(
        move || editing.get(),
        move || store.picker_command(PickerCommand::KeyboardHidden),
    );
    let type_query_change = hooks.picker_type_query.clone();
    let type_query_clear = hooks.picker_type_query.clone();
    view()
        .flex_row()
        .items_center()
        .gap(move || size.px(12.0))
        .child(ui_kit::title(size, move || {
            if store.pick_is_replace() {
                tr("Change channel")
            } else {
                tr("Add screen")
            }
        }))
        .child(
            ui_kit::field(size, input())
                .element_ref(&field)
                .flex_1()
                .test_id("multiview-channel-search")
                .value(move || state(store, |p| p.query().to_owned()).unwrap_or_default())
                .placeholder(move || tr("Search this group by channel or number"))
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .return_key_type(ReturnKeyType::Search)
                .bg(move || ui_kit::field_fill_on(kit, focused(store, Pane::Search)))
                .border(move || size.px(2.0))
                .border_color(move || ui_kit::field_border_on(kit, focused(store, Pane::Search)))
                .on_change(move |text: &str| type_query_change(text))
                .on_submit(move |_: &str| store.picker_command(PickerCommand::Results))
                .on_focus(move || store.picker_command(PickerCommand::Edit))
                .on_blur(move || store.picker_command(PickerCommand::KeyboardHidden)),
        )
        .child(ui_kit::button_kit(
            kit,
            touch,
            size,
            tr("Clear"),
            move || focused(store, Pane::Clear),
            move || type_query_clear(""),
        ))
        .child(ui_kit::button_kit(
            kit,
            touch,
            size,
            tr("Close"),
            move || focused(store, Pane::Close),
            move || store.picker_command(PickerCommand::Close),
        ))
}

fn group_row(
    store: MultiviewStore,
    touch: TouchHook,
    at: Position,
    size: Scale,
    entry: Memo<usize>,
) -> impl IntoElement {
    let hooks = store.hooks();
    let keys_shown = hooks.keys_shown.clone();
    let picker_group = hooks.picker_group.clone();
    let visible = move || visible_entries(store).entry(at.index());
    let selected = move || visible() == Some(entry.get());
    let mark = move || {
        Mark::of(
            keys_shown() && focused(store, Pane::Groups) && selected(),
            selected(),
        )
    };
    let name = move || {
        visible().map_or_else(String::new, |entry| {
            browser_entry_name(entry, &*catalog(store))
        })
    };
    let expanded = move || playlist_expanded(visible()?, &*catalog(store));
    let mark_name = mark.clone();
    list_rows::row(size, ROW, mark.clone())
        .flex_row()
        .items_center()
        .gap(move || size.px(8.0))
        .role(AccessibilityRole::Tab)
        .label(move || name().trim_start().to_owned())
        .accessibility_state(move || AccessibilityState {
            selected: selected(),
            expanded: expanded(),
            ..Default::default()
        })
        .on_press(move || {
            touch.notify();
            if let Some(entry) = visible() {
                picker_group(entry, true);
            }
        })
        .child(
            list_rows::name(size, name)
                .flex_1()
                .text_color(move || mark_name().text()),
        )
        .child(when(
            move || expanded().is_some(),
            move || {
                let mark = mark.clone();
                list_rows::triangle(size, move || playlist_arrow(expanded()))
                    .test_id("playlist-disclosure")
                    .flex_shrink_0()
                    .text_color(move || mark().text())
            },
        ))
}

fn channel_row(
    store: MultiviewStore,
    touch: TouchHook,
    at: Position,
    size: Scale,
    row: Memo<Option<usize>>,
    entry: Memo<usize>,
) -> impl IntoElement {
    let hooks = store.hooks();
    let keys_shown = hooks.keys_shown.clone();
    let picker_choose = hooks.picker_choose.clone();
    let focus_now = hooks.focus_now.clone();
    let channel_number = hooks.channel_number.clone();
    let channel = move || state(store, |p| p.channels().get(at.index()).cloned()).flatten();
    let mark = move || {
        Mark::of(
            keys_shown() && focused(store, Pane::Channels) && row.get() == Some(at.index()),
            false,
        )
    };
    let protect_history = move || {
        entry.get() == iptv_presentation::lists::RECENT && (store.hooks().history_scores_hidden)()
    };
    let mark_name = mark.clone();
    list_rows::row(size, ROW_TWO, mark.clone())
        .on_press(move || {
            touch.notify();
            picker_choose(at.index());
        })
        .child(
            list_rows::name(size, move || {
                channel().map_or(String::new(), |c| {
                    // Its place in the picker's list, shown where the guide
                    // shows numbers (the hook has none while they are hidden).
                    let number = channel_number(c.index).map(|_| c.number);
                    if protect_history()
                        && let Some(label) =
                            crate::kit::sports_words::history_channel_label(&c.name, || number)
                    {
                        return label;
                    }
                    crate::kit::listing_labels::channel_with_score_privacy(
                        &c.name,
                        number,
                        (store.hooks().score_privacy)(),
                    )
                })
            })
            .text_color(move || mark_name().text()),
        )
        .child(
            list_rows::second(
                size,
                move || {
                    let Some(channel) = channel() else {
                        return String::new();
                    };
                    let now = focus_now();
                    let catalog = catalog(store);
                    let program = catalog.program_at(channel.index, now);
                    format!(
                        "{}  {}",
                        clock(program.start),
                        crate::kit::listing_labels::listing_with_score_privacy(
                            catalog.listing(channel.index, program),
                            (store.hooks().score_privacy)() || protect_history()
                        )
                    )
                },
                CONDENSED,
            )
            .text_color(move || mark().secondary()),
        )
}
