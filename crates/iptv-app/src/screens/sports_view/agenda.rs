//! A single scrollable schedule for narrow windows and handheld devices.

use iptv_core::sports::{Event, EventStatus, leagues::Schedule};
use iptv_presentation::{
    browse::RailItem,
    sports::{Absence, GroupKey, fit_matchup, live_now},
};
use nsh_core::prelude::*;

use super::hub_event_time;
use super::{
    Preview, control, display_title, empty, group_label, preview_card, secondary,
    timeline::team_logo,
};
use crate::kit::facts::{Kit, TouchHook};
use crate::kit::fonts::{LIST_ITEM, MEDIUM, SANS, text_size_to_fit, text_width};
use crate::kit::i18n::{tr, trf};
use crate::kit::layout::{GuideHeader, PREVIEW_MARGIN};
use crate::kit::scale::Scale;
use crate::kit::ui_kit;
use crate::stores::sports::{AgendaAction, ChoiceOrder, OpenEventFrom, Pane, SportsStore};
use crate::theme::{BRIGHT_TEXT, RADIUS};

#[derive(Clone, PartialEq, Eq)]
enum Entry {
    Game(Event),
    Absence(Absence),
}

fn agenda_entries(store: SportsStore) -> Vec<Entry> {
    let group = store.focus().group;
    let events = store.group_events(&group);
    let absences = store.absences(&group);
    let followed = &store.snapshot().follows.teams;
    let (first_absences, remaining_absences): (Vec<_>, Vec<_>) = store
        .rows(&events, &absences)
        .into_iter()
        .filter_map(|row| row.absence.cloned())
        .partition(|absence| followed.contains(&absence.team.key));
    let (saved_live, slate): (Vec<_>, Vec<_>) = events.into_iter().partition(|event| {
        group == GroupKey::Today
            && live_now(event.status, event.interval, store.now())
            && Schedule::for_league(&event.league.0).followed_matchday
            && event
                .participants
                .iter()
                .any(|team| followed.contains(&team.key))
    });
    let (kept, slate): (Vec<_>, Vec<_>) = slate.into_iter().partition(|event| {
        event.status == EventStatus::Final
            && store
                .channel_facts(&event.key, ChoiceOrder::SNAPSHOT)
                .finished
                .is_some()
    });
    saved_live
        .into_iter()
        .map(Entry::Game)
        .chain(first_absences.into_iter().map(Entry::Absence))
        .chain(kept.into_iter().chain(slate).map(Entry::Game))
        .chain(remaining_absences.into_iter().map(Entry::Absence))
        .collect()
}

