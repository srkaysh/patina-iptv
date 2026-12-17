//! Pure view for the search screen: query field, recent searches, and
//! channel/program result tabs.
//!
//! Renders [`SearchStore`] state and dispatches typed [`SearchAction`]s; no
//! `Ui`, no `WindowSet`, and no direct runtime/settings access.

use iptv_core::{guide::Airing, sports::leagues::GameNoun};
use iptv_presentation::search::{Focus, Phase, ResultId, SearchAction, SportsWatch, Tab};
use iptv_search::ProgramHit;
use nsh_base::input;
use nsh_core::Checked;
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{CAPTION, CONDENSED, LIST_ITEM, SANS, text_size_to_fit, text_width};
use crate::kit::i18n::{tr, trf};
use crate::kit::list_rows::{self, Mark, ROW, ROW_TWO};
use crate::kit::scale::Scale;
use crate::kit::ui_kit;
use crate::stores::search::{LIMIT, ProgramSearch, SearchStore};

/// The airing and replay marker of a program result.
fn badge(hit: &ProgramHit) -> String {
    let when = match hit.airing {
        Airing::Live => tr("On now"),
        Airing::Upcoming => tr("Later"),
        Airing::Ended => tr("Earlier"),
    };
    match (hit.airing, hit.catchup) {
        (_, true) => trf("{when} · ↺ replay", &[("when", when.into())]),
        (Airing::Ended, false) => trf("{when} · no replay", &[("when", when.into())]),
        _ => when.to_owned(),
    }
}

fn tab_label(tab: Tab, count: usize, programs: ProgramSearch) -> String {
    let count = if count >= LIMIT {
        format!("{LIMIT}+")
    } else {
        count.to_string()
    };
    match (tab, programs) {
        (Tab::Sports, _) => trf("Sports · {count}", &[("count", count.as_str().into())]),
        (Tab::Channels, _) => trf("Channels · {count}", &[("count", (&count).into())]),
        (Tab::Programs, ProgramSearch::Unavailable) => tr("Programs · no guide data").to_owned(),
        (Tab::Programs, ProgramSearch::Building) => tr("Programs · …").to_owned(),
        (Tab::Programs, ProgramSearch::Ready) => {
            trf("Programs · {count}", &[("count", (&count).into())])
        }
    }
}

fn mark(kit: Kit, focused: bool) -> Mark {
    Mark::of(focused && kit.keys_shown(), false)
}

/// The query takes its own row in a compact window (`crate::kit::layout`).
fn compact_header(size: Scale) -> bool {
    use crate::kit::layout::Class;
    Class::of(
        crate::kit::viewport::size().width.0,
        size.text_factor_unit(),
    ) == Class::Compact
}

pub(crate) fn layer(
    store: SearchStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    when(
        move || store.is_open(),
        move || screen(store, kit, touch, covered),
    )
}

fn screen(
    store: SearchStore,
    kit: Kit,
    touch: TouchHook,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let size = Scale::new();
    let idle = computed(move || {
        store
            .read_screen(|s| s.state.phase() == Phase::Idle)
            .unwrap_or(true)
    });
    ui_kit::screen_kit(kit, size)
        .bottom(move || {
            let sports = store.read_screen(|s| s.state.tab() == Tab::Sports) == Some(true);
            px(sports_keyboard_inset(sports, keyboard_height().0))
        })
        .style_when(move || compact_header(size), move |s| s.px(size.px(16.0)))
        .test_id("search-screen")
        .accessibility_elements_hidden(covered)
        .child(header(store, kit, touch, size))
        .child(ui_kit::caption(size, move || hint(store, kit)))
        .child(
            view().flex_1().min_h(px(0.0)).child(
                when(move || idle.get(), move || history(store, kit, touch, size))
                    .otherwise(move || results(store, kit, touch, size)),
            ),
        )
}

