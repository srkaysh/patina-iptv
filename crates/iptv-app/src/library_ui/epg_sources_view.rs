//! One playlist’s Guide data page.
//!
//! Pure view over [`EpgSourcesStore`] — holds no `Ui`, no runtime/settings
//! references, no `WindowSet`, and no sibling feature imports.

use iptv_epg::FeedId;
use iptv_presentation::library::epg_sources as state;
use nsh_core::Checked;
use nsh_core::prelude::*;

mod words;

use state::{Act, Item, Layer};

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::i18n::{tr, trf};
use crate::kit::list_rows::{self, Mark, ROW_TWO};
use crate::kit::scale::Scale;
use crate::kit::ui_kit::entry;
use crate::kit::ui_kit::{self, ERROR, ROW_THREE, TOUCH};
use crate::stores::epg_sources::{EpgSourcesStore, GuideStatusFact};
use crate::theme::{LIST_TEXT, RADIUS, RESTING_ALPHA};
use crate::tint;

const WHITE: u32 = 0xFFFFFF;
const CARD_W: f32 = 660.0;

fn mark(kit: Kit, focused: bool) -> Mark {
    Mark::of(focused && kit.keys_shown(), false)
}

fn time_label(store: EpgSourcesStore, now: i64, at: i64) -> String {
    iptv_presentation::clock::label(
        at,
        now,
        |unix| store.local_offset_minutes(unix),
        crate::kit::i18n::clock_style(),
    )
}

fn contents_hidden(store: EpgSourcesStore) -> bool {
    store
        .view()
        .is_some_and(|v| v.editing_kind.is_some() || v.layer != Layer::List)
}

pub(crate) fn layer(
    store: EpgSourcesStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let editing = computed(move || store.view().is_some_and(|v| v.editing_kind.is_some()));
    let size = Scale::new();
    when(
        move || store.is_open(),
        move || {
            ui_kit::screen_kit(kit, size)
                .test_id("guide-sources-screen")
                .accessibility_elements_hidden(covered)
                .child(
                    header(store, kit, touch, size)
                        .accessibility_elements_hidden(move || contents_hidden(store)),
                )
                .child(
                    ui_kit::caption(size, move || hint(store, kit))
                        .accessibility_elements_hidden(move || contents_hidden(store)),
                )
                .child(when(
                    move || store.view().is_some_and(|v| v.notice.is_some()),
                    move || {
                        ui_kit::body(size, move || {
                            store
                                .view()
                                .and_then(|v| v.notice.map(words::notice))
                                .unwrap_or_default()
                        })
                        .accessibility_elements_hidden(move || contents_hidden(store))
                        .text_color(rgb(ERROR))
                    },
                ))
                .child(list(store, kit, touch, size))
                .child(sheet(store, kit, touch, size))
                .child(when(
                    move || editing.get(),
                    move || edit_sheet(store, kit, touch, size),
                ))
        },
    )
}

fn hint(store: EpgSourcesStore, kit: Kit) -> &'static str {
    let layer = store.view().map(|v| v.layer).unwrap_or(Layer::List);
    match (kit.keys_shown(), layer) {
        (true, Layer::List) => {
            tr("▲▼ choose   OK actions   Back close   The first source with a channel wins")
        }
        (true, Layer::Reuse { .. }) => tr("▲▼ choose   OK add   Back cancel"),
        (true, Layer::Actions { .. }) => {
            tr("▲▼ choose   OK do it   ◀▶ shift times   Back close the sheet")
        }
        (true, Layer::Confirm { .. } | Layer::Clear { .. }) => {
            tr("▲▼ choose   OK confirm   Back keep it")
        }
        (false, _) => {
            tr("Tap a source for what you can do with it. The first source with a channel wins")
        }
    }
}

fn header(store: EpgSourcesStore, kit: Kit, touch: TouchHook, size: Scale) -> View {
    let name = move || {
        store.view().and_then(|v| v.playlist_name).map_or_else(
            || tr("Guide data").to_owned(),
            |n| trf("Guide data · {playlist}", &[("playlist", (&n).into())]),
        )
    };
    ui_kit::header_kit(kit, touch, size, name, move || store.close())
}

