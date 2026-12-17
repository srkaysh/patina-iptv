//! The Sports destination uses the normal window's video rectangle and guide style.

mod agenda;
mod timeline;

use iptv_core::sports::leagues::GameNoun;
use iptv_core::sports::{Event, EventStatus, LeagueKey, WatchStatus, leagues};
use iptv_presentation::browse::RailItem;
use iptv_presentation::sports::{GroupKey, Scores};
use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{HEADER_TIMES, HEADER_TITLE, LIST_ITEM, MEDIUM, SANS};
use crate::kit::i18n::{tr, trf};
use crate::kit::layout::{COLUMN_GAP, GuideHeader, PREVIEW_MARGIN};
use crate::kit::list_rows::{self, Mark};
use crate::kit::scale::Scale;
use crate::kit::sports_words::{
    StartWording, empty_fixture_window, event_time_for_league, fixture_noun, kickoff_time,
    league_name, loading_fixtures, watch_label,
};
use crate::kit::ui_kit::{self, TOUCH, round_back};
use crate::stores::sports::{
    ChannelNotice, FixtureCoverage, GuideCoverage, HubHint, Pane, PlaybackIntent, SportsControl,
    SportsStore,
};
use crate::theme::{BRIGHT_TEXT, RADIUS, TEXT_SECONDARY_ALPHA};
use crate::tint;

const GROUP_WIDTH: f32 = 234.0;
const WHITE: u32 = 0xFFFFFF;

#[derive(Clone)]
pub(crate) struct Preview<L, P, N> {
    pub layout: L,
    pub playing: P,
    pub label: N,
    pub fixture: Option<ImageSrc>,
}

pub(crate) fn layer(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    preview: Preview<
        impl Fn() -> GuideHeader + Copy + 'static,
        impl Fn() -> bool + Copy + 'static,
        impl Fn() -> String + Copy + 'static,
    >,
    covered: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let size = Scale::new();
    let Preview {
        layout,
        playing,
        label,
        fixture,
    } = preview;
    let preview = Preview {
        layout: move || {
            let guide = layout();
            if guide.stacked() && !playing() {
                GuideHeader::side_by_side(size)
            } else {
                guide
            }
        },
        playing,
        label,
        fixture,
    };
    let modal =
        computed(move || matches!(store.pane(), Pane::StartOver(..) | Pane::FixtureConsent(_)));
    view()
        .test_id("sports-screen")
        .absolute()
        .inset_0()
        .pt_safe_area()
        .pb_safe_area()
        .bg(move || {
            if playing() {
                rgba(0)
            } else {
                rgb(kit.with_theme(|theme| theme.background.window))
            }
        })
        .accessibility_elements_hidden(covered)
        .child(
            view()
                .flex_1()
                .accessibility_elements_hidden(move || modal.get())
                .pointer_events(move || {
                    if modal.get() {
                        PointerEvents::None
                    } else {
                        PointerEvents::Auto
                    }
                })
                .child({
                    let landscape = preview.clone();
                    when(crate::kit::layout::sports_agenda, move || {
                        agenda::content(store, kit, touch, size, preview.clone(), covered)
                    })
                    .otherwise(move || wide_content(store, kit, touch, size, landscape.clone()))
                }),
        )
        .child(when(
            move || modal.get(),
            move || dialog(store, kit, touch, size),
        ))
}

fn wide_content(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    preview: Preview<
        impl Fn() -> GuideHeader + Copy + 'static,
        impl Fn() -> bool + Copy + 'static,
        impl Fn() -> String + Copy + 'static,
    >,
) -> View {
    let layout = preview.layout;
    view()
        .flex_1()
        .min_h(px(0.0))
        .child(header(store, kit, touch, size, preview))
        .child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .flex_row()
                .bg(move || rgb(kit.with_theme(|theme| theme.background.window)))
                .child(when(
                    move || !store.exploring(),
                    move || navigation(store, kit, touch, size, layout),
                ))
                .child(groups(store, kit, touch, size))
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(timeline::next_schedule_line(store, touch, size))
                        .child(
                            when(
                                move || has_timeline_content(store),
                                move || timeline::grid(store, kit, touch, size),
                            )
                            .otherwise(move || {
                                when(
                                    move || store.hub_header().next_schedule.is_none(),
                                    move || empty(store, size),
                                )
                            }),
                        ),
                ),
        )
}

