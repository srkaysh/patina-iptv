use super::{
    ChannelNotice, Choice, ChoiceOrder, DetailsAction, FixtureCoverage, FollowState, GroupKey,
    GuideCoverage, Hooks, HubHint, HubLoad, OpenEventFrom, Pane, Panel, PlaybackIntent,
    ReminderEdit, Scores, Snapshot, SportsControl, SportsFollow, SportsFollows, SportsStore,
    schedule_team_key,
};
use crate::stores::ports::BoxFuture;
use crate::stores::surfaces::Surface;
use iptv_core::{
    live::Identity,
    sports::{
        BrowsePreferences, Event, EventKey, EventStatus, Interval, LeagueKey, Team, TeamKey,
        WatchOption, WatchStatus,
        reminders::{Delivery, Reminder, ReminderKey},
    },
};
use iptv_nav::Action;
use iptv_presentation::sports::{PanelOutcome, RowKey};
use iptv_runtime::sports::ReminderTime;
use nsh_core::element::{Runtime, create_root};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    rc::Rc,
    task::{Context, Poll, Waker},
};

const NOW: i64 = 1_800_000_000;

fn interval(start: i64, end: i64) -> Interval {
    Interval::new(NOW + start, NOW + end).expect("generated fixture interval")
}

fn event(id: &str, start: i64, status: EventStatus) -> Event {
    Event {
        key: EventKey(id.into()),
        league: LeagueKey("generated-league".into()),
        participants: vec![Team {
            key: TeamKey("juniper".into()),
            name: "Juniper".into(),
            initials: "JU".into(),
            short_name: None,
        }],
        interval: Some(interval(start, start + 3_600)),
        status,
        scores: None,
    }
}

fn choice(event: &Event, channel: &str) -> Choice {
    Choice {
        option: WatchOption {
            event: event.key.clone(),
            channel: Identity {
                source: 1,
                incarnation: "generated-lineup".into(),
                channel: channel.into(),
            },
            airing: event.interval.expect("generated airing"),
            revision: "revision-1".into(),
            name: channel.into(),
            status: WatchStatus::Confirmed,
        },
        source: "Generated lineup".into(),
        in_schedule: true,
        start_over: false,
        plays: 0,
        number: Some(7),
        listing: Some(format!("{} live", event.key.0)),
    }
}

fn with_store(hooks: Hooks, exercise: impl FnOnce(SportsStore)) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let store = SportsStore::new(
            hooks,
            crate::stores::surfaces::SurfacesStore::new(),
            NOW,
            interval(-600, 7_200),
            interval(-600, 21_600),
        );
        store.show(true);
        exercise(store);
    });
    owner.dispose();
}

/// Like [`with_store`], but the store is built and shown before `exercise`
/// runs, so the store's observers of the open surfaces run as it goes.
fn with_observing_store(hooks: Hooks, exercise: impl FnOnce(SportsStore)) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, store) = create_root(|| {
        let store = SportsStore::new(
            hooks,
            crate::stores::surfaces::SurfacesStore::new(),
            NOW,
            interval(-600, 7_200),
            interval(-600, 21_600),
        );
        store.show(true);
        store
    });
    exercise(store);
    owner.dispose();
}

#[test]
fn sports_entry_focuses_followed_byes_and_games_as_the_schedule_arrives() {
    with_store(Hooks::default(), |store| {
        let mut live = event("generated-live", -300, EventStatus::Live);
        live.league = LeagueKey("nfl".into());
        let mut finished = event("generated-final", -3_800, EventStatus::Final);
        let team = Team {
            key: TeamKey("generated-cedar".into()),
            name: "Cedar".into(),
            initials: "CE".into(),
            short_name: None,
        };
        let followed_row = super::RowKey::Team(team.key.clone());
        let league = live.league.clone();
        let mut snapshot = Snapshot {
            events: vec![live.clone()],
            complete_fixture_windows: [(league.clone(), store.window())].into(),
            directory: [(league, vec![team.clone()])].into(),
            follows: SportsFollows {
                teams: [team.key.clone()].into(),
                ..SportsFollows::default()
            },
            ..Snapshot::default()
        };
        store.publish(Some(snapshot.clone()));
        assert_eq!(store.focus().row.as_ref(), Some(&followed_row));
        assert!(store.focus().event.is_none());

        // A recent final takes entry focus on the same row as tomorrow's game.
        finished.league = live.league.clone();
        finished.participants = vec![team.clone()];
        let mut next = event("generated-next", 8_000, EventStatus::Scheduled);
        next.league = live.league.clone();
        next.participants = vec![team.clone()];
        snapshot.events.extend([finished.clone(), next.clone()]);
        store.close();
        store.publish(Some(snapshot.clone()));
        store.show(true);
        assert_eq!(store.focus().group, GroupKey::Today);
        assert_eq!(store.focus().row.as_ref(), Some(&followed_row));
        assert_eq!(store.focus().event.as_ref(), Some(&finished.key));
        assert_eq!(store.pan_reset().1, None);

        // A live game on that row takes precedence over the next kickoff.
        let mut followed_live = event("generated-followed-live", -450, EventStatus::Live);
        followed_live.league = live.league;
        followed_live.participants = vec![team];
        snapshot.events.push(followed_live.clone());
        store.close();
        store.publish(Some(snapshot));
        store.show(true);
        assert_eq!(store.focus().group, GroupKey::Today);
        assert_eq!(store.focus().row.as_ref(), Some(&followed_row));
        assert_eq!(store.focus().event.as_ref(), Some(&followed_live.key));

        // Time can move while Sports is closed and the schedule is still cached.
        // A game still reported live keeps the row past its slot.
        store.close();
        store.set_time(NOW + 3_800, interval(-600, 7_200), interval(-600, 21_600));
        store.show(true);
        assert_eq!(store.focus().event.as_ref(), Some(&followed_live.key));
        assert_eq!(store.pan_reset().1, None);
    });
}

#[test]
fn fresh_entry_returns_to_now_after_browsing_a_later_game() {
    with_store(Hooks::default(), |store| {
        let live = event("generated-live", -300, EventStatus::Live);
        let later = event("generated-later", 5_000, EventStatus::Scheduled);
        store.publish(Some(Snapshot {
            events: vec![live.clone(), later.clone()],
            ..Snapshot::default()
        }));
        store.control(SportsControl::Next(later.key.clone()));
        assert_eq!(store.focus().event, Some(later.key));
        store.close();
        store.show(true);
        assert_eq!(store.focus().event, Some(live.key));
        assert_eq!(store.focus().anchor, NOW);
        assert_eq!(store.pan_reset().1, None);
    });
}

#[test]
fn fresh_entry_waits_for_saved_team_order() {
    let hooks = Hooks {
        organization: None,
        ..Hooks::default()
    };
    with_store(hooks, |store| {
        let first = event("generated-juniper-live", -600, EventStatus::Live);
        let first_team = first.participants[0].key.clone();
        let second_team = TeamKey("generated-birch".into());
        let mut second = event("generated-birch-live", -300, EventStatus::Live);
        second.participants = vec![Team {
            key: second_team.clone(),
            name: "Birch".into(),
            initials: "BI".into(),
            short_name: None,
        }];
        store.publish(Some(Snapshot {
            events: vec![first.clone(), second.clone()],
            follows: SportsFollows {
                teams: [first_team.clone(), second_team.clone()].into(),
                ..SportsFollows::default()
            },
            ..Snapshot::default()
        }));
        assert_eq!(store.focus().event.as_ref(), Some(&first.key));
        store.restore_organization(
            Some(BrowsePreferences {
                team_order: vec![second_team, first_team],
                ..BrowsePreferences::default()
            }),
            false,
        );
        assert_eq!(store.focus().event.as_ref(), Some(&second.key));
    });
}

#[test]
fn manage_hidden_items_excludes_paused_leagues_and_teams() {
    let nba = LeagueKey("nba".into());
    let nhl = LeagueKey("nhl".into());
    let nba_team = TeamKey("nba:northport".into());
    let nhl_team = TeamKey("fixture:espn:hockey:nhl:generated".into());
    let organization = BrowsePreferences {
        hidden_leagues: [nba.clone(), nhl].into(),
        hidden_teams: [
            (nba_team.clone(), "Northport".into()),
            (nhl_team, "Generated Ice".into()),
            (
                TeamKey("nhl/generated-away".into()),
                "Generated Away".into(),
            ),
        ]
        .into(),
        ..BrowsePreferences::default()
    };
    let hooks = Hooks {
        organization: Some(organization),
        ..Hooks::default()
    };
    with_store(hooks, |store| {
        let group = Panel::Group(GroupKey::Following);
        let choices = actions(store, &group);
        assert_eq!(choices[0], "Manage hidden items");
        assert_eq!(
            choose(store, &group, &choices[0]),
            PanelOutcome::Open(Panel::Hidden)
        );
        let _ = (nba, nba_team);
        assert_eq!(
            actions(store, &Panel::Hidden),
            ["Show NBA", "Show Northport"],
            "paused leagues and teams stay out"
        );
    });
}

/// Owner decision 24 (L-157): a game is hidden only when all its teams are
/// hidden, in the wide layout and in the agenda alike.
#[test]
fn one_of_two_teams_hidden_is_still_listed_in_both_layouts() {
    let juniper = TeamKey("juniper".into());
    let birch = TeamKey("generated-birch".into());
    let mut game = event("generated-two-team-live", -300, EventStatus::Live);
    game.participants.push(Team {
        key: birch.clone(),
        name: "Birch".into(),
        initials: "BI".into(),
        short_name: None,
    });
    let mut solo = event("generated-one-team-live", -200, EventStatus::Live);
    solo.participants.truncate(1);
    // A fixture game with no teams listed has nothing to hide it by.
    let mut teamless = event("generated-no-team-live", -100, EventStatus::Live);
    teamless.participants.clear();
    let hiding = |teams: &[&TeamKey]| {
        Some(BrowsePreferences {
            hidden_teams: teams
                .iter()
                .map(|key| ((*key).clone(), key.0.clone()))
                .collect(),
            ..BrowsePreferences::default()
        })
    };
    for (layout, agenda) in [("wide", (|| false) as fn() -> bool), ("agenda", || true)] {
        let listed = |organization: Option<BrowsePreferences>| {
            let mut keys = Vec::new();
            let hooks = Hooks {
                agenda,
                organization,
                ..Hooks::default()
            };
            with_store(hooks, |store| {
                store.publish(Some(Snapshot {
                    events: vec![game.clone(), solo.clone(), teamless.clone()],
                    fixture_events: [teamless.key.clone()].into(),
                    ..Snapshot::default()
                }));
                keys = store
                    .group_events(&GroupKey::Today)
                    .into_iter()
                    .map(|event| event.key.0)
                    .collect();
            });
            keys
        };
        assert_eq!(
            listed(hiding(&[])),
            [
                "generated-two-team-live",
                "generated-one-team-live",
                "generated-no-team-live"
            ],
            "{layout}: nothing hidden lists both games"
        );
        assert_eq!(
            listed(hiding(&[&birch])),
            [
                "generated-two-team-live",
                "generated-one-team-live",
                "generated-no-team-live"
            ],
            "{layout}: one of two teams hidden is still listed"
        );
        assert_eq!(
            listed(hiding(&[&juniper])),
            ["generated-two-team-live", "generated-no-team-live"],
            "{layout}: a game whose only team is hidden leaves"
        );
        assert_eq!(
            listed(hiding(&[&juniper, &birch])),
            ["generated-no-team-live"],
            "{layout}: every team hidden leaves"
        );
    }
}

/// With one of a game's two teams hidden the game stays listed, and its menu
/// must be about the team still shown: the agenda passes no team to it, so the
/// store picks one (owner decision 24, review of L-157).
#[test]
fn the_game_menu_targets_a_team_that_is_still_shown() {
    let hidden = TeamKey("juniper".into());
    let shown = TeamKey("generated-birch".into());
    let mut game = event("generated-two-team-live", -300, EventStatus::Live);
    game.participants.push(team("generated-birch", "Birch"));
    let target = |hidden_teams: &[&TeamKey], followed: &[&TeamKey]| {
        let hooks = Hooks {
            organization: Some(BrowsePreferences {
                hidden_teams: hidden_teams
                    .iter()
                    .map(|key| ((*key).clone(), key.0.clone()))
                    .collect(),
                ..BrowsePreferences::default()
            }),
            ..Hooks::default()
        };
        let mut found = Vec::new();
        with_store(hooks, |store| {
            store.publish(Some(Snapshot {
                events: vec![game.clone()],
                follows: SportsFollows {
                    teams: followed.iter().map(|key| (*key).clone()).collect(),
                    ..SportsFollows::default()
                },
                ..Snapshot::default()
            }));
            found = store
                .details_actions(&game.key, None)
                .into_iter()
                .filter_map(|action| match action {
                    DetailsAction::TeamOptions(team) => Some(team),
                    _ => None,
                })
                .collect();
        });
        found
    };
    assert_eq!(
        target(&[], &[]),
        std::slice::from_ref(&hidden),
        "nothing hidden: the first team"
    );
    assert_eq!(
        target(&[&hidden], &[]),
        std::slice::from_ref(&shown),
        "the first team hidden: the other"
    );
    assert_eq!(
        target(&[&hidden], &[&hidden]),
        std::slice::from_ref(&shown),
        "a followed team that is hidden is not the target"
    );
    assert_eq!(
        target(&[&hidden], &[&shown]),
        std::slice::from_ref(&shown),
        "the followed team still shown stays the target"
    );
}

#[derive(Default)]
struct Tasks(RefCell<Vec<BoxFuture<()>>>);

impl Tasks {
    fn spawn(self: &Rc<Self>) -> Rc<dyn Fn(BoxFuture<()>)> {
        let tasks = Rc::clone(self);
        Rc::new(move |task| tasks.0.borrow_mut().push(task))
    }

    fn take_one(&self) -> BoxFuture<()> {
        let mut tasks = self.0.borrow_mut();
        assert_eq!(
            tasks.len(),
            1,
            "exactly one effect should have been admitted"
        );
        tasks.pop().expect("admitted effect")
    }
}

fn poll(task: &mut BoxFuture<()>) -> Poll<()> {
    task.as_mut().poll(&mut Context::from_waker(Waker::noop()))
}

#[test]
fn failed_refresh_keeps_the_schedule_but_retires_its_play_and_reminder_actions() {
    with_store(
        Hooks {
            reminder_delivery: Rc::new(|| Delivery::Foreground),
            play: Rc::new(|_, _, _| panic!("retired airing reached playback")),
            ..Hooks::default()
        },
        |store| {
            let live = event("live", -120, EventStatus::Live);
            let next = event("next", 4_000, EventStatus::Scheduled);
            let mut airing = choice(&live, "Arena A");
            airing.start_over = true;
            let watch = DetailsAction::Watch(airing.option.clone());
            let mut possible = choice(&live, "Arena B");
            possible.option.status = WatchStatus::Possible;
            let watch_possible = DetailsAction::Watch(possible.option.clone());
            let remind = DetailsAction::Reminder(ReminderEdit::Add(
                next.key.clone(),
                next.league.clone(),
                ReminderTime::Airing(next.interval.expect("scheduled airing")),
            ));
            let snapshot = Snapshot {
                events: vec![live.clone(), next.clone()],
                options: vec![airing, possible],
                guide: GuideCoverage::Complete,
                fixture_status: FixtureCoverage::Complete,
                complete_fixture_windows: [(live.league.clone(), store.window())].into(),
                fixture_events: BTreeSet::from([live.key.clone(), next.key.clone()]),
                reminder_events: BTreeSet::from([next.key.clone()]),
                ..Snapshot::default()
            };
            store.publish(Some(snapshot.clone()));
            assert!(store.details_actions(&live.key, None).contains(&watch));
            assert!(
                store
                    .details_actions(&live.key, None)
                    .contains(&watch_possible)
            );
            assert!(store.details_actions(&next.key, None).contains(&remind));
            store.querying(super::FixtureRequests::default(), true);
            assert_eq!(
                store.load_state(),
                HubLoad {
                    reading_guide: true,
                    guide_failed: false,
                    fixtures_failed: false,
                    empty_favorites: false,
                },
            );
            store.publish(None);
            assert_eq!(
                store.load_state(),
                HubLoad {
                    reading_guide: false,
                    guide_failed: true,
                    fixtures_failed: false,
                    empty_favorites: false,
                },
            );
            assert_eq!(store.event(&live.key), Some(live.clone()));
            assert_eq!(store.event(&next.key), Some(next.clone()));
            assert_eq!(store.channel_notice(&live), Some(ChannelNotice::NoChannel));
            assert_eq!(store.snapshot().guide, GuideCoverage::Stale);
            assert_eq!(store.snapshot().fixture_status, FixtureCoverage::Stale);
            assert!(store.snapshot().complete_fixture_windows.is_empty());
            assert!(
                store
                    .choices(&live.key, ChoiceOrder::SNAPSHOT)
                    .iter()
                    .all(|choice| {
                        choice.option.status == WatchStatus::Stale && !choice.start_over
                    }),
                "both confirmed and possible airings lose their authority"
            );
            assert!(
                !store
                    .details_actions(&live.key, None)
                    .iter()
                    .any(|action| matches!(action, DetailsAction::Watch(_))),
                "no stale option should offer Watch, including catch-up"
            );
            assert!(!store.details_actions(&next.key, None).contains(&remind));
            store.details_action(watch.clone());
            store.details_action(watch_possible.clone());

            store.publish(Some(snapshot));
            assert_eq!(
                store.load_state(),
                HubLoad {
                    reading_guide: false,
                    guide_failed: false,
                    fixtures_failed: false,
                    empty_favorites: false,
                },
            );
            assert!(store.details_actions(&live.key, None).contains(&watch));
            assert!(
                store
                    .details_actions(&live.key, None)
                    .contains(&watch_possible)
            );
            assert!(store.details_actions(&next.key, None).contains(&remind));
        },
    );
}