fn list(store: EpgSourcesStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let rows = element_ref();
    let count = move || store.view().map(|v| v.items_len).unwrap_or(0);
    let focused_index = computed(move || store.view().and_then(|v| v.focused_index));
    effect(move || {
        if let Some(i) = focused_index.get()
            && kit.keys_shown()
        {
            rows.scroll_to_index(i as u32, percentage(0.5), px(0.0), false);
        }
    });
    nsh_core::element::list(count, move |at| {
        dynamic(move || {
            let index = at.index();
            untracked(move || row(store, kit, touch, size, index, focused_index))
        })
    })
    .test_id("guide-data-list")
    .accessibility_elements_hidden(move || contents_hidden(store))
    .estimated_item_size(list_rows::pitch(size, ROW_THREE))
    .element_ref(&rows)
    .flex_1()
}

fn update_status_text(store: EpgSourcesStore, status: GuideStatusFact, now: i64) -> (String, bool) {
    match status {
        GuideStatusFact::Updating => (tr("Updating…").to_owned(), false),
        GuideStatusFact::Updated { at, channels } => (
            trf(
                "{count, plural, one {Last update {when} · # channel with a guide} \
                 other {Last update {when} · # channels with a guide}}",
                &[
                    ("when", (&time_label(store, now, at)).into()),
                    ("count", channels.into()),
                ],
            ),
            false,
        ),
        GuideStatusFact::Failed { at } => (
            trf(
                "The last update {when} did not load every source",
                &[("when", (&time_label(store, now, at)).into())],
            ),
            true,
        ),
        GuideStatusFact::NotDownloaded => (tr("Not downloaded yet").to_owned(), false),
    }
}