fn has_timeline_content(store: SportsStore) -> bool {
    let group = store.focus().group;
    !store.group_events(&group).is_empty() || !store.absences(&group).is_empty()
}

fn navigation(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    layout: impl Fn() -> GuideHeader + Copy + 'static,
) -> View {
    use crate::kit::navigation_rail::{self as rail, ItemState};

    let items = computed(move || store.rail_items());
    let expanded = move || matches!(store.pane(), Pane::Rail(_));
    let height = move || {
        let inset = safe_area();
        let available = crate::kit::viewport::size().height.0
            - layout().height
            - inset.top.0
            - inset.bottom.0
            - 16.0;
        rail::item_height_for(available, items.with(Vec::len))
    };
    let part = move |bottom| {
        view().child(dynamic(move || {
            view().children(
                items
                    .get()
                    .into_iter()
                    .filter(move |item| item.at_bottom() == bottom)
                    .map(move |item| {
                        rail::item_button(
                            kit,
                            touch,
                            size,
                            item,
                            ItemState {
                                visible: || true,
                                expanded,
                                focused: move || store.pane() == Pane::Rail(item),
                                selected: move || item == RailItem::Sports,
                                height,
                            },
                            move || store.choose_destination(item),
                        )
                    }),
            )
        }))
    };
    view()
        .test_id("sports-navigation-rail")
        .w(move || {
            px(if expanded() {
                size.of(rail::RAIL_OPEN_W)
            } else {
                rail::RAIL_W
            })
        })
        .flex_shrink_0()
        .overflow_hidden()
        .py(px(8.0))
        .bg(move || rgb(kit.with_theme(|theme| theme.background.panel)))
        .child(part(false))
        .child(view().flex_1())
        .child(part(true))
}

fn header(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    preview: Preview<
        impl Fn() -> GuideHeader + Copy + 'static,
        impl Fn() -> bool + Copy + 'static,
        impl Fn() -> String + Copy + 'static,
    >,
) -> View {
    let layout = preview.layout;
    view()
        .min_h(move || px(layout().height))
        .p(px(PREVIEW_MARGIN))
        .flex_row()
        .gap(move || size.px(COLUMN_GAP))
        .child(preview_card(store, kit, touch, size, preview))
        .child(header_details(store, kit, touch, size))
}