fn hint(store: SearchStore, kit: Kit) -> &'static str {
    let Some((phase, editing, tab)) = store.read_screen(|s| {
        (
            s.state.phase(),
            s.state.keyboard_visible() && *s.state.focus() == Focus::Input,
            s.state.tab(),
        )
    }) else {
        return "";
    };
    if matches!(phase, Phase::NoResults | Phase::Typing) {
        return match (editing, kit.keys_shown()) {
            (true, _) => tr("Edit the query or choose Clear"),
            (false, true) if store.is_desktop() => tr("Enter edit query   Esc close"),
            (false, true) => tr("OK edit query   Back close"),
            (false, false) => tr("Tap the search field to edit, or choose Clear"),
        };
    }
    if store.sports_only() || tab == Tab::Sports {
        let matches_only = store.read_screen(|screen| {
            let results = screen.state.sports();
            !results.is_empty()
                && results
                    .iter()
                    .all(|hit| GameNoun::for_league(&hit.event.league.0) == GameNoun::Match)
        }) == Some(true);
        return if matches_only {
            tr("Open a fixture for match details and local watch options")
        } else {
            tr("Open a fixture for game details and local watch options")
        };
    }
    let idle = phase == Phase::Idle;
    let add = store.picking();
    match (kit.keys_shown(), idle) {
        (true, true) => tr("OK type   ▼ recent searches   Back close"),
        (true, false) if add => {
            tr("▲▼ move   ◀▶ channels / programs   OK add   Back keyboard, then close")
        }
        (true, false) => {
            tr("▲▼ move   ◀▶ channels / programs   OK watch   Back keyboard, then close")
        }
        (false, true) => tr("Type a channel or program, or tap a recent search"),
        (false, false) if add => tr("Tap a result to add its channel to multiview"),
        (false, false) => tr("Tap a result to watch it"),
    }
}

fn header(store: SearchStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let field = element_ref();
    let want_keyboard = computed(move || {
        store
            .read_screen(|s| s.state.keyboard_visible() && *s.state.focus() == Focus::Input)
            .unwrap_or(false)
    });
    crate::kit::input::bind_field_focus(field, move || want_keyboard.get());
    crate::kit::keyboard::on_dismissed(
        move || want_keyboard.get(),
        move || store.apply(SearchAction::KeyboardHidden),
    );
    let field_focused = move || {
        store
            .read_screen(|s| *s.state.focus() == Focus::Input)
            .unwrap_or(false)
    };
    let compact = move || compact_header(size);
    let query_label = move || {
        if store.sports_only() {
            tr("Team or league")
        } else {
            tr("Channel, number or program")
        }
    };
    view()
        .grid()
        .grid_template_columns(move || {
            if compact() {
                "minmax(0, 1fr) auto"
            } else {
                "auto minmax(0, 1fr) auto"
            }
        })
        .items_center()
        .gap(move || size.px(12.0))
        .child(
            ui_kit::title(size, move || {
                if store.picking() {
                    tr("Search and add")
                } else {
                    tr("Search")
                }
            })
            .row_start(1)
            .col_start(1)
            .min_w(px(0.0)),
        )
        .child(
            ui_kit::field(size, input())
                .element_ref(&field)
                .row_start(move || if compact() { 2_i16 } else { 1 })
                .col_start(move || if compact() { 1_i16 } else { 2 })
                .col_end(move || if compact() { -1_i16 } else { 3 })
                .min_w(px(0.0))
                .label(query_label)
                .value(move || {
                    store
                        .read_screen(|s| s.state.query().to_owned())
                        .unwrap_or_default()
                })
                .placeholder(query_label)
                .auto_focus(want_keyboard.get_untracked())
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .return_key_type(ReturnKeyType::Search)
                .submit_behavior(SubmitBehavior::Submit)
                .test_id("search-field")
                .bg(move || ui_kit::field_fill_on(kit, field_focused()))
                .border(move || size.px(2.0))
                .px(move || size.px(12.0))
                .py(move || size.px(ui_kit::FIELD_PAD_Y - 2.0))
                .border_color(move || ui_kit::field_border_on(kit, field_focused()))
                .on_change(move |text: &str| {
                    let same = store
                        .read_screen(|s| s.state.query() == text)
                        .unwrap_or(true);
                    if !same {
                        store.apply(SearchAction::Type(text.to_owned()));
                    }
                })
                .on_submit(move |_: &str| store.apply(SearchAction::Ok))
                .on_focus(move || {
                    if !store
                        .read_screen(|s| s.state.keyboard_visible())
                        .unwrap_or(true)
                    {
                        store.apply(SearchAction::ShowKeyboard);
                    }
                })
                .on_blur(move || {
                    if store
                        .read_screen(|s| s.state.keyboard_visible())
                        .unwrap_or(false)
                    {
                        store.apply(SearchAction::KeyboardHidden);
                    }
                }),
        )
        .child(
            view()
                .row_start(1)
                .col_start(move || if compact() { 2_i16 } else { 3 })
                .flex_row()
                .gap(move || size.px(8.0))
                .child(ui_kit::button_kit(
                    kit,
                    touch,
                    size,
                    move || tr("Clear"),
                    || false,
                    move || store.apply(SearchAction::Clear),
                ))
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
                )),
        )
}