#[test]
fn a_follow_write_wins_over_an_older_restore_and_ignores_duplicate_activation() {
    let tasks = Rc::new(Tasks::default());
    let (finish, pending) = futures_channel::oneshot::channel();
    let pending = RefCell::new(Some(pending));
    let calls = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&calls);
    with_store(
        Hooks {
            spawn: tasks.spawn(),
            follow: Rc::new(move |target, state| {
                recorded.borrow_mut().push((target, state));
                let pending = pending.borrow_mut().take().expect("one follow request");
                Box::pin(async move { pending.await.expect("follow response") })
            }),
            ..Hooks::default()
        },
        |store| {
            let next = event("next", 600, EventStatus::Scheduled);
            let team = next.participants[0].key.clone();
            let follow = SportsFollow::Team(team.clone());
            store.publish(Some(Snapshot {
                events: vec![next.clone()],
                ..Snapshot::default()
            }));
            let action = DetailsAction::Follow(follow.clone(), FollowState::Following);
            let revision = store.follow_revision();
            store.select_group(GroupKey::Following);
            assert!(store.group_events(&GroupKey::Following).is_empty());

            store.details_action(action.clone());
            let mut task = tasks.take_one();
            assert_eq!(poll(&mut task), Poll::Pending);
            store.details_action(action);
            assert!(tasks.0.borrow().is_empty());
            assert_eq!(*calls.borrow(), [(follow.clone(), FollowState::Following)]);

            finish
                .send(Some(SportsFollows {
                    teams: BTreeSet::from([team]),
                    ..SportsFollows::default()
                }))
                .expect("follow task is pending");
            assert_eq!(poll(&mut task), Poll::Ready(()));
            store.restore_follows(revision, SportsFollows::default());
            assert_eq!(store.focus().event, Some(next.key.clone()));
            assert_eq!(
                store.group_events(&GroupKey::Following),
                std::slice::from_ref(&next)
            );
            assert!(
                store
                    .details_actions(&next.key, None)
                    .contains(&DetailsAction::Follow(follow, FollowState::Unfollowed,)),
                "the completed write should survive a late restore"
            );
        },
    );
}

#[test]
fn reminder_deep_link_reaches_a_game_outside_today_and_uses_the_saved_key() {
    let edits = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&edits);
    let saved = Rc::new(RefCell::new(Vec::new()));
    let preferences = Rc::clone(&saved);
    with_store(
        Hooks {
            reminders: Rc::new(move || preferences.borrow().clone()),
            reminder_delivery: Rc::new(|| Delivery::Foreground),
            edit_reminder: Rc::new(move |edit| recorded.borrow_mut().push(edit)),
            ..Hooks::default()
        },
        |store| {
            let event = event("tomorrow", 12_000, EventStatus::Scheduled);
            store.publish(Some(Snapshot {
                events: vec![event.clone()],
                reminder_events: BTreeSet::from([event.key.clone()]),
                ..Snapshot::default()
            }));
            assert_eq!(store.focus().event, None);
            assert!(!store.open_event(&EventKey("missing".into()), OpenEventFrom::Reminder));
            assert!(store.open_event(&event.key, OpenEventFrom::Reminder));
            assert_eq!(store.focus().group, GroupKey::League(event.league.clone()));
            assert_eq!(store.focus().event, Some(event.key.clone()));
            let add = ReminderEdit::Add(
                event.key.clone(),
                event.league.clone(),
                ReminderTime::Airing(event.interval.expect("scheduled airing")),
            );
            assert!(
                store
                    .details_actions(&event.key, None)
                    .contains(&DetailsAction::Reminder(add.clone()))
            );
            store.details_action(DetailsAction::Reminder(add.clone()));

            let key = ReminderKey("generated-reminder".into());
            saved.borrow_mut().push(Reminder {
                key: key.clone(),
                event: event.key.clone(),
                lead_seconds: 600,
                revision: 1,
            });
            let actions = store.details_actions(&event.key, None);
            let cancel = ReminderEdit::Cancel(key);
            assert!(!actions.contains(&DetailsAction::Reminder(add.clone())));
            assert!(actions.contains(&DetailsAction::Reminder(cancel.clone())));
            store.details_action(DetailsAction::Reminder(cancel.clone()));
            assert_eq!(*edits.borrow(), [add, cancel]);
        },
    );
}

#[test]
fn the_live_hint_and_ok_choose_the_verified_feed_that_keeps_a_replay() {
    with_store(Hooks::default(), |store| {
        let mut live = event("mixed-archives", -660, EventStatus::Live);
        live.league = LeagueKey("premier-league".into());
        let linear = choice(&live, "Generated live only");
        let mut archive = choice(&live, "Generated archive");
        archive.start_over = true;
        archive.number = Some(8);
        store.publish(Some(Snapshot {
            events: vec![live.clone()],
            options: vec![linear, archive.clone()],
            ..Snapshot::default()
        }));
        store.focus_event(None, &live.key);
        let header = store.hub_header();
        assert_eq!(header.hint, Some(HubHint::WatchOrReplay));
        assert_eq!(
            header.channel.as_ref().map(|(name, _)| name.as_str()),
            Some("Generated archive")
        );
        store.activate_focused();
        assert_eq!(
            store.pane(),
            Pane::StartOver(archive.option.into(), 1, false, store.display_title(&live))
        );
    });
}

#[test]
fn watch_question_uses_ten_minutes_since_the_fixture_start() {
    with_store(Hooks::default(), |store| {
        for (elapsed, has_archive, asks) in
            [(599, true, false), (600, true, true), (601, false, false)]
        {
            let mut live = event("live", -elapsed, EventStatus::Live);
            live.league = LeagueKey("premier-league".into());
            let mut airing = choice(&live, "Arena C");
            airing.option.airing = Interval::new(NOW - 3600, NOW + 3600).unwrap();
            airing.start_over = has_archive;
            store.publish(Some(Snapshot {
                events: vec![live],
                options: vec![airing.clone()],
                ..Snapshot::default()
            }));
            assert_eq!(
                store.offers_watch_question(&airing),
                asks,
                "elapsed {elapsed}s"
            );
        }
    });
}

#[test]
fn nfl_nba_and_college_choose_ranked_live_then_prefer_a_replay_after_ten_minutes() {
    for league in ["nfl", "nba", "ncaaf", "ncaab"] {
        with_store(Hooks::default(), |store| {
            for elapsed in [599, 600] {
                let mut live = event("live", -elapsed, EventStatus::Live);
                live.league = LeagueKey(league.into());
                let linear = choice(&live, "Generated live only");
                let mut archive = choice(&live, "Generated archive");
                archive.number = Some(8);
                archive.start_over = true;
                store.publish(Some(Snapshot {
                    events: vec![live.clone()],
                    options: vec![archive.clone(), linear.clone()],
                    ..Snapshot::default()
                }));
                assert!(store.focus_event(None, &live.key), "{league}");
                let (hint, chosen, pane) = if elapsed < 600 {
                    (HubHint::Preview, linear, Pane::Grid)
                } else {
                    (
                        HubHint::WatchOrReplay,
                        archive.clone(),
                        Pane::StartOver(
                            archive.option.into(),
                            1,
                            false,
                            store.display_title(&live),
                        ),
                    )
                };
                assert_eq!(store.hub_header().hint, Some(hint), "{league} {elapsed}");
                assert_eq!(
                    store.preferred_live_choice(&live.key),
                    Some(chosen),
                    "{league} {elapsed}"
                );
                store.activate_focused();
                assert_eq!(store.pane(), pane, "{league} {elapsed}");
            }
        });
    }
}

#[test]
fn showing_scores_uses_the_live_preview_even_when_a_verified_feed_keeps_a_replay() {
    let plays = Rc::new(RefCell::new(Vec::new()));
    let observed = Rc::clone(&plays);
    with_store(
        Hooks {
            play: Rc::new(move |choice, intent, fullscreen| {
                observed.borrow_mut().push((choice, intent, fullscreen));
            }),
            ..Hooks::default()
        },
        |store| {
            let mut live = event("showing-scores", -660, EventStatus::Live);
            live.league = LeagueKey("premier-league".into());
            live.scores = Some([1, 0]);
            let mut archive = choice(&live, "Generated archive");
            archive.start_over = true;
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![archive.clone()],
                ..Snapshot::default()
            }));
            assert!(store.focus_event(None, &live.key));
            assert_eq!(store.hub_header().hint, Some(HubHint::WatchOrReplay));

            store.control(SportsControl::Scores);
            assert_eq!(store.scores(None), Scores::Visible);
            assert_eq!(store.hub_header().hint, Some(HubHint::Preview));
            store.activate_focused();
            assert_eq!(store.pane(), Pane::Grid);
            assert_eq!(
                *plays.borrow(),
                [(archive.option, PlaybackIntent::Live, false)]
            );
        },
    );
}

#[test]
fn remote_moves_between_groups_controls_and_both_live_viewing_choices() {
    let plays = Rc::new(RefCell::new(Vec::new()));
    let played = Rc::clone(&plays);
    with_store(
        Hooks {
            play: Rc::new(move |option, intent, fullscreen| {
                played.borrow_mut().push((option, intent, fullscreen))
            }),
            ..Hooks::default()
        },
        |store| {
            let live = event("live", -600, EventStatus::Live);
            let mut airing = choice(&live, "Arena C");
            airing.start_over = true;
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![airing.clone()],
                ..Snapshot::default()
            }));

            store.key(Action::ShowGroups);
            store.key(Action::MoveDown);
            assert_eq!(store.pane(), Pane::Groups);
            assert_eq!(store.focus().group, GroupKey::Following);
            store.key(Action::MoveUp);
            store.key(Action::MoveRight);
            assert_eq!(store.focus().event, Some(live.key.clone()));
            store.key(Action::PageUp);
            assert_eq!(store.pane(), Pane::Controls(SportsControl::Now));
            store.key(Action::MoveRight);
            assert_eq!(store.pane(), Pane::Controls(SportsControl::Search));
            store.key(Action::Select);
            assert!(
                store.surfaces().contains_untracked(&Surface::Search),
                "the Search control opens Search over the hub"
            );
            store.key(Action::MoveDown);
            store.key(Action::ShowMenu);
            assert_eq!(
                store.surfaces().panel_untracked(),
                Some((
                    Panel::Game {
                        event: live.key.clone(),
                        team: Some(live.participants[0].key.clone()),
                        channel_page: 0,
                    },
                    false
                )),
                "Menu opens the game's panel on the shared context menu"
            );
            assert_eq!(store.pane(), Pane::Grid);

            store.key(Action::Select);
            assert_eq!(
                store.pane(),
                Pane::StartOver(
                    airing.option.clone().into(),
                    1,
                    false,
                    store.display_title(&live)
                )
            );
            let title = store.display_title(&live);
            store.publish(Some(Snapshot::default()));
            store.key(Action::MoveLeft);
            assert_eq!(
                store.pane(),
                Pane::StartOver(airing.option.clone().into(), 0, false, title.clone())
            );
            store.key(Action::MoveRight);
            assert_eq!(
                store.pane(),
                Pane::StartOver(airing.option.clone().into(), 1, false, title)
            );
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![airing.clone()],
                ..Snapshot::default()
            }));
            store.key(Action::Select);
            assert_eq!(store.pane(), Pane::Grid);

            store.key(Action::Select);
            store.key(Action::MoveLeft);
            store.key(Action::Select);
            assert_eq!(
                *plays.borrow(),
                [
                    (airing.option.clone(), PlaybackIntent::Live, true),
                    (airing.option, PlaybackIntent::StartOver, true)
                ]
            );
            store.control(SportsControl::Scores);
            assert_eq!(store.scores(None), Scores::Visible);
        },
    );
}

#[test]
fn back_from_a_game_ends_a_search_only_when_no_library_catalog_is_under_it() {
    for (catalog_shown, search_stays) in [(false, false), (true, true)] {
        with_store(
            Hooks {
                library_catalog_shown: Rc::new(move || catalog_shown),
                ..Hooks::default()
            },
            |store| {
                let surfaces = store.surfaces();
                // The hub's Search control pushes Search over the hub, and a
                // result's game is opened over that search.
                surfaces.open(Surface::Search);
                let game = Surface::Game(EventKey("generated-game".into()));
                surfaces.open(game.clone());
                assert_eq!(surfaces.below(&game), Some(Surface::Search));

                store.back();

                assert!(!surfaces.contains_untracked(&game), "Back closes the game");
                assert!(
                    store.is_open(),
                    "the hub the search was opened from stays open"
                );
                assert_eq!(
                    surfaces.contains_untracked(&Surface::Search),
                    search_stays,
                    "library catalog shown: {catalog_shown}"
                );
            },
        );
    }
}

#[test]
fn dismissing_a_games_panel_leaves_the_game_as_back_from_the_game_does() {
    use iptv_presentation::sports::Panel;

    // A hub the search was opened from stays; the search ends only when no
    // library catalog is under it.
    for (catalog_shown, search_stays) in [(false, false), (true, true)] {
        with_observing_store(
            Hooks {
                library_catalog_shown: Rc::new(move || catalog_shown),
                ..Hooks::default()
            },
            |store| {
                let surfaces = store.surfaces();
                surfaces.open(Surface::Search);
                let game = Surface::Game(EventKey("generated-game".into()));
                surfaces.open(game.clone());
                surfaces.open_panel_with_game(Panel::Hidden, false);

                surfaces.close_panel();

                assert!(!surfaces.contains_untracked(&game), "the game went too");
                assert!(store.is_open(), "the hub the search came from stays");
                assert_eq!(
                    surfaces.contains_untracked(&Surface::Search),
                    search_stays,
                    "library catalog shown: {catalog_shown}"
                );
            },
        );
    }

    // A hub opened only to host the game goes with it, and leaves.
    let cancels = Rc::new(Cell::new(0));
    let counted = Rc::clone(&cancels);
    with_observing_store(
        Hooks {
            cancel_play: Rc::new(move || counted.set(counted.get() + 1)),
            ..Hooks::default()
        },
        |store| {
            store.close();
            let surfaces = store.surfaces();
            surfaces.open(Surface::Search);
            let game = Surface::Game(EventKey("generated-game".into()));
            surfaces.open_together([Surface::Sports, game.clone()]);
            surfaces.open_panel_with_game(Panel::Hidden, false);
            assert!(store.is_open());
            let before = cancels.get();

            surfaces.close_panel();

            assert!(!store.is_open(), "the hosting hub went with the game");
            assert!(!surfaces.contains_untracked(&game));
            assert!(
                cancels.get() > before,
                "the hub was left, not only dropped from the list"
            );
        },
    );
}

#[test]
fn fixture_consent_uses_the_saved_result_and_disabling_hides_fixture_data() {
    let can_save = Rc::new(Cell::new(false));
    let allowed = Rc::clone(&can_save);
    with_store(
        Hooks {
            fixture_consent: Rc::new(move || allowed.get()),
            ..Hooks::default()
        },
        |store| {
            store.explore();
            assert!(
                !store.exploring(),
                "an unsupported host cannot enter fixture browsing"
            );
            store.configure_fixtures(true, false);
            store.explore();
            store.key(Action::MoveRight);
            store.key(Action::Select);
            assert_eq!(store.pane(), Pane::FixtureConsent(1));
            assert!(!store.fixture_enabled());

            can_save.set(true);
            store.key(Action::Select);
            assert_eq!(store.pane(), Pane::Grid);
            assert!(store.fixture_enabled());
            let next = event("next", 600, EventStatus::Scheduled);
            store.publish(Some(Snapshot {
                events: vec![next.clone()],
                fixture_events: BTreeSet::from([next.key.clone()]),
                follows: SportsFollows {
                    leagues: BTreeSet::from([next.league.clone()]),
                    ..SportsFollows::default()
                },
                ..Snapshot::default()
            }));
            assert_eq!(store.channel_notice(&next), Some(ChannelNotice::NoChannel));
            store.configure_fixtures(true, false);
            assert!(!store.fixture_enabled());
            assert_eq!(store.event(&next.key), None);
            assert!(store.groups().contains(&GroupKey::League(next.league)));
        },
    );
}

#[test]
fn team_activation_uses_the_first_verified_feed_on_the_current_lineup() {
    let plays = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&plays);
    with_store(
        Hooks {
            play: Rc::new(move |option, intent, fullscreen| {
                recorded.borrow_mut().push((option, intent, fullscreen))
            }),
            ..Hooks::default()
        },
        |store| {
            let game = event("generated-game", -120, EventStatus::Live);
            let mut other_playlist = choice(&game, "Generated remote lineup");
            other_playlist.in_schedule = false;
            let mut possible = choice(&game, "Generated unverified feed");
            possible.option.status = WatchStatus::Possible;
            let first = choice(&game, "Generated first feed");
            let second = choice(&game, "Generated alternate feed");
            store.publish(Some(Snapshot {
                options: vec![other_playlist, possible, first.clone(), second.clone()],
                events: vec![game.clone()],
                ..Snapshot::default()
            }));
            store.activate_team(&RowKey::Team(game.participants[0].key.clone()));
            assert_eq!(
                *plays.borrow(),
                [(first.option, PlaybackIntent::Live, false)],
                "use the ranked, verified local feed without opening a chooser"
            );
            let team = Panel::Team {
                team: game.participants[0].key.clone(),
                game: None,
            };
            store.open_team_options(game.participants[0].key.clone());
            assert_eq!(
                choose(store, &team, "Game details"),
                PanelOutcome::Open(Panel::Game {
                    event: game.key.clone(),
                    team: Some(game.participants[0].key.clone()),
                    channel_page: 0,
                }),
                "team menu opens the chosen game's details"
            );
            assert!(
                store
                    .details_actions(&game.key, None)
                    .contains(&DetailsAction::Watch(second.option))
            );
        },
    );
}