fn preview_card(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    preview: Preview<
        impl Fn() -> GuideHeader + Copy + 'static,
        impl Fn() -> bool + Copy + 'static,
        impl Fn() -> String + Copy + 'static,
    >,
) -> View {
    let Preview {
        layout,
        playing,
        label,
        fixture,
    } = preview;
    let idle = move || !playing();
    let fixture_art = fixture.is_some();
    let can_open = move || playing() && !fixture_art;
    let video = view()
        .test_id("sports-preview")
        .w(move || px(layout().preview.0))
        .h(move || px(layout().preview.1))
        .overflow_hidden()
        .rounded(px(10.0))
        .items_center()
        .justify_center()
        .role(AccessibilityRole::Button)
        .label(|| tr("Back to the player"))
        .accessibility_state(move || AccessibilityState {
            disabled: !can_open(),
            ..Default::default()
        })
        .on_press(move || {
            if can_open() {
                touch.notify();
                store.key(iptv_nav::Action::ReturnToPlayer);
            }
        })
        .bg(move || {
            if idle() {
                rgb(kit.with_theme(|t| t.guide().cell))
            } else {
                rgba(0)
            }
        })
        .child(fixture.map(|src| {
            image(src)
                .absolute()
                .inset_0()
                .w_full()
                .h_full()
                .object_fit(ResizeMode::Cover)
                .accessible(false)
        }))
        .child(when(idle, move || {
            secondary(size, || tr("Nothing playing").to_owned())
        }))
        .child(when(playing, move || {
            view()
                .absolute()
                .bottom(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .px(move || size.px(10.0))
                .py(move || size.px(4.0))
                .bg(tint(0, 170))
                .pointer_events(PointerEvents::None)
                .child(
                    text(move || {
                        if !fixture_art && store.hub_header().hint == Some(HubHint::FullScreen) {
                            tr(if ui_kit::touch_surface() {
                                "Current preview"
                            } else {
                                "Preview · OK for full screen"
                            })
                            .to_owned()
                        } else if !fixture_art && store.hub_header().generic_caption {
                            tr("Current preview").to_owned()
                        } else {
                            label()
                        }
                    })
                    .font_family(SANS)
                    .text_size(move || size.text_px(LIST_ITEM))
                    .text_color(rgb(BRIGHT_TEXT))
                    .number_of_lines(1),
                )
        }));
    view().flex_shrink_0().child(video).child(
        round_back(
            TOUCH,
            0.0,
            move || tint(kit.with_theme(|theme| theme.background.panel), 0xE0),
            || tr("Back"),
            move || {
                touch.notify();
                store.back();
            },
        )
        .test_id("sports-corner-back")
        .focusable(true)
        .absolute()
        .left(px(20.0 - PREVIEW_MARGIN))
        .top(px(16.0 - PREVIEW_MARGIN)),
    )
}

fn channel_notice_text(notice: ChannelNotice) -> &'static str {
    match notice {
        ChannelNotice::ListingEnded => tr("The guide listing has ended"),
        ChannelNotice::NoChannel => tr("Not on your channels"),
        ChannelNotice::Possible => watch_label(WatchStatus::Possible),
    }
}

fn hub_event_time(event: &Event, scores: Scores) -> String {
    if event.status != EventStatus::Postponed {
        return event_time_for_league(event, scores);
    }
    let status = crate::kit::sports_words::postponed_pending();
    let Some(kickoff) = event.interval.map(|range| kickoff_time(range.start())) else {
        return status.to_owned();
    };
    let original = trf("Originally {time}", &[("time", kickoff.as_str().into())]);
    format!("{status}\n{original}")
}