fn history(store: SearchStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let count = move || store.read_screen(|s| s.state.history().len()).unwrap_or(0);
    let entry = move |i: usize| {
        store
            .read_screen(|s| s.state.history().entries().get(i).cloned())
            .flatten()
    };
    let row = move |at: Position| {
        let focused = move || {
            store
                .read_screen(|s| {
                    let e = s.state.history().entries().get(at.index())?;
                    Some(*s.state.focus() == Focus::History(e.clone()))
                })
                .flatten()
                .unwrap_or(false)
        };
        let mark = move || mark(kit, focused());
        list_rows::row(size, ROW, mark)
            .on_press(move || {
                touch.notify();
                if let Some(e) = entry(at.index()) {
                    store.apply(SearchAction::Pick(Focus::History(e)));
                }
            })
            .child(
                list_rows::name(size, move || entry(at.index()).unwrap_or_default())
                    .text_color(move || mark().text()),
            )
    };
    view()
        .flex_1()
        .gap(move || size.px(8.0))
        .child(ui_kit::heading(size, move || {
            if !store.show_history() {
                ""
            } else if count() == 0 {
                tr("No recent searches yet")
            } else {
                tr("Recent searches")
            }
        }))
        .child(
            nsh_core::element::list(count, row)
                .estimated_item_size(list_rows::pitch(size, ROW))
                .flex_1(),
        )
}

fn tab_button(
    store: SearchStore,
    kit: Kit,
    touch: TouchHook,
    tab: Tab,
    size: Scale,
) -> impl IntoElement {
    let selected = move || store.read_screen(|s| s.state.tab() == tab).unwrap_or(false);
    let focused = move || {
        selected()
            && store
                .read_screen(|s| *s.state.focus() == Focus::Tabs)
                .unwrap_or(false)
    };
    let label = move || {
        store
            .read_screen(|s| tab_label(tab, s.state.count(tab), s.programs))
            .unwrap_or_default()
    };
    ui_kit::tab_kit(kit, touch, size, label, selected, focused, move || {
        store.apply(SearchAction::ShowTab(tab));
    })
}

fn filter_button(store: SearchStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let on = move || {
        store
            .read_screen(|s| s.state.past_without_replay())
            .unwrap_or(false)
    };
    let focused = move || {
        store
            .read_screen(|s| *s.state.focus() == Focus::Filter)
            .unwrap_or(false)
    };
    ui_kit::tab_kit(
        kit,
        touch,
        size,
        move || tr("Finished programs without replay").to_owned(),
        on,
        focused,
        move || store.apply(SearchAction::Pick(Focus::Filter)),
    )
    .role(AccessibilityRole::Switch)
    .accessibility_state(move || AccessibilityState {
        checked: Some(if on() { Checked::True } else { Checked::False }),
        ..Default::default()
    })
    .test_id("search-filter-past")
}

fn status(store: SearchStore) -> String {
    store
        .read_screen(|s| match s.state.phase() {
            Phase::Typing => tr("Searching…").to_owned(),
            Phase::NoResults => trf(
                "Nothing found for “{query}”",
                &[("query", s.state.query().trim().into())],
            ),
            Phase::Idle | Phase::Results => String::new(),
        })
        .unwrap_or_default()
}