#[test]
fn failed_layout_write_keeps_the_group_visible_and_the_action_retryable() {
    let tasks = Rc::new(Tasks::default());
    let save_attempts = Rc::new(Cell::new(0));
    let recorded = Rc::clone(&save_attempts);
    with_store(
        Hooks {
            spawn: tasks.spawn(),
            save_organization: Rc::new(move |_| {
                let attempt = recorded.get() + 1;
                recorded.set(attempt);
                Box::pin(async move { attempt == 2 })
            }),
            ..Hooks::default()
        },
        |store| {
            let game = event("generated-live", -120, EventStatus::Live);
            let group = GroupKey::League(game.league.clone());
            store.publish(Some(Snapshot {
                events: vec![game],
                ..Snapshot::default()
            }));
            let panel = Panel::Group(group.clone());
            assert!(
                actions(store, &panel)
                    .iter()
                    .any(|title| title == "Hide group")
            );
            choose(store, &panel, "Hide group");
            // A second press while the first write is pending changes nothing.
            store.panel_choose(&panel, iptv_presentation::menu::SportsItem::Hide);
            let mut task = tasks.take_one();
            assert_eq!(poll(&mut task), Poll::Ready(()));
            assert!(store.groups().contains(&group));
            assert_eq!(save_attempts.get(), 1);

            choose(store, &panel, "Hide group");
            let mut task = tasks.take_one();
            assert_eq!(poll(&mut task), Poll::Ready(()));
            assert!(!store.groups().contains(&group));
            assert_eq!(save_attempts.get(), 2);
        },
    );
}

#[test]
fn a_league_refresh_cannot_turn_a_focused_move_action_into_hide() {
    let tasks = Rc::new(Tasks::default());
    with_store(
        Hooks {
            spawn: tasks.spawn(),
            ..Hooks::default()
        },
        |store| {
            let first = event("generated-first", -120, EventStatus::Live);
            let mut second = event("generated-second", 900, EventStatus::Scheduled);
            second.league = LeagueKey("league-later".into());
            let group = GroupKey::League(first.league.clone());
            store.publish(Some(Snapshot {
                events: vec![first.clone(), second],
                ..Snapshot::default()
            }));
            let panel = Panel::Group(group.clone());
            assert!(
                actions(store, &panel)
                    .iter()
                    .any(|title| title == "Move down")
            );
            store.publish(Some(Snapshot {
                events: vec![first],
                ..Snapshot::default()
            }));
            assert!(
                !actions(store, &panel)
                    .iter()
                    .any(|title| title == "Move down")
            );
            assert_eq!(
                store.panel_choose(&panel, iptv_presentation::menu::SportsItem::Later),
                PanelOutcome::Stay
            );
            assert!(store.groups().contains(&group));
            assert!(
                tasks.0.borrow().is_empty(),
                "an obsolete action cannot write preferences"
            );
        },
    );
}

fn game(event: &Event) -> Panel {
    Panel::Game {
        event: event.key.clone(),
        team: None,
        channel_page: 0,
    }
}

/// A panel's rows as (action, title) pairs, headings and facts as `None`.
fn panel_lines(
    store: SportsStore,
    panel: &Panel,
) -> Vec<(Option<iptv_presentation::menu::SportsItem>, String)> {
    use iptv_presentation::menu::{MenuItem, Row};
    store
        .panel_rows(panel)
        .expect("the panel's rows")
        .rows
        .into_iter()
        .map(|(row, line)| match row {
            Row::Action {
                item: MenuItem::Sports(item),
                ..
            } => (Some(item), line.title),
            Row::Heading(heading) => (None, format!("{heading:?}")),
            _ => (None, line.title),
        })
        .collect()
}

/// The titles of a panel's actions.
fn actions(store: SportsStore, panel: &Panel) -> Vec<String> {
    panel_lines(store, panel)
        .into_iter()
        .filter_map(|(item, title)| item.map(|_| title))
        .collect()
}

/// Chooses a panel's action by its title, as the shared menu does.
fn choose(store: SportsStore, panel: &Panel, title: &str) -> PanelOutcome {
    let item = panel_lines(store, panel)
        .into_iter()
        .find_map(|(item, line)| (line == title).then_some(item).flatten())
        .unwrap_or_else(|| panic!("{title} is offered"));
    store.panel_choose(panel, item)
}

fn first_action(lines: &[(Option<iptv_presentation::menu::SportsItem>, String)]) -> &str {
    lines
        .iter()
        .find(|(item, _)| item.is_some())
        .map(|(_, title)| title.as_str())
        .expect("an action")
}

#[test]
fn a_live_games_panel_lists_its_channels_verified_first_and_the_score_last() {
    let watched = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&watched);
    with_store(
        Hooks {
            watch: Rc::new(move |option, intent| recorded.borrow_mut().push((option, intent))),
            ..Hooks::default()
        },
        |store| {
            let live = event("live", -120, EventStatus::Live);
            let mut unsure = choice(&live, "Generated Local 11");
            unsure.option.status = WatchStatus::Possible;
            let verified = choice(&live, "Generated Local 4");
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                broadcast_networks: [(live.key.clone(), "Generated Sports".into())].into(),
                options: vec![unsure.clone(), verified.clone()],
                ..Snapshot::default()
            }));
            let lines = panel_lines(store, &game(&live));
            let titles: Vec<_> = lines.iter().map(|(_, title)| title.as_str()).collect();
            let at = |title: &str| titles.iter().position(|t| *t == title).expect(title);
            assert_eq!(titles[0], "WhereToWatch");
            assert_eq!(titles[1], "Broadcast on Generated Sports");
            assert!(
                !titles.contains(&"Juniper"),
                "the header already names the team"
            );
            assert!(at("WhereToWatch") < at("Generated Local 4"));
            assert!(at("Generated Local 4") < at("Generated Local 11"));
            assert!(at("Generated Local 11") < at("More"));
            assert_eq!(first_action(&lines), "Generated Local 4");
            assert_eq!(
                lines.last().map(|(_, title)| title.as_str()),
                Some("Show the score"),
                "Show the score is always last"
            );
            let rows = store.panel_rows(&game(&live)).expect("rows");
            let tag = |name: &str| {
                rows.rows
                    .iter()
                    .find(|(_, line)| line.title == name)
                    .and_then(|(_, line)| line.tag)
            };
            assert_eq!(
                tag("Generated Local 4"),
                Some(iptv_presentation::sports::PanelTag::Verified)
            );
            assert_eq!(
                tag("Generated Local 11"),
                Some(iptv_presentation::sports::PanelTag::NotVerified)
            );
            let line = &rows
                .rows
                .iter()
                .find(|(_, line)| line.title == "Generated Local 4")
                .expect("verified row")
                .1;
            assert_eq!(line.well.as_deref(), Some("7"));
            assert!(line.subtitle.is_empty());
            let unsure_line = rows
                .rows
                .iter()
                .find(|(_, line)| line.title == "Generated Local 11")
                .expect("unverified row");
            assert_eq!(unsure_line.1.subtitle, "Guide says “live live”");

            let item = lines
                .iter()
                .find(|(_, title)| title == "Generated Local 11")
                .and_then(|(item, _)| *item)
                .expect("the unsure channel acts");
            assert_eq!(
                store.panel_choose(&game(&live), item),
                iptv_presentation::sports::PanelOutcome::Close
            );
            assert_eq!(
                *watched.borrow(),
                [(unsure.option, PlaybackIntent::Live)],
                "a channel row watches at once"
            );
        },
    );
}