fn header_details(store: SportsStore, kit: Kit, touch: TouchHook, size: Scale) -> View {
    let header = computed(move || store.hub_header());
    view()
        .flex_1()
        .min_w(px(0.0))
        .gap(move || size.px(6.0))
        .child(
            text(move || {
                header.with(|header| {
                    header.event.as_ref().map_or_else(
                        || tr("Sports").to_owned(),
                        |event| league_name(&event.league).to_owned(),
                    )
                })
            })
            .font_family(SANS)
            .text_size(move || size.text_px(HEADER_TIMES))
            .text_color(move || rgb(kit.with_theme(|theme| theme.accent.light))),
        )
        .child(
            title(size, move || {
                header.with(|header| {
                    if let Some(event) = header.event.as_ref() {
                        display_title(store, event)
                    } else if let Some(club) = header.club.as_ref() {
                        club.name.clone()
                    } else {
                        group_label(&store.focus().group)
                    }
                })
            })
            .test_id("sports-focused-event"),
        )
        .child(
            secondary(size, move || {
                header.with(|header| {
                    header.event.as_ref().map_or_else(
                        || header.absence_line.clone().unwrap_or_default(),
                        |event| header_time(event, store.scores(Some(&event.key)), store.now()),
                    )
                })
            })
            .test_id("sports-event-time"),
        )
        .child(
            secondary(size, move || {
                header.with(|header| {
                    header.event.as_ref().map_or_else(
                        || header.absence_next.clone().unwrap_or_default(),
                        |event| {
                            if event.status == EventStatus::Postponed {
                                return String::new();
                            }
                            if let Some(replay) = &header.replay_retention {
                                return match &header.channel {
                                    Some((channel, status)) => {
                                        format!("{channel} · {replay} · {status}")
                                    }
                                    None => replay.clone(),
                                };
                            }
                            if header.channel_notice == Some(ChannelNotice::ListingEnded) {
                                return channel_notice_text(ChannelNotice::ListingEnded).to_owned();
                            }
                            if header.candidate_count > 0 {
                                return crate::kit::sports_words::candidate_status(
                                    header.candidate_count,
                                );
                            }
                            header.channel.as_ref().map_or_else(
                                || tr("Not on your channels").to_owned(),
                                |(channel, status)| format!("{channel} · {status}"),
                            )
                        },
                    )
                })
            })
            .test_id("sports-watch-state"),
        )
        .child(when(
            || !ui_kit::touch_surface(),
            move || {
                text(move || {
                    header.with(|header| {
                        header.hint.map_or_else(String::new, |hint| {
                            let league = header.event.as_ref().map(|event| &event.league);
                            hub_hint_word(hint, league).to_owned()
                        })
                    })
                })
                .font_family(SANS)
                .text_size(move || size.text_px(HEADER_TIMES))
                .text_color(rgb(BRIGHT_TEXT))
                .number_of_lines(1)
                .test_id("sports-ok-hint")
            },
        ))
        .child(when(
            move || {
                !store.hub_header().load.empty_favorites
                    && store.fixtures().enabled
                    && store.snapshot().fixture_status == FixtureCoverage::Stale
            },
            move || {
                secondary(size, || {
                    tr("Fixture coverage is incomplete or out of date").to_owned()
                })
            },
        ))
        .child(actions(store, touch, size))
}

fn actions(store: SportsStore, touch: TouchHook, size: Scale) -> impl IntoElement {
    let controls = computed(move || {
        let next_schedule = store.hub_header().next_schedule;
        store
            .controls()
            .into_iter()
            .filter(|action| !timeline::schedule_line_control(action, next_schedule.as_ref()))
            .collect::<Vec<_>>()
    });
    dynamic(move || {
        view()
            .w_full()
            .min_w(px(0.0))
            .flex_row()
            .flex_wrap()
            .gap(move || size.px(6.0))
            .children(controls.get().into_iter().map(move |action| {
                let label_action = action.clone();
                let selected = action.clone();
                control(
                    size,
                    touch,
                    move || control_label(&label_action, store),
                    move || store.pane() == Pane::Controls(selected.clone()),
                    move || store.control(action.clone()),
                )
                .flex_shrink_0()
                .max_w(percentage(1.0))
            }))
    })
}

fn hub_hint_word(hint: HubHint, league: Option<&LeagueKey>) -> &'static str {
    if hint == HubHint::WatchOrReplay {
        return league
            .map_or(StartWording::Generic, StartWording::for_league)
            .watch_hint();
    }
    tr(match hint {
        HubHint::WatchOrReplay => "OK: watch live or from the start",
        HubHint::Preview => "OK: preview · OK again: full screen",
        HubHint::FullScreen => "OK: full screen",
        HubHint::Channels => "OK: see the channels",
        HubHint::Reminder => "OK: see the reminder",
        HubHint::ClubOptions => "OK: see club options",
        HubHint::ClubGuide => "Right: guide listing",
        HubHint::WatchCup => "OK to watch this channel now",
        HubHint::Replay => "OK: see the replay",
    })
}