pub(super) fn content(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    preview: Preview<
        impl Fn() -> GuideHeader + Copy + 'static,
        impl Fn() -> bool + Copy + 'static,
        impl Fn() -> String + Copy + 'static,
    >,
    covered: impl Fn() -> bool + Copy + 'static,
) -> View {
    let layout = preview.layout;
    let entries = computed(move || agenda_entries(store));
    let list_ref = element_ref();
    let pan_generation = computed(move || store.timeline_facts().pan_generation);
    let last_pan = stored(pan_generation.get());
    let last_empty_row = stored(None);
    let last_group = stored(None);
    let last_covered = stored(covered());
    effect(move || {
        let covered = covered();
        let uncovered = last_covered.with(|last| std::mem::replace(last, covered)) && !covered;
        let generation = pan_generation.get();
        let focus = store.focus();
        let empty_row = focus
            .row
            .as_ref()
            .filter(|_| focus.event.is_none())
            .cloned();
        let panned = last_pan.with(|last| std::mem::replace(last, generation) != generation);
        let changed_row = last_empty_row.with(|last| {
            let changed = *last != empty_row;
            *last = empty_row;
            changed
        });
        let changed_group = last_group
            .with(|last| last.replace(focus.group.clone()).as_ref() != Some(&focus.group));
        if changed_group && !panned {
            list_ref.scroll_to_index(0, percentage(0.0), px(0.0), false);
            return;
        }
        untracked(|| {
            let restore = uncovered
                && focus.group == GroupKey::Today
                && focus
                    .event
                    .as_ref()
                    .and_then(|key| store.event(key))
                    .is_some_and(|event| Schedule::for_league(&event.league.0).followed_matchday);
            if !panned && !changed_row && !restore {
                return;
            }
            if let Some(index) = entries.with(|entries| {
                entries.iter().position(|entry| match entry {
                    Entry::Game(event) => focus.event.as_ref() == Some(&event.key),
                    Entry::Absence(absence) => {
                        focus.event.is_none() && focus.row.as_ref() == Some(&absence.row_key())
                    }
                })
            }) {
                list_ref.scroll_to_index(index as u32, percentage(0.0), px(0.0), false);
            }
        });
    });
    view()
        .test_id("sports-agenda")
        .flex_1()
        .min_h(px(0.0))
        .child(
            view()
                .p(px(PREVIEW_MARGIN))
                .flex_row()
                .gap(px(PREVIEW_MARGIN))
                .items_center()
                .child(preview_card(store, kit, touch, size, preview))
                .child(when(
                    move || !layout().stacked(),
                    move || super::title(size, || tr("Sports").to_owned()),
                )),
        )
        .child(
            view()
                .test_id("sports-agenda-body")
                .bg(move || rgb(kit.with_theme(|theme| theme.background.window)))
                .flex_1()
                .min_h(px(0.0))
                .child(when(
                    move || !store.exploring(),
                    move || navigation(store, kit, touch, size),
                ))
                .child(groups(store, touch, size))
                .child(
                    view()
                        .test_id("sports-agenda-actions")
                        .flex_shrink_0()
                        .px(px(PREVIEW_MARGIN))
                        .child(super::actions(store, touch, size)),
                )
                .child(super::timeline::next_schedule_line(store, touch, size))
                .child(
                    when(
                        move || entries.with(Vec::is_empty),
                        move || {
                            when(
                                move || store.hub_header().next_schedule.is_none(),
                                move || empty(store, size),
                            )
                        },
                    )
                    .otherwise(move || {
                        list(
                            move || entries.with(Vec::len),
                            move |at| {
                                let entry = computed(move || {
                                    entries.with(|entries| entries.get(at.index()).cloned())
                                });
                                dynamic(move || {
                                    entry.get().map(|entry| match entry {
                                        Entry::Game(event) => card(store, kit, touch, size, event),
                                        Entry::Absence(absence) => {
                                            absence_card(store, kit, touch, size, absence)
                                        }
                                    })
                                })
                            },
                        )
                        .test_id("sports-agenda-events")
                        .element_ref(&list_ref)
                        .estimated_item_size(move || px((76.0 * size.get()).max(72.0)))
                        .flex_1()
                    }),
                ),
        )
}

fn navigation(store: SportsStore, kit: Kit, touch: TouchHook, size: Scale) -> impl IntoElement {
    use crate::kit::navigation_rail::{self as rail, ItemState};
    const TAB_WIDTH: f32 = 44.0;
    let rail_ref = element_ref();
    let items = computed(move || store.rail_items());
    let offset = signal(0.0_f32);
    let focused = computed(move || {
        let Pane::Rail(item) = store.pane() else {
            return None;
        };
        items.with(|items| items.iter().position(|candidate| *candidate == item))
    });
    effect(move || {
        if let Some(at) = focused.get() {
            let pitch = TAB_WIDTH + 2.0 * rail::ITEM_SIDE_MARGIN;
            let left = at as f32 * pitch;
            let width = crate::kit::viewport::size().width.0;
            let current = offset.get_untracked();
            let next = if left < current {
                left
            } else if left + pitch > current + width {
                left + pitch - width
            } else {
                return;
            };
            rail_ref.scroll_to(Point::new(px(next), px(0.0)), false);
        }
    });
    strip(size)
        .test_id("sports-navigation-rail")
        .element_ref(&rail_ref)
        .on_scroll(move |event: &ScrollEvent| offset.set(event.offset.x.0))
        .bg(move || rgb(kit.with_theme(|theme| theme.background.panel)))
        .child(dynamic(move || {
            view()
                .flex_row()
                .children(items.get().into_iter().map(move |item| {
                    rail::item_button(
                        kit,
                        touch,
                        size,
                        item,
                        ItemState {
                            visible: || true,
                            expanded: || false,
                            focused: move || store.pane() == Pane::Rail(item),
                            selected: move || item == RailItem::Sports,
                            height: || 44.0,
                        },
                        move || store.choose_destination(item),
                    )
                    .w(move || {
                        px(if item == RailItem::Sports && ui_kit::touch_surface() {
                            ui_kit::TOUCH
                        } else {
                            TAB_WIDTH
                        })
                    })
                    .flex_shrink_0()
                }))
        }))
}