#[test]
fn the_playlist_switch_label_obeys_the_games_score_setting() {
    use iptv_presentation::menu::{MenuItem, Row, SportsItem};

    with_store(Hooks::default(), |store| {
        let live = event("live", -120, EventStatus::Live);
        let elsewhere = |name, source, playlist: &str| {
            let mut choice = choice(&live, name);
            choice.option.channel.source = source;
            choice.source = playlist.to_owned();
            choice.in_schedule = false;
            choice.number = None;
            choice
        };
        store.publish(Some(Snapshot {
            events: vec![live.clone()],
            options: vec![
                elsewhere("Local Sports 24-17", 2, "Generated East"),
                elsewhere("Local Sports 28-17", 3, "Generated West"),
            ],
            ..Snapshot::default()
        }));
        let panel = game(&live);
        let switches = || {
            store
                .panel_rows(&panel)
                .unwrap()
                .rows
                .into_iter()
                .filter_map(|(row, line)| match row {
                    Row::Action {
                        item: MenuItem::Sports(SportsItem::Switch(_)),
                        ..
                    } => Some((line.title, line.subtitle)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let hidden = switches();
        assert_eq!(hidden.len(), 2);
        assert_eq!(hidden[0].0, "Switch playlist for Channel");
        assert_eq!(hidden[1].0, "Switch playlist for Channel");
        assert!(hidden[0].1.starts_with("Generated East"));
        assert!(hidden[1].1.starts_with("Generated West"));
        choose(store, &panel, "Show the score");
        let shown = switches();
        assert_eq!(shown[0].0, "Switch playlist for Local Sports 24-17");
        assert_eq!(shown[1].0, "Switch playlist for Local Sports 28-17");
    });
}

#[test]
fn sports_details_mask_colon_scores_and_keep_clock_and_date_labels() {
    let replay = Rc::new(std::cell::Cell::new(false));
    let protected = replay.clone();
    let hooks = Hooks {
        hide_playback_results: Rc::new(move || protected.get()),
        ..Hooks::default()
    };
    with_store(hooks, |store| {
        let live = event("generated-live", -120, EventStatus::Live);
        let mut scored = choice(&live, "Generated Arena 2:1");
        scored.option.status = WatchStatus::Possible;
        scored.listing = Some("Generated match 2:1".into());
        let mut timed = choice(&live, "Generated Sport 19:30");
        timed.option.status = WatchStatus::Possible;
        timed.listing = Some("Generated schedule 12-12".into());
        let mut elsewhere = choice(&live, "Generated feed 3:2");
        elsewhere.option.channel.source = 2;
        elsewhere.in_schedule = false;
        elsewhere.number = None;
        elsewhere.source = "Generated playlist 3:2".into();
        store.publish(Some(Snapshot {
            events: vec![live.clone()],
            options: vec![scored, timed, elsewhere],
            ..Snapshot::default()
        }));
        let panel = game(&live);
        let rows = store.panel_rows(&panel).unwrap();
        let hidden = format!("{rows:?}");
        for spoiler in [
            "Generated Arena 2:1",
            "Generated match 2:1",
            "Generated feed 3:2",
            "Generated playlist 3:2",
        ] {
            assert!(!hidden.contains(spoiler), "{spoiler}");
        }
        assert!(hidden.contains("Channel 7"));
        assert!(hidden.contains("Generated Sport 19:30"));
        assert!(hidden.contains("Generated schedule 12-12"));

        choose(store, &panel, "Show the score");
        let revealed = format!("{:?}", store.panel_rows(&panel).unwrap());
        assert!(revealed.contains("Generated Arena 2:1"));
        assert!(revealed.contains("Generated match 2:1"));
        replay.set(true);
        let hidden = format!("{:?}", store.panel_rows(&panel).unwrap());
        assert!(!hidden.contains("Generated Arena 2:1"));
        assert!(!hidden.contains("Generated match 2:1"));
        assert!(!hidden.contains("Hide the score"));
        assert!(!hidden.contains("Show the score"));
        replay.set(false);
        assert_eq!(format!("{:?}", store.panel_rows(&panel).unwrap()), revealed);
    });
}

/// Characterizes today's hub score decision for one live game, over every
/// combination of its facts: the session choice, the game panel's playback
/// shield, a replay of this game, a replay of another game, and a reveal of
/// this game alone. `scores_for` and the "Show the score" action are the two
/// copies that read those facts.
#[test]
fn the_hub_score_decision_over_every_combination_of_its_facts() {
    for session_visible in [false, true] {
        for hide_playback in [false, true] {
            for replay in [None, Some("this"), Some("other")] {
                for revealed in [false, true] {
                    let shield = Rc::new(std::cell::Cell::new(hide_playback));
                    let playing = Rc::new(std::cell::Cell::new(replay));
                    let this = event("this", -120, EventStatus::Live);
                    let other = event("other", -60, EventStatus::Live);
                    let keys = [(this.key.clone(), "this"), (other.key.clone(), "other")];
                    let hooks = Hooks {
                        hide_playback_results: {
                            let shield = shield.clone();
                            Rc::new(move || shield.get())
                        },
                        replay_event: {
                            let playing = playing.clone();
                            Rc::new(move || {
                                let name = playing.get()?;
                                keys.iter()
                                    .find(|(_, n)| *n == name)
                                    .map(|(k, _)| k.clone())
                            })
                        },
                        ..Hooks::default()
                    };
                    with_store(hooks, |store| {
                        store.publish(Some(Snapshot {
                            events: vec![this.clone(), other.clone()],
                            ..Snapshot::default()
                        }));
                        // Reveal and session choices are made with no shield, as a viewer
                        // does in the hub, then the shield and replay are applied.
                        shield.set(false);
                        let held = playing.replace(None);
                        if revealed {
                            store.panel_choose(
                                &game(&this),
                                iptv_presentation::menu::SportsItem::Score,
                            );
                        }
                        if session_visible && store.scores(None) == Scores::Hidden {
                            store.control(SportsControl::Scores);
                        }
                        shield.set(hide_playback);
                        playing.set(held);

                        let replayed_this = replay == Some("this");
                        let shielded = hide_playback || replayed_this;
                        let expected = if !shielded && (session_visible || revealed) {
                            Scores::Visible
                        } else {
                            Scores::Hidden
                        };
                        let label = format!(
                            "session_visible={session_visible} hide_playback={hide_playback} \
                             replay={replay:?} revealed={revealed}"
                        );
                        assert_eq!(store.scores_for(&this.key), expected, "{label}");
                        // Another game's replay shields the feed but not this score.
                        assert_eq!(
                            store.scores_for(&other.key),
                            if hide_playback || replay == Some("other") {
                                Scores::Hidden
                            } else if session_visible {
                                Scores::Visible
                            } else {
                                Scores::Hidden
                            },
                            "other: {label}"
                        );
                        let offered = store
                            .details_actions(&this.key, None)
                            .iter()
                            .any(|action| matches!(action, DetailsAction::Score(_)));
                        assert_eq!(
                            offered,
                            !session_visible && !hide_playback && !replayed_this,
                            "reveal offered: {label}"
                        );
                    });
                }
            }
        }
    }
}

#[test]
fn equal_finals_are_visible_only_after_a_score_reveal() {
    with_store(Hooks::default(), |store| {
        let mut first = event("generated-scoreless", -4_000, EventStatus::Final);
        first.scores = Some([0, 0]);
        let mut second = event("generated-tie", -5_000, EventStatus::Final);
        second.scores = Some([2, 2]);
        store.publish(Some(Snapshot {
            events: vec![first.clone(), second.clone()],
            ..Snapshot::default()
        }));

        let displays = |event: &Event, score: &str| {
            format!("{:?}", store.panel_rows(&game(event)).unwrap()).contains(score)
        };
        assert!(!displays(&first, "0–0") && !displays(&second, "2–2"));
        choose(store, &game(&first), "Show the score");
        assert!(displays(&first, "0–0") && !displays(&second, "2–2"));
        choose(store, &game(&first), "Hide the score");
        assert!(!displays(&first, "0–0"));

        store.control(SportsControl::Scores);
        assert!(displays(&first, "0–0") && displays(&second, "2–2"));
        store.close();
        store.show(true);
        assert!(displays(&first, "0–0") && displays(&second, "2–2"));
        store.control(SportsControl::Scores);
        assert!(!displays(&first, "0–0") && !displays(&second, "2–2"));
    });
}

#[test]
fn an_unlisted_upcoming_game_focuses_the_reminder_promised_by_the_hub() {
    use iptv_presentation::menu::SportsItem;

    with_store(
        Hooks {
            reminder_delivery: Rc::new(|| Delivery::Foreground),
            ..Hooks::default()
        },
        |store| {
            for league in ["premier-league", "nba"] {
                let mut next = event("generated-upcoming", 4_000, EventStatus::Scheduled);
                next.league = LeagueKey(league.into());
                store.publish(Some(Snapshot {
                    events: vec![next.clone()],
                    fixture_events: [next.key.clone()].into(),
                    reminder_events: [next.key.clone()].into(),
                    official_reminder_times: [(next.key.clone(), next.interval.unwrap())].into(),
                    ..Snapshot::default()
                }));
                assert!(store.focus_event(None, &next.key), "{league}");
                assert_eq!(store.hub_header().hint, Some(HubHint::Reminder), "{league}");
                let panel = game(&next);
                let details = store.panel_rows(&panel).unwrap();
                let first_action = panel_lines(store, &panel)
                    .into_iter()
                    .find_map(|(item, _)| item);
                assert_eq!(
                    details.initial.or(first_action),
                    Some(SportsItem::Remind),
                    "{league}"
                );
            }
        },
    );
}

#[test]
fn live_and_upcoming_panels_use_the_leagues_start_word() {
    with_store(Hooks::default(), |store| {
        for (league, word) in [
            ("premier-league", "Kick-off"),
            ("nfl", "Kickoff"),
            ("nba", "Tip-off"),
        ] {
            for (status, start, label) in [
                (EventStatus::Live, -60, "Live"),
                (EventStatus::Scheduled, 600, "Upcoming"),
            ] {
                let mut fixture = event("generated-game", start, status);
                fixture.league = LeagueKey(league.into());
                store.publish(Some(Snapshot {
                    events: vec![fixture.clone()],
                    ..Snapshot::default()
                }));
                let time = crate::kit::clock::time_only(NOW + start);
                let expected = format!("{label} · {word} {time}");
                assert_eq!(
                    store.panel_rows(&game(&fixture)).unwrap().state.as_deref(),
                    Some(expected.as_str()),
                    "{league} {status:?}"
                );
            }
        }
    });
}

#[test]
fn an_upcoming_games_panel_offers_the_reminder_first_and_the_channel_now() {
    with_store(
        Hooks {
            reminder_delivery: Rc::new(|| Delivery::Foreground),
            ..Hooks::default()
        },
        |store| {
            let next = event("next", 4_000, EventStatus::Scheduled);
            store.publish(Some(Snapshot {
                events: vec![next.clone()],
                options: vec![choice(&next, "Generated Local 7")],
                reminder_events: BTreeSet::from([next.key.clone()]),
                ..Snapshot::default()
            }));
            let lines = panel_lines(store, &game(&next));
            assert_eq!(
                first_action(&lines),
                "Remind me 10 minutes before the airing"
            );
            assert!(
                lines
                    .iter()
                    .any(|(item, title)| item.is_some() && title == "Generated Local 7"),
                "a verified channel watches the channel now"
            );
            assert!(
                !lines.iter().any(|(_, title)| title == "Show the score"),
                "an upcoming game has no score"
            );
        },
    );
}

#[test]
fn a_finished_games_panel_offers_the_replay_first() {
    with_store(Hooks::default(), |store| {
        let done = event("done", -7_000, EventStatus::Final);
        let mut replay = choice(&done, "Generated Local 2");
        replay.start_over = true;
        store.publish(Some(Snapshot {
            events: vec![done.clone()],
            options: vec![replay],
            ..Snapshot::default()
        }));
        let rows = store.panel_rows(&game(&done)).unwrap();
        let replay = rows.rows.iter().find_map(|(row, line)| match row {
            iptv_presentation::menu::Row::Action {
                item: iptv_presentation::menu::MenuItem::Sports(item),
                enabled: true,
            } if line.title == "Start from beginning" => Some(*item),
            _ => None,
        });
        assert!(replay.is_some());
        assert_eq!(rows.initial, replay);
    });
}

#[test]
fn a_finished_games_panel_offers_only_replays_and_focuses_the_first_one() {
    use iptv_presentation::menu::SportsItem;

    for league in ["nfl", "nba", "ncaaf", "ncaab", "premier-league"] {
        with_store(Hooks::default(), |store| {
            let mut done = event("done", -580, EventStatus::Final);
            done.league = LeagueKey(league.into());
            done.interval = Some(interval(-580, -80));
            let mut replay = choice(&done, "Generated replay");
            replay.number = Some(8);
            replay.start_over = true;
            let mut linear = choice(&done, "Generated live only");
            linear.option.airing = interval(-580, 3_600);
            store.publish(Some(Snapshot {
                events: vec![done.clone()],
                options: vec![linear, replay],
                ..Snapshot::default()
            }));
            let panel = game(&done);
            let rows = store.panel_rows(&panel).unwrap();
            let lines = panel_lines(store, &panel);
            assert!(
                !lines
                    .iter()
                    .any(|(_, title)| title.contains("Generated live only")),
                "{league}"
            );
            let first = rows.initial.expect("the replay receives focus");
            assert!(matches!(first, SportsItem::FromKickoff(_)), "{league}");
            let expected = if league == "premier-league" {
                "Watch from kick-off"
            } else {
                "Start from beginning"
            };
            assert!(
                lines
                    .iter()
                    .any(|(item, label)| *item == Some(first) && label == expected),
                "{league} replay label: {lines:?}"
            );
            let replay_actions = lines
                .iter()
                .filter_map(|(item, _)| *item)
                .filter(|item| matches!(item, SportsItem::FromKickoff(_)));
            assert!(replay_actions.eq([first]), "{league}");
            assert_eq!(
                lines.iter().find_map(|(item, _)| *item),
                Some(first),
                "{league}"
            );

            assert!(store.focus_event(None, &done.key), "{league}");
            assert_eq!(store.hub_header().hint, Some(HubHint::Replay), "{league}");
            store.activate_focused();
            assert!(
                matches!(
                    store.surfaces().panel_untracked(),
                    Some((Panel::Game { event, .. }, _)) if event == done.key
                ),
                "{league}"
            );
        });
    }
}

#[test]
fn retained_final_uses_the_panels_first_replay_for_its_channel_and_deadline() {
    use iptv_presentation::{
        menu::{MenuItem, Row},
        sports::PanelTag,
    };

    for (league, status) in [("premier-league", "Full time"), ("nfl", "Final")] {
        with_store(Hooks::default(), |store| {
            let mut done = event("generated-final", -7_500, EventStatus::Final);
            done.league = LeagueKey(league.into());
            done.interval = Some(interval(-7_500, -300));
            let team = schedule_team_key(&done.league, &done.participants[0]);

            let mut linear = choice(&done, "Generated linear feed");
            linear.option.airing = interval(-7_500, 1_500);
            let mut archive = choice(&done, "Generated archive feed");
            archive.option.status = WatchStatus::Possible;
            archive.start_over = true;
            let expiry = archive.option.airing.start() + 86_400;
            let mut snapshot = Snapshot {
                events: vec![done.clone()],
                options: vec![linear, archive.clone()],
                replay_until: [(
                    done.key.clone(),
                    vec![(
                        archive.option.channel.clone(),
                        archive.option.airing,
                        expiry,
                    )],
                )]
                .into(),
                follows: SportsFollows {
                    teams: [team].into(),
                    ..SportsFollows::default()
                },
                ..Snapshot::default()
            };

            let check_replay = || {
                let panel = store.panel_rows(&game(&done)).unwrap();
                let replay = panel
                    .rows
                    .iter()
                    .find(|(row, _)| matches!(row, Row::Action { item: MenuItem::Sports(item), .. } if Some(*item) == panel.initial))
                    .expect("the panel has a focused replay");
                assert!(
                    replay.1.title.contains("Generated archive feed"),
                    "{league}"
                );
                assert_eq!(replay.1.tag, Some(PanelTag::NotVerified), "{league}");

                let deadline = format!(
                    "Replay until {}, {}",
                    crate::kit::clock::date_only(expiry),
                    crate::kit::clock::time_only(expiry)
                );
                let header = store.hub_header();
                assert_eq!(
                    header.channel,
                    Some(("Generated archive feed".into(), "Not verified")),
                    "{league}"
                );
                assert_eq!(
                    header.replay_retention.as_deref(),
                    Some(deadline.as_str()),
                    "{league}"
                );
                assert_eq!(header.hint, Some(HubHint::Replay), "{league}");
                let label = store
                    .channel_facts(&done.key, ChoiceOrder::SNAPSHOT)
                    .finished;
                assert_eq!(label, Some(format!("{status} · {deadline}")), "{league}");
            };
            store.publish(Some(snapshot.clone()));
            check_replay();

            let mut later = choice(&done, "Generated second archive feed");
            later.option.status = WatchStatus::Possible;
            later.number = Some(8);
            later.start_over = true;
            snapshot.replay_until.get_mut(&done.key).unwrap().push((
                later.option.channel.clone(),
                later.option.airing,
                later.option.airing.start() + 2 * 86_400,
            ));
            snapshot.options.push(later);
            store.publish(Some(snapshot.clone()));
            check_replay();

            snapshot.options.truncate(1);
            snapshot.replay_until.clear();
            store.publish(Some(snapshot));
            let header = store.hub_header();
            assert_eq!(header.channel, None, "{league}");
            assert_eq!(
                header.replay_retention.as_deref(),
                Some("No replay kept"),
                "{league}"
            );
            assert_eq!(header.hint, Some(HubHint::Channels), "{league}");
        });
    }
}

#[test]
fn retained_finals_and_panel_rows_use_localized_league_words() {
    use crate::kit::i18n::in_language;

    for (language, league, status, row, only) in [
        (
            "en",
            "nfl",
            "Final",
            "Final · No replay kept",
            "Only this game",
        ),
        (
            "en",
            "premier-league",
            "Full time",
            "Full time · No replay kept",
            "Only this match",
        ),
        (
            "fr",
            "nfl",
            "Terminé",
            "Terminé · Aucun replay disponible",
            "Ce match uniquement",
        ),
        (
            "fr",
            "premier-league",
            "Fin du match",
            "Fin du match · Aucun replay disponible",
            "Ce match uniquement",
        ),
    ] {
        in_language(language, || {
            with_store(Hooks::default(), |store| {
                let mut done = event("generated-final", -3_800, EventStatus::Final);
                done.league = LeagueKey(league.into());
                done.scores = Some([1, 1]);
                let team = schedule_team_key(&done.league, &done.participants[0]);
                store.publish(Some(Snapshot {
                    events: vec![done.clone()],
                    follows: SportsFollows {
                        teams: [team].into(),
                        ..SportsFollows::default()
                    },
                    ..Snapshot::default()
                }));

                assert_eq!(
                    store
                        .channel_facts(&done.key, ChoiceOrder::SNAPSHOT)
                        .finished
                        .as_deref(),
                    Some(row),
                    "{language}/{league}"
                );
                let panel = store
                    .panel_rows(&game(&done))
                    .expect("finished fixture panel");
                assert_eq!(panel.state.as_deref(), Some(status));
                assert!(panel.rows.iter().any(|(_, line)| line.subtitle == only));
            });
        });
    }
}

#[test]
fn a_game_on_none_of_the_channels_says_so() {
    with_store(Hooks::default(), |store| {
        let next = event("next", 4_000, EventStatus::Scheduled);
        store.publish(Some(Snapshot {
            events: vec![next.clone()],
            ..Snapshot::default()
        }));
        let lines = panel_lines(store, &game(&next));
        assert!(lines.iter().any(|(_, title)| title
            == "None of your channels lists this game. Your provider may not carry it."));
    });
}

#[test]
fn showing_one_score_reveals_that_game_only_until_the_viewer_leaves_sports() {
    with_store(Hooks::default(), |store| {
        let first = event("first", -120, EventStatus::Live);
        let second = event("second", -60, EventStatus::Live);
        store.publish(Some(Snapshot {
            events: vec![first.clone(), second.clone()],
            ..Snapshot::default()
        }));
        assert_eq!(
            store.panel_choose(&game(&first), iptv_presentation::menu::SportsItem::Score),
            iptv_presentation::sports::PanelOutcome::Stay
        );
        assert_eq!(store.scores_for(&first.key), Scores::Visible);
        assert_eq!(store.scores_for(&second.key), Scores::Hidden);
        assert_eq!(
            panel_lines(store, &game(&first))
                .last()
                .map(|(_, t)| t.clone()),
            Some("Hide the score".to_owned())
        );
        store.control(SportsControl::Scores);
        assert_eq!(store.scores_for(&second.key), Scores::Visible);
        store.close();
        store.show(true);
        assert_eq!(
            store.scores(None),
            Scores::Visible,
            "global Show scores persists for the session"
        );
        store.control(SportsControl::Scores);
        assert_eq!(store.scores(None), Scores::Hidden);
        assert_eq!(
            store.scores_for(&first.key),
            Scores::Hidden,
            "per-game reveal cleared when leaving Sports"
        );
    });
}

#[test]
fn removing_a_favorite_asks_first_and_names_who_it_affects() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let recorded = Rc::clone(&calls);
    let tasks = Rc::new(Tasks::default());
    with_store(
        Hooks {
            spawn: tasks.spawn(),
            follow: Rc::new(move |target, state| {
                recorded.borrow_mut().push((target, state));
                Box::pin(async { None })
            }),
            ..Hooks::default()
        },
        |store| {
            let next = event("next", 600, EventStatus::Scheduled);
            let team = next.participants[0].key.clone();
            store.publish(Some(Snapshot {
                events: vec![next.clone()],
                follows: SportsFollows {
                    teams: BTreeSet::from([team.clone()]),
                    ..SportsFollows::default()
                },
                ..Snapshot::default()
            }));
            let lines = panel_lines(store, &game(&next));
            let remove = lines
                .iter()
                .find(|(_, title)| title == "Remove from Favorites")
                .and_then(|(item, _)| *item)
                .expect("the favorite can be removed");
            let confirm = Panel::Unfollow(iptv_presentation::sports::Follow::Team(team.clone()));
            assert_eq!(
                store.panel_choose(&game(&next), remove),
                iptv_presentation::sports::PanelOutcome::Open(confirm.clone())
            );
            assert!(
                calls.borrow().is_empty(),
                "nothing changes before the answer"
            );
            let rows = store.panel_rows(&confirm).expect("confirmation");
            assert_eq!(rows.title, "Remove Juniper from Favorites?");
            let lines = panel_lines(store, &confirm);
            assert_eq!(
                lines[0].1,
                "The hub order and reminders change for everyone who uses this TV."
            );
            assert_eq!(first_action(&lines), "Keep Juniper", "keeping is focused");
            assert_eq!(
                store.panel_choose(
                    &confirm,
                    iptv_presentation::menu::SportsItem::RemoveFavorite
                ),
                iptv_presentation::sports::PanelOutcome::Back
            );
            assert_eq!(poll(&mut tasks.take_one()), Poll::Ready(()));
            assert_eq!(
                *calls.borrow(),
                [(SportsFollow::Team(team), FollowState::Unfollowed)]
            );
        },
    );
}

#[test]
fn removing_favorites_from_team_and_league_options_asks_first() {
    use iptv_presentation::sports::Follow;

    let tasks = Rc::new(Tasks::default());
    with_store(
        Hooks {
            spawn: tasks.spawn(),
            ..Hooks::default()
        },
        |store| {
            let mut next = event("generated-next", 600, EventStatus::Scheduled);
            next.league = LeagueKey("nba".into());
            let league = next.league.clone();
            let team = next.participants[0].key.clone();
            store.publish(Some(Snapshot {
                events: vec![next],
                follows: SportsFollows {
                    teams: [team.clone()].into(),
                    leagues: [league.clone()].into(),
                },
                ..Snapshot::default()
            }));
            for (panel, chosen, follow) in [
                (
                    Panel::Team {
                        team: team.clone(),
                        game: None,
                    },
                    "Remove Juniper from Favorites",
                    Follow::Team(team),
                ),
                (
                    Panel::Group(GroupKey::League(league.clone())),
                    "Remove NBA from Favorites",
                    Follow::League(league),
                ),
            ] {
                assert_eq!(
                    choose(store, &panel, chosen),
                    PanelOutcome::Open(Panel::Unfollow(follow)),
                );
                assert!(tasks.0.borrow().is_empty());
            }
        },
    );
}

#[test]
fn bye_panels_use_the_directory_when_no_listing_names_the_team() {
    with_store(Hooks::default(), |store| {
        let league = LeagueKey("nfl".into());
        let team = Team {
            key: TeamKey("nfl/generated-harbor".into()),
            name: "Harbor City".into(),
            initials: "HC".into(),
            short_name: None,
        };
        store.publish(Some(Snapshot {
            complete_fixture_windows: [(league.clone(), store.window())].into(),
            directory: [(league, vec![team.clone()])].into(),
            follows: SportsFollows {
                teams: [team.key.clone()].into(),
                ..SportsFollows::default()
            },
            ..Snapshot::default()
        }));
        let absence = store.absences(&GroupKey::Today).pop().unwrap();
        let panel = Panel::Absence(absence);
        let rows = store.panel_rows(&panel).unwrap();
        assert_eq!(rows.title, "Harbor City");
        assert_eq!(rows.rows[0].1.title, "Bye week");
        assert!(rows.rows.iter().all(|(_, line)| line.title != rows.title));
        assert!(actions(store, &panel).contains(&"Remove Harbor City from Favorites".into()));
    });
}

#[test]
fn score_like_channel_names_stay_hidden_with_the_score() {
    with_store(Hooks::default(), |store| {
        let live = event("live", -120, EventStatus::Live);
        let mut feed = choice(&live, "Juniper 21-17 Live");
        feed.listing = Some("Juniper 21 – 17".into());
        store.publish(Some(Snapshot {
            events: vec![live.clone()],
            options: vec![feed.clone()],
            ..Snapshot::default()
        }));
        let first = || store.hub_header().channel.map(|(channel, _)| channel);
        assert_eq!(first().as_deref(), Some("Channel 7"));
        let rows = store.panel_rows(&game(&live)).expect("rows");
        assert!(
            rows.rows
                .iter()
                .all(|(_, line)| !line.subtitle.contains("21"))
        );
        store.toggle_score(&live.key);
        assert_eq!(first().as_deref(), Some("Juniper 21-17 Live"));
    });
}

fn team(key: &str, name: &str) -> Team {
    Team {
        key: TeamKey(key.into()),
        name: name.into(),
        initials: name[..2].to_uppercase(),
        short_name: None,
    }
}

#[test]
fn a_directory_team_with_no_game_this_week_keeps_a_bye_row_last_that_opens_its_panel() {
    with_store(Hooks::default(), |store| {
        let league = LeagueKey("nfl".into());
        let mut next = event("next", 4_000, EventStatus::Scheduled);
        next.league = league.clone();
        let birch = team("birch", "Birch");
        store.publish(Some(Snapshot {
            events: vec![next.clone()],
            complete_fixture_windows: [(league.clone(), store.window())].into(),
            directory: [(
                league.clone(),
                vec![team("juniper", "Juniper"), birch.clone()],
            )]
            .into(),
            ..Snapshot::default()
        }));
        let group = GroupKey::League(league.clone());
        let absences = store.absences(&group);
        assert_eq!(absences.len(), 1);
        assert_eq!(absences[0].team, birch);
        let panel = Panel::Absence(absences[0].clone());
        assert!(
            store.absences(&GroupKey::Today).is_empty(),
            "Today lists only the fan's own teams on a bye"
        );
        store.select_group(group.clone());
        assert_eq!(store.focus().event, Some(next.key.clone()));
        store.key(Action::MoveDown);
        assert_eq!(
            store.focus().row,
            Some(iptv_presentation::sports::RowKey::Team(birch.key.clone()))
        );
        assert_eq!(store.focus().event, None);
        store.key(Action::Select);
        assert_eq!(
            store.surfaces().panel_untracked(),
            Some((panel.clone(), false))
        );
        let options = store.panel_rows(&panel).unwrap();
        assert_eq!(options.title, "Birch");
        assert_eq!(options.rows[0].1.title, "Bye week");
        assert!(options.rows.iter().all(|(_, line)| line.title != "Birch"));
        assert!(
            options
                .rows
                .iter()
                .any(|(_, line)| line.title == "Add Birch to Favorites")
        );

        // The fan's own team on a bye keeps its row in Today too, first.
        store.publish(Some(Snapshot {
            events: vec![next.clone()],
            complete_fixture_windows: [(league.clone(), store.window())].into(),
            directory: [(
                league.clone(),
                vec![team("juniper", "Juniper"), birch.clone()],
            )]
            .into(),
            follows: SportsFollows {
                teams: [birch.key.clone()].into(),
                ..SportsFollows::default()
            },
            ..Snapshot::default()
        }));
        assert_eq!(store.absences(&GroupKey::Today), absences);
        let events = store.group_events(&GroupKey::Today);
        let absences = store.absences(&GroupKey::Today);
        let rows = store.rows(&events, &absences);
        assert_eq!(
            rows.first().map(|row| row.key.clone()),
            Some(iptv_presentation::sports::RowKey::Team(birch.key.clone())),
            "the fan's team comes first, even on a bye"
        );
    });
}

#[test]
fn bye_rows_use_scoped_roster_keys_for_fixture_participants() {
    with_store(Hooks::default(), |store| {
        let league = LeagueKey("nfl".into());
        let ridgefield = team("nfl:ridgefield", "Ridgefield");
        let northport = team("nfl:northport", "Northport");
        let mut football = event("generated-football", 0, EventStatus::Live);
        football.league = league.clone();
        football.participants = vec![team("fixture:espn:football:nfl:a", "Ridgefield")];
        let mut basketball = event("generated-basketball", 0, EventStatus::Live);
        basketball.league = LeagueKey("nba".into());
        basketball.participants = vec![team("nba:northport", "Northport")];
        store.publish(Some(Snapshot {
            events: vec![football, basketball],
            complete_fixture_windows: [(league.clone(), store.window())].into(),
            directory: [(league, vec![ridgefield.clone(), northport.clone()])].into(),
            follows: SportsFollows {
                teams: [ridgefield.key.clone(), northport.key.clone()].into(),
                leagues: [LeagueKey("nfl".into()), LeagueKey("nba".into())].into(),
            },
            ..Snapshot::default()
        }));
        let teams: Vec<_> = store
            .absences(&GroupKey::Today)
            .into_iter()
            .map(|absence| absence.team)
            .collect();
        assert_eq!(teams, [northport]);
    });
}

#[test]
fn the_next_game_of_a_team_on_a_bye_puts_its_reminder_first() {
    with_store(
        Hooks {
            reminder_delivery: Rc::new(|| Delivery::Foreground),
            ..Hooks::default()
        },
        |store| {
            let league = LeagueKey("nfl".into());
            let mut next = event("next", 8 * 86_400, EventStatus::Scheduled);
            next.league = league.clone();
            let window = interval(-600, 10 * 86_400);
            store.set_time(NOW, interval(-600, 7_200), window);
            store.publish(Some(Snapshot {
                events: vec![next.clone()],
                options: vec![choice(&next, "Generated Local 7")],
                reminder_events: BTreeSet::from([next.key.clone()]),
                official_reminder_times: [(next.key.clone(), next.interval.unwrap())].into(),
                complete_fixture_windows: [(league.clone(), window)].into(),
                directory: [(league.clone(), next.participants.clone())].into(),
                ..Snapshot::default()
            }));
            let absence = store.absences(&GroupKey::League(league)).remove(0);
            let panel = Panel::Absence(absence);
            let lines = panel_lines(store, &panel);
            assert_eq!(first_action(&lines), "Remind me 10 minutes before kickoff");
            assert_eq!(
                store.panel_rows(&panel).unwrap().rows[1].1.subtitle,
                "Generated Local 7"
            );
            assert_eq!(lines[0].1, "Bye week");
            assert!(lines[1].1.starts_with("Next: "), "{lines:?}");
        },
    );
}

/// Characterizes the idle club's next game (`options/panel.rs`, the third
/// caller of the old `reminder_status_allows`): only a game that is not
/// called off and not finished is offered as the next game's reminder. Passes
/// on the old code; changes no product behaviour. Pure store test over a
/// published snapshot at a fixed `NOW` (docs/test-stability.md: no wait,
/// clock or shared state).
#[test]
fn an_idle_clubs_next_game_is_never_a_finished_or_called_off_game() {
    for (status, offered) in [
        (EventStatus::Scheduled, true),
        (EventStatus::Unknown, true),
        (EventStatus::Final, false),
        (EventStatus::Postponed, false),
        (EventStatus::Canceled, false),
    ] {
        with_store(
            Hooks {
                reminder_delivery: Rc::new(|| Delivery::Foreground),
                ..Hooks::default()
            },
            |store| {
                let league = LeagueKey("nfl".into());
                let mut next = event("next", 8 * 86_400, status);
                next.league = league.clone();
                let window = interval(-600, 10 * 86_400);
                store.set_time(NOW, interval(-600, 7_200), window);
                store.publish(Some(Snapshot {
                    events: vec![next.clone()],
                    options: vec![choice(&next, "Generated Local 7")],
                    reminder_events: BTreeSet::from([next.key.clone()]),
                    official_reminder_times: [(next.key.clone(), next.interval.unwrap())].into(),
                    complete_fixture_windows: [(league.clone(), window)].into(),
                    directory: [(league.clone(), next.participants.clone())].into(),
                    ..Snapshot::default()
                }));
                let absence = store.absences(&GroupKey::League(league)).remove(0);
                let lines = panel_lines(store, &Panel::Absence(absence));
                assert_eq!(
                    lines[1].1.starts_with("Next: "),
                    offered,
                    "{status:?}: {lines:?}"
                );
            },
        );
    }
}

#[test]
fn a_covered_nba_empty_row_only_keeps_the_followed_team() {
    use iptv_core::sports::leagues::EmptyRows;
    use iptv_presentation::sports::AbsenceReason;

    with_store(Hooks::default(), |store| {
        let nba = LeagueKey("nba".into());
        let roster = iptv_runtime::sports::listed_teams(&nba, EmptyRows::FollowedTeams);
        assert!(roster.len() > 1);
        let followed = roster
            .iter()
            .find(|team| team.key.0 == "nba:northport")
            .unwrap()
            .clone();
        let mut unrelated = event("other-league-game", 4_000, EventStatus::Scheduled);
        unrelated.league = LeagueKey("nfl".into());
        unrelated.participants = vec![team("nfl:northport", "Northport")];
        store.publish(Some(Snapshot {
            events: vec![unrelated],
            complete_fixture_windows: [(nba.clone(), store.window())].into(),
            directory: [(nba.clone(), roster)].into(),
            follows: SportsFollows {
                teams: [followed.key.clone()].into(),
                ..SportsFollows::default()
            },
            ..Snapshot::default()
        }));
        let league_absences = store.absences(&GroupKey::League(nba));
        assert_eq!(league_absences.len(), 1);
        assert_eq!(league_absences[0].team, followed);

        let absences = store.absences(&GroupKey::Today);
        let rows = store.rows(&[], &absences);
        assert_eq!(rows.len(), 1);
        let absence = rows[0].absence.unwrap();
        assert_eq!(absence.team, followed);
        assert_eq!(absence.reason, AbsenceReason::NoGameTonight);
        assert_eq!(store.absence_text(absence).title, "No game tonight");
        let panel = Panel::Absence(absence.clone());
        let details = store.panel_rows(&panel).unwrap();
        assert_eq!(details.kicker, "NBA");
        assert_eq!(details.rows[0].1.title, "No game tonight");

        store.update_follows(SportsFollows::default());
        assert!(store.absences(&GroupKey::Today).is_empty());
        assert!(
            store.panel_rows(&panel).is_none(),
            "unfollowing retires the off-night panel"
        );
    });
}

#[test]
fn certified_league_week_ends_at_local_midnight_during_fall_back() {
    // October 30 at noon EDT through November 6 at midnight EST.
    certified_league_week_across_dst(1_793_376_000, 1_793_941_200);
}

#[test]
fn certified_league_week_ends_at_local_midnight_during_spring_forward() {
    // March 6 at noon EST through March 13 at midnight EDT.
    certified_league_week_across_dst(1_772_816_400, 1_773_374_400);
}

fn certified_league_week_across_dst(now: i64, midnight: i64) {
    // Only the Unix clock host reads the subprocess's TZ setting.
    if std::env::consts::FAMILY != "unix" {
        return;
    }
    const CHILD: &str = "PATINA_TEST_CERTIFIED_WEEK_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let test = std::thread::current().name().unwrap().to_owned();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env("TZ", "America/New_York")
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success(), "New York schedule boundary");
        return;
    }
    crate::host::reload_time_zone();
    with_store(Hooks::default(), |store| {
        use iptv_core::sports::leagues::Schedule;

        let league = LeagueKey("premier-league".into());
        let group = GroupKey::League(league.clone());
        let club = team("premier-league:thornwick-united", "Thornwick United");
        let schedule = Schedule::for_league(&league.0);
        let (today, request) = crate::kit::clock::sports_windows(now, schedule).unwrap();
        store.set_time(now, today, request);
        store.focus.update(|focus| focus.group = group.clone());

        for kickoff in [midnight - 1_800, midnight - 1, midnight] {
            let mut match_ = event("boundary", kickoff - NOW, EventStatus::Scheduled);
            match_.league = league.clone();
            match_.participants = vec![club.clone()];
            store.publish(Some(Snapshot {
                fresh_fixture_events: [match_.key.clone()].into(),
                fixture_events: [match_.key.clone()].into(),
                complete_fixture_windows: [(league.clone(), request)].into(),
                directory: [(league.clone(), vec![club.clone()])].into(),
                follows: SportsFollows {
                    teams: [club.key.clone()].into(),
                    ..SportsFollows::default()
                },
                events: vec![match_],
                ..Snapshot::default()
            }));
            let absences = store.absences(&group);
            assert_eq!(
                absences.len(),
                usize::from(kickoff == midnight),
                "kickoff {kickoff}"
            );
            assert_eq!(
                store
                    .next_schedule_day()
                    .map(|(_, event)| event.interval.unwrap().start()),
                (kickoff == midnight).then_some(midnight),
                "jump for kickoff {kickoff}"
            );
            if let [absence] = absences.as_slice() {
                assert!(store.certified_club_week(absence));
            }
        }
    });
}

#[test]
fn bye_row_and_open_panel_follow_current_coverage_and_official_time() {
    with_store(Hooks::default(), |store| {
        let league = LeagueKey("nfl".into());
        let group = GroupKey::League(league.clone());
        let club = team("nfl:juniper", "Juniper");
        let mut snapshot = Snapshot {
            complete_fixture_windows: [(league.clone(), store.window())].into(),
            directory: [(league.clone(), vec![club.clone()])].into(),
            ..Snapshot::default()
        };
        store.publish(Some(snapshot.clone()));
        let absence = store.absences(&group).remove(0);
        assert_eq!(absence.interval, store.window());
        let panel = Panel::Absence(absence);
        let check = |snapshot: &Snapshot, expected: bool| {
            store.publish(Some(snapshot.clone()));
            assert_eq!(!store.absences(&group).is_empty(), expected);
            assert_eq!(store.panel_rows(&panel).is_some(), expected);
        };
        for (start, end, certified) in [
            (-599, 21_600, false),
            (-600, 21_599, false),
            (-601, 21_601, true),
            (-600, 21_600, true),
        ] {
            snapshot
                .complete_fixture_windows
                .insert(league.clone(), interval(start, end));
            check(&snapshot, certified);
        }

        // The official kickoff of a visible game takes precedence over its airing.
        let mut game = event("generated-visible", 0, EventStatus::Scheduled);
        game.league = league;
        game.participants = vec![club];
        let key = game.key.clone();
        snapshot.events.push(game.clone());
        for (start, end, absent) in [
            (-660, -600, true),
            (-660, -599, false),
            (21_599, 21_660, false),
            (21_600, 21_660, true),
        ] {
            snapshot
                .official_reminder_times
                .insert(key.clone(), interval(start, end));
            check(&snapshot, absent);
        }

        // Suppressed fixtures arrive without a separate official time.
        snapshot.events.clear();
        snapshot.official_reminder_times.clear();
        game.key = EventKey("generated-suppressed".into());
        game.interval = Some(interval(21_599, 21_660));
        snapshot.suppressed_fixtures.push(game);
        check(&snapshot, false);
        snapshot.suppressed_fixtures.clear();
        check(&snapshot, true);
        store.publish(None);
        assert!(store.absences(&group).is_empty());
        assert!(store.panel_rows(&panel).is_none());
    });
}

#[test]
fn a_partial_or_short_schedule_window_makes_no_absence_claim() {
    with_store(Hooks::default(), |store| {
        let nfl = LeagueKey("nfl".into());
        let group = GroupKey::League(nfl.clone());
        let mut snapshot = Snapshot {
            fixture_status: FixtureCoverage::Partial,
            directory: [(nfl.clone(), vec![team("nfl:juniper", "Juniper")])].into(),
            ..Snapshot::default()
        };
        store.publish(Some(snapshot.clone()));
        assert!(store.absences(&group).is_empty(), "partial");

        snapshot
            .complete_fixture_windows
            .insert(nfl.clone(), interval(-600, 21_599));
        store.publish(Some(snapshot.clone()));
        assert!(
            store.absences(&group).is_empty(),
            "complete for a shorter interval"
        );

        snapshot
            .complete_fixture_windows
            .insert(nfl.clone(), store.window());
        store.publish(Some(snapshot.clone()));
        let absence = store.absences(&group).remove(0);
        let panel = Panel::Absence(absence.clone());
        assert!(store.panel_rows(&panel).is_some());

        for status in [
            EventStatus::Final,
            EventStatus::Postponed,
            EventStatus::Scheduled,
        ] {
            let mut game = event("observed-game", 4_000, status);
            game.league = nfl.clone();
            game.participants = vec![absence.team.clone()];
            if status == EventStatus::Scheduled {
                game.interval = None;
            }
            store.publish(Some(Snapshot {
                events: vec![game],
                ..snapshot.clone()
            }));
            assert!(store.absences(&group).is_empty(), "{status:?}");
            assert!(store.panel_rows(&panel).is_none(), "{status:?}");
        }

        let mut conflict = event("generated-hidden-fixture", 4_000, EventStatus::Scheduled);
        conflict.league = nfl.clone();
        conflict.participants = vec![absence.team];
        store.publish(Some(Snapshot {
            suppressed_fixtures: vec![conflict],
            ..snapshot.clone()
        }));
        assert!(store.absences(&group).is_empty());
        assert!(store.panel_rows(&panel).is_none());

        snapshot.complete_fixture_windows.clear();
        store.publish(Some(snapshot));
        assert!(store.panel_rows(&panel).is_none(), "coverage was withdrawn");
    });
}

#[test]
fn next_game_look_ahead_excludes_its_end_and_other_leagues() {
    use iptv_core::sports::leagues::Schedule;

    with_store(Hooks::default(), |store| {
        let nfl = LeagueKey("nfl".into());
        let group = GroupKey::League(nfl.clone());
        let northport = team("nfl:northport", "Northport");
        let schedule = Schedule::for_league(&nfl.0);
        let (today, request) = crate::kit::clock::sports_windows(NOW, schedule).unwrap();
        let end = request.end() - NOW;
        let wider = Interval::new(request.start(), request.end() + 86_400).unwrap();
        store.set_time(NOW, today, wider);
        let game = |id, league, opponent, start| {
            let mut game = event(id, start, EventStatus::Scheduled);
            game.league = league;
            game.participants = vec![northport.clone(), team(opponent, opponent)];
            game
        };
        let mut near = game("near", nfl.clone(), "Cedar", 8 * 86_400);
        near.participants[0] = team("fixture:espn:football:nfl:generated", "Northport");
        let at_end = game("at-bound", nfl.clone(), "Birch", end);
        let different_league = game("other-league", LeagueKey("nba".into()), "Willow", 3_600);
        assert!(store.displayed_window(schedule).end() < near.interval.unwrap().start());
        let mut snapshot = Snapshot {
            events: vec![near, different_league, at_end],
            complete_fixture_windows: [(nfl.clone(), request)].into(),
            directory: [(nfl, vec![northport])].into(),
            ..Snapshot::default()
        };
        store.publish(Some(snapshot.clone()));
        let absence = store.absences(&group).remove(0);
        assert!(
            store
                .absence_text(&absence)
                .next
                .is_some_and(|next| next.starts_with("Next: Cedar · "))
        );
        snapshot.events.remove(0);
        store.publish(Some(snapshot));
        assert_eq!(
            (
                store.absence_text(&absence).status.as_str(),
                store.absence_text(&absence).next
            ),
            ("Bye week", None),
            "the lookup stops at its bound"
        );
    });
}

#[test]
fn a_failed_refresh_retires_focused_absence_and_restores_game_focus() {
    with_store(Hooks::default(), |store| {
        let nfl = LeagueKey("nfl".into());
        let birch = team("nfl:birch", "Birch");
        let mut game = event("visible-game", 4_000, EventStatus::Scheduled);
        game.league = nfl.clone();
        store.publish(Some(Snapshot {
            events: vec![game.clone()],
            complete_fixture_windows: [(nfl.clone(), store.window())].into(),
            directory: [(nfl.clone(), vec![birch.clone()])].into(),
            ..Snapshot::default()
        }));
        store.select_group(GroupKey::League(nfl));
        store.key(Action::MoveDown);
        assert_eq!(store.focus().row, Some(super::RowKey::Team(birch.key)));
        assert_eq!(store.focus().event, None);
        store.publish(None);
        assert_eq!(store.focus().event, Some(game.key));
    });
}

#[test]
fn an_unreported_game_past_its_listing_shows_the_ended_channel_and_no_notice() {
    with_store(Hooks::default(), |store| {
        let game = event("generated-unreported", -1_800, EventStatus::Scheduled);
        let mut expired = choice(&game, "Generated Expired");
        expired.option.airing = interval(-1_800, 0);
        store.publish(Some(Snapshot {
            events: vec![game.clone()],
            options: vec![expired],
            ..Snapshot::default()
        }));
        let first = store.channel_facts(&game.key, ChoiceOrder::PANEL).first;
        assert_eq!(
            first.map(|(name, _)| name),
            Some("Generated Expired".into())
        );
        assert_eq!(store.channel_notice(&game), None);
    });
}

#[test]
fn hub_preview_skips_ended_listings_for_live_games() {
    with_store(Hooks::default(), |store| {
        let game = event("overrunning-match", -1_800, EventStatus::Live);
        let mut expired = choice(&game, "Crown Sports Football");
        expired.option.airing = interval(-1_800, 0);
        let mut snapshot = Snapshot {
            events: vec![game.clone()],
            options: vec![expired],
            ..Snapshot::default()
        };

        store.publish(Some(snapshot.clone()));
        assert_eq!(
            store.channel_facts(&game.key, ChoiceOrder::PANEL).first,
            None
        );
        assert_eq!(
            store.channel_notice(&game),
            Some(ChannelNotice::ListingEnded)
        );

        snapshot.options.push(choice(&game, "Meridian Sport 1"));
        store.publish(Some(snapshot));
        assert_eq!(store.channel_notice(&game), None);
        assert_eq!(
            store.channel_facts(&game.key, ChoiceOrder::PANEL).first,
            Some((
                "Meridian Sport 1".into(),
                crate::kit::sports_words::watch_label(WatchStatus::Confirmed)
            )),
        );
    });
}

#[test]
fn a_failed_refresh_keeps_the_display_order_of_the_retained_game() {
    use crate::kit::{i18n::in_language, sports_words::strip_matchup};
    use iptv_core::sports::VenueRole;

    with_store(Hooks::default(), |store| {
        let mut game = event("retained-game", -300, EventStatus::Live);
        game.league = LeagueKey("premier-league".into());
        game.participants
            .insert(0, team("generated-red-valley", "Red Valley"));
        let key = game.key.clone();
        store.publish(Some(Snapshot {
            events: vec![game],
            venue_roles: [(key.clone(), [VenueRole::Home, VenueRole::Away])].into(),
            ..Snapshot::default()
        }));
        store.publish(None);

        let snapshot = store.snapshot();
        let retained = snapshot
            .events
            .iter()
            .find(|event| event.key == key)
            .unwrap();
        let roles = snapshot.venue_roles.get(&key).unwrap();
        assert_eq!(
            in_language("en", || strip_matchup(retained.matchup(roles))),
            "Red Valley – Juniper"
        );
    });
}

#[test]
fn the_game_panel_expands_ranked_channels_and_keeps_shared_actions_single() {
    use iptv_presentation::{menu::SportsItem, sports::PanelTag};

    with_store(
        Hooks {
            can_record: Rc::new(|_| true),
            confirmed: Rc::new(|option| option.name == "Regional 3"),
            favorite_channel: Rc::new(|option| option.name == "Regional 2"),
            ..Hooks::default()
        },
        |store| {
            let mut live = event("five-feeds", -120, EventStatus::Live);
            live.league = LeagueKey("nba".into());
            live.scores = Some([81, 76]);
            let options = [7, 6, 5, 4, 3, 2, 1, 1]
                .into_iter()
                .map(|number| {
                    let mut choice = choice(&live, &format!("Regional {number}"));
                    choice.number = Some(number);
                    choice.start_over = number == 1 || number == 4;
                    if number >= 3 {
                        choice.option.status = WatchStatus::Possible;
                    }
                    choice
                })
                .collect();
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options,
                ..Snapshot::default()
            }));
            let panel = game(&live);
            let rows = store.panel_rows(&panel).unwrap();
            assert!(
                rows.state
                    .as_deref()
                    .unwrap()
                    .starts_with("Live · Tip-off ")
            );
            assert_eq!(rows.score, None);
            let channels = |rows: &iptv_presentation::sports::PanelRows| {
                rows.rows
                    .iter()
                    .filter_map(|(_, line)| {
                        line.tag
                            .map(|tag| (line.title.clone(), tag, line.subtitle.clone()))
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                channels(&rows),
                [
                    ("Regional 2".into(), PanelTag::Verified, String::new()),
                    ("Regional 1".into(), PanelTag::Verified, String::new()),
                    ("Regional 3".into(), PanelTag::Confirmed, String::new()),
                ]
            );
            assert!(
                rows.rows
                    .iter()
                    .any(|(_, line)| line.title == "Show 4 more channels")
            );
            let actions = panel_lines(store, &panel);
            for expected in [
                "Record now",
                "Start from beginning on Regional 1",
                "Add to Favorites",
                "Team options",
            ] {
                assert_eq!(
                    actions
                        .iter()
                        .filter(|(_, title)| title == expected)
                        .count(),
                    1
                );
            }
            let PanelOutcome::ChangeChannelPage(page_two, focus) =
                store.panel_choose(&panel, SportsItem::ShowMoreChannels)
            else {
                panic!("the list should page in place");
            };
            let second = store.panel_rows(&page_two).unwrap();
            let channels = channels(&second);
            assert_eq!(channels.len(), 3);
            assert_eq!(channels[0].0, "Regional 4");
            assert_eq!(channels[0].1, PanelTag::NotVerified);
            assert!(channels[0].2.starts_with("Guide says"));
            let first_added = second
                .rows
                .iter()
                .find(|(_, line)| line.title == "Regional 4");
            assert!(first_added.is_some_and(|(row, _)| {
                matches!(row, iptv_presentation::menu::Row::Action {
                    item: iptv_presentation::menu::MenuItem::Sports(item), enabled: true,
                } if Some(*item) == focus)
            }));
            assert!(
                second
                    .rows
                    .iter()
                    .any(|(_, line)| line.title == "Show 1 more channel")
            );
            let PanelOutcome::ChangeChannelPage(third, _) =
                store.panel_choose(&page_two, SportsItem::ShowMoreChannels)
            else {
                panic!("the last feed should be reachable");
            };
            let last = store.panel_rows(&third).unwrap();
            assert_eq!(
                last.rows
                    .iter()
                    .filter(|(_, line)| line.tag.is_some())
                    .count(),
                1
            );
            assert!(last.rows.iter().any(|(_, line)| line.title == "Regional 7"));
            let PanelOutcome::ChangeChannelPage(back, _) =
                store.panel_choose(&page_two, SportsItem::PreviousChannels)
            else {
                panic!("back one channel page should stay in the panel");
            };
            assert_eq!(store.panel_rows(&back).unwrap().rows, rows.rows);
            store.panel_choose(&panel, SportsItem::Score);
            assert_eq!(
                store.panel_rows(&panel).unwrap().score.as_deref(),
                Some("81–76")
            );
        },
    );
}