fn header_time(event: &Event, scores: Scores, now: i64) -> String {
    use crate::kit::clock::{date_only, time_only};

    if event.status == EventStatus::Postponed {
        return hub_event_time(event, scores);
    }
    let status = match event.status {
        EventStatus::Scheduled => tr("Upcoming"),
        EventStatus::Live => tr("Live"),
        EventStatus::Final => crate::kit::sports_words::finished_label(Some(&event.league)),
        EventStatus::Postponed => crate::kit::sports_words::postponed_pending(),
        EventStatus::Canceled => tr("Canceled"),
        EventStatus::Unknown => tr("Time to be announced"),
    };
    let mut line = status.to_owned();
    if let Some(start) = event.interval.map(|range| range.start()) {
        let time = time_only(start);
        let start_label = StartWording::for_league(&event.league).header_time(time);
        let date = date_only(start);
        if date != date_only(now) {
            line.push_str(" · ");
            line.push_str(&date);
        }
        line.push_str(" · ");
        line.push_str(&start_label);
    }
    if let Some([first, second]) = scores.for_event(event) {
        line.push_str(&format!(" · {first}–{second}"));
    }
    line
}

fn groups(store: SportsStore, kit: Kit, touch: TouchHook, size: Scale) -> View {
    let groups = computed(move || store.groups());
    view()
        .test_id("sports-groups")
        .w(move || size.px(GROUP_WIDTH))
        .style_when(ui_kit::touch_surface, |style| {
            style.max_w(move || px(crate::kit::viewport::size().width.0 * 0.30))
        })
        .flex_shrink_0()
        .px(move || size.px(8.0))
        .pb(move || size.px(4.0))
        .child(scroll().flex_1().scrollbar(false).child(dynamic(move || {
            view().children(groups.get().into_iter().map(move |group| {
                let g = group.clone();
                let selected = computed(move || store.focus().group == g);
                let group_name = group.clone();
                let visible_name = group.clone();
                let menu_group = group.clone();
                let options = move || {
                    touch.notify();
                    store.open_group_options(menu_group.clone());
                };
                list_rows::row(size, list_rows::ROW, move || {
                    Mark::of(
                        selected.get() && store.pane() == Pane::Groups,
                        selected.get(),
                    )
                })
                .role(AccessibilityRole::Tab)
                .label(move || group_label(&group_name))
                .accessibility_state(move || AccessibilityState {
                    selected: selected.get(),
                    ..Default::default()
                })
                .on_press(move || {
                    touch.notify();
                    store.select_group(group.clone());
                })
                .on_long_press(options.clone())
                .on_context_menu(move |_: &nsh_core::ContextMenuEvent| options())
                .child(
                    list_rows::name(size, move || group_label(&visible_name)).text_color(
                        move || {
                            if selected.get() && store.pane() != Pane::Groups {
                                rgb(kit.with_theme(|theme| theme.accent.light))
                            } else {
                                Mark::of(selected.get(), false).text()
                            }
                        },
                    ),
                )
            }))
        })))
}

fn empty(store: SportsStore, size: Scale) -> View {
    view()
        .test_id("sports-empty")
        .p(move || size.px(24.0))
        .gap(move || size.px(12.0))
        .items_start()
        .child(title(size, move || {
            let load = store.hub_header().load;
            if load.empty_favorites {
                return tr("No favorites yet").to_owned();
            }
            let group = store.focus().group;
            let noun = fixture_noun(match &group {
                GroupKey::League(league) => Some(league),
                _ => None,
            });
            let snapshot = store.snapshot();
            let text = if matches!(store.pane(), Pane::FixtureConsent(_)) {
                tr("Sports schedules and scores are off")
            } else if load.fixtures_failed {
                fixtures_failed(noun)
            } else if store.exploring()
                && store.fixtures().enabled
                && snapshot.fixture_status == FixtureCoverage::Complete
            {
                empty_fixture_window(noun)
            } else if store.exploring()
                && store.fixtures().enabled
                && matches!(
                    snapshot.fixture_status,
                    FixtureCoverage::Stale | FixtureCoverage::Partial
                )
            {
                tr("Fixture coverage is incomplete or out of date")
            } else if store.exploring() && store.fixtures().enabled {
                if load.reading_guide {
                    loading_fixtures(noun)
                } else {
                    fixtures_failed(noun)
                }
            } else if load.reading_guide {
                tr("Reading sports airings…")
            } else if load.guide_failed {
                tr("Sports guide coverage is unavailable")
            } else if snapshot.guide == GuideCoverage::Stale {
                tr("Sports guide data may be out of date")
            } else if group == GroupKey::Following {
                tr("Add teams or leagues to Favorites from their options")
            } else if matches!(group, GroupKey::League(league)
                if leagues::Schedule::for_league(&league.0).followed_matchday)
                && snapshot.fixture_status == FixtureCoverage::Complete
            {
                empty_fixture_window(noun)
            } else {
                tr("No sports airings listed on your channels")
            };
            text.to_owned()
        }))
}