fn results(store: SearchStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    let list = element_ref();
    let list_height = signal(0.0_f32);
    let count = move || {
        store
            .read_screen(|s| s.state.count(s.state.tab()))
            .unwrap_or(0)
    };
    let focused_index = computed(move || {
        let focus = store.read_screen(|s| s.state.focus().clone())?;
        (0..count())
            .find(|&i| store.result_at(i).map(|r| Focus::Result(r.0)).as_ref() == Some(&focus))
    });
    effect(move || {
        let sports = store.read_screen(|s| s.state.tab() == Tab::Sports) == Some(true);
        if let Some(i) = focused_index.get()
            && (!sports || list_height.get() > 0.0)
            && kit.keys_shown()
        {
            list.scroll_to_index(i as u32, percentage(0.5), px(0.0), false);
        }
    });
    view()
        .flex_1()
        .min_h(px(0.0))
        .gap(move || size.px(8.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .style_when(move || compact_header(size), |s| s.flex_col().items_start())
                .gap(move || size.px(8.0))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap(move || size.px(8.0))
                        .child(when(
                            move || !store.sports_only(),
                            move || tab_button(store, kit, touch, Tab::Channels, size),
                        ))
                        .child(when(
                            move || !store.sports_only(),
                            move || tab_button(store, kit, touch, Tab::Programs, size),
                        ))
                        .child(when(
                            move || store.sports_offered(),
                            move || tab_button(store, kit, touch, Tab::Sports, size),
                        )),
                )
                .child(when(
                    move || !status(store).is_empty(),
                    move || {
                        ui_kit::caption(size, move || status(store))
                            .style_when(move || !compact_header(size), |s| s.flex_1())
                            .number_of_lines(move || if compact_header(size) { 2_u32 } else { 1 })
                    },
                )),
        )
        .child(when(
            move || {
                store
                    .read_screen(|s| s.state.filter_shown())
                    .unwrap_or(false)
            },
            move || {
                view()
                    .flex_row()
                    .flex_wrap()
                    .child(filter_button(store, kit, touch, size))
            },
        ))
        .child(
            nsh_core::element::list(count, move |at| {
                result_row(store, kit, touch, at, focused_index, size)
            })
            .estimated_item_size(list_rows::pitch(size, ROW_TWO))
            .element_ref(&list)
            .on_layout(move |bounds: &Bounds<Points>| list_height.set(bounds.size.height.0))
            .min_h(px(0.0))
            .flex_1(),
        )
}