#[test]
fn a_confirmed_guide_listing_stays_playable_beside_an_ended_match() {
    use iptv_presentation::menu::SportsItem;

    let live = event("confirmed-guide", -120, EventStatus::Live);
    let mut earlier = choice(&live, "Regional 6");
    earlier.option.airing = interval(-600, -60);
    earlier.option.status = WatchStatus::Stale;
    let mut current = choice(&live, "Regional 6");
    current.option.status = WatchStatus::Possible;
    with_store(
        Hooks {
            confirmed: Rc::new(|_| true),
            confirmed_guide_channels: Rc::new(move |_| vec![current.clone()]),
            ..Hooks::default()
        },
        |store| {
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![earlier],
                ..Snapshot::default()
            }));
            let lines = panel_lines(store, &game(&live));
            assert!(lines.iter().any(|(item, title)| {
                matches!(item, Some(SportsItem::Watch(_))) && title == "Regional 6"
            }));
        },
    );
}

#[test]
fn game_favorites_use_the_origin_then_the_followed_or_first_participant() {
    with_store(Hooks::default(), |store| {
        let mut live = event("favorites", -120, EventStatus::Live);
        live.participants.push(Team {
            key: TeamKey("nba/generated-cedar".into()),
            name: "Cedar".into(),
            initials: "CE".into(),
            short_name: None,
        });
        let first = live.participants[0].key.clone();
        let second = live.participants[1].key.clone();
        let target = |team, state| DetailsAction::Follow(SportsFollow::Team(team), state);
        store.publish(Some(Snapshot {
            events: vec![live.clone()],
            ..Snapshot::default()
        }));
        assert!(
            store
                .details_actions(&live.key, None)
                .contains(&target(first.clone(), FollowState::Following),)
        );
        store.publish(Some(Snapshot {
            events: vec![live.clone()],
            follows: SportsFollows {
                teams: BTreeSet::from([second.clone()]),
                ..SportsFollows::default()
            },
            ..Snapshot::default()
        }));
        assert!(
            store
                .details_actions(&live.key, None)
                .contains(&target(second, FollowState::Unfollowed),)
        );
        let scoped = store.details_actions(&live.key, Some(&first));
        assert!(scoped.contains(&target(first, FollowState::Following)));
        assert_eq!(
            scoped
                .iter()
                .filter(|action| matches!(action, DetailsAction::Follow(..)))
                .count(),
            1
        );
    });
}