fn fixtures_failed(noun: GameNoun) -> &'static str {
    tr(match noun {
        GameNoun::Game => "Sports fixtures are unavailable",
        GameNoun::Match => "Matches couldn't be loaded. Your channels still work.",
    })
}

fn dialog(store: SportsStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    view()
        .test_id("sports-dialog")
        .absolute()
        .inset_0()
        .child(confirmation(store, kit, touch, size))
}

fn confirmation(store: SportsStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    view()
        .absolute()
        .inset_0()
        .bg(tint(0, 170))
        .items_center()
        .justify_center()
        .child(dynamic(move || match store.pane() {
            Pane::FixtureConsent(at) => Some(fixture_consent(store, kit, touch, size, at)),
            Pane::StartOver(option, at, _, matchup) => {
                let live = option.clone();
                let from_start = option.clone();
                let dismiss = option.clone();
                Some(
                    ui_kit::dialog_card_kit(kit, size, 540.0)
                        .test_id("sports-details")
                        .child(
                            title(size, move || matchup.clone())
                                .number_of_lines(4)
                                .test_id("sports-details-title"),
                        )
                        .child(secondary(size, || {
                            tr("How would you like to watch?").to_owned()
                        }))
                        .child(
                            view()
                                .test_id("sports-start-over")
                                .flex_row()
                                .flex_wrap()
                                .gap(move || size.px(8.0))
                                .child(control(
                                    size,
                                    touch,
                                    move || {
                                        crate::kit::sports_words::StartWording::for_replay(
                                            store.event(&from_start.event).as_ref(),
                                            from_start.airing,
                                            store.now(),
                                        )
                                        .replay()
                                        .to_owned()
                                    },
                                    move || at == 0,
                                    move || {
                                        store.answer_watch(&option, Some(PlaybackIntent::StartOver))
                                    },
                                ))
                                .child(control(
                                    size,
                                    touch,
                                    || tr("Watch live").to_owned(),
                                    move || at == 1,
                                    move || store.answer_watch(&live, Some(PlaybackIntent::Live)),
                                )),
                        )
                        .child(control(
                            size,
                            touch,
                            || tr("Back").to_owned(),
                            || false,
                            move || store.answer_watch(&dismiss, None),
                        )),
                )
            }
            _ => None,
        }))
}

fn fixture_consent(store: SportsStore, kit: Kit, touch: TouchHook, size: Scale, at: usize) -> View {
    view()
        .test_id("sports-fixture-consent")
        .w(move || {
            percentage(if crate::kit::layout::sports_agenda() {
                0.94
            } else {
                0.68
            })
        })
        .max_w(px(760.0))
        .rounded(px(RADIUS))
        .bg(move || rgb(kit.with_theme(|theme| theme.background.panel)))
        .p(move || size.px(22.0))
        .gap(move || size.px(10.0))
        .child(title(size, move || {
            if store.fixtures().espn {
                tr("Enable fixture data from ESPN?").to_owned()
            } else {
                tr("Enable sports fixture data?").to_owned()
            }
        }))
        .child(secondary(size, || {
            tr("Sports schedules and scores use league and date queries.").to_owned()
        }))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .gap(move || size.px(8.0))
                .child(control(
                    size,
                    touch,
                    || tr("Cancel").to_owned(),
                    move || at == 0,
                    move || store.back(),
                ))
                .child(control(
                    size,
                    touch,
                    || tr("Enable fixture data").to_owned(),
                    move || at == 1,
                    move || store.enable_fixtures(),
                )),
        )
}