fn groups(store: SportsStore, touch: TouchHook, size: Scale) -> impl IntoElement {
    let groups = computed(move || store.groups());
    strip(size)
        .test_id("sports-agenda-groups")
        .child(dynamic(move || {
            row(size).children(groups.get().into_iter().map(move |group| {
                let label = group.clone();
                let selected = group.clone();
                let menu_group = group.clone();
                let options = move || {
                    touch.notify();
                    store.open_group_options(menu_group.clone());
                };
                control(
                    size,
                    touch,
                    move || group_label(&label),
                    move || store.focus().group == selected,
                    move || store.select_group(group.clone()),
                )
                .role(AccessibilityRole::Tab)
                .on_long_press(options.clone())
                .on_context_menu(move |_: &nsh_core::ContextMenuEvent| options())
                .flex_shrink_0()
            }))
        }))
}

fn strip(size: Scale) -> Scroll {
    scroll()
        .horizontal()
        .h(move || px(48.0_f32.max(size.of(40.0)) + 6.0))
        .flex_shrink_0()
        .scrollbar(false)
}

fn row(size: Scale) -> View {
    view()
        .flex_row()
        .px(px(PREVIEW_MARGIN))
        .gap(move || size.px(6.0))
}

fn absence_card(
    store: SportsStore,
    kit: Kit,
    touch: TouchHook,
    size: Scale,
    absence: Absence,
) -> View {
    let row = absence.row_key();
    let cup_row = stored(row.clone());
    let selected = computed(move || {
        let focus = store.focus();
        focus.event.is_none() && focus.row.as_ref() == Some(&row)
    });
    let absence = stored(absence);
    let content = computed(move || absence.with(|absence| store.absence_text(absence)));
    let words = move || content.with(|content| content.title.clone());
    let name = move || absence.with(|absence| absence.team.name.clone());
    view()
        .px(px(PREVIEW_MARGIN))
        .py(px(3.0))
        .child(
            view()
                .test_id("sports-agenda-absence")
                .role(AccessibilityRole::Button)
                .label(name)
                .hint(words)
                .accessibility_state(move || AccessibilityState {
                    selected: selected.get(),
                    ..Default::default()
                })
                .focusable(true)
                .min_h(px(66.0))
                .p(move || size.px(12.0))
                .gap(move || size.px(3.0))
                .rounded(px(RADIUS))
                .bg(move || rgb(kit.with_theme(|theme| theme.guide().cell)))
                .on_press(move || {
                    touch.notify();
                    let row = absence.with(|absence| absence.row_key());
                    store.activate_team(&row);
                })
                .child(
                    text(name)
                        .font_family(SANS)
                        .font_weight(MEDIUM)
                        .text_size(move || size.text_px(LIST_ITEM))
                        .text_color(move || {
                            rgb(if selected.get() {
                                kit.with_theme(|theme| theme.accent.light)
                            } else {
                                BRIGHT_TEXT
                            })
                        }),
                )
                .child(secondary(size, move || {
                    content.with(|content| content.status.clone())
                }))
                .child(dynamic(move || {
                    content
                        .with(|content| content.next.clone())
                        .map(|next| secondary(size, move || next.clone()))
                })),
        )
        .child(when(
            move || content.with(|content| content.reminder.is_some()),
            move || {
                secondary(size, move || {
                    content.with(|content| content.reminder.clone().unwrap_or_default())
                })
            },
        ))
        .child(when(
            move || content.with(|content| content.cup.is_some()),
            move || {
                super::timeline::cup_line(store, touch, size, absence, move || {
                    matches!(store.pane(), Pane::ClubGuide)
                        && cup_row.with(|row| store.focus().row.as_ref() == Some(row))
                })
            },
        ))
}