fn matchday_club(league: &LeagueKey) -> Team {
    Team {
        key: TeamKey::fixture("espn", "soccer", &league.0, "991001"),
        name: "Thornwick United".into(),
        initials: "THU".into(),
        short_name: None,
    }
}

#[test]
fn followed_final_expires_at_the_next_start() {
    check_followed_final_cutoff(8_000, 8_000);
}

#[test]
fn followed_final_expires_24_hours_after_the_end() {
    check_followed_final_cutoff(94_000, -200 + 86_400);
}

fn check_followed_final_cutoff(next_start: i64, cutoff: i64) {
    for league in ["premier-league", "nfl"] {
        with_store(Hooks::default(), |store| {
            let team = Team {
                key: TeamKey(format!("{league}:generated-cedar")),
                name: "Cedar".into(),
                initials: "CE".into(),
                short_name: None,
            };
            let row = super::RowKey::Team(team.key.clone());
            let mut finished = event("generated-final", -3_800, EventStatus::Final);
            finished.league = LeagueKey(league.into());
            finished.participants = vec![team.clone()];
            let mut next = event("generated-next", next_start, EventStatus::Scheduled);
            next.league = finished.league.clone();
            next.participants = vec![team.clone()];
            let mut snapshot = Snapshot {
                events: vec![finished.clone(), next.clone()],
                follows: SportsFollows {
                    teams: [team.key].into(),
                    ..Default::default()
                },
                ..Default::default()
            };
            store.close();
            store.publish(Some(snapshot.clone()));
            store.show(true);
            assert_eq!(store.focus().group, GroupKey::Today, "{league}");
            assert_eq!(store.focus().row.as_ref(), Some(&row), "{league}");
            assert_eq!(
                store.focus().event.as_ref(),
                Some(&finished.key),
                "{league}"
            );

            let tomorrow = interval(7_200, 7_200 + 86_400);
            let window = interval(7_200, 7_200 + 2 * 86_400);
            store.set_time(NOW + cutoff - 1, tomorrow, window);
            snapshot.events.remove(0);
            store.publish(Some(snapshot));
            assert_eq!(
                store.focus().event.as_ref(),
                Some(&finished.key),
                "{league}"
            );
            let events = store.group_events(&GroupKey::Today);
            assert!(
                store.rows(&events, &[]).iter().any(|entry| {
                    entry.key == row && entry.events.iter().any(|event| event.key == finished.key)
                }),
                "{league}, one second before expiry"
            );

            store.close();
            store.show(true);
            assert_eq!(
                store.focus().event.as_ref(),
                Some(&finished.key),
                "{league}"
            );

            store.set_time(NOW + cutoff, tomorrow, window);
            assert_eq!(store.focus().event.as_ref(), Some(&next.key), "{league}");
            assert!(
                !store
                    .group_events(&GroupKey::Today)
                    .iter()
                    .any(|event| event.key == finished.key),
                "{league}, at expiry"
            );

            store.close();
            store.show(true);
            assert_eq!(store.focus().event.as_ref(), Some(&next.key), "{league}");
        });
    }
}

#[test]
fn hub_focuses_the_saved_club_while_its_schedule_is_loading() {
    with_store(Hooks::default(), |store| {
        let league = LeagueKey("premier-league".into());
        let club = matchday_club(&league);
        store.configure_fixtures(true, true);
        store.publish(Some(Snapshot {
            fixture_leagues: [league.clone()].into(),
            directory: [(league, vec![club.clone()])].into(),
            follows: SportsFollows {
                teams: [club.key.clone()].into(),
                ..Default::default()
            },
            ..Default::default()
        }));
        store.querying(
            super::FixtureRequests {
                pending: [LeagueKey("premier-league".into())].into(),
                ..Default::default()
            },
            true,
        );
        assert_eq!(store.focus().row, Some(super::RowKey::Team(club.key)));
    });
}

#[test]
fn hub_keeps_the_saved_club_row_when_fixture_evidence_is_replaced() {
    with_store(Hooks::default(), |store| {
        let league = LeagueKey("premier-league".into());
        let club = matchday_club(&league);
        let followed = club.key.clone();
        let row = super::RowKey::Team(followed.clone());
        let mut live = event("generated-club-live", -300, EventStatus::Live);
        live.league = league.clone();
        live.participants[0] = club;
        let mut snapshot = Snapshot {
            events: vec![live.clone()],
            fixture_leagues: [league.clone()].into(),
            directory: [(league, live.participants.clone())].into(),
            follows: SportsFollows {
                teams: [followed].into(),
                ..Default::default()
            },
            ..Default::default()
        };
        store.configure_fixtures(true, true);
        store.publish(Some(snapshot.clone()));
        assert_eq!(store.focus().row.as_ref(), Some(&row));

        snapshot.events.clear();
        store.querying(
            super::FixtureRequests {
                pending: [LeagueKey("premier-league".into())].into(),
                ..Default::default()
            },
            true,
        );
        store.publish(Some(snapshot.clone()));
        assert_eq!(store.focus().row.as_ref(), Some(&row));

        live.key = EventKey("replacement-club-live".into());
        snapshot.events.push(live.clone());
        store.publish(Some(snapshot.clone()));
        assert_eq!(store.focus().row.as_ref(), Some(&row));
        assert_eq!(store.focus().event.as_ref(), Some(&live.key));

        live.status = EventStatus::Scheduled;
        live.interval = Some(interval(8_000, 11_600));
        snapshot.events = vec![live.clone()];
        store.publish(Some(snapshot));
        store.querying(super::FixtureRequests::default(), false);
        assert_eq!(store.focus().group, GroupKey::Following);
        assert_eq!(store.focus().row.as_ref(), Some(&row));
        assert_eq!(store.focus().event, Some(live.key));
    });
}

#[test]
fn a_finished_game_without_archive_has_no_guide_route() {
    use iptv_presentation::menu::SportsItem;

    let guide = Rc::new(Cell::new(false));
    let opened = Rc::clone(&guide);
    with_store(
        Hooks {
            open_guide: Rc::new(move |_| opened.set(true)),
            ..Hooks::default()
        },
        |store| {
            let mut done = event("generated-finished", -600, EventStatus::Final);
            done.interval = Some(interval(-600, -1));
            let mut overlong = choice(&done, "Generated postgame feed");
            overlong.option.airing = interval(-600, 600);
            overlong.listing = Some("Final: Juniper 24-17".to_owned());
            store.publish(Some(Snapshot {
                events: vec![done.clone()],
                options: vec![overlong],
                ..Snapshot::default()
            }));
            let panel = game(&done);
            let lines = panel_lines(store, &panel);
            assert!(
                lines.iter().any(|(_, title)| title == "No replay kept"),
                "{lines:?}"
            );
            assert!(
                !lines
                    .iter()
                    .any(|(item, _)| *item == Some(SportsItem::Guide))
            );
            assert_eq!(
                store.panel_choose(&panel, SportsItem::Guide),
                PanelOutcome::Stay
            );
            assert!(!guide.get());
        },
    );
}