fn result_row(
    store: SearchStore,
    kit: Kit,
    touch: TouchHook,
    at: Position,
    focused_index: Memo<Option<usize>>,
    size: Scale,
) -> impl IntoElement {
    let item = move || store.result_at(at.index());
    let sports = move || store.sports_result_at(at.index());
    let is_sports = move || matches!(item(), Some((ResultId::Sports(_), _)));
    let title_width = signal(0.0_f32);
    let family = move || match item() {
        Some((_, Some(_))) => CONDENSED,
        _ => SANS,
    };
    let focused = move || focused_index.get() == Some(at.index());
    let mark = move || mark(kit, focused());
    let line1 = move || match item() {
        Some((ResultId::Sports(_), _)) => sports()
            .map(|hit| {
                crate::kit::sports_fit::full_title(
                    &hit.event,
                    &hit.roles,
                    hit.event_label.as_deref(),
                )
            })
            .unwrap_or_default(),
        Some((ResultId::Channel(id), _)) => store
            .channel_row_info(&id)
            .map(|(line, _, _)| line)
            .unwrap_or_default(),
        Some((_, Some(h))) => iptv_epg::fold_superscripts(&h.title).into_owned(),
        _ => String::new(),
    };
    let visible_title = computed(move || {
        let width = title_width.get();
        if width > 0.0
            && let Some(hit) = sports()
            && hit.event.matchup(&hit.roles).display_pair().is_some()
        {
            let measure = text_width(size, LIST_ITEM, SANS, 400);
            return iptv_presentation::sports::fit_matchup(
                hit.event.matchup(&hit.roles),
                true,
                |text| text.lines().all(|line| measure(line) <= width),
            );
        }
        line1()
    });
    let line2 = move || match item() {
        Some((ResultId::Sports(_), _)) => sports()
            .map(|hit| {
                let league = crate::kit::sports_words::league_name(&hit.event.league);
                let time = crate::kit::sports_words::event_time_for_league(
                    &hit.event,
                    crate::kit::listing_labels::sports_scores_for(&hit.event.key),
                    crate::wiring::schedule_clock::now(),
                );
                match sports_watch_label(hit.watch) {
                    Some(watch) if hit.event.status == iptv_core::sports::EventStatus::Final => {
                        format!("{league} · {time} · {watch}")
                    }
                    Some(watch) => format!("{watch} · {league} · {time}"),
                    None => format!("{league} · {time}"),
                }
            })
            .unwrap_or_default(),
        Some((ResultId::Channel(id), _))
            if store
                .channel_row_info(&id)
                .is_some_and(|(_, _, playing)| playing) =>
        {
            tr("Playing").to_owned()
        }
        Some((_, Some(h))) => store.program_row_line2(h.channel, h.start, h.end),
        _ => String::new(),
    };
    let marker = move || match item() {
        Some((_, Some(h))) => badge(&h),
        _ => String::new(),
    };
    list_rows::row(size, ROW_TWO, mark)
        .style_when(is_sports, move |style| {
            let pitch = list_rows::pitch(size, ROW_TWO);
            style
                .h(nsh_core::geometry::auto())
                .min_h(move || px(pitch().0 - 2.0 * size.whole(list_rows::GAP)))
        })
        .test_id("search-result")
        .role(AccessibilityRole::Button)
        .accessible(true)
        .label(line1)
        .hint(line2)
        .accessibility_state(move || AccessibilityState {
            selected: focused(),
            ..Default::default()
        })
        .flex_row()
        .items_center()
        .justify_start()
        .gap(px(16.0))
        .on_press(move || {
            touch.notify();
            if let Some((id, _)) = item() {
                store.apply(SearchAction::Pick(Focus::Result(id)));
            }
        })
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .on_layout(move |bounds: &Bounds<Points>| title_width.set(bounds.size.width.0))
                .accessibility_elements_hidden(true)
                .child(
                    list_rows::name(size, move || visible_title.get())
                        .font_family(family)
                        .number_of_lines(move || if is_sports() { 2_u32 } else { 1 })
                        .text_size(move || {
                            if sports().is_some_and(|hit| hit.event.participants.len() == 2) {
                                visible_title.with(|text| {
                                    text_size_to_fit(
                                        size,
                                        LIST_ITEM,
                                        SANS,
                                        400,
                                        text,
                                        title_width.get(),
                                    )
                                })
                            } else {
                                size.text_px(LIST_ITEM)
                            }
                        })
                        .text_color(move || mark().text()),
                )
                .child(
                    list_rows::second(size, line2, SANS)
                        .number_of_lines(move || if is_sports() { 2_u32 } else { 1 })
                        .text_color(move || mark().secondary()),
                ),
        )
        .child(when(
            move || !is_sports(),
            move || {
                list_rows::small(size, marker, CAPTION)
                    .accessibility_elements_hidden(true)
                    .text_color(move || match item() {
                        Some((_, Some(h)))
                            if h.airing == Airing::Live && mark() != Mark::Focused =>
                        {
                            rgb(kit.with_theme(|t| t.accent.light))
                        }
                        _ => mark().secondary(),
                    })
            },
        ))
}

fn sports_watch_label(watch: SportsWatch) -> Option<&'static str> {
    Some(match watch {
        SportsWatch::Unlisted => tr("Not on your channels"),
        SportsWatch::Unverified(watch) => crate::kit::sports_words::watch_label(watch),
        SportsWatch::Live => tr("Watch live"),
        SportsWatch::Replay => tr("Replay available"),
        SportsWatch::Aired => tr("Previously aired"),
        SportsWatch::Upcoming => return None,
    })
}

fn sports_keyboard_inset(sports: bool, keyboard: f32) -> f32 {
    if sports { keyboard.max(0.0) } else { 0.0 }
}