fn row(
    store: EpgSourcesStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    index: usize,
    focused_index: Memo<Option<usize>>,
) -> impl IntoElement {
    let item_and_line = move || store.item_at(index);
    let title = move || match item_and_line() {
        Some((_, Some(l))) => format!("{}.  {}", index + 1, words::title(&l.source)),
        Some((Item::Add, None)) => tr("+ Add a guide source").to_owned(),
        Some((Item::Reuse, None)) => tr("+ Use an existing guide source").to_owned(),
        Some((Item::Update, None)) => {
            if store
                .view()
                .is_some_and(|v| matches!(v.update_status, GuideStatusFact::Failed { .. }))
            {
                tr("Retry").to_owned()
            } else {
                tr("Update the guide now").to_owned()
            }
        }
        Some((Item::Clear, None)) => tr("Delete stored guide data").to_owned(),
        Some((Item::Inspect, None)) => tr("Inspect guide coverage").to_owned(),
        _ => String::new(),
    };
    let summary = move || match item_and_line() {
        Some((_, Some(l))) => words::origin(&l.source),
        Some((Item::Add, None)) => tr("An XMLTV link (.xml or .xml.gz)").to_owned(),
        Some((Item::Reuse, None)) => {
            tr("Pick a guide source already added to another playlist").to_owned()
        }
        Some((Item::Update, None)) => tr("Downloads every source switched on").to_owned(),
        Some((Item::Inspect, None)) => tr("Compare guide channels and program samples").to_owned(),
        Some((Item::Clear, None)) => {
            tr("Delete this playlist’s stored programs; keep its channels and guide sources")
                .to_owned()
        }
        _ => String::new(),
    };
    let status = move || match item_and_line() {
        Some((_, Some(l))) => {
            let now = store.wall_unix();
            words::status(&l, |at| time_label(store, now, at))
        }
        Some((Item::Update, None)) => store
            .update_status()
            .map(|(st, now)| update_status_text(store, st, now))
            .unwrap_or_else(|| (String::new(), false)),
        _ => (String::new(), false),
    };
    let switched = move || match item_and_line() {
        Some((_, Some(l))) if l.source.enabled => tr("On").to_owned(),
        Some((_, Some(_))) => tr("Off").to_owned(),
        _ => String::new(),
    };
    let enabled = move || match item_and_line() {
        Some((_, Some(l))) => l.source.enabled,
        _ => true,
    };
    let mark = move || mark(kit, focused_index.get() == Some(index));
    let is_source = move || matches!(item_and_line(), Some((_, Some(_))));
    let is_on = move || matches!(item_and_line(), Some((_, Some(l))) if l.source.enabled);
    list_rows::row(size, ROW_THREE, mark)
        .role(move || {
            if is_source() {
                AccessibilityRole::Switch
            } else {
                AccessibilityRole::Button
            }
        })
        .accessibility_state(move || AccessibilityState {
            checked: if is_source() {
                Some(if is_on() {
                    Checked::True
                } else {
                    Checked::False
                })
            } else {
                None
            },
            ..Default::default()
        })
        .flex_row()
        .items_center()
        .justify_start()
        .gap(move || size.px(14.0))
        .on_press(move || {
            touch.notify();
            store.tap_item(index);
        })
        .child(
            view()
                .flex_1()
                .child(
                    ui_kit::label(size, title).text_color(move || match (mark(), enabled()) {
                        (Mark::Focused, true) => Mark::Focused.text(),
                        (Mark::Focused, false) => Mark::Focused.disabled(),
                        (_, true) => rgb(LIST_TEXT),
                        (_, false) => tint(WHITE, 0x80),
                    }),
                )
                .child(ui_kit::detail(size, summary).text_color(move || mark().secondary()))
                .child(
                    ui_kit::caption(size, move || status().0)
                        .number_of_lines(1)
                        .text_color(move || match (status().1, mark()) {
                            (true, Mark::Focused) => rgb(ui_kit::ERROR_FOCUSED),
                            (true, _) => rgb(ERROR),
                            (false, m) => m.secondary(),
                        }),
                ),
        )
        .child(
            list_rows::second(size, switched, crate::kit::fonts::SANS).text_color(move || {
                match (mark(), enabled()) {
                    (Mark::Focused, _) => Mark::Focused.text(),
                    (_, true) => rgb(kit.with_theme(|t| t.accent.light)),
                    (_, false) => ui_kit::secondary(),
                }
            }),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sheet2 {
    Reuse,
    Actions,
    Confirm,
    Clear,
}

fn sheet(store: EpgSourcesStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let open = computed(move || match store.view().map(|v| v.layer) {
        Some(Layer::Reuse { .. }) => Some((Sheet2::Reuse, FeedId(0))),
        Some(Layer::Actions { feed, .. }) => Some((Sheet2::Actions, feed)),
        Some(Layer::Confirm { feed, .. }) => Some((Sheet2::Confirm, feed)),
        Some(Layer::Clear { .. }) => Some((Sheet2::Clear, FeedId(0))),
        Some(Layer::List) | None => None,
    });
    dynamic(move || {
        let shown = open.get();
        untracked(move || match shown {
            Some((Sheet2::Reuse, _)) => backdrop(
                store,
                touch,
                reuse_card(store, kit, touch, size).into_element(),
            ),
            Some((Sheet2::Actions, feed)) => backdrop(
                store,
                touch,
                actions_card(store, kit, touch, size, feed).into_element(),
            ),
            Some((Sheet2::Confirm, feed)) => backdrop(
                store,
                touch,
                confirm_card(store, kit, touch, size, feed).into_element(),
            ),
            Some((Sheet2::Clear, _)) => backdrop(
                store,
                touch,
                clear_card(store, kit, touch, size).into_element(),
            ),
            None => view(),
        })
    })
}

fn backdrop(store: EpgSourcesStore, touch: TouchHook, card: AnyElement) -> View {
    view()
        .accessibility_elements_hidden(move || {
            store.view().is_some_and(|v| v.editing_kind.is_some())
        })
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .child(
            view()
                .absolute()
                .inset_0()
                .bg(tint(0x000000, 0xA0))
                .on_press(move || {
                    touch.notify();
                    store.dismiss_sheet();
                }),
        )
        .child(card)
}

fn card(kit: Kit, size: Scale) -> View {
    ui_kit::card_kit(kit, size, CARD_W)
        .gap(move || size.px(6.0))
        .on_press(|| {})
}

fn step(
    store: EpgSourcesStore,
    touch: TouchHook,
    size: Scale,
    label: &'static str,
    feed: FeedId,
    dir: i32,
) -> impl IntoElement {
    view()
        .w(move || size.px(TOUCH))
        .h(move || size.px(TOUCH - 4.0))
        .items_center()
        .justify_center()
        .rounded(px(RADIUS))
        .bg(tint(WHITE, RESTING_ALPHA * 2))
        .on_press(move || {
            touch.notify();
            store.shift(feed, dir);
        })
        .child(ui_kit::label(size, label))
}

fn reuse_card(store: EpgSourcesStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let choices = computed(move || store.reusable_sources());
    let scrolling = ui_kit::FocusScroll::new();
    let choice_row = move |(index, source): (usize, iptv_library::ReusableGuideSource)| {
        let focused = move || {
            store
                .view()
                .is_some_and(|v| v.layer == Layer::Reuse { focus: index })
        };
        let mark = move || mark(kit, focused());
        let title = words::reusable_title(&source);
        let subtitle = words::reusable_origin(&source);
        let spoken = format!("{title}, {subtitle}");
        let row = list_rows::row(size, ROW_TWO, mark)
            .role(AccessibilityRole::Button)
            .accessible(true)
            .label(spoken)
            .on_press(move || {
                touch.notify();
                store.pick_reusable(index);
            })
            .child(ui_kit::label(size, title).text_color(move || mark().text()))
            .child(
                ui_kit::detail(size, subtitle)
                    .number_of_lines(1)
                    .text_color(move || mark().secondary()),
            );
        scrolling.control(row, focused)
    };
    card(kit, size)
        .test_id("guide-source-reuse")
        .max_h(percentage(0.95))
        .child(ui_kit::title(size, tr("Use an existing guide source")))
        .child(ui_kit::body(
            size,
            tr("Choose a guide source from another playlist to use here."),
        ))
        .child(view().h(move || size.px(6.0)))
        .child(
            scrolling
                .view()
                .test_id("guide-source-reuse-scroll")
                .max_h(move || {
                    px((crate::kit::viewport::size().height.0 * 0.67).min(size.text_scaled(440.0)))
                })
                .child(dynamic(move || {
                    view().children(choices.get().into_iter().enumerate().map(choice_row))
                })),
        )
}

fn actions_card(
    store: EpgSourcesStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    feed: FeedId,
) -> impl IntoElement {
    let acts = computed(move || {
        store
            .line_and_acts(feed)
            .map(|(_, acts)| acts)
            .unwrap_or_default()
    });
    let scrolling = ui_kit::FocusScroll::new();
    let act_row = move |act: Act| {
        let focused = move || {
            store
                .view()
                .is_some_and(|v| v.layer == Layer::Actions { feed, focus: act })
        };
        let label = move || {
            store
                .line_and_acts(feed)
                .map(|(l, _)| words::act(act, &l.source))
                .unwrap_or_default()
        };
        let color = if act == Act::Remove { ERROR } else { WHITE };
        let row = ui_kit::action_kit(kit, touch, size, label, focused, color, move || {
            store.act(feed, act);
        });
        let row = if act == Act::Shift {
            row.flex_row()
                .items_center()
                .justify_start()
                .gap(move || size.px(8.0))
                .child(view().flex_1())
                .child(step(store, touch, size, "−", feed, -1))
                .child(step(store, touch, size, "+", feed, 1))
        } else {
            row
        };
        scrolling.control(row, focused)
    };
    card(kit, size)
        .test_id("guide-source-actions")
        .max_h(percentage(0.95))
        .h(move || px((crate::kit::viewport::size().height.0 * 0.95).min(size.text_scaled(600.0))))
        .child(ui_kit::title(size, move || {
            store
                .line_and_acts(feed)
                .map(|(l, _)| words::title(&l.source))
                .unwrap_or_default()
        }))
        .child(
            ui_kit::body(size, move || {
                store
                    .line_and_acts(feed)
                    .map(|(l, _)| words::origin(&l.source))
                    .unwrap_or_default()
            })
            .number_of_lines(1),
        )
        .child(
            ui_kit::body(size, move || {
                let now = store.wall_unix();
                store
                    .line_and_acts(feed)
                    .map(|(l, _)| words::status(&l, |at| time_label(store, now, at)).0)
                    .unwrap_or_default()
            })
            .number_of_lines(1),
        )
        .child(view().h(move || size.px(6.0)))
        .child(
            scrolling
                .view()
                .test_id("guide-source-actions-scroll")
                .flex_1()
                .child(dynamic(move || {
                    view().children(acts.get().into_iter().map(act_row))
                })),
        )
}

fn clear_card(store: EpgSourcesStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let name = store
        .view()
        .and_then(|v| v.playlist_name)
        .unwrap_or_default();
    let focused = move |confirm| {
        move || {
            store
                .view()
                .is_some_and(|v| v.layer == Layer::Clear { confirm })
        }
    };
    card(kit, size)
        .child(ui_kit::title(
            size,
            trf("Delete guide data for “{playlist}”?", &[("playlist", (&name).into())]),
        ))
        .child(ui_kit::body(
            size,
            tr("The stored programs from every guide source of this playlist are deleted. Channels, guide sources and other playlists are kept. The guide stays empty until it is downloaded again."),
        ))
        .child(ui_kit::action_kit(
            kit,
            touch,
            size,
            tr("Cancel"),
            focused(false),
            WHITE,
            move || store.confirm_clear(false),
        ))
        .child(ui_kit::action_kit(
            kit,
            touch,
            size,
            tr("Delete"),
            focused(true),
            ERROR,
            move || store.confirm_clear(true),
        ))
}

fn confirm_card(
    store: EpgSourcesStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    feed: FeedId,
) -> impl IntoElement {
    let (title, body) = store
        .line_and_acts(feed)
        .map(|(l, _)| {
            (
                trf(
                    "Remove “{name}”?",
                    &[("name", (&words::title(&l.source)).into())],
                ),
                words::remove_consequences(&l.source),
            )
        })
        .unwrap_or_default();
    let focused = move |remove: bool| {
        move || {
            store
                .view()
                .is_some_and(|v| v.layer == Layer::Confirm { feed, remove })
        }
    };
    card(kit, size)
        .child(ui_kit::title(size, title))
        .child(ui_kit::body(size, body))
        .child(view().h(move || size.px(8.0)))
        .child(ui_kit::action_kit(
            kit,
            touch,
            size,
            tr("Keep it"),
            focused(false),
            WHITE,
            move || store.confirm_remove(feed, false),
        ))
        .child(ui_kit::action_kit(
            kit,
            touch,
            size,
            tr("Remove"),
            focused(true),
            ERROR,
            move || store.confirm_remove(feed, true),
        ))
}

fn edit_sheet(store: EpgSourcesStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let field = element_ref();
    let kind = computed(move || store.view().and_then(|v| v.editing_kind));
    effect(move || {
        if kind.get().is_some() {
            field.focus();
        }
    });
    let words = move || kind.get().map(|k| words::sheet(&k)).unwrap_or(("", ""));
    let url = move || {
        !matches!(
            kind.get(),
            Some(state::EditKind::AddName { .. } | state::EditKind::Rename(_))
        )
    };
    let current = move || store.view().map(|v| v.editing_text).unwrap_or_default();
    let (outer, card) = entry::frame_kit(kit, size);
    outer.child(
        card.child(ui_kit::title(size, move || words().0))
            .child(
                entry::sheet_field_kit(kit, size)
                    .element_ref(&field)
                    .value(current)
                    .on_change(move |t: &str| store.set_text(t))
                    .on_submit(move |_: &str| store.commit_edit())
                    .auto_focus(true)
                    .keyboard_type(move || {
                        if url() {
                            KeyboardType::Url
                        } else {
                            KeyboardType::Default
                        }
                    })
                    .auto_capitalize(AutoCapitalize::None)
                    .auto_correct(false)
                    .placeholder(move || words().1.to_owned()),
            )
            .child(entry::sheet_buttons_kit(
                kit,
                touch,
                size,
                move || store.cancel_edit(),
                move || store.commit_edit(),
            )),
    )
}