fn control(
    size: Scale,
    touch: TouchHook,
    label: impl Fn() -> String + Clone + 'static,
    focused: impl Fn() -> bool + Clone + 'static,
    press: impl Fn() + 'static,
) -> View {
    let selected = focused.clone();
    let mark = computed(move || Mark::of(focused(), true));
    view()
        .min_h(move || {
            let height = size.px(40.0);
            if crate::kit::layout::sports_agenda()
                || crate::wiring::device::handheld(crate::wiring::device::host().form_factor)
            {
                height.max(px(TOUCH))
            } else {
                height
            }
        })
        .px(move || size.px(12.0))
        .py(move || size.px(4.0))
        .justify_center()
        .rounded(px(RADIUS))
        .bg(move || mark.get().bg())
        .role(AccessibilityRole::Button)
        .label(label.clone())
        .focusable(true)
        .accessibility_state(move || AccessibilityState {
            selected: selected(),
            ..Default::default()
        })
        .on_press(move || {
            touch.notify();
            press();
        })
        .child(
            text(label)
                .number_of_lines(1)
                .text_overflow(nsh_core::EllipsizeMode::Tail)
                .font_family(SANS)
                .text_size(move || size.text_px(LIST_ITEM))
                .text_color(move || mark.get().text()),
        )
}

fn title(size: Scale, label: impl Fn() -> String + 'static) -> Text {
    text(label)
        .font_family(SANS)
        .font_weight(MEDIUM)
        .text_size(move || size.text_px(HEADER_TITLE))
        .text_color(rgb(BRIGHT_TEXT))
        .number_of_lines(2)
}

fn secondary(size: Scale, label: impl Fn() -> String + 'static) -> Text {
    text(label)
        .font_family(SANS)
        .text_size(move || size.text_px(HEADER_TIMES))
        .text_color(tint(WHITE, TEXT_SECONDARY_ALPHA))
        .number_of_lines(2)
}

pub(super) fn group_label(group: &GroupKey) -> String {
    crate::kit::sports_words::group_label(group)
}

fn display_title(store: SportsStore, event: &Event) -> String {
    let snapshot = store.snapshot();
    let roles = snapshot
        .venue_roles
        .get(&event.key)
        .map_or(&[][..], |r| &r[..]);
    let label = snapshot.fixture_labels.get(&event.key).map(String::as_str);
    crate::kit::sports_fit::full_title(event, roles, label)
}