#[test]
fn a_cup_listing_keeps_partial_coverage_uncertainty_and_certified_words() {
    with_store(Hooks::default(), |store| {
        let league = LeagueKey("premier-league".into());
        let club = matchday_club(&league);
        let cup = iptv_runtime::sports::GuideCupAiring {
            competition: "County Shield",
            title: "County Shield: Thornwick United v Pennyford Town".into(),
            channel: Identity {
                source: 1,
                incarnation: "generated-lineup".into(),
                channel: "generated-cup".into(),
            },
            channel_name: "Generated Cup 2:1".into(),
            airing: interval(-300, 3_600),
        };
        let mut snapshot = Snapshot {
            fixture_leagues: [league.clone()].into(),
            fixture_status: FixtureCoverage::Partial,
            directory: [(league.clone(), vec![club.clone()])].into(),
            follows: SportsFollows {
                teams: [club.key.clone()].into(),
                ..SportsFollows::default()
            },
            ..Snapshot::default()
        };
        store.configure_fixtures(true, true);
        let partial = "Fixture coverage is incomplete or out of date";
        for (certified, listing, words) in [
            (false, false, partial),
            (false, true, partial),
            (true, false, "No match in the next two weeks"),
            (true, true, "No league match this week"),
        ] {
            if certified {
                snapshot.fixture_status = FixtureCoverage::Complete;
                snapshot
                    .complete_fixture_windows
                    .insert(league.clone(), interval(-600, 15 * 86_400));
            }
            snapshot.cup_airings.clear();
            if listing {
                snapshot
                    .cup_airings
                    .insert(club.key.clone(), vec![cup.clone()]);
            }
            store.publish(Some(snapshot.clone()));
            let absence = store.absences(&GroupKey::Today).remove(0);
            let row = store.absence_text(&absence);
            assert_eq!(row.title, words, "certified={certified}, cup={listing}");
            if let Some((name, _)) = &row.cup {
                assert!(!name.contains("2:1"));
                store.control(SportsControl::Scores);
                assert!(store.absence_text(&absence).cup.unwrap().0.contains("2:1"));
                store.control(SportsControl::Scores);
            }
            assert_eq!(row.cup.is_some_and(|(_, playable)| playable), listing);
            let panel = panel_lines(store, &Panel::Absence(absence));
            assert!(
                panel
                    .iter()
                    .any(|(item, line)| item.is_none() && line == words)
            );
        }
    });
}

#[test]
fn a_cached_cup_listing_is_rechecked_after_its_channel_is_locked() {
    let locked = Rc::new(Cell::new(false));
    let allowed = Rc::clone(&locked);
    let plays = Rc::new(Cell::new(0));
    let played = Rc::clone(&plays);
    with_store(
        Hooks {
            channel_available: Rc::new(move |channel| {
                Some(channel.channel != "generated-cup-main" || !allowed.get())
            }),
            watch_cup: Rc::new(move |_| played.set(played.get() + 1)),
            ..Hooks::default()
        },
        |store| {
            let league = LeagueKey("premier-league".into());
            let club = matchday_club(&league);
            let cup = |id, name, start| iptv_runtime::sports::GuideCupAiring {
                competition: "County Shield",
                title: "County Shield: Thornwick United v Pennyford Town".into(),
                channel: Identity {
                    source: 1,
                    incarnation: "generated-lineup".into(),
                    channel: id,
                },
                channel_name: name,
                airing: interval(start, 3_600),
            };
            store.configure_fixtures(true, true);
            store.publish(Some(Snapshot {
                directory: [(league, vec![club.clone()])].into(),
                cup_airings: [(
                    club.key.clone(),
                    vec![
                        cup("generated-cup-main".into(), "Generated Cup 1".into(), -400),
                        cup("generated-cup-alt".into(), "Generated Cup 2".into(), 400),
                    ],
                )]
                .into(),
                follows: SportsFollows {
                    teams: [club.key].into(),
                    ..SportsFollows::default()
                },
                ..Snapshot::default()
            }));
            let absence = store.absences(&GroupKey::Today).remove(0);
            assert!(
                store
                    .absence_text(&absence)
                    .cup
                    .unwrap()
                    .0
                    .contains("Generated Cup 1")
            );
            store.close();
            locked.set(true);
            store.show(true);
            let (text, playable) = store.absence_text(&absence).cup.unwrap();
            assert!(text.contains("Generated Cup 2"), "{text}");
            assert!(!playable);
            store.play_cup(&absence);
            assert_eq!(plays.get(), 0);
        },
    );
}

#[test]
fn a_viewer_confirmed_live_only_feed_does_not_hide_an_archive() {
    use iptv_presentation::menu::SportsItem;

    with_store(
        Hooks {
            confirmed: Rc::new(|option| option.name == "Generated live only"),
            ..Hooks::default()
        },
        |store| {
            let mut done = event("generated-finished", -4_000, EventStatus::Final);
            done.league = LeagueKey("premier-league".into());
            let mut live = choice(&done, "Generated live only");
            live.option.status = WatchStatus::Possible;
            let mut archive = choice(&done, "Generated archive");
            archive.option.status = WatchStatus::Possible;
            archive.start_over = true;
            store.publish(Some(Snapshot {
                events: vec![done.clone()],
                options: vec![live, archive],
                ..Snapshot::default()
            }));
            let panel = game(&done);
            let rows = store.panel_rows(&panel).unwrap();
            assert!(
                matches!(rows.initial, Some(SportsItem::FromKickoff(_))),
                "{rows:?}"
            );
            assert!(format!("{rows:?}").contains("Generated archive"));
        },
    );
}

#[test]
fn a_failed_saved_club_stays_focused_with_retry_in_mixed_today() {
    with_store(Hooks::default(), |store| {
        let league = LeagueKey("premier-league".into());
        let club = matchday_club(&league);
        let mut live = event("generated-nfl-live", -300, EventStatus::Live);
        live.league = LeagueKey("nfl".into());
        store.configure_fixtures(true, true);
        store.querying(
            super::FixtureRequests {
                pending: [league.clone()].into(),
                ..Default::default()
            },
            true,
        );
        store.publish(Some(Snapshot {
            events: vec![live.clone()],
            fixture_leagues: [league.clone()].into(),
            directory: [(league.clone(), vec![club.clone()])].into(),
            follows: SportsFollows {
                teams: [club.key.clone()].into(),
                ..SportsFollows::default()
            },
            ..Snapshot::default()
        }));
        let row = RowKey::Team(club.key);
        assert_eq!(store.focus().row.as_ref(), Some(&row));
        store.querying(
            super::FixtureRequests {
                failed: [league].into(),
                ..Default::default()
            },
            false,
        );
        assert!(store.group_events(&GroupKey::Today).contains(&live));
        assert_eq!(store.focus().row.as_ref(), Some(&row));
        let header = store.hub_header();
        assert!(header.load.fixtures_failed);
        assert_eq!(
            header.absence_line.as_deref(),
            Some("Matches couldn't be loaded. Your channels still work.")
        );
        assert!(store.controls().contains(&SportsControl::Refresh));
        let before = store.refresh_id();
        store.key(Action::Select);
        assert_ne!(store.refresh_id(), before);
    });
}

#[test]
fn hub_ok_takes_the_hubs_first_live_only_feed_in_every_league() {
    let played = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&played);
    for league in ["nfl", "nba", "ncaaf", "ncaab", "premier-league"] {
        let log = Rc::clone(&log);
        with_store(
            Hooks {
                favorite_channel: Rc::new(|option| option.name == "Generated Beta"),
                play: Rc::new(move |option, intent, fullscreen| {
                    log.borrow_mut().push((option.name, intent, fullscreen));
                }),
                ..Hooks::default()
            },
            |store| {
                let mut game = event("generated-live", -1_800, EventStatus::Live);
                game.league = LeagueKey(league.into());
                store.publish(Some(Snapshot {
                    events: vec![game.clone()],
                    options: vec![
                        choice(&game, "Generated Alpha"),
                        choice(&game, "Generated Beta"),
                    ],
                    ..Snapshot::default()
                }));
                assert!(store.focus_event(None, &game.key));
                store.activate_focused();
                assert_eq!(
                    played.borrow_mut().pop(),
                    Some(("Generated Beta".into(), PlaybackIntent::Live, false)),
                    "{league}"
                );
            },
        );
    }
}

#[test]
fn playable_candidates_precede_the_guide_and_get_initial_focus_in_every_league() {
    use iptv_presentation::menu::SportsItem;

    for league in ["nfl", "nba", "ncaaf", "ncaab", "premier-league"] {
        with_store(Hooks::default(), |store| {
            let mut live = event("generated-live", -900, EventStatus::Live);
            live.league = LeagueKey(league.into());
            let mut first = choice(&live, "Generated candidate Alpha");
            first.option.status = WatchStatus::Possible;
            let mut second = choice(&live, "Generated candidate Beta");
            second.option.status = WatchStatus::Possible;
            second.number = Some(8);
            let mut third = choice(&live, "Generated candidate Gamma");
            third.option.status = WatchStatus::Possible;
            third.number = Some(9);
            let mut fourth = choice(&live, "Generated candidate Delta");
            fourth.option.status = WatchStatus::Possible;
            fourth.number = Some(10);
            let mut earlier = choice(&live, "Generated ended listing");
            earlier.option.status = WatchStatus::Possible;
            earlier.option.airing = interval(-900, -60);
            earlier.number = Some(1);
            let mut snapshot = Snapshot {
                events: vec![live.clone()],
                options: vec![earlier, second, first, third, fourth],
                ..Snapshot::default()
            };
            store.publish(Some(snapshot.clone()));
            let panel = game(&live);
            let rows = store.panel_rows(&panel).unwrap();
            let expected = panel_lines(store, &panel)
                .into_iter()
                .filter_map(|(item, title)| item.map(|item| (item, title)))
                .collect::<Vec<_>>();
            assert!(
                matches!(expected.as_slice(), [(SportsItem::Watch(_), first), (SportsItem::Watch(_), second), ..]
                    if first == "Generated candidate Alpha" && second == "Generated candidate Beta"),
                "{league}: {expected:?}"
            );
            assert_eq!(rows.initial, Some(expected[0].0), "{league}");
            assert!(
                expected
                    .iter()
                    .position(|(item, _)| *item == SportsItem::Guide)
                    .is_some_and(|position| position >= 2),
                "{league}: {expected:?}"
            );
            let PanelOutcome::ChangeChannelPage(next, focus) =
                store.panel_choose(&panel, SportsItem::ShowMoreChannels)
            else {
                panic!("{league}: expected a second candidate page");
            };
            let second_page = panel_lines(store, &next);
            assert!(
                matches!(second_page.iter().find_map(|(item, title)| item.map(|item| (item, title))),
                    Some((item @ SportsItem::Watch(_), title))
                        if Some(item) == focus && title == "Generated candidate Delta"),
                "{league}: {second_page:?}, focus {focus:?}"
            );
            snapshot.options.clear();
            store.publish(Some(snapshot));
            let rows = store.panel_rows(&panel).unwrap();
            assert_eq!(rows.initial, Some(SportsItem::Guide), "{league}");
            assert_eq!(
                panel_lines(store, &panel)
                    .iter()
                    .find_map(|(item, _)| *item),
                Some(SportsItem::Guide),
                "{league}"
            );
        });
    }
}

#[test]
fn a_late_join_reply_belongs_to_one_opening_even_for_the_same_game() {
    let plays = Rc::new(RefCell::new(Vec::new()));
    let played = Rc::clone(&plays);
    with_store(
        Hooks {
            play: Rc::new(move |option, intent, fullscreen| {
                played.borrow_mut().push((option, intent, fullscreen));
            }),
            ..Hooks::default()
        },
        |store| {
            let live = event("generated-game", -900, EventStatus::Live);
            let mut airing = choice(&live, "Generated channel");
            airing.start_over = true;
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![airing.clone()],
                ..Snapshot::default()
            }));
            let open = || {
                store.choose_live(&airing, false);
                let Pane::StartOver(question, ..) = store.pane() else {
                    panic!("missing late-join question");
                };
                question
            };
            let original = open();
            store.back();
            let current = open();
            for stale in [
                None,
                Some(PlaybackIntent::Live),
                Some(PlaybackIntent::StartOver),
            ] {
                store.answer_watch(&original, stale);
            }
            assert!(plays.borrow().is_empty());
            assert!(matches!(store.pane(), Pane::StartOver(..)));

            store.key(Action::MoveLeft);
            store.answer_watch(&current, Some(PlaybackIntent::StartOver));
            store.answer_watch(&current, Some(PlaybackIntent::Live));
            assert_eq!(
                *plays.borrow(),
                [(airing.option.clone(), PlaybackIntent::StartOver, true)]
            );
            assert_eq!(store.pane(), Pane::Grid);

            let dismissed = open();
            store.answer_watch(&dismissed, None);
            assert_eq!(store.pane(), Pane::Grid);
            assert_eq!(plays.borrow().len(), 1);
        },
    );
}

#[test]
fn finished_replays_follow_the_selected_airing_across_reorder_and_removal() {
    use iptv_presentation::menu::SportsItem;
    let plays = Rc::new(RefCell::new(Vec::new()));
    let played = Rc::clone(&plays);
    with_store(
        Hooks {
            watch: Rc::new(move |option, intent| played.borrow_mut().push((option, intent))),
            ..Hooks::default()
        },
        |store| {
            let done = event("generated-final", -8_000, EventStatus::Final);
            let mut early = choice(&done, "Generated archive");
            early.start_over = true;
            let mut later = early.clone();
            later.option.airing = interval(-4_000, -400);
            let publish = |options| {
                store.publish(Some(Snapshot {
                    events: vec![done.clone()],
                    options,
                    ..Snapshot::default()
                }));
            };
            let panel = game(&done);
            let items = || {
                panel_lines(store, &panel)
                    .into_iter()
                    .filter_map(|(item, _)| item)
                    .filter(|item| matches!(item, SportsItem::FromKickoff(_)))
                    .collect::<Vec<_>>()
            };
            publish(vec![early.clone(), later.clone(), later.clone()]);
            let original = items();
            assert_eq!(original.len(), 2);
            assert_ne!(original[0], original[1]);
            let rows = store.panel_rows(&panel).unwrap();
            for choice in [&early, &later] {
                let start = choice.option.airing.start();
                let date = crate::kit::clock::date_only(start);
                let time = crate::kit::clock::time_only(start);
                assert!(rows.rows.iter().any(|(_, line)| {
                    line.subtitle.contains(&date) && line.subtitle.contains(&time)
                }));
            }

            publish(vec![later.clone(), early.clone()]);
            assert_eq!(items(), [original[1], original[0]]);
            assert_eq!(store.panel_choose(&panel, original[1]), PanelOutcome::Close);
            assert_eq!(
                *plays.borrow(),
                [(later.option.clone(), PlaybackIntent::StartOver)]
            );

            // A non-replayable showing must not mask the remaining archive.
            later.start_over = false;
            publish(vec![later, early.clone()]);
            assert_eq!(items(), [original[0]]);
            assert_eq!(store.panel_choose(&panel, original[1]), PanelOutcome::Stay);
            assert_eq!(plays.borrow().len(), 1);
            assert_eq!(store.panel_choose(&panel, original[0]), PanelOutcome::Close);
            assert_eq!(plays.borrow()[1], (early.option, PlaybackIntent::StartOver));
        },
    );
}

#[test]
fn a_replay_in_the_hub_preview_hides_a_scored_team_feed_name() {
    let replayed = Rc::new(std::cell::Cell::new(false));
    let replay = replayed.clone();
    let mut live = event("live", -120, EventStatus::Live);
    live.league = LeagueKey("nba".into());
    let key = live.key.clone();
    with_store(
        Hooks {
            channel_available: Rc::new(|_| Some(true)),
            replay_event: Rc::new(move || replay.get().then(|| key.clone())),
            ..Default::default()
        },
        |store| {
            let team = TeamKey("nba:northport".into());
            live.participants[0].key = team.clone();
            let primary = choice(&live, "Generated Team 2:1");
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![primary.clone()],
                team_feeds: vec![iptv_runtime::sports::TeamFeed {
                    channel: primary.option.channel.clone(),
                    name: primary.option.name.clone(),
                    source: primary.source.clone(),
                    team: Some(team.clone()),
                }],
                detected_channels: [(team.clone(), primary.option.channel.clone())].into(),
                ..Default::default()
            }));
            let PanelOutcome::Open(panel) = choose(
                store,
                &Panel::Team {
                    team: team.clone(),
                    game: None,
                },
                "Preferred channel",
            ) else {
                panic!("expected picker")
            };
            store.control(SportsControl::Scores);
            let scored = "Generated Team 2:1".to_owned();
            assert!(actions(store, &panel).contains(&scored), "scores are shown");
            replayed.set(true);
            assert!(
                !actions(store, &panel)
                    .iter()
                    .any(|line| line.contains("2:1")),
                "a replay playing in the preview hides the feed's score"
            );
            replayed.set(false);
            assert!(actions(store, &panel).contains(&scored));
        },
    );
}