fn card(store: SportsStore, kit: Kit, touch: TouchHook, size: Scale, event: Event) -> View {
    let selected_key = event.key.clone();
    let selected = computed(move || store.focus().event.as_ref() == Some(&selected_key));
    let event_key = event.key.clone();
    let availability = computed({
        let event = event.clone();
        move || {
            let facts = store.channel_facts(&event.key, ChoiceOrder::SNAPSHOT);
            if event.status != EventStatus::Postponed
                && let Some((_, status)) = facts.first
            {
                return Some(status.to_owned());
            }
            if facts.candidates > 0
                && event.status != EventStatus::Postponed
                && facts.notice != Some(crate::stores::sports::ChannelNotice::ListingEnded)
            {
                return Some(crate::kit::sports_words::candidate_status(facts.candidates));
            }
            facts
                .notice
                .map(|notice| super::channel_notice_text(notice).to_owned())
        }
    });
    let label = event.clone();
    let context_key = event.key.clone();
    let more_name = event.clone();
    let options = move || {
        touch.notify();
        store.open_event(&context_key, OpenEventFrom::Agenda(AgendaAction::Details));
    };
    let participants = stored(event.clone());
    let width = signal(0.0_f32);
    let teams = dynamic(move || {
        participants.with(|event| {
            let snapshot = store.snapshot();
            let roles = snapshot
                .venue_roles
                .get(&event.key)
                .map_or(&[][..], |r| &r[..]);
            let matchup = event.matchup(roles);
            let displayed = match (matchup.display_pair(), matchup.teams()) {
                (Some([first, second]), _) => vec![first.team, second.team],
                (None, [team]) => vec![team],
                _ => Vec::new(),
            };
            (!displayed.is_empty()).then(|| {
                view()
                    .flex_row()
                    .flex_shrink_0()
                    .gap(move || size.px(4.0))
                    .children(displayed.into_iter().map(|team| {
                        team_logo(store, kit, size, team, 44.0)
                            .h(move || px(size.text_scaled(38.0)))
                            .bg(move || rgb(kit.with_theme(|theme| theme.guide().row_cell)))
                    }))
            })
        })
    });
    let fitted_title = computed(move || {
        participants.with(|event| {
            let snapshot = store.snapshot();
            let roles = snapshot
                .venue_roles
                .get(&event.key)
                .map_or(&[][..], |r| &r[..]);
            let matchup = event.matchup(roles);
            let width = width.get();
            if width <= 0.0 || matchup.display_pair().is_none() {
                return display_title(store, event);
            }
            let measure = text_width(size, LIST_ITEM, SANS, 500);
            fit_matchup(matchup, true, |text| {
                text.lines().all(|line| measure(line) <= width)
            })
        })
    });
    view()
        .px(px(PREVIEW_MARGIN))
        .py(px(3.0))
        .flex_row()
        .items_center()
        .child(
            view()
                .test_id("sports-agenda-event")
                .role(AccessibilityRole::Button)
                .label(move || display_title(store, &label))
                .hint({
                    let event = event.clone();
                    move || {
                        let time = store
                            .channel_facts(&event.key, ChoiceOrder::SNAPSHOT)
                            .finished
                            .unwrap_or_else(|| {
                                hub_event_time(&event, store.scores(Some(&event.key)), store.now())
                            });
                        if let Some(label) = availability.get() {
                            format!("{time} · {label}")
                        } else {
                            time
                        }
                    }
                })
                .accessibility_state(move || AccessibilityState {
                    selected: selected.get(),
                    ..Default::default()
                })
                .focusable(true)
                .min_h(px(66.0))
                .flex_1()
                .min_w(px(0.0))
                .p(move || size.px(12.0))
                .flex_row()
                .items_center()
                .gap(move || size.px(10.0))
                .rounded(px(RADIUS))
                .bg(move || rgb(kit.with_theme(|theme| theme.guide().cell)))
                .on_press(move || {
                    touch.notify();
                    store.open_event(&event_key, OpenEventFrom::Agenda(AgendaAction::Play));
                })
                .on_long_press(options.clone())
                .on_context_menu({
                    let options = options.clone();
                    move |_: &nsh_core::ContextMenuEvent| options()
                })
                .child(teams)
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .on_layout(move |bounds: &Bounds<Points>| width.set(bounds.size.width.0))
                        .gap(move || size.px(3.0))
                        .child(
                            text(move || fitted_title.get())
                                .font_family(SANS)
                                .font_weight(MEDIUM)
                                .text_size(move || {
                                    if participants.with(|event| event.participants.len() == 2) {
                                        fitted_title.with(|text| {
                                            text_size_to_fit(
                                                size,
                                                LIST_ITEM,
                                                SANS,
                                                500,
                                                text,
                                                width.get(),
                                            )
                                        })
                                    } else {
                                        size.text_px(LIST_ITEM)
                                    }
                                })
                                .text_color(move || {
                                    rgb(if selected.get() {
                                        kit.with_theme(|theme| theme.accent.light)
                                    } else {
                                        BRIGHT_TEXT
                                    })
                                })
                                .number_of_lines(2),
                        )
                        .child(secondary(size, move || {
                            store
                                .channel_facts(&event.key, ChoiceOrder::SNAPSHOT)
                                .finished
                                .unwrap_or_else(|| {
                                    hub_event_time(
                                        &event,
                                        store.scores(Some(&event.key)),
                                        store.now(),
                                    )
                                })
                        }))
                        .child(when(
                            move || availability.get().is_some(),
                            move || {
                                secondary(size, move || {
                                    availability.get().unwrap_or_default().to_owned()
                                })
                                .test_id("sports-agenda-watch-state")
                                .accessible(false)
                            },
                        )),
                ),
        )
        .child(
            ui_kit::round_more(
                || 36.0,
                move || rgb(kit.with_theme(|theme| theme.guide().cell)),
                move || {
                    trf(
                        "More options for {name}",
                        &[("name", display_title(store, &more_name).as_str().into())],
                    )
                },
                options,
            )
            .test_id("sports-agenda-options")
            .flex_shrink_0()
            .ml(px(4.0)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use iptv_core::sports::{
        EventKey, EventStatus, Interval, LeagueKey, Team, TeamKey, WatchStatus,
    };
    use iptv_nav::Action;
    use iptv_presentation::sports::{GroupKey, RowKey};
    use nsh_core::element::{Runtime, create_root};

    use crate::stores::sports::{Choice, Hooks, Snapshot};
    use iptv_core::{live::Identity, sports::WatchOption};

    #[test]
    fn followed_idle_teams_appear_first_in_the_league_and_favorites_agendas() {
        use iptv_core::sports::{EventKey, EventStatus};
        use iptv_runtime::sports::SportsFollows;

        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let today = Interval::new(0, 86_400).unwrap();
            let window = Interval::new(0, 12 * 86_400).unwrap();
            let store = SportsStore::new(
                Hooks {
                    agenda: || true,
                    ..Hooks::default()
                },
                crate::stores::surfaces::SurfacesStore::new(),
                100,
                today,
                window,
            );
            store.show(false);
            for (league, next_start, status) in [
                ("nfl", 7 * 86_400 + 100, "Bye week"),
                ("nba", 86_400 + 100, "No game tonight"),
            ] {
                let league = LeagueKey(league.into());
                let make_team = |name: &str, code: &str| Team {
                    key: TeamKey(format!("{}:{}", league.0, name.to_lowercase())),
                    name: name.to_owned(),
                    initials: code.to_owned(),
                    short_name: None,
                };
                let idle = make_team("Cedar", "CE");
                let opponent = make_team("Harbor", "HA");
                let game = |key: &str, at, participants| Event {
                    key: EventKey(key.to_owned()),
                    league: league.clone(),
                    interval: Interval::new(at, at + 3_600),
                    status: EventStatus::Scheduled,
                    participants,
                    scores: None,
                };
                let next = game("next", next_start, vec![idle.clone(), opponent.clone()]);
                store.publish(Some(Snapshot {
                    events: vec![game("today", 3_600, vec![opponent]), next],
                    complete_fixture_windows: [(league.clone(), window)].into(),
                    directory: [(league.clone(), vec![idle.clone()])].into(),
                    follows: SportsFollows {
                        teams: [idle.key.clone()].into(),
                        leagues: [league.clone()].into(),
                    },
                    ..Snapshot::default()
                }));
                for group in [GroupKey::League(league), GroupKey::Following] {
                    store.select_group(group);
                    let entries = agenda_entries(store);
                    let Some(Entry::Absence(absence)) = entries.first() else {
                        panic!("A followed idle team should precede scheduled games");
                    };
                    assert_eq!(absence.team, idle);
                    let words = store.absence_text(absence);
                    let (actual, next) = (words.status, words.next);
                    assert_eq!(actual, status);
                    let next = next.unwrap();
                    assert!(
                        next.starts_with("Next: ") && next.contains("Harbor"),
                        "{next}"
                    );
                    assert!(entries.iter().any(
                        |entry| matches!(entry, Entry::Game(event) if event.key.0 == "today")
                    ));
                    store.activate_team(&absence.row_key());
                    assert_eq!(store.focus().row, Some(absence.row_key()));
                }
            }
        });
        owner.dispose();
    }

    #[test]
    fn empty_agenda_cards_follow_remote_row_order() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let window = Interval::new(0, 200).unwrap();
            let nfl = LeagueKey("nfl".into());
            let store = SportsStore::new(
                Hooks::default(),
                crate::stores::surfaces::SurfacesStore::new(),
                100,
                window,
                window,
            );
            store.show(false);
            let roster: Vec<_> = ["Oak", "Birch"]
                .into_iter()
                .map(|name| Team {
                    key: TeamKey(format!("nfl:{}", name.to_lowercase())),
                    name: name.into(),
                    initials: name[..2].to_uppercase(),
                    short_name: None,
                })
                .collect();
            store.publish(Some(Snapshot {
                complete_fixture_windows: [(nfl.clone(), window)].into(),
                directory: [(nfl.clone(), roster)].into(),
                ..Snapshot::default()
            }));
            store.select_group(GroupKey::League(nfl));
            let names: Vec<_> = agenda_entries(store)
                .into_iter()
                .filter_map(|entry| match entry {
                    Entry::Absence(absence) => Some(absence.team.name),
                    Entry::Game(_) => None,
                })
                .collect();
            assert_eq!(names, ["Birch", "Oak"]);
            assert_eq!(
                store.focus().row,
                Some(RowKey::Team(TeamKey("nfl:birch".into())))
            );
            store.key(Action::MoveDown);
            assert_eq!(
                store.focus().row,
                Some(RowKey::Team(TeamKey("nfl:oak".into())))
            );
        });
        owner.dispose();
    }

    #[test]
    fn agenda_distinguishes_a_possible_airing_from_no_channel() {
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
            let event = Event {
                key: EventKey("generated-event".into()),
                league: LeagueKey("nfl".into()),
                participants: Vec::new(),
                interval: Some(window),
                status: EventStatus::Live,
                scores: None,
            };
            let notice = || {
                store
                    .channel_facts(&event.key, ChoiceOrder::SNAPSHOT)
                    .notice
                    .map(super::super::channel_notice_text)
            };
            let mut snapshot = Snapshot {
                events: vec![event.clone()],
                fixture_events: [event.key.clone()].into(),
                ..Snapshot::default()
            };
            store.publish(Some(snapshot.clone()));
            assert_eq!(notice(), Some("Not on your channels"));

            snapshot.options.push(Choice {
                option: WatchOption {
                    event: event.key.clone(),
                    channel: Identity {
                        source: 1,
                        incarnation: "fixture".into(),
                        channel: "generated-channel".into(),
                    },
                    airing: window,
                    revision: "fixture".into(),
                    name: "Generated Channel".into(),
                    status: WatchStatus::Possible,
                },
                source: "Fixture".into(),
                in_schedule: true,
                start_over: false,
                plays: 0,
                number: None,
                listing: None,
            });
            store.publish(Some(snapshot));
            assert_eq!(notice(), Some("Not sure which channel"));
        });
        owner.dispose();
    }

    const NOW: i64 = 1_800_000_000;

    fn span(start: i64, end: i64) -> Interval {
        Interval::new(NOW + start, NOW + end).unwrap()
    }

    #[derive(Clone, PartialEq, Props)]
    struct AvailabilityProps {
        ended: bool,
    }

    /// The hub header, the agenda card and the timeline of one live match that
    /// another channel might be showing, with or without a guide listing that
    /// has already ended.
    #[component]
    fn AvailabilityViews(props: AvailabilityProps) -> impl IntoElement {
        use crate::kit::facts::{InputFacts, ThemeFacts};

        crate::kit::viewport::provide(Size::new(px(1280.0), px(800.0)));
        let kit = Kit::new(
            ThemeFacts::new(signal(crate::theme::Theme::default())),
            InputFacts::new(signal(crate::Input::Pointer)),
        );
        let touch = TouchHook::new(|| {});
        let size = Scale::new();
        let league = LeagueKey("premier-league".into());
        let team = |name: &str| Team {
            key: TeamKey(format!("premier-league/{}", name.to_lowercase())),
            name: name.into(),
            initials: name[..2].to_uppercase(),
            short_name: None,
        };
        let event = Event {
            key: EventKey("generated-match".into()),
            league: league.clone(),
            participants: vec![team("Juniper"), team("Alder")],
            interval: Some(span(-1_800, 5_400)),
            status: EventStatus::Live,
            scores: None,
        };
        let choice = |channel: &str, airing, listing: Option<&str>| Choice {
            option: WatchOption {
                event: event.key.clone(),
                channel: Identity {
                    source: 1,
                    incarnation: "generated-lineup".into(),
                    channel: channel.into(),
                },
                airing,
                revision: "revision-1".into(),
                name: channel.into(),
                status: WatchStatus::Possible,
            },
            source: "Generated lineup".into(),
            in_schedule: true,
            start_over: false,
            plays: 0,
            number: Some(7),
            listing: listing.map(str::to_owned),
        };
        let mut options = vec![choice("Generated Other", span(-1_800, 5_400), None)];
        if props.ended {
            options.push(choice(
                "Generated Listed",
                span(-1_800, -60),
                Some("Generated listing"),
            ));
        }
        let window = span(-7_200, 21_600);
        let store = SportsStore::new(
            Hooks {
                channel_available: std::rc::Rc::new(|_| Some(true)),
                ..Hooks::default()
            },
            crate::stores::surfaces::SurfacesStore::new(),
            NOW,
            span(-7_200, 7_200),
            window,
        );
        store.show(false);
        store.publish(Some(Snapshot {
            events: vec![event.clone()],
            options,
            complete_fixture_windows: [(league.clone(), window)].into(),
            fixture_events: [event.key.clone()].into(),
            ..Snapshot::default()
        }));
        store.select_group(GroupKey::League(league));
        view()
            .absolute()
            .inset_0()
            .child(super::super::header_details(store, kit, touch, size))
            .child(super::card(store, kit, touch, size, event))
            .child(super::super::timeline::grid(store, kit, touch, size))
    }

    /// Today's behaviour (logic plan L-033, L-100): when a live match's listing
    /// has ended, the hub header and the agenda card say so instead of the
    /// candidate count, and the timeline shows the count and no notice.
    #[test]
    fn an_ended_listing_replaces_the_count_in_the_header_and_card_but_not_on_the_timeline() {
        const ENDED: &str = "The guide listing has ended";
        const COUNT: &str = "Not sure which channel · 1 might be showing it";
        for ended in [false, true] {
            let root = nsh_core::element::Root::new::<AvailabilityViews>(move || {
                AvailabilityProps { ended }
            });
            let mut app = crate::test_support::headless::Headless::start_controlled(
                nsh_engine::EngineConfig::new(root),
            )
            .unwrap();
            app.wait_for("id:sports-watch-state").unwrap();
            app.wait_for("id:sports-agenda-watch-state").unwrap();
            app.wait_for("id:sports-game").unwrap();
            let screen = app.screen();
            let says = if ended { ENDED } else { COUNT };
            let text_of = |id: &str| {
                screen
                    .layout_nodes()
                    .into_iter()
                    .find(|node| node.test_id.as_deref() == Some(id))
                    .and_then(|node| node.text)
                    .map(|text| text.text.text.to_string())
            };
            assert_eq!(
                text_of("sports-watch-state").as_deref(),
                Some(says),
                "header, ended = {ended}"
            );
            assert_eq!(
                text_of("sports-agenda-watch-state").as_deref(),
                Some(says),
                "agenda card, ended = {ended}"
            );
            // The timeline: each game cell still speaks the count, and the
            // only places the notice is written are the header and the card.
            assert!(
                screen
                    .matches("label:/^Juniper – Alder · .*1 might be showing it/")
                    .unwrap(),
                "timeline count, ended = {ended}"
            );
            assert!(
                !screen.matches(&format!("label:/{ENDED}/")).unwrap(),
                "no spoken label carries the notice, ended = {ended}"
            );
            assert_eq!(
                screen.count(&format!("text:{ENDED}")).unwrap(),
                if ended { 2 } else { 0 },
                "header and card only, ended = {ended}"
            );
        }
    }

    #[test]
    fn todays_agenda_pins_a_followed_match_being_played() {
        use iptv_runtime::sports::SportsFollows;

        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = create_root(|| {
            let today = Interval::new(0, 86_400).unwrap();
            let store = SportsStore::new(
                Hooks {
                    agenda: || true,
                    ..Hooks::default()
                },
                crate::stores::surfaces::SurfacesStore::new(),
                4_000,
                today,
                today,
            );
            store.show(false);
            let league = LeagueKey("premier-league".into());
            let team = |name: &str| Team {
                key: TeamKey(format!("premier-league:{name}")),
                name: name.to_owned(),
                initials: "GE".to_owned(),
                short_name: None,
            };
            let game = |key: &str, at, name, status| Event {
                key: EventKey(key.to_owned()),
                league: league.clone(),
                interval: Interval::new(at, at + 3_600),
                status,
                participants: vec![team(name), team(key)],
                scores: None,
            };
            for (status, pinned) in [(EventStatus::Live, true), (EventStatus::Scheduled, true)] {
                store.publish(Some(Snapshot {
                    events: vec![
                        game("earlier", 100, "harbor", EventStatus::Scheduled),
                        game("followed", 3_000, "cedar", status),
                    ],
                    follows: SportsFollows {
                        teams: [team("cedar").key].into(),
                        ..SportsFollows::default()
                    },
                    ..Snapshot::default()
                }));
                store.select_group(GroupKey::Today);
                let first = agenda_entries(store).into_iter().next();
                let first_is_followed =
                    matches!(first, Some(Entry::Game(event)) if event.key.0 == "followed");
                assert_eq!(first_is_followed, pinned, "{status:?}");
            }
        });
        owner.dispose();
    }
}