fn control_label(control: &SportsControl, store: SportsStore) -> String {
    match control {
        SportsControl::Now => tr("Now"),
        SportsControl::Search if store.hub_header().load.empty_favorites => {
            tr("Find a team or league")
        }
        SportsControl::Search => tr("Search"),
        SportsControl::Scores if store.scores(None) == Scores::Visible => tr("Hide scores"),
        SportsControl::Scores => tr("Show scores"),
        SportsControl::AddPlaylist => tr("Add a playlist"),
        SportsControl::Settings => tr("Settings"),
        SportsControl::Refresh => {
            let load = store.hub_header().load;
            if load.guide_failed || load.fixtures_failed {
                tr("Try again")
            } else if store.exploring() {
                tr("Update fixtures")
            } else {
                tr("Update guide")
            }
        }
        SportsControl::Next(key) => tr(
            match fixture_noun(store.event(key).as_ref().map(|event| &event.league)) {
                GameNoun::Game => "Next game",
                GameNoun::Match => "Next match",
            },
        ),
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::sports::{Hooks, Snapshot};
    use iptv_core::sports::{Interval, LeagueKey, Team, TeamKey};
    use nsh_core::element::{Runtime, create_root};

    #[test]
    fn hub_header_and_event_time_use_localized_finished_status() {
        use crate::kit::i18n::in_language;
        use iptv_core::sports::EventKey;

        let mut event = Event {
            key: EventKey("generated-final".into()),
            league: LeagueKey("nba".into()),
            participants: Vec::new(),
            interval: None,
            status: EventStatus::Final,
            scores: Some([3, 1]),
        };
        for (language, league, finish, unknown) in [
            ("en", "nba", "Final", "Time to be announced"),
            ("en", "premier-league", "Full time", "Time to be announced"),
            ("fr", "nba", "Terminé", "Horaire à confirmer"),
            (
                "fr",
                "premier-league",
                "Fin du match",
                "Horaire à confirmer",
            ),
        ] {
            event.league = LeagueKey(league.into());
            in_language(language, || {
                assert_eq!(header_time(&event, Scores::Hidden, 0), finish);
                // Agenda and timeline use the same status and score masking.
                assert_eq!(
                    hub_event_time(&event, Scores::Hidden),
                    format!("{finish} · {unknown}")
                );
            });
        }
    }

    #[test]
    fn fixture_loading_and_empty_copy_uses_the_league_noun() {
        use crate::kit::i18n::in_language;

        for (language, league, loading, failed, empty) in [
            (
                "en",
                "nfl",
                "Loading sports fixtures…",
                "Sports fixtures are unavailable",
                "No games scheduled in this window",
            ),
            (
                "en",
                "premier-league",
                "Loading matches…",
                "Matches couldn't be loaded. Your channels still work.",
                "No matches scheduled in this window",
            ),
            (
                "fr",
                "nfl",
                "Chargement du calendrier sportif…",
                "Le calendrier sportif est indisponible",
                "Aucun match prévu sur cette période",
            ),
            (
                "fr",
                "premier-league",
                "Chargement des matchs…",
                "Impossible de charger les matchs. Vos chaînes restent disponibles.",
                "Aucun match prévu sur cette période",
            ),
        ] {
            let noun = fixture_noun(Some(&LeagueKey(league.into())));
            in_language(language, || {
                assert_eq!(loading_fixtures(noun), loading);
                assert_eq!(fixtures_failed(noun), failed);
                assert_eq!(empty_fixture_window(noun), empty);
            });
        }
    }

    #[test]
    fn wide_timeline_stays_visible_when_the_only_row_is_a_bye() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let window = Interval::new(0, 7_200).unwrap();
            let store = SportsStore::new(
                Hooks::default(),
                crate::stores::surfaces::SurfacesStore::new(),
                3_600,
                window,
                window,
            );
            assert!(!has_timeline_content(store));

            let team = Team {
                key: TeamKey("generated-team".into()),
                name: "Generated Team".into(),
                initials: "GT".into(),
                short_name: None,
            };
            let league = LeagueKey("nfl".into());
            let mut snapshot = Snapshot {
                complete_fixture_windows: [(league.clone(), window)].into(),
                directory: [(league, vec![team.clone()])].into(),
                ..Snapshot::default()
            };
            snapshot.follows.teams.insert(team.key);
            store.publish(Some(snapshot));
            assert!(has_timeline_content(store));
        });
        owner.dispose();
    }

    #[test]
    fn a_game_with_no_report_is_headed_upcoming_during_its_slot() {
        use crate::kit::i18n::in_language;
        use iptv_core::sports::{Event, EventKey, EventStatus, LeagueKey};

        let mut event = Event {
            key: EventKey("generated-unreported".into()),
            league: LeagueKey("generated-league".into()),
            participants: Vec::new(),
            interval: iptv_core::sports::Interval::new(1_000, 4_600),
            status: EventStatus::Scheduled,
            scores: None,
        };
        in_language("en", || {
            for (status, head) in [
                (EventStatus::Scheduled, "Upcoming"),
                (EventStatus::Unknown, "Time to be announced"),
            ] {
                event.status = status;
                let said = header_time(&event, Scores::Hidden, 2_000);
                assert!(said.starts_with(head), "{said}");
            }
        });
    }
}