#[test]
fn team_feeds_bulk_save_individual_override_and_reset_keep_trust_first() {
    let tasks = Rc::new(Tasks::default());
    let allowed = Rc::new(std::cell::Cell::new(true));
    let access = allowed.clone();
    with_store(
        Hooks {
            spawn: tasks.spawn(),
            channel_available: Rc::new(move |_| Some(access.get())),
            ..Default::default()
        },
        |store| {
            let mut live = event("live", -120, EventStatus::Live);
            live.league = LeagueKey("nba".into());
            let team = TeamKey("nba:northport".into());
            live.participants[0].key = team.clone();
            let mut other = choice(&live, "Generated Network");
            other.plays = 9;
            let primary = choice(&live, "Generated Team 2:1");
            let mut possible = choice(&live, "Generated Candidate");
            possible.option.status = WatchStatus::Possible;
            let feeds = [&primary, &other, &possible]
                .into_iter()
                .map(|c| iptv_runtime::sports::TeamFeed {
                    channel: c.option.channel.clone(),
                    name: c.option.name.clone(),
                    source: c.source.clone(),
                    team: (c == &primary).then_some(team.clone()),
                })
                .collect();
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![other.clone(), primary.clone(), possible.clone()],
                team_feeds: feeds,
                detected_channels: [(team.clone(), primary.option.channel.clone())].into(),
                ..Default::default()
            }));
            let group = Panel::Group(GroupKey::League(live.league.clone()));
            let PanelOutcome::Open(bulk) = choose(store, &group, "Team channels") else {
                panic!("expected league review")
            };
            let preferred = || {
                store
                    .preferred_live_choice(&live.key)
                    .unwrap()
                    .option
                    .channel
            };
            assert_eq!(preferred(), primary.option.channel);
            choose(store, &bulk, "Save suggested channels");
            assert_eq!(poll(&mut tasks.take_one()), Poll::Ready(()));
            assert!(!actions(store, &bulk).contains(&"Save suggested channels".to_string()));
            let PanelOutcome::Open(panel) = choose(
                store,
                &Panel::Team {
                    team: team.clone(),
                    game: None,
                },
                "Preferred channel",
            ) else {
                panic!("expected picker")
            };
            assert!(
                !actions(store, &panel)
                    .iter()
                    .any(|line| line.contains("2:1"))
            );
            store.control(SportsControl::Scores);
            assert!(actions(store, &panel).contains(&"Selected · Generated Team 2:1".to_owned()));
            store.control(SportsControl::Scores);
            choose(store, &panel, "Generated Network");
            assert_eq!(poll(&mut tasks.take_one()), Poll::Ready(()));
            assert_eq!(preferred(), other.option.channel);
            let mut mapped = (*store.snapshot()).clone();
            mapped.feed_rules.insert(
                primary.option.channel.clone(),
                vec![iptv_core::sports::mappings::Binding {
                    subject: iptv_core::sports::mappings::Subject {
                        source: 1,
                        incarnation: "fixture".into(),
                        item: iptv_core::sports::mappings::Item::Group("local".into()),
                    },
                    target: iptv_core::sports::mappings::Target::League(live.league.clone()),
                    priority: iptv_core::sports::mappings::Priority::Preferred,
                }],
            );
            store.publish(Some(mapped));
            assert_eq!(preferred(), other.option.channel);
            store.restore_organization(None, true);
            store.restore_organization(None, false);
            assert_eq!(preferred(), other.option.channel);
            store.restore_organization(Some(BrowsePreferences::default()), false);
            assert_eq!(preferred(), primary.option.channel);
            choose(store, &panel, "Generated Network");
            assert_eq!(poll(&mut tasks.take_one()), Poll::Ready(()));
            assert!(actions(store, &panel).contains(&"Selected · Generated Network".to_owned()));
            choose(store, &panel, "Generated Candidate");
            assert_eq!(poll(&mut tasks.take_one()), Poll::Ready(()));
            assert_ne!(
                store.choices(&live.key, ChoiceOrder::PANEL)[0]
                    .option
                    .status,
                WatchStatus::Possible
            );
            choose(store, &panel, "Automatic");
            assert_eq!(poll(&mut tasks.take_one()), Poll::Ready(()));
            assert_eq!(preferred(), primary.option.channel);
            assert!(actions(store, &panel).contains(&"Selected · Automatic".to_owned()));
            allowed.set(false);
            assert!(!actions(store, &panel).contains(&"Generated Network".into()));
            assert!(store.panel_rows(&bulk).is_none());
            assert!(store.preferred_live_choice(&live.key).is_none());
        },
    );
}

/// With nothing saved, OK takes the feed the hub ranks first, as the
/// failover does (owner decision 28).
#[test]
fn ok_takes_the_favorite_over_the_feed_listed_first() {
    with_store(
        Hooks {
            favorite_channel: Rc::new(|option| option.name == "Generated Favorite"),
            ..Default::default()
        },
        |store| {
            let live = event("generated", -600, EventStatus::Live);
            let listed = choice(&live, "Generated Listed");
            let favorite = choice(&live, "Generated Favorite");
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![listed.clone(), favorite.clone()],
                ..Snapshot::default()
            }));
            assert_eq!(
                store.preferred_live_choice(&live.key),
                Some(favorite.clone())
            );
            assert_eq!(store.choices(&live.key, ChoiceOrder::PANEL)[0], favorite);
        },
    );
}

#[test]
fn a_channel_the_viewer_confirmed_leads_the_lineup_over_play_counts() {
    with_store(
        Hooks {
            confirmed: Rc::new(|option| option.name == "Generated Confirmed"),
            ..Default::default()
        },
        |store| {
            let live = event("generated", -600, EventStatus::Live);
            let mut played = choice(&live, "Generated Played");
            played.option.status = WatchStatus::Possible;
            played.plays = 9;
            let mut confirmed = choice(&live, "Generated Confirmed");
            confirmed.option.status = WatchStatus::Possible;
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![played.clone(), confirmed.clone()],
                ..Snapshot::default()
            }));
            assert_eq!(store.lineup(&live.key, NOW), [confirmed, played]);
        },
    );
}

#[test]
fn the_lineup_leaves_out_a_channel_that_is_not_available() {
    with_store(
        Hooks {
            // What the composition root answers for a locked channel.
            channel_available: Rc::new(|channel| Some(channel.channel != "Generated Locked")),
            ..Default::default()
        },
        |store| {
            let live = event("generated", -600, EventStatus::Live);
            let locked = choice(&live, "Generated Locked");
            let mut guess = choice(&live, "Generated Guess");
            guess.option.status = WatchStatus::Possible;
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![locked, guess.clone()],
                ..Snapshot::default()
            }));
            assert_eq!(store.lineup(&live.key, NOW), [guess]);
        },
    );
}

#[test]
fn a_saved_channel_leads_where_the_panel_pinned_the_other_teams() {
    let teams = [TeamKey("juniper".into()), TeamKey("cedar".into())];
    let mut live = event("generated", -900, EventStatus::Live);
    live.participants.push(Team {
        key: teams[1].clone(),
        name: "Cedar".into(),
        initials: "CE".into(),
        short_name: None,
    });
    // Only the last two can play from kickoff, so only they contend. The panel
    // ranks every channel and pins the first team's.
    let first = choice(&live, "Generated First");
    let mut second = choice(&live, "Generated Second");
    second.start_over = true;
    let mut mapped = choice(&live, "Generated Mapped");
    mapped.start_over = true;
    let mut preferences = BrowsePreferences::default();
    let mut feeds = Vec::new();
    for (team, saved) in teams.iter().zip([&first, &second]) {
        preferences
            .team_channels
            .insert(team.clone(), saved.option.channel.clone());
        feeds.push(iptv_runtime::sports::TeamFeed {
            channel: saved.option.channel.clone(),
            name: saved.option.name.clone(),
            source: saved.source.clone(),
            team: Some(team.clone()),
        });
    }
    let rule = iptv_core::sports::mappings::Binding {
        subject: iptv_core::sports::mappings::Subject {
            source: 1,
            incarnation: "fixture".into(),
            item: iptv_core::sports::mappings::Item::Group("local".into()),
        },
        target: iptv_core::sports::mappings::Target::Team(teams[0].clone()),
        priority: iptv_core::sports::mappings::Priority::Preferred,
    };
    with_store(
        Hooks {
            organization: Some(preferences),
            ..Default::default()
        },
        |store| {
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![first.clone(), second.clone(), mapped.clone()],
                team_feeds: feeds,
                feed_rules: [(mapped.option.channel.clone(), vec![rule])].into(),
                ..Snapshot::default()
            }));
            assert_eq!(store.lineup(&live.key, NOW).first(), Some(&second));
        },
    );
}

#[test]
fn a_saved_team_channel_ranks_above_a_preferred_mapping() {
    let team = TeamKey("juniper".into());
    let live = event("generated", -600, EventStatus::Live);
    let mapped = choice(&live, "Generated Mapped");
    let saved = choice(&live, "Generated Saved");
    let mut preferences = BrowsePreferences::default();
    preferences
        .team_channels
        .insert(team.clone(), saved.option.channel.clone());
    with_store(
        Hooks {
            organization: Some(preferences),
            ..Default::default()
        },
        |store| {
            let feed = iptv_runtime::sports::TeamFeed {
                channel: saved.option.channel.clone(),
                name: saved.option.name.clone(),
                source: saved.source.clone(),
                team: Some(team.clone()),
            };
            let rule = iptv_core::sports::mappings::Binding {
                subject: iptv_core::sports::mappings::Subject {
                    source: 1,
                    incarnation: "fixture".into(),
                    item: iptv_core::sports::mappings::Item::Group("local".into()),
                },
                target: iptv_core::sports::mappings::Target::Team(team.clone()),
                priority: iptv_core::sports::mappings::Priority::Preferred,
            };
            store.publish(Some(Snapshot {
                events: vec![live.clone()],
                options: vec![mapped.clone(), saved.clone()],
                team_feeds: vec![feed],
                feed_rules: [(mapped.option.channel.clone(), vec![rule])].into(),
                ..Snapshot::default()
            }));
            assert_eq!(
                store.choices(&live.key, ChoiceOrder::PANEL),
                [saved.clone(), mapped.clone()]
            );
        },
    );
}

#[test]
fn a_preferred_live_only_feed_keeps_the_hidden_scores_start_over_prompt() {
    with_store(Hooks::default(), |store| {
        let live = event("generated", -600, EventStatus::Live);
        let team = live.participants[0].key.clone();
        let preferred = choice(&live, "Generated Live");
        let mut archive = choice(&live, "Generated Archive");
        archive.start_over = true;
        store.publish(Some(Snapshot {
            events: vec![live.clone()],
            detected_channels: [(team, preferred.option.channel.clone())].into(),
            options: vec![preferred, archive.clone()],
            ..Snapshot::default()
        }));
        assert_eq!(store.preferred_live_choice(&live.key), Some(archive));
    });
}

#[test]
fn reopen_keeps_entry_focus_pending_until_delayed_fixture_refresh_publishes() {
    const DAY: i64 = 86_400;
    let league = LeagueKey("premier-league".into());
    let club = Team {
        key: TeamKey("espn:soccer:premier-league:abb".into()),
        name: "Abbotsleigh".into(),
        initials: "ABB".into(),
        short_name: None,
    };
    let hooks = Hooks {
        espn_fixtures: true,
        fixture_directory: [(league.clone(), vec![club.clone()])].into(),
        ..Hooks::default()
    };
    with_store(hooks, |store| {
        store.configure_fixtures(true, true);
        store.restore_organization(Some(BrowsePreferences::default()), false);
        let day2_now = NOW + DAY;
        let day2_today = Interval::new(day2_now - 7 * 3_600, day2_now + 17 * 3_600).unwrap();
        let day2_window = Interval::new(day2_today.start(), day2_today.end() + 13 * DAY).unwrap();

        let mut expired = event("generated-abb-kpr", -200 * 60, EventStatus::Final);
        expired.league = league.clone();
        expired.interval = Interval::new(NOW - 3 * 3_600 - 20 * 60, NOW - 3_600 - 20 * 60);
        expired.participants = vec![club.clone()];

        let mut next = event("generated-abb-riv", 3 * DAY, EventStatus::Scheduled);
        next.league = league.clone();
        next.interval = Interval::new(day2_now + 2 * DAY, day2_now + 2 * DAY + 2 * 3_600);
        next.participants = vec![club.clone()];

        let follows = SportsFollows {
            teams: [club.key.clone()].into(),
            ..SportsFollows::default()
        };
        let stale = Snapshot {
            events: vec![],
            directory: [(league.clone(), vec![club.clone()])].into(),
            follows: follows.clone(),
            ..Snapshot::default()
        };
        store.close();
        store.publish(Some(stale));
        store.set_time(day2_now, day2_today, day2_window);

        // Mirrors root/sports.rs: show(true) runs before the reactive effect marks fixtures pending.
        store.show(true);

        let pending = super::FixtureRequests {
            pending: [league.clone()].into(),
            ..super::FixtureRequests::default()
        };
        store.querying(pending, true);
        store.publish(Some(Snapshot {
            events: vec![expired, next.clone()],
            complete_fixture_windows: [(league.clone(), day2_window)].into(),
            directory: [(league, vec![club])].into(),
            follows,
            ..Snapshot::default()
        }));
        store.querying(super::FixtureRequests::default(), false);

        assert_eq!(store.focus().group, GroupKey::Following);
        assert_eq!(store.focus().event.as_ref(), Some(&next.key));
        assert_eq!(
            store.hub_header().event.as_ref().map(|e| &e.key),
            Some(&next.key)
        );
    });
}

#[test]
fn user_navigation_before_delayed_reopen_publish_prevents_focus_theft() {
    const DAY: i64 = 86_400;
    let league = LeagueKey("premier-league".into());
    let club = Team {
        key: TeamKey("espn:soccer:premier-league:abb".into()),
        name: "Abbotsleigh".into(),
        initials: "ABB".into(),
        short_name: None,
    };
    let other_league = LeagueKey("nfl".into());
    let hooks = Hooks {
        espn_fixtures: true,
        fixture_directory: [(league.clone(), vec![club.clone()])].into(),
        ..Hooks::default()
    };
    with_store(hooks, |store| {
        store.configure_fixtures(true, true);
        store.restore_organization(Some(BrowsePreferences::default()), false);
        let day2_now = NOW + DAY;
        let day2_today = Interval::new(day2_now - 7 * 3_600, day2_now + 17 * 3_600).unwrap();
        let day2_window = Interval::new(day2_today.start(), day2_today.end() + 13 * DAY).unwrap();

        let mut other_live = event("generated-other-live", 0, EventStatus::Live);
        other_live.league = other_league;
        other_live.interval = Interval::new(day2_now - 600, day2_now + 3_600);

        let mut next = event("generated-abb-riv", 3 * DAY, EventStatus::Scheduled);
        next.league = league.clone();
        next.interval = Interval::new(day2_now + 2 * DAY, day2_now + 2 * DAY + 2 * 3_600);
        next.participants = vec![club.clone()];

        let follows = SportsFollows {
            teams: [club.key.clone()].into(),
            ..SportsFollows::default()
        };
        store.close();
        store.publish(Some(Snapshot {
            events: vec![other_live.clone()],
            directory: [(league.clone(), vec![club.clone()])].into(),
            follows: follows.clone(),
            ..Snapshot::default()
        }));
        store.set_time(day2_now, day2_today, day2_window);
        store.show(true);

        // User moves down onto the live game in Today before the delayed refresh arrives.
        store.key(Action::MoveDown);
        assert_eq!(store.focus().group, GroupKey::Today);
        assert_eq!(store.focus().event.as_ref(), Some(&other_live.key));
        assert!(!store.entry_focus_pending.get());

        store.publish(Some(Snapshot {
            events: vec![other_live.clone(), next],
            complete_fixture_windows: [(league.clone(), day2_window)].into(),
            directory: [(league, vec![club])].into(),
            follows,
            ..Snapshot::default()
        }));

        assert_eq!(store.focus().group, GroupKey::Today);
        assert_eq!(store.focus().event.as_ref(), Some(&other_live.key));
    });
}

#[test]
fn a_reminder_is_offered_for_every_status_but_called_off_or_final() {
    // Characterizes the reminder status set (then `reminder_status_allows`) and its caller `is_upcoming`
    // before the status sets move to iptv-core (logic plan wave 2).
    for (status, allowed) in [
        (EventStatus::Scheduled, true),
        (EventStatus::Live, true),
        (EventStatus::Unknown, true),
        (EventStatus::Final, false),
        (EventStatus::Postponed, false),
        (EventStatus::Canceled, false),
    ] {
        assert_eq!(status.offers_reminder(), allowed, "{status:?}");
        assert_eq!(
            super::is_upcoming(&event("generated-game", 600, status), NOW),
            allowed,
            "{status:?} starting later"
        );
        assert!(
            !super::is_upcoming(&event("generated-game", -600, status), NOW),
            "{status:?} already started"
        );
    }
}

#[test]
fn only_a_game_that_is_not_called_off_counts_as_a_kickoff() {
    // Characterizes `counts_as_kickoff` before the status sets move to
    // iptv-core: Canceled and Postponed are called off, Final is not.
    for (status, counts) in [
        (EventStatus::Scheduled, true),
        (EventStatus::Live, true),
        (EventStatus::Unknown, true),
        (EventStatus::Final, true),
        (EventStatus::Postponed, false),
        (EventStatus::Canceled, false),
    ] {
        assert_eq!(
            super::counts_as_kickoff(&event("generated-game", 600, status)),
            counts,
            "{status:?}"
        );
    }
}
